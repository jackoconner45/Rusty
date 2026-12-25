//! Port of `packages/agent/src/types.ts`: the agent loop's configuration, events, tools and hook shapes.
//!
//! TypeScript's structural callbacks become boxed futures here; each alias is the same function, with the abort
//! signal replaced by a `CancellationToken` and the promise by a `BoxFuture`.

use std::future::Future;
use std::pin::Pin;
use std::sync::Arc;

use async_trait::async_trait;
use rusty_ai::model_schema::ModelThinkingLevel;
use rusty_ai::types::{
	AssistantMessage, AssistantMessageEvent, ClientIdentity, ContentBlock, ImageContent, JsonObject, JsonValue,
	Message, Model, SimpleStreamOptions, TextContent, ToolResultMessage, TranscriptContext, Usage,
};
use rusty_ai::utils::event_stream::AssistantMessageEventStream;
use tokio_util::sync::CancellationToken;

pub type BoxFuture<T> = Pin<Box<dyn Future<Output = T> + Send>>;

/// `AgentMessage`: the LLM message union. pi allows custom messages by declaration merging; without extensions
/// there is nothing to merge in, so the union is exactly `Message`.
pub type AgentMessage = Message;

/// A single tool call content block emitted by an assistant message.
pub type AgentToolCall = rusty_ai::types::ToolCall;

/// Thinking/reasoning level for models that support it (`off` included, as `AgentState.thinkingLevel`).
pub type ThinkingLevel = ModelThinkingLevel;

/// Configuration for how tool calls from a single assistant message are executed.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum ToolExecutionMode {
	Sequential,
	#[default]
	Parallel,
}

/// Controls how many queued user messages are injected when the agent loop reaches a queue drain point.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum QueueMode {
	#[default]
	OneAtATime,
	All,
}

/// Stream function used by the agent loop. `Models.streamSimple` satisfies this shape.
pub type StreamFn = Arc<dyn StreamFnTrait>;

#[async_trait]
pub trait StreamFnTrait: Send + Sync {
	async fn stream(
		&self,
		model: Model,
		context: TranscriptContext,
		options: SimpleStreamOptions,
	) -> AssistantMessageEventStream;
}

/// Result returned from `beforeToolCall`. `block` prevents the tool from executing.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct BeforeToolCallResult {
	pub block: Option<bool>,
	pub reason: Option<String>,
	pub terminate: Option<bool>,
}

/// Partial override returned from `afterToolCall`; omitted fields keep the executed values.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct AfterToolCallResult {
	pub content: Option<Vec<ContentBlock>>,
	pub details: Option<JsonValue>,
	pub structured_content: Option<JsonValue>,
	pub is_error: Option<bool>,
	pub usage: Option<Usage>,
	pub terminate: Option<bool>,
}

/// Context passed to `beforeToolCall`.
#[derive(Clone)]
pub struct BeforeToolCallContext {
	pub assistant_message: AssistantMessage,
	pub tool_call: AgentToolCall,
	pub args: JsonValue,
	pub context: AgentContext,
}

/// Context passed to `afterToolCall`.
#[derive(Clone)]
pub struct AfterToolCallContext {
	pub assistant_message: AssistantMessage,
	pub tool_call: AgentToolCall,
	pub args: JsonValue,
	pub result: AgentToolResult,
	pub is_error: bool,
	pub context: AgentContext,
}

/// Context passed to completed-turn callbacks.
#[derive(Clone)]
pub struct AgentTurnContext {
	pub message: AssistantMessage,
	pub tool_results: Vec<ToolResultMessage>,
	pub context: AgentContext,
	pub new_messages: Vec<AgentMessage>,
}

/// Decision returned by a finished-turn hook; `None` preserves normal scheduling.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AgentTurnDecision {
	Continue,
	End,
}

/// Replacement runtime state used by the agent loop before starting another provider request.
#[derive(Clone, Default)]
pub struct AgentLoopTurnUpdate {
	pub context: Option<AgentContext>,
	pub messages: Option<Vec<AgentMessage>>,
	pub model: Option<Model>,
	pub thinking_level: Option<ThinkingLevel>,
}

/// Runtime state available immediately before a conversational provider request.
#[derive(Clone)]
pub struct PrepareRequestContext {
	pub context: AgentContext,
	pub model: Model,
	pub thinking_level: ThinkingLevel,
}

/// Replacement runtime state for the provider request being prepared.
#[derive(Clone, Default)]
pub struct AgentRequestUpdate {
	pub context: Option<AgentContext>,
	pub model: Option<Model>,
	pub thinking_level: Option<ThinkingLevel>,
}

