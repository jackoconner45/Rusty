//! Port of `packages/mcp/src/transports/streamable-http.ts`: the Streamable HTTP transport, its SSE
//! parser, and HTTP error classification.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use async_trait::async_trait;
use bytes::Bytes;
use futures::{Stream, StreamExt};
use reqwest::Method;
use reqwest::header::{HeaderMap, HeaderName, HeaderValue};
use serde_json::Value;
use tokio_util::sync::CancellationToken;
use url::Url;

use crate::auth_provider::{
	AuthProvider, FetchHandle, FetchRequest, FetchResponse, UnauthorizedContext, UnauthorizedResponse, default_fetch,
};
use crate::protocol::http_headers::standard_request_headers;
use crate::protocol::jsonrpc::{
	JSON_RPC_ERROR_CODES, JsonRpcErrorObject, JsonRpcId, JsonRpcMessage, JsonRpcResponse, McpError,
	parse_json_rpc_message,
};
use crate::protocol::types::STATELESS_PROTOCOL_VERSION;

use super::transport::{
	DEFAULT_MAX_MESSAGE_BYTES, McpTransport, McpTransportCloseListener, McpTransportErrorListener,
	McpTransportMessageListener, McpTransportSendOptions, Subscription, TransportEvents,
};

const MAX_ERROR_BODY_BYTES: usize = 8 * 1024;
const ERROR_MESSAGE_BODY_CHARS: usize = 500;
const DEFAULT_RECONNECT_INITIAL_DELAY_MS: u64 = 1_000;
const DEFAULT_RECONNECT_MAX_DELAY_MS: u64 = 30_000;
const DEFAULT_RECONNECT_MAX_RETRIES: usize = 5;

#[derive(Clone, Debug, PartialEq)]
pub struct SseEvent {
	pub event: Option<String>,
	pub data: String,
	pub id: Option<String>,
}

pub struct ConsumeSseOptions {
	pub max_event_bytes: Option<usize>,
	pub on_event: Arc<dyn Fn(SseEvent) + Send + Sync>,
	/// Called for every `id` field, including events without data.
	pub on_id: Option<Arc<dyn Fn(&str) + Send + Sync>>,
	/// Called for every valid `retry` field, in milliseconds.
	pub on_retry: Option<Arc<dyn Fn(u64) + Send + Sync>>,
}

/// Incremental UTF-8 decoding, like a streaming `TextDecoder`.
#[derive(Default)]
struct Utf8Decoder {
	pending: Vec<u8>,
}

impl Utf8Decoder {
	fn push(&mut self, bytes: &[u8]) -> String {
		self.pending.extend_from_slice(bytes);
		let mut out = String::new();
		loop {
			match std::str::from_utf8(&self.pending) {
				Ok(text) => {
					out.push_str(text);
					self.pending.clear();
					break;
				}
				Err(error) => {
					let valid = error.valid_up_to();
					if valid > 0 {
						out.push_str(std::str::from_utf8(&self.pending[..valid]).unwrap_or(""));
						self.pending.drain(..valid);
					}
					if error.error_len().is_some() {
						out.push('\u{FFFD}');
						self.pending.remove(0);
					} else {
						break;
					}
				}
			}
		}
		out
	}

	fn finish(&mut self) -> String {
		let text = String::from_utf8_lossy(&self.pending).into_owned();
		self.pending.clear();
		text
	}
}

struct SseParser<'a> {
	options: &'a ConsumeSseOptions,
	max_event_bytes: usize,
	pending_line: String,
	event_name: Option<String>,
	event_id: Option<String>,
	data_lines: Vec<String>,
	data_bytes: usize,
	skip_leading_lf: bool,
}

impl<'a> SseParser<'a> {
	fn new(options: &'a ConsumeSseOptions) -> Self {
		SseParser {
			options,
			max_event_bytes: options.max_event_bytes.unwrap_or(DEFAULT_MAX_MESSAGE_BYTES),
			pending_line: String::new(),
			event_name: None,
			event_id: None,
			data_lines: Vec::new(),
			data_bytes: 0,
			skip_leading_lf: false,
		}
	}

	fn dispatch(&mut self) {
		if self.data_lines.is_empty() {
			self.event_name = None;
			self.event_id = None;
			return;
		}
		let data = self.data_lines.join("\n");
		(self.options.on_event)(SseEvent {
			event: self.event_name.take(),
			data,
			id: self.event_id.take(),
		});
		self.data_lines.clear();
		self.data_bytes = 0;
	}

