//! Port of `packages/mcp/src/client.ts`: the MCP client (initialize, requests, pagination, tools,
//! stateless multi-round requests, subscriptions).

use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, AtomicI64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use futures::FutureExt;
use futures::future::BoxFuture;
use serde_json::{Map, Value, json};
use tokio::sync::{Notify, oneshot};
use tokio_util::sync::CancellationToken;

use crate::protocol::content::CallToolResult;
use crate::protocol::http_headers::{ToolHeaderBinding, ToolHeaderBindings, tool_header_bindings, tool_param_headers};
use crate::protocol::jsonrpc::{
	JSON_RPC_ERROR_CODES, JsonRpcErrorObject, JsonRpcId, JsonRpcMessage, JsonRpcNotification, JsonRpcRequest,
	JsonRpcResponse, McpError, normalize_own_request_id,
};
use crate::protocol::stateless::{
	HEADER_MISMATCH_ERROR_CODE, STATELESS_ERROR_CODES, StatelessRequestMeta, StatelessResult, read_stateless_result,
	read_subscription_filter, subscription_id_of, validate_discover_result, with_stateless_meta,
};
use crate::protocol::types::{
	ClientCapabilities, Implementation, InitializeResult, LATEST_PROTOCOL_VERSION, LoggingLevel, McpProtocolMode,
	ProgressNotification, Resource, ResourceTemplate, Root, STATELESS_PROTOCOL_VERSION, SUPPORTED_PROTOCOL_VERSIONS,
	ServerCapabilities, SubscriptionFilter, Tool,
};
use crate::transports::streamable_http::json_rpc_error_in;
use crate::transports::transport::{McpTransport, McpTransportSendOptions, Subscription};

const DEFAULT_REQUEST_TIMEOUT_MS: u64 = 30_000;
const MAX_LIST_PAGES: usize = 1_000;
const DISCOVER_AFTER_INITIALIZE_TIMEOUT_MS: u64 = 10_000;
const MAX_INPUT_ROUNDS: usize = 16;

fn is_input_method(method: &str) -> bool {
	matches!(method, "tools/call" | "resources/read" | "prompts/get")
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ClientState {
	Idle,
	Connecting,
	Connected,
	Closed,
}

impl ClientState {
	fn as_str(&self) -> &'static str {
		match self {
			ClientState::Idle => "idle",
			ClientState::Connecting => "connecting",
			ClientState::Connected => "connected",
			ClientState::Closed => "closed",
		}
	}
}

/// An abort signal with an optional reason, mirroring `AbortController.signal`.
#[derive(Clone, Debug, Default)]
pub struct AbortSignal {
	token: CancellationToken,
	reason: Arc<Mutex<Option<String>>>,
}

impl AbortSignal {
	pub fn new() -> Self {
		AbortSignal::default()
	}

	pub fn abort(&self, reason: impl Into<String>) {
		*self.reason.lock().expect("abort reason") = Some(reason.into());
		self.token.cancel();
	}

	pub fn is_aborted(&self) -> bool {
		self.token.is_cancelled()
	}

	pub fn reason(&self) -> Option<String> {
		self.reason.lock().expect("abort reason").clone()
	}

	pub async fn cancelled(&self) {
		self.token.cancelled().await;
	}

	pub fn token(&self) -> CancellationToken {
		self.token.clone()
	}
}

pub type RootsFuture = BoxFuture<'static, Result<Vec<Root>, McpError>>;

#[derive(Clone)]
pub enum RootsSource {
	Fixed(Vec<Root>),
	Dynamic(Arc<dyn Fn() -> RootsFuture + Send + Sync>),
}

pub struct RequestContext {
	pub signal: CancellationToken,
}

pub type RequestHandler =
	Arc<dyn Fn(Option<Value>, RequestContext) -> BoxFuture<'static, Result<Value, McpError>> + Send + Sync>;

pub type NotificationListener = Arc<dyn Fn(Option<Value>) + Send + Sync>;
pub type ClientErrorListener = Arc<dyn Fn(McpError) + Send + Sync>;
pub type ClientCloseListener = Arc<dyn Fn() + Send + Sync>;

/// Removes a client listener when dropped.
pub struct Unsubscribe {
	remover: Option<Box<dyn FnOnce() + Send + Sync>>,
}

impl Drop for Unsubscribe {
	fn drop(&mut self) {
		if let Some(remover) = self.remover.take() {
			remover();
		}
	}
}

pub struct McpClientOptions {
	pub name: String,
	pub version: String,
	pub title: Option<String>,
	pub capabilities: ClientCapabilities,
	/// Version the `initialize` handshake asks for. Default: [`LATEST_PROTOCOL_VERSION`].
	pub protocol_version: Option<String>,
	/// How the protocol is picked. Default: `auto`.
	pub protocol: McpProtocolMode,
	pub log_level: Option<LoggingLevel>,
	pub request_timeout_ms: Option<u64>,
	pub connect_timeout_ms: Option<u64>,
	pub roots: Option<RootsSource>,
}

impl McpClientOptions {
	pub fn new(name: impl Into<String>, version: impl Into<String>) -> Self {
		McpClientOptions {
			name: name.into(),
			version: version.into(),
			title: None,
			capabilities: ClientCapabilities::default(),
			protocol_version: None,
			protocol: McpProtocolMode::Auto,
			log_level: None,
			request_timeout_ms: None,
			connect_timeout_ms: None,
			roots: None,
		}
	}
}

/// Answers a result whose `resultType` an MCP extension defines and returns the `requestState` to send
/// the request again with.
pub struct ExtensionAnswer {
	pub request_state: String,
}

pub type McpExtensionResultHandler =
	Arc<dyn Fn(Value, RequestContext) -> BoxFuture<'static, Result<ExtensionAnswer, McpError>> + Send + Sync>;

#[derive(Clone, Default)]
pub struct McpRequestOptions {
	pub signal: Option<AbortSignal>,
	pub timeout_ms: Option<u64>,
	pub on_progress: Option<Arc<dyn Fn(ProgressNotification) + Send + Sync>>,
	pub on_extension_result: Option<McpExtensionResultHandler>,
}

/// An open `subscriptions/listen` stream of a server on the stateless revision.
pub struct McpSubscription {
	/// The notification types the server agreed to send.
	pub notifications: SubscriptionFilter,
	closed: futures::future::Shared<BoxFuture<'static, Result<(), McpError>>>,
	close: Box<dyn Fn() + Send + Sync>,
}

impl McpSubscription {
	/// Settles when the subscription ends.
	pub fn closed(&self) -> futures::future::Shared<BoxFuture<'static, Result<(), McpError>>> {
		self.closed.clone()
	}

	pub fn close(&self) {
		(self.close)();
	}
}

struct PendingRequest {
	sender: Option<oneshot::Sender<Result<Value, McpError>>>,
	notify: Arc<Notify>,
	progress: Option<Arc<dyn Fn(ProgressNotification) + Send + Sync>>,
	send_cancel: CancellationToken,
	cancellable: bool,
}

