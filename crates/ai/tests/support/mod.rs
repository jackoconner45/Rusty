//! Shared test support: fake auth context, recording login interaction, and loopback HTTP mock.

#![allow(dead_code, clippy::while_let_loop, clippy::collapsible_if)]

use std::collections::{BTreeMap, HashSet, VecDeque};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use async_trait::async_trait;
use rusty_ai::auth::context::AuthContext;
use rusty_ai::auth::types::{AuthEvent, AuthInteraction, AuthPrompt};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;
use tokio_util::sync::CancellationToken;

pub struct FakeAuthContext {
	pub env: BTreeMap<String, String>,
	pub files: HashSet<String>,
}

impl FakeAuthContext {
	pub fn new(env: &[(&str, &str)], files: &[&str]) -> Self {
		Self {
			env: env.iter().map(|(k, v)| (k.to_string(), v.to_string())).collect(),
			files: files.iter().map(|value| value.to_string()).collect(),
		}
	}
}

#[async_trait]
impl AuthContext for FakeAuthContext {
	async fn env(&self, name: &str) -> Option<String> {
		self.env.get(name).cloned()
	}
	async fn file_exists(&self, path: &str) -> bool {
		self.files.contains(path)
	}
}

pub struct RecordingInteraction {
	cancel: CancellationToken,
	answers: Mutex<VecDeque<String>>,
	prompts: Mutex<Vec<AuthPrompt>>,
	events: Mutex<Vec<AuthEvent>>,
}

impl RecordingInteraction {
	pub fn new(answers: Vec<&str>) -> Self {
		Self {
			cancel: CancellationToken::new(),
			answers: Mutex::new(answers.into_iter().map(str::to_string).collect()),
			prompts: Mutex::new(Vec::new()),
			events: Mutex::new(Vec::new()),
		}
	}
	pub fn prompts(&self) -> Vec<AuthPrompt> {
		self.prompts.lock().unwrap().clone()
	}
	pub fn events(&self) -> Vec<AuthEvent> {
		self.events.lock().unwrap().clone()
	}
}

#[async_trait]
impl AuthInteraction for RecordingInteraction {
	fn signal(&self) -> CancellationToken {
		self.cancel.clone()
	}
	async fn prompt(&self, prompt: AuthPrompt) -> Result<String, String> {
		self.prompts.lock().unwrap().push(prompt);
		self.answers
			.lock()
			.unwrap()
			.pop_front()
			.ok_or_else(|| String::from("no scripted answer"))
	}
	fn notify(&self, event: AuthEvent) {
		self.events.lock().unwrap().push(event);
	}
}

pub struct MockResponse {
	pub status: u16,
	pub content_type: String,
	pub headers: Vec<(String, String)>,
	pub body: Vec<u8>,
	pub delay_ms: u64,
}

impl MockResponse {
	pub fn json(status: u16, value: serde_json::Value) -> Self {
		Self {
			status,
			content_type: String::from("application/json"),
			headers: Vec::new(),
			body: serde_json::to_vec(&value).unwrap(),
			delay_ms: 0,
		}
	}
	pub fn text(status: u16, content_type: &str, body: impl Into<Vec<u8>>) -> Self {
		Self {
			status,
			content_type: content_type.to_string(),
			headers: Vec::new(),
			body: body.into(),
			delay_ms: 0,
		}
	}
	pub fn header(mut self, name: &str, value: &str) -> Self {
		self.headers.push((name.to_string(), value.to_string()));
		self
	}
	pub fn delay_ms(mut self, delay_ms: u64) -> Self {
		self.delay_ms = delay_ms;
		self
	}
}

#[derive(Clone, Debug)]
pub struct CapturedRequest {
	pub method: String,
	pub path: String,
	pub headers: BTreeMap<String, String>,
	pub body: Vec<u8>,
}

impl CapturedRequest {
	pub fn json(&self) -> serde_json::Value {
		serde_json::from_slice(&self.body).expect("request JSON")
	}
}

