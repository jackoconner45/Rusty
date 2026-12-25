//! Port of `packages/mcp/src/auth-provider.ts`: bearer tokens for an MCP HTTP transport.
//!
//! The reference's `McpFetch` (a `fetch(input, init)` function) is a trait here: a request carries the
//! method, URL, headers, body, and abort signal, and a response its status, headers, and body stream.

use std::pin::Pin;
use std::sync::Arc;

use async_trait::async_trait;
use bytes::Bytes;
use futures::{Stream, StreamExt};
use reqwest::header::{HeaderMap, HeaderName, HeaderValue};
use tokio_util::sync::CancellationToken;
use url::Url;

use crate::protocol::jsonrpc::McpError;

/// A response body: consumed once, either in full or as chunks.
pub enum FetchBody {
	Empty,
	Bytes(Bytes),
	Stream(Pin<Box<dyn Stream<Item = Result<Bytes, McpError>> + Send>>),
}

impl FetchBody {
	pub fn empty() -> Self {
		FetchBody::Empty
	}

	pub fn bytes(data: impl Into<Bytes>) -> Self {
		FetchBody::Bytes(data.into())
	}

	pub fn text(text: impl Into<String>) -> Self {
		FetchBody::Bytes(Bytes::from(text.into()))
	}

	pub fn stream<S>(stream: S) -> Self
	where
		S: Stream<Item = Result<Bytes, McpError>> + Send + 'static,
	{
		FetchBody::Stream(Box::pin(stream))
	}
}

pub struct FetchRequest {
	pub method: reqwest::Method,
	pub url: Url,
	pub headers: HeaderMap,
	pub body: Option<Bytes>,
	pub signal: Option<CancellationToken>,
}

impl FetchRequest {
	pub fn new(method: reqwest::Method, url: Url) -> Self {
		FetchRequest {
			method,
			url,
			headers: HeaderMap::new(),
			body: None,
			signal: None,
		}
	}

	pub fn header(mut self, name: &str, value: &str) -> Self {
		if let (Ok(name), Ok(value)) = (HeaderName::from_bytes(name.as_bytes()), HeaderValue::from_str(value)) {
			self.headers.insert(name, value);
		}
		self
	}

	pub fn headers(mut self, headers: HeaderMap) -> Self {
		self.headers = headers;
		self
	}

	pub fn body(mut self, body: impl Into<Bytes>) -> Self {
		self.body = Some(body.into());
		self
	}

	pub fn signal(mut self, signal: Option<CancellationToken>) -> Self {
		self.signal = signal;
		self
	}
}

pub struct FetchResponse {
	pub status: u16,
	pub headers: HeaderMap,
	pub body: FetchBody,
}

impl FetchResponse {
	pub fn new(status: u16, headers: HeaderMap, body: FetchBody) -> Self {
		FetchResponse { status, headers, body }
	}

	pub fn json_body(status: u16, value: &serde_json::Value) -> Self {
		let mut headers = HeaderMap::new();
		headers.insert(
			reqwest::header::CONTENT_TYPE,
			HeaderValue::from_static("application/json"),
		);
		FetchResponse {
			status,
			headers,
			body: FetchBody::text(value.to_string()),
		}
	}

	pub fn text_body(status: u16, text: impl Into<String>) -> Self {
		FetchResponse {
			status,
			headers: HeaderMap::new(),
			body: FetchBody::text(text),
		}
	}

	pub fn header(&self, name: &str) -> Option<&str> {
		self.headers.get(name).and_then(|value| value.to_str().ok())
	}

	pub fn is_success(&self) -> bool {
		(200..300).contains(&self.status)
	}

	pub fn is_ok(&self) -> bool {
		self.is_success()
	}

	/// Read the whole body as text, optionally keeping only the first `max_bytes`.
	pub async fn text(self, max_bytes: Option<usize>) -> Result<String, McpError> {
		let bytes = self.bytes(max_bytes).await?;
		Ok(String::from_utf8_lossy(&bytes).into_owned())
	}

