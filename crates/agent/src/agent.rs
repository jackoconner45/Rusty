//! Port of `packages/agent/src/agent.ts`: the stateful wrapper around the low-level agent loop.

use std::collections::{HashMap, HashSet};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

use futures::FutureExt;
use rusty_ai::types::{ContentBlock, ImageContent, Message, Model, StopReason, TextContent, Usage};
use rusty_ai::utils::transcript::{
	create_initial_system_message, get_current_system_message, get_current_system_prompt,
};
use tokio_util::sync::CancellationToken;

use crate::agent_loop::{AgentEventSink, now_ms, run_agent_loop, run_agent_loop_continue, to_declaration};
use crate::stream_fn::get_default_stream_fn;
use crate::types::*;

#[derive(Clone, Debug, thiserror::Error)]
pub enum AgentError {
	#[error("{0}")]
	Message(String),
}

fn error(message: impl Into<String>) -> AgentError {
	AgentError::Message(message.into())
}

/// Initial state for [`Agent`].
#[derive(Clone, Default)]
pub struct AgentInitialState {
	pub system_prompt: Option<String>,
	pub model: Option<Model>,
	pub thinking_level: Option<ThinkingLevel>,
	pub tools: Vec<Arc<dyn AgentTool>>,
	pub messages: Vec<AgentMessage>,
}

/// Options for constructing an [`Agent`].
#[derive(Clone, Default)]
pub struct AgentOptions {
	pub initial_state: Option<AgentInitialState>,
	pub convert_to_llm: Option<ConvertToLlm>,
	pub transform_context: Option<TransformContext>,
	pub stream_fn: Option<StreamFn>,
	pub get_api_key: Option<GetApiKey>,
	pub on_payload: Option<rusty_ai::types::OnPayloadHook>,
	pub on_response: Option<rusty_ai::types::OnResponseHook>,
	pub on_provider_stream_event: Option<rusty_ai::types::OnProviderStreamEventHook>,
	pub before_tool_call: Option<BeforeToolCall>,
	pub after_tool_call: Option<AfterToolCall>,
	pub missing_tool_error: Option<MissingToolError>,
	pub finish_turn: Option<FinishTurn>,
	pub prepare_request: Option<PrepareRequest>,
	pub prepare_next_turn: Option<LegacyPrepareNextTurn>,
	pub prepare_next_turn_with_context: Option<PrepareNextTurnWithContext>,
	pub steering_mode: QueueMode,
	pub follow_up_mode: QueueMode,
	pub session_id: Option<String>,
	pub thinking_budgets: Option<rusty_ai::types::ThinkingBudgets>,
	pub transport: Option<rusty_ai::types::Transport>,
	pub max_retry_delay_ms: Option<u64>,
	pub tool_execution: ToolExecutionMode,
	pub identity: Option<rusty_ai::types::ClientIdentity>,
}

pub(crate) struct PendingMessageQueue {
	messages: Vec<AgentMessage>,
	mode: QueueMode,
}

impl PendingMessageQueue {
	fn new(mode: QueueMode) -> Self {
		Self {
			messages: Vec::new(),
			mode,
		}
	}

	fn enqueue(&mut self, message: AgentMessage) {
		self.messages.push(message);
	}

	fn has_items(&self) -> bool {
		!self.messages.is_empty()
	}

	fn peek(&self) -> Vec<AgentMessage> {
		match self.mode {
			QueueMode::All => self.messages.clone(),
			QueueMode::OneAtATime => self.messages.iter().take(1).cloned().collect(),
		}
	}

	fn drain(&mut self) -> Vec<AgentMessage> {
		let drained = self.peek();
		self.messages.drain(..drained.len());
		drained
	}

	fn clear(&mut self) {
		self.messages.clear();
	}
}

type Listener = Arc<dyn Fn(AgentEvent, CancellationToken) -> BoxFuture<()> + Send + Sync>;

struct ActiveRun {
	cancel: CancellationToken,
	idle: Arc<tokio::sync::watch::Sender<bool>>,
}

/// Stateful wrapper around the low-level agent loop.
///
/// `Agent` owns the current transcript, emits lifecycle events, executes tools, and exposes queueing APIs for
/// steering and follow-up messages.
#[derive(Clone)]
pub struct Agent {
	inner: Arc<AgentInner>,
}

