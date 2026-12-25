//! Test infrastructure: a loopback HTTP server for the transport and OAuth tests.
#![allow(dead_code)]

use std::collections::HashMap;
use std::sync::Arc;
use std::time::Duration;

use bytes::Bytes;
use futures::FutureExt;
use futures::future::BoxFuture;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::mpsc;
use tokio_util::sync::CancellationToken;

pub mod auth_server;

pub struct Req {
	pub method: String,
	pub url: url::Url,
	pub headers: HashMap<String, String>,
	pub body: Vec<u8>,
}

impl Req {
	pub fn header(&self, name: &str) -> Option<&str> {
		self.headers.get(&name.to_lowercase()).map(String::as_str)
	}

	pub fn json(&self) -> serde_json::Value {
		serde_json::from_slice(&self.body).unwrap_or(serde_json::Value::Null)
	}

	pub fn query_pairs(&self) -> Vec<(String, String)> {
		self.url.query_pairs().into_owned().collect()
	}

	pub fn form(&self) -> Vec<(String, String)> {
		url::form_urlencoded::parse(&self.body).into_owned().collect()
	}

	pub fn form_value(&self, name: &str) -> Option<String> {
		self.form()
			.into_iter()
			.find(|(key, _)| key == name)
			.map(|(_, value)| value)
	}

	pub fn query(&self, name: &str) -> Option<String> {
		self.url
			.query_pairs()
			.find(|(key, _)| key == name)
			.map(|(_, value)| value.into_owned())
	}

	pub fn path(&self) -> &str {
		self.url.path()
	}
}

pub enum RespBody {
	Empty,
	Bytes(Vec<u8>),
	Stream(mpsc::UnboundedReceiver<Bytes>),
}

pub struct Resp {
	pub status: u16,
	pub headers: Vec<(String, String)>,
	pub body: RespBody,
	/// Called when writing a stream fails because the client went away.
	pub on_close: Option<Arc<dyn Fn() + Send + Sync>>,
}

impl Resp {
	pub fn new(status: u16, headers: Vec<(&str, String)>, body: RespBody) -> Self {
		Resp {
			status,
			headers: headers
				.into_iter()
				.map(|(name, value)| (name.to_owned(), value))
				.collect(),
			body,
			on_close: None,
		}
	}

	pub fn json(status: u16, value: serde_json::Value) -> Self {
		Resp::new(
			status,
			vec![("content-type", "application/json".to_owned())],
			RespBody::Bytes(value.to_string().into_bytes()),
		)
	}

	pub fn text(status: u16, text: impl Into<String>) -> Self {
		Resp::new(
			status,
			vec![("content-type", "text/plain".to_owned())],
			RespBody::Bytes(text.into().into_bytes()),
		)
	}

	pub fn empty(status: u16) -> Self {
		Resp::new(status, Vec::new(), RespBody::Empty)
	}

	pub fn redirect(location: impl Into<String>) -> Self {
		Resp::new(302, vec![("location", location.into())], RespBody::Empty)
	}

	pub fn sse(text: impl Into<String>) -> Self {
		Resp::new(
			200,
			vec![("content-type", "text/event-stream".to_owned())],
			RespBody::Bytes(text.into().into_bytes()),
		)
	}

	pub fn stream(
		status: u16,
		content_type: &str,
		stream: mpsc::UnboundedReceiver<Bytes>,
		on_close: Option<Arc<dyn Fn() + Send + Sync>>,
	) -> Self {
		Resp {
			status,
			headers: vec![("content-type".to_owned(), content_type.to_owned())],
			body: RespBody::Stream(stream),
			on_close,
		}
	}
}

pub type Handler = Arc<dyn Fn(Req) -> BoxFuture<'static, Resp> + Send + Sync>;

pub struct TestServer {
	pub origin: String,
	shutdown: CancellationToken,
}

impl TestServer {
	pub async fn listen(handler: Handler) -> Self {
		let listener = TcpListener::bind(("127.0.0.1", 0)).await.expect("bind test server");
		let address = listener.local_addr().expect("test server address");
		let shutdown = CancellationToken::new();
		let origin = format!("http://127.0.0.1:{}", address.port());
		let accept_shutdown = shutdown.clone();
		tokio::spawn(async move {
			loop {
				let accepted = tokio::select! {
					accepted = listener.accept() => accepted,
					_ = accept_shutdown.cancelled() => return,
				};
				let Ok((stream, _)) = accepted else {
					continue;
				};
				let handler = Arc::clone(&handler);
				tokio::spawn(async move {
					serve_connection(stream, handler).await;
				});
			}
		});
		TestServer { origin, shutdown }
	}

	pub fn url(&self, path: &str) -> String {
		format!("{}{}", self.origin, path)
	}

