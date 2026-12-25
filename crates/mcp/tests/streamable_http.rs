// Archived reference crate kept as a workspace member; it is not wired into the Rusty product.
#![allow(warnings, clippy::all)]
mod common;

use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use async_trait::async_trait;
use bytes::Bytes;
use futures::{FutureExt, stream};
use rusty_mcp::McpSubscription;
use rusty_mcp::auth_provider::{FetchBody, FetchRequest, FetchResponse, McpFetch};
use rusty_mcp::client::{McpClient, McpClientOptions, McpRequestOptions};
use rusty_mcp::protocol::jsonrpc::{JsonRpcMessage, McpError};
use rusty_mcp::protocol::types::LATEST_PROTOCOL_VERSION;
use rusty_mcp::transports::streamable_http::{
	ConsumeSseOptions, SseEvent, StreamableHttpTransport, StreamableHttpTransportOptions, consume_sse_stream,
};
use rusty_mcp::transports::transport::{McpTransport, McpTransportSendOptions};
use serde_json::{Map, Value, json};
use tokio::sync::mpsc;

#[derive(Clone, Debug)]
struct Recorded {
	method: String,
	headers: HashMap<String, String>,
	message: Option<Value>,
}

impl Recorded {
	fn header(&self, name: &str) -> Option<&str> {
		self.headers.get(name).map(String::as_str)
	}
}

async fn parse_sse(chunks: Vec<&str>, options: impl FnOnce(&mut ConsumeSseOptions)) -> Result<Vec<SseEvent>, McpError> {
	let events: Arc<Mutex<Vec<SseEvent>>> = Arc::new(Mutex::new(Vec::new()));
	let seen = Arc::clone(&events);
	let mut consume_options = ConsumeSseOptions {
		max_event_bytes: None,
		on_event: Arc::new(move |event| seen.lock().expect("events").push(event)),
		on_id: None,
		on_retry: None,
	};
	options(&mut consume_options);
	let chunks: Vec<Result<Bytes, McpError>> = chunks
		.into_iter()
		.map(|chunk| Ok(Bytes::from(chunk.to_owned())))
		.collect();
	consume_sse_stream(stream::iter(chunks), consume_options).await?;
	let events = events.lock().expect("events").clone();
	Ok(events)
}

#[tokio::test]
async fn parses_chunked_crlf_events_comments_ids_and_multiline_data() {
	let events = parse_sse(
		vec![": keepalive\r\nid: 7\r\ndata: {\"one\":\r\n", "data: 1}\r\n\r\n"],
		|_| {},
	)
	.await
	.expect("parse");
	assert_eq!(
		events,
		vec![SseEvent {
			event: None,
			id: Some("7".into()),
			data: "{\"one\":\n1}".into()
		}]
	);
}

#[tokio::test]
async fn recognizes_cr_lf_and_crlf_line_endings_across_chunks() {
	for separator in ["\n", "\r\n", "\r"] {
		let text = ["id: 1", "data: a", "data: b", "", "data: c", "", ""].join(separator);
		let expected = vec![
			SseEvent {
				event: None,
				id: Some("1".into()),
				data: "a\nb".into(),
			},
			SseEvent {
				event: None,
				id: None,
				data: "c".into(),
			},
		];
		assert_eq!(parse_sse(vec![&text], |_| {}).await.expect("parse"), expected);
		let characters: Vec<&str> = text
			.char_indices()
			.map(|(start, character)| &text[start..start + character.len_utf8()])
			.collect();
		assert_eq!(parse_sse(characters, |_| {}).await.expect("parse"), expected);
	}
	let mixed = parse_sse(vec!["id: 1\rdata: a\r\ndata: b\n\r", "\ndata: c\r\r"], |_| {})
		.await
		.expect("parse");
	assert_eq!(
		mixed,
		vec![
			SseEvent {
				event: None,
				id: Some("1".into()),
				data: "a\nb".into()
			},
			SseEvent {
				event: None,
				id: None,
				data: "c".into()
			}
		]
	);
}

#[tokio::test]
async fn rejects_events_whose_data_lines_exceed_the_limit() {
	let stream_chunks: Vec<Result<Bytes, McpError>> = (0..200)
		.map(|_| Ok(Bytes::from_static(b"data: xxxxxxxxxxxxxxxx\n")))
		.collect();
	let error = consume_sse_stream(
		stream::iter(stream_chunks),
		ConsumeSseOptions {
			max_event_bytes: Some(256),
			on_event: Arc::new(|_| {}),
			on_id: None,
			on_retry: None,
		},
	)
	.await
	.expect_err("too big");
	assert_eq!(error.to_string(), "MCP SSE event exceeds 256 bytes");
}

async fn start_protocol_server() -> (common::TestServer, Arc<Mutex<Vec<Recorded>>>) {
	let requests: Arc<Mutex<Vec<Recorded>>> = Arc::new(Mutex::new(Vec::new()));
	let recorded = Arc::clone(&requests);
	let server = common::TestServer::listen(common::handler(move |request| {
		let recorded = Arc::clone(&recorded);
		async move { protocol_handler(request, recorded, None).await }
	}))
	.await;
	(server, requests)
}

async fn protocol_handler(
	request: common::Req,
	requests: Arc<Mutex<Vec<Recorded>>>,
	body: Option<Value>,
) -> common::Resp {
	let mut headers = request.headers.clone();
	headers.remove("host");
	if request.method == "GET" {
		requests.lock().expect("requests").push(Recorded {
			method: "GET".into(),
			headers,
			message: None,
		});
		return common::Resp::empty(405);
	}
	if request.method == "DELETE" {
		requests.lock().expect("requests").push(Recorded {
			method: "DELETE".into(),
			headers,
			message: None,
		});
		return common::Resp::empty(200);
	}
	let message = body.unwrap_or_else(|| request.json());
	requests.lock().expect("requests").push(Recorded {
		method: request.method.clone(),
		headers,
		message: Some(message.clone()),
	});
	if message.get("id").is_none() {
		return common::Resp::empty(202);
	}
	match message.get("method").and_then(Value::as_str) {
		Some("initialize") => common::Resp::new(
			200,
			vec![
				("content-type", "application/json".to_owned()),
				("mcp-session-id", "session-1".to_owned()),
			],
			common::RespBody::Bytes(
				json!({
					"jsonrpc": "2.0",
					"id": message["id"],
					"result": {
						"protocolVersion": LATEST_PROTOCOL_VERSION,
						"capabilities": {"tools": {}},
						"serverInfo": {"name": "http-fixture", "version": "1.0.0"}
					}
				})
				.to_string()
				.into_bytes(),
			),
		),
		Some("tools/list") => common::Resp::json(
			200,
			json!({
				"jsonrpc": "2.0",
				"id": message["id"],
				"result": {"tools": [{"name": "echo", "inputSchema": {"type": "object"}}]}
			}),
		),
		_ => common::Resp::new(
			200,
			vec![("content-type", "text/event-stream".to_owned())],
			common::RespBody::Bytes(
				format!(
					"id: tool-result\ndata: {}\n\n",
					json!({
						"jsonrpc": "2.0",
						"id": message["id"],
						"result": {"content": [{"type": "text", "text": "hello"}]}
					})
				)
				.into_bytes(),
			),
		),
	}
}

fn http_transport(url: &str) -> StreamableHttpTransport {
	StreamableHttpTransport::new(StreamableHttpTransportOptions::new(url))
}

