//! End-to-end CLI mode transcript test: text print mode, JSON event mode, and RPC mode
//! against an in-process mock OpenAI-compatible provider configured in a temp HOME.

use std::collections::BTreeMap;
use std::path::PathBuf;
use std::process::Stdio;
use std::sync::{Arc, Mutex};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use serde_json::{Value, json};
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader, Lines};
use tokio::net::TcpListener;
use tokio::process::{Child, ChildStderr, ChildStdin, ChildStdout, Command};

const BINARY: &str = env!("CARGO_BIN_EXE_rusty");

struct CliFixture {
	root: PathBuf,
	home: PathBuf,
	project: PathBuf,
}

impl CliFixture {
	fn new(name: &str, base_url: &str) -> Self {
		let nanos = SystemTime::now()
			.duration_since(UNIX_EPOCH)
			.expect("system clock")
			.as_nanos();
		let root = std::env::temp_dir().join(format!("rusty-cli-modes-{name}-{}-{nanos}", std::process::id()));
		let _ = std::fs::remove_dir_all(&root);
		let home = root.join("home");
		let project = root.join("project");
		let agent_dir = home.join(".rusty").join("agent");
		std::fs::create_dir_all(&agent_dir).expect("create temp agent dir");
		std::fs::create_dir_all(&project).expect("create temp project dir");

		let models = json!({
			"providers": {
				"mock": {
					"name": "Mock Provider",
					"baseUrl": base_url,
					"api": "openai-completions",
					"apiKey": "$MOCK_API_KEY",
					"models": [{
						"id": "mock-model",
						"name": "Mock Model",
						"api": "openai-completions",
						"reasoning": false,
						"input": ["text"],
						"cost": {"input": 0, "output": 0, "cacheRead": 0, "cacheWrite": 0},
						"contextWindow": 128000,
						"maxTokens": 4096
					}]
				}
			}
		});
		std::fs::write(
			agent_dir.join("models.json"),
			serde_json::to_string_pretty(&models).expect("serialize models.json"),
		)
		.expect("write models.json");

		Self { root, home, project }
	}

	fn agent_dir(&self) -> PathBuf {
		self.home.join(".rusty").join("agent")
	}

	fn write_agent_file(&self, name: &str, content: &str) {
		std::fs::write(self.agent_dir().join(name), content).expect("write agent file");
	}

	fn set_mock_reasoning(&self, reasoning: bool) {
		let path = self.agent_dir().join("models.json");
		let mut value: Value = serde_json::from_str(&std::fs::read_to_string(&path).expect("read models.json"))
			.expect("parse models.json");
		value["providers"]["mock"]["models"][0]["reasoning"] = Value::Bool(reasoning);
		std::fs::write(
			&path,
			serde_json::to_string_pretty(&value).expect("serialize models.json"),
		)
		.expect("write models.json");
	}

	fn configure(&self, command: &mut Command) {
		self.configure_with(command, true);
	}

	fn configure_with(&self, command: &mut Command, include_mock_key: bool) {
		let path = std::env::var("PATH").unwrap_or_default();
		command
			.current_dir(&self.project)
			.env_clear()
			.env("PATH", path)
			.env("HOME", &self.home)
			.env("TERM", "dumb")
			.env("SHELL", "/bin/sh")
			.env("RUSTY_OFFLINE", "1")
			.env("RUSTY_SKIP_VERSION_CHECK", "1");
		if include_mock_key {
			command.env("MOCK_API_KEY", "test-key");
		}
	}
}

impl Drop for CliFixture {
	fn drop(&mut self) {
		let _ = std::fs::remove_dir_all(&self.root);
	}
}

#[derive(Clone, Debug)]
struct CapturedRequest {
	method: String,
	path: String,
	headers: BTreeMap<String, String>,
	body: Vec<u8>,
}

struct MockOpenAiServer {
	base_url: String,
	requests: Arc<Mutex<Vec<CapturedRequest>>>,
	task: tokio::task::JoinHandle<()>,
}

impl Drop for MockOpenAiServer {
	fn drop(&mut self) {
		self.task.abort();
	}
}

fn find_header_end(buffer: &[u8]) -> Option<usize> {
	buffer.windows(4).position(|window| window == b"\r\n\r\n")
}

async fn read_http_request(socket: &mut tokio::net::TcpStream) -> Option<CapturedRequest> {
	let mut buffer = Vec::new();
	let mut chunk = [0u8; 4096];
	let mut expected: Option<usize> = None;
	loop {
		let read = socket.read(&mut chunk).await.ok()?;
		if read == 0 {
			return None;
		}
		buffer.extend_from_slice(&chunk[..read]);
		if expected.is_none()
			&& let Some(end) = find_header_end(&buffer)
		{
			let head = String::from_utf8_lossy(&buffer[..end]);
			let content_length = head
				.lines()
				.find_map(|line| {
					line.to_ascii_lowercase()
						.strip_prefix("content-length:")
						.and_then(|value| value.trim().parse::<usize>().ok())
				})
				.unwrap_or(0);
			expected = Some(end + 4 + content_length);
		}
		if expected.is_some_and(|expected| buffer.len() >= expected) {
			break;
		}
	}
	let end = find_header_end(&buffer)?;
	let body_end = expected.unwrap_or(buffer.len()).min(buffer.len());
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
	Some(CapturedRequest {
		method,
		path,
		headers,
		body: buffer[end + 4..body_end].to_vec(),
	})
}

#[derive(Clone, Debug)]
enum MockReply {
	Text(String),
	Length(String),
	SlowText { text: String, delay_ms: u64 },
	HttpError { status: u16, body: String },
}

fn sse_role_chunk() -> String {
	let chunk = json!({
		"id": "chatcmpl-mock",
		"object": "chat.completion.chunk",
		"created": 1,
		"model": "mock-model",
		"choices": [{"index": 0, "delta": {"role": "assistant", "content": ""}, "finish_reason": null}]
	});
	format!(
		"data: {}\n\n",
		serde_json::to_string(&chunk).expect("serialize sse chunk")
	)
}

fn sse_rest_body(reply_text: &str, finish_reason: &str) -> String {
	let chunks = [
		json!({
			"id": "chatcmpl-mock",
			"object": "chat.completion.chunk",
			"created": 1,
			"model": "mock-model",
			"choices": [{"index": 0, "delta": {"content": reply_text}, "finish_reason": null}]
		}),
		json!({
			"id": "chatcmpl-mock",
			"object": "chat.completion.chunk",
			"created": 1,
			"model": "mock-model",
			"choices": [{"index": 0, "delta": {}, "finish_reason": finish_reason}]
		}),
		json!({
			"id": "chatcmpl-mock",
			"object": "chat.completion.chunk",
			"created": 1,
			"model": "mock-model",
			"choices": [],
			"usage": {"prompt_tokens": 12, "completion_tokens": 3, "total_tokens": 15}
		}),
	];
	let mut body = String::new();
	for chunk in chunks {
		body.push_str(&format!(
			"data: {}\n\n",
			serde_json::to_string(&chunk).expect("serialize sse chunk")
		));
	}
	body.push_str("data: [DONE]\n\n");
	body
}

fn sse_body_with_finish(reply_text: &str, finish_reason: &str) -> String {
	format!("{}{}", sse_role_chunk(), sse_rest_body(reply_text, finish_reason))
}

async fn write_http_response(socket: &mut tokio::net::TcpStream, status: u16, content_type: &str, body: &str) {
	let reason = if status == 200 { "OK" } else { "Internal Server Error" };
	let response = format!(
		"HTTP/1.1 {status} {reason}\r\ncontent-type: {content_type}\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{body}",
		body.len()
	);
	let _ = socket.write_all(response.as_bytes()).await;
	let _ = socket.shutdown().await;
}

impl MockOpenAiServer {
	async fn start(reply_text: &str) -> Self {
		Self::start_with(MockReply::Text(reply_text.to_string())).await
	}

	async fn start_length(reply_text: &str) -> Self {
		Self::start_with(MockReply::Length(reply_text.to_string())).await
	}

	async fn start_slow(reply_text: &str, delay_ms: u64) -> Self {
		Self::start_with(MockReply::SlowText {
			text: reply_text.to_string(),
			delay_ms,
		})
		.await
	}

	async fn start_error(status: u16, body: &str) -> Self {
		Self::start_with(MockReply::HttpError {
			status,
			body: body.to_string(),
		})
		.await
	}

	async fn start_with(reply: MockReply) -> Self {
		let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind mock server");
		let address = listener.local_addr().expect("mock server address");
		let base_url = format!("http://{address}/v1");
		let requests = Arc::new(Mutex::new(Vec::new()));
		let captured = Arc::clone(&requests);
		let task = tokio::spawn(async move {
			loop {
				let Ok((mut socket, _)) = listener.accept().await else {
					break;
				};
				if let Some(request) = read_http_request(&mut socket).await {
					captured
						.lock()
						.unwrap_or_else(|poisoned| poisoned.into_inner())
						.push(request);
				}
				match &reply {
					MockReply::Text(text) => {
						let body = sse_body_with_finish(text, "stop");
						write_http_response(&mut socket, 200, "text/event-stream", &body).await;
					}
					MockReply::Length(text) => {
						let body = sse_body_with_finish(text, "length");
						write_http_response(&mut socket, 200, "text/event-stream", &body).await;
					}
					MockReply::HttpError { status, body } => {
						write_http_response(&mut socket, *status, "application/json", body).await;
					}
					MockReply::SlowText { text, delay_ms } => {
						let _ = socket
							.write_all(
								b"HTTP/1.1 200 OK\r\ncontent-type: text/event-stream\r\nconnection: close\r\n\r\n",
							)
							.await;
						let _ = socket.write_all(sse_role_chunk().as_bytes()).await;
						let _ = socket.flush().await;
						tokio::time::sleep(Duration::from_millis(*delay_ms)).await;
						let rest = sse_rest_body(text, "stop");
						let _ = socket.write_all(rest.as_bytes()).await;
						let _ = socket.flush().await;
						let _ = socket.shutdown().await;
					}
				}
			}
		});
		Self {
			base_url,
			requests,
			task,
		}
	}

	fn requests(&self) -> Vec<CapturedRequest> {
		self.requests
			.lock()
			.unwrap_or_else(|poisoned| poisoned.into_inner())
			.clone()
	}
}

fn text_of_content(content: &Value) -> String {
	match content {
		Value::String(text) => text.clone(),
		Value::Array(blocks) => blocks
			.iter()
			.filter_map(|block| block.get("text").and_then(Value::as_str))
			.collect::<Vec<_>>()
			.join(""),
		_ => String::new(),
	}
}

fn message_text(message: &Value) -> String {
	message.get("content").map(text_of_content).unwrap_or_default()
}