	pub fn close(&self) {
		self.shutdown.cancel();
	}
}

async fn read_request(stream: &mut TcpStream) -> Option<Req> {
	let mut buffer = Vec::new();
	let mut chunk = vec![0u8; 4096];
	let header_end = loop {
		let read = stream.read(&mut chunk).await.ok()?;
		if read == 0 {
			return None;
		}
		buffer.extend_from_slice(&chunk[..read]);
		if let Some(position) = buffer.windows(4).position(|window| window == b"\r\n\r\n") {
			break position;
		}
		if buffer.len() > 1024 * 1024 {
			return None;
		}
	};
	let head = String::from_utf8_lossy(&buffer[..header_end]).into_owned();
	let mut lines = head.lines();
	let request_line = lines.next()?;
	let mut parts = request_line.split_whitespace();
	let method = parts.next()?.to_owned();
	let target = parts.next()?.to_owned();
	let mut headers: HashMap<String, String> = HashMap::new();
	for line in lines {
		if let Some((name, value)) = line.split_once(':') {
			headers.insert(name.trim().to_lowercase(), value.trim().to_owned());
		}
	}
	let mut body = buffer[header_end + 4..].to_vec();
	if let Some(length) = headers
		.get("content-length")
		.and_then(|value| value.parse::<usize>().ok())
	{
		while body.len() < length {
			let read = stream.read(&mut chunk).await.ok()?;
			if read == 0 {
				break;
			}
			body.extend_from_slice(&chunk[..read]);
		}
		body.truncate(length);
	}
	let host = headers.get("host").cloned().unwrap_or_else(|| "127.0.0.1".into());
	let url = url::Url::parse(&format!("http://{host}{target}")).ok()?;
	Some(Req {
		method,
		url,
		headers,
		body,
	})
}

async fn serve_connection(mut stream: TcpStream, handler: Handler) {
	let Some(request) = read_request(&mut stream).await else {
		return;
	};
	let response = handler(request).await;
	let reason = match response.status {
		200 => "OK",
		201 => "Created",
		202 => "Accepted",
		204 => "No Content",
		302 => "Found",
		400 => "Bad Request",
		401 => "Unauthorized",
		403 => "Forbidden",
		404 => "Not Found",
		405 => "Method Not Allowed",
		500 => "Internal Server Error",
		_ => "Error",
	};
	let mut head = format!("HTTP/1.1 {} {reason}\r\nconnection: close\r\n", response.status);
	for (name, value) in &response.headers {
		head.push_str(&format!("{name}: {value}\r\n"));
	}
	match response.body {
		RespBody::Empty => {
			head.push_str("content-length: 0\r\n\r\n");
			let _ = stream.write_all(head.as_bytes()).await;
		}
		RespBody::Bytes(bytes) => {
			head.push_str(&format!("content-length: {}\r\n\r\n", bytes.len()));
			let _ = stream.write_all(head.as_bytes()).await;
			let _ = stream.write_all(&bytes).await;
		}
		RespBody::Stream(mut receiver) => {
			head.push_str("\r\n");
			let _ = stream.write_all(head.as_bytes()).await;
			while let Some(chunk) = receiver.recv().await {
				if stream.write_all(&chunk).await.is_err() {
					if let Some(on_close) = &response.on_close {
						on_close();
					}
					break;
				}
			}
			if receiver.is_closed() {
				if let Some(on_close) = &response.on_close {
					on_close();
				}
			}
		}
	}
	let _ = stream.shutdown().await;
}

pub fn handler<F, Fut>(f: F) -> Handler
where
	F: Fn(Req) -> Fut + Send + Sync + 'static,
	Fut: std::future::Future<Output = Resp> + Send + 'static,
{
	Arc::new(move |request| f(request).boxed())
}

pub async fn wait_for<F: Fn() -> bool>(condition: F, timeout: Duration) -> bool {
	let deadline = tokio::time::Instant::now() + timeout;
	while !condition() {
		if tokio::time::Instant::now() > deadline {
			return false;
		}
		tokio::time::sleep(Duration::from_millis(10)).await;
	}
	true
}

/// Follows an authorization URL like a browser, returning the redirect's location.
pub async fn authorize_in_browser(authorization_url: &str) -> String {
	let client = reqwest::Client::builder()
		.redirect(reqwest::redirect::Policy::none())
		.build()
		.expect("client");
	let response = client.get(authorization_url).send().await.expect("authorize");
	response
		.headers()
		.get("location")
		.and_then(|value| value.to_str().ok())
		.unwrap_or("")
		.to_owned()
}

pub fn response_params(location: &str) -> HashMap<String, String> {
	url::Url::parse(location)
		.map(|url| url.query_pairs().into_owned().collect())
		.unwrap_or_default()
}