pub type FinishTurn =
	Arc<dyn Fn(AgentTurnContext, Option<CancellationToken>) -> BoxFuture<Option<AgentTurnDecision>> + Send + Sync>;
pub type PrepareRequest = Arc<
	dyn Fn(PrepareRequestContext, Option<CancellationToken>) -> BoxFuture<Option<AgentRequestUpdate>> + Send + Sync,
>;
pub type PrepareNextTurnContext = AgentTurnContext;
pub type PrepareNextTurn = Arc<dyn Fn(PrepareNextTurnContext) -> BoxFuture<Option<AgentLoopTurnUpdate>> + Send + Sync>;
/// `AgentOptions.prepareNextTurn` legacy callback: receives only the active abort signal.
pub type LegacyPrepareNextTurn =
	Arc<dyn Fn(Option<CancellationToken>) -> BoxFuture<Option<AgentLoopTurnUpdate>> + Send + Sync>;
/// `AgentOptions.prepareNextTurnWithContext`: receives the completed turn context and active abort signal.
pub type PrepareNextTurnWithContext = Arc<
	dyn Fn(PrepareNextTurnContext, Option<CancellationToken>) -> BoxFuture<Option<AgentLoopTurnUpdate>> + Send + Sync,
>;
pub type ConvertToLlm = Arc<dyn Fn(Vec<AgentMessage>) -> BoxFuture<Vec<Message>> + Send + Sync>;
pub type TransformContext =
	Arc<dyn Fn(Vec<AgentMessage>, Option<CancellationToken>) -> BoxFuture<Vec<AgentMessage>> + Send + Sync>;
pub type GetApiKey = Arc<dyn Fn(String) -> BoxFuture<Option<String>> + Send + Sync>;
pub type BeforeToolCall = Arc<
	dyn Fn(BeforeToolCallContext, Option<CancellationToken>) -> BoxFuture<Option<BeforeToolCallResult>> + Send + Sync,
>;
pub type AfterToolCall = Arc<
	dyn Fn(AfterToolCallContext, Option<CancellationToken>) -> BoxFuture<Option<AfterToolCallResult>> + Send + Sync,
>;
pub type MissingToolError = Arc<dyn Fn(&AgentToolCall) -> Option<String> + Send + Sync>;
pub type QueueSource = Arc<dyn Fn() -> BoxFuture<Vec<AgentMessage>> + Send + Sync>;

/// Options of the loop that are not part of `SimpleStreamOptions`.
#[derive(Clone)]
pub struct AgentLoopConfig {
	pub model: Model,
	pub api_key: Option<String>,
	pub reasoning: Option<ThinkingLevel>,
	pub on_payload: Option<rusty_ai::types::OnPayloadHook>,
	pub on_response: Option<rusty_ai::types::OnResponseHook>,
	pub on_provider_stream_event: Option<rusty_ai::types::OnProviderStreamEventHook>,
	pub session_id: Option<String>,
	pub transport: Option<rusty_ai::types::Transport>,
	pub thinking_budgets: Option<rusty_ai::types::ThinkingBudgets>,
	pub max_retry_delay_ms: Option<u64>,
	pub temperature: Option<f64>,
	pub sampling_params: Option<rusty_ai::types::SamplingParams>,
	pub max_tokens: Option<f64>,
	pub cache_retention: Option<rusty_ai::model_schema::CacheRetention>,
	pub disable_continuation: Option<bool>,
	pub headers: Option<rusty_ai::types::ProviderHeaders>,
	pub metadata: Option<std::collections::BTreeMap<String, JsonValue>>,
	pub identity: Option<ClientIdentity>,
	pub deferred: Option<rusty_ai::types::DeferredRequest>,
	pub convert_to_llm: ConvertToLlm,
	pub transform_context: Option<TransformContext>,
	pub get_api_key: Option<GetApiKey>,
	pub finish_turn: Option<FinishTurn>,
	pub prepare_request: Option<PrepareRequest>,
	pub prepare_next_turn: Option<PrepareNextTurn>,
	pub get_steering_messages: Option<QueueSource>,
	pub get_follow_up_messages: Option<QueueSource>,
	pub tool_execution: ToolExecutionMode,
	pub before_tool_call: Option<BeforeToolCall>,
	pub after_tool_call: Option<AfterToolCall>,
	pub missing_tool_error: Option<MissingToolError>,
}