fn collect_jsonl_files(dir: &std::path::Path, files: &mut Vec<PathBuf>) {
	let Ok(entries) = std::fs::read_dir(dir) else {
		return;
	};
	for entry in entries.flatten() {
		let path = entry.path();
		if path.is_dir() {
			collect_jsonl_files(&path, files);
		} else if path.extension().and_then(|value| value.to_str()) == Some("jsonl") {
			files.push(path);
		}
	}
}

fn session_files(fixture: &CliFixture) -> Vec<PathBuf> {
	let mut files = Vec::new();
	collect_jsonl_files(&fixture.agent_dir().join("sessions"), &mut files);
	files.sort();
	files
}

fn read_jsonl(path: &std::path::Path) -> Vec<Value> {
	std::fs::read_to_string(path)
		.expect("read jsonl")
		.lines()
		.filter(|line| !line.trim().is_empty())
		.map(|line| serde_json::from_str(line).unwrap_or_else(|error| panic!("invalid jsonl {line:?}: {error}")))
		.collect()
}

fn session_file_with_id(fixture: &CliFixture, id: &str) -> Option<PathBuf> {
	session_files(fixture).into_iter().find(|path| {
		std::fs::read_to_string(path)
			.ok()
			.and_then(|content| content.lines().next().map(str::to_string))
			.and_then(|line| serde_json::from_str::<Value>(&line).ok())
			.is_some_and(|header| header["type"] == "session" && header["id"] == id)
	})
}

fn assert_chat_request(request: &CapturedRequest, expected_prompt: &str) {
	assert_eq!(request.method, "POST");
	assert_eq!(request.path, "/v1/chat/completions");
	assert_eq!(
		request.headers.get("authorization").map(String::as_str),
		Some("Bearer test-key"),
		"headers: {:?}",
		request.headers
	);
	let body: Value = serde_json::from_slice(&request.body).expect("request JSON");
	assert_eq!(body["model"], "mock-model");
	assert_eq!(body["stream"], true);
	let messages = body["messages"].as_array().expect("request messages array");
	assert!(
		messages
			.iter()
			.any(|message| message["role"] == "user" && text_of_content(&message["content"]).contains(expected_prompt)),
		"request body missing user prompt: {body}"
	);
}

async fn run_cli(fixture: &CliFixture, args: &[&str]) -> std::process::Output {
	run_cli_with_stdin(fixture, args, None).await
}

async fn run_cli_with_stdin(fixture: &CliFixture, args: &[&str], stdin: Option<&str>) -> std::process::Output {
	let mut command = Command::new(BINARY);
	command
		.args(args)
		.stdin(if stdin.is_some() { Stdio::piped() } else { Stdio::null() })
		.stdout(Stdio::piped())
		.stderr(Stdio::piped())
		.kill_on_drop(true);
	fixture.configure(&mut command);
	let mut child = command.spawn().expect("spawn rusty binary");
	if let Some(input) = stdin
		&& let Some(mut handle) = child.stdin.take()
	{
		let _ = handle.write_all(input.as_bytes()).await;
		let _ = handle.shutdown().await;
	}
	match tokio::time::timeout(Duration::from_secs(30), child.wait_with_output()).await {
		Ok(result) => result.expect("wait for rusty binary"),
		Err(_) => panic!("rusty binary timed out for args {args:?}"),
	}
}

async fn drain_stderr(stderr: ChildStderr, buffer: Arc<Mutex<String>>) {
	let mut reader = BufReader::new(stderr);
	let mut line = String::new();
	loop {
		line.clear();
		match reader.read_line(&mut line).await {
			Ok(0) | Err(_) => break,
			Ok(_) => buffer
				.lock()
				.unwrap_or_else(|poisoned| poisoned.into_inner())
				.push_str(&line),
		}
	}
}

struct RpcProcess {
	child: Child,
	stdin: Option<ChildStdin>,
	lines: Lines<BufReader<ChildStdout>>,
	events: Vec<Value>,
	stderr_buffer: Arc<Mutex<String>>,
	stderr_task: tokio::task::JoinHandle<()>,
}

impl RpcProcess {
	async fn spawn(fixture: &CliFixture, args: &[&str]) -> Self {
		Self::spawn_with_key(fixture, args, true).await
	}

	async fn spawn_with_key(fixture: &CliFixture, args: &[&str], include_mock_key: bool) -> Self {
		let mut command = Command::new(BINARY);
		command
			.args(args)
			.stdin(Stdio::piped())
			.stdout(Stdio::piped())
			.stderr(Stdio::piped())
			.kill_on_drop(true);
		fixture.configure_with(&mut command, include_mock_key);
		let mut child = command.spawn().expect("spawn rpc rusty binary");
		let stdin = child.stdin.take().expect("rpc stdin piped");
		let stdout = child.stdout.take().expect("rpc stdout piped");
		let stderr = child.stderr.take().expect("rpc stderr piped");
		let stderr_buffer = Arc::new(Mutex::new(String::new()));
		let stderr_task = tokio::spawn(drain_stderr(stderr, Arc::clone(&stderr_buffer)));
		Self {
			child,
			stdin: Some(stdin),
			lines: BufReader::new(stdout).lines(),
			events: Vec::new(),
			stderr_buffer,
			stderr_task,
		}
	}

	fn stderr_text(&self) -> String {
		self.stderr_buffer
			.lock()
			.unwrap_or_else(|poisoned| poisoned.into_inner())
			.clone()
	}

	async fn next_value(&mut self, timeout_ms: u64) -> Result<Value, String> {
		let line = match tokio::time::timeout(Duration::from_millis(timeout_ms), self.lines.next_line()).await {
			Ok(Ok(Some(line))) => line,
			Ok(Ok(None)) => {
				return Err(format!(
					"rpc process closed stdout unexpectedly; stderr: {}",
					self.stderr_text()
				));
			}
			Ok(Err(error)) => return Err(format!("rpc stdout error: {error}")),
			Err(_) => {
				return Err(format!(
					"timed out waiting for rpc stdout line; stderr: {}",
					self.stderr_text()
				));
			}
		};
		serde_json::from_str(&line).map_err(|error| {
			format!(
				"invalid RPC JSON line {line:?}: {error}; stderr: {}",
				self.stderr_text()
			)
		})
	}

	async fn send(&mut self, value: &Value) -> Result<(), String> {
		let line = format!("{}\n", serde_json::to_string(value).map_err(|error| error.to_string())?);
		self.send_raw(&line).await
	}

	async fn send_raw(&mut self, line: &str) -> Result<(), String> {
		let stdin = self
			.stdin
			.as_mut()
			.ok_or_else(|| String::from("rpc stdin already closed"))?;
		stdin
			.write_all(line.as_bytes())
			.await
			.map_err(|error| error.to_string())?;
		stdin.flush().await.map_err(|error| error.to_string())
	}

	#[cfg(unix)]
	fn send_signal(&self, signal: i32) {
		if let Some(pid) = self.child.id() {
			unsafe {
				libc::kill(pid as libc::pid_t, signal);
			}
		}
	}

	async fn wait_exit_code(&mut self, timeout_ms: u64) -> i32 {
		match tokio::time::timeout(Duration::from_millis(timeout_ms), self.child.wait()).await {
			Ok(Ok(status)) => status.code().unwrap_or(-1),
			Ok(Err(error)) => panic!("failed waiting for rpc child: {error}"),
			Err(_) => {
				let _ = self.child.start_kill();
				let _ = self.child.wait().await;
				panic!("rpc child did not exit; stderr: {}", self.stderr_text());
			}
		}
	}

	async fn request(&mut self, id: &str, mut command: Value) -> Result<Value, String> {
		command["id"] = Value::String(id.to_string());
		self.send(&command).await?;
		let deadline = tokio::time::Instant::now() + Duration::from_secs(20);
		loop {
			let remaining = deadline
				.saturating_duration_since(tokio::time::Instant::now())
				.as_millis() as u64;
			if remaining == 0 {
				return Err(format!(
					"timed out waiting for response {id}; stderr: {}",
					self.stderr_text()
				));
			}
			let value = self.next_value(remaining).await?;
			if value["type"] == "response" && value["id"] == id {
				return Ok(value);
			}
			self.events.push(value);
		}
	}

	async fn wait_for_event(&mut self, event_type: &str) -> Result<Value, String> {
		if let Some(index) = self.events.iter().position(|event| event["type"] == event_type) {
			return Ok(self.events.remove(index));
		}
		let deadline = tokio::time::Instant::now() + Duration::from_secs(20);
		loop {
			let remaining = deadline
				.saturating_duration_since(tokio::time::Instant::now())
				.as_millis() as u64;
			if remaining == 0 {
				return Err(format!(
					"timed out waiting for event {event_type}; events: {:?}; stderr: {}",
					self.events,
					self.stderr_text()
				));
			}
			let value = self.next_value(remaining).await?;
			if value["type"] == event_type {
				return Ok(value);
			}
			if value["type"] == "response" {
				return Err(format!("unexpected response while waiting for {event_type}: {value}"));
			}
			self.events.push(value);
		}
	}

	async fn finish(mut self, timeout_ms: u64) -> (i32, String) {
		self.stdin.take();
		let status = match tokio::time::timeout(Duration::from_millis(timeout_ms), self.child.wait()).await {
			Ok(Ok(status)) => status.code().unwrap_or(-1),
			Ok(Err(error)) => panic!("failed waiting for rpc child: {error}"),
			Err(_) => {
				let _ = self.child.start_kill();
				let _ = self.child.wait().await;
				panic!("rpc child did not exit after stdin EOF; stderr: {}", self.stderr_text());
			}
		};
		let stderr_buffer = Arc::clone(&self.stderr_buffer);
		let _ = tokio::time::timeout(Duration::from_secs(2), self.stderr_task).await;
		let stderr = stderr_buffer
			.lock()
			.unwrap_or_else(|poisoned| poisoned.into_inner())
			.clone();
		(status, stderr)
	}
}

#[tokio::test]
async fn text_print_mode_outputs_assistant_text() {
	let server = MockOpenAiServer::start("Mock text reply").await;
	let fixture = CliFixture::new("text", &server.base_url);
	let output = run_cli(
		&fixture,
		&[
			"--offline",
			"--provider",
			"mock",
			"--model",
			"mock-model",
			"-p",
			"hello text mode",
		],
	)
	.await;
	let stdout = String::from_utf8_lossy(&output.stdout).into_owned();
	let stderr = String::from_utf8_lossy(&output.stderr).into_owned();
	assert!(
		output.status.success(),
		"text mode failed: status={:?} stdout={stdout:?} stderr={stderr:?}",
		output.status.code()
	);
	assert_eq!(stdout.trim_end(), "Mock text reply", "stderr: {stderr}");
	let requests = server.requests();
	assert_eq!(requests.len(), 1, "requests: {requests:?}");
	assert_chat_request(&requests[0], "hello text mode");
}