struct SubscriptionEntry {
	acknowledge: Option<oneshot::Sender<SubscriptionFilter>>,
	end: Arc<dyn Fn() + Send + Sync>,
}

#[derive(Default)]
struct Connection {
	state: Option<ClientState>,
	server_info: Option<Implementation>,
	capabilities: Option<ServerCapabilities>,
	instructions: Option<String>,
	protocol_version: Option<String>,
}

impl Connection {
	fn state(&self) -> ClientState {
		self.state.unwrap_or(ClientState::Idle)
	}
}

#[derive(Clone)]
pub struct McpClient {
	inner: Arc<Inner>,
}

struct Inner {
	options: McpClientOptions,
	meta: StatelessRequestMeta,
	connection: Mutex<Connection>,
	transport: Arc<Mutex<Option<Arc<dyn McpTransport>>>>,
	next_request_id: AtomicI64,
	stateless: AtomicBool,
	tool_headers: Mutex<HashMap<String, Vec<ToolHeaderBinding>>>,
	subscriptions: Arc<Mutex<HashMap<JsonRpcId, SubscriptionEntry>>>,
	pending: Arc<Mutex<HashMap<JsonRpcId, PendingRequest>>>,
	incoming: Arc<Mutex<HashMap<JsonRpcId, CancellationToken>>>,
	request_handlers: Arc<Mutex<HashMap<String, RequestHandler>>>,
	notification_listeners: Arc<Mutex<HashMap<String, Vec<(usize, NotificationListener)>>>>,
	next_listener_id: AtomicUsize,
	error_listeners: Arc<Mutex<Vec<ClientErrorListener>>>,
	close_listeners: Mutex<Vec<ClientCloseListener>>,
	disposers: Mutex<Vec<Subscription>>,
}

#[derive(Default)]
struct SendExtras {
	headers: Option<Vec<(String, String)>>,
	on_id: Option<Arc<dyn Fn(JsonRpcId) + Send + Sync>>,
}

enum InitializeFailure {
	Stateless,
	Error(McpError),
}

impl McpClient {
	pub fn new(options: McpClientOptions) -> Self {
		let mut capabilities = options.capabilities.clone();
		if options.roots.is_some() && capabilities.roots.is_none() {
			capabilities.roots = Some(json!({}));
		}
		let meta = StatelessRequestMeta {
			protocol_version: STATELESS_PROTOCOL_VERSION,
			client_info: Implementation {
				name: options.name.clone(),
				version: options.version.clone(),
				title: options.title.clone(),
			},
			client_capabilities: capabilities,
			log_level: options.log_level.clone(),
		};
		let mut handlers: HashMap<String, RequestHandler> = HashMap::new();
		handlers.insert(
			"ping".into(),
			Arc::new(|_params, _context| async move { Ok(json!({})) }.boxed()),
		);
		if let Some(roots) = options.roots.clone() {
			handlers.insert(
				"roots/list".into(),
				Arc::new(move |_params, _context| {
					let roots = roots.clone();
					async move {
						let roots = match roots {
							RootsSource::Fixed(roots) => roots,
							RootsSource::Dynamic(load) => load().await?,
						};
						let roots: Vec<Value> = roots
							.into_iter()
							.map(|root| serde_json::to_value(root).unwrap_or(Value::Null))
							.collect();
						Ok(json!({ "roots": roots }))
					}
					.boxed()
				}),
			);
		}
		let inner = Arc::new(Inner {
			options,
			meta,
			connection: Mutex::new(Connection::default()),
			transport: Arc::new(Mutex::new(None)),
			next_request_id: AtomicI64::new(1),
			stateless: AtomicBool::new(false),
			tool_headers: Mutex::new(HashMap::new()),
			subscriptions: Arc::new(Mutex::new(HashMap::new())),
			pending: Arc::new(Mutex::new(HashMap::new())),
			incoming: Arc::new(Mutex::new(HashMap::new())),
			request_handlers: Arc::new(Mutex::new(handlers)),
			notification_listeners: Arc::new(Mutex::new(HashMap::new())),
			next_listener_id: AtomicUsize::new(0),
			error_listeners: Arc::new(Mutex::new(Vec::new())),
			close_listeners: Mutex::new(Vec::new()),
			disposers: Mutex::new(Vec::new()),
		});
		McpClient { inner }
	}

	pub fn connection_state(&self) -> ClientState {
		self.inner.connection.lock().expect("connection").state()
	}

	pub fn server_info(&self) -> Option<Implementation> {
		self.inner.connection.lock().expect("connection").server_info.clone()
	}

	pub fn server_capabilities(&self) -> Option<ServerCapabilities> {
		self.inner.connection.lock().expect("connection").capabilities.clone()
	}

	pub fn instructions(&self) -> Option<String> {
		self.inner.connection.lock().expect("connection").instructions.clone()
	}

	pub fn protocol_version(&self) -> Option<String> {
		self.inner
			.connection
			.lock()
			.expect("connection")
			.protocol_version
			.clone()
	}

	/// Connect over `transport`, returning what the server reported about itself.
	pub async fn connect(&self, transport: Arc<dyn McpTransport>) -> Result<InitializeResult, McpError> {
		{
			let mut connection = self.inner.connection.lock().expect("connection");
			if connection.state() != ClientState::Idle {
				return Err(McpError::other(format!(
					"Cannot connect MCP client in {} state",
					connection.state().as_str()
				)));
			}
			connection.state = Some(ClientState::Connecting);
		}
		*self.inner.transport.lock().expect("transport") = Some(Arc::clone(&transport));
		let inner = Arc::clone(&self.inner);
		let disposers = vec![
			transport.on_message(Arc::new(move |message| inner.handle_message(message))),
			{
				let inner = Arc::clone(&self.inner);
				transport.on_error(Arc::new(move |error| inner.emit_error(error)))
			},
			{
				let inner = Arc::clone(&self.inner);
				transport.on_close(Arc::new(move || inner.handle_transport_close()))
			},
		];
		*self.inner.disposers.lock().expect("disposers") = disposers;

		let result = async {
			transport.start().await?;
			if self.inner.options.protocol == McpProtocolMode::Stateless {
				self.inner.discover(&transport, self.inner.connect_timeout_ms()).await
			} else {
				self.inner.initialize_or_discover(&transport).await
			}
		}
		.await;
		match result {
			Ok(result) => {
				self.inner.connection.lock().expect("connection").state = Some(ClientState::Connected);
				Ok(result)
			}
			Err(error) => {
				let _ = self.close().await;
				Err(error)
			}
		}
	}

	pub async fn request(
		&self,
		method: &str,
		params: Option<Map<String, Value>>,
		options: McpRequestOptions,
	) -> Result<Value, McpError> {
		self.inner.request_connected(method, params, &options, None).await
	}

	pub async fn notify(&self, method: &str, params: Option<Map<String, Value>>) -> Result<(), McpError> {
		self.inner.notify_internal(method, params, false).await
	}