#[tokio::test]
async fn handles_json_and_sse_responses_with_session_and_protocol_headers() {
	let (server, requests) = start_protocol_server().await;
	let transport = Arc::new(http_transport(&server.url("/mcp")));
	let client = McpClient::new(McpClientOptions::new("http-test", "1.0.0"));
	client.connect(transport.clone()).await.expect("connect");
	assert_eq!(transport.session_id().as_deref(), Some("session-1"));
	assert_eq!(
		serde_json::to_value(client.list_tools(Default::default()).await.expect("tools")).expect("tools"),
		json!([{"name": "echo", "inputSchema": {"type": "object"}}])
	);
	assert_eq!(
		client
			.call_tool(
				"echo",
				Some(Map::from_iter([("text".into(), json!("hello"))])),
				Default::default()
			)
			.await
			.expect("call")
			.to_json(),
		json!({"content": [{"type": "text", "text": "hello"}]})
	);
	client.close().await.expect("close");
	let requests = requests.lock().expect("requests").clone();
	let list = requests
		.iter()
		.find(|entry| {
			entry
				.message
				.as_ref()
				.and_then(|message| message.get("method"))
				.and_then(Value::as_str)
				== Some("tools/list")
		})
		.expect("list request");
	assert_eq!(list.header("mcp-session-id"), Some("session-1"));
	assert_eq!(list.header("mcp-protocol-version"), Some(LATEST_PROTOCOL_VERSION));
	assert!(requests.iter().any(|entry| entry.method == "GET"));
	assert!(requests.iter().any(|entry| entry.method == "DELETE"));
}

#[tokio::test]
async fn classifies_authentication_failures() {
	let server = common::TestServer::listen(common::handler(|_request| async {
		common::Resp::new(
			401,
			vec![(
				"www-authenticate",
				"Bearer resource_metadata=\"https://example.com/meta\"".to_owned(),
			)],
			common::RespBody::Bytes(b"login required".to_vec()),
		)
	}))
	.await;
	let client = McpClient::new(McpClientOptions::new("http-test", "1.0.0"));
	let error = client
		.connect(Arc::new(http_transport(&server.url("/mcp"))))
		.await
		.expect_err("unauthorized");
	match error {
		McpError::AuthRequired { body, www_authenticate } => {
			assert_eq!(body, "login required");
			assert_eq!(
				www_authenticate.as_deref(),
				Some("Bearer resource_metadata=\"https://example.com/meta\"")
			);
		}
		other => panic!("expected auth required, got {other:?}"),
	}
}

#[tokio::test]
async fn includes_the_response_body_in_http_errors() {
	let server = common::TestServer::listen(common::handler(|_request| async {
		common::Resp::text(400, "Invalid Accept header")
	}))
	.await;
	let client = McpClient::new(McpClientOptions::new("http-test", "1.0.0"));
	let error = client
		.connect(Arc::new(http_transport(&server.url("/mcp"))))
		.await
		.expect_err("bad request");
	assert_eq!(
		error.to_string(),
		"MCP HTTP request failed with status 400: Invalid Accept header"
	);
}

#[tokio::test]
async fn fails_a_request_whose_response_stream_ends_without_an_answer() {
	let server = common::TestServer::listen(common::handler(|request| async move {
		let message = request.json();
		if message.get("method").and_then(Value::as_str) == Some("initialize") {
			return common::Resp::new(
				200,
				vec![("content-type", "application/json".to_owned())],
				common::RespBody::Bytes(
					json!({
						"jsonrpc": "2.0",
						"id": message["id"],
						"result": {
							"protocolVersion": LATEST_PROTOCOL_VERSION,
							"capabilities": {},
							"serverInfo": {"name": "s", "version": "1"}
						}
					})
					.to_string()
					.into_bytes(),
				),
			);
		}
		common::Resp::sse(": nothing here\n\n")
	}))
	.await;
	let mut options = StreamableHttpTransportOptions::new(server.url("/mcp"));
	options.open_get_stream = Some(false);
	let transport = Arc::new(StreamableHttpTransport::new(options));
	let client = McpClient::new(McpClientOptions::new("http-test", "1.0.0"));
	client.connect(transport).await.expect("connect");
	let mut request_options = McpRequestOptions::default();
	request_options.timeout_ms = Some(2_000);
	let error = client
		.call_tool("echo", None, request_options)
		.await
		.expect_err("no answer");
	assert!(error.to_string().contains("MCP response stream failed"), "{error}");
}

#[tokio::test]
async fn rejects_a_request_the_server_accepts_without_a_response() {
	let server = common::TestServer::listen(common::handler(|request| async move {
		let message = request.json();
		if message.get("method").and_then(Value::as_str) == Some("initialize") {
			return common::Resp::new(
				200,
				vec![("content-type", "application/json".to_owned())],
				common::RespBody::Bytes(
					json!({
						"jsonrpc": "2.0",
						"id": message["id"],
						"result": {
							"protocolVersion": LATEST_PROTOCOL_VERSION,
							"capabilities": {},
							"serverInfo": {"name": "s", "version": "1"}
						}
					})
					.to_string()
					.into_bytes(),
				),
			);
		}
		common::Resp::empty(202)
	}))
	.await;
	let mut options = StreamableHttpTransportOptions::new(server.url("/mcp"));
	options.open_get_stream = Some(false);
	let transport = Arc::new(StreamableHttpTransport::new(options));
	let client = McpClient::new(McpClientOptions::new("http-test", "1.0.0"));
	client.connect(transport).await.expect("connect");
	let error = client
		.call_tool("echo", None, Default::default())
		.await
		.expect_err("no response");
	assert!(error.to_string().contains("without a response"), "{error}");
}

#[tokio::test]
async fn applies_max_message_bytes_to_json_responses() {
	for (description_bytes, ok) in [(32, true), (2048, false)] {
		let body = json!({
			"jsonrpc": "2.0",
			"id": 1,
			"result": {"tools": [{"name": "echo", "description": "x".repeat(description_bytes), "inputSchema": {}}]}
		})
		.to_string();
		let fetch: rusty_mcp::auth_provider::FetchHandle = Arc::new(FnFetch::new(move |_request| {
			let body = body.clone();
			async move {
				Ok(FetchResponse {
					status: 200,
					headers: {
						let mut headers = reqwest::header::HeaderMap::new();
						headers.insert(
							reqwest::header::CONTENT_TYPE,
							reqwest::header::HeaderValue::from_static("application/json"),
						);
						headers
					},
					body: FetchBody::text(body),
				})
			}
		}));
		let mut options = StreamableHttpTransportOptions::new("http://127.0.0.1/mcp");
		options.max_message_bytes = Some(512);
		options.open_get_stream = Some(false);
		options.fetch = Some(fetch);
		let transport = StreamableHttpTransport::new(options);
		let messages: Arc<Mutex<Vec<JsonRpcMessage>>> = Arc::new(Mutex::new(Vec::new()));
		let seen = Arc::clone(&messages);
		let _subscription = transport.on_message(Arc::new(move |message| {
			seen.lock().expect("messages").push(message);
		}));
		transport.start().await.expect("start");
		let message = rusty_mcp::protocol::jsonrpc::parse_json_rpc_message(
			&json!({"jsonrpc": "2.0", "id": 1, "method": "tools/list"}),
		)
		.expect("message");
		let result = transport.send(message, McpTransportSendOptions::default()).await;
		transport.close().await.expect("close");
		if ok {
			result.expect("send");
			assert_eq!(messages.lock().expect("messages").len(), 1);
		} else {
			let error = result.expect_err("too big");
			assert_eq!(error.to_string(), "MCP JSON response exceeds 512 bytes");
		}
	}
}