#[tokio::test]
async fn json_print_mode_emits_event_jsonl() {
	let server = MockOpenAiServer::start("Mock json reply").await;
	let fixture = CliFixture::new("json", &server.base_url);
	let output = run_cli(
		&fixture,
		&[
			"--offline",
			"--mode",
			"json",
			"-p",
			"--provider",
			"mock",
			"--model",
			"mock-model",
			"hello json mode",
		],
	)
	.await;
	let stdout = String::from_utf8_lossy(&output.stdout).into_owned();
	let stderr = String::from_utf8_lossy(&output.stderr).into_owned();
	assert!(
		output.status.success(),
		"json mode failed: status={:?} stdout={stdout:?} stderr={stderr:?}",
		output.status.code()
	);
	let records: Vec<Value> = stdout
		.lines()
		.filter(|line| !line.trim().is_empty())
		.map(|line| {
			serde_json::from_str::<Value>(line)
				.unwrap_or_else(|error| panic!("invalid JSONL line {line:?}: {error}; stderr: {stderr}"))
		})
		.collect();
	assert!(!records.is_empty(), "expected JSONL records");
	assert_eq!(
		records.first().map(|record| &record["type"]),
		Some(&Value::String(String::from("session"))),
		"first record should be the session header: {:?}",
		records.first()
	);
	let types: Vec<&str> = records.iter().filter_map(|record| record["type"].as_str()).collect();
	for expected in [
		"agent_start",
		"message_start",
		"message_update",
		"message_end",
		"agent_end",
		"agent_settled",
	] {
		assert!(types.contains(&expected), "missing event {expected} in {types:?}");
	}
	let message_end = records
		.iter()
		.find(|record| record["type"] == "message_end" && record["message"]["role"] == "assistant")
		.unwrap_or_else(|| panic!("missing assistant message_end in {records:?}"));
	assert!(
		message_text(&message_end["message"]).contains("Mock json reply"),
		"message_end: {message_end}"
	);
	let settled = records
		.iter()
		.find(|record| record["type"] == "agent_settled")
		.expect("agent_settled");
	assert_eq!(settled["aborted"], false);
	let requests = server.requests();
	assert_eq!(requests.len(), 1, "requests: {requests:?}");
	assert_chat_request(&requests[0], "hello json mode");
}

#[tokio::test]
async fn rpc_mode_handles_commands_events_and_shutdown() {
	let server = MockOpenAiServer::start("Mock RPC reply").await;
	let fixture = CliFixture::new("rpc", &server.base_url);
	let mut rpc = RpcProcess::spawn(
		&fixture,
		&[
			"--offline",
			"--mode",
			"rpc",
			"--provider",
			"mock",
			"--model",
			"mock-model",
		],
	)
	.await;

	let state = rpc
		.request("state-1", json!({"type": "get_state"}))
		.await
		.expect("get_state response");
	assert_eq!(state["success"], true, "state: {state}");
	assert_eq!(state["command"], "get_state");
	assert_eq!(state["data"]["model"]["provider"], "mock");
	assert_eq!(state["data"]["model"]["id"], "mock-model");
	assert_eq!(state["data"]["isStreaming"], false);
	assert_eq!(state["data"]["steeringMode"], "one-at-a-time");
	assert_eq!(state["data"]["followUpMode"], "one-at-a-time");
	assert!(state["data"]["sessionId"].is_string());

	let commands = rpc
		.request("commands-1", json!({"type": "get_commands"}))
		.await
		.expect("get_commands response");
	assert_eq!(commands["success"], true, "commands: {commands}");
	assert_eq!(commands["command"], "get_commands");
	let command_list = commands["data"]["commands"]
		.as_array()
		.expect("commands data.commands array");
	for command in command_list {
		assert!(command["name"].is_string(), "command: {command}");
		assert!(command["source"].is_string(), "command: {command}");
	}

	let steering = rpc
		.request("steering-1", json!({"type": "set_steering_mode", "mode": "all"}))
		.await
		.expect("set_steering_mode response");
	assert_eq!(steering["success"], true, "steering: {steering}");
	assert_eq!(steering["command"], "set_steering_mode");
	let state_after = rpc
		.request("state-2", json!({"type": "get_state"}))
		.await
		.expect("get_state after steering");
	assert_eq!(state_after["success"], true, "state_after: {state_after}");
	assert_eq!(state_after["data"]["steeringMode"], "all");

	let prompt_response = rpc
		.request("prompt-1", json!({"type": "prompt", "message": "hello rpc mode"}))
		.await
		.expect("prompt response");
	assert_eq!(prompt_response["success"], true, "prompt: {prompt_response}");
	assert_eq!(prompt_response["command"], "prompt");
	assert_eq!(prompt_response["data"]["disposition"], "started");

	let settled = rpc.wait_for_event("agent_settled").await.expect("agent_settled event");
	assert_eq!(settled["aborted"], false);
	let event_types: Vec<&str> = rpc.events.iter().filter_map(|event| event["type"].as_str()).collect();
	for expected in [
		"agent_start",
		"message_start",
		"message_update",
		"message_end",
		"agent_end",
	] {
		assert!(
			event_types.contains(&expected),
			"missing RPC event {expected} in {event_types:?}"
		);
	}
	let message_end = rpc
		.events
		.iter()
		.find(|event| event["type"] == "message_end" && event["message"]["role"] == "assistant")
		.unwrap_or_else(|| panic!("missing RPC assistant message_end in {:?}", rpc.events));
	assert!(
		message_text(&message_end["message"]).contains("Mock RPC reply"),
		"message_end: {message_end}"
	);
	let requests = server.requests();
	assert_eq!(requests.len(), 1, "requests: {requests:?}");
	assert_chat_request(&requests[0], "hello rpc mode");

	let messages = rpc
		.request("messages-1", json!({"type": "get_messages"}))
		.await
		.expect("get_messages response");
	assert_eq!(messages["success"], true, "messages: {messages}");
	let message_list = messages["data"]["messages"].as_array().expect("messages array");
	assert!(
		message_list
			.iter()
			.any(|message| message["role"] == "user" && message_text(message).contains("hello rpc mode")),
		"missing user message: {messages}"
	);
	assert!(
		message_list
			.iter()
			.any(|message| message["role"] == "assistant" && message_text(message).contains("Mock RPC reply")),
		"missing assistant message: {messages}"
	);

	let abort = rpc
		.request("abort-1", json!({"type": "abort"}))
		.await
		.expect("abort response");
	assert_eq!(abort["success"], true, "abort: {abort}");
	assert_eq!(abort["command"], "abort");

	let (code, stderr) = rpc.finish(15_000).await;
	assert_eq!(code, 0, "rpc shutdown failed: stderr={stderr:?}");
}

#[tokio::test]
async fn cli_version_help_and_flag_errors() {
	let server = MockOpenAiServer::start("unused").await;
	let fixture = CliFixture::new("cli-flags", &server.base_url);

	let version = run_cli(&fixture, &["--version"]).await;
	assert_eq!(version.status.code(), Some(0));
	assert_eq!(
		String::from_utf8_lossy(&version.stdout).trim(),
		env!("CARGO_PKG_VERSION")
	);

	let help = run_cli(&fixture, &["--help"]).await;
	let stdout = String::from_utf8_lossy(&help.stdout);
	let stderr = String::from_utf8_lossy(&help.stderr);
	assert_eq!(help.status.code(), Some(0), "help failed: stderr={stderr}");
	for needle in [
		"rusty - AI coding assistant with read, bash, edit, write tools",
		"Usage:\n  rusty [options] [--] [@files...] [messages...]",
		"Commands:",
		"rusty update [source|self|rusty]",
		"rusty config [-l]",
		"rusty auth <command>",
		"--mode <mode>                  Output mode: text (default), json, or rpc",
		"RUSTY_CODING_AGENT_DIR",
		"RUSTY_OFFLINE",
		"Built-in Tool Names:",
	] {
		assert!(stdout.contains(needle), "help missing {needle:?}: {stdout}");
	}
	assert!(!stdout.contains("PI_OFFLINE"), "help must not mention PI_*");
	assert!(!stdout.contains(".pi/"), "help must not mention .pi paths");
	assert!(!stdout.contains('$'), "help must not contain stray $ markers: {stdout}");
	assert!(stdout.contains("overrides RUSTY_CODING_AGENT_SESSION_DIR and the sessionDir setting"));
	assert!(stdout.contains("overrides RUSTY_CODING_AGENT_DIR)"));
	assert!(stdout.contains("rusty --export ~/.rusty/agent/sessions/--path--/session.jsonl"));
	assert!(!stderr.contains("Usage:"), "stderr: {stderr}");

	let invalid_mode = run_cli(&fixture, &["--mode", "xml"]).await;
	assert_eq!(invalid_mode.status.code(), Some(1));
	assert!(String::from_utf8_lossy(&invalid_mode.stdout).is_empty());
	assert!(
		String::from_utf8_lossy(&invalid_mode.stderr)
			.contains("Error: Invalid mode \"xml\". Valid values: text, json, rpc")
	);

	let unknown_short = run_cli(&fixture, &["-x"]).await;
	assert_eq!(unknown_short.status.code(), Some(1));
	assert!(String::from_utf8_lossy(&unknown_short.stderr).contains("Error: Unknown option: -x"));

	let invalid_tools = run_cli(&fixture, &["--tools", "read,+write"]).await;
	assert_eq!(invalid_tools.status.code(), Some(1));
	assert!(
		String::from_utf8_lossy(&invalid_tools.stderr)
			.contains("--tools: tool names cannot be mixed with +name or -name entries")
	);

	let missing_name = run_cli(&fixture, &["--name"]).await;
	assert_eq!(missing_name.status.code(), Some(1));
	assert!(String::from_utf8_lossy(&missing_name.stderr).contains("Error: --name requires a value"));

	let missing_agent_dir = run_cli(&fixture, &["--agent-dir"]).await;
	assert_eq!(missing_agent_dir.status.code(), Some(1));
	assert!(String::from_utf8_lossy(&missing_agent_dir.stderr).contains("Error: --agent-dir requires a directory"));

	let invalid_tui = run_cli(&fixture, &["--tui-mode", "nope"]).await;
	assert_eq!(invalid_tui.status.code(), Some(1));
	assert!(
		String::from_utf8_lossy(&invalid_tui.stderr)
			.contains("Invalid TUI mode \"nope\". Valid values: regular, fullscreen")
	);

	let fork_conflict = run_cli(&fixture, &["--fork", "abc", "--continue"]).await;
	assert_eq!(fork_conflict.status.code(), Some(1));
	assert!(
		String::from_utf8_lossy(&fork_conflict.stderr).contains("Error: --fork cannot be combined with --continue")
	);

	let session_id_conflict = run_cli(&fixture, &["--session-id", "abc", "--resume"]).await;
	assert_eq!(session_id_conflict.status.code(), Some(1));
	assert!(
		String::from_utf8_lossy(&session_id_conflict.stderr)
			.contains("Error: --session-id cannot be combined with --resume")
	);

	let unknown_session = run_cli(&fixture, &["--session", "no-such-session-id"]).await;
	assert_eq!(unknown_session.status.code(), Some(1));
	assert!(
		String::from_utf8_lossy(&unknown_session.stderr).contains("No session found matching 'no-such-session-id'")
	);

	// Metadata commands with a protocol output mode route help to stderr and leave stdout empty.
	let json_help = run_cli(&fixture, &["--mode", "json", "--help"]).await;
	assert_eq!(json_help.status.code(), Some(0));
	assert!(
		String::from_utf8_lossy(&json_help.stdout).is_empty(),
		"stdout should stay empty: {}",
		String::from_utf8_lossy(&json_help.stdout)
	);
	assert!(String::from_utf8_lossy(&json_help.stderr).contains("Usage:"));

	let rpc_file_arg = run_cli(&fixture, &["--mode", "rpc", "@notes.md"]).await;
	assert_eq!(rpc_file_arg.status.code(), Some(1));
	assert!(
		String::from_utf8_lossy(&rpc_file_arg.stderr).contains("Error: @file arguments are not supported in RPC mode")
	);
}