pub async fn start_mock_server(responses: Vec<MockResponse>) -> (String, Arc<Mutex<Vec<CapturedRequest>>>) {
	let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
	let address = listener.local_addr().unwrap();
	let base = format!("http://{address}");
	let captured = spawn_mock_server(listener, responses);
	(base, captured)
}

pub async fn start_mock_server_with<F>(build: F) -> (String, Arc<Mutex<Vec<CapturedRequest>>>)
where
	F: FnOnce(&str) -> Vec<MockResponse>,
{
	let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
	let address = listener.local_addr().unwrap();
	let base = format!("http://{address}");
	let responses = build(&base);
	let captured = spawn_mock_server(listener, responses);
	(base, captured)
}

fn spawn_mock_server(listener: TcpListener, responses: Vec<MockResponse>) -> Arc<Mutex<Vec<CapturedRequest>>> {
	let captured = Arc::new(Mutex::new(Vec::new()));
	let captured_task = captured.clone();
	tokio::spawn(async move {
		for response in responses {
			let Ok((mut socket, _)) = listener.accept().await else {
				return;
			};
			let mut buffer = Vec::new();
			let mut chunk = [0u8; 8192];
			let mut expected: Option<usize> = None;
			loop {
				let read = match socket.read(&mut chunk).await {
					Ok(read) => read,
					Err(_) => break,
				};
				if read == 0 {
					break;
				}
				buffer.extend_from_slice(&chunk[..read]);
				if expected.is_none() {
					if let Some(end) = find_header_end(&buffer) {
						let headers = String::from_utf8_lossy(&buffer[..end]).to_string();
						let content_length = headers
							.lines()
							.find_map(|line| {
								line.to_ascii_lowercase()
									.strip_prefix("content-length:")
									.and_then(|value| value.trim().parse::<usize>().ok())
							})
							.unwrap_or(0);
						expected = Some(end + 4 + content_length);
					}
				}
				if expected.is_some_and(|expected| buffer.len() >= expected) {
					break;
				}
			}
			let end = find_header_end(&buffer).unwrap_or(buffer.len());
			let head = String::from_utf8_lossy(&buffer[..end]).to_string();
			let mut request_line = head.lines().next().unwrap_or_default().split_whitespace();
			let method = request_line.next().unwrap_or_default().to_string();
			let path = request_line.next().unwrap_or_default().to_string();
			let mut headers = BTreeMap::new();
			for line in head.lines().skip(1) {
				if let Some((name, value)) = line.split_once(':') {
					headers.insert(name.trim().to_ascii_lowercase(), value.trim().to_string());
				}
			}
			let body = buffer.get(end + 4..).unwrap_or_default().to_vec();
			captured_task.lock().unwrap().push(CapturedRequest {
				method,
				path,
				headers,
				body,
			});
			if response.delay_ms > 0 {
				tokio::time::sleep(Duration::from_millis(response.delay_ms)).await;
			}
			let status_text = match response.status {
				200 => "OK",
				400 => "Bad Request",
				401 => "Unauthorized",
				403 => "Forbidden",
				404 => "Not Found",
				429 => "Too Many Requests",
				500 => "Internal Server Error",
				503 => "Service Unavailable",
				504 => "Gateway Timeout",
				_ => "OK",
			};
			let mut head = format!(
				"HTTP/1.1 {} {}\r\ncontent-type: {}\r\ncontent-length: {}\r\nconnection: close\r\n",
				response.status,
				status_text,
				response.content_type,
				response.body.len()
			)
			.into_bytes();
			for (name, value) in &response.headers {
				head.extend_from_slice(format!("{name}: {value}\r\n").as_bytes());
			}
			head.extend_from_slice(b"\r\n");
			head.extend_from_slice(&response.body);
			let _ = socket.write_all(&head).await;
			let _ = socket.shutdown().await;
		}
	});
	captured
}

fn find_header_end(buffer: &[u8]) -> Option<usize> {
	buffer.windows(4).position(|window| window == b"\r\n\r\n")
}

pub fn sse(frames: &[String]) -> Vec<u8> {
	frames.concat().into_bytes()
}