#[tokio::test]
async fn decodes_json_responses_split_inside_a_bom_and_a_multi_byte_character() {
	let text = format!(
		"\u{FEFF}{}",
		json!({"jsonrpc": "2.0", "id": 1, "result": {"text": "é€"}})
	);
	let bytes = text.into_bytes();
	let fetch: rusty_mcp::auth_provider::FetchHandle = Arc::new(FnFetch::new(move |_request| {
		let chunks: Vec<Result<Bytes, McpError>> = bytes.iter().map(|byte| Ok(Bytes::from(vec![*byte]))).collect();
		async move {
			let mut headers = reqwest::header::HeaderMap::new();
			headers.insert(
				reqwest::header::CONTENT_TYPE,
				reqwest::header::HeaderValue::from_static("application/json"),
			);
			Ok(FetchResponse {
				status: 200,
				headers,
				body: FetchBody::stream(stream::iter(chunks)),
			})
		}
	}));
	let mut options = StreamableHttpTransportOptions::new("http://127.0.0.1/mcp");
	options.open_get_stream = Some(false);
	options.fetch = Some(fetch);
	let transport = StreamableHttpTransport::new(options);
	let messages: Arc<Mutex<Vec<JsonRpcMessage>>> = Arc::new(Mutex::new(Vec::new()));
	let seen = Arc::clone(&messages);
	let _subscription = transport.on_message(Arc::new(move |message| {
		seen.lock().expect("messages").push(message);
	}));
	transport.start().await.expect("start");
	transport
		.send(
			rusty_mcp::protocol::jsonrpc::parse_json_rpc_message(
				&json!({"jsonrpc": "2.0", "id": 1, "method": "tools/list"}),
			)
			.expect("message"),
			McpTransportSendOptions::default(),
		)
		.await
		.expect("send");
	transport.close().await.expect("close");
	assert_eq!(
		messages
			.lock()
			.expect("messages")
			.iter()
			.map(JsonRpcMessage::to_json)
			.collect::<Vec<_>>(),
		vec![json!({"jsonrpc": "2.0", "id": 1, "result": {"text": "é€"}})]
	);
}

pub struct FnFetch {
	handler:
		Arc<dyn Fn(FetchRequest) -> futures::future::BoxFuture<'static, Result<FetchResponse, McpError>> + Send + Sync>,
	requests: Arc<Mutex<Vec<(String, String)>>>,
}

impl FnFetch {
	fn new<F, Fut>(handler: F) -> Self
	where
		F: Fn(FetchRequest) -> Fut + Send + Sync + 'static,
		Fut: std::future::Future<Output = Result<FetchResponse, McpError>> + Send + 'static,
	{
		FnFetch {
			handler: Arc::new(move |request| handler(request).boxed()),
			requests: Arc::new(Mutex::new(Vec::new())),
		}
	}
}

#[async_trait]
impl McpFetch for FnFetch {
	async fn fetch(&self, request: FetchRequest) -> Result<FetchResponse, McpError> {
		self.requests
			.lock()
			.expect("requests")
			.push((request.method.to_string(), request.url.to_string()));
		(self.handler)(request).await
	}
}

#[tokio::test]
async fn reads_only_an_excerpt_of_http_error_bodies_and_cancels_the_rest() {
	let cancelled = Arc::new(AtomicBool::new(false));
	let cancel_flag = Arc::clone(&cancelled);
	let (sender, receiver) = mpsc::unbounded_channel::<Result<Bytes, McpError>>();
	let feed = sender.clone();
	std::thread::spawn(move || {
		for _ in 0..100_000 {
			if feed.send(Ok(Bytes::from(vec![b'x'; 1024]))).is_err() {
				break;
			}
		}
	});
	let body = FetchBody::stream(stream::unfold(receiver, move |mut receiver| {
		let cancel_flag = Arc::clone(&cancel_flag);
		async move {
			match receiver.recv().await {
				Some(item) => Some((item, receiver)),
				None => {
					cancel_flag.store(true, Ordering::SeqCst);
					None
				}
			}
		}
	}));
	let body = Arc::new(Mutex::new(Some(body)));
	let fetch: rusty_mcp::auth_provider::FetchHandle = Arc::new(FnFetch::new(move |_request| {
		let body = Arc::clone(&body);
		async move {
			let body = body.lock().expect("body").take().expect("one response");
			Ok(FetchResponse {
				status: 500,
				headers: reqwest::header::HeaderMap::new(),
				body,
			})
		}
	}));
	let mut options = StreamableHttpTransportOptions::new("http://127.0.0.1/mcp");
	options.open_get_stream = Some(false);
	options.fetch = Some(fetch);
	let transport = StreamableHttpTransport::new(options);
	transport.start().await.expect("start");
	let error = transport
		.send(
			rusty_mcp::protocol::jsonrpc::parse_json_rpc_message(
				&json!({"jsonrpc": "2.0", "id": 1, "method": "tools/list"}),
			)
			.expect("message"),
			McpTransportSendOptions::default(),
		)
		.await
		.expect_err("server error");
	let _ = transport.close().await;
	match error {
		McpError::Http { status, body, .. } => {
			assert_eq!(status, 500);
			assert_eq!(body.len(), 8 * 1024);
		}
		other => panic!("expected http error, got {other:?}"),
	}
}

#[tokio::test]
async fn classifies_an_expired_established_session() {
	let posts = Arc::new(AtomicUsize::new(0));
	let counter = Arc::clone(&posts);
	let (server, _requests) = start_protocol_server().await;
	let post_counter = Arc::clone(&counter);
	let server = common::TestServer::listen(common::handler(move |request| {
		let posts = Arc::clone(&post_counter);
		async move {
			if request.method == "POST" && posts.fetch_add(1, Ordering::SeqCst) >= 2 {
				return common::Resp::text(404, "gone");
			}
			protocol_handler(request, Arc::new(Mutex::new(Vec::new())), None).await
		}
	}))
	.await;
	let mut options = StreamableHttpTransportOptions::new(server.url("/mcp"));
	options.open_get_stream = Some(false);
	let transport = Arc::new(StreamableHttpTransport::new(options));
	let client = McpClient::new(McpClientOptions::new("http-test", "1.0.0"));
	client.connect(transport).await.expect("connect");
	let error = client.list_tools(Default::default()).await.expect_err("expired");
	assert!(matches!(error, McpError::SessionExpired(_)), "{error:?}");
	client.close().await.expect("close");
}

fn recorded_methods(requests: &[Recorded]) -> Vec<String> {
	requests
		.iter()
		.map(|entry| {
			entry
				.message
				.as_ref()
				.and_then(|message| message.get("method"))
				.and_then(Value::as_str)
				.map(str::to_owned)
				.unwrap_or_else(|| entry.method.clone())
		})
		.collect()
}