#[tokio::test]
async fn cli_command_surface_config_update_and_unsupported_commands() {
	let server = MockOpenAiServer::start("unused").await;
	let fixture = CliFixture::new("cli-commands", &server.base_url);

	let config_help = run_cli(&fixture, &["config", "--help"]).await;
	let stdout = String::from_utf8_lossy(&config_help.stdout);
	assert_eq!(config_help.status.code(), Some(0));
	for needle in [
		"Usage:\n  rusty config [-l] [--approve|--no-approve]",
		"Open the resource configuration TUI to enable or disable package resources.",
		"~/.rusty/agent/settings.json",
		"Press Tab in the TUI to switch between global and project-local modes.",
		"-l, --local       Edit project overrides (.rusty/settings.json)",
		"-a, --approve     Trust project-local files for this command with -l",
		"-na, --no-approve Ignore project-local files for this command with -l",
	] {
		assert!(stdout.contains(needle), "config help missing {needle:?}: {stdout}");
	}
	assert!(String::from_utf8_lossy(&config_help.stderr).is_empty());

	let config_unknown = run_cli(&fixture, &["config", "--bogus"]).await;
	assert_eq!(config_unknown.status.code(), Some(1));
	let stderr = String::from_utf8_lossy(&config_unknown.stderr);
	assert!(stderr.contains("Unknown option --bogus for \"config\"."));
	assert!(stderr.contains("Use \"rusty --help\" or \"rusty config [-l] [--approve|--no-approve]\"."));

	let config_extra = run_cli(&fixture, &["config", "extra"]).await;
	assert_eq!(config_extra.status.code(), Some(1));
	let stderr = String::from_utf8_lossy(&config_extra.stderr);
	assert!(stderr.contains("Unexpected argument extra."));
	assert!(stderr.contains("Usage: rusty config [-l] [--approve|--no-approve]"));

	let update_help = run_cli(&fixture, &["update", "--models", "--help"]).await;
	assert_eq!(update_help.status.code(), Some(0));
	let stdout = String::from_utf8_lossy(&update_help.stdout);
	assert!(stdout.contains("Update Rusty or model catalogs."));
	assert!(stdout.contains("rusty update [self|rusty] [--self|--models] [--approve|--no-approve] [--force]"));
	assert!(
		!stdout.contains("--extensions"),
		"extension updates are out of scope: {stdout}"
	);
	assert!(
		!stdout.contains("installed packages"),
		"extension updates are out of scope: {stdout}"
	);

	let update_models = run_cli(&fixture, &["update", "--models"]).await;
	let stdout = String::from_utf8_lossy(&update_models.stdout);
	let stderr = String::from_utf8_lossy(&update_models.stderr);
	assert_eq!(update_models.status.code(), Some(0), "stdout={stdout} stderr={stderr}");
	assert_eq!(stdout.trim(), "Model catalogs refreshed");
	assert!(stderr.is_empty(), "stderr={stderr}");

	let update_conflict = run_cli(&fixture, &["update", "--models", "--self"]).await;
	assert_eq!(update_conflict.status.code(), Some(1));
	let stderr = String::from_utf8_lossy(&update_conflict.stderr);
	assert!(stderr.contains("--models cannot be combined with --self"));
	assert!(stderr.contains("Usage: rusty update [self|rusty] [--self|--models] [--approve|--no-approve] [--force]"));
	let update_source_conflict = run_cli(&fixture, &["update", "--models", "self"]).await;
	assert_eq!(update_source_conflict.status.code(), Some(1));
	assert!(
		String::from_utf8_lossy(&update_source_conflict.stderr)
			.contains("--models cannot be combined with a positional source")
	);

	let update_self_offline = run_cli(&fixture, &["update", "--self"]).await;
	assert_eq!(update_self_offline.status.code(), Some(1));
	assert!(
		String::from_utf8_lossy(&update_self_offline.stderr)
			.contains("Error: Could not determine latest rusty version.")
	);

	let update_extensions = run_cli(&fixture, &["update", "--extensions"]).await;
	assert_eq!(update_extensions.status.code(), Some(1));
	let stderr = String::from_utf8_lossy(&update_extensions.stderr);
	assert!(stderr.contains("Unknown option --extensions for \"update\"."));
	assert!(stderr.contains("Use \"rusty --help\" or \"rusty update [self|rusty]"));

	let install = run_cli(&fixture, &["install", "npm:foo"]).await;
	assert_eq!(install.status.code(), Some(1));
	assert!(
		String::from_utf8_lossy(&install.stderr)
			.contains("Error: Package management is not supported: Rusty only loads local .js extensions.")
	);

	let install_missing = run_cli(&fixture, &["install", "--help"]).await;
	assert_eq!(install_missing.status.code(), Some(1));
	assert!(
		String::from_utf8_lossy(&install_missing.stderr)
			.contains("Error: Package management is not supported: Rusty only loads local .js extensions.")
	);

	let list = run_cli(&fixture, &["list"]).await;
	assert_eq!(list.status.code(), Some(1));
	assert!(
		String::from_utf8_lossy(&list.stderr)
			.contains("Error: Package management is not supported: Rusty only loads local .js extensions.")
	);

	let list_unknown = run_cli(&fixture, &["list", "--bogus"]).await;
	assert_eq!(list_unknown.status.code(), Some(1));
	assert!(
		String::from_utf8_lossy(&list_unknown.stderr)
			.contains("Error: Package management is not supported: Rusty only loads local .js extensions.")
	);

	let mcp = run_cli(&fixture, &["mcp", "status"]).await;
	assert_eq!(mcp.status.code(), Some(1));
	assert!(
		String::from_utf8_lossy(&mcp.stderr)
			.contains("Error: MCP is not supported: Rusty has no built-in MCP extension.")
	);

	// `config -l` refuses to edit a project that has trust-requiring resources without approval.
	let project_config_dir = fixture.project.join(".rusty");
	std::fs::create_dir_all(&project_config_dir).unwrap();
	std::fs::write(project_config_dir.join("settings.json"), "{}").unwrap();
	let config_untrusted = run_cli(&fixture, &["config", "-l", "--no-approve"]).await;
	assert_eq!(config_untrusted.status.code(), Some(1));
	assert!(
		String::from_utf8_lossy(&config_untrusted.stderr)
			.contains("Project is not trusted. Use --approve to modify local resource config.")
	);
}

#[tokio::test]
async fn cli_list_models_and_agent_dir_startup() {
	let server = MockOpenAiServer::start("unused").await;
	let fixture = CliFixture::new("list-models", &server.base_url);

	let listed = run_cli(&fixture, &["--list-models"]).await;
	let stdout = String::from_utf8_lossy(&listed.stdout);
	let stderr = String::from_utf8_lossy(&listed.stderr);
	assert_eq!(listed.status.code(), Some(0), "stderr={stderr}");
	assert!(stdout.contains("provider"), "stdout={stdout}");
	assert!(stdout.contains("mock-model"), "stdout={stdout}");
	assert!(stdout.contains("128K"), "stdout={stdout}");
	assert!(stdout.contains("4.1K"), "stdout={stdout}");
	assert!(
		!stdout.contains("mock/mock-model"),
		"model table should split provider and model"
	);
	assert!(stderr.is_empty(), "stderr={stderr}");

	let searched = run_cli(&fixture, &["--list-models", "mock-model"]).await;
	assert_eq!(searched.status.code(), Some(0));
	assert!(String::from_utf8_lossy(&searched.stdout).contains("mock-model"));
	let no_match = run_cli(&fixture, &["--list-models", "nomatch-xyz"]).await;
	assert_eq!(no_match.status.code(), Some(0));
	assert!(String::from_utf8_lossy(&no_match.stdout).contains("No models matching \"nomatch-xyz\""));

	// --agent-dir resolves relative to the cwd and makes models.json there readable.
	let agent_dir = fixture.project.join("agent");
	std::fs::create_dir_all(&agent_dir).unwrap();
	let models = json!({
		"providers": {
			"local": {
				"baseUrl": "http://127.0.0.1:9/v1",
				"api": "openai-completions",
				"apiKey": "test",
				"models": [{ "id": "agent-dir-model" }]
			}
		}
	});
	std::fs::write(agent_dir.join("models.json"), serde_json::to_string(&models).unwrap()).unwrap();
	let agent_dir_result = run_cli(&fixture, &["--list-models", "agent-dir", "--agent-dir", "agent"]).await;
	let stdout = String::from_utf8_lossy(&agent_dir_result.stdout);
	let stderr = String::from_utf8_lossy(&agent_dir_result.stderr);
	assert_eq!(agent_dir_result.status.code(), Some(0), "stderr={stderr}");
	assert!(stdout.contains("agent-dir-model"), "stdout={stdout}");
	assert!(stderr.is_empty(), "stderr={stderr}");
}

