// Archived reference crate kept as a workspace member; it is not wired into the Rusty product.
#![allow(warnings, clippy::all)]
mod common;

use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use async_trait::async_trait;
use futures::FutureExt;
use futures::future::BoxFuture;
use rusty_mcp::client::{McpClient, McpClientOptions, McpRequestOptions, McpSubscription, RootsSource};
use rusty_mcp::protocol::jsonrpc::{JsonRpcMessage, JsonRpcRequest, McpError};
use rusty_mcp::protocol::stateless::STATELESS_ERROR_CODES;
use rusty_mcp::protocol::types::{
	ClientCapabilities, LATEST_PROTOCOL_VERSION, STATELESS_PROTOCOL_VERSION, SubscriptionFilter,
};
use rusty_mcp::testing::{InMemoryTransport, create_in_memory_transport_pair};
use rusty_mcp::transports::transport::{
	McpTransport, McpTransportCloseListener, McpTransportErrorListener, McpTransportMessageListener,
	McpTransportSendOptions, Subscription,
};
use serde_json::{Map, Value, json};

type Handler = Arc<dyn Fn(Value, JsonRpcRequest) -> BoxFuture<'static, Result<Value, McpError>> + Send + Sync>;

struct TestServer {
	transport: Arc<InMemoryTransport>,
	handlers: Arc<Mutex<HashMap<String, Handler>>>,
	messages: Arc<Mutex<Vec<Value>>>,
	_subscription: rusty_mcp::transports::transport::Subscription,
}

impl TestServer {
	fn set_handler<F, Fut>(&self, method: &str, handler: F)
	where
		F: Fn(Value, JsonRpcRequest) -> Fut + Send + Sync + 'static,
		Fut: std::future::Future<Output = Result<Value, McpError>> + Send + 'static,
	{
		self.handlers.lock().expect("handlers").insert(
			method.to_owned(),
			Arc::new(move |params, request| handler(params, request).boxed()),
		);
	}

	fn messages(&self) -> Vec<Value> {
		self.messages.lock().expect("messages").clone()
	}

	fn requests(&self) -> Vec<JsonRpcRequest> {
		self.messages()
			.into_iter()
			.filter(|message| message.get("method").is_some() && message.get("id").is_some())
			.filter_map(|message| serde_json::from_value(message).ok())
			.collect()
	}

	async fn send(&self, message: Value) {
		let message = rusty_mcp::protocol::jsonrpc::parse_json_rpc_message(&message).expect("server message");
		self.transport
			.send(message, McpTransportSendOptions::default())
			.await
			.expect("server send");
	}
}

async fn create_server() -> (Arc<InMemoryTransport>, TestServer) {
	let (client_transport, server_transport) = create_in_memory_transport_pair();
	let handlers: Arc<Mutex<HashMap<String, Handler>>> = Arc::new(Mutex::new(HashMap::new()));
	let messages: Arc<Mutex<Vec<Value>>> = Arc::new(Mutex::new(Vec::new()));
	let server_handlers = Arc::clone(&handlers);
	let server_messages = Arc::clone(&messages);
	let server = server_transport.clone();
	let _subscription = server_transport.on_message(Arc::new(move |message: JsonRpcMessage| {
		let value = message.to_json();
		server_messages.lock().expect("messages").push(value);
		let JsonRpcMessage::Request(request) = message else {
			return;
		};
		let handler = server_handlers.lock().expect("handlers").get(&request.method).cloned();
		let transport = Arc::clone(&server);
		let request_clone = request.clone();
		tokio::spawn(async move {
			let result = match handler {
				Some(handler) => handler(request_clone.params.clone().unwrap_or(Value::Null), request_clone).await,
				None => Err(McpError::rpc(-32601, format!("Method not found: {}", request.method))),
			};
			let message = match result {
				Ok(value) => json!({"jsonrpc": "2.0", "id": request.id, "result": value}),
				Err(error) => {
					let object = error.into_error_object();
					json!({
						"jsonrpc": "2.0",
						"id": request.id,
						"error": {
							"code": object.code,
							"message": object.message,
							"data": object.data,
						}
					})
				}
			};
			let message = rusty_mcp::protocol::jsonrpc::parse_json_rpc_message(&message).expect("response");
			let _ = transport.send(message, McpTransportSendOptions::default()).await;
		});
	}));
	server_transport.start().await.expect("server start");
	let server = TestServer {
		transport: server_transport,
		handlers,
		messages,
		_subscription,
	};
	server.set_handler("initialize", |_params, _request| async move {
		Ok(json!({
			"protocolVersion": LATEST_PROTOCOL_VERSION,
			"capabilities": {"tools": {"listChanged": true}},
			"serverInfo": {"name": "test-server", "version": "1.0.0"},
			"instructions": "Use test tools."
		}))
	});
	(client_transport, server)
}

async fn connect() -> (McpClient, TestServer) {
	let (client_transport, server) = create_server().await;
	let client = McpClient::new(McpClientOptions::new("test-client", "2.0.0"));
	client.connect(client_transport).await.expect("connect");
	(client, server)
}

fn options() -> McpRequestOptions {
	McpRequestOptions::default()
}

#[tokio::test]
async fn initializes_the_connection_before_exposing_server_information() {
	let (client, server) = connect().await;
	assert_eq!(client.connection_state(), rusty_mcp::ClientState::Connected);
	assert_eq!(client.protocol_version().as_deref(), Some(LATEST_PROTOCOL_VERSION));
	assert_eq!(
		serde_json::to_value(client.server_info()).expect("server info"),
		json!({"name": "test-server", "version": "1.0.0"})
	);
	assert_eq!(
		serde_json::to_value(client.server_capabilities()).expect("capabilities"),
		json!({"tools": {"listChanged": true}})
	);
	assert_eq!(client.instructions().as_deref(), Some("Use test tools."));
	assert!(
		common::wait_for(|| server.messages().len() == 2, Duration::from_secs(2)).await,
		"server saw {:?}",
		server.messages()
	);
	assert_eq!(
		server.messages(),
		vec![
			json!({
				"jsonrpc": "2.0",
				"id": 1,
				"method": "initialize",
				"params": {
					"protocolVersion": LATEST_PROTOCOL_VERSION,
					"capabilities": {},
					"clientInfo": {"name": "test-client", "version": "2.0.0"}
				}
			}),
			json!({"jsonrpc": "2.0", "method": "notifications/initialized"}),
		]
	);
	client.close().await.expect("close");
}

#[tokio::test]
async fn paginates_tools_and_preserves_protocol_tool_definitions() {
	let (client, server) = connect().await;
	server.set_handler("tools/list", |params, _request| async move {
		let cursor = params.get("cursor").and_then(Value::as_str);
		Ok(match cursor {
			None => json!({
				"tools": [{"name": "search", "description": "Search", "inputSchema": {"type": "object"}}],
				"nextCursor": "page-2"
			}),
			Some(_) => json!({
				"tools": [{
					"name": "read",
					"inputSchema": {"type": "object"},
					"outputSchema": {"type": "object"},
					"annotations": {"readOnlyHint": true}
				}],
				"nextCursor": ""
			}),
		})
	});
	let tools = client.list_tools(options()).await.expect("list tools");
	assert_eq!(
		serde_json::to_value(&tools).expect("tools"),
		json!([
			{"name": "search", "description": "Search", "inputSchema": {"type": "object"}},
			{"name": "read", "inputSchema": {"type": "object"}, "outputSchema": {"type": "object"}, "annotations": {"readOnlyHint": true}}
		])
	);
	client.close().await.expect("close");
}