	fn process_line(&mut self, line: &str) -> Result<(), McpError> {
		if line.is_empty() {
			self.dispatch();
			return Ok(());
		}
		if line.starts_with(':') {
			return Ok(());
		}
		let (field, mut value) = match line.find(':') {
			Some(colon) => (&line[..colon], &line[colon + 1..]),
			None => (line, ""),
		};
		if let Some(stripped) = value.strip_prefix(' ') {
			value = stripped;
		}
		match field {
			"data" => {
				self.data_bytes += value.len() + usize::from(!self.data_lines.is_empty());
				if self.data_bytes > self.max_event_bytes {
					return Err(McpError::other(format!(
						"MCP SSE event exceeds {} bytes",
						self.max_event_bytes
					)));
				}
				self.data_lines.push(value.to_owned());
			}
			"event" => self.event_name = Some(value.to_owned()),
			"id" => {
				if !value.contains('\0') {
					self.event_id = Some(value.to_owned());
					if let Some(on_id) = &self.options.on_id {
						on_id(value);
					}
				}
			}
			"retry" => {
				if !value.is_empty() && value.bytes().all(|byte| byte.is_ascii_digit()) {
					if let Ok(delay) = value.parse::<u64>() {
						if let Some(on_retry) = &self.options.on_retry {
							on_retry(delay);
						}
					}
				}
			}
			_ => {}
		}
		Ok(())
	}

	/// SSE lines end with CRLF, LF, or a lone CR.
	fn consume_lines(&mut self, text: &str) -> Result<(), McpError> {
		let bytes = text.as_bytes();
		let mut start = 0;
		let mut index = 0;
		while index < bytes.len() {
			let character = bytes[index];
			if character != b'\r' && character != b'\n' {
				index += 1;
				continue;
			}
			let mut line = std::mem::take(&mut self.pending_line);
			line.push_str(&text[start..index]);
			self.process_line(&line)?;
			if character == b'\r' {
				if index + 1 < bytes.len() {
					if bytes[index + 1] == b'\n' {
						index += 1;
					}
				} else {
					self.skip_leading_lf = true;
				}
			}
			start = index + 1;
			index += 1;
		}
		self.pending_line.push_str(&text[start..]);
		Ok(())
	}

	fn pending_line_bytes(&self) -> usize {
		self.pending_line.len()
	}
}

/// Read an SSE stream as MCP's event framing.
pub async fn consume_sse_stream<S>(stream: S, options: ConsumeSseOptions) -> Result<(), McpError>
where
	S: Stream<Item = Result<Bytes, McpError>> + Send,
{
	let mut stream = std::pin::pin!(stream);
	let mut decoder = Utf8Decoder::default();
	let mut parser = SseParser::new(&options);
	let mut error: Option<McpError> = None;
	while let Some(chunk) = stream.next().await {
		let chunk = match chunk {
			Ok(chunk) => chunk,
			Err(cause) => {
				error = Some(cause);
				break;
			}
		};
		let mut text = decoder.push(&chunk);
		if parser.skip_leading_lf && !text.is_empty() {
			if let Some(stripped) = text.strip_prefix('\n') {
				text = stripped.to_owned();
			}
			parser.skip_leading_lf = false;
		}
		if let Err(cause) = parser.consume_lines(&text) {
			error = Some(cause);
			break;
		}
		if parser.pending_line_bytes() > parser.max_event_bytes {
			error = Some(McpError::other(format!(
				"MCP SSE event exceeds {} bytes",
				parser.max_event_bytes
			)));
			break;
		}
	}
	if let Some(cause) = error {
		return Err(cause);
	}
	let mut tail = decoder.finish();
	if parser.skip_leading_lf {
		if let Some(stripped) = tail.strip_prefix('\n') {
			tail = stripped.to_owned();
		}
	}
	parser.consume_lines(&tail)?;
	if !parser.pending_line.is_empty() {
		let line = std::mem::take(&mut parser.pending_line);
		parser.process_line(&line)?;
	}
	parser.dispatch();
	Ok(())
}

#[derive(Clone, Copy, Default)]
pub struct StreamableHttpReconnectOptions {
	pub initial_delay_ms: Option<u64>,
	pub max_delay_ms: Option<u64>,
	pub max_retries: Option<usize>,
}