	/// Answer requests of `method` from the server.
	pub fn set_request_handler(&self, method: &str, handler: RequestHandler) -> Unsubscribe {
		self.inner
			.request_handlers
			.lock()
			.expect("request handlers")
			.insert(method.to_owned(), Arc::clone(&handler));
		let inner = Arc::clone(&self.inner);
		let method = method.to_owned();
		Unsubscribe {
			remover: Some(Box::new(move || {
				let mut handlers = inner.request_handlers.lock().expect("request handlers");
				if handlers
					.get(&method)
					.is_some_and(|current| Arc::ptr_eq(current, &handler))
				{
					handlers.remove(&method);
				}
			})),
		}
	}

	pub fn on_notification(&self, method: &str, listener: NotificationListener) -> Unsubscribe {
		let id = self.inner.next_listener_id.fetch_add(1, Ordering::Relaxed);
		self.inner
			.notification_listeners
			.lock()
			.expect("notification listeners")
			.entry(method.to_owned())
			.or_default()
			.push((id, listener));
		let listeners = Arc::clone(&self.inner.notification_listeners);
		let method = method.to_owned();
		Unsubscribe {
			remover: Some(Box::new(move || {
				let mut listeners = listeners.lock().expect("notification listeners");
				if let Some(entries) = listeners.get_mut(&method) {
					entries.retain(|(entry, _)| *entry != id);
					if entries.is_empty() {
						listeners.remove(&method);
					}
				}
			})),
		}
	}

	pub fn on_error(&self, listener: ClientErrorListener) -> Unsubscribe {
		self.inner
			.error_listeners
			.lock()
			.expect("error listeners")
			.push(Arc::clone(&listener));
		let listeners = Arc::clone(&self.inner.error_listeners);
		Unsubscribe {
			remover: Some(Box::new(move || {
				listeners
					.lock()
					.expect("error listeners")
					.retain(|entry| !Arc::ptr_eq(entry, &listener));
			})),
		}
	}

	/// Called once when the connection closes, whether the transport dropped or `close()` was called.
	pub fn on_close(&self, listener: ClientCloseListener) -> Unsubscribe {
		self.inner
			.close_listeners
			.lock()
			.expect("close listeners")
			.push(Arc::clone(&listener));
		let inner = Arc::clone(&self.inner);
		Unsubscribe {
			remover: Some(Box::new(move || {
				inner
					.close_listeners
					.lock()
					.expect("close listeners")
					.retain(|entry| !Arc::ptr_eq(entry, &listener));
			})),
		}
	}

	/// Check that the server answers: `ping`, or `server/discover` on the stateless revision.
	pub async fn ping(&self, options: McpRequestOptions) -> Result<(), McpError> {
		let method = if self.inner.stateless() {
			"server/discover"
		} else {
			"ping"
		};
		self.request(method, None, options).await.map(|_| ())
	}

	/// Every tool, following `nextCursor` through all pages.
	pub async fn list_tools(&self, options: McpRequestOptions) -> Result<Vec<Tool>, McpError> {
		let values = self.inner.list_all("tools/list", "tools", is_tool, &options).await?;
		let tools: Vec<Tool> = values
			.into_iter()
			.map(|value| serde_json::from_value(value).expect("validated tool"))
			.collect();
		let transport = self.inner.transport.lock().expect("transport").clone();
		if !self.inner.stateless() || !transport.is_some_and(|transport| transport.sends_headers()) {
			return Ok(tools);
		}
		let mut kept = Vec::new();
		let mut headers = HashMap::new();
		for tool in tools {
			match tool_header_bindings(&tool.input_schema) {
				ToolHeaderBindings::Invalid(reason) => {
					self.inner.emit_error(McpError::other(format!(
						"Excluded MCP tool \"{}\": {reason}",
						tool.name
					)));
				}
				ToolHeaderBindings::Valid(bindings) => {
					if !bindings.is_empty() {
						headers.insert(tool.name.clone(), bindings);
					}
					kept.push(tool);
				}
			}
		}
		*self.inner.tool_headers.lock().expect("tool headers") = headers;
		Ok(kept)
	}

	/// Every resource, following `nextCursor` through all pages.
	pub async fn list_resources(&self, options: McpRequestOptions) -> Result<Vec<Resource>, McpError> {
		let values = self
			.inner
			.list_all("resources/list", "resources", is_resource, &options)
			.await?;
		Ok(values.into_iter().map(to_resource).collect())
	}

	/// One page of resources, starting at `cursor`.
	pub async fn list_resources_page(
		&self,
		cursor: Option<&str>,
		options: McpRequestOptions,
	) -> Result<(Vec<Resource>, Option<String>), McpError> {
		let page = self
			.inner
			.list_page("resources/list", "resources", is_resource, cursor, &options)
			.await?;
		Ok((page.items.into_iter().map(to_resource).collect(), page.next_cursor))
	}

	/// Every resource template, following `nextCursor` through all pages.
	pub async fn list_resource_templates(&self, options: McpRequestOptions) -> Result<Vec<ResourceTemplate>, McpError> {
		let values = self
			.inner
			.list_all(
				"resources/templates/list",
				"resourceTemplates",
				is_resource_template,
				&options,
			)
			.await?;
		Ok(values.into_iter().map(to_resource_template).collect())
	}

	/// One page of resource templates, starting at `cursor`.
	pub async fn list_resource_templates_page(
		&self,
		cursor: Option<&str>,
		options: McpRequestOptions,
	) -> Result<(Vec<ResourceTemplate>, Option<String>), McpError> {
		let page = self
			.inner
			.list_page(
				"resources/templates/list",
				"resourceTemplates",
				is_resource_template,
				cursor,
				&options,
			)
			.await?;
		Ok((
			page.items.into_iter().map(to_resource_template).collect(),
			page.next_cursor,
		))
	}

	pub async fn read_resource(&self, uri: &str, options: McpRequestOptions) -> Result<Value, McpError> {
		let value = self
			.request(
				"resources/read",
				Some(Map::from_iter([("uri".into(), json!(uri))])),
				options,
			)
			.await?;
		validate_read_resource_result(&value)?;
		Ok(value)
	}

	/// Call a tool.
	pub async fn call_tool(
		&self,
		name: &str,
		args: Option<Map<String, Value>>,
		options: McpRequestOptions,
	) -> Result<CallToolResult, McpError> {
		let mut params = Map::new();
		params.insert("name".into(), json!(name));
		if let Some(args) = &args {
			params.insert("arguments".into(), Value::Object(args.clone()));
		}
		let attempt = |options: McpRequestOptions| {
			let params = params.clone();
			let args = args.clone();
			let inner = Arc::clone(&self.inner);
			let name = name.to_owned();
			async move {
				let bindings = inner.tool_headers.lock().expect("tool headers").get(&name).cloned();
				let headers = bindings
					.as_ref()
					.map(|bindings| tool_param_headers(bindings, args.as_ref()));
				let value = inner
					.request_connected("tools/call", Some(params), &options, headers)
					.await?;
				validate_call_tool_result(value)
			}
		};
		match attempt(options.clone()).await {
			Ok(result) => Ok(result),
			Err(error) => {
				if !(self.inner.stateless() && error.code() == Some(HEADER_MISMATCH_ERROR_CODE)) {
					return Err(error);
				}
				let list_options = McpRequestOptions {
					signal: options.signal.clone(),
					..McpRequestOptions::default()
				};
				self.list_tools(list_options).await?;
				attempt(options).await
			}
		}
	}