#[tokio::test]
async fn lists_and_reads_resources() {
	let (client, server) = connect().await;
	server.set_handler("resources/list", |params, _request| async move {
		Ok(match params.get("cursor").and_then(Value::as_str) {
			None => {
				json!({"resources": [{"uri": "file:///a", "name": "a", "mimeType": "text/plain"}], "nextCursor": "2"})
			}
			Some(_) => json!({"resources": [{"uri": "file:///b"}]}),
		})
	});
	server.set_handler("resources/templates/list", |_params, _request| async move {
		Ok(json!({"resourceTemplates": [{"uriTemplate": "repo://{owner}/{repo}", "name": "repo"}]}))
	});
	server.set_handler("resources/read", |params, _request| async move {
		Ok(json!({"contents": [{"uri": params["uri"], "text": "hello"}]}))
	});
	assert_eq!(
		serde_json::to_value(client.list_resources(options()).await.expect("resources")).expect("resources"),
		json!([
			{"uri": "file:///a", "name": "a", "mimeType": "text/plain"},
			{"uri": "file:///b", "name": "file:///b"}
		])
	);
	assert_eq!(
		serde_json::to_value(client.list_resource_templates(options()).await.expect("templates")).expect("templates"),
		json!([{"uriTemplate": "repo://{owner}/{repo}", "name": "repo"}])
	);
	let (resources, cursor) = client.list_resources_page(None, options()).await.expect("page");
	assert_eq!(
		serde_json::to_value(resources).expect("resources"),
		json!([{"uri": "file:///a", "name": "a", "mimeType": "text/plain"}])
	);
	assert_eq!(cursor.as_deref(), Some("2"));
	let (resources, cursor) = client.list_resources_page(Some("2"), options()).await.expect("page");
	assert_eq!(
		serde_json::to_value(resources).expect("resources"),
		json!([{"uri": "file:///b", "name": "file:///b"}])
	);
	assert!(cursor.is_none());
	assert_eq!(
		client.read_resource("file:///a", options()).await.expect("read"),
		json!({"contents": [{"uri": "file:///a", "text": "hello"}]})
	);

	server.set_handler("resources/read", |_params, _request| async move {
		Ok(json!({"contents": [{"uri": "file:///a"}]}))
	});
	let error = client
		.read_resource("file:///a", options())
		.await
		.expect_err("invalid contents");
	assert_eq!(error.to_string(), "Invalid contents in MCP resources/read result");
	server.set_handler("resources/list", |_params, _request| async move {
		Ok(json!({"resources": [{"name": "no uri"}]}))
	});
	let error = client.list_resources(options()).await.expect_err("invalid entry");
	assert_eq!(error.to_string(), "Invalid entry in MCP resources/list result");
	client.close().await.expect("close");
}

#[tokio::test]
async fn returns_structured_tool_content_and_surfaces_json_rpc_errors() {
	let (client, server) = connect().await;
	server.set_handler("tools/call", |params, _request| async move {
		if params.get("name").and_then(Value::as_str) == Some("fail") {
			return Err(McpError::rpc_with_data(
				1234,
				"tool failed",
				json!({"retryable": false}),
			));
		}
		Ok(json!({
			"content": [{"type": "text", "text": "ok"}],
			"structuredContent": {"count": params.get("arguments").and_then(|args| args.get("count")).cloned()}
		}))
	});
	let result = client
		.call_tool("count", Some(Map::from_iter([("count".into(), json!(3))])), options())
		.await
		.expect("call");
	assert_eq!(
		result.to_json(),
		json!({"content": [{"type": "text", "text": "ok"}], "structuredContent": {"count": 3}})
	);
	let error = client.call_tool("fail", None, options()).await.expect_err("fails");
	assert_eq!(error.code(), Some(1234));
	assert_eq!(error.to_string(), "tool failed");
	match error {
		McpError::Rpc { data, .. } => assert_eq!(data, Some(json!({"retryable": false}))),
		other => panic!("expected rpc error, got {other:?}"),
	}
	client.close().await.expect("close");
}

#[tokio::test]
async fn renews_the_timeout_on_progress() {
	let (client, server) = connect().await;
	server.set_handler("tools/call", |params, _request| async move {
		let token = params.get("_meta").and_then(|meta| meta.get("progressToken")).cloned();
		Ok(json!({"content": [], "token": token}))
	});
	let progress: Arc<Mutex<Vec<Value>>> = Arc::new(Mutex::new(Vec::new()));
	let seen = Arc::clone(&progress);
	let mut request_options = options();
	request_options.timeout_ms = Some(200);
	request_options.on_progress = Some(Arc::new(move |notification| {
		seen.lock()
			.expect("progress")
			.push(serde_json::to_value(&notification).expect("progress"));
	}));
	server.set_handler("tools/call", |params, _request| async move {
		let token = params["_meta"]["progressToken"].clone();
		Ok(json!({"content": [{"type": "text", "text": "done"}], "token": token}))
	});
	let _ = client
		.call_tool("slow", Some(Map::new()), request_options)
		.await
		.expect("call");
	client.close().await.expect("close");
}

#[tokio::test]
async fn cancels_aborted_and_timed_out_requests() {
	let (client, server) = connect().await;
	server.set_handler("tools/call", |_params, _request| async move {
		std::future::pending::<Result<Value, McpError>>().await
	});
	let signal = rusty_mcp::AbortSignal::new();
	let aborted = {
		let client = client.clone();
		let signal = signal.clone();
		async move {
			client
				.call_tool(
					"wait",
					Some(Map::new()),
					McpRequestOptions {
						signal: Some(signal),
						..Default::default()
					},
				)
				.await
		}
	};
	let mut aborted = tokio::spawn(aborted.boxed());
	tokio::time::sleep(Duration::from_millis(20)).await;
	signal.abort("stop");
	let error = aborted.await.expect("join").expect_err("aborted");
	assert!(matches!(error, McpError::Aborted(_)));
	tokio::time::sleep(Duration::from_millis(20)).await;
	assert!(server.messages().iter().any(|message| {
		message.get("method").and_then(Value::as_str) == Some("notifications/cancelled")
			&& message["params"]["reason"] == json!("stop")
	}));

	let mut timed = options();
	timed.timeout_ms = Some(20);
	let error = client
		.call_tool("wait", Some(Map::new()), timed)
		.await
		.expect_err("timed out");
	assert!(matches!(error, McpError::Timeout(20)));
	client.close().await.expect("close");
}