#[derive(Clone)]
pub struct StreamableHttpTransportOptions {
	pub url: String,
	pub headers: Vec<(String, String)>,
	pub fetch: Option<FetchHandle>,
	/// Open the server-to-client GET stream after initialization. Default: true.
	pub open_get_stream: Option<bool>,
	pub max_message_bytes: Option<usize>,
	pub auth_provider: Option<Arc<dyn AuthProvider>>,
	pub reconnect: Option<StreamableHttpReconnectOptions>,
}

impl StreamableHttpTransportOptions {
	pub fn new(url: impl Into<String>) -> Self {
		StreamableHttpTransportOptions {
			url: url.into(),
			headers: Vec::new(),
			fetch: None,
			open_get_stream: None,
			max_message_bytes: None,
			auth_provider: None,
			reconnect: None,
		}
	}
}

fn content_type(response: &FetchResponse) -> Option<String> {
	response
		.header("content-type")
		.map(|value| value.split(';').next().unwrap_or("").trim().to_lowercase())
}

/// 401, or 403 with an `insufficient_scope` bearer challenge (step-up authorization).
fn needs_authorization(response: &FetchResponse) -> bool {
	if response.status == 401 {
		return true;
	}
	if response.status != 403 {
		return false;
	}
	let challenge = response.header("www-authenticate").unwrap_or("");
	let lower = challenge.to_lowercase();
	lower.contains("error=insufficient_scope") || lower.contains("error=\"insufficient_scope\"")
}

/// Statuses worth retrying when a stream fails to (re)open.
fn is_transient_status(status: u16) -> bool {
	status == 408 || status == 429 || status >= 500
}

fn describe_http_failure(status: u16, body: &str) -> String {
	let text = body.trim();
	let snippet = if text.chars().count() > ERROR_MESSAGE_BODY_CHARS {
		format!(
			"{}...",
			text.chars().take(ERROR_MESSAGE_BODY_CHARS - 3).collect::<String>()
		)
	} else {
		text.to_owned()
	};
	if snippet.is_empty() {
		format!("MCP HTTP request failed with status {status}")
	} else {
		format!("MCP HTTP request failed with status {status}: {snippet}")
	}
}

/// The JSON-RPC error in an HTTP error body, which servers on the stateless revision send with 4xx.
pub fn json_rpc_error_in(body: &str) -> Option<JsonRpcErrorObject> {
	let parsed: Value = serde_json::from_str(body).ok()?;
	let object = parsed.as_object()?;
	if object.get("jsonrpc").and_then(Value::as_str) != Some("2.0") {
		return None;
	}
	let error = object.get("error")?.as_object()?;
	let code = error.get("code")?.as_i64()?;
	let message = error.get("message")?.as_str()?.to_owned();
	Some(JsonRpcErrorObject {
		code,
		message,
		data: error.get("data").cloned(),
	})
}

/// Reads a response body as text, keeping at most `max_bytes`.
async fn read_body_text(response: FetchResponse, max_bytes: usize) -> (String, bool) {
	let mut stream = std::pin::pin!(response.into_stream());
	let mut collected: Vec<u8> = Vec::new();
	let mut truncated = false;
	while let Some(chunk) = stream.next().await {
		let Ok(chunk) = chunk else {
			break;
		};
		let remaining = max_bytes.saturating_sub(collected.len());
		if chunk.len() > remaining {
			collected.extend_from_slice(&chunk[..remaining]);
			truncated = true;
			break;
		}
		collected.extend_from_slice(&chunk);
	}
	(String::from_utf8_lossy(&collected).into_owned(), truncated)
}

#[derive(Default)]
struct StreamCursor {
	last_event_id: Option<String>,
	retry_ms: Option<u64>,
	received: bool,
}

pub struct StreamableHttpTransport {
	inner: Arc<HttpInner>,
}

struct HttpInner {
	events: Arc<TransportEvents>,
	url: Url,
	options: StreamableHttpTransportOptions,
	fetch: FetchHandle,
	controller: CancellationToken,
	started: AtomicBool,
	closed: AtomicBool,
	session_id: Mutex<Option<String>>,
	protocol_version: Mutex<Option<String>>,
	stateless: AtomicBool,
	get_stream_started: AtomicBool,
	last_token: Mutex<Option<String>>,
}