	/// Open a `subscriptions/listen` stream of a server on the stateless revision.
	pub async fn listen(
		&self,
		filter: SubscriptionFilter,
		options: McpRequestOptions,
	) -> Result<McpSubscription, McpError> {
		if !self.inner.stateless() {
			return Err(McpError::other(
				"subscriptions/listen needs a server on the stateless revision",
			));
		}
		let controller = CancellationToken::new();
		let close_controller = controller.clone();
		let closed_check = controller.clone();
		if let Some(signal) = &options.signal {
			let token = signal.token();
			let inner_token = controller.clone();
			tokio::spawn(async move {
				token.cancelled().await;
				inner_token.cancel();
			});
		}
		let (acknowledge, acknowledged) = oneshot::channel::<SubscriptionFilter>();
		let ended_by_server = Arc::new(AtomicBool::new(false));
		let ended_for_task = Arc::clone(&ended_by_server);
		let filter_value = serde_json::to_value(&filter).unwrap_or(Value::Null);
		let (done_sender, done_receiver) = oneshot::channel::<Result<(), McpError>>();
		let inner = Arc::clone(&self.inner);
		let listen_controller = controller.clone();
		tokio::spawn(async move {
			let params = Map::from_iter([("notifications".into(), filter_value)]);
			let id_cell: Arc<Mutex<Option<JsonRpcId>>> = Arc::new(Mutex::new(None));
			let acknowledge_cell = Arc::new(Mutex::new(Some(acknowledge)));
			let register_cell = Arc::clone(&id_cell);
			let end_inner = Arc::clone(&inner);
			let end_flag = Arc::clone(&ended_for_task);
			let on_id: Arc<dyn Fn(JsonRpcId) + Send + Sync> = Arc::new(move |request_id| {
				*register_cell.lock().expect("subscription id") = Some(request_id.clone());
				let end_for_closure = Arc::clone(&end_inner);
				let end_flag = Arc::clone(&end_flag);
				let entry_id = request_id.clone();
				let end = Arc::new(move || {
					end_flag.store(true, Ordering::SeqCst);
					end_for_closure.cancel_pending_for(
						&entry_id,
						McpError::connection_closed("MCP subscription ended"),
						false,
						None,
					);
				});
				let acknowledge = acknowledge_cell.lock().expect("acknowledge").take();
				end_inner
					.subscriptions
					.lock()
					.expect("subscriptions")
					.insert(request_id, SubscriptionEntry { acknowledge, end });
			});
			let request_options = McpRequestOptions::default();
			let result = inner
				.request_internal(
					"subscriptions/listen",
					Some(params),
					&request_options,
					false,
					SendExtras {
						headers: None,
						on_id: Some(on_id),
					},
					None,
					Some(&listen_controller),
				)
				.await
				.map(|_| ());
			if let Some(id) = id_cell.lock().expect("subscription id").as_ref() {
				inner.subscriptions.lock().expect("subscriptions").remove(id);
			}
			let _ = done_sender.send(result);
		});
		let ended_flag = Arc::clone(&ended_by_server);
		let closed = async move {
			match done_receiver.await {
				Ok(Ok(())) => Ok(()),
				Ok(Err(error)) => {
					if !ended_flag.load(Ordering::SeqCst) && !closed_check.is_cancelled() {
						Err(error)
					} else {
						Ok(())
					}
				}
				Err(_) => Ok(()),
			}
		}
		.boxed()
		.shared();
		let ended_early = {
			let closed = closed.clone();
			async move {
				let _ = closed.await;
				Err::<SubscriptionFilter, McpError>(McpError::other(
					"MCP subscription ended before the server acknowledged it",
				))
			}
			.boxed()
		};
		let notifications: SubscriptionFilter = tokio::select! {
			acknowledged = acknowledged => {
				acknowledged.map_err(|_| McpError::other("MCP subscription ended before the server acknowledged it"))
			}
			error = ended_early => error.map(|_| SubscriptionFilter::default()),
		}?;
		Ok(McpSubscription {
			notifications,
			closed,
			close: Box::new(move || close_controller.cancel()),
		})
	}

	pub async fn close(&self) -> Result<(), McpError> {
		let transport = self.inner.transport.lock().expect("transport").take();
		self.inner.dispose_transport_listeners();
		self.inner
			.mark_closed(McpError::connection_closed("MCP connection closed"));
		if let Some(transport) = transport {
			transport.close().await?;
		}
		Ok(())
	}
}

impl Inner {
	fn stateless(&self) -> bool {
		self.stateless.load(Ordering::SeqCst)
	}

	fn request_timeout_ms(&self) -> u64 {
		self.options.request_timeout_ms.unwrap_or(DEFAULT_REQUEST_TIMEOUT_MS)
	}

	fn connect_timeout_ms(&self) -> u64 {
		self.options
			.connect_timeout_ms
			.unwrap_or_else(|| self.request_timeout_ms())
	}

	fn require_transport(&self, allow_connecting: bool) -> Result<Arc<dyn McpTransport>, McpError> {
		let state = self.connection.lock().expect("connection").state();
		match self.transport.lock().expect("transport").clone() {
			Some(transport)
				if state == ClientState::Connected || (allow_connecting && state == ClientState::Connecting) =>
			{
				Ok(transport)
			}
			_ => Err(McpError::connection_closed(format!("MCP client is {}", state.as_str()))),
		}
	}

	async fn initialize_or_discover(
		self: &Arc<Self>,
		transport: &Arc<dyn McpTransport>,
	) -> Result<InitializeResult, McpError> {
		match self.initialize(transport).await {
			Ok(result) => Ok(result),
			Err(InitializeFailure::Error(error)) => match initialize_rejection(&error) {
				None => Err(error),
				Some(rejection) => self.discover_after_rejection(transport, rejection, error).await,
			},
			Err(InitializeFailure::Stateless) => {
				self.discover_after_rejection(transport, "stateless", McpError::other("stateless initialize"))
					.await
			}
		}
	}

	async fn discover_after_rejection(
		self: &Arc<Self>,
		transport: &Arc<dyn McpTransport>,
		rejection: &str,
		error: McpError,
	) -> Result<InitializeResult, McpError> {
		let timeout_ms = if rejection == "stateless" {
			self.connect_timeout_ms()
		} else {
			self.connect_timeout_ms().min(DISCOVER_AFTER_INITIALIZE_TIMEOUT_MS)
		};
		match self.discover(transport, timeout_ms).await {
			Ok(result) => Ok(result),
			Err(discover_error) => {
				let answered = matches!(discover_error, McpError::Rpc { .. });
				if rejection == "stateless" && !answered && !discover_error.is_connection_lost() {
					return Err(discover_error);
				}
				let message = if rejection == "stateless" && answered {
					discover_error.to_string()
				} else {
					error.to_string()
				};
				Err(McpError::InitializeRejected {
					message,
					rejection: Box::new(error),
					discover_error: Box::new(discover_error),
				})
			}
		}
	}