#[tokio::test]
async fn fails_only_the_request_whose_sse_stream_breaks() {
	let (release_slow, slow_gate) = {
		let (sender, receiver) = tokio::sync::oneshot::channel::<()>();
		let gate = Arc::new(tokio::sync::Mutex::new(Some(receiver)));
		let sender = std::sync::Mutex::new(Some(sender));
		let release: Arc<dyn Fn() + Send + Sync> = Arc::new(move || {
			if let Some(sender) = sender.lock().expect("sender").take() {
				let _ = sender.send(());
			}
		});
		(release, gate)
	};
	let gate = Arc::clone(&slow_gate);
	let server = common::TestServer::listen(common::handler(move |request| {
		let gate = Arc::clone(&gate);
		async move {
			if request.method != "POST" {
				return protocol_handler(request, Arc::new(Mutex::new(Vec::new())), None).await;
			}
			let message = request.json();
			let name = message
				.get("params")
				.and_then(|params| params.get("name"))
				.and_then(Value::as_str)
				.unwrap_or("");
			if name == "broken" {
				return common::Resp::sse("data: not json\n\n");
			}
			if name == "slow" {
				if let Some(receiver) = gate.lock().await.take() {
					let _ = receiver.await;
				}
			}
			protocol_handler(request, Arc::new(Mutex::new(Vec::new())), Some(message)).await
		}
	}))
	.await;
	let mut options = StreamableHttpTransportOptions::new(server.url("/mcp"));
	options.open_get_stream = Some(false);
	let transport = Arc::new(StreamableHttpTransport::new(options));
	let client = McpClient::new(McpClientOptions::new("http-test", "1.0.0"));
	let errors: Arc<Mutex<Vec<String>>> = Arc::new(Mutex::new(Vec::new()));
	let seen = Arc::clone(&errors);
	let _listener = client.on_error(Arc::new(move |error| {
		seen.lock().expect("errors").push(error.to_string());
	}));
	client.connect(transport).await.expect("connect");
	let slow_client = client.clone();
	let slow = tokio::spawn(async move { slow_client.call_tool("slow", None, Default::default()).await });
	tokio::time::sleep(Duration::from_millis(30)).await;
	let error = client
		.call_tool("broken", None, Default::default())
		.await
		.expect_err("broken");
	assert!(error.to_string().contains("MCP response stream failed"), "{error}");
	release_slow();
	assert_eq!(
		slow.await.expect("join").expect("slow").to_json(),
		json!({"content": [{"type": "text", "text": "hello"}]})
	);
	assert_eq!(errors.lock().expect("errors").len(), 1);
	client.close().await.expect("close");
}

#[tokio::test]
async fn opens_the_get_stream_after_initialization_and_sends_last_event_id_only_when_resuming() {
	let order: Arc<Mutex<Vec<String>>> = Arc::new(Mutex::new(Vec::new()));
	let requests: Arc<Mutex<Vec<Recorded>>> = Arc::new(Mutex::new(Vec::new()));
	let order_handler = Arc::clone(&order);
	let requests_handler = Arc::clone(&requests);
	let server = common::TestServer::listen(common::handler(move |request| {
		let order = Arc::clone(&order_handler);
		let requests = Arc::clone(&requests_handler);
		async move {
			if request.method != "POST" {
				order.lock().expect("order").push(request.method.clone());
				return protocol_handler(request, requests, None).await;
			}
			let message = request.json();
			order
				.lock()
				.expect("order")
				.push(message.get("method").and_then(Value::as_str).unwrap_or("").to_owned());
			protocol_handler(request, requests, Some(message)).await
		}
	}))
	.await;
	let transport = Arc::new(http_transport(&server.url("/mcp")));
	let client = McpClient::new(McpClientOptions::new("http-test", "1.0.0"));
	client.connect(transport).await.expect("connect");
	let _ = client.call_tool("echo", None, Default::default()).await.expect("call");
	let _ = client.list_tools(Default::default()).await.expect("tools");
	client.close().await.expect("close");
	let order = order.lock().expect("order").clone();
	let get = order.iter().position(|entry| entry == "GET").expect("GET");
	let initialized = order
		.iter()
		.position(|entry| entry == "notifications/initialized")
		.expect("initialized");
	assert!(get > initialized, "{order:?}");
	let requests = requests.lock().expect("requests").clone();
	assert!(requests.iter().all(|entry| entry.header("last-event-id").is_none()));
}

#[tokio::test]
async fn resumes_a_response_stream_the_server_closed_before_answering() {
	let resume_headers: Arc<Mutex<Vec<String>>> = Arc::new(Mutex::new(Vec::new()));
	let headers_handler = Arc::clone(&resume_headers);
	let server = common::TestServer::listen(common::handler(move |request| {
		let headers = Arc::clone(&headers_handler);
		async move {
			if request.method == "GET" {
				if let Some(last_event_id) = request.header("last-event-id") {
					headers.lock().expect("headers").push(last_event_id.to_owned());
					return common::Resp::sse(format!(
						"id: 2\ndata: {}\n\n",
						json!({
							"jsonrpc": "2.0",
							"id": 2,
							"result": {"content": [{"type": "text", "text": "resumed"}]}
						})
					));
				}
				return common::Resp::empty(405);
			}
			let message = request.json();
			if message.get("method").and_then(Value::as_str) != Some("tools/call") {
				return protocol_handler(request, Arc::new(Mutex::new(Vec::new())), Some(message)).await;
			}
			common::Resp::sse("id: 1\nretry: 5\ndata:\n\n")
		}
	}))
	.await;
	let mut options = StreamableHttpTransportOptions::new(server.url("/mcp"));
	options.open_get_stream = Some(false);
	let transport = Arc::new(StreamableHttpTransport::new(options));
	let client = McpClient::new(McpClientOptions::new("http-test", "1.0.0"));
	let errors: Arc<Mutex<Vec<String>>> = Arc::new(Mutex::new(Vec::new()));
	let seen = Arc::clone(&errors);
	let _listener = client.on_error(Arc::new(move |error| {
		seen.lock().expect("errors").push(error.to_string());
	}));
	client.connect(transport).await.expect("connect");
	assert_eq!(
		client
			.call_tool("echo", None, Default::default())
			.await
			.expect("call")
			.to_json(),
		json!({"content": [{"type": "text", "text": "resumed"}]})
	);
	assert_eq!(resume_headers.lock().expect("headers").clone(), vec!["1".to_owned()]);
	assert!(errors.lock().expect("errors").is_empty());
	client.close().await.expect("close");
}

#[tokio::test]
async fn matches_a_streamed_response_that_echoes_the_request_id_as_a_string() {
	let server = common::TestServer::listen(common::handler(|request| async move {
		if request.method != "POST" {
			return protocol_handler(request, Arc::new(Mutex::new(Vec::new())), None).await;
		}
		let message = request.json();
		if message.get("method").and_then(Value::as_str) != Some("tools/call") {
			return protocol_handler(request, Arc::new(Mutex::new(Vec::new())), Some(message)).await;
		}
		common::Resp::sse(format!(
			"id: e1\nretry: 5\ndata: {}\n\n",
			json!({
				"jsonrpc": "2.0",
				"id": message["id"].to_string(),
				"result": {"content": [{"type": "text", "text": "hello"}]}
			})
		))
	}))
	.await;
	let mut options = StreamableHttpTransportOptions::new(server.url("/mcp"));
	options.open_get_stream = Some(false);
	let transport = Arc::new(StreamableHttpTransport::new(options));
	let client = McpClient::new(McpClientOptions::new("http-test", "1.0.0"));
	let errors: Arc<Mutex<Vec<String>>> = Arc::new(Mutex::new(Vec::new()));
	let seen = Arc::clone(&errors);
	let _listener = client.on_error(Arc::new(move |error| {
		seen.lock().expect("errors").push(error.to_string());
	}));
	client.connect(transport).await.expect("connect");
	let mut request_options = McpRequestOptions::default();
	request_options.timeout_ms = Some(2_000);
	assert_eq!(
		client
			.call_tool("echo", None, request_options)
			.await
			.expect("call")
			.to_json(),
		json!({"content": [{"type": "text", "text": "hello"}]})
	);
	tokio::time::sleep(Duration::from_millis(50)).await;
	assert!(errors.lock().expect("errors").is_empty());
	client.close().await.expect("close");
}