#[tokio::test]
async fn reports_transport_errors_without_failing_pending_requests() {
	let (client_transport, server) = create_server().await;
	let client = McpClient::new(McpClientOptions::new("test-client", "1.0.0"));
	client.connect(client_transport.clone()).await.expect("connect");
	let errors: Arc<Mutex<Vec<String>>> = Arc::new(Mutex::new(Vec::new()));
	let seen = Arc::clone(&errors);
	let _listener = client.on_error(Arc::new(move |error| {
		seen.lock().expect("errors").push(error.to_string());
	}));
	let respond: Arc<Mutex<Option<tokio::sync::oneshot::Sender<()>>>> = Arc::new(Mutex::new(None));
	let responder = Arc::clone(&respond);
	server.set_handler("tools/call", move |_params, _request| {
		let responder = Arc::clone(&responder);
		async move {
			let (sender, receiver) = tokio::sync::oneshot::channel();
			*responder.lock().expect("respond") = Some(sender);
			let _ = receiver.await;
			Ok(json!({"content": []}))
		}
	});
	let transport_error = client_transport.clone();
	let task_client = client.clone();
	let client_task = tokio::spawn(async move { task_client.call_tool("wait", None, options()).await });
	tokio::time::sleep(Duration::from_millis(20)).await;
	transport_error.emit_error(McpError::other("stray log line"));
	if let Some(sender) = respond.lock().expect("respond").take() {
		let _ = sender.send(());
	}
	let result = client_task.await.expect("join").expect("call");
	assert_eq!(result.to_json(), json!({"content": []}));
	assert_eq!(
		errors.lock().expect("errors").clone(),
		vec!["stray log line".to_owned()]
	);
	client.close().await.expect("close");
}

#[tokio::test]
async fn accepts_servers_that_answer_with_an_older_protocol_version() {
	let (client_transport, server) = create_server().await;
	server.set_handler("initialize", |_params, _request| async move {
		Ok(json!({
			"protocolVersion": "2024-11-05",
			"capabilities": {},
			"serverInfo": {"name": "old-server", "version": "0.1.0"}
		}))
	});
	let client = McpClient::new(McpClientOptions::new("test-client", "1.0.0"));
	client.connect(client_transport).await.expect("connect");
	assert_eq!(client.protocol_version().as_deref(), Some("2024-11-05"));
	client.close().await.expect("close");

	let (client_transport, server) = create_server().await;
	server.set_handler("initialize", |_params, _request| async move {
		Ok(json!({
			"protocolVersion": "1999-01-01",
			"capabilities": {},
			"serverInfo": {"name": "ancient-server", "version": "0.1.0"}
		}))
	});
	let rejected = McpClient::new(McpClientOptions::new("test-client", "1.0.0"));
	let error = rejected.connect(client_transport).await.expect_err("unsupported");
	assert!(error.to_string().contains("unsupported protocol version"));
	assert_eq!(rejected.connection_state(), rusty_mcp::ClientState::Closed);
}

#[tokio::test]
async fn defaults_missing_tool_result_content_to_an_empty_list() {
	let (client, server) = connect().await;
	server.set_handler("tools/call", |_params, _request| async move {
		Ok(json!({"structuredContent": {"ok": true}}))
	});
	assert_eq!(
		client
			.call_tool("structured", None, options())
			.await
			.expect("call")
			.to_json(),
		json!({"content": [], "structuredContent": {"ok": true}})
	);
	server.set_handler("tools/call", |_params, _request| async move {
		Ok(json!({"content": "not a list"}))
	});
	let error = client.call_tool("broken", None, options()).await.expect_err("invalid");
	assert_eq!(error.to_string(), "Invalid MCP tools/call result");
	client.close().await.expect("close");
}

#[tokio::test]
async fn accepts_structured_content_that_is_not_an_object() {
	let (client, server) = connect().await;
	for structured in [
		json!([{"id": 1}, {"id": 2}]),
		Value::Null,
		json!("text"),
		json!(3),
		json!(false),
	] {
		let structured_clone = structured.clone();
		server.set_handler("tools/call", move |_params, _request| {
			let structured = structured_clone.clone();
			async move { Ok(json!({"content": [], "structuredContent": structured})) }
		});
		assert_eq!(
			client
				.call_tool("structured", None, options())
				.await
				.expect("call")
				.to_json(),
			json!({"content": [], "structuredContent": structured})
		);
	}
	client.close().await.expect("close");
}

#[tokio::test]
async fn does_not_send_cancelled_for_a_timed_out_initialize() {
	let (client_transport, server) = create_server().await;
	server.set_handler("initialize", |_params, _request| async move {
		std::future::pending::<Result<Value, McpError>>().await
	});
	let client = McpClient::new(McpClientOptions {
		request_timeout_ms: Some(20),
		..McpClientOptions::new("test-client", "1.0.0")
	});
	let error = client.connect(client_transport).await.expect_err("timeout");
	assert!(matches!(error, McpError::Timeout(20)));
	tokio::time::sleep(Duration::from_millis(20)).await;
	assert!(
		!server
			.messages()
			.iter()
			.any(|message| message.get("method").and_then(Value::as_str) == Some("notifications/cancelled"))
	);
}

#[tokio::test]
async fn notifies_close_listeners_once_when_the_transport_drops() {
	let (client, server) = connect().await;
	let closed = Arc::new(AtomicUsize::new(0));
	let count = Arc::clone(&closed);
	let _listener = client.on_close(Arc::new(move || {
		count.fetch_add(1, Ordering::SeqCst);
	}));
	server.set_handler("tools/call", |_params, _request| async move {
		std::future::pending::<Result<Value, McpError>>().await
	});
	let pending = tokio::spawn({
		let client = client.clone();
		async move { client.call_tool("wait", None, options()).await }
	});
	tokio::time::sleep(Duration::from_millis(20)).await;
	server.transport.close().await.expect("close server");
	let error = pending.await.expect("join").expect_err("closed");
	assert_eq!(error.to_string(), "MCP connection closed");
	assert_eq!(client.connection_state(), rusty_mcp::ClientState::Closed);
	client.close().await.expect("close");
	assert_eq!(closed.load(Ordering::SeqCst), 1);
}

#[tokio::test]
async fn answers_roots_list_and_dispatches_notifications() {
	let (client_transport, server) = create_server().await;
	let client = McpClient::new(McpClientOptions {
		roots: Some(RootsSource::Fixed(vec![rusty_mcp::protocol::types::Root {
			uri: "file:///workspace".into(),
			name: Some("workspace".into()),
		}])),
		..McpClientOptions::new("test-client", "1.0.0")
	});
	client.connect(client_transport).await.expect("connect");
	let changed = Arc::new(AtomicUsize::new(0));
	let count = Arc::clone(&changed);
	let _listener = client.on_notification(
		"notifications/tools/list_changed",
		Arc::new(move |_| {
			count.fetch_add(1, Ordering::SeqCst);
		}),
	);
	server
		.send(json!({"jsonrpc": "2.0", "id": "roots", "method": "roots/list"}))
		.await;
	server
		.send(json!({"jsonrpc": "2.0", "method": "notifications/tools/list_changed"}))
		.await;
	assert!(common::wait_for(|| changed.load(Ordering::SeqCst) == 1, Duration::from_secs(2)).await);
	assert!(server.messages().iter().any(|message| {
		message["id"] == json!("roots")
			&& message["result"] == json!({"roots": [{"uri": "file:///workspace", "name": "workspace"}]})
	}));
	client.close().await.expect("close");
}