	async fn initialize(
		self: &Arc<Self>,
		transport: &Arc<dyn McpTransport>,
	) -> Result<InitializeResult, InitializeFailure> {
		let mut params = Map::new();
		params.insert(
			"protocolVersion".into(),
			json!(
				self.options
					.protocol_version
					.clone()
					.unwrap_or_else(|| LATEST_PROTOCOL_VERSION.to_owned())
			),
		);
		params.insert(
			"capabilities".into(),
			serde_json::to_value(&self.meta.client_capabilities).unwrap_or(Value::Null),
		);
		params.insert(
			"clientInfo".into(),
			serde_json::to_value(&self.meta.client_info).unwrap_or(Value::Null),
		);
		let options = McpRequestOptions::default();
		let value = self
			.request_internal(
				"initialize",
				Some(params),
				&options,
				true,
				SendExtras::default(),
				Some(self.connect_timeout_ms()),
				None,
			)
			.await
			.map_err(InitializeFailure::Error)?;
		let result = validate_initialize_result(&value).map_err(InitializeFailure::Error)?;
		if result.protocol_version == STATELESS_PROTOCOL_VERSION {
			return Err(InitializeFailure::Stateless);
		}
		if !SUPPORTED_PROTOCOL_VERSIONS.contains(&result.protocol_version.as_str()) {
			return Err(InitializeFailure::Error(McpError::other(format!(
				"MCP server selected unsupported protocol version {}",
				result.protocol_version
			))));
		}
		{
			let mut connection = self.connection.lock().expect("connection");
			connection.protocol_version = Some(result.protocol_version.clone());
			connection.server_info = Some(result.server_info.clone());
			connection.capabilities = Some(result.capabilities.clone());
			connection.instructions = result.instructions.clone();
		}
		transport.set_protocol_version(&result.protocol_version);
		self.notify_internal("notifications/initialized", None, true)
			.await
			.map_err(InitializeFailure::Error)?;
		Ok(result)
	}

	async fn discover(
		self: &Arc<Self>,
		transport: &Arc<dyn McpTransport>,
		timeout_ms: u64,
	) -> Result<InitializeResult, McpError> {
		self.stateless.store(true, Ordering::SeqCst);
		transport.set_protocol_version(STATELESS_PROTOCOL_VERSION);
		let options = McpRequestOptions::default();
		let value = self
			.request_internal(
				"server/discover",
				None,
				&options,
				true,
				SendExtras::default(),
				Some(timeout_ms),
				None,
			)
			.await?;
		let (result, server_info) = validate_discover_result(&value)?;
		if !result
			.supported_versions
			.iter()
			.any(|version| version == STATELESS_PROTOCOL_VERSION)
		{
			return Err(McpError::other(format!(
				"MCP server supports none of this client's protocol versions: {}",
				result.supported_versions.join(",")
			)));
		}
		{
			let mut connection = self.connection.lock().expect("connection");
			connection.protocol_version = Some(STATELESS_PROTOCOL_VERSION.to_owned());
			connection.server_info = server_info.clone();
			connection.capabilities = Some(result.capabilities.clone());
			connection.instructions = result.instructions.clone();
		}
		Ok(InitializeResult {
			protocol_version: STATELESS_PROTOCOL_VERSION.to_owned(),
			capabilities: result.capabilities,
			server_info: server_info.unwrap_or(Implementation {
				name: String::new(),
				version: String::new(),
				title: None,
			}),
			instructions: result.instructions,
		})
	}

	async fn request_connected(
		self: &Arc<Self>,
		method: &str,
		params: Option<Map<String, Value>>,
		options: &McpRequestOptions,
		headers: Option<Vec<(String, String)>>,
	) -> Result<Value, McpError> {
		let timeout_ms = options.timeout_ms.unwrap_or_else(|| self.request_timeout_ms());
		if !self.stateless() {
			return self
				.request_internal(
					method,
					params,
					options,
					false,
					SendExtras { headers, on_id: None },
					Some(timeout_ms),
					None,
				)
				.await;
		}
		let mut input: Map<String, Value> = Map::new();
		for round in 0.. {
			let mut attempt = params.clone().unwrap_or_default();
			for (key, value) in &input {
				attempt.insert(key.clone(), value.clone());
			}
			let value = self
				.request_internal(
					method,
					Some(attempt),
					options,
					false,
					SendExtras {
						headers: headers.clone(),
						on_id: None,
					},
					Some(timeout_ms),
					None,
				)
				.await?;
			let result = read_stateless_result(method, &value)?;
			match result {
				StatelessResult::Complete(value) => return Ok(value),
				other => {
					if round + 1 >= MAX_INPUT_ROUNDS {
						return Err(McpError::other(format!(
							"MCP {method} still asks for input after {MAX_INPUT_ROUNDS} rounds"
						)));
					}
					input = self.answer_result(method, other, options).await?;
				}
			}
		}
		unreachable!()
	}

	async fn answer_result(
		self: &Arc<Self>,
		method: &str,
		result: StatelessResult,
		options: &McpRequestOptions,
	) -> Result<Map<String, Value>, McpError> {
		let signal = options.signal.as_ref().map(|signal| signal.token()).unwrap_or_default();
		match result {
			StatelessResult::Extension { result_type, result } => {
				let Some(handler) = &options.on_extension_result else {
					return Err(McpError::rpc(
						JSON_RPC_ERROR_CODES.invalid_request,
						format!("Unsupported MCP {method} result type: {result_type}"),
					));
				};
				let answer = handler(Value::Object(result), RequestContext { signal }).await?;
				Ok(Map::from_iter([(
					"requestState".into(),
					Value::String(answer.request_state),
				)]))
			}
			StatelessResult::InputRequired {
				input_requests,
				request_state,
			} => {
				if !is_input_method(method) {
					return Err(McpError::other(format!(
						"MCP {method} result asks for input, which it may not"
					)));
				}
				let mut responses = Map::new();
				for (key, request) in input_requests {
					let Some(request) = request.as_object() else {
						continue;
					};
					let request_method = request.get("method").and_then(Value::as_str).unwrap_or("");
					let handler = self
						.request_handlers
						.lock()
						.expect("request handlers")
						.get(request_method)
						.cloned();
					let Some(handler) = handler else {
						return Err(McpError::other(format!(
							"MCP server asked for input this client does not provide: {request_method}"
						)));
					};
					let params = request.get("params").cloned();
					let response = handler(params, RequestContext { signal: signal.clone() })
						.await
						.unwrap_or(Value::Null);
					responses.insert(key, if response.is_null() { json!({}) } else { response });
				}
				let mut answer = Map::new();
				answer.insert("inputResponses".into(), Value::Object(responses));
				if let Some(request_state) = request_state {
					answer.insert("requestState".into(), Value::String(request_state));
				}
				Ok(answer)
			}
			StatelessResult::Complete(_) => Ok(Map::new()),
		}
	}