#[tokio::test]
async fn reconnects_the_get_stream_after_it_drops() {
	let gets = Arc::new(AtomicUsize::new(0));
	let last_event_ids: Arc<Mutex<Vec<Option<String>>>> = Arc::new(Mutex::new(Vec::new()));
	let gets_handler = Arc::clone(&gets);
	let ids_handler = Arc::clone(&last_event_ids);
	let server = common::TestServer::listen(common::handler(move |request| {
		let gets = Arc::clone(&gets_handler);
		let ids = Arc::clone(&ids_handler);
		async move {
			if request.method != "GET" {
				return protocol_handler(request, Arc::new(Mutex::new(Vec::new())), None).await;
			}
			let count = gets.fetch_add(1, Ordering::SeqCst) + 1;
			ids.lock()
				.expect("ids")
				.push(request.header("last-event-id").map(str::to_owned));
			let notification = json!({"jsonrpc": "2.0", "method": "notifications/tools/list_changed"});
			if count == 1 {
				return common::Resp::sse(format!("id: g1\ndata: {notification}\n\n"));
			}
			let (sender, receiver) = mpsc::unbounded_channel::<Bytes>();
			let _ = sender.send(Bytes::from(format!("id: g2\ndata: {notification}\n\n")));
			let keep = sender.clone();
			tokio::spawn(async move {
				loop {
					tokio::time::sleep(Duration::from_millis(50)).await;
					if keep.send(Bytes::from_static(b": keepalive\n\n")).is_err() {
						break;
					}
				}
			});
			std::mem::forget(sender);
			common::Resp::stream(200, "text/event-stream", receiver, None)
		}
	}))
	.await;
	let mut options = StreamableHttpTransportOptions::new(server.url("/mcp"));
	options.reconnect = Some(rusty_mcp::transports::streamable_http::StreamableHttpReconnectOptions {
		initial_delay_ms: Some(1),
		max_delay_ms: None,
		max_retries: None,
	});
	let transport = Arc::new(StreamableHttpTransport::new(options));
	let client = McpClient::new(McpClientOptions::new("http-test", "1.0.0"));
	let changes = Arc::new(AtomicUsize::new(0));
	let count = Arc::clone(&changes);
	let _listener = client.on_notification(
		"notifications/tools/list_changed",
		Arc::new(move |_| {
			count.fetch_add(1, Ordering::SeqCst);
		}),
	);
	client.connect(transport).await.expect("connect");
	assert!(
		common::wait_for(|| changes.load(Ordering::SeqCst) >= 2, Duration::from_secs(3)).await,
		"{:?}",
		last_event_ids.lock().expect("ids")
	);
	assert_eq!(
		last_event_ids.lock().expect("ids").clone(),
		vec![None, Some("g1".to_owned())]
	);
	client.close().await.expect("close");
}

struct TestAuthProvider {
	token: Arc<dyn Fn() -> Option<String> + Send + Sync>,
	on_unauthorized: Arc<
		dyn Fn(
				rusty_mcp::auth_provider::UnauthorizedContext,
			) -> futures::future::BoxFuture<'static, Result<(), McpError>>
			+ Send
			+ Sync,
	>,
}

#[async_trait]
impl rusty_mcp::auth_provider::AuthProvider for TestAuthProvider {
	async fn token(&self) -> Option<String> {
		(self.token)()
	}

	async fn on_unauthorized(&self, context: rusty_mcp::auth_provider::UnauthorizedContext) -> Result<(), McpError> {
		(self.on_unauthorized)(context).await
	}
}

#[tokio::test]
async fn hands_401_and_insufficient_scope_403_responses_to_the_auth_provider_with_the_rejected_token() {
	let token = Arc::new(Mutex::new("old".to_owned()));
	let seen: Arc<Mutex<Vec<(u16, Option<String>)>>> = Arc::new(Mutex::new(Vec::new()));
	let token_handler = Arc::clone(&token);
	let seen_handler = Arc::clone(&seen);
	let provider = Arc::new(TestAuthProvider {
		token: {
			let token = Arc::clone(&token);
			Arc::new(move || Some(token.lock().expect("token").clone()))
		},
		on_unauthorized: Arc::new(move |context| {
			let token = Arc::clone(&token_handler);
			let seen = Arc::clone(&seen_handler);
			async move {
				seen.lock()
					.expect("seen")
					.push((context.response.status, context.token.clone()));
				if context.response.status == 401 {
					*token.lock().expect("token") = "new".into();
				} else {
					*token.lock().expect("token") = "admin".into();
				}
				Ok(())
			}
			.boxed()
		}),
	});
	let server = common::TestServer::listen(common::handler(|request| async move {
		let authorization = request.header("authorization").unwrap_or("");
		if request.method == "POST" && authorization == "Bearer old" {
			return common::Resp::new(
				401,
				vec![("www-authenticate", "Bearer".to_owned())],
				common::RespBody::Empty,
			);
		}
		if request.method == "POST" && authorization == "Bearer new" {
			let message = request.json();
			if message.get("method").and_then(Value::as_str) == Some("tools/call") {
				return common::Resp::new(
					403,
					vec![(
						"www-authenticate",
						"Bearer error=\"insufficient_scope\", scope=\"admin\"".to_owned(),
					)],
					common::RespBody::Empty,
				);
			}
		}
		protocol_handler(request, Arc::new(Mutex::new(Vec::new())), None).await
	}))
	.await;
	let mut options = StreamableHttpTransportOptions::new(server.url("/mcp"));
	options.open_get_stream = Some(false);
	options.auth_provider = Some(provider);
	let transport = Arc::new(StreamableHttpTransport::new(options));
	let client = McpClient::new(McpClientOptions::new("http-test", "1.0.0"));
	client.connect(transport).await.expect("connect");
	assert_eq!(
		client
			.call_tool("echo", None, Default::default())
			.await
			.expect("call")
			.to_json(),
		json!({"content": [{"type": "text", "text": "hello"}]})
	);
	assert_eq!(
		seen.lock().expect("seen").clone(),
		vec![(401, Some("old".to_owned())), (403, Some("new".to_owned()))]
	);
	client.close().await.expect("close");
}