pub(crate) struct AgentInner {
	state: Mutex<AgentState>,
	listeners: Mutex<HashMap<u64, Listener>>,
	next_listener_id: AtomicU64,
	steering: Mutex<PendingMessageQueue>,
	follow_up: Mutex<PendingMessageQueue>,
	active: Mutex<Option<ActiveRun>>,
	running: AtomicBool,
	convert_to_llm: ConvertToLlm,
	transform_context: Option<TransformContext>,
	stream_fn: StreamFn,
	get_api_key: Option<GetApiKey>,
	on_payload: Option<rusty_ai::types::OnPayloadHook>,
	on_response: Option<rusty_ai::types::OnResponseHook>,
	on_provider_stream_event: Option<rusty_ai::types::OnProviderStreamEventHook>,
	before_tool_call: Option<BeforeToolCall>,
	after_tool_call: Option<AfterToolCall>,
	missing_tool_error: Option<MissingToolError>,
	finish_turn: Option<FinishTurn>,
	prepare_request: Mutex<Option<PrepareRequest>>,
	prepare_next_turn: Option<LegacyPrepareNextTurn>,
	prepare_next_turn_with_context: Option<PrepareNextTurnWithContext>,
	session_id: Mutex<Option<String>>,
	thinking_budgets: Option<rusty_ai::types::ThinkingBudgets>,
	transport: Option<rusty_ai::types::Transport>,
	max_retry_delay_ms: Option<u64>,
	tool_execution: ToolExecutionMode,
	identity: Mutex<Option<rusty_ai::types::ClientIdentity>>,
}

impl Agent {
	pub fn new(options: AgentOptions) -> Self {
		Agent {
			inner: Arc::new(AgentInner::new(options)),
		}
	}

	/// Subscribe to agent lifecycle events. Listener futures are awaited in subscription order.
	pub fn subscribe(&self, listener: Listener) -> u64 {
		self.inner.subscribe(listener)
	}

	pub fn unsubscribe(&self, id: u64) {
		self.inner.unsubscribe(id);
	}

	/// The current agent state (a snapshot; assigning copies).
	pub fn state(&self) -> AgentState {
		let mut state = self.inner.state();
		state.system_prompt = get_current_system_prompt(&state.messages);
		state
	}

	pub fn session_id(&self) -> Option<String> {
		self.inner.session_id.lock().expect("session id").clone()
	}

	pub fn set_session_id(&self, session_id: Option<String>) {
		*self.inner.session_id.lock().expect("session id") = session_id;
	}

	pub fn identity(&self) -> Option<rusty_ai::types::ClientIdentity> {
		self.inner.identity.lock().expect("identity").clone()
	}

	pub fn set_identity(&self, identity: Option<rusty_ai::types::ClientIdentity>) {
		*self.inner.identity.lock().expect("identity") = identity;
	}

	pub fn set_model(&self, model: Model) {
		self.inner.state.lock().expect("state").model = model;
	}

	pub fn set_thinking_level(&self, level: ThinkingLevel) {
		self.inner.state.lock().expect("state").thinking_level = level;
	}

	pub fn set_tools(&self, tools: Vec<Arc<dyn AgentTool>>) {
		self.inner.state.lock().expect("state").tools = tools;
	}

	pub fn set_messages(&self, messages: Vec<AgentMessage>) {
		self.inner.state.lock().expect("state").messages = messages;
	}

	pub fn set_prepare_request(&self, prepare_request: Option<PrepareRequest>) {
		*self.inner.prepare_request.lock().expect("prepare request") = prepare_request;
	}

	pub fn prepare_request(&self) -> Option<PrepareRequest> {
		self.inner.prepare_request.lock().expect("prepare request").clone()
	}

	pub fn steering_mode(&self) -> QueueMode {
		self.inner.steering.lock().expect("steering").mode
	}

	pub fn set_steering_mode(&self, mode: QueueMode) {
		self.inner.steering.lock().expect("steering").mode = mode;
	}

	pub fn follow_up_mode(&self) -> QueueMode {
		self.inner.follow_up.lock().expect("follow up").mode
	}

	pub fn set_follow_up_mode(&self, mode: QueueMode) {
		self.inner.follow_up.lock().expect("follow up").mode = mode;
	}

	/// Queue a message to be injected after the current assistant turn finishes.
	pub fn steer(&self, message: AgentMessage) {
		self.inner.steering.lock().expect("steering").enqueue(message);
	}

	/// Queue a message to run only after the agent would otherwise stop.
	pub fn follow_up(&self, message: AgentMessage) {
		self.inner.follow_up.lock().expect("follow up").enqueue(message);
	}