impl StreamableHttpTransport {
	pub fn new(options: StreamableHttpTransportOptions) -> Self {
		let fetch = options.fetch.clone().unwrap_or_else(default_fetch);
		let url = Url::parse(&options.url).expect("valid transport URL");
		StreamableHttpTransport {
			inner: Arc::new(HttpInner {
				events: Arc::new(TransportEvents::default()),
				url,
				options,
				fetch,
				controller: CancellationToken::new(),
				started: AtomicBool::new(false),
				closed: AtomicBool::new(false),
				session_id: Mutex::new(None),
				protocol_version: Mutex::new(None),
				stateless: AtomicBool::new(false),
				get_stream_started: AtomicBool::new(false),
				last_token: Mutex::new(None),
			}),
		}
	}

	pub fn session_id(&self) -> Option<String> {
		self.inner.session_id()
	}

	pub fn url(&self) -> &Url {
		&self.inner.url
	}
}

#[async_trait]
impl McpTransport for StreamableHttpTransport {
	async fn start(&self) -> Result<(), McpError> {
		self.inner.start().await
	}

	async fn send(&self, message: JsonRpcMessage, options: McpTransportSendOptions) -> Result<(), McpError> {
		self.inner.send(message, options).await
	}

	async fn close(&self) -> Result<(), McpError> {
		self.inner.close().await
	}

	fn on_message(&self, listener: McpTransportMessageListener) -> Subscription {
		self.inner.events.on_message(listener)
	}

	fn on_error(&self, listener: McpTransportErrorListener) -> Subscription {
		self.inner.events.on_error(listener)
	}

	fn on_close(&self, listener: McpTransportCloseListener) -> Subscription {
		self.inner.events.on_close(listener)
	}

	fn sends_headers(&self) -> bool {
		true
	}

	fn set_protocol_version(&self, version: &str) {
		self.inner.set_protocol_version(version);
	}
}

impl HttpInner {
	fn session_id(&self) -> Option<String> {
		self.session_id.lock().expect("session id").clone()
	}

	fn is_closed(&self) -> bool {
		self.closed.load(Ordering::SeqCst)
	}

	fn is_stateless(&self) -> bool {
		self.stateless.load(Ordering::SeqCst)
	}

	fn set_protocol_version(&self, version: &str) {
		*self.protocol_version.lock().expect("protocol version") = Some(version.to_owned());
		let stateless = version == STATELESS_PROTOCOL_VERSION;
		self.stateless.store(stateless, Ordering::SeqCst);
		if stateless {
			*self.session_id.lock().expect("session id") = None;
		}
	}

	fn build_headers(&self, extra: &[(String, String)], token: Option<&str>) -> HeaderMap {
		let mut headers = HeaderMap::new();
		let mut set = |name: &str, value: &str| {
			if let (Ok(name), Ok(value)) = (HeaderName::from_bytes(name.as_bytes()), HeaderValue::from_str(value)) {
				headers.insert(name, value);
			}
		};
		for (name, value) in &self.options.headers {
			set(name, value);
		}
		for (name, value) in extra {
			set(name, value);
		}
		if let Some(session) = self.session_id.lock().expect("session id").as_ref() {
			set("Mcp-Session-Id", session);
		}
		if let Some(version) = self.protocol_version.lock().expect("protocol version").as_ref() {
			set("MCP-Protocol-Version", version);
		}
		if let Some(token) = token {
			set("Authorization", &format!("Bearer {token}"));
		}
		headers
	}

	async fn headers_for(&self, extra: &[(String, String)]) -> (HeaderMap, Option<String>) {
		let token = match &self.options.auth_provider {
			Some(provider) => provider.token().await,
			None => None,
		};
		*self.last_token.lock().expect("last token") = token.clone();
		(self.build_headers(extra, token.as_deref()), token)
	}