#[tokio::test]
async fn closes_the_session_with_the_last_requests_token_without_asking_the_auth_provider() {
	let (server, requests) = start_protocol_server().await;
	let calls = Arc::new(AtomicUsize::new(0));
	let counter = Arc::clone(&calls);
	let provider = Arc::new(TestAuthProvider {
		token: Arc::new(move || Some(format!("token-{}", counter.fetch_add(1, Ordering::SeqCst) + 1))),
		on_unauthorized: Arc::new(|_| async { Ok(()) }.boxed()),
	});
	let mut options = StreamableHttpTransportOptions::new(server.url("/mcp"));
	options.open_get_stream = Some(false);
	options.auth_provider = Some(provider);
	let transport = Arc::new(StreamableHttpTransport::new(options));
	let client = McpClient::new(McpClientOptions::new("http-test", "1.0.0"));
	client.connect(transport).await.expect("connect");
	let before = calls.load(Ordering::SeqCst);
	client.close().await.expect("close");
	assert_eq!(calls.load(Ordering::SeqCst), before);
	let requests = requests.lock().expect("requests").clone();
	let deletes: Vec<&Recorded> = requests.iter().filter(|entry| entry.method == "DELETE").collect();
	assert_eq!(
		deletes
			.iter()
			.map(|entry| entry.header("authorization").map(str::to_owned))
			.collect::<Vec<_>>(),
		vec![Some(format!("Bearer token-{before}"))]
	);
	assert_eq!(deletes[0].header("mcp-session-id"), Some("session-1"));
}

async fn stateless_handler(request: common::Req) -> common::Resp {
	let message = request.json();
	let reply = |status: u16, payload: Value| {
		common::Resp::new(
			status,
			vec![
				("content-type", "application/json".to_owned()),
				("mcp-session-id", "ignored".to_owned()),
			],
			common::RespBody::Bytes({
				let mut body = Map::new();
				body.insert("jsonrpc".into(), json!("2.0"));
				body.insert("id".into(), message.get("id").cloned().unwrap_or(Value::Null));
				if let Some(fields) = payload.as_object() {
					for (key, value) in fields {
						body.insert(key.clone(), value.clone());
					}
				}
				Value::Object(body).to_string().into_bytes()
			}),
		)
	};
	match message.get("method").and_then(Value::as_str) {
		Some("initialize") => reply(
			400,
			json!({"error": {"code": -32022, "message": "Unsupported protocol version", "data": {"supported": ["2026-07-28"]}}}),
		),
		Some("server/discover") => reply(
			200,
			json!({"result": {"supportedVersions": ["2026-07-28"], "capabilities": {"tools": {}}}}),
		),
		Some("tools/list") => reply(
			200,
			json!({"result": {"tools": [{"name": "deploy", "inputSchema": {"type": "object", "properties": {"region": {"type": "string", "x-mcp-header": "Region"}}}}]}}),
		),
		Some("resources/read") => reply(404, json!({"error": {"code": -32602, "message": "Unknown resource"}})),
		_ => common::Resp::sse(format!(
			"id: 1\ndata: {}\n\n",
			json!({
				"jsonrpc": "2.0",
				"id": message["id"],
				"result": {"content": [{"type": "text", "text": "done"}]}
			})
		)),
	}
}

#[tokio::test]
async fn falls_back_from_a_rejected_initialize_and_sends_requests_without_a_session() {
	let requests: Arc<Mutex<Vec<Recorded>>> = Arc::new(Mutex::new(Vec::new()));
	let recorded = Arc::clone(&requests);
	let server = common::TestServer::listen(common::handler(move |request| {
		let requests = Arc::clone(&recorded);
		async move {
			let mut headers = request.headers.clone();
			headers.remove("host");
			let message = request.json();
			requests.lock().expect("requests").push(Recorded {
				method: "POST".into(),
				headers,
				message: Some(message),
			});
			stateless_handler(request).await
		}
	}))
	.await;
	let transport = Arc::new(http_transport(&server.url("/mcp")));
	let client = McpClient::new(McpClientOptions::new("http-test", "1.0.0"));
	client.connect(transport.clone()).await.expect("connect");
	assert_eq!(client.protocol_version().as_deref(), Some("2026-07-28"));
	let _ = client.list_tools(Default::default()).await.expect("tools");
	assert_eq!(
		client
			.call_tool(
				"deploy",
				Some(Map::from_iter([("region".into(), json!("Zürich"))])),
				Default::default()
			)
			.await
			.expect("call")
			.to_json(),
		json!({"content": [{"type": "text", "text": "done"}]})
	);
	let error = client
		.read_resource("file:///missing", Default::default())
		.await
		.expect_err("unknown");
	assert_eq!(error.code(), Some(-32602));
	client.close().await.expect("close");
	assert!(transport.session_id().is_none());

	let requests = requests.lock().expect("requests").clone();
	assert_eq!(
		recorded_methods(&requests),
		vec![
			"initialize",
			"server/discover",
			"tools/list",
			"tools/call",
			"resources/read"
		]
	);
	assert!(requests[0].header("mcp-method").is_none());
	for entry in &requests[1..] {
		assert_eq!(entry.header("mcp-protocol-version"), Some("2026-07-28"));
		assert_eq!(
			entry.header("mcp-method"),
			entry
				.message
				.as_ref()
				.and_then(|message| message.get("method"))
				.and_then(Value::as_str)
		);
		assert!(entry.header("mcp-session-id").is_none());
	}
	let call = requests
		.iter()
		.find(|entry| {
			entry
				.message
				.as_ref()
				.and_then(|message| message.get("method"))
				.and_then(Value::as_str)
				== Some("tools/call")
		})
		.expect("call");
	assert_eq!(call.header("mcp-name"), Some("deploy"));
	assert_eq!(call.header("mcp-param-region"), Some("=?base64?WsO8cmljaA==?="));
	let read = requests
		.iter()
		.find(|entry| {
			entry
				.message
				.as_ref()
				.and_then(|message| message.get("method"))
				.and_then(Value::as_str)
				== Some("resources/read")
		})
		.expect("read");
	assert_eq!(read.header("mcp-name"), Some("file:///missing"));
}

#[tokio::test]
async fn drops_the_session_of_an_initialize_answered_with_the_stateless_revision() {
	let requests: Arc<Mutex<Vec<Recorded>>> = Arc::new(Mutex::new(Vec::new()));
	let recorded = Arc::clone(&requests);
	let server = common::TestServer::listen(common::handler(move |request| {
		let requests = Arc::clone(&recorded);
		async move {
			let mut headers = request.headers.clone();
			headers.remove("host");
			let message = request.json();
			requests.lock().expect("requests").push(Recorded {
				method: "POST".into(),
				headers,
				message: Some(message.clone()),
			});
			if message.get("method").and_then(Value::as_str) == Some("initialize") {
				return common::Resp::new(
					200,
					vec![
						("content-type", "application/json".to_owned()),
						("mcp-session-id", "session-1".to_owned()),
					],
					common::RespBody::Bytes(
						json!({
							"jsonrpc": "2.0",
							"id": message["id"],
							"result": {"protocolVersion": "2026-07-28", "capabilities": {}, "serverInfo": {"name": "s", "version": "1"}}
						})
						.to_string()
						.into_bytes(),
					),
				);
			}
			stateless_handler(request).await
		}
	}))
	.await;
	let transport = Arc::new(http_transport(&server.url("/mcp")));
	let client = McpClient::new(McpClientOptions::new("http-test", "1.0.0"));
	client.connect(transport).await.expect("connect");
	let _ = client.list_tools(Default::default()).await.expect("tools");
	client.close().await.expect("close");
	let requests = requests.lock().expect("requests").clone();
	assert_eq!(
		recorded_methods(&requests),
		vec!["initialize", "server/discover", "tools/list"]
	);
	assert!(
		requests[1..]
			.iter()
			.all(|entry| entry.header("mcp-session-id").is_none())
	);
}