	pub fn clear_steering_queue(&self) {
		self.inner.steering.lock().expect("steering").clear();
	}

	pub fn clear_follow_up_queue(&self) {
		self.inner.follow_up.lock().expect("follow up").clear();
	}

	pub fn clear_all_queues(&self) {
		self.inner.clear_steering_queue();
		self.inner.clear_follow_up_queue();
	}

	pub fn has_queued_messages(&self) -> bool {
		self.inner.steering.lock().expect("steering").has_items()
			|| self.inner.follow_up.lock().expect("follow up").has_items()
	}

	/// Preview the messages selected for the next turn without consuming them.
	pub fn peek_queued_messages(&self) -> Vec<AgentMessage> {
		let steering = self.inner.steering.lock().expect("steering").peek();
		if steering.is_empty() {
			self.inner.follow_up.lock().expect("follow up").peek()
		} else {
			steering
		}
	}

	/// The active abort signal for the current run, if any.
	pub fn signal(&self) -> Option<CancellationToken> {
		self.inner.signal()
	}

	/// Abort the current run, if one is active.
	pub fn abort(&self) {
		self.inner.abort();
	}

	/// Wait until the current run and all awaited event listeners have finished.
	pub async fn wait_for_idle(&self) {
		self.inner.wait_for_idle().await;
	}

	/// Clear conversation state and queues while retaining the replayed prompt/tool baseline.
	pub fn reset(&self) -> Result<(), AgentError> {
		self.inner.reset()
	}

	/// Start a new prompt from text, optionally with images.
	pub async fn prompt_text(&self, text: &str, images: Vec<ImageContent>) -> Result<(), AgentError> {
		let mut content = vec![ContentBlock::Text(TextContent {
			text: text.to_owned(),
			text_signature: None,
		})];
		content.extend(images.into_iter().map(ContentBlock::Image));
		let message = Message::User(rusty_ai::types::UserMessage {
			role: "user".into(),
			content: rusty_ai::types::MessageContent::Blocks(content),
			timestamp: now_ms(),
		});
		self.prompt_messages(vec![message]).await
	}

	/// Start a new prompt from one message.
	pub async fn prompt_message(&self, message: AgentMessage) -> Result<(), AgentError> {
		self.prompt_messages(vec![message]).await
	}

	/// Start a new prompt from a batch of messages.
	pub async fn prompt_messages(&self, messages: Vec<AgentMessage>) -> Result<(), AgentError> {
		self.inner.prompt_messages(messages).await
	}

	/// Continue from the current transcript.
	pub async fn continue_(&self) -> Result<(), AgentError> {
		self.inner.continue_().await
	}
}

impl AgentInner {
	fn new(options: AgentOptions) -> Self {
		let mut state = create_mutable_state(options.initial_state.as_ref());
		state.model = options
			.initial_state
			.as_ref()
			.and_then(|initial| initial.model.clone())
			.unwrap_or_else(default_model);
		AgentInner {
			state: Mutex::new(state),
			listeners: Mutex::new(HashMap::new()),
			next_listener_id: AtomicU64::new(1),
			steering: Mutex::new(PendingMessageQueue::new(options.steering_mode)),
			follow_up: Mutex::new(PendingMessageQueue::new(options.follow_up_mode)),
			active: Mutex::new(None),
			running: AtomicBool::new(false),
			convert_to_llm: options
				.convert_to_llm
				.unwrap_or_else(|| Arc::new(|messages| Box::pin(async move { default_convert_to_llm(messages) }))),
			transform_context: options.transform_context,
			stream_fn: options.stream_fn.unwrap_or_else(get_default_stream_fn),
			get_api_key: options.get_api_key,
			on_payload: options.on_payload,
			on_response: options.on_response,
			on_provider_stream_event: options.on_provider_stream_event,
			before_tool_call: options.before_tool_call,
			after_tool_call: options.after_tool_call,
			missing_tool_error: options.missing_tool_error,
			finish_turn: options.finish_turn,
			prepare_request: Mutex::new(options.prepare_request),
			prepare_next_turn: options.prepare_next_turn,
			prepare_next_turn_with_context: options.prepare_next_turn_with_context,
			session_id: Mutex::new(options.session_id),
			thinking_budgets: options.thinking_budgets,
			transport: options.transport,
			max_retry_delay_ms: options.max_retry_delay_ms,
			tool_execution: options.tool_execution,
			identity: Mutex::new(options.identity),
		}
	}