	/// Fetch with auth headers. A 401 (or a 403 asking for more scope) is handed to the auth provider
	/// once, and the request is retried with whatever credentials it left behind.
	async fn authorized_fetch(
		&self,
		method: Method,
		headers: Vec<(String, String)>,
		body: Option<Bytes>,
		init_signal: Option<&CancellationToken>,
		dispatch_signal: Option<&CancellationToken>,
	) -> Result<FetchResponse, McpError> {
		let fetch_signal = {
			let mut signal = self.controller.clone();
			if let Some(init_signal) = init_signal {
				signal = child_of(&signal, init_signal);
			}
			signal
		};
		for attempt in 0.. {
			let (request_headers, token) = self.headers_for(&headers).await;
			if dispatch_signal.is_some_and(CancellationToken::is_cancelled) {
				return Err(McpError::aborted());
			}
			let mut request = FetchRequest::new(method.clone(), self.url.clone())
				.headers(request_headers)
				.signal(Some(fetch_signal.clone()));
			if let Some(body) = &body {
				request.body = Some(body.clone());
			}
			let response = self.fetch.fetch(request).await?;
			let Some(provider) = &self.options.auth_provider else {
				return Ok(response);
			};
			if attempt > 0 || !needs_authorization(&response) {
				return Ok(response);
			}
			let context = UnauthorizedContext {
				response: UnauthorizedResponse {
					status: response.status,
					headers: response.headers.clone(),
				},
				server_url: self.url.clone(),
				fetch: Arc::clone(&self.fetch),
				token,
			};
			provider.on_unauthorized(context).await?;
		}
		unreachable!()
	}

	fn capture_session(&self, response: &FetchResponse) {
		if let Some(session) = response.header("mcp-session-id") {
			if !session.is_empty() && !self.is_stateless() {
				*self.session_id.lock().expect("session id") = Some(session.to_owned());
			}
		}
	}

	async fn check_response(&self, response: FetchResponse) -> Result<FetchResponse, McpError> {
		if response.is_success() {
			return Ok(response);
		}
		let status = response.status;
		let www_authenticate = response.header("www-authenticate").map(str::to_owned);
		let (body, _) = read_body_text(response, MAX_ERROR_BODY_BYTES).await;
		if status == 401 {
			return Err(McpError::AuthRequired { body, www_authenticate });
		}
		if status == 404 && self.session_id().is_some() {
			return Err(McpError::SessionExpired(body));
		}
		Err(McpError::Http {
			status,
			message: describe_http_failure(status, &body),
			body,
		})
	}

	async fn consume_sse(
		&self,
		stream: std::pin::Pin<Box<dyn Stream<Item = Result<Bytes, McpError>> + Send>>,
		cursor: Arc<Mutex<StreamCursor>>,
		on_message: Option<Arc<dyn Fn(&JsonRpcMessage) + Send + Sync>>,
	) -> Result<(), McpError> {
		let events = Arc::clone(&self.events);
		let max = self.options.max_message_bytes.unwrap_or(DEFAULT_MAX_MESSAGE_BYTES);
		let cursor_id = Arc::clone(&cursor);
		let cursor_retry = Arc::clone(&cursor);
		let cursor_received = Arc::clone(&cursor);
		let on_message_events = Arc::clone(&events);
		consume_sse_stream(
			stream,
			ConsumeSseOptions {
				max_event_bytes: Some(max),
				on_id: Some(Arc::new(move |id: &str| {
					cursor_id.lock().expect("cursor").last_event_id = Some(id.to_owned());
				})),
				on_retry: Some(Arc::new(move |delay: u64| {
					cursor_retry.lock().expect("cursor").retry_ms = Some(delay);
				})),
				on_event: Arc::new(move |event| {
					cursor_received.lock().expect("cursor").received = true;
					if event.data.trim().is_empty() || event.event.as_deref().is_some_and(|name| name != "message") {
						return;
					}
					let Ok(value) = serde_json::from_str::<Value>(&event.data) else {
						on_message_events.emit_error(McpError::other("Invalid JSON in MCP SSE event"));
						return;
					};
					let Ok(message) = parse_json_rpc_message(&value) else {
						on_message_events.emit_error(McpError::other("Invalid JSON-RPC message"));
						return;
					};
					if let Some(on_message) = &on_message {
						on_message(&message);
					}
					on_message_events.emit_message(message);
				}),
			},
		)
		.await
	}