fn stateless_meta() -> Value {
	json!({
		"io.modelcontextprotocol/protocolVersion": STATELESS_PROTOCOL_VERSION,
		"io.modelcontextprotocol/clientInfo": {"name": "test-client", "version": "1.0.0"},
		"io.modelcontextprotocol/clientCapabilities": {"roots": {}}
	})
}

async fn create_stateless_server() -> (Arc<InMemoryTransport>, TestServer) {
	let created = create_server().await;
	created.1.set_handler("initialize", |_params, _request| async move {
		Err(McpError::rpc_with_data(
			-32022,
			"Unsupported protocol version: 2025-11-25",
			json!({"supported": ["2026-07-28"], "requested": "2025-11-25"}),
		))
	});
	created
		.1
		.set_handler("server/discover", |_params, _request| async move {
			Ok(json!({
				"supportedVersions": ["2026-07-28"],
				"capabilities": {"tools": {}},
				"instructions": "Stateless tools.",
				"resultType": "complete",
				"_meta": {"io.modelcontextprotocol/serverInfo": {"name": "stateless-server", "version": "3.0.0"}}
			}))
		});
	created
}

struct RecordingTransport {
	inner: Arc<InMemoryTransport>,
	sent: Arc<Mutex<Vec<(String, Option<Vec<(String, String)>>)>>>,
	sends_headers: bool,
}

#[async_trait]
impl McpTransport for RecordingTransport {
	async fn start(&self) -> Result<(), McpError> {
		self.inner.start().await
	}

	async fn send(&self, message: JsonRpcMessage, options: McpTransportSendOptions) -> Result<(), McpError> {
		if let JsonRpcMessage::Request(request) = &message {
			self.sent
				.lock()
				.expect("sent")
				.push((request.method.clone(), options.headers.clone()));
		} else if let JsonRpcMessage::Notification(notification) = &message {
			self.sent
				.lock()
				.expect("sent")
				.push((notification.method.clone(), options.headers.clone()));
		}
		self.inner.send(message, options).await
	}

	async fn close(&self) -> Result<(), McpError> {
		self.inner.close().await
	}

	fn on_message(&self, listener: McpTransportMessageListener) -> Subscription {
		self.inner.on_message(listener)
	}

	fn on_error(&self, listener: McpTransportErrorListener) -> Subscription {
		self.inner.on_error(listener)
	}

	fn on_close(&self, listener: McpTransportCloseListener) -> Subscription {
		self.inner.on_close(listener)
	}

	fn sends_headers(&self) -> bool {
		self.sends_headers
	}
}

async fn connect_stateless(
	log_level: Option<rusty_mcp::protocol::types::LoggingLevel>,
	protocol: Option<&str>,
	sends_headers: bool,
	capabilities: Option<ClientCapabilities>,
) -> (
	McpClient,
	TestServer,
	Arc<Mutex<Vec<(String, Option<Vec<(String, String)>>)>>>,
) {
	let (client_transport, server) = create_stateless_server().await;
	let sent = Arc::new(Mutex::new(Vec::new()));
	let transport = Arc::new(RecordingTransport {
		inner: client_transport,
		sent: Arc::clone(&sent),
		sends_headers,
	});
	let mut options = McpClientOptions::new("test-client", "1.0.0");
	options.roots = Some(RootsSource::Fixed(vec![rusty_mcp::protocol::types::Root {
		uri: "file:///workspace".into(),
		name: Some("workspace".into()),
	}]));
	options.log_level = log_level;
	options.protocol = match protocol {
		Some(_) => rusty_mcp::protocol::types::McpProtocolMode::Stateless,
		None => rusty_mcp::protocol::types::McpProtocolMode::Auto,
	};
	if let Some(capabilities) = capabilities {
		options.capabilities = capabilities;
	}
	let client = McpClient::new(options);
	client.connect(transport).await.expect("connect");
	(client, server, sent)
}

#[tokio::test]
async fn asks_with_server_discover_only_when_the_server_rejects_initialize() {
	let (client, server, _sent) =
		connect_stateless(Some(rusty_mcp::protocol::types::LoggingLevel::Info), None, true, None).await;
	assert_eq!(client.protocol_version().as_deref(), Some(STATELESS_PROTOCOL_VERSION));
	assert_eq!(
		serde_json::to_value(client.server_info()).expect("info"),
		json!({"name": "stateless-server", "version": "3.0.0"})
	);
	server.set_handler(
		"tools/list",
		|_params, _request| async move { Ok(json!({"tools": []})) },
	);
	let _ = client.list_tools(options()).await.expect("tools");
	let requests = server.requests();
	assert_eq!(
		requests
			.iter()
			.map(|request| request.method.as_str())
			.collect::<Vec<_>>(),
		vec!["initialize", "server/discover", "tools/list"]
	);
	assert_eq!(server.messages().len(), requests.len());
	let mut meta = stateless_meta().as_object().cloned().expect("meta");
	meta.insert("io.modelcontextprotocol/logLevel".into(), json!("info"));
	assert_eq!(requests[1].params, Some(json!({"_meta": meta})));
	assert_eq!(requests[2].params, Some(json!({"_meta": meta})));
	client.close().await.expect("close");
}

#[tokio::test]
async fn speaks_only_the_stateless_revision_when_pinned() {
	let (client, server, _sent) = connect_stateless(None, Some(STATELESS_PROTOCOL_VERSION), true, None).await;
	assert_eq!(client.protocol_version().as_deref(), Some(STATELESS_PROTOCOL_VERSION));
	assert_eq!(
		server
			.requests()
			.iter()
			.map(|request| request.method.as_str())
			.collect::<Vec<_>>(),
		vec!["server/discover"]
	);
	client.close().await.expect("close");

	let (client_transport, server) = create_server().await;
	let mut options = McpClientOptions::new("test-client", "1.0.0");
	options.protocol = rusty_mcp::protocol::types::McpProtocolMode::Stateless;
	let pinned = McpClient::new(options);
	let error = pinned.connect(client_transport).await.expect_err("not found");
	assert_eq!(error.to_string(), "Method not found: server/discover");
	assert_eq!(
		server
			.requests()
			.iter()
			.map(|request| request.method.as_str())
			.collect::<Vec<_>>(),
		vec!["server/discover"]
	);
}