	async fn request_internal(
		self: &Arc<Self>,
		method: &str,
		params: Option<Map<String, Value>>,
		options: &McpRequestOptions,
		allow_connecting: bool,
		send: SendExtras,
		timeout_ms: Option<u64>,
		signal_override: Option<&CancellationToken>,
	) -> Result<Value, McpError> {
		let transport = self.require_transport(allow_connecting)?;
		let signal = signal_override
			.cloned()
			.or_else(|| options.signal.as_ref().map(AbortSignal::token));
		if signal.as_ref().is_some_and(CancellationToken::is_cancelled) {
			return Err(McpError::aborted());
		}
		let id = JsonRpcId::from_i64(self.next_request_id.fetch_add(1, Ordering::SeqCst));
		if let Some(on_id) = &send.on_id {
			on_id(id.clone());
		}
		let progress_token = options.on_progress.as_ref().map(|_| id.clone());
		let mut request_params = if self.stateless() {
			Some(with_stateless_meta(params, &self.meta))
		} else {
			params
		};
		if let Some(token) = &progress_token {
			let mut params = request_params.take().unwrap_or_default();
			let mut meta = params
				.get("_meta")
				.and_then(Value::as_object)
				.cloned()
				.unwrap_or_default();
			meta.insert(
				"progressToken".into(),
				serde_json::to_value(token).unwrap_or(Value::Null),
			);
			params.insert("_meta".into(), Value::Object(meta));
			request_params = Some(params);
		}
		let message = JsonRpcMessage::Request(JsonRpcRequest {
			jsonrpc: "2.0".into(),
			id: id.clone(),
			method: method.to_owned(),
			params: request_params.map(Value::Object),
		});
		let (sender, receiver) = oneshot::channel();
		let notify = Arc::new(Notify::new());
		let send_cancel = CancellationToken::new();
		self.pending.lock().expect("pending").insert(
			id.clone(),
			PendingRequest {
				sender: Some(sender),
				notify: Arc::clone(&notify),
				progress: options.on_progress.clone(),
				send_cancel: send_cancel.clone(),
				cancellable: method != "initialize",
			},
		);
		let send_id = id.clone();
		{
			let inner = Arc::clone(self);
			let send_message = message.clone();
			let headers = send.headers.clone();
			tokio::spawn(async move {
				let result = transport
					.send(
						send_message,
						McpTransportSendOptions {
							signal: Some(send_cancel),
							headers,
						},
					)
					.await;
				if let Err(error) = result {
					inner.cancel_pending_for(&send_id, error, false, None);
				}
			});
		}
		let mut receiver = receiver;
		let mut deadline = timeout_ms.map(|ms| tokio::time::Instant::now() + Duration::from_millis(ms));
		loop {
			let wait_deadline = deadline;
			let time_wait = async move {
				match wait_deadline {
					Some(deadline) => tokio::time::sleep_until(deadline).await,
					None => futures::future::pending().await,
				}
			};
			tokio::pin!(time_wait);
			let cancelled = async {
				match &signal {
					Some(signal) => signal.cancelled().await,
					None => futures::future::pending().await,
				}
			};
			tokio::pin!(cancelled);
			tokio::select! {
				result = &mut receiver => {
					return match result {
						Ok(result) => result,
						Err(_) => Err(McpError::connection_closed("MCP connection closed")),
					};
				}
				_ = &mut time_wait => {
					if let Some(ms) = timeout_ms {
						self.cancel_pending_for(&id, McpError::Timeout(ms), method != "initialize", Some("Request timed out"));
						return Err(McpError::Timeout(ms));
					}
				}
				_ = &mut cancelled => {
					let reason = options.signal.as_ref().and_then(AbortSignal::reason).unwrap_or_else(|| "Aborted".into());
					self.cancel_pending_for(&id, McpError::aborted(), method != "initialize", Some(&reason));
					return Err(McpError::aborted());
				}
				_ = notify.notified() => {
					deadline = timeout_ms.map(|ms| tokio::time::Instant::now() + Duration::from_millis(ms));
				}
			}
		}
	}

	async fn notify_internal(
		self: &Arc<Self>,
		method: &str,
		params: Option<Map<String, Value>>,
		allow_connecting: bool,
	) -> Result<(), McpError> {
		self.require_transport(allow_connecting)?
			.send(
				JsonRpcMessage::Notification(JsonRpcNotification {
					jsonrpc: "2.0".into(),
					method: method.to_owned(),
					params: params.map(Value::Object),
				}),
				McpTransportSendOptions::default(),
			)
			.await
	}

	async fn list_page(
		self: &Arc<Self>,
		method: &str,
		key: &str,
		is_item: fn(&Value) -> bool,
		cursor: Option<&str>,
		options: &McpRequestOptions,
	) -> Result<ListPage, McpError> {
		let params = cursor.map(|cursor| Map::from_iter([("cursor".into(), json!(cursor))]));
		let value = self.request_connected(method, params, options, None).await?;
		validate_list_page(method, key, &value, is_item)
	}

	async fn list_all(
		self: &Arc<Self>,
		method: &str,
		key: &str,
		is_item: fn(&Value) -> bool,
		options: &McpRequestOptions,
	) -> Result<Vec<Value>, McpError> {
		let mut items = Vec::new();
		let mut cursors = std::collections::HashSet::new();
		let mut cursor: Option<String> = None;
		for _ in 0..MAX_LIST_PAGES {
			let page = self.list_page(method, key, is_item, cursor.as_deref(), options).await?;
			items.extend(page.items);
			let Some(next) = page.next_cursor else {
				return Ok(items);
			};
			if !cursors.insert(next.clone()) {
				return Err(McpError::other(format!(
					"MCP {method} returned duplicate cursor: {next}"
				)));
			}
			cursor = Some(next);
		}
		Err(McpError::other(format!("MCP {method} exceeded {MAX_LIST_PAGES} pages")))
	}

	fn handle_message(self: &Arc<Self>, message: JsonRpcMessage) {
		match message {
			JsonRpcMessage::Response(response) => self.handle_response(response),
			JsonRpcMessage::Request(request) => {
				let inner = Arc::clone(self);
				tokio::spawn(async move { inner.handle_request(request).await });
			}
			JsonRpcMessage::Notification(notification) => {
				self.handle_notification(&notification.method, notification.params);
			}
		}
	}

	fn handle_response(&self, message: JsonRpcResponse) {
		let id = normalize_own_request_id(message.id().clone());
		let Some(mut entry) = self.pending.lock().expect("pending").remove(&id) else {
			self.emit_error(McpError::other(format!(
				"Received response for unknown MCP request {}",
				message.id()
			)));
			return;
		};
		entry.send_cancel.cancel();
		if let Some(sender) = entry.sender.take() {
			let result = match message {
				JsonRpcResponse::Success(response) => Ok(response.result),
				JsonRpcResponse::Error(response) => Err(McpError::Rpc {
					code: response.error.code,
					message: response.error.message,
					data: response.error.data,
				}),
			};
			let _ = sender.send(result);
		}
	}