	async fn consume_response_stream(
		self: &Arc<Self>,
		body: std::pin::Pin<Box<dyn Stream<Item = Result<Bytes, McpError>> + Send>>,
		request_id: JsonRpcId,
		signal: Option<CancellationToken>,
	) {
		let cursor = Arc::new(Mutex::new(StreamCursor::default()));
		let answered = Arc::new(AtomicBool::new(false));
		let answered_flag = Arc::clone(&answered);
		let request_id_match = request_id.clone();
		let on_message: Arc<dyn Fn(&JsonRpcMessage) + Send + Sync> = Arc::new(move |message: &JsonRpcMessage| {
			if let JsonRpcMessage::Response(response) = message {
				if crate::protocol::jsonrpc::normalize_own_request_id(response.id().clone()) == request_id_match {
					answered_flag.store(true, Ordering::SeqCst);
				}
			}
		});
		let mut stream: Option<std::pin::Pin<Box<dyn Stream<Item = Result<Bytes, McpError>> + Send>>> = Some(body);
		let mut failure: Option<McpError> = None;
		let mut attempt = 0usize;
		loop {
			if let Some(current) = stream.take() {
				let consume = self.consume_sse(current, Arc::clone(&cursor), Some(Arc::clone(&on_message)));
				let consumed = match &signal {
					Some(signal) => tokio::select! {
						result = consume => Some(result),
						_ = signal.cancelled() => {
							// Dropping the body closes the HTTP response, which cancels the request.
							return;
						}
					},
					None => Some(consume.await),
				};
				match consumed.expect("consumed") {
					Ok(()) => failure = None,
					Err(error) => failure = Some(error),
				}
			}
			if answered.load(Ordering::SeqCst)
				|| self.is_closed()
				|| signal.as_ref().is_some_and(CancellationToken::is_cancelled)
			{
				return;
			}
			if let Some(error) = &failure {
				if !self.is_retryable(error) {
					break;
				}
			}
			let last_event_id = cursor.lock().expect("cursor").last_event_id.clone();
			if self.is_stateless() || last_event_id.is_none() || attempt >= self.max_retries() {
				break;
			}
			let received = cursor.lock().expect("cursor").received;
			if received {
				attempt = 0;
			}
			cursor.lock().expect("cursor").received = false;
			let retry_ms = cursor.lock().expect("cursor").retry_ms;
			let delay = self.reconnect_delay(attempt, retry_ms);
			attempt += 1;
			if !self.sleep(delay).await {
				return;
			}
			match self.open_sse_stream(last_event_id.as_deref()).await {
				Ok(opened) => stream = opened,
				Err(error) => {
					if !self.is_retryable(&error) {
						failure = Some(error);
						break;
					}
					failure = Some(error);
					stream = None;
				}
			}
		}
		if self.is_closed() {
			return;
		}
		let reason = match &failure {
			None => "stream ended without a response".to_owned(),
			Some(error) => error.to_string(),
		};
		self.events
			.emit_message(JsonRpcMessage::Response(JsonRpcResponse::Error(
				crate::protocol::jsonrpc::JsonRpcErrorResponse {
					id: request_id,
					error: JsonRpcErrorObject {
						code: JSON_RPC_ERROR_CODES.internal_error,
						message: format!("MCP response stream failed: {reason}"),
						data: None,
					},
				},
			)));
	}

	fn start_get_stream(self: &Arc<Self>) {
		if self.options.open_get_stream == Some(false)
			|| self.get_stream_started.swap(true, Ordering::SeqCst)
			|| self.is_closed()
		{
			return;
		}
		let this = Arc::clone(self);
		tokio::spawn(async move { this.run_get_stream().await });
	}

	async fn run_get_stream(self: Arc<Self>) {
		let cursor = Arc::new(Mutex::new(StreamCursor::default()));
		let mut attempt = 0usize;
		while !self.is_closed() {
			let last_event_id = cursor.lock().expect("cursor").last_event_id.clone();
			match self.open_sse_stream(last_event_id.as_deref()).await {
				Ok(None) => return,
				Ok(Some(stream)) => {
					let opened_at = tokio::time::Instant::now();
					match self.consume_sse(stream, Arc::clone(&cursor), None).await {
						Ok(()) => {}
						Err(error) => {
							if self.is_closed() {
								return;
							}
							if !self.is_retryable(&error) {
								self.events.emit_error(error);
								return;
							}
						}
					}
					let received = cursor.lock().expect("cursor").received;
					cursor.lock().expect("cursor").received = false;
					// A stream that stayed up for a while counts as healthy, even if it was idle.
					if received || opened_at.elapsed() > Duration::from_millis(self.max_delay()) {
						attempt = 0;
					}
				}
				Err(error) => {
					if self.is_closed() {
						return;
					}
					if !self.is_retryable(&error) {
						self.events.emit_error(error);
						return;
					}
				}
			}
			if attempt >= self.max_retries() {
				self.events.emit_error(McpError::other(
					"MCP server-to-client stream dropped and could not be reopened",
				));
				return;
			}
			let retry_ms = cursor.lock().expect("cursor").retry_ms;
			let delay = self.reconnect_delay(attempt, retry_ms);
			attempt += 1;
			if !self.sleep(delay).await {
				return;
			}
		}
	}