impl Default for AgentLoopConfig {
	fn default() -> Self {
		AgentLoopConfig {
			model: default_model(),
			api_key: None,
			reasoning: None,
			on_payload: None,
			on_response: None,
			on_provider_stream_event: None,
			session_id: None,
			transport: None,
			thinking_budgets: None,
			max_retry_delay_ms: None,
			temperature: None,
			sampling_params: None,
			max_tokens: None,
			cache_retention: None,
			disable_continuation: None,
			headers: None,
			metadata: None,
			identity: None,
			deferred: None,
			convert_to_llm: Arc::new(|messages| Box::pin(async move { default_convert_to_llm(messages) })),
			transform_context: None,
			get_api_key: None,
			finish_turn: None,
			prepare_request: None,
			prepare_next_turn: None,
			get_steering_messages: None,
			get_follow_up_messages: None,
			tool_execution: ToolExecutionMode::Parallel,
			before_tool_call: None,
			after_tool_call: None,
			missing_tool_error: None,
		}
	}
}

impl std::fmt::Debug for AgentLoopConfig {
	fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
		f.debug_struct("AgentLoopConfig")
			.field("model", &self.model)
			.field("reasoning", &self.reasoning)
			.field("tool_execution", &self.tool_execution)
			.finish_non_exhaustive()
	}
}

/// Final or partial result produced by a tool.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct AgentToolResult {
	pub content: Vec<ContentBlock>,
	pub details: Option<JsonValue>,
	pub structured_content: Option<JsonValue>,
	pub usage: Option<Usage>,
	pub is_error: Option<bool>,
	pub terminate: Option<bool>,
}

impl AgentToolResult {
	pub fn text(text: impl Into<String>) -> Self {
		Self {
			content: vec![ContentBlock::Text(TextContent {
				text: text.into(),
				text_signature: None,
			})],
			..Self::default()
		}
	}
}

/// Final outcome of a tool call after hooks ran.
#[derive(Clone, Debug)]
pub struct AgentToolCallOutcome {
	pub tool_call: AgentToolCall,
	pub result: AgentToolResult,
	pub is_error: bool,
	/// Milliseconds `execute()` took; absent when the tool did not run.
	pub duration_ms: Option<i64>,
}

/// Callback used by tools to stream partial execution updates.
pub type AgentToolUpdateCallback = Arc<dyn Fn(AgentToolResult) -> BoxFuture<()> + Send + Sync>;

/// Tool definition used by the agent runtime.
#[async_trait]
pub trait AgentTool: Send + Sync {
	fn name(&self) -> &str;
	fn label(&self) -> &str;
	fn description(&self) -> &str;
	/// JSON Schema of the tool's parameters.
	fn parameters(&self) -> &JsonValue;
	fn output_schema(&self) -> Option<&JsonValue> {
		None
	}
	/// Compatibility shim for raw tool-call arguments before schema validation.
	fn prepare_arguments(&self, args: &JsonObject) -> JsonObject {
		args.clone()
	}

	fn constrained_sampling(&self) -> Option<rusty_ai::types::ConstrainedSamplingConfig> {
		None
	}
	fn replay(&self) -> Option<ReplayPolicy> {
		None
	}
	fn execution_mode(&self) -> Option<ToolExecutionMode> {
		None
	}
	async fn execute(
		&self,
		tool_call_id: &str,
		params: JsonValue,
		signal: Option<CancellationToken>,
		on_update: AgentToolUpdateCallback,
	) -> AgentToolResult;
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ReplayPolicy {
	Never,
	Safe,
}

/// Context snapshot passed into the low-level agent loop.
#[derive(Clone, Default)]
pub struct AgentContext {
	pub messages: Vec<AgentMessage>,
	pub tools: Vec<Arc<dyn AgentTool>>,
}

impl std::fmt::Debug for AgentContext {
	fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
		f.debug_struct("AgentContext")
			.field("messages", &self.messages.len())
			.field("tools", &self.tools.len())
			.finish()
	}
}

/// Events emitted by the agent for UI updates.
///
/// The message variants carry the full `AssistantMessage` inline, as pi does; boxing them would change the shape
/// every listener matches on.
#[allow(clippy::large_enum_variant)]
#[derive(Clone, Debug)]
pub enum AgentEvent {
	AgentStart,
	AgentEnd {
		messages: Vec<AgentMessage>,
	},
	TurnStart,
	TurnEnd {
		message: AgentMessage,
		tool_results: Vec<ToolResultMessage>,
	},
	MessageStart {
		message: AgentMessage,
	},
	MessageUpdate {
		message: AgentMessage,
		assistant_message_event: AssistantMessageEvent,
	},
	MessageEnd {
		message: AgentMessage,
	},
	ToolExecutionStart {
		tool_call_id: String,
		tool_name: String,
		args: JsonValue,
	},
	ToolExecutionUpdate {
		tool_call_id: String,
		tool_name: String,
		args: JsonValue,
		partial_result: AgentToolResult,
	},
	ToolExecutionEnd {
		tool_call_id: String,
		tool_name: String,
		result: AgentToolResult,
		is_error: bool,
		duration_ms: Option<i64>,
	},
}