	/// Read the whole body, optionally keeping only the first `max_bytes` (the rest is dropped).
	pub async fn bytes(self, max_bytes: Option<usize>) -> Result<Bytes, McpError> {
		match self.body {
			FetchBody::Empty => Ok(Bytes::new()),
			FetchBody::Bytes(bytes) => Ok(match max_bytes {
				Some(max) => bytes.slice(..bytes.len().min(max)),
				None => bytes,
			}),
			FetchBody::Stream(mut stream) => {
				let mut collected = Vec::new();
				while let Some(chunk) = stream.next().await {
					let chunk = chunk?;
					if let Some(max) = max_bytes {
						let remaining = max.saturating_sub(collected.len());
						collected.extend_from_slice(&chunk[..chunk.len().min(remaining)]);
						if collected.len() >= max {
							break;
						}
					} else {
						collected.extend_from_slice(&chunk);
					}
				}
				Ok(Bytes::from(collected))
			}
		}
	}

	/// The body as a chunk stream (an empty body yields none).
	pub fn into_stream(self) -> Pin<Box<dyn Stream<Item = Result<Bytes, McpError>> + Send>> {
		match self.body {
			FetchBody::Empty => Box::pin(futures::stream::empty()),
			FetchBody::Bytes(bytes) => Box::pin(futures::stream::once(async move { Ok(bytes) })),
			FetchBody::Stream(stream) => stream,
		}
	}
}

/// Fetches HTTP requests. The platform implementation is [`ReqwestFetch`].
#[async_trait]
pub trait McpFetch: Send + Sync {
	async fn fetch(&self, request: FetchRequest) -> Result<FetchResponse, McpError>;
}

/// The default platform fetch, over `reqwest`.
#[derive(Clone, Debug, Default)]
pub struct ReqwestFetch;

#[async_trait]
impl McpFetch for ReqwestFetch {
	async fn fetch(&self, request: FetchRequest) -> Result<FetchResponse, McpError> {
		let client = reqwest::Client::new();
		let mut builder = client.request(request.method, request.url).headers(request.headers);
		if let Some(body) = request.body {
			builder = builder.body(body);
		}
		let send = builder.send();
		let response = match request.signal {
			Some(signal) => tokio::select! {
				result = send => result,
				_ = signal.cancelled() => return Err(McpError::aborted()),
			},
			None => send.await,
		};
		let response = response.map_err(|error| McpError::Other(format!("fetch failed: {error}")))?;
		let status = response.status().as_u16();
		let headers = response.headers().clone();
		let stream = response
			.bytes_stream()
			.map(|chunk| chunk.map_err(|error| McpError::Other(format!("fetch failed: {error}"))));
		Ok(FetchResponse {
			status,
			headers,
			body: FetchBody::stream(stream),
		})
	}
}

/// A fetch implemented by a closure, for tests and embedders.
pub struct FnFetch<F>(pub F);

#[async_trait]
impl<F, Fut> McpFetch for FnFetch<F>
where
	F: Fn(FetchRequest) -> Fut + Send + Sync,
	Fut: std::future::Future<Output = Result<FetchResponse, McpError>> + Send,
{
	async fn fetch(&self, request: FetchRequest) -> Result<FetchResponse, McpError> {
		(self.0)(request).await
	}
}

/// A shared fetch handle.
pub type FetchHandle = Arc<dyn McpFetch>;

pub fn default_fetch() -> FetchHandle {
	Arc::new(ReqwestFetch)
}

/// The 401 response (or a 403 asking for more scope) handed to an auth provider.
#[derive(Clone, Debug)]
pub struct UnauthorizedResponse {
	pub status: u16,
	pub headers: HeaderMap,
}

impl UnauthorizedResponse {
	pub fn header(&self, name: &str) -> Option<&str> {
		self.headers.get(name).and_then(|value| value.to_str().ok())
	}
}

pub struct UnauthorizedContext {
	/// The 401 response, or a 403 response whose challenge reports `insufficient_scope`.
	pub response: UnauthorizedResponse,
	pub server_url: Url,
	pub fetch: FetchHandle,
	/// Access token the rejected request carried, if any.
	pub token: Option<String>,
}

/// Supplies bearer tokens to an MCP HTTP transport and may refresh them after a 401 response.
#[async_trait]
pub trait AuthProvider: Send + Sync {
	/// Token for the next request.
	async fn token(&self) -> Option<String>;

	/// Recover from a rejected request.
	async fn on_unauthorized(&self, context: UnauthorizedContext) -> Result<(), McpError> {
		let _ = context;
		Ok(())
	}
}