	fn subscribe(&self, listener: Listener) -> u64 {
		let id = self.next_listener_id.fetch_add(1, Ordering::SeqCst);
		self.listeners.lock().expect("listeners").insert(id, listener);
		id
	}

	fn unsubscribe(&self, id: u64) {
		self.listeners.lock().expect("listeners").remove(&id);
	}

	fn state(&self) -> AgentState {
		self.state.lock().expect("state").clone()
	}

	fn clear_steering_queue(&self) {
		self.steering.lock().expect("steering").clear();
	}

	fn clear_follow_up_queue(&self) {
		self.follow_up.lock().expect("follow up").clear();
	}

	fn signal(&self) -> Option<CancellationToken> {
		self.active
			.lock()
			.expect("active run")
			.as_ref()
			.map(|run| run.cancel.clone())
	}

	fn abort(&self) {
		if let Some(run) = self.active.lock().expect("active run").as_ref() {
			run.cancel.cancel();
		}
	}

	async fn wait_for_idle(&self) {
		let mut receiver = {
			let active = self.active.lock().expect("active run");
			let Some(run) = active.as_ref() else {
				return;
			};
			run.idle.subscribe()
		};
		let _ = receiver.wait_for(|done| *done).await;
	}

	fn reset(&self) -> Result<(), AgentError> {
		if self.running.load(Ordering::SeqCst) {
			return Err(error(
				"Agent is already processing. Wait for completion before resetting.",
			));
		}
		let baseline = {
			let state = self.state.lock().expect("state");
			get_current_system_message(&state.messages)
		};
		{
			let mut state = self.state.lock().expect("state");
			state.messages = baseline
				.map(|message| vec![Message::System(message)])
				.unwrap_or_default();
			state.is_streaming = false;
			state.streaming_message = None;
			state.pending_tool_calls = HashSet::new();
			state.error_message = None;
		}
		self.clear_follow_up_queue();
		self.clear_steering_queue();
		Ok(())
	}

	async fn prompt_messages(self: &Arc<Self>, messages: Vec<AgentMessage>) -> Result<(), AgentError> {
		if self.running.load(Ordering::SeqCst) {
			return Err(error(
				"Agent is already processing a prompt. Use steer() or followUp() to queue messages, or wait for completion.",
			));
		}
		self.run_prompt_messages(messages, false).await
	}

	async fn continue_(self: &Arc<Self>) -> Result<(), AgentError> {
		if self.running.load(Ordering::SeqCst) {
			return Err(error(
				"Agent is already processing. Wait for completion before continuing.",
			));
		}
		let (last_message, all_system) = {
			let state = self.state.lock().expect("state");
			(
				state.messages.last().cloned(),
				state.messages.iter().all(|m| matches!(m, Message::System(_))),
			)
		};
		let Some(last_message) = last_message else {
			return Err(error("No messages to continue from"));
		};
		if all_system {
			return Err(error("No messages to continue from"));
		}
		if matches!(last_message, Message::Assistant(_)) {
			let queued_steering = self.steering.lock().expect("steering").drain();
			if !queued_steering.is_empty() {
				return self.run_prompt_messages(queued_steering, true).await;
			}
			let queued_follow_ups = self.follow_up.lock().expect("follow up").drain();
			if !queued_follow_ups.is_empty() {
				return self.run_prompt_messages(queued_follow_ups, false).await;
			}
			return Err(error("Cannot continue from message role: assistant"));
		}
		self.run_continuation().await
	}

	async fn run_prompt_messages(
		self: &Arc<Self>,
		messages: Vec<AgentMessage>,
		skip_initial_steering_poll: bool,
	) -> Result<(), AgentError> {
		let inner = self.clone();
		self.run_with_lifecycle(move |signal| {
			let inner = inner.clone();
			Box::pin(async move {
				let context = inner.context_snapshot();
				let config = inner.loop_config(skip_initial_steering_poll);
				run_agent_loop(
					messages,
					context,
					config,
					inner.event_sink(),
					Some(signal),
					Some(inner.stream_fn.clone()),
				)
				.await;
			})
		})
		.await
	}

	async fn run_continuation(self: &Arc<Self>) -> Result<(), AgentError> {
		let inner = self.clone();
		self.run_with_lifecycle(move |signal| {
			let inner = inner.clone();
			Box::pin(async move {
				let context = inner.context_snapshot();
				let config = inner.loop_config(false);
				run_agent_loop_continue(
					context,
					config,
					inner.event_sink(),
					Some(signal),
					Some(inner.stream_fn.clone()),
				)
				.await;
			})
		})
		.await
	}