/// Public agent state.
#[derive(Clone)]
pub struct AgentState {
	pub system_prompt: String,
	pub model: Model,
	pub thinking_level: ThinkingLevel,
	pub tools: Vec<Arc<dyn AgentTool>>,
	pub messages: Vec<AgentMessage>,
	pub is_streaming: bool,
	pub streaming_message: Option<AgentMessage>,
	pub pending_tool_calls: std::collections::HashSet<String>,
	pub error_message: Option<String>,
}

impl Default for AgentState {
	fn default() -> Self {
		AgentState {
			system_prompt: String::new(),
			model: default_model(),
			thinking_level: ThinkingLevel::Off,
			tools: Vec::new(),
			messages: Vec::new(),
			is_streaming: false,
			streaming_message: None,
			pending_tool_calls: Default::default(),
			error_message: None,
		}
	}
}

pub fn default_model() -> Model {
	Model {
		id: "unknown".into(),
		name: "unknown".into(),
		api: "unknown".into(),
		provider: "unknown".into(),
		base_url: String::new(),
		..Model::default()
	}
}

/// The `thinkingLevel` a stream response should record for a config.
pub fn requested_thinking_level(config: &AgentLoopConfig) -> ThinkingLevel {
	config.reasoning.unwrap_or(ThinkingLevel::Off)
}

/// The `reasoning` field of stream options: `off` is unset.
pub fn reasoning_option(level: ThinkingLevel) -> Option<rusty_ai::model_schema::ThinkingLevel> {
	match level {
		ThinkingLevel::Off => None,
		ThinkingLevel::Minimal => Some(rusty_ai::model_schema::ThinkingLevel::Minimal),
		ThinkingLevel::Low => Some(rusty_ai::model_schema::ThinkingLevel::Low),
		ThinkingLevel::Medium => Some(rusty_ai::model_schema::ThinkingLevel::Medium),
		ThinkingLevel::High => Some(rusty_ai::model_schema::ThinkingLevel::High),
		ThinkingLevel::Xhigh => Some(rusty_ai::model_schema::ThinkingLevel::Xhigh),
		ThinkingLevel::Max => Some(rusty_ai::model_schema::ThinkingLevel::Max),
	}
}

/// Images accepted by `Agent::prompt`.
pub type PromptImages = Vec<ImageContent>;

/// The default `convertToLlm`: standard messages pass, anything else would be filtered out.
pub fn default_convert_to_llm(messages: Vec<AgentMessage>) -> Vec<Message> {
	messages
}

/// `String(error)` for a caught error.
pub fn error_text(error: &(dyn std::error::Error + Send + Sync)) -> String {
	error.to_string()
}

/// Helper for building a `TextContent` block.
pub fn text_content(text: impl Into<String>) -> TextContent {
	TextContent {
		text: text.into(),
		text_signature: None,
	}
}

/// Helper: a `SimpleStreamOptions` carrying the config's request options.
pub fn stream_options(config: &AgentLoopConfig, api_key: Option<String>) -> SimpleStreamOptions {
	SimpleStreamOptions {
		stream: rusty_ai::types::StreamOptions {
			api_key,
			on_payload: config.on_payload.clone(),
			on_response: config.on_response.clone(),
			on_provider_stream_event: config.on_provider_stream_event.clone(),
			temperature: config.temperature,
			sampling_params: config.sampling_params.clone(),
			max_tokens: config.max_tokens,
			transport: config.transport,
			cache_retention: config.cache_retention,
			session_id: config.session_id.clone(),
			disable_continuation: config.disable_continuation,
			headers: config.headers.clone(),
			metadata: config.metadata.clone(),
			max_retry_delay_ms: config.max_retry_delay_ms,
			..rusty_ai::types::StreamOptions::default()
		},
		reasoning: config.reasoning.and_then(reasoning_option),
		deferred: config.deferred.clone(),
		thinking_budgets: config.thinking_budgets.clone(),
		tool_choice: None,
	}
}