	async fn open_sse_stream(
		&self,
		last_event_id: Option<&str>,
	) -> Result<Option<std::pin::Pin<Box<dyn Stream<Item = Result<Bytes, McpError>> + Send>>>, McpError> {
		let mut headers = vec![("accept".to_owned(), "text/event-stream".to_owned())];
		if let Some(last_event_id) = last_event_id {
			headers.push(("last-event-id".to_owned(), last_event_id.to_owned()));
		}
		let response = self.authorized_fetch(Method::GET, headers, None, None, None).await?;
		if response.status == 405 {
			return Ok(None);
		}
		let response = self.check_response(response).await?;
		self.capture_session(&response);
		let kind = content_type(&response);
		if kind.as_deref() != Some("text/event-stream") {
			return Err(McpError::Http {
				status: response.status,
				message: format!(
					"Unsupported MCP GET response content type: {}",
					kind.as_deref().unwrap_or("missing")
				),
				body: String::new(),
			});
		}
		Ok(Some(response.into_stream()))
	}

	fn is_retryable(&self, error: &McpError) -> bool {
		match error {
			McpError::Http { status, .. } => is_transient_status(*status),
			McpError::Other(message) => message.starts_with("fetch failed"),
			McpError::Io(_) => true,
			_ => false,
		}
	}

	fn reconnect_delay(&self, attempt: usize, server_delay_ms: Option<u64>) -> u64 {
		if let Some(delay) = server_delay_ms {
			return delay;
		}
		let initial = self
			.options
			.reconnect
			.and_then(|reconnect| reconnect.initial_delay_ms)
			.unwrap_or(DEFAULT_RECONNECT_INITIAL_DELAY_MS);
		initial
			.saturating_mul(2u64.saturating_pow(attempt as u32))
			.min(self.max_delay())
	}

	fn max_delay(&self) -> u64 {
		self.options
			.reconnect
			.and_then(|reconnect| reconnect.max_delay_ms)
			.unwrap_or(DEFAULT_RECONNECT_MAX_DELAY_MS)
	}

	fn max_retries(&self) -> usize {
		self.options
			.reconnect
			.and_then(|reconnect| reconnect.max_retries)
			.unwrap_or(DEFAULT_RECONNECT_MAX_RETRIES)
	}

	/// Resolves false when the transport closed while waiting.
	async fn sleep(&self, ms: u64) -> bool {
		if self.controller.is_cancelled() {
			return false;
		}
		tokio::select! {
			_ = tokio::time::sleep(Duration::from_millis(ms)) => true,
			_ = self.controller.cancelled() => false,
		}
	}

	async fn start(self: &Arc<Self>) -> Result<(), McpError> {
		if self.started.swap(true, Ordering::SeqCst) {
			return Err(McpError::other("MCP Streamable HTTP transport already started"));
		}
		if self.is_closed() {
			return Err(McpError::connection_closed("MCP connection closed"));
		}
		Ok(())
	}