	fn context_snapshot(&self) -> AgentContext {
		let state = self.state.lock().expect("state");
		AgentContext {
			messages: state.messages.clone(),
			tools: state.tools.clone(),
		}
	}

	fn event_sink(self: &Arc<Self>) -> AgentEventSink {
		let inner = self.clone();
		Arc::new(move |event| {
			let inner = inner.clone();
			Box::pin(async move {
				inner.process_event(event).await;
			})
		})
	}

	async fn run_with_lifecycle<F>(self: &Arc<Self>, executor: F) -> Result<(), AgentError>
	where
		F: FnOnce(CancellationToken) -> BoxFuture<()> + Send + 'static,
	{
		if self.running.swap(true, Ordering::SeqCst) {
			return Err(error("Agent is already processing."));
		}
		let cancel = CancellationToken::new();
		let (idle_tx, _idle_rx) = tokio::sync::watch::channel(false);
		let idle = Arc::new(idle_tx);
		*self.active.lock().expect("active run") = Some(ActiveRun {
			cancel: cancel.clone(),
			idle: idle.clone(),
		});
		{
			let mut state = self.state.lock().expect("state");
			state.is_streaming = true;
			state.streaming_message = None;
			state.error_message = None;
		}

		let outcome = std::panic::AssertUnwindSafe(executor(cancel.clone()))
			.catch_unwind()
			.await;
		if let Err(panic) = outcome {
			let message = panic
				.downcast_ref::<&str>()
				.map(|value| (*value).to_owned())
				.or_else(|| panic.downcast_ref::<String>().cloned())
				.unwrap_or_else(|| "Agent run panicked".into());
			self.handle_run_failure(&message, cancel.is_cancelled()).await;
		}
		self.finish_run(idle);
		Ok(())
	}

	async fn handle_run_failure(self: &Arc<Self>, message: &str, aborted: bool) {
		let model = {
			let state = self.state.lock().expect("state");
			state.model.clone()
		};
		let failure_message = Message::Assistant(rusty_ai::types::AssistantMessage {
			content: vec![ContentBlock::Text(TextContent {
				text: String::new(),
				text_signature: None,
			})],
			api: model.api.clone(),
			provider: model.provider.clone(),
			model: model.id.clone(),
			usage: Usage::zero(),
			stop_reason: if aborted {
				StopReason::Aborted
			} else {
				StopReason::Error
			},
			error_message: Some(message.to_owned()),
			timestamp: now_ms(),
			..rusty_ai::types::AssistantMessage::default()
		});
		let sink = self.event_sink();
		sink(AgentEvent::MessageStart {
			message: failure_message.clone(),
		})
		.await;
		sink(AgentEvent::MessageEnd {
			message: failure_message.clone(),
		})
		.await;
		sink(AgentEvent::TurnEnd {
			message: failure_message.clone(),
			tool_results: Vec::new(),
		})
		.await;
		sink(AgentEvent::AgentEnd {
			messages: vec![failure_message],
		})
		.await;
	}

	fn finish_run(&self, idle: Arc<tokio::sync::watch::Sender<bool>>) {
		{
			let mut state = self.state.lock().expect("state");
			state.is_streaming = false;
			state.streaming_message = None;
			state.pending_tool_calls = HashSet::new();
		}
		*self.active.lock().expect("active run") = None;
		self.running.store(false, Ordering::SeqCst);
		idle.send_replace(true);
	}