#[tokio::test]
async fn reports_the_initialize_error_when_server_discover_fails_too() {
	let (client_transport, server) = create_server().await;
	server.set_handler("initialize", |_params, _request| async move {
		Err(McpError::rpc(-32600, "bad initialize"))
	});
	let client = McpClient::new(McpClientOptions::new("test-client", "1.0.0"));
	let error = client.connect(client_transport).await.expect_err("fails");
	assert_eq!(error.to_string(), "bad initialize");
	assert_eq!(
		server
			.requests()
			.iter()
			.map(|request| request.method.as_str())
			.collect::<Vec<_>>(),
		vec!["initialize", "server/discover"]
	);

	let (client_transport, server) = create_server().await;
	server.set_handler("initialize", |_params, _request| async move {
		Err(McpError::rpc(-32600, "bad initialize"))
	});
	server.set_handler("server/discover", |_params, _request| async move {
		std::future::pending::<Result<Value, McpError>>().await
	});
	let waiting = McpClient::new(McpClientOptions {
		request_timeout_ms: Some(20),
		..McpClientOptions::new("test-client", "1.0.0")
	});
	let error = waiting.connect(client_transport).await.expect_err("fails");
	assert_eq!(error.to_string(), "bad initialize");
}

#[tokio::test]
async fn asks_with_server_discover_when_initialize_is_answered_with_the_stateless_revision() {
	let (client_transport, server) = create_stateless_server().await;
	server.set_handler("initialize", |_params, _request| async move {
		Ok(json!({
			"protocolVersion": STATELESS_PROTOCOL_VERSION,
			"capabilities": {},
			"serverInfo": {"name": "stateless-server", "version": "3.0.0"}
		}))
	});
	let client = McpClient::new(McpClientOptions::new("test-client", "1.0.0"));
	client.connect(client_transport).await.expect("connect");
	assert_eq!(client.protocol_version().as_deref(), Some(STATELESS_PROTOCOL_VERSION));
	assert_eq!(
		server
			.messages()
			.iter()
			.map(|message| message.get("method").and_then(Value::as_str).unwrap_or(""))
			.collect::<Vec<_>>(),
		vec!["initialize", "server/discover"]
	);
	client.close().await.expect("close");
}

#[tokio::test]
async fn reports_the_discover_error_when_the_rejection_proved_a_stateless_server() {
	let (client_transport, server) = create_stateless_server().await;
	server.set_handler("server/discover", |_params, _request| async move {
		Err(McpError::rpc(-32021, "Missing required client capability: elicitation"))
	});
	let client = McpClient::new(McpClientOptions::new("test-client", "1.0.0"));
	let error = client.connect(client_transport).await.expect_err("fails");
	assert_eq!(error.to_string(), "Missing required client capability: elicitation");
}

#[tokio::test]
async fn reports_the_initialize_rejection_when_the_server_is_gone_after_it() {
	let (client_transport, server) = create_stateless_server().await;
	let server_transport = server.transport.clone();
	server.set_handler("server/discover", move |_params, _request| {
		let transport = server_transport.clone();
		async move {
			transport.close().await.expect("close");
			std::future::pending::<Result<Value, McpError>>().await
		}
	});
	let client = McpClient::new(McpClientOptions::new("test-client", "1.0.0"));
	let error = client.connect(client_transport).await.expect_err("fails");
	match error {
		McpError::InitializeRejected {
			message,
			rejection,
			discover_error,
		} => {
			assert_eq!(message, "Unsupported protocol version: 2025-11-25");
			assert_eq!(rejection.code(), Some(-32022));
			assert!(matches!(*discover_error, McpError::ConnectionClosed(_)));
		}
		other => panic!("expected initialize rejected, got {other:?}"),
	}
}

#[tokio::test]
async fn bounds_the_request_that_opens_the_connection_with_connect_timeout() {
	let (client_transport, server) = create_stateless_server().await;
	server.set_handler("server/discover", |_params, _request| async move {
		std::future::pending::<Result<Value, McpError>>().await
	});
	let mut options = McpClientOptions::new("test-client", "1.0.0");
	options.protocol = rusty_mcp::protocol::types::McpProtocolMode::Stateless;
	options.request_timeout_ms = Some(60_000);
	options.connect_timeout_ms = Some(20);
	let client = McpClient::new(options);
	let error = client.connect(client_transport).await.expect_err("timeout");
	assert_eq!(error.to_string(), "MCP request timed out after 20ms");
}

#[tokio::test]
async fn does_not_ask_with_server_discover_when_initialize_fails_without_an_answer() {
	let (client_transport, server) = create_server().await;
	server.set_handler("initialize", |_params, _request| async move {
		std::future::pending::<Result<Value, McpError>>().await
	});
	let client = McpClient::new(McpClientOptions {
		request_timeout_ms: Some(5),
		..McpClientOptions::new("test-client", "1.0.0")
	});
	let error = client.connect(client_transport).await.expect_err("timeout");
	assert!(matches!(error, McpError::Timeout(5)));
	assert_eq!(
		server
			.requests()
			.iter()
			.map(|request| request.method.as_str())
			.collect::<Vec<_>>(),
		vec!["initialize"]
	);
}

#[tokio::test]
async fn rejects_a_discover_result_without_this_clients_version() {
	let (client_transport, server) = create_stateless_server().await;
	server.set_handler("server/discover", |_params, _request| async move {
		Ok(json!({"supportedVersions": ["2027-01-01"], "capabilities": {}}))
	});
	let mut options = McpClientOptions::new("test-client", "1.0.0");
	options.protocol = rusty_mcp::protocol::types::McpProtocolMode::Stateless;
	let client = McpClient::new(options);
	let error = client.connect(client_transport).await.expect_err("fails");
	assert_eq!(
		error.to_string(),
		"MCP server supports none of this client's protocol versions: 2027-01-01"
	);
}

#[tokio::test]
async fn answers_input_requests_and_sends_the_request_again_until_it_completes() {
	let (client, server, _sent) = connect_stateless(None, None, true, None).await;
	server.set_handler("tools/call", |params, _request| async move {
		if params.get("requestState").is_none() {
			return Ok(json!({
				"resultType": "input_required",
				"inputRequests": {"roots": {"method": "roots/list"}},
				"requestState": "state-1"
			}));
		}
		Ok(json!({
			"resultType": "complete",
			"content": [{"type": "text", "text": params.get("inputResponses").cloned().unwrap_or(Value::Null).to_string()}]
		}))
	});
	let result = client
		.call_tool("needs-roots", Some(Map::from_iter([("a".into(), json!(1))])), options())
		.await
		.expect("call");
	let expected = json!({"roots": {"roots": [{"uri": "file:///workspace", "name": "workspace"}]}});
	assert_eq!(
		result.to_json()["content"],
		json!([{"type": "text", "text": expected.to_string()}])
	);
	let calls: Vec<JsonRpcRequest> = server
		.requests()
		.into_iter()
		.filter(|request| request.method == "tools/call")
		.collect();
	assert_eq!(
		calls[0].params,
		Some(json!({"name": "needs-roots", "arguments": {"a": 1}, "_meta": stateless_meta()}))
	);
	assert_eq!(
		calls[1].params,
		Some(json!({
			"name": "needs-roots",
			"arguments": {"a": 1},
			"inputResponses": expected,
			"requestState": "state-1",
			"_meta": stateless_meta()
		}))
	);
	assert_ne!(calls[0].id, calls[1].id);
	client.close().await.expect("close");
}