#[tokio::test]
async fn reports_a_sign_in_a_stateless_server_requires_after_rejecting_initialize() {
	let server = common::TestServer::listen(common::handler(|request| async move {
		let message = request.json();
		if message.get("method").and_then(Value::as_str) == Some("initialize") {
			return common::Resp::new(
				400,
				vec![("content-type", "application/json".to_owned())],
				common::RespBody::Bytes(
					json!({
						"jsonrpc": "2.0",
						"id": message["id"],
						"error": {"code": -32020, "message": "Missing MCP-Protocol-Version header"}
					})
					.to_string()
					.into_bytes(),
				),
			);
		}
		common::Resp::new(
			401,
			vec![(
				"www-authenticate",
				"Bearer resource_metadata=\"https://example.com/meta\"".to_owned(),
			)],
			common::RespBody::Empty,
		)
	}))
	.await;
	let client = McpClient::new(McpClientOptions::new("http-test", "1.0.0"));
	let error = client
		.connect(Arc::new(http_transport(&server.url("/mcp"))))
		.await
		.expect_err("sign in");
	assert!(matches!(error, McpError::AuthRequired { .. }), "{error:?}");
}

#[tokio::test]
async fn cancels_a_request_by_closing_its_response_stream_and_does_not_resume_streams() {
	let closed: Arc<Mutex<Vec<String>>> = Arc::new(Mutex::new(Vec::new()));
	let requests: Arc<Mutex<Vec<Recorded>>> = Arc::new(Mutex::new(Vec::new()));
	let closed_handler = Arc::clone(&closed);
	let requests_handler = Arc::clone(&requests);
	let server = common::TestServer::listen(common::handler(move |request| {
		let closed = Arc::clone(&closed_handler);
		let requests = Arc::clone(&requests_handler);
		async move {
			if request.method != "POST" {
				let mut headers = request.headers.clone();
				headers.remove("host");
				requests.lock().expect("requests").push(Recorded {
					method: request.method.clone(),
					headers,
					message: None,
				});
				return common::Resp::empty(405);
			}
			let message = request.json();
			if message.get("method").and_then(Value::as_str) != Some("tools/call") {
				let mut headers = request.headers.clone();
				headers.remove("host");
				requests.lock().expect("requests").push(Recorded {
					method: "POST".into(),
					headers,
					message: Some(message.clone()),
				});
				return stateless_handler(request).await;
			}
			let name = message
				.get("params")
				.and_then(|params| params.get("name"))
				.and_then(Value::as_str)
				.unwrap_or("")
				.to_owned();
			let mut headers = request.headers.clone();
			headers.remove("host");
			requests.lock().expect("requests").push(Recorded {
				method: "POST".into(),
				headers,
				message: Some(message),
			});
			if name == "dropped" {
				return common::Resp::sse("id: 1\nretry: 5\ndata:\n\n");
			}
			let (sender, receiver) = mpsc::unbounded_channel::<Bytes>();
			let keep = sender.clone();
			let closed = Arc::clone(&closed);
			let close_closed = Arc::clone(&closed);
			let task_name = name.clone();
			tokio::spawn(async move {
				let _ = keep.send(Bytes::from_static(b": waiting\n\n"));
				loop {
					tokio::time::sleep(Duration::from_millis(20)).await;
					if keep.send(Bytes::from_static(b": waiting\n\n")).is_err() {
						closed.lock().expect("closed").push(task_name.clone());
						break;
					}
				}
			});
			std::mem::forget(sender);
			let close_name = name.clone();
			common::Resp::stream(
				200,
				"text/event-stream",
				receiver,
				Some(Arc::new(move || {
					close_closed.lock().expect("closed").push(close_name.clone())
				})),
			)
		}
	}))
	.await;
	let transport = Arc::new(http_transport(&server.url("/mcp")));
	let client = McpClient::new(McpClientOptions::new("http-test", "1.0.0"));
	client.connect(transport).await.expect("connect");
	let signal = rusty_mcp::AbortSignal::new();
	let waiting_client = client.clone();
	let waiting_signal = signal.clone();
	let waiting = tokio::spawn(async move {
		waiting_client
			.call_tool(
				"wait",
				None,
				McpRequestOptions {
					signal: Some(waiting_signal),
					..Default::default()
				},
			)
			.await
	});
	tokio::time::sleep(Duration::from_millis(50)).await;
	signal.abort("stop");
	let error = waiting.await.expect("join").expect_err("aborted");
	assert!(matches!(error, McpError::Aborted(_)));
	assert!(
		common::wait_for(
			|| closed.lock().expect("closed").contains(&"wait".to_owned()),
			Duration::from_secs(2)
		)
		.await
	);
	let error = client
		.call_tool("dropped", None, Default::default())
		.await
		.expect_err("dropped");
	assert!(error.to_string().contains("MCP response stream failed"), "{error}");
	client.close().await.expect("close");
	let requests = requests.lock().expect("requests").clone();
	assert!(!requests.iter().any(|entry| entry.method == "GET"));
	assert!(!requests.iter().any(|entry| {
		entry
			.message
			.as_ref()
			.and_then(|message| message.get("method"))
			.and_then(Value::as_str)
			== Some("notifications/cancelled")
	}));
}