	fn loop_config(self: &Arc<Self>, skip_initial_steering_poll: bool) -> AgentLoopConfig {
		let skip_initial = Arc::new(AtomicBool::new(skip_initial_steering_poll));
		let steering_owner = self.clone();
		let follow_up_owner = self.clone();
		let (model, thinking_level) = {
			let state = self.state.lock().expect("state");
			(state.model.clone(), state.thinking_level)
		};
		let prepare_next_turn = if self.prepare_next_turn_with_context.is_some() || self.prepare_next_turn.is_some() {
			let owner = self.clone();
			Some(Arc::new(move |context: PrepareNextTurnContext| {
				let owner = owner.clone();
				Box::pin(async move {
					let signal = owner.signal();
					if let Some(with_context) = owner.prepare_next_turn_with_context.clone() {
						return with_context(context, signal).await;
					}
					if let Some(legacy) = owner.prepare_next_turn.clone() {
						return legacy(signal).await;
					}
					None
				}) as BoxFuture<Option<AgentLoopTurnUpdate>>
			}) as PrepareNextTurn)
		} else {
			None
		};
		AgentLoopConfig {
			model,
			reasoning: (thinking_level != ThinkingLevel::Off).then_some(thinking_level),
			session_id: self.session_id.lock().expect("session id").clone(),
			on_payload: self.on_payload.clone(),
			on_response: self.on_response.clone(),
			on_provider_stream_event: self.on_provider_stream_event.clone(),
			transport: self.transport,
			thinking_budgets: self.thinking_budgets.clone(),
			max_retry_delay_ms: self.max_retry_delay_ms,
			identity: self.identity.lock().expect("identity").clone(),
			tool_execution: self.tool_execution,
			before_tool_call: self.before_tool_call.clone(),
			after_tool_call: self.after_tool_call.clone(),
			missing_tool_error: self.missing_tool_error.clone(),
			finish_turn: self.finish_turn.clone(),
			prepare_request: self.prepare_request.lock().expect("prepare request").clone(),
			prepare_next_turn,
			convert_to_llm: self.convert_to_llm.clone(),
			transform_context: self.transform_context.clone(),
			get_api_key: self.get_api_key.clone(),
			get_steering_messages: Some(Arc::new(move || {
				let owner = steering_owner.clone();
				let skip_initial = skip_initial.clone();
				Box::pin(async move {
					if skip_initial.swap(false, Ordering::SeqCst) {
						return Vec::new();
					}
					owner.steering.lock().expect("steering").drain()
				})
			})),
			get_follow_up_messages: Some(Arc::new(move || {
				let owner = follow_up_owner.clone();
				Box::pin(async move { owner.follow_up.lock().expect("follow up").drain() })
			})),
			..AgentLoopConfig::default()
		}
	}

	async fn process_event(self: &Arc<Self>, event: AgentEvent) {
		{
			let mut state = self.state.lock().expect("state");
			match &event {
				AgentEvent::MessageStart { message } | AgentEvent::MessageUpdate { message, .. } => {
					state.streaming_message = Some(message.clone());
				}
				AgentEvent::MessageEnd { message } => {
					state.streaming_message = None;
					state.messages.push(message.clone());
				}
				AgentEvent::ToolExecutionStart { tool_call_id, .. } => {
					let mut pending = state.pending_tool_calls.clone();
					pending.insert(tool_call_id.clone());
					state.pending_tool_calls = pending;
				}
				AgentEvent::ToolExecutionEnd { tool_call_id, .. } => {
					let mut pending = state.pending_tool_calls.clone();
					pending.remove(tool_call_id);
					state.pending_tool_calls = pending;
				}
				AgentEvent::TurnEnd { message, .. } => {
					if let Message::Assistant(assistant) = message
						&& let Some(error_message) = &assistant.error_message
					{
						state.error_message = Some(error_message.clone());
					}
				}
				AgentEvent::AgentEnd { .. } => {
					state.streaming_message = None;
				}
				_ => {}
			}
		}

		let Some(signal) = self.signal() else {
			panic!("Agent listener invoked outside active run");
		};
		let snapshot: Vec<Listener> = {
			let listeners = self.listeners.lock().expect("listeners");
			let mut vector: Vec<(u64, Listener)> =
				listeners.iter().map(|(id, listener)| (*id, listener.clone())).collect();
			vector.sort_by_key(|(id, _)| *id);
			vector.into_iter().map(|(_, listener)| listener).collect()
		};
		for listener in snapshot {
			listener(event.clone(), signal.clone()).await;
		}
	}
}

fn create_mutable_state(initial: Option<&AgentInitialState>) -> AgentState {
	let tools = initial.map(|state| state.tools.clone()).unwrap_or_default();
	let mut messages = initial.map(|state| state.messages.clone()).unwrap_or_default();
	let declarations: Vec<rusty_ai::types::Tool> = tools.iter().map(to_declaration).collect();
	let initial_message = create_initial_system_message(
		initial.and_then(|state| state.system_prompt.as_deref()),
		Some(&declarations),
	);
	if !matches!(messages.first(), Some(Message::System(_)))
		&& let Some(message) = initial_message
	{
		messages.insert(0, Message::System(message));
	}
	AgentState {
		system_prompt: get_current_system_prompt(&messages),
		model: default_model(),
		thinking_level: initial
			.and_then(|state| state.thinking_level)
			.unwrap_or(ThinkingLevel::Off),
		tools,
		messages,
		is_streaming: false,
		streaming_message: None,
		pending_tool_calls: HashSet::new(),
		error_message: None,
	}
}