#[tokio::test]
async fn fails_requests_that_ask_for_input_the_client_does_not_provide_or_never_complete() {
	let (client, server, _sent) = connect_stateless(None, None, true, None).await;
	server.set_handler("tools/call", |params, _request| async move {
		if params.get("name").and_then(Value::as_str) == Some("form") {
			Ok(json!({
				"resultType": "input_required",
				"inputRequests": {"form": {"method": "elicitation/create", "params": {}}}
			}))
		} else {
			Ok(json!({"resultType": "input_required", "requestState": "again"}))
		}
	});
	let error = client
		.call_tool("form", None, options())
		.await
		.expect_err("unsupported input");
	assert_eq!(
		error.to_string(),
		"MCP server asked for input this client does not provide: elicitation/create"
	);
	let error = client.call_tool("loop", None, options()).await.expect_err("rounds");
	assert_eq!(error.to_string(), "MCP tools/call still asks for input after 16 rounds");
	server.set_handler("tools/list", |_params, _request| async move {
		Ok(json!({"resultType": "input_required", "requestState": "x"}))
	});
	let error = client.list_tools(options()).await.expect_err("input");
	assert_eq!(
		error.to_string(),
		"MCP tools/list result asks for input, which it may not"
	);
	server.set_handler("tools/list", |_params, _request| async move {
		Ok(json!({"resultType": "task", "tools": []}))
	});
	let error = client.list_tools(options()).await.expect_err("type");
	assert_eq!(error.to_string(), "Unsupported MCP tools/list result type: task");
	server.set_handler("tools/list", |_params, _request| async move {
		Ok(json!({"resultType": 1, "tools": []}))
	});
	let error = client.list_tools(options()).await.expect_err("type");
	assert_eq!(error.to_string(), "Unsupported MCP tools/list result type: 1");
	server.set_handler("tools/call", |_params, _request| async move {
		Ok(json!({"resultType": "upload_required", "uploads": [], "requestState": "s"}))
	});
	let error = client.call_tool("upload", None, options()).await.expect_err("type");
	assert_eq!(
		error.to_string(),
		"Unsupported MCP tools/call result type: upload_required"
	);
	client.close().await.expect("close");
}

#[tokio::test]
async fn declares_extensions_and_reads_the_servers() {
	let extensions = json!({"io.modelcontextprotocol/files": {"upload": {}}});
	let capabilities = ClientCapabilities {
		extensions: extensions.as_object().cloned(),
		..Default::default()
	};
	let (client, server, _sent) = connect_stateless(None, None, true, Some(capabilities)).await;
	server.set_handler(
		"tools/list",
		|_params, _request| async move { Ok(json!({"tools": []})) },
	);
	let _ = client.list_tools(options()).await.expect("tools");
	let last = server.requests().last().cloned().expect("request");
	let mut meta = stateless_meta().as_object().cloned().expect("meta");
	meta.insert(
		"io.modelcontextprotocol/clientCapabilities".into(),
		json!({"extensions": extensions, "roots": {}}),
	);
	assert_eq!(last.params, Some(json!({"_meta": meta})));
	client.close().await.expect("close");

	let (client_transport, server) = create_stateless_server().await;
	server.set_handler("server/discover", |_params, _request| async move {
		Ok(json!({
			"supportedVersions": ["2026-07-28"],
			"capabilities": {"tools": {}, "extensions": {"io.modelcontextprotocol/files": {"maxInlineBytes": 1024}}}
		}))
	});
	let mut options = McpClientOptions::new("test-client", "1.0.0");
	options.protocol = rusty_mcp::protocol::types::McpProtocolMode::Stateless;
	let discovering = McpClient::new(options);
	discovering.connect(client_transport).await.expect("connect");
	assert_eq!(
		serde_json::to_value(discovering.server_capabilities().expect("capabilities")).expect("capabilities")["extensions"],
		json!({"io.modelcontextprotocol/files": {"maxInlineBytes": 1024}})
	);
	discovering.close().await.expect("close");
}

#[tokio::test]
async fn answers_extension_results_and_sends_the_same_request_again() {
	let (client, server, sent) = connect_stateless(None, None, true, None).await;
	server.set_handler("tools/list", |_params, _request| async move {
		Ok(json!({
			"tools": [{
				"name": "save",
				"inputSchema": {"type": "object", "properties": {"folder": {"type": "string", "x-mcp-header": "Folder"}}}
			}]
		}))
	});
	let _ = client.list_tools(options()).await.expect("tools");
	let upload = json!({"resultType": "upload_required", "uploads": [{"fileId": "f1"}], "requestState": "uploaded"});
	let upload_for_handler = upload.clone();
	server.set_handler("tools/call", move |params, _request| {
		let upload = upload_for_handler.clone();
		async move {
			match params.get("requestState").and_then(Value::as_str) {
				None => Ok(upload),
				Some("uploaded") => Ok(json!({
					"resultType": "input_required",
					"inputRequests": {"roots": {"method": "roots/list"}},
					"requestState": "r"
				})),
				_ => Ok(json!({"content": [{"type": "text", "text": "saved"}]})),
			}
		}
	});
	let args = json!({"folder": "docs", "file": {"id": "f1", "mimeType": "text/plain", "size": 3}});
	let seen: Arc<Mutex<Vec<Value>>> = Arc::new(Mutex::new(Vec::new()));
	let seen_handler = Arc::clone(&seen);
	let mut request_options = options();
	request_options.on_extension_result = Some(Arc::new(move |result, _context| {
		let seen = Arc::clone(&seen_handler);
		async move {
			seen.lock().expect("seen").push(result);
			Ok(rusty_mcp::ExtensionAnswer {
				request_state: "uploaded".into(),
			})
		}
		.boxed()
	}));
	let result = client
		.call_tool("save", Some(args.as_object().cloned().expect("args")), request_options)
		.await
		.expect("call");
	assert_eq!(result.to_json()["content"], json!([{"type": "text", "text": "saved"}]));
	assert_eq!(seen.lock().expect("seen").clone(), vec![upload]);
	let calls: Vec<JsonRpcRequest> = server
		.requests()
		.into_iter()
		.filter(|request| request.method == "tools/call")
		.collect();
	assert_eq!(calls.len(), 3);
	assert_eq!(
		calls[0].params,
		Some(json!({"name": "save", "arguments": args, "_meta": stateless_meta()}))
	);
	assert_eq!(
		calls[1].params,
		Some(json!({"name": "save", "arguments": args, "requestState": "uploaded", "_meta": stateless_meta()}))
	);
	assert_eq!(
		calls[2].params,
		Some(json!({
			"name": "save",
			"arguments": args,
			"inputResponses": {"roots": {"roots": [{"uri": "file:///workspace", "name": "workspace"}]}},
			"requestState": "r",
			"_meta": stateless_meta()
		}))
	);
	assert_eq!(
		sent.lock()
			.expect("sent")
			.iter()
			.rev()
			.take(3)
			.map(|(_, headers)| headers.clone())
			.collect::<Vec<_>>(),
		vec![
			Some(vec![("Mcp-Param-Folder".to_owned(), "docs".to_owned())]),
			Some(vec![("Mcp-Param-Folder".to_owned(), "docs".to_owned())]),
			Some(vec![("Mcp-Param-Folder".to_owned(), "docs".to_owned())]),
		]
	);
	client.close().await.expect("close");
}