#[tokio::test]
async fn keeps_a_subscription_on_its_response_stream_and_ends_it_by_closing_the_stream() {
	let stream_closed = Arc::new(AtomicBool::new(false));
	let requests: Arc<Mutex<Vec<Recorded>>> = Arc::new(Mutex::new(Vec::new()));
	let closed_handler = Arc::clone(&stream_closed);
	let requests_handler = Arc::clone(&requests);
	let server = common::TestServer::listen(common::handler(move |request| {
		let stream_closed = Arc::clone(&closed_handler);
		let requests = Arc::clone(&requests_handler);
		async move {
			if request.method != "POST" {
				return stateless_handler(request).await;
			}
			let message = request.json();
			let mut headers = request.headers.clone();
			headers.remove("host");
			requests.lock().expect("requests").push(Recorded {
				method: "POST".into(),
				headers,
				message: Some(message.clone()),
			});
			if message.get("method").and_then(Value::as_str) != Some("subscriptions/listen") {
				return stateless_handler(request).await;
			}
			let meta = json!({"io.modelcontextprotocol/subscriptionId": message["id"]});
			let ack = json!({
				"jsonrpc": "2.0",
				"method": "notifications/subscriptions/acknowledged",
				"params": {"_meta": meta, "notifications": {"toolsListChanged": true}}
			});
			let changed = json!({
				"jsonrpc": "2.0",
				"method": "notifications/tools/list_changed",
				"params": {"_meta": meta}
			});
			let (sender, receiver) = mpsc::unbounded_channel::<Bytes>();
			let keep = sender.clone();
			let closed = Arc::clone(&stream_closed);
			tokio::spawn(async move {
				let _ = keep.send(Bytes::from(format!("data: {ack}\n\ndata: {changed}\n\n")));
				loop {
					tokio::time::sleep(Duration::from_millis(20)).await;
					if keep.send(Bytes::from_static(b": waiting\n\n")).is_err() {
						closed.store(true, Ordering::SeqCst);
						break;
					}
				}
			});
			std::mem::forget(sender);
			common::Resp::stream(
				200,
				"text/event-stream",
				receiver,
				Some(Arc::new({
					let closed = Arc::clone(&stream_closed);
					move || closed.store(true, Ordering::SeqCst)
				})),
			)
		}
	}))
	.await;
	let transport = Arc::new(http_transport(&server.url("/mcp")));
	let client = McpClient::new(McpClientOptions::new("http-test", "1.0.0"));
	client.connect(transport).await.expect("connect");
	let changes = Arc::new(AtomicUsize::new(0));
	let count = Arc::clone(&changes);
	let _listener = client.on_notification(
		"notifications/tools/list_changed",
		Arc::new(move |_| {
			count.fetch_add(1, Ordering::SeqCst);
		}),
	);
	let subscription: McpSubscription = client
		.listen(
			rusty_mcp::protocol::types::SubscriptionFilter {
				tools_list_changed: Some(true),
				..Default::default()
			},
			Default::default(),
		)
		.await
		.expect("listen");
	assert_eq!(
		changes.load(Ordering::SeqCst),
		1,
		"notification not delivered: {:?}",
		requests.lock().expect("requests")
	);
	subscription.close();
	subscription.closed().await.expect("closed");
	assert!(
		common::wait_for(|| stream_closed.load(Ordering::SeqCst), Duration::from_secs(2)).await,
		"stream not closed"
	);
	client.close().await.expect("close");
	let requests = requests.lock().expect("requests").clone();
	let listen = requests
		.iter()
		.find(|entry| {
			entry
				.message
				.as_ref()
				.and_then(|message| message.get("method"))
				.and_then(Value::as_str)
				== Some("subscriptions/listen")
		})
		.expect("listen request");
	assert_eq!(listen.header("mcp-method"), Some("subscriptions/listen"));
	assert!(!requests.iter().any(|entry| {
		entry
			.message
			.as_ref()
			.and_then(|message| message.get("method"))
			.and_then(Value::as_str)
			== Some("notifications/cancelled")
	}));
}

#[tokio::test]
async fn does_not_retry_requests_that_were_cancelled_while_authorization_was_recovering() {
	let token = Arc::new(Mutex::new("old".to_owned()));
	let executed: Arc<Mutex<Vec<String>>> = Arc::new(Mutex::new(Vec::new()));
	let (release_sender, release_receiver) = tokio::sync::oneshot::channel::<()>();
	let release = Arc::new(std::sync::Mutex::new(Some(release_sender)));
	let refresh_gate = Arc::new(tokio::sync::Mutex::new(Some(release_receiver)));
	let refreshes = Arc::new(AtomicUsize::new(0));
	let waiting = Arc::new(AtomicUsize::new(0));
	let all_waiting = Arc::new(tokio::sync::Notify::new());
	let provider_token = Arc::clone(&token);
	let refresh_token = Arc::clone(&token);
	let provider_waiting = Arc::clone(&waiting);
	let provider_gate = Arc::clone(&refresh_gate);
	let provider_notify = Arc::clone(&all_waiting);
	let provider_refreshes = Arc::clone(&refreshes);
	let in_flight: Arc<
		tokio::sync::Mutex<Option<futures::future::Shared<futures::future::BoxFuture<'static, Result<(), McpError>>>>>,
	> = Arc::new(tokio::sync::Mutex::new(None));
	let provider = Arc::new(TestAuthProvider {
		token: Arc::new(move || Some(provider_token.lock().expect("token").clone())),
		on_unauthorized: Arc::new(move |_| {
			let waiting = Arc::clone(&provider_waiting);
			let gate = Arc::clone(&provider_gate);
			let notify = Arc::clone(&provider_notify);
			let refreshes = Arc::clone(&provider_refreshes);
			let in_flight = Arc::clone(&in_flight);
			let refresh_token = Arc::clone(&refresh_token);
			async move {
				let refresh = {
					let mut slot = in_flight.lock().await;
					if let Some(refresh) = &*slot {
						refresh.clone()
					} else {
						refreshes.fetch_add(1, Ordering::SeqCst);
						let refresh = async move {
							let mut gate = gate.lock().await;
							if let Some(receiver) = gate.take() {
								let _ = receiver.await;
							}
							*refresh_token.lock().expect("token") = "new".into();
							Ok(())
						}
						.boxed()
						.shared();
						*slot = Some(refresh.clone());
						refresh
					}
				};
				if waiting.fetch_add(1, Ordering::SeqCst) + 1 == 3 {
					notify.notify_waiters();
				}
				refresh.await
			}
			.boxed()
		}),
	});
	let executed_handler = Arc::clone(&executed);
	let server = common::TestServer::listen(common::handler(move |request| {
		let executed = Arc::clone(&executed_handler);
		async move {
			let authorization = request.header("authorization").unwrap_or("");
			let message = request.json();
			if message.get("method").and_then(Value::as_str) == Some("tools/call") {
				if authorization == "Bearer old" {
					return common::Resp::new(
						401,
						vec![("www-authenticate", "Bearer".to_owned())],
						common::RespBody::Empty,
					);
				}
				let name = message
					.get("params")
					.and_then(|params| params.get("name"))
					.and_then(Value::as_str)
					.unwrap_or("")
					.to_owned();
				executed.lock().expect("executed").push(name);
			}
			protocol_handler(request, Arc::new(Mutex::new(Vec::new())), Some(message)).await
		}
	}))
	.await;
	let mut options = StreamableHttpTransportOptions::new(server.url("/mcp"));
	options.open_get_stream = Some(false);
	options.auth_provider = Some(provider);
	let transport = Arc::new(StreamableHttpTransport::new(options));
	let client = McpClient::new(McpClientOptions::new("http-test", "1.0.0"));
	client.connect(transport).await.expect("connect");
	let signal = rusty_mcp::AbortSignal::new();
	let aborted_client = client.clone();
	let aborted_signal = signal.clone();
	let aborted = tokio::spawn(async move {
		aborted_client
			.call_tool(
				"aborted",
				None,
				McpRequestOptions {
					signal: Some(aborted_signal),
					..Default::default()
				},
			)
			.await
	});
	let timed_client = client.clone();
	let timed_out = tokio::spawn(async move {
		timed_client
			.call_tool(
				"timed-out",
				None,
				McpRequestOptions {
					timeout_ms: Some(200),
					..Default::default()
				},
			)
			.await
	});
	let kept_client = client.clone();
	let kept = tokio::spawn(async move { kept_client.call_tool("kept", None, Default::default()).await });
	tokio::time::timeout(Duration::from_secs(3), all_waiting.notified())
		.await
		.expect("all requests wait for the refresh");
	signal.abort("stop");
	assert!(matches!(aborted.await.expect("join"), Err(McpError::Aborted(_))));
	assert!(matches!(timed_out.await.expect("join"), Err(McpError::Timeout(200))));
	if let Some(sender) = release.lock().expect("release").take() {
		let _ = sender.send(());
	}
	assert_eq!(
		kept.await.expect("join").expect("kept").to_json(),
		json!({"content": [{"type": "text", "text": "hello"}]})
	);
	assert_eq!(executed.lock().expect("executed").clone(), vec!["kept".to_owned()]);
	assert_eq!(refreshes.load(Ordering::SeqCst), 1);
	client.close().await.expect("close");
}