#[tokio::test]
async fn cli_auth_check_print_and_help() {
	let server = MockOpenAiServer::start("unused").await;
	let fixture = CliFixture::new("auth-cli", &server.base_url);
	fixture.write_agent_file("auth.json", r#"{"openai":{"type":"api_key","key":"sk-check-key"}}"#);

	let help = run_cli(&fixture, &["auth", "--help"]).await;
	let stdout = String::from_utf8_lossy(&help.stdout);
	assert_eq!(help.status.code(), Some(0));
	for needle in [
		"Usage:\n  rusty auth login <provider> [--api-key] [--no-browser]",
		"rusty auth logout <provider>",
		"rusty auth print-api-key [--provider <provider>] [--model <model>]",
		"rusty auth print-bearer-token [--provider <provider>] [--model <model>] [--min-expiry <duration>]",
		"rusty auth check [--provider <provider>] [--model <model>] [--json] [--credentials] [--no-refresh]",
		"Credentials are stored in ~/.rusty/agent/auth.json.",
	] {
		assert!(stdout.contains(needle), "auth help missing {needle:?}: {stdout}");
	}
	assert!(!stdout.contains(".pi/"), "auth help must not mention .pi");

	let login_usage = run_cli(&fixture, &["auth", "login"]).await;
	assert_eq!(login_usage.status.code(), Some(1));
	assert_eq!(
		String::from_utf8_lossy(&login_usage.stderr).trim(),
		"Usage: rusty auth login <provider> [--api-key] [--no-browser]"
	);

	let login_conflict = run_cli(&fixture, &["auth", "login", "openai", "--api-key", "--no-browser"]).await;
	assert_eq!(login_conflict.status.code(), Some(1));
	assert!(
		String::from_utf8_lossy(&login_conflict.stderr)
			.contains("--no-browser only applies to account sign-in; omit it with --api-key.")
	);

	let login_unknown = run_cli(&fixture, &["auth", "login", "nope"]).await;
	assert_eq!(login_unknown.status.code(), Some(1));
	let stderr = String::from_utf8_lossy(&login_unknown.stderr);
	let lines: Vec<&str> = stderr.lines().collect();
	assert_eq!(lines.first().copied(), Some("Unknown provider \"nope\"."));
	assert!(
		lines
			.get(1)
			.is_some_and(|line| line.starts_with("Providers:") && line.contains("openai")),
		"stderr={stderr}"
	);

	let login_non_tty = run_cli(&fixture, &["auth", "login", "openai"]).await;
	assert_eq!(login_non_tty.status.code(), Some(1));
	assert!(
		String::from_utf8_lossy(&login_non_tty.stderr)
			.contains("\"rusty auth login <provider> [--api-key] [--no-browser]\" requires an interactive terminal")
	);

	let check = run_cli(&fixture, &["auth", "check", "--provider", "openai"]).await;
	assert_eq!(
		check.status.code(),
		Some(0),
		"stderr={}",
		String::from_utf8_lossy(&check.stderr)
	);
	assert_eq!(String::from_utf8_lossy(&check.stdout).trim(), "ready");

	let check_json = run_cli(&fixture, &["auth", "check", "--provider", "openai", "--json"]).await;
	assert_eq!(check_json.status.code(), Some(0));
	let value: Value = serde_json::from_str(String::from_utf8_lossy(&check_json.stdout).trim()).unwrap();
	assert_eq!(
		value,
		json!({"status": "ready", "provider": "openai", "authType": "api_key"})
	);

	let check_credentials = run_cli(&fixture, &["auth", "check", "--provider", "openai", "--credentials"]).await;
	assert_eq!(check_credentials.status.code(), Some(0));
	assert_eq!(
		String::from_utf8_lossy(&check_credentials.stdout).trim(),
		"sk-check-key"
	);

	let check_unknown = run_cli(&fixture, &["auth", "check", "--provider", "unknown-provider"]).await;
	assert_eq!(check_unknown.status.code(), Some(1));
	assert_eq!(String::from_utf8_lossy(&check_unknown.stdout).trim(), "not_ready");
	assert!(
		String::from_utf8_lossy(&check_unknown.stderr).is_empty(),
		"stderr={}",
		String::from_utf8_lossy(&check_unknown.stderr)
	);

	let check_missing = run_cli(&fixture, &["auth", "check"]).await;
	assert_eq!(check_missing.status.code(), Some(2));
	assert!(
		String::from_utf8_lossy(&check_missing.stderr)
			.contains("Error: Auth checks require --provider <provider> or --model <model>")
	);

	let check_bad_option = run_cli(&fixture, &["auth", "check", "--provider", "openai", "--credentails"]).await;
	assert_eq!(check_bad_option.status.code(), Some(1));
	let stderr = String::from_utf8_lossy(&check_bad_option.stderr);
	assert!(stderr.contains("Unknown option --credentails for \"auth check\"."));
	assert!(stderr.contains(
		"Use \"rusty --help\" or \"rusty auth check --provider <provider> [--json] [--credentials] [--no-refresh]\"."
	));

	let print_key = run_cli(&fixture, &["auth", "print-api-key", "--provider", "openai"]).await;
	assert_eq!(print_key.status.code(), Some(0));
	assert_eq!(String::from_utf8_lossy(&print_key.stdout).trim(), "sk-check-key");

	let print_bearer_wrong_type = run_cli(&fixture, &["auth", "print-bearer-token", "--provider", "openai"]).await;
	assert_eq!(print_bearer_wrong_type.status.code(), Some(1));
	assert!(
		String::from_utf8_lossy(&print_bearer_wrong_type.stderr)
			.contains("Error: Provider \"openai\" is not configured with an OAuth bearer token")
	);

	let unknown_command = run_cli(&fixture, &["auth", "print-nothing"]).await;
	assert_eq!(unknown_command.status.code(), Some(1));
	assert!(
		String::from_utf8_lossy(&unknown_command.stderr).contains("Error: Unknown auth command \"print-nothing\".")
	);
}

#[tokio::test]
async fn cli_auth_logout_removes_stored_credentials() {
	let server = MockOpenAiServer::start("unused").await;
	let fixture = CliFixture::new("auth-logout-cli", &server.base_url);
	fixture.write_agent_file("auth.json", r#"{"openai":{"type":"api_key","key":"sk-check-key"}}"#);

	let unknown = run_cli(&fixture, &["auth", "logout", "nope"]).await;
	assert_eq!(unknown.status.code(), Some(1));
	let stderr = String::from_utf8_lossy(&unknown.stderr);
	assert!(stderr.contains("Unknown provider \"nope\"."));
	assert!(stderr.contains("Stored credentials: openai"));

	let logout = run_cli(&fixture, &["auth", "logout", "OpenAI"]).await;
	assert_eq!(
		logout.status.code(),
		Some(0),
		"stderr={}",
		String::from_utf8_lossy(&logout.stderr)
	);
	assert_eq!(
		String::from_utf8_lossy(&logout.stdout).trim(),
		"Removed stored API key for OpenAI. Environment variables and models.json config are unchanged."
	);
	let stored: Value =
		serde_json::from_str(&std::fs::read_to_string(fixture.agent_dir().join("auth.json")).unwrap()).unwrap();
	assert!(stored.get("openai").is_none(), "auth.json after logout: {stored}");

	let logout_again = run_cli(&fixture, &["auth", "logout", "openai"]).await;
	assert_eq!(logout_again.status.code(), Some(0));
	assert_eq!(
		String::from_utf8_lossy(&logout_again.stdout).trim(),
		"No stored credentials for OpenAI. Environment variables and models.json config are unchanged."
	);
}

#[tokio::test]
async fn cli_session_name_is_applied_before_model_validation() {
	let server = MockOpenAiServer::start("unused").await;
	let fixture = CliFixture::new("startup-name", &server.base_url);
	let timestamp = "2026-01-01T00:00:00.000Z";
	let session_file = fixture.root.join("session.jsonl");
	let lines = [
		json!({
			"type": "session",
			"version": 3,
			"id": "existing-session",
			"timestamp": timestamp,
			"cwd": fixture.project.to_string_lossy()
		}),
		json!({
			"type": "message",
			"id": "assistant-1",
			"parentId": null,
			"timestamp": timestamp,
			"message": {
				"role": "assistant",
				"content": [{"type": "text", "text": "hello"}],
				"provider": "mock",
				"model": "mock-model",
				"timestamp": 0
			}
		}),
	];
	let content: String = lines
		.iter()
		.map(|line| format!("{}\n", serde_json::to_string(line).unwrap()))
		.collect();
	std::fs::write(&session_file, content).unwrap();

	let path = session_file.to_string_lossy().into_owned();
	let result = run_cli(
		&fixture,
		&[
			"--session",
			&path,
			"--name",
			"  CLI Named Session  ",
			"--model",
			"missing-model",
			"-p",
			"hi",
		],
	)
	.await;
	assert_eq!(
		result.status.code(),
		Some(1),
		"stdout={} stderr={}",
		String::from_utf8_lossy(&result.stdout),
		String::from_utf8_lossy(&result.stderr)
	);
	let names: Vec<String> = read_jsonl(&session_file)
		.into_iter()
		.filter(|entry| entry["type"] == "session_info")
		.map(|entry| entry["name"].as_str().unwrap_or("").to_string())
		.collect();
	assert_eq!(names, vec!["CLI Named Session".to_string()]);
}

#[tokio::test]
async fn cli_session_id_metadata_and_persistence() {
	let server = MockOpenAiServer::start("Persisted reply").await;
	let fixture = CliFixture::new("session-id", &server.base_url);

	let metadata = run_cli(&fixture, &["--session-id", "read-only-help", "--help"]).await;
	assert_eq!(metadata.status.code(), Some(0));
	assert!(session_file_with_id(&fixture, "read-only-help").is_none());

	let args = [
		"--offline",
		"--provider",
		"mock",
		"--model",
		"mock-model",
		"--session-id",
		"persist-id",
		"-p",
		"first session prompt",
	];
	let first = run_cli(&fixture, &args).await;
	let stdout = String::from_utf8_lossy(&first.stdout);
	let stderr = String::from_utf8_lossy(&first.stderr);
	assert_eq!(first.status.code(), Some(0), "stdout={stdout} stderr={stderr}");
	assert_eq!(stdout.trim_end(), "Persisted reply");
	assert!(
		stderr.contains("Warning: No project session found with id 'persist-id'; creating a new session with that id."),
		"stderr={stderr}"
	);
	let file = session_file_with_id(&fixture, "persist-id").expect("persisted session file");
	let entries = read_jsonl(&file);
	assert_eq!(entries.first().map(|entry| &entry["type"]), Some(&json!("session")));
	assert!(entries.iter().any(|entry| entry["type"] == "message"
		&& entry["message"]["role"] == "user"
		&& message_text(&entry["message"]).contains("first session prompt")));

	let second_args = [
		"--offline",
		"--provider",
		"mock",
		"--model",
		"mock-model",
		"--session-id",
		"persist-id",
		"-p",
		"second session prompt",
	];
	let second = run_cli(&fixture, &second_args).await;
	let stderr = String::from_utf8_lossy(&second.stderr);
	assert_eq!(second.status.code(), Some(0), "stderr={stderr}");
	assert!(!stderr.contains("creating a new session"), "stderr={stderr}");
	assert_eq!(session_file_with_id(&fixture, "persist-id").as_ref(), Some(&file));
	let entries = read_jsonl(&file);
	assert_eq!(
		entries.iter().filter(|entry| entry["type"] == "session").count(),
		1,
		"session header should be written once"
	);
	assert!(entries.iter().any(|entry| entry["type"] == "message"
		&& entry["message"]["role"] == "user"
		&& message_text(&entry["message"]).contains("second session prompt")));
	let fork_conflict = run_cli(
		&fixture,
		&[
			"--offline",
			"--provider",
			"mock",
			"--model",
			"mock-model",
			"--fork",
			"persist-id",
			"--session-id",
			"persist-id",
			"-p",
			"should fail",
		],
	)
	.await;
	assert_eq!(fork_conflict.status.code(), Some(1));
	assert!(String::from_utf8_lossy(&fork_conflict.stderr).contains("Session already exists with id 'persist-id'"));
	let requests = server.requests();
	assert_eq!(requests.len(), 2, "requests: {requests:?}");
	assert_chat_request(&requests[0], "first session prompt");
	assert_chat_request(&requests[1], "second session prompt");
}

#[tokio::test]
async fn cli_print_stdin_files_and_multiple_messages() {
	let server = MockOpenAiServer::start("File reply").await;
	let fixture = CliFixture::new("files", &server.base_url);
	std::fs::write(fixture.project.join("notes.md"), "file body contents").unwrap();
	let output = run_cli_with_stdin(
		&fixture,
		&[
			"--offline",
			"--provider",
			"mock",
			"--model",
			"mock-model",
			"-p",
			"@notes.md",
			"summarize this",
		],
		Some("stdin content\n"),
	)
	.await;
	let stdout = String::from_utf8_lossy(&output.stdout);
	let stderr = String::from_utf8_lossy(&output.stderr);
	assert_eq!(output.status.code(), Some(0), "stdout={stdout} stderr={stderr}");
	assert_eq!(stdout.trim_end(), "File reply");
	let requests = server.requests();
	assert_eq!(requests.len(), 1, "requests: {requests:?}");
	assert_chat_request(&requests[0], "file body contents");
	let body: Value = serde_json::from_slice(&requests[0].body).unwrap();
	let prompt_text = body["messages"]
		.as_array()
		.unwrap()
		.iter()
		.filter(|message| message["role"] == "user")
		.map(|message| text_of_content(&message["content"]))
		.collect::<Vec<_>>()
		.join("\n");
	assert!(prompt_text.contains("stdin content"), "prompt: {prompt_text}");
	assert!(prompt_text.contains("summarize this"), "prompt: {prompt_text}");
	assert!(prompt_text.contains("notes.md"), "prompt: {prompt_text}");

	let multi_server = MockOpenAiServer::start("Multi reply").await;
	let multi_fixture = CliFixture::new("multi", &multi_server.base_url);
	let output = run_cli(
		&multi_fixture,
		&[
			"--offline",
			"--provider",
			"mock",
			"--model",
			"mock-model",
			"-p",
			"first question",
			"second question",
		],
	)
	.await;
	let stdout = String::from_utf8_lossy(&output.stdout);
	let stderr = String::from_utf8_lossy(&output.stderr);
	assert_eq!(output.status.code(), Some(0), "stdout={stdout} stderr={stderr}");
	assert_eq!(stdout.trim_end(), "Multi reply");
	let requests = multi_server.requests();
	assert_eq!(requests.len(), 2, "requests: {requests:?}");
	assert_chat_request(&requests[0], "first question");
	assert_chat_request(&requests[1], "second question");
	let second_body: Value = serde_json::from_slice(&requests[1].body).unwrap();
	let second_users: Vec<String> = second_body["messages"]
		.as_array()
		.unwrap()
		.iter()
		.filter(|message| message["role"] == "user")
		.map(|message| text_of_content(&message["content"]))
		.collect();
	assert!(
		second_users.iter().any(|text| text.contains("first question")),
		"users: {second_users:?}"
	);
	assert!(
		second_users.iter().any(|text| text.contains("second question")),
		"users: {second_users:?}"
	);
}

#[tokio::test]
async fn print_mode_truncation_and_provider_error_exit_non_zero() {
	let length_server = MockOpenAiServer::start_length("Partial answer").await;
	let fixture = CliFixture::new("print-length", &length_server.base_url);
	// Disable recovery compaction/retry so the print-mode truncation/error branches see the raw
	// assistant message instead of AgentSession's overflow recovery omitting it.
	fixture.write_agent_file(
		"settings.json",
		&json!({"compaction": {"enabled": false}, "retry": {"enabled": false}}).to_string(),
	);
	let output = run_cli(
		&fixture,
		&[
			"--offline",
			"--provider",
			"mock",
			"--model",
			"mock-model",
			"-p",
			"length test",
		],
	)
	.await;
	let stdout = String::from_utf8_lossy(&output.stdout);
	let stderr = String::from_utf8_lossy(&output.stderr);
	assert_eq!(output.status.code(), Some(1), "stdout={stdout} stderr={stderr}");
	assert_eq!(stdout.trim_end(), "Partial answer");
	assert!(
		stderr.contains("Response was truncated: the model reached its output token limit."),
		"stderr={stderr}"
	);

	let error_server = MockOpenAiServer::start_error(500, r#"{"error":{"message":"provider failure"}}"#).await;
	let error_fixture = CliFixture::new("print-error", &error_server.base_url);
	error_fixture.write_agent_file(
		"settings.json",
		&json!({"compaction": {"enabled": false}, "retry": {"enabled": false}}).to_string(),
	);
	let output = run_cli(
		&error_fixture,
		&[
			"--offline",
			"--provider",
			"mock",
			"--model",
			"mock-model",
			"-p",
			"error test",
		],
	)
	.await;
	let stdout = String::from_utf8_lossy(&output.stdout);
	let stderr = String::from_utf8_lossy(&output.stderr);
	assert_eq!(output.status.code(), Some(1), "stdout={stdout} stderr={stderr}");
	assert!(stdout.is_empty(), "stdout={stdout}");
	assert!(!stderr.is_empty(), "expected provider error on stderr");
}

#[tokio::test]
async fn rpc_mode_extended_commands_and_session_file() {
	let server = MockOpenAiServer::start("Extended RPC reply").await;
	let fixture = CliFixture::new("rpc-extended", &server.base_url);
	fixture.set_mock_reasoning(true);
	let mut rpc = RpcProcess::spawn(
		&fixture,
		&[
			"--offline",
			"--mode",
			"rpc",
			"--provider",
			"mock",
			"--model",
			"mock-model",
		],
	)
	.await;

	let text = rpc
		.request("last-0", json!({"type": "get_last_assistant_text"}))
		.await
		.expect("initial get_last_assistant_text");
	assert_eq!(text["success"], true);
	assert_eq!(text["command"], "get_last_assistant_text");
	assert_eq!(
		text["data"],
		json!({}),
		"no assistant text should omit the text key: {text}"
	);

	let levels = rpc
		.request("levels-1", json!({"type": "get_available_thinking_levels"}))
		.await
		.expect("levels response");
	assert_eq!(levels["success"], true);
	let level_list = levels["data"]["levels"].as_array().expect("levels array");
	assert!(!level_list.is_empty());
	assert!(level_list.iter().any(|level| level == "high"), "levels: {level_list:?}");

	let initial_state = rpc
		.request("state-0", json!({"type": "get_state"}))
		.await
		.expect("get_state");
	assert_eq!(initial_state["data"]["messageCount"], 0);
	let initial_thinking = initial_state["data"]["thinkingLevel"]
		.as_str()
		.unwrap_or("")
		.to_string();
	let _ = initial_thinking;

	let think = rpc
		.request("think-1", json!({"type": "set_thinking_level", "level": "high"}))
		.await
		.expect("set_thinking_level");
	assert_eq!(think["success"], true);
	assert_eq!(think["command"], "set_thinking_level");
	let state_after_think = rpc
		.request("state-1", json!({"type": "get_state"}))
		.await
		.expect("get_state after think");
	assert_eq!(state_after_think["data"]["thinkingLevel"], "high");
	let cycled = rpc
		.request("cycle-think", json!({"type": "cycle_thinking_level"}))
		.await
		.expect("cycle_thinking_level");
	assert_eq!(cycled["success"], true);
	if let Some(level) = cycled["data"]["level"].as_str() {
		assert!(
			level_list.iter().any(|entry| entry == level),
			"cycled level {level} not in {level_list:?}"
		);
	} else {
		assert!(cycled["data"].is_null(), "unexpected cycle data: {cycled}");
	}

	let models = rpc
		.request("models-1", json!({"type": "get_available_models"}))
		.await
		.expect("get_available_models");
	assert_eq!(models["success"], true);
	let model_list = models["data"]["models"].as_array().expect("models array");
	let mock_model = model_list
		.iter()
		.find(|model| model["provider"] == "mock" && model["id"] == "mock-model")
		.unwrap_or_else(|| panic!("missing mock model: {model_list:?}"));
	assert!(mock_model["contextWindow"].as_f64().unwrap_or(0.0) > 0.0);
	assert!(mock_model["reasoning"].is_boolean());

	let bad_model = rpc
		.request(
			"model-bad",
			json!({"type": "set_model", "provider": "bogus", "modelId": "x"}),
		)
		.await
		.expect("set_model unknown");
	assert_eq!(bad_model["success"], false);
	assert_eq!(bad_model["command"], "set_model");
	assert_eq!(bad_model["error"], "Model not found: bogus/x");
	let set_model = rpc
		.request(
			"model-ok",
			json!({"type": "set_model", "provider": "mock", "modelId": "mock-model"}),
		)
		.await
		.expect("set_model");
	assert_eq!(set_model["success"], true);
	assert_eq!(set_model["data"]["provider"], "mock");
	assert_eq!(set_model["data"]["id"], "mock-model");

	for (id, command) in [
		("fu-1", json!({"type": "set_follow_up_mode", "mode": "all"})),
		("ac-1", json!({"type": "set_auto_compaction", "enabled": false})),
		("ar-1", json!({"type": "set_auto_retry", "enabled": false})),
	] {
		let response = rpc.request(id, command).await.expect("mode command");
		assert_eq!(response["success"], true, "response: {response}");
	}
	let state_modes = rpc
		.request("state-modes", json!({"type": "get_state"}))
		.await
		.expect("state modes");
	assert_eq!(state_modes["data"]["followUpMode"], "all");
	assert_eq!(state_modes["data"]["autoCompactionEnabled"], false);

	let empty_name = rpc
		.request("name-empty", json!({"type": "set_session_name", "name": "   "}))
		.await
		.expect("empty name");
	assert_eq!(empty_name["success"], false);
	assert_eq!(empty_name["error"], "Session name cannot be empty");
	let name = rpc
		.request(
			"name-1",
			json!({"type": "set_session_name", "name": "  my-test-session  "}),
		)
		.await
		.expect("set name");
	assert_eq!(name["success"], true);
	let state_name = rpc
		.request("state-name", json!({"type": "get_state"}))
		.await
		.expect("state name");
	assert_eq!(state_name["data"]["sessionName"], "my-test-session");

	let unknown = rpc
		.request("unknown", json!({"type": "bogus"}))
		.await
		.expect("unknown command");
	assert_eq!(unknown["success"], false);
	assert_eq!(unknown["command"], "bogus");
	assert_eq!(unknown["error"], "Unknown command: bogus");

	let stats_before = rpc
		.request("stats-before", json!({"type": "get_session_stats"}))
		.await
		.expect("stats before");
	assert_eq!(stats_before["success"], true);
	assert_eq!(stats_before["data"]["userMessages"], 0);
	assert_eq!(stats_before["data"]["assistantMessages"], 0);
	assert_eq!(stats_before["data"]["cost"], 0);
	let session_id = stats_before["data"]["sessionId"]
		.as_str()
		.expect("session id")
		.to_string();

	let prompt = rpc
		.request("prompt-1", json!({"type": "prompt", "message": "hello extended rpc"}))
		.await
		.expect("prompt response");
	assert_eq!(prompt["success"], true);
	assert_eq!(prompt["command"], "prompt");
	assert_eq!(prompt["data"]["disposition"], "started");
	let settled = rpc.wait_for_event("agent_settled").await.expect("agent_settled");
	assert_eq!(settled["aborted"], false);
	let event_types: Vec<&str> = rpc.events.iter().filter_map(|event| event["type"].as_str()).collect();
	for expected in [
		"agent_start",
		"message_start",
		"message_update",
		"message_end",
		"agent_end",
	] {
		assert!(event_types.contains(&expected), "missing {expected} in {event_types:?}");
	}
	let message_update = rpc
		.events
		.iter()
		.find(|event| event["type"] == "message_update")
		.expect("message_update");
	assert!(message_update["usage"].is_object());
	assert!(
		message_update["assistantMessageEvent"].get("partial").is_none(),
		"message_update: {message_update}"
	);

	let text = rpc
		.request("last-1", json!({"type": "get_last_assistant_text"}))
		.await
		.expect("last text");
	assert_eq!(text["success"], true);
	assert!(
		text["data"]["text"]
			.as_str()
			.unwrap_or("")
			.contains("Extended RPC reply"),
		"text: {text}"
	);

	let stats_after = rpc
		.request("stats-after", json!({"type": "get_session_stats"}))
		.await
		.expect("stats after");
	assert_eq!(stats_after["success"], true);
	assert!(stats_after["data"]["userMessages"].as_u64().unwrap_or(0) >= 1);
	assert!(stats_after["data"]["assistantMessages"].as_u64().unwrap_or(0) >= 1);
	assert_eq!(stats_after["data"]["sessionId"], session_id);
	assert!(stats_after["data"]["sessionFile"].is_string());
	assert!(stats_after["data"]["tokens"].is_object());
	assert!(stats_after["data"]["contextUsage"].is_object());

	let messages = rpc
		.request("messages-1", json!({"type": "get_messages"}))
		.await
		.expect("get_messages");
	assert_eq!(messages["success"], true);
	let message_list = messages["data"]["messages"].as_array().expect("messages array");
	assert!(
		message_list
			.iter()
			.any(|message| message["role"] == "user" && message_text(message).contains("hello extended rpc"))
	);
	assert!(
		message_list
			.iter()
			.any(|message| message["role"] == "assistant" && message_text(message).contains("Extended RPC reply"))
	);

	let fork_messages = rpc
		.request("fork-msgs", json!({"type": "get_fork_messages"}))
		.await
		.expect("get_fork_messages");
	assert_eq!(fork_messages["success"], true);
	let fork_list = fork_messages["data"]["messages"].as_array().expect("fork messages");
	assert!(
		fork_list.iter().any(|message| message["entryId"].is_string()
			&& message["text"].as_str().unwrap_or("").contains("hello extended rpc")),
		"fork messages: {fork_list:?}"
	);

	let entries = rpc
		.request("entries-1", json!({"type": "get_entries"}))
		.await
		.expect("get_entries");
	assert_eq!(entries["success"], true);
	let entry_list = entries["data"]["entries"].as_array().expect("entries array");
	assert!(entry_list.len() >= 3, "entries: {entry_list:?}");
	assert!(entry_list.iter().all(|entry| entry["id"].is_string()));
	let leaf_id = entries["data"]["leafId"].as_str().expect("leaf id");
	assert_eq!(entry_list.last().unwrap()["id"], leaf_id);
	let first_id = entry_list[0]["id"].as_str().unwrap().to_string();
	let since = rpc
		.request("entries-since", json!({"type": "get_entries", "since": first_id}))
		.await
		.expect("get_entries since");
	assert_eq!(since["success"], true);
	let since_list = since["data"]["entries"].as_array().unwrap();
	assert_eq!(
		since_list.iter().map(|entry| entry["id"].clone()).collect::<Vec<_>>(),
		entry_list[1..]
			.iter()
			.map(|entry| entry["id"].clone())
			.collect::<Vec<_>>()
	);
	assert_eq!(since["data"]["leafId"], leaf_id);
	let missing_since = rpc
		.request(
			"entries-missing",
			json!({"type": "get_entries", "since": "nonexistent-id"}),
		)
		.await
		.expect("get_entries missing");
	assert_eq!(missing_since["success"], false);
	assert_eq!(missing_since["error"], "Entry not found: nonexistent-id");

	let tree = rpc
		.request("tree-1", json!({"type": "get_tree"}))
		.await
		.expect("get_tree");
	assert_eq!(tree["success"], true);
	assert_eq!(tree["data"]["leafId"], leaf_id);
	let tree_list = tree["data"]["tree"].as_array().expect("tree array");
	assert!(!tree_list.is_empty());

	let cleared = rpc
		.request("clear-1", json!({"type": "clear_queue"}))
		.await
		.expect("clear_queue");
	assert_eq!(cleared["success"], true);
	assert_eq!(cleared["data"], json!({"steering": [], "followUp": []}));

	let bash = rpc
		.request("bash-1", json!({"type": "bash", "command": "echo hello-bash"}))
		.await
		.expect("bash response");
	assert_eq!(bash["success"], true);
	assert_eq!(bash["command"], "bash");
	assert!(
		bash["data"]["output"].as_str().unwrap_or("").contains("hello-bash"),
		"bash: {bash}"
	);
	assert_eq!(bash["data"]["exitCode"], 0);
	assert_eq!(bash["data"]["cancelled"], false);
	assert_eq!(bash["data"]["truncated"], false);

	let session_file = session_files(&fixture)
		.into_iter()
		.next()
		.unwrap_or_else(|| panic!("expected a persisted session file under {:?}", fixture.agent_dir()));
	let file_entries = read_jsonl(&session_file);
	assert_eq!(
		file_entries.first().map(|entry| &entry["type"]),
		Some(&json!("session"))
	);
	assert_eq!(file_entries.first().map(|entry| &entry["id"]), Some(&json!(session_id)));
	assert!(file_entries.iter().any(|entry| entry["type"] == "message"
		&& entry["message"]["role"] == "user"
		&& message_text(&entry["message"]).contains("hello extended rpc")));
	assert!(
		file_entries
			.iter()
			.any(|entry| entry["type"] == "message" && entry["message"]["role"] == "assistant")
	);
	assert!(
		file_entries
			.iter()
			.any(|entry| entry["type"] == "session_info" && entry["name"] == "my-test-session")
	);

	let new_session = rpc
		.request("new-1", json!({"type": "new_session"}))
		.await
		.expect("new_session");
	assert_eq!(new_session["success"], true);
	assert_eq!(new_session["data"]["cancelled"], false);
	let cleared_state = rpc
		.request("state-new", json!({"type": "get_state"}))
		.await
		.expect("state after new_session");
	assert_eq!(cleared_state["data"]["messageCount"], 0);
	assert!(cleared_state["data"].get("sessionName").is_none());

	let (code, stderr) = rpc.finish(15_000).await;
	assert_eq!(code, 0, "rpc shutdown failed: stderr={stderr:?}");
	assert_eq!(server.requests().len(), 1, "requests: {:?}", server.requests());
}

#[tokio::test]
async fn rpc_mode_parse_errors_and_unknown_commands_are_reported() {
	let server = MockOpenAiServer::start("unused").await;
	let fixture = CliFixture::new("rpc-parse", &server.base_url);
	let mut rpc = RpcProcess::spawn(
		&fixture,
		&[
			"--offline",
			"--mode",
			"rpc",
			"--provider",
			"mock",
			"--model",
			"mock-model",
		],
	)
	.await;
	rpc.send_raw("not json\n").await.expect("send malformed line");
	let parse_error = rpc.next_value(5_000).await.expect("parse error response");
	assert_eq!(parse_error["type"], "response");
	assert_eq!(parse_error["command"], "parse");
	assert_eq!(parse_error["success"], false);
	assert!(parse_error.get("id").is_none(), "parse error: {parse_error}");
	assert!(
		parse_error["error"]
			.as_str()
			.unwrap_or("")
			.starts_with("Failed to parse command:"),
		"parse error: {parse_error}"
	);

	// Blank lines reach the JSON parser in the reference too.
	rpc.send_raw("\n").await.expect("send blank line");
	let blank_error = rpc.next_value(5_000).await.expect("blank line response");
	assert_eq!(blank_error["type"], "response");
	assert_eq!(blank_error["command"], "parse");
	assert_eq!(blank_error["success"], false);

	let state = rpc
		.request("after-parse", json!({"type": "get_state"}))
		.await
		.expect("get_state after parse errors");
	assert_eq!(state["success"], true);
	assert_eq!(state["command"], "get_state");
	let (code, stderr) = rpc.finish(15_000).await;
	assert_eq!(code, 0, "stderr={stderr:?}");
}

#[tokio::test]
async fn rpc_mode_prompt_preflight_failure_returns_single_error_response() {
	let server = MockOpenAiServer::start("unused").await;
	let fixture = CliFixture::new("rpc-noauth", &server.base_url);
	let mut rpc = RpcProcess::spawn_with_key(
		&fixture,
		&[
			"--offline",
			"--mode",
			"rpc",
			"--provider",
			"mock",
			"--model",
			"mock-model",
		],
		false,
	)
	.await;
	let response = rpc
		.request("b1", json!({"type": "prompt", "message": "Hello"}))
		.await
		.expect("prompt response");
	assert_eq!(response["id"], "b1");
	assert_eq!(response["type"], "response");
	assert_eq!(response["command"], "prompt");
	assert_eq!(response["success"], false);
	let error = response["error"].as_str().unwrap_or("");
	assert!(error.contains("No API key found for mock"), "error: {error}");
	assert!(error.contains("/login"), "error: {error}");

	let state = rpc
		.request("s1", json!({"type": "get_state"}))
		.await
		.expect("get_state");
	assert_eq!(state["success"], true);
	let extra_prompt_responses = rpc
		.events
		.iter()
		.filter(|event| event["type"] == "response" && event["command"] == "prompt" && event["id"] == "b1")
		.count();
	assert_eq!(extra_prompt_responses, 0, "events: {:?}", rpc.events);
	let (code, stderr) = rpc.finish(15_000).await;
	assert_eq!(code, 0, "stderr={stderr:?}");
}

#[tokio::test]
async fn rpc_mode_streaming_queue_and_clear_queue() {
	let server = MockOpenAiServer::start_slow("Slow reply", 800).await;
	let fixture = CliFixture::new("rpc-queue", &server.base_url);
	let mut rpc = RpcProcess::spawn(
		&fixture,
		&[
			"--offline",
			"--mode",
			"rpc",
			"--provider",
			"mock",
			"--model",
			"mock-model",
		],
	)
	.await;
	let prompt = rpc
		.request("p1", json!({"type": "prompt", "message": "start slow"}))
		.await
		.expect("prompt response");
	assert_eq!(prompt["success"], true);
	assert_eq!(prompt["data"]["disposition"], "started");
	let agent_start = rpc.wait_for_event("agent_start").await.expect("agent_start");
	assert_eq!(agent_start["type"], "agent_start");

	let queued = rpc
		.request(
			"p2",
			json!({"type": "prompt", "message": "queued follow up", "streamingBehavior": "followUp"}),
		)
		.await
		.expect("queued prompt response");
	assert_eq!(queued["success"], true);
	assert_eq!(queued["command"], "prompt");
	assert_eq!(queued["data"]["disposition"], "queued");

	let cleared = rpc
		.request("clear-1", json!({"type": "clear_queue"}))
		.await
		.expect("clear_queue");
	assert_eq!(cleared["success"], true);
	assert_eq!(
		cleared["data"],
		json!({"steering": [], "followUp": ["queued follow up"]})
	);
	let settled = rpc.wait_for_event("agent_settled").await.expect("agent_settled");
	assert_eq!(settled["aborted"], false);
	let agent_starts = 1 + rpc.events.iter().filter(|event| event["type"] == "agent_start").count();
	assert_eq!(
		agent_starts, 1,
		"queued message should have been cleared: {:?}",
		rpc.events
	);
	let requests = server.requests();
	assert_eq!(requests.len(), 1, "requests: {requests:?}");
	assert_chat_request(&requests[0], "start slow");
	let (code, stderr) = rpc.finish(15_000).await;
	assert_eq!(code, 0, "stderr={stderr:?}");
}

#[tokio::test]
async fn rpc_mode_reports_replacement_diagnostics_once_to_stderr() {
	let server = MockOpenAiServer::start("unused").await;
	let fixture = CliFixture::new("rpc-diag", &server.base_url);
	fixture.write_agent_file(
		"settings.json",
		&json!({
			"defaultProvider": "mock",
			"defaultModel": "mock-model",
			"enabledModels": ["mock/mock-model"]
		})
		.to_string(),
	);
	let mut rpc = RpcProcess::spawn(&fixture, &["--offline", "--mode", "rpc", "--no-session"]).await;
	let first = rpc
		.request("1", json!({"type": "new_session"}))
		.await
		.expect("new_session 1");
	assert_eq!(first["success"], true);
	fixture.write_agent_file(
		"settings.json",
		&json!({
			"defaultProvider": "mock",
			"defaultModel": "mock-model",
			"enabledModels": ["mock/mock-model", "github-copilot/missing-model"]
		})
		.to_string(),
	);
	assert_eq!(
		rpc.request("2", json!({"type": "new_session"}))
			.await
			.expect("new_session 2")["success"],
		true
	);
	assert_eq!(
		rpc.request("3", json!({"type": "new_session"}))
			.await
			.expect("new_session 3")["success"],
		true
	);
	let (code, stderr) = rpc.finish(15_000).await;
	assert_eq!(code, 0, "stderr={stderr:?}");
	let marker = "Warning: No models match pattern \"github-copilot/missing-model\"";
	assert_eq!(
		stderr.matches(marker).count(),
		1,
		"replacement diagnostics should be reported once: stderr={stderr:?}"
	);
}

#[cfg(unix)]
#[tokio::test]
async fn rpc_mode_sigterm_exits_143() {
	let server = MockOpenAiServer::start("unused").await;
	let fixture = CliFixture::new("rpc-sigterm", &server.base_url);
	let mut rpc = RpcProcess::spawn(
		&fixture,
		&[
			"--offline",
			"--mode",
			"rpc",
			"--provider",
			"mock",
			"--model",
			"mock-model",
		],
	)
	.await;
	let state = rpc
		.request("state", json!({"type": "get_state"}))
		.await
		.expect("get_state");
	assert_eq!(state["success"], true);
	rpc.send_signal(libc::SIGTERM);
	let code = rpc.wait_exit_code(5_000).await;
	assert_eq!(code, 143);
}

#[cfg(unix)]
#[tokio::test]
async fn print_mode_sigterm_disposes_and_exits_143() {
	// Keep the stream open across the signal to prove cancellation aborts the provider read.
	let server = MockOpenAiServer::start_slow("Slow print reply", 10_000).await;
	let fixture = CliFixture::new("print-sigterm", &server.base_url);
	let mut command = Command::new(BINARY);
	command
		.args([
			"--offline",
			"--provider",
			"mock",
			"--model",
			"mock-model",
			"-p",
			"slow print prompt",
		])
		.stdin(Stdio::null())
		.stdout(Stdio::piped())
		.stderr(Stdio::piped())
		.kill_on_drop(true);
	fixture.configure(&mut command);
	let child = command.spawn().expect("spawn print binary");
	let mut requests_seen = false;
	for _ in 0..100 {
		if !server.requests().is_empty() {
			requests_seen = true;
			break;
		}
		tokio::time::sleep(Duration::from_millis(50)).await;
	}
	assert!(requests_seen, "print mode never reached the mock provider");
	let pid = child.id().expect("child pid");
	unsafe {
		libc::kill(pid as libc::pid_t, libc::SIGTERM);
	}
	let output = match tokio::time::timeout(Duration::from_secs(5), child.wait_with_output()).await {
		Ok(output) => output.expect("wait print child"),
		Err(_) => panic!("print mode did not exit after SIGTERM"),
	};
	assert_eq!(output.status.code(), Some(143));
}

#[tokio::test]
async fn rpc_mode_clone_reports_unsaved_session() {
	let server = MockOpenAiServer::start("unused").await;
	let fixture = CliFixture::new("rpc-clone", &server.base_url);
	let mut rpc = RpcProcess::spawn(
		&fixture,
		&[
			"--offline",
			"--mode",
			"rpc",
			"--provider",
			"mock",
			"--model",
			"mock-model",
		],
	)
	.await;
	let clone = rpc
		.request("clone-1", json!({"type": "clone"}))
		.await
		.expect("clone response");
	assert_eq!(clone["success"], false);
	assert_eq!(clone["command"], "clone");
	assert_eq!(
		clone["error"],
		"This session has not been saved yet. Send a message before cloning or forking it."
	);
	let fork = rpc
		.request("fork-1", json!({"type": "fork", "entryId": "missing-entry"}))
		.await
		.expect("fork response");
	assert_eq!(fork["success"], false);
	assert_eq!(fork["command"], "fork");
	assert_eq!(fork["error"], "Invalid entry ID for forking");
	let (code, stderr) = rpc.finish(15_000).await;
	assert_eq!(code, 0, "stderr={stderr:?}");
}

#[tokio::test]
async fn rpc_mode_fork_and_clone_handle_saved_sessions() {
	let server = MockOpenAiServer::start("Forked reply").await;
	let fixture = CliFixture::new("rpc-saved-fork", &server.base_url);
	let mut rpc = RpcProcess::spawn(
		&fixture,
		&[
			"--offline",
			"--mode",
			"rpc",
			"--provider",
			"mock",
			"--model",
			"mock-model",
		],
	)
	.await;
	let prompt = rpc
		.request("prompt-1", json!({"type": "prompt", "message": "hello fork clone"}))
		.await
		.expect("prompt response");
	assert_eq!(prompt["success"], true, "prompt: {prompt}");
	rpc.wait_for_event("agent_settled").await.expect("agent_settled");
	let state_before = rpc
		.request("state-before", json!({"type": "get_state"}))
		.await
		.expect("state before");
	let session_before = state_before["data"]["sessionId"]
		.as_str()
		.expect("session id")
		.to_string();
	assert!(state_before["data"]["sessionFile"].is_string());
	let fork_messages = rpc
		.request("fork-messages", json!({"type": "get_fork_messages"}))
		.await
		.expect("fork messages");
	let entry_id = fork_messages["data"]["messages"]
		.as_array()
		.expect("fork messages array")
		.iter()
		.find_map(|message| message["entryId"].as_str().map(str::to_string))
		.expect("fork entry id");

	let clone = rpc
		.request("clone-1", json!({"type": "clone"}))
		.await
		.expect("clone response");
	assert_eq!(clone["success"], true, "clone: {clone}");
	assert_eq!(clone["data"]["cancelled"], false);
	let state_clone = rpc
		.request("state-clone", json!({"type": "get_state"}))
		.await
		.expect("state clone");
	let session_clone = state_clone["data"]["sessionId"]
		.as_str()
		.expect("clone session id")
		.to_string();
	assert_ne!(session_clone, session_before);
	let messages = rpc
		.request("messages-clone", json!({"type": "get_messages"}))
		.await
		.expect("messages clone");
	assert_eq!(messages["success"], true);
	let message_list = messages["data"]["messages"].as_array().expect("messages array");
	assert!(
		message_list
			.iter()
			.any(|message| message_text(message).contains("hello fork clone"))
	);
	assert!(
		message_list
			.iter()
			.any(|message| message_text(message).contains("Forked reply"))
	);

	let fork = rpc
		.request("fork-1", json!({"type": "fork", "entryId": entry_id}))
		.await
		.expect("fork response");
	assert_eq!(fork["success"], true, "fork: {fork}");
	assert_eq!(fork["data"]["cancelled"], false);
	assert!(fork["data"]["text"].as_str().unwrap_or("").contains("hello fork clone"));
	let (code, stderr) = rpc.finish(15_000).await;
	assert_eq!(code, 0, "stderr={stderr:?}");
}