	async fn handle_request(self: &Arc<Self>, message: JsonRpcRequest) {
		let Some(transport) = self.transport.lock().expect("transport").clone() else {
			return;
		};
		let handler = self
			.request_handlers
			.lock()
			.expect("request handlers")
			.get(&message.method)
			.cloned();
		let Some(handler) = handler else {
			let _ = transport
				.send(
					JsonRpcMessage::Response(JsonRpcResponse::Error(crate::protocol::jsonrpc::JsonRpcErrorResponse {
						id: message.id.clone(),
						error: JsonRpcErrorObject {
							code: JSON_RPC_ERROR_CODES.method_not_found,
							message: format!("Method not found: {}", message.method),
							data: None,
						},
					})),
					McpTransportSendOptions::default(),
				)
				.await
				.map_err(|error| self.emit_error(error));
			return;
		};
		let controller = CancellationToken::new();
		self.incoming
			.lock()
			.expect("incoming")
			.insert(message.id.clone(), controller.clone());
		let result = handler(message.params, RequestContext { signal: controller }).await;
		let response = match result {
			Ok(value) => JsonRpcResponse::Success(crate::protocol::jsonrpc::JsonRpcSuccessResponse {
				id: message.id.clone(),
				result: if value.is_null() { json!({}) } else { value },
			}),
			Err(error) => JsonRpcResponse::Error(crate::protocol::jsonrpc::JsonRpcErrorResponse {
				id: message.id.clone(),
				error: error.into_error_object(),
			}),
		};
		if let Err(error) = transport
			.send(JsonRpcMessage::Response(response), McpTransportSendOptions::default())
			.await
		{
			self.emit_error(error);
		}
		self.incoming.lock().expect("incoming").remove(&message.id);
	}

	fn handle_notification(&self, method: &str, params: Option<Value>) {
		if method == "notifications/progress" {
			self.handle_progress(params.as_ref());
		} else if method == "notifications/cancelled" {
			self.handle_cancelled(params.as_ref());
		} else if method == "notifications/subscriptions/acknowledged" {
			self.acknowledge_subscription(params.as_ref());
		}
		let listeners = self
			.notification_listeners
			.lock()
			.expect("notification listeners")
			.get(method)
			.map(|listeners| {
				listeners
					.iter()
					.map(|(_, listener)| Arc::clone(listener))
					.collect::<Vec<_>>()
			})
			.unwrap_or_default();
		for listener in listeners {
			listener(params.clone());
		}
	}

	fn handle_progress(&self, params: Option<&Value>) {
		let Some(params) = params.and_then(Value::as_object) else {
			return;
		};
		let Some(token) = params.get("progressToken") else {
			return;
		};
		if !crate::protocol::jsonrpc::is_json_rpc_id(token) || !params.get("progress").is_some_and(Value::is_number) {
			return;
		}
		let Ok(token) = serde_json::from_value::<JsonRpcId>(token.clone()) else {
			return;
		};
		let id = normalize_own_request_id(token);
		let entry = self
			.pending
			.lock()
			.expect("pending")
			.get(&id)
			.map(|entry| (Arc::clone(&entry.notify), entry.progress.clone()));
		let Some((notify, progress)) = entry else {
			return;
		};
		notify.notify_waiters();
		if let Some(progress) = progress {
			if let Ok(notification) = serde_json::from_value::<ProgressNotification>(Value::Object(params.clone())) {
				progress(notification);
			}
		}
	}

	fn handle_cancelled(&self, params: Option<&Value>) {
		let Some(params) = params.and_then(Value::as_object) else {
			return;
		};
		let Some(request_id) = params.get("requestId") else {
			return;
		};
		if !crate::protocol::jsonrpc::is_json_rpc_id(request_id) {
			return;
		}
		let Ok(id) = serde_json::from_value::<JsonRpcId>(request_id.clone()) else {
			return;
		};
		if let Some(controller) = self.incoming.lock().expect("incoming").get(&id) {
			controller.cancel();
		}
		let normalized = normalize_own_request_id(id);
		if let Some(entry) = self.subscriptions.lock().expect("subscriptions").get(&normalized) {
			(entry.end)();
		}
	}

	fn acknowledge_subscription(&self, params: Option<&Value>) {
		let Some(id) = subscription_id_of(params) else {
			return;
		};
		if !crate::protocol::jsonrpc::is_json_rpc_id(id) {
			return;
		}
		let Ok(id) = serde_json::from_value::<JsonRpcId>(id.clone()) else {
			return;
		};
		let id = normalize_own_request_id(id);
		let sender = {
			let mut subscriptions = self.subscriptions.lock().expect("subscriptions");
			subscriptions.get_mut(&id).and_then(|entry| entry.acknowledge.take())
		};
		if let Some(sender) = sender {
			let _ = sender.send(read_subscription_filter(params));
		}
	}

	fn cancel_pending_for(&self, id: &JsonRpcId, error: McpError, notify_server: bool, reason: Option<&str>) {
		let Some(mut entry) = self.pending.lock().expect("pending").remove(id) else {
			return;
		};
		entry.send_cancel.cancel();
		if let Some(sender) = entry.sender.take() {
			let _ = sender.send(Err(error));
		}
		if notify_server {
			if let Some(transport) = self.transport.lock().expect("transport").clone() {
				let inner = self.error_listeners.clone();
				let mut params = Map::new();
				params.insert("requestId".into(), serde_json::to_value(id).unwrap_or(Value::Null));
				if let Some(reason) = reason {
					params.insert("reason".into(), Value::String(reason.to_owned()));
				}
				tokio::spawn(async move {
					if let Err(error) = transport
						.send(
							JsonRpcMessage::Notification(JsonRpcNotification {
								jsonrpc: "2.0".into(),
								method: "notifications/cancelled".into(),
								params: Some(Value::Object(params)),
							}),
							McpTransportSendOptions::default(),
						)
						.await
					{
						for listener in inner.lock().expect("error listeners").iter() {
							listener(error.clone());
						}
					}
				});
			}
		}
	}

	fn reject_pending(&self, error: &McpError) {
		let entries: Vec<(JsonRpcId, PendingRequest)> = {
			let mut pending = self.pending.lock().expect("pending");
			pending.drain().collect()
		};
		for (_, mut entry) in entries {
			entry.send_cancel.cancel();
			if let Some(sender) = entry.sender.take() {
				let _ = sender.send(Err(error.clone()));
			}
		}
	}

	fn handle_transport_close(self: &Arc<Self>) {
		self.mark_closed(McpError::connection_closed("MCP connection closed"));
	}

	/// Idempotent: rejects in-flight requests, aborts served server requests, and flips the state.
	fn mark_closed(self: &Arc<Self>, error: McpError) {
		let was_closed = {
			let mut connection = self.connection.lock().expect("connection");
			let was_closed = connection.state() == ClientState::Closed;
			connection.state = Some(ClientState::Closed);
			was_closed
		};
		self.reject_pending(&error);
		let controllers: Vec<CancellationToken> = {
			let mut incoming = self.incoming.lock().expect("incoming");
			incoming.drain().map(|(_, controller)| controller).collect()
		};
		for controller in controllers {
			controller.cancel();
		}
		if was_closed {
			return;
		}
		let listeners: Vec<ClientCloseListener> = self
			.close_listeners
			.lock()
			.expect("close listeners")
			.iter()
			.map(Arc::clone)
			.collect();
		for listener in listeners {
			listener();
		}
	}