	async fn send(self: &Arc<Self>, message: JsonRpcMessage, options: McpTransportSendOptions) -> Result<(), McpError> {
		if !self.started.load(Ordering::SeqCst) || self.is_closed() {
			return Err(McpError::connection_closed("MCP connection closed"));
		}
		let is_request = matches!(message, JsonRpcMessage::Request(_));
		let stateless_request = self.is_stateless() && is_request;
		if self.is_stateless() {
			if let JsonRpcMessage::Notification(notification) = &message {
				if notification.method == "notifications/cancelled" {
					return Ok(());
				}
			}
		}
		let mut extra: Vec<(String, String)> = Vec::new();
		if stateless_request {
			if let Some(headers) = &options.headers {
				extra.extend(headers.iter().cloned());
			}
			if let JsonRpcMessage::Request(request) = &message {
				extra.extend(standard_request_headers(&request.method, request.params.as_ref()));
			}
		}
		extra.push(("accept".into(), "application/json, text/event-stream".into()));
		extra.push(("content-type".into(), "application/json".into()));
		let dispatch_signal = options.signal.as_ref();
		let response = self
			.authorized_fetch(
				Method::POST,
				extra,
				Some(Bytes::from(serde_json::to_string(&message)?)),
				None,
				dispatch_signal,
			)
			.await?;
		if stateless_request && (400..500).contains(&response.status) && response.status != 401 {
			let status = response.status;
			let (body, _) = read_body_text(response, MAX_ERROR_BODY_BYTES).await;
			let Some(error) = json_rpc_error_in(&body) else {
				return Err(McpError::Http {
					status,
					message: describe_http_failure(status, &body),
					body,
				});
			};
			let id = match &message {
				JsonRpcMessage::Request(request) => request.id.clone(),
				_ => JsonRpcId::from_i64(0),
			};
			self.events
				.emit_message(JsonRpcMessage::Response(JsonRpcResponse::Error(
					crate::protocol::jsonrpc::JsonRpcErrorResponse { id, error },
				)));
			return Ok(());
		}
		let response = self.check_response(response).await?;
		self.capture_session(&response);
		let JsonRpcMessage::Request(request) = &message else {
			// Notifications and responses are acknowledged with 202 and carry no reply; ignore the body.
			let method = match &message {
				JsonRpcMessage::Notification(notification) => Some(notification.method.as_str()),
				_ => None,
			};
			if method == Some("notifications/initialized") {
				self.start_get_stream();
			}
			return Ok(());
		};
		if response.status == 202 || response.status == 204 {
			return Err(McpError::Http {
				status: response.status,
				message: format!("MCP server accepted request {} without a response", request.method),
				body: String::new(),
			});
		}
		let kind = content_type(&response);
		if kind.as_deref() == Some("application/json") {
			let max = self.options.max_message_bytes.unwrap_or(DEFAULT_MAX_MESSAGE_BYTES);
			let (text, truncated) = read_body_text(response, max).await;
			if truncated {
				return Err(McpError::other(format!("MCP JSON response exceeds {max} bytes")));
			}
			let text = text.strip_prefix('\u{feff}').unwrap_or(&text);
			let body: Value = serde_json::from_str(text)?;
			let items = match body {
				Value::Array(items) => items,
				other => vec![other],
			};
			for item in items {
				self.events.emit_message(parse_json_rpc_message(&item)?);
			}
			return Ok(());
		}
		if kind.as_deref() == Some("text/event-stream") {
			let id = request.id.clone();
			let signal = options.signal.clone();
			let this = Arc::clone(self);
			let body = response.into_stream();
			tokio::spawn(async move { this.consume_response_stream(body, id, signal).await });
			return Ok(());
		}
		Err(McpError::Http {
			status: response.status,
			message: format!(
				"Unsupported MCP response content type: {}",
				kind.as_deref().unwrap_or("missing")
			),
			body: String::new(),
		})
	}

	async fn close(&self) -> Result<(), McpError> {
		if self.closed.swap(true, Ordering::SeqCst) {
			return Ok(());
		}
		self.controller.cancel();
		if self.started.load(Ordering::SeqCst) && self.session_id().is_some() {
			// Best effort: the session expires on the server anyway. Closing never waits for a refresh.
			let token = self.last_token.lock().expect("last token").clone();
			let timeout = CancellationToken::new();
			let timeout_clone = timeout.clone();
			tokio::spawn(async move {
				tokio::time::sleep(Duration::from_secs(1)).await;
				timeout_clone.cancel();
			});
			let request = FetchRequest::new(Method::DELETE, self.url.clone())
				.headers(self.build_headers(&[], token.as_deref()))
				.signal(Some(timeout));
			let _ = self.fetch.fetch(request).await;
		}
		self.events.emit_close();
		Ok(())
	}
}

/// A child token that also cancels when `extra` does.
fn child_of(controller: &CancellationToken, extra: &CancellationToken) -> CancellationToken {
	let child = controller.child_token();
	let child_clone = child.clone();
	let extra = extra.clone();
	tokio::spawn(async move {
		extra.cancelled().await;
		child_clone.cancel();
	});
	child
}