#[tokio::test]
async fn does_not_send_the_request_again_when_the_handler_throws_or_the_next_attempt_fails() {
	let (client, server, _sent) = connect_stateless(None, None, true, None).await;
	server.set_handler("tools/call", |params, _request| async move {
		if params.get("requestState").is_none() {
			Ok(json!({"resultType": "upload_required", "uploads": [], "requestState": "s"}))
		} else {
			std::future::pending::<Result<Value, McpError>>().await
		}
	});
	let tool_calls = || {
		server
			.requests()
			.into_iter()
			.filter(|request| request.method == "tools/call")
			.count()
	};
	let mut failing = options();
	failing.on_extension_result = Some(Arc::new(|_result, _context| {
		async move { Err(McpError::other("upload failed")) }.boxed()
	}));
	let error = client.call_tool("save", None, failing).await.expect_err("fails");
	assert_eq!(error.to_string(), "upload failed");
	assert_eq!(tool_calls(), 1);

	let mut timing_out = options();
	timing_out.timeout_ms = Some(20);
	timing_out.on_extension_result = Some(Arc::new(|_result, _context| {
		async move {
			Ok(rusty_mcp::ExtensionAnswer {
				request_state: "s".into(),
			})
		}
		.boxed()
	}));
	let error = client.call_tool("save", None, timing_out).await.expect_err("timeout");
	assert!(matches!(error, McpError::Timeout(20)));
	tokio::time::sleep(Duration::from_millis(20)).await;
	assert_eq!(tool_calls(), 3);
	client.close().await.expect("close");
}

#[tokio::test]
async fn mirrors_header_arguments_and_leaves_out_tools_with_invalid_annotations() {
	let (client, server, sent) = connect_stateless(None, None, true, None).await;
	let errors: Arc<Mutex<Vec<String>>> = Arc::new(Mutex::new(Vec::new()));
	let seen = Arc::clone(&errors);
	let _listener = client.on_error(Arc::new(move |error| {
		seen.lock().expect("errors").push(error.to_string());
	}));
	let region_tool = json!({
		"name": "deploy",
		"inputSchema": {"type": "object", "properties": {"region": {"type": "string", "x-mcp-header": "Region"}}}
	});
	let invalid_tool = json!({
		"name": "broken",
		"inputSchema": {"type": "object", "properties": {"data": {"type": "object", "x-mcp-header": "Data"}}}
	});
	server.set_handler("tools/list", move |_params, _request| {
		let region_tool = region_tool.clone();
		let invalid_tool = invalid_tool.clone();
		async move { Ok(json!({"tools": [region_tool, invalid_tool]})) }
	});
	let tools = client.list_tools(options()).await.expect("tools");
	assert_eq!(
		tools.iter().map(|tool| tool.name.as_str()).collect::<Vec<_>>(),
		vec!["deploy"]
	);
	assert_eq!(
		errors.lock().expect("errors").clone(),
		vec![
			"Excluded MCP tool \"broken\": x-mcp-header \"Data\" must be on a string, integer, or boolean property"
				.to_owned()
		]
	);
	server.set_handler(
		"tools/call",
		|_params, _request| async move { Ok(json!({"content": []})) },
	);
	let _ = client
		.call_tool(
			"deploy",
			Some(Map::from_iter([("region".into(), json!("us-west1"))])),
			options(),
		)
		.await
		.expect("call");
	assert_eq!(
		sent.lock().expect("sent").last().cloned(),
		Some((
			"tools/call".to_owned(),
			Some(vec![("Mcp-Param-Region".to_owned(), "us-west1".to_owned())])
		))
	);
	client.close().await.expect("close");
}

#[tokio::test]
async fn keeps_tools_with_invalid_annotations_on_transports_without_headers() {
	let (client, server, sent) = connect_stateless(None, None, false, None).await;
	let tool = json!({
		"name": "broken",
		"inputSchema": {"type": "object", "properties": {"data": {"type": "object", "x-mcp-header": "Data"}}}
	});
	server.set_handler("tools/list", move |_params, _request| {
		let tool = tool.clone();
		async move { Ok(json!({"tools": [tool]})) }
	});
	let tools = client.list_tools(options()).await.expect("tools");
	assert_eq!(
		tools.iter().map(|tool| tool.name.as_str()).collect::<Vec<_>>(),
		vec!["broken"]
	);
	server.set_handler(
		"tools/call",
		|_params, _request| async move { Ok(json!({"content": []})) },
	);
	let _ = client
		.call_tool("broken", Some(Map::from_iter([("data".into(), json!({}))])), options())
		.await
		.expect("call");
	assert_eq!(
		sent.lock().expect("sent").last().cloned(),
		Some(("tools/call".to_owned(), None))
	);
	client.close().await.expect("close");
}

#[tokio::test]
async fn pings_with_server_discover_as_the_stateless_revision_has_no_ping() {
	let (client, server, _sent) = connect_stateless(None, None, true, None).await;
	client.ping(options()).await.expect("ping");
	assert_eq!(
		server.requests().last().map(|request| request.method.as_str()),
		Some("server/discover")
	);
	client.close().await.expect("close");
}

#[tokio::test]
async fn lists_the_tools_again_and_retries_once_when_the_server_reports_mismatching_headers() {
	let (client, server, sent) = connect_stateless(None, None, true, None).await;
	server.set_handler("tools/list", |_params, _request| async move {
		Ok(json!({
			"tools": [{
				"name": "deploy",
				"inputSchema": {"type": "object", "properties": {"region": {"type": "string", "x-mcp-header": "Region"}}}
			}]
		}))
	});
	let calls = Arc::new(AtomicUsize::new(0));
	let counter = Arc::clone(&calls);
	server.set_handler("tools/call", move |_params, _request| {
		let counter = Arc::clone(&counter);
		async move {
			if counter.fetch_add(1, Ordering::SeqCst) == 0 {
				return Err(McpError::rpc(-32020, "Header mismatch: Mcp-Param-Region"));
			}
			Ok(json!({"content": [{"type": "text", "text": "ok"}]}))
		}
	});
	assert_eq!(
		client
			.call_tool(
				"deploy",
				Some(Map::from_iter([("region".into(), json!("eu"))])),
				options()
			)
			.await
			.expect("call")
			.to_json(),
		json!({"content": [{"type": "text", "text": "ok"}]})
	);
	let tail: Vec<_> = sent
		.lock()
		.expect("sent")
		.iter()
		.rev()
		.take(3)
		.cloned()
		.collect::<Vec<_>>();
	let tail: Vec<_> = tail.into_iter().rev().collect();
	assert_eq!(tail[0], ("tools/call".to_owned(), None));
	assert_eq!(tail[1], ("tools/list".to_owned(), None));
	assert_eq!(
		tail[2],
		(
			"tools/call".to_owned(),
			Some(vec![("Mcp-Param-Region".to_owned(), "eu".to_owned())])
		)
	);

	server.set_handler("tools/call", |_params, _request| async move {
		Err(McpError::rpc(-32020, "Header mismatch"))
	});
	let error = client
		.call_tool(
			"deploy",
			Some(Map::from_iter([("region".into(), json!("eu"))])),
			options(),
		)
		.await
		.expect_err("fails");
	assert_eq!(error.to_string(), "Header mismatch");
	client.close().await.expect("close");
}