	fn emit_error(&self, error: McpError) {
		for listener in self.error_listeners.lock().expect("error listeners").iter() {
			listener(error.clone());
		}
	}

	fn dispose_transport_listeners(&self) {
		self.disposers.lock().expect("disposers").clear();
	}
}

struct ListPage {
	items: Vec<Value>,
	next_cursor: Option<String>,
}

fn validate_initialize_result(value: &Value) -> Result<InitializeResult, McpError> {
	let Some(object) = value.as_object() else {
		return Err(McpError::rpc(
			JSON_RPC_ERROR_CODES.invalid_request,
			"Invalid MCP initialize result",
		));
	};
	let valid = object.get("protocolVersion").is_some_and(Value::is_string)
		&& object.get("capabilities").is_some_and(Value::is_object)
		&& object.get("serverInfo").and_then(Value::as_object).is_some_and(|info| {
			info.get("name").is_some_and(Value::is_string) && info.get("version").is_some_and(Value::is_string)
		}) && object.get("instructions").is_none_or(Value::is_string);
	if !valid {
		return Err(McpError::rpc(
			JSON_RPC_ERROR_CODES.invalid_request,
			"Invalid MCP initialize result",
		));
	}
	serde_json::from_value(value.clone())
		.map_err(|_| McpError::rpc(JSON_RPC_ERROR_CODES.invalid_request, "Invalid MCP initialize result"))
}

fn invalid(message: String) -> McpError {
	McpError::rpc(JSON_RPC_ERROR_CODES.invalid_request, message)
}

fn validate_list_page(
	method: &str,
	key: &str,
	value: &Value,
	is_item: fn(&Value) -> bool,
) -> Result<ListPage, McpError> {
	let Some(object) = value.as_object() else {
		return Err(invalid(format!("Invalid MCP {method} result")));
	};
	let Some(items) = object.get(key).and_then(Value::as_array) else {
		return Err(invalid(format!("Invalid MCP {method} result")));
	};
	for item in items {
		if !is_item(item) {
			return Err(invalid(format!("Invalid entry in MCP {method} result")));
		}
	}
	let next_cursor = match object.get("nextCursor") {
		None | Some(Value::Null) => None,
		Some(Value::String(text)) if text.is_empty() => None,
		Some(Value::String(text)) => Some(text.clone()),
		Some(_) => return Err(invalid(format!("Invalid MCP {method} cursor"))),
	};
	Ok(ListPage {
		items: items.clone(),
		next_cursor,
	})
}

fn is_tool(tool: &Value) -> bool {
	tool.as_object().is_some_and(|tool| {
		tool.get("name").is_some_and(Value::is_string) && tool.get("inputSchema").is_some_and(Value::is_object)
	})
}

fn is_resource(resource: &Value) -> bool {
	resource.as_object().is_some_and(|resource| {
		resource.get("uri").is_some_and(Value::is_string) && resource.get("name").is_none_or(Value::is_string)
	})
}

fn is_resource_template(template: &Value) -> bool {
	template.as_object().is_some_and(|template| {
		template.get("uriTemplate").is_some_and(Value::is_string) && template.get("name").is_none_or(Value::is_string)
	})
}

fn to_resource(item: Value) -> Resource {
	let mut object = item.as_object().cloned().unwrap_or_default();
	let uri = object.get("uri").and_then(Value::as_str).unwrap_or("").to_owned();
	if object.get("name").is_none() {
		object.insert("name".into(), Value::String(uri));
	}
	serde_json::from_value(Value::Object(object)).unwrap_or(Resource {
		uri: String::new(),
		name: String::new(),
		title: None,
		description: None,
		mime_type: None,
		size: None,
		annotations: None,
		meta: None,
		extra: Default::default(),
	})
}

fn to_resource_template(item: Value) -> ResourceTemplate {
	let mut object = item.as_object().cloned().unwrap_or_default();
	let uri_template = object
		.get("uriTemplate")
		.and_then(Value::as_str)
		.unwrap_or("")
		.to_owned();
	if object.get("name").is_none() {
		object.insert("name".into(), Value::String(uri_template));
	}
	serde_json::from_value(Value::Object(object)).unwrap_or(ResourceTemplate {
		uri_template: String::new(),
		name: String::new(),
		title: None,
		description: None,
		mime_type: None,
		annotations: None,
		meta: None,
		extra: Default::default(),
	})
}

fn validate_read_resource_result(value: &Value) -> Result<(), McpError> {
	let Some(object) = value.as_object() else {
		return Err(invalid("Invalid MCP resources/read result".into()));
	};
	let Some(contents) = object.get("contents").and_then(Value::as_array) else {
		return Err(invalid("Invalid MCP resources/read result".into()));
	};
	for content in contents {
		let valid = content.as_object().is_some_and(|content| {
			content.get("uri").is_some_and(Value::is_string)
				&& (content.get("text").is_some_and(Value::is_string)
					|| content.get("blob").is_some_and(Value::is_string))
		});
		if !valid {
			return Err(invalid("Invalid contents in MCP resources/read result".into()));
		}
	}
	Ok(())
}

fn validate_call_tool_result(value: Value) -> Result<CallToolResult, McpError> {
	let Some(object) = value.as_object() else {
		return Err(McpError::rpc(
			JSON_RPC_ERROR_CODES.invalid_request,
			"Invalid MCP tools/call result",
		));
	};
	if object.get("content").is_some_and(|content| !content.is_array()) {
		return Err(McpError::rpc(
			JSON_RPC_ERROR_CODES.invalid_request,
			"Invalid MCP tools/call result",
		));
	}
	if object.get("content").is_none() {
		let mut object = object.clone();
		object.insert("content".into(), Value::Array(Vec::new()));
		return Ok(
			serde_json::from_value(Value::Object(object)).unwrap_or_else(|_| CallToolResult {
				content: Vec::new(),
				structured_content: None,
				is_error: None,
				meta: None,
				extra: Default::default(),
			}),
		);
	}
	Ok(serde_json::from_value(value).unwrap_or_else(|_| CallToolResult {
		content: Vec::new(),
		structured_content: None,
		is_error: None,
		meta: None,
		extra: Default::default(),
	}))
}

/// What a failed `initialize` tells about the server.
fn initialize_rejection(error: &McpError) -> Option<&'static str> {
	let code = match error {
		McpError::Rpc { code, .. } => Some(*code),
		McpError::Http { status, body, .. } if *status == 400 => json_rpc_error_in(body).map(|error| error.code),
		_ => None,
	};
	let code = match code {
		None => return None,
		Some(code) => code,
	};
	Some(if STATELESS_ERROR_CODES.contains(&code) {
		"stateless"
	} else {
		"unknown"
	})
}