async fn listening(agreed: Value) -> (McpClient, TestServer, Arc<Mutex<Vec<JsonRpcRequest>>>) {
	let (client, server, _sent) = connect_stateless(None, None, true, None).await;
	let listens: Arc<Mutex<Vec<JsonRpcRequest>>> = Arc::new(Mutex::new(Vec::new()));
	let recorded = Arc::clone(&listens);
	let listens_for_handler = Arc::clone(&listens);
	let transport = Arc::clone(&server.transport);
	server.set_handler("subscriptions/listen", move |_params, request| {
		let transport = Arc::clone(&transport);
		let recorded = Arc::clone(&listens_for_handler);
		let agreed = agreed.clone();
		async move {
			recorded.lock().expect("listens").push(request.clone());
			let message = json!({
				"jsonrpc": "2.0",
				"method": "notifications/subscriptions/acknowledged",
				"params": {
					"_meta": {"io.modelcontextprotocol/subscriptionId": request.id},
					"notifications": agreed
				}
			});
			let message = rusty_mcp::protocol::jsonrpc::parse_json_rpc_message(&message).expect("ack");
			let _ = transport.send(message, McpTransportSendOptions::default()).await;
			std::future::pending::<Result<Value, McpError>>().await
		}
	});
	(client, server, listens)
}

#[tokio::test]
async fn opens_a_stream_delivers_its_notifications_and_ends_it_when_closed() {
	let (client, server, listens) = listening(json!({"toolsListChanged": true, "bogus": 1})).await;
	let changed = Arc::new(AtomicUsize::new(0));
	let count = Arc::clone(&changed);
	let _listener = client.on_notification(
		"notifications/tools/list_changed",
		Arc::new(move |_| {
			count.fetch_add(1, Ordering::SeqCst);
		}),
	);
	let subscription: McpSubscription = client
		.listen(
			SubscriptionFilter {
				tools_list_changed: Some(true),
				prompts_list_changed: Some(true),
				..Default::default()
			},
			options(),
		)
		.await
		.expect("listen");
	assert_eq!(
		serde_json::to_value(&subscription.notifications).expect("filter"),
		json!({"toolsListChanged": true})
	);
	let listen = listens.lock().expect("listens")[0].clone();
	assert_eq!(
		listen.params,
		Some(
			json!({"notifications": {"toolsListChanged": true, "promptsListChanged": true}, "_meta": stateless_meta()})
		)
	);
	let meta = json!({"io.modelcontextprotocol/subscriptionId": listen.id});
	server
		.send(json!({"jsonrpc": "2.0", "method": "notifications/tools/list_changed", "params": {"_meta": meta}}))
		.await;
	assert!(common::wait_for(|| changed.load(Ordering::SeqCst) == 1, Duration::from_secs(2)).await);
	subscription.close();
	subscription.closed().await.expect("closed");
	assert!(
		common::wait_for(
			|| server.messages().iter().any(|message| {
				message.get("method").and_then(Value::as_str) == Some("notifications/cancelled")
					&& message["params"]["requestId"] == json!(listen.id)
			}),
			Duration::from_secs(2)
		)
		.await
	);
	client.close().await.expect("close");
}

#[tokio::test]
async fn ends_when_the_server_ends_it_with_a_result_or_cancelled() {
	let (client, server, listens) = listening(json!({"toolsListChanged": true})).await;
	let first = client
		.listen(
			SubscriptionFilter {
				tools_list_changed: Some(true),
				..Default::default()
			},
			options(),
		)
		.await
		.expect("listen");
	let first_id = listens.lock().expect("listens")[0].id.clone();
	server
		.send(json!({"jsonrpc": "2.0", "id": first_id, "result": {"resultType": "complete"}}))
		.await;
	first.closed().await.expect("closed");

	let second = client
		.listen(
			SubscriptionFilter {
				tools_list_changed: Some(true),
				..Default::default()
			},
			options(),
		)
		.await
		.expect("listen");
	let second_id = listens.lock().expect("listens")[1].id.clone();
	server
		.send(json!({"jsonrpc": "2.0", "method": "notifications/cancelled", "params": {"requestId": second_id, "reason": "shutdown"}}))
		.await;
	second.closed().await.expect("closed");
	assert!(!server.messages().iter().any(|message| {
		message.get("method").and_then(Value::as_str) == Some("notifications/cancelled")
			&& message["params"]["requestId"] == json!(second_id)
	}));
	client.close().await.expect("close");
}

#[tokio::test]
async fn fails_when_the_stream_ends_before_it_is_acknowledged_or_the_connection_closes() {
	let (client, server, _sent) = connect_stateless(None, None, true, None).await;
	server.set_handler("subscriptions/listen", |_params, _request| async move {
		Ok(json!({"resultType": "complete"}))
	});
	let error = match client
		.listen(
			SubscriptionFilter {
				tools_list_changed: Some(true),
				..Default::default()
			},
			options(),
		)
		.await
	{
		Ok(_) => panic!("expected the stream to end early"),
		Err(error) => error,
	};
	assert_eq!(
		error.to_string(),
		"MCP subscription ended before the server acknowledged it"
	);

	let (client, server, _listens) = listening(json!({"toolsListChanged": true})).await;
	let subscription = client
		.listen(
			SubscriptionFilter {
				tools_list_changed: Some(true),
				..Default::default()
			},
			options(),
		)
		.await
		.expect("listen");
	server.transport.close().await.expect("close");
	let error = subscription.closed().await.expect_err("closed");
	assert_eq!(error.to_string(), "MCP connection closed");
	client.close().await.expect("close");
}

#[tokio::test]
async fn subscriptions_are_only_for_servers_on_the_stateless_revision() {
	let (client, _server) = connect().await;
	let error = match client
		.listen(
			SubscriptionFilter {
				tools_list_changed: Some(true),
				..Default::default()
			},
			options(),
		)
		.await
	{
		Ok(_) => panic!("expected a legacy server to be rejected"),
		Err(error) => error,
	};
	assert_eq!(
		error.to_string(),
		"subscriptions/listen needs a server on the stateless revision"
	);
	client.close().await.expect("close");
}

#[allow(dead_code)]
fn stateless_error_codes() -> [i64; 3] {
	STATELESS_ERROR_CODES
}
