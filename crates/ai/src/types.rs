//! Port of `packages/ai/src/types.ts`: messages, content, usage, models, and stream events.
//!
//! Wire formats are frozen: every struct serializes with `camelCase` field names and enums use
//! explicit tags that match the reference JSON byte for byte.

use std::collections::BTreeMap;
use std::fmt;
use std::pin::Pin;
use std::sync::Arc;

use futures::Stream;
use futures::future::BoxFuture;
use indexmap::IndexMap;
use rusty_telemetry::TelemetryContext;

use serde::{Deserialize, Serialize};

use crate::model_schema::{
	CacheRetention, ModelCompat, ModelCost, ModelInputLimits, ModelInputModality, ModelPromptCache, ModelThinkingLevel,
	ThinkingLevel, ThinkingLevelMap,
};

pub type JsonValue = serde_json::Value;
/// Arbitrary JSON object; tool arguments and tool schemas are inherently schemaless JSON.
pub type JsonObject = serde_json::Map<String, JsonValue>;

pub type Api = String;
pub type ProviderId = String;

pub const KNOWN_APIS: &[&str] = &[
	"openai-completions",
	"mistral-conversations",
	"openai-responses",
	"azure-openai-responses",
	"openai-codex-responses",
	"anthropic-messages",
	"bedrock-converse-stream",
	"google-generative-ai",
	"google-vertex",
	"google-interactions",
	"pi-messages",
];

pub const KNOWN_PROVIDERS: &[&str] = &[
	"amazon-bedrock",
	"ant-ling",
	"anthropic",
	"google",
	"google-ai-ultra",
	"google-vertex",
	"openai",
	"azure",
	"openai-codex",
	"radius",
	"typesafe",
	"nvidia",
	"deepseek",
	"github-copilot",
	"xai",
	"groq",
	"cerebras",
	"openrouter",
	"vercel-ai-gateway",
	"zai",
	"zai-coding-cn",
	"mistral",
	"minimax",
	"minimax-cn",
	"moonshotai",
	"moonshotai-cn",
	"huggingface",
	"fireworks",
	"together",
	"baseten",
	"opencode",
	"opencode-go",
	"kimi-coding",
	"meta",
	"cloudflare-workers-ai",
	"cloudflare-ai-gateway",
	"qwen-token-plan",
	"qwen-token-plan-cn",
	"qwen-token-plan-individual",
	"qwen-token-plan-individual-cn",
	"xiaomi",
	"xiaomi-token-plan-cn",
	"xiaomi-token-plan-ams",
	"xiaomi-token-plan-sgp",
];

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum StopReason {
	#[default]
	Pending,
	Stop,
	Length,
	ToolUse,
	Error,
	Aborted,
	Deferred,
}

/// Assistant content blocks, tagged by `type` on the wire.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "camelCase")]
pub enum ContentBlock {
	Text(TextContent),
	Thinking(ThinkingContent),
	Image(ImageContent),
	ToolCall(ToolCall),
}

impl ContentBlock {
	pub fn text(text: impl Into<String>) -> Self {
		ContentBlock::Text(TextContent {
			text: text.into(),
			text_signature: None,
		})
	}

	pub fn as_text(&self) -> Option<&TextContent> {
		match self {
			ContentBlock::Text(value) => Some(value),
			_ => None,
		}
	}

	pub fn as_thinking(&self) -> Option<&ThinkingContent> {
		match self {
			ContentBlock::Thinking(value) => Some(value),
			_ => None,
		}
	}

	pub fn as_tool_call(&self) -> Option<&ToolCall> {
		match self {
			ContentBlock::ToolCall(value) => Some(value),
			_ => None,
		}
	}
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TextContent {
	pub text: String,
	#[serde(default, skip_serializing_if = "Option::is_none")]
	pub text_signature: Option<String>,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ThinkingContent {
	pub thinking: String,
	#[serde(default, skip_serializing_if = "Option::is_none")]
	pub thinking_signature: Option<String>,
	#[serde(default, skip_serializing_if = "Option::is_none")]
	pub redacted: Option<bool>,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ImageContent {
	/// Base64-encoded image data.
	pub data: String,
	pub mime_type: String,
}

#[derive(Clone, Debug, Default, PartialEq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ToolCall {
	pub id: String,
	pub name: String,
	#[serde(default)]
	pub arguments: JsonObject,
	#[serde(default, skip_serializing_if = "Option::is_none")]
	pub thought_signature: Option<String>,
	#[serde(default, skip_serializing_if = "Option::is_none")]
	pub namespace: Option<String>,
	#[serde(default, skip_serializing_if = "Option::is_none")]
	pub arguments_error: Option<String>,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct UsageCost {
	#[serde(with = "crate::utils::js_number")]
	pub input: f64,
	#[serde(with = "crate::utils::js_number")]
	pub output: f64,
	#[serde(with = "crate::utils::js_number")]
	pub cache_read: f64,
	#[serde(with = "crate::utils::js_number")]
	pub cache_write: f64,
	#[serde(with = "crate::utils::js_number")]
	pub total: f64,
	#[serde(default, skip_serializing_if = "Option::is_none")]
	pub total_from_provider: Option<bool>,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Usage {
	#[serde(with = "crate::utils::js_number")]
	pub input: f64,
	#[serde(with = "crate::utils::js_number")]
	pub output: f64,
	#[serde(with = "crate::utils::js_number")]
	pub cache_read: f64,
	#[serde(with = "crate::utils::js_number")]
	pub cache_write: f64,
	#[serde(default, skip_serializing_if = "Option::is_none")]
	#[serde(with = "crate::utils::js_number::opt")]
	pub cache_write1h: Option<f64>,
	#[serde(default, skip_serializing_if = "Option::is_none")]
	#[serde(with = "crate::utils::js_number::opt")]
	pub reasoning: Option<f64>,
	#[serde(default, skip_serializing_if = "Option::is_none")]
	#[serde(with = "crate::utils::js_number::opt")]
	pub image_output: Option<f64>,
	#[serde(with = "crate::utils::js_number")]
	pub total_tokens: f64,
	pub cost: UsageCost,
}

impl Usage {
	pub fn zero() -> Self {
		Self {
			input: 0.0,
			output: 0.0,
			cache_read: 0.0,
			cache_write: 0.0,
			cache_write1h: None,
			reasoning: None,
			image_output: None,
			total_tokens: 0.0,
			cost: UsageCost::default(),
		}
	}
}

/// Message content: either a plain string or typed blocks.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum MessageContent {
	Text(String),
	Blocks(Vec<ContentBlock>),
}

impl Default for MessageContent {
	fn default() -> Self {
		MessageContent::Blocks(Vec::new())
	}
}

impl MessageContent {
	pub fn as_str(&self) -> Option<&str> {
		match self {
			MessageContent::Text(text) => Some(text),
			MessageContent::Blocks(_) => None,
		}
	}

	pub fn blocks(&self) -> &[ContentBlock] {
		match self {
			MessageContent::Text(_) => &[],
			MessageContent::Blocks(blocks) => blocks,
		}
	}
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SystemMessage {
	#[serde(default = "role_system")]
	pub role: String,
	#[serde(default)]
	pub content: MessageContent,
	#[serde(default, skip_serializing_if = "Option::is_none")]
	pub sections: Option<IndexMap<String, Option<String>>>,
	#[serde(default, skip_serializing_if = "Option::is_none")]
	pub tools_added: Option<Vec<Tool>>,
	#[serde(default, skip_serializing_if = "Option::is_none")]
	pub tools_removed: Option<Vec<ToolReference>>,
	#[serde(default)]
	pub timestamp: i64,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct UserMessage {
	#[serde(default = "role_user")]
	pub role: String,
	#[serde(default)]
	pub content: MessageContent,
	#[serde(default)]
	pub timestamp: i64,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AssistantMessage {
	#[serde(default = "role_assistant")]
	pub role: String,
	#[serde(default)]
	pub content: Vec<ContentBlock>,
	pub api: Api,
	pub provider: ProviderId,
	pub model: String,
	#[serde(default, skip_serializing_if = "Option::is_none")]
	pub response_model: Option<String>,
	#[serde(default, skip_serializing_if = "Option::is_none")]
	pub provider_thinking_level: Option<String>,
	#[serde(default, skip_serializing_if = "Option::is_none")]
	pub thinking_level: Option<ModelThinkingLevel>,
	#[serde(default, skip_serializing_if = "Option::is_none")]
	pub diagnostics: Option<Vec<AssistantMessageDiagnostic>>,
	#[serde(default)]
	pub usage: Usage,
	pub stop_reason: StopReason,
	#[serde(default, skip_serializing_if = "Option::is_none")]
	pub deferred: Option<DeferredHandle>,
	#[serde(default, skip_serializing_if = "Option::is_none")]
	pub error_message: Option<String>,
	#[serde(default, skip_serializing_if = "Option::is_none")]
	pub response_id: Option<String>,
	#[serde(default, skip_serializing_if = "Option::is_none")]
	pub raw_stop_reason: Option<String>,
	#[serde(default, skip_serializing_if = "Option::is_none")]
	pub end_turn: Option<bool>,
	#[serde(default)]
	pub timestamp: i64,
	#[serde(default, skip_serializing_if = "Option::is_none")]
	pub duration_ms: Option<i64>,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DiagnosticErrorInfo {
	#[serde(default, skip_serializing_if = "Option::is_none")]
	pub name: Option<String>,
	pub message: String,
	#[serde(default, skip_serializing_if = "Option::is_none")]
	pub stack: Option<String>,
	#[serde(default, skip_serializing_if = "Option::is_none")]
	pub code: Option<JsonValue>,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AssistantMessageDiagnostic {
	#[serde(rename = "type")]
	pub diagnostic_type: String,
	pub timestamp: i64,
	#[serde(default, skip_serializing_if = "Option::is_none")]
	pub error: Option<DiagnosticErrorInfo>,
	#[serde(default, skip_serializing_if = "Option::is_none")]
	pub details: Option<JsonObject>,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DeferredHandle {
	pub provider: String,
	pub model_id: String,
	pub api: String,
	pub id: String,
	#[serde(default, skip_serializing_if = "Option::is_none")]
	#[serde(with = "crate::utils::js_number::opt")]
	pub expires_at: Option<f64>,
	#[serde(default, skip_serializing_if = "Option::is_none")]
	#[serde(with = "crate::utils::js_number::opt")]
	pub poll_after_ms: Option<f64>,
	#[serde(default, skip_serializing_if = "Option::is_none")]
	pub data: Option<JsonValue>,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct NestedToolCallRecord {
	pub id: String,
	pub name: String,
	#[serde(default, skip_serializing_if = "Option::is_none")]
	pub arguments: Option<JsonObject>,
	#[serde(default, skip_serializing_if = "Option::is_none")]
	pub arguments_bytes: Option<u64>,
	pub status: String,
	#[serde(default, skip_serializing_if = "Option::is_none")]
	pub duration_ms: Option<f64>,
	#[serde(default, skip_serializing_if = "Option::is_none")]
	pub error: Option<String>,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct NestedToolCalls {
	pub calls: Vec<NestedToolCallRecord>,
	pub complete: bool,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ToolResultMessage {
	#[serde(default = "role_tool_result")]
	pub role: String,
	pub tool_call_id: String,
	pub tool_name: String,
	#[serde(default)]
	pub content: Vec<ContentBlock>,
	#[serde(default, skip_serializing_if = "Option::is_none")]
	pub details: Option<JsonValue>,
	#[serde(default, skip_serializing_if = "Option::is_none")]
	pub usage: Option<Usage>,
	#[serde(default, skip_serializing_if = "Option::is_none")]
	pub nested_calls: Option<NestedToolCalls>,
	#[serde(default)]
	pub is_error: bool,
	#[serde(default)]
	pub timestamp: i64,
	#[serde(default, skip_serializing_if = "Option::is_none")]
	pub duration_ms: Option<i64>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "role", rename_all = "camelCase")]
pub enum Message {
	System(SystemMessage),
	User(UserMessage),
	Assistant(AssistantMessage),
	ToolResult(ToolResultMessage),
}

impl Message {
	pub fn timestamp(&self) -> i64 {
		match self {
			Message::System(value) => value.timestamp,
			Message::User(value) => value.timestamp,
			Message::Assistant(value) => value.timestamp,
			Message::ToolResult(value) => value.timestamp,
		}
	}

	pub fn as_assistant(&self) -> Option<&AssistantMessage> {
		match self {
			Message::Assistant(value) => Some(value),
			_ => None,
		}
	}

	pub fn as_system(&self) -> Option<&SystemMessage> {
		match self {
			Message::System(value) => Some(value),
			_ => None,
		}
	}
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Tool {
	pub name: String,
	pub description: String,
	#[serde(default)]
	pub parameters: JsonValue,
	#[serde(default, skip_serializing_if = "Option::is_none")]
	pub constrained_sampling: Option<ConstrainedSamplingConfig>,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ToolReference {
	pub name: String,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum ConstrainedSamplingConfig {
	JsonSchema {
		#[serde(default)]
		strict: StrictMode,
	},
	Grammar {
		#[serde(default)]
		variants: BTreeMap<String, String>,
	},
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum StrictMode {
	#[default]
	Prefer,
	Require,
}

/// Request input accepted by the public stream entry points.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Context {
	#[serde(default, skip_serializing_if = "Option::is_none")]
	pub system_prompt: Option<String>,
	#[serde(default)]
	pub messages: Vec<Message>,
	#[serde(default, skip_serializing_if = "Option::is_none")]
	pub tools: Option<Vec<Tool>>,
}

/// Normalized request context: the prompt and tools live in the leading system message.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct TranscriptContext {
	pub messages: Vec<Message>,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct ThinkingBudgets {
	pub minimal: Option<u64>,
	pub low: Option<u64>,
	pub medium: Option<u64>,
	pub high: Option<u64>,
}

pub type SamplingParams = BTreeMap<String, JsonValue>;
pub type SamplingParamsByThinkingLevel = BTreeMap<ModelThinkingLevel, SamplingParams>;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ToolChoice {
	#[default]
	Auto,
	None,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Transport {
	Sse,
	Websocket,
	#[serde(rename = "websocket-cached")]
	WebsocketCached,
	Auto,
}

pub type ProviderEnv = BTreeMap<String, String>;
/// `None` suppresses a default header of the same name.
pub type ProviderHeaders = BTreeMap<String, Option<String>>;

#[derive(Clone, Debug, Default, PartialEq)]
pub struct ProviderResponse {
	pub status: u16,
	pub headers: BTreeMap<String, String>,
}

/// A payload inspection/rewrite callback; returning `None` keeps the original payload.
pub type OnPayloadHook =
	Arc<dyn Fn(JsonValue, Model) -> BoxFuture<'static, Result<Option<JsonValue>, String>> + Send + Sync>;

/// A provider HTTP response callback, invoked for successful and failed attempts.
pub type OnResponseHook = Arc<dyn Fn(ProviderResponse, Model) -> BoxFuture<'static, Result<(), String>> + Send + Sync>;

/// A raw provider stream-event observer callback.
pub type OnProviderStreamEventHook =
	Arc<dyn Fn(JsonValue, Model) -> BoxFuture<'static, Result<(), String>> + Send + Sync>;

/// A model-level header transform, applied after provider defaults and auth headers.
pub type TransformHeadersHook =
	Arc<dyn Fn(ProviderHeaders) -> BoxFuture<'static, Result<ProviderHeaders, String>> + Send + Sync>;

/// A custom HTTP fetch implementation, matching the reference `FetchFunction` seam.
pub type FetchFunction = Arc<dyn Fn(FetchRequest) -> BoxFuture<'static, Result<FetchResponse, String>> + Send + Sync>;

pub type FetchBody = Pin<Box<dyn Stream<Item = Result<Vec<u8>, String>> + Send>>;

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct FetchRequest {
	pub url: String,
	pub method: String,
	pub headers: BTreeMap<String, String>,
	pub body: Vec<u8>,
	pub timeout_ms: Option<u64>,
}

pub struct FetchResponse {
	pub status: u16,
	pub headers: BTreeMap<String, String>,
	pub body: FetchBody,
}

impl FetchResponse {
	/// Build a response whose body is delivered as one chunk.
	pub fn from_bytes(status: u16, headers: BTreeMap<String, String>, body: Vec<u8>) -> Self {
		Self {
			status,
			headers,
			body: Box::pin(futures::stream::once(async move { Ok(body) })),
		}
	}
}

impl fmt::Debug for FetchResponse {
	fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
		formatter
			.debug_struct("FetchResponse")
			.field("status", &self.status)
			.field("headers", &self.headers)
			.finish_non_exhaustive()
	}
}

/// Authentication, HTTP transport, and lifecycle options shared by provider requests.
#[derive(Clone, Default)]
pub struct StreamOptions {
	pub api_key: Option<String>,
	pub env: Option<ProviderEnv>,
	pub headers: Option<ProviderHeaders>,
	pub identity: Option<ClientIdentity>,
	pub timeout_ms: Option<u64>,
	pub max_retries: Option<u32>,
	pub max_retry_delay_ms: Option<u64>,
	pub temperature: Option<f64>,
	pub sampling_params: Option<SamplingParams>,
	pub max_tokens: Option<f64>,
	pub transport: Option<Transport>,
	pub cache_retention: Option<CacheRetention>,
	pub session_id: Option<String>,
	pub disable_continuation: Option<bool>,
	pub websocket_connect_timeout_ms: Option<u64>,
	pub metadata: Option<BTreeMap<String, JsonValue>>,
	/// Azure OpenAI endpoint overrides (carried on generic options for the Azure provider wrapper).
	pub azure_api_version: Option<String>,
	pub azure_resource_name: Option<String>,
	pub azure_base_url: Option<String>,
	pub azure_deployment_name: Option<String>,
	/// Abort control for the request.
	pub cancel: Option<tokio_util::sync::CancellationToken>,
	pub telemetry: Option<Arc<dyn TelemetryContext>>,
	pub fetch: Option<FetchFunction>,
	pub on_payload: Option<OnPayloadHook>,
	pub on_response: Option<OnResponseHook>,
	pub on_provider_stream_event: Option<OnProviderStreamEventHook>,
	pub transform_headers: Option<TransformHeadersHook>,
}

impl fmt::Debug for StreamOptions {
	fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
		formatter
			.debug_struct("StreamOptions")
			.field("has_api_key", &self.api_key.is_some())
			.field("env", &self.env)
			.field("headers", &self.headers)
			.field("identity", &self.identity)
			.field("timeout_ms", &self.timeout_ms)
			.field("max_retries", &self.max_retries)
			.field("max_retry_delay_ms", &self.max_retry_delay_ms)
			.field("temperature", &self.temperature)
			.field("sampling_params", &self.sampling_params)
			.field("max_tokens", &self.max_tokens)
			.field("transport", &self.transport)
			.field("cache_retention", &self.cache_retention)
			.field("session_id", &self.session_id)
			.field("disable_continuation", &self.disable_continuation)
			.field("websocket_connect_timeout_ms", &self.websocket_connect_timeout_ms)
			.field("metadata", &self.metadata)
			.field("azure_api_version", &self.azure_api_version)
			.field("azure_resource_name", &self.azure_resource_name)
			.field("azure_base_url", &self.azure_base_url)
			.field("azure_deployment_name", &self.azure_deployment_name)
			.field("has_cancel", &self.cancel.is_some())
			.field("has_telemetry", &self.telemetry.is_some())
			.field("has_fetch", &self.fetch.is_some())
			.field("has_on_payload", &self.on_payload.is_some())
			.field("has_on_response", &self.on_response.is_some())
			.field("has_on_provider_stream_event", &self.on_provider_stream_event.is_some())
			.field("has_transform_headers", &self.transform_headers.is_some())
			.finish()
	}
}

#[derive(Clone, Debug, PartialEq)]
pub enum DeferredRequest {
	Bool(bool),
	Window { window: Option<String> },
}

#[derive(Clone, Debug, Default)]
pub struct SimpleStreamOptions {
	pub stream: StreamOptions,
	pub tool_choice: Option<ToolChoice>,
	pub reasoning: Option<ThinkingLevel>,
	pub deferred: Option<DeferredRequest>,
	pub thinking_budgets: Option<ThinkingBudgets>,
}

/// Options for one deferred-response poll.
#[derive(Clone, Debug, Default)]
pub struct DeferredFetchOptions {
	pub stream: StreamOptions,
	/// Maximum provider long-poll duration in milliseconds; 0 or absent checks status once.
	pub wait: Option<f64>,
}

pub type DeferredCancelOptions = StreamOptions;

pub type ProviderStreamFunction = Arc<
	dyn Fn(&Model, &TranscriptContext, StreamOptions) -> crate::utils::event_stream::AssistantMessageEventStream
		+ Send
		+ Sync,
>;
pub type ProviderSimpleStreamFunction = Arc<
	dyn Fn(&Model, &TranscriptContext, SimpleStreamOptions) -> crate::utils::event_stream::AssistantMessageEventStream
		+ Send
		+ Sync,
>;
pub type ProviderDeferredFetchFunction = Arc<
	dyn Fn(&Model, &DeferredHandle, DeferredFetchOptions) -> crate::utils::event_stream::AssistantMessageEventStream
		+ Send
		+ Sync,
>;
pub type ProviderCancelDeferredFunction =
	Arc<dyn Fn(&Model, &DeferredHandle, StreamOptions) -> BoxFuture<'static, Result<(), String>> + Send + Sync>;

/// Uniform stream contract of one API implementation.
#[derive(Clone)]
pub struct ProviderStreams {
	pub stream: ProviderStreamFunction,
	pub stream_simple: ProviderSimpleStreamFunction,
	pub fetch_deferred: Option<ProviderDeferredFetchFunction>,
	pub cancel_deferred: Option<ProviderCancelDeferredFunction>,
}

pub type ProviderImagesFunction = Arc<
	dyn for<'a> Fn(&'a Model, &'a ImagesContext, Option<&'a ImagesOptions>) -> BoxFuture<'a, AssistantImages>
		+ Send
		+ Sync,
>;

#[derive(Clone)]
pub struct ProviderImages {
	pub generate_images: ProviderImagesFunction,
}

pub type ProviderClassifierFunction = Arc<
	dyn for<'a> Fn(&'a Model, &'a ClassifierContext, Option<&'a ClassifierOptions>) -> BoxFuture<'a, ClassifierResult>
		+ Send
		+ Sync,
>;

#[derive(Clone)]
pub struct ProviderClassifier {
	pub classify: ProviderClassifierFunction,
}

/// Who requests are attributed to.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ClientAttribution {
	pub name: String,
	pub url: String,
	#[serde(default, skip_serializing_if = "Option::is_none")]
	pub categories: Option<Vec<String>>,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ClientIdentity {
	/// `"short"`, `"detailed"`, or `{"custom": "..."}`.
	#[serde(default, skip_serializing_if = "Option::is_none")]
	pub user_agent: Option<UserAgentMode>,
	#[serde(default, skip_serializing_if = "Option::is_none")]
	pub attribution: Option<Option<ClientAttribution>>,
	#[serde(default, skip_serializing_if = "Option::is_none")]
	pub version: Option<String>,
	#[serde(default, skip_serializing_if = "Option::is_none")]
	pub client: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum UserAgentMode {
	Short,
	Detailed,
	Custom { custom: String },
}

/// A catalog model usable with `stream()`.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Model {
	pub id: String,
	pub name: String,
	pub api: Api,
	pub provider: ProviderId,
	pub base_url: String,
	#[serde(default)]
	pub input: Vec<ModelInputModality>,
	#[serde(default, skip_serializing_if = "Option::is_none")]
	pub input_limits: Option<ModelInputLimits>,
	#[serde(default)]
	pub cost: ModelCost,
	#[serde(default, skip_serializing_if = "Option::is_none")]
	pub headers: Option<BTreeMap<String, String>>,
	#[serde(default, skip_serializing_if = "Option::is_none")]
	#[serde(with = "crate::utils::js_number::opt")]
	pub rank: Option<f64>,
	#[serde(default, skip_serializing_if = "Option::is_none")]
	pub label: Option<String>,
	#[serde(rename = "type", default, skip_serializing_if = "Option::is_none")]
	pub model_type: Option<String>,
	/// Image models: output modalities; always includes `"image"`.
	#[serde(default, skip_serializing_if = "Option::is_none")]
	pub output: Option<Vec<String>>,
	#[serde(default)]
	pub reasoning: bool,
	#[serde(default, skip_serializing_if = "Option::is_none")]
	pub thinking_level_map: Option<ThinkingLevelMap>,
	#[serde(default, skip_serializing_if = "Option::is_none")]
	pub prompt_cache: Option<ModelPromptCache>,
	#[serde(default)]
	#[serde(with = "crate::utils::js_number")]
	pub context_window: f64,
	#[serde(default)]
	#[serde(with = "crate::utils::js_number")]
	pub max_tokens: f64,
	#[serde(default, skip_serializing_if = "Option::is_none")]
	pub sampling_params: Option<SamplingParams>,
	#[serde(default, skip_serializing_if = "Option::is_none")]
	pub sampling_params_by_thinking_level: Option<SamplingParamsByThinkingLevel>,
	#[serde(default, skip_serializing_if = "Option::is_none")]
	pub compat: Option<ModelCompat>,
}

impl Model {
	pub fn supports_images(&self) -> bool {
		self.input.contains(&ModelInputModality::Image)
	}

	pub fn is_openrouter(&self) -> bool {
		self.provider == "openrouter" || self.base_url.contains("openrouter.ai")
	}
}

/// Event protocol for `AssistantMessageEventStream`.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum AssistantMessageEvent {
	Start {
		partial: AssistantMessage,
	},
	TextStart {
		#[serde(rename = "contentIndex")]
		content_index: usize,
		partial: AssistantMessage,
	},
	TextDelta {
		#[serde(rename = "contentIndex")]
		content_index: usize,
		delta: String,
		partial: AssistantMessage,
	},
	TextEnd {
		#[serde(rename = "contentIndex")]
		content_index: usize,
		content: String,
		partial: AssistantMessage,
	},
	ThinkingStart {
		#[serde(rename = "contentIndex")]
		content_index: usize,
		partial: AssistantMessage,
	},
	ThinkingDelta {
		#[serde(rename = "contentIndex")]
		content_index: usize,
		delta: String,
		partial: AssistantMessage,
	},
	ThinkingEnd {
		#[serde(rename = "contentIndex")]
		content_index: usize,
		content: String,
		partial: AssistantMessage,
	},
	ToolcallStart {
		#[serde(rename = "contentIndex")]
		content_index: usize,
		partial: AssistantMessage,
	},
	ToolcallDelta {
		#[serde(rename = "contentIndex")]
		content_index: usize,
		delta: String,
		partial: AssistantMessage,
	},
	ToolcallEnd {
		#[serde(rename = "contentIndex")]
		content_index: usize,
		#[serde(rename = "toolCall")]
		tool_call: ToolCall,
		partial: AssistantMessage,
	},
	Done {
		reason: DoneReason,
		message: AssistantMessage,
	},
	Error {
		reason: ErrorReason,
		error: AssistantMessage,
	},
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum DoneReason {
	Stop,
	Length,
	ToolUse,
	Deferred,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum ErrorReason {
	Aborted,
	Error,
}

impl From<&str> for MessageContent {
	fn from(text: &str) -> Self {
		MessageContent::Text(text.to_string())
	}
}

impl From<String> for MessageContent {
	fn from(text: String) -> Self {
		MessageContent::Text(text)
	}
}

fn role_system() -> String {
	String::from("system")
}

fn role_user() -> String {
	String::from("user")
}

fn role_assistant() -> String {
	String::from("assistant")
}

fn role_tool_result() -> String {
	String::from("toolResult")
}

impl Default for SystemMessage {
	fn default() -> Self {
		Self {
			role: role_system(),
			content: MessageContent::default(),
			sections: None,
			tools_added: None,
			tools_removed: None,
			timestamp: 0,
		}
	}
}

impl Default for UserMessage {
	fn default() -> Self {
		Self {
			role: role_user(),
			content: MessageContent::default(),
			timestamp: 0,
		}
	}
}

impl Default for AssistantMessage {
	fn default() -> Self {
		Self {
			role: role_assistant(),
			content: Vec::new(),
			api: String::new(),
			provider: String::new(),
			model: String::new(),
			response_model: None,
			response_id: None,
			provider_thinking_level: None,
			thinking_level: None,
			diagnostics: None,
			usage: Usage::zero(),
			stop_reason: StopReason::Pending,
			deferred: None,
			error_message: None,
			raw_stop_reason: None,
			end_turn: None,
			timestamp: 0,
			duration_ms: None,
		}
	}
}

impl Default for ToolResultMessage {
	fn default() -> Self {
		Self {
			role: role_tool_result(),
			tool_call_id: String::new(),
			tool_name: String::new(),
			content: Vec::new(),
			details: None,
			usage: None,
			nested_calls: None,
			is_error: false,
			timestamp: 0,
			duration_ms: None,
		}
	}
}

impl Serialize for ToolCall {
	fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
		use serde::ser::SerializeMap;
		let mut map = serializer.serialize_map(None)?;
		map.serialize_entry("type", "toolCall")?;
		map.serialize_entry("id", &self.id)?;
		map.serialize_entry("name", &self.name)?;
		map.serialize_entry("arguments", &self.arguments)?;
		if let Some(value) = &self.thought_signature {
			map.serialize_entry("thoughtSignature", value)?;
		}
		if let Some(value) = &self.namespace {
			map.serialize_entry("namespace", value)?;
		}
		if let Some(value) = &self.arguments_error {
			map.serialize_entry("argumentsError", value)?;
		}
		map.end()
	}
}

/// An image-generation request: text and image input blocks.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ImagesContext {
	pub input: Vec<ContentBlock>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ImagesStopReason {
	Stop,
	Error,
	Aborted,
}

fn callback_ptr_eq<T: ?Sized>(left: &Option<Arc<T>>, right: &Option<Arc<T>>) -> bool {
	match (left, right) {
		(None, None) => true,
		(Some(left), Some(right)) => Arc::ptr_eq(left, right),
		_ => false,
	}
}

/// The result of an image generation.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AssistantImages {
	pub api: Api,
	pub provider: ProviderId,
	pub model: String,
	pub output: Vec<ContentBlock>,
	#[serde(default, skip_serializing_if = "Option::is_none")]
	pub response_id: Option<String>,
	#[serde(default, skip_serializing_if = "Option::is_none")]
	pub usage: Option<Usage>,
	pub stop_reason: ImagesStopReason,
	#[serde(default, skip_serializing_if = "Option::is_none")]
	pub error_message: Option<String>,
	pub timestamp: i64,
}

#[derive(Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ImagesOptions {
	#[serde(default, skip_serializing_if = "Option::is_none")]
	pub api_key: Option<String>,
	#[serde(default, skip_serializing_if = "Option::is_none")]
	pub env: Option<ProviderEnv>,
	#[serde(default, skip_serializing_if = "Option::is_none")]
	pub headers: Option<ProviderHeaders>,
	#[serde(default, skip_serializing_if = "Option::is_none")]
	pub identity: Option<ClientIdentity>,
	#[serde(default, skip_serializing_if = "Option::is_none")]
	pub timeout_ms: Option<u64>,
	#[serde(default, skip_serializing_if = "Option::is_none")]
	pub max_retries: Option<u32>,
	#[serde(default, skip_serializing_if = "Option::is_none")]
	pub max_retry_delay_ms: Option<u64>,
	#[serde(default, skip_serializing_if = "Option::is_none")]
	pub aspect_ratio: Option<String>,
	#[serde(default, skip_serializing_if = "Option::is_none")]
	pub size: Option<String>,
	#[serde(default, skip_serializing_if = "Option::is_none")]
	pub session_id: Option<String>,
	#[serde(default, skip_serializing_if = "Option::is_none")]
	pub metadata: Option<BTreeMap<String, JsonValue>>,
	#[serde(skip)]
	pub cancel: Option<tokio_util::sync::CancellationToken>,
	#[serde(skip)]
	pub telemetry: Option<Arc<dyn TelemetryContext>>,
	#[serde(skip)]
	pub fetch: Option<FetchFunction>,
	#[serde(skip)]
	pub on_payload: Option<OnPayloadHook>,
	#[serde(skip)]
	pub on_response: Option<OnResponseHook>,
	#[serde(skip)]
	pub transform_headers: Option<TransformHeadersHook>,
}

impl fmt::Debug for ImagesOptions {
	fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
		formatter
			.debug_struct("ImagesOptions")
			.field("api_key", &self.api_key)
			.field("env", &self.env)
			.field("headers", &self.headers)
			.field("identity", &self.identity)
			.field("timeout_ms", &self.timeout_ms)
			.field("max_retries", &self.max_retries)
			.field("max_retry_delay_ms", &self.max_retry_delay_ms)
			.field("aspect_ratio", &self.aspect_ratio)
			.field("size", &self.size)
			.field("session_id", &self.session_id)
			.field("metadata", &self.metadata)
			.field("has_cancel", &self.cancel.is_some())
			.field("has_telemetry", &self.telemetry.is_some())
			.field("has_fetch", &self.fetch.is_some())
			.field("has_on_payload", &self.on_payload.is_some())
			.field("has_on_response", &self.on_response.is_some())
			.field("has_transform_headers", &self.transform_headers.is_some())
			.finish()
	}
}

impl PartialEq for ImagesOptions {
	fn eq(&self, other: &Self) -> bool {
		self.api_key == other.api_key
			&& self.env == other.env
			&& self.headers == other.headers
			&& self.identity == other.identity
			&& self.timeout_ms == other.timeout_ms
			&& self.max_retries == other.max_retries
			&& self.max_retry_delay_ms == other.max_retry_delay_ms
			&& self.aspect_ratio == other.aspect_ratio
			&& self.size == other.size
			&& self.session_id == other.session_id
			&& self.metadata == other.metadata
			&& self.cancel.is_some() == other.cancel.is_some()
			&& callback_ptr_eq(&self.telemetry, &other.telemetry)
			&& callback_ptr_eq(&self.fetch, &other.fetch)
			&& callback_ptr_eq(&self.on_payload, &other.on_payload)
			&& callback_ptr_eq(&self.on_response, &other.on_response)
			&& callback_ptr_eq(&self.transform_headers, &other.transform_headers)
	}
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", tag = "type")]
pub enum ClassifierQuestion {
	Choice {
		instructions: String,
		criteria: BTreeMap<String, String>,
	},
	Score {
		instructions: String,
		criteria: Vec<String>,
	},
	Bool {
		instructions: String,
		criteria: BTreeMap<String, String>,
	},
}

impl Default for ClassifierQuestion {
	fn default() -> Self {
		ClassifierQuestion::Choice {
			instructions: String::new(),
			criteria: BTreeMap::new(),
		}
	}
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ClassifierContext {
	pub state: JsonObject,
	#[serde(default, skip_serializing_if = "Option::is_none")]
	pub images: Option<Vec<ImageContent>>,
	pub questions: BTreeMap<String, ClassifierQuestion>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", tag = "type")]
pub enum ClassifierAnswer {
	Choice {
		choice: String,
		probabilities: BTreeMap<String, f64>,
		confidence: f64,
	},
	Score {
		score: f64,
		confidence: f64,
	},
	Bool {
		probability: f64,
	},
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ClassifierStopReason {
	Stop,
	Error,
	Aborted,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ClassifierResult {
	pub api: Api,
	pub provider: ProviderId,
	pub model: String,
	pub answers: BTreeMap<String, ClassifierAnswer>,
	#[serde(default, skip_serializing_if = "Option::is_none")]
	pub usage: Option<Usage>,
	#[serde(default, skip_serializing_if = "Option::is_none")]
	pub response_id: Option<String>,
	pub stop_reason: ClassifierStopReason,
	#[serde(default, skip_serializing_if = "Option::is_none")]
	pub error_message: Option<String>,
	pub timestamp: i64,
}

#[derive(Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ClassifierOptions {
	#[serde(default, skip_serializing_if = "Option::is_none")]
	pub api_key: Option<String>,
	#[serde(default, skip_serializing_if = "Option::is_none")]
	pub env: Option<ProviderEnv>,
	#[serde(default, skip_serializing_if = "Option::is_none")]
	pub headers: Option<ProviderHeaders>,
	#[serde(default, skip_serializing_if = "Option::is_none")]
	pub identity: Option<ClientIdentity>,
	#[serde(default, skip_serializing_if = "Option::is_none")]
	pub timeout_ms: Option<u64>,
	#[serde(default, skip_serializing_if = "Option::is_none")]
	pub max_retries: Option<u32>,
	#[serde(default, skip_serializing_if = "Option::is_none")]
	pub max_retry_delay_ms: Option<u64>,
	#[serde(default, skip_serializing_if = "Option::is_none")]
	pub temperature: Option<f64>,
	#[serde(default, skip_serializing_if = "Option::is_none")]
	pub session_id: Option<String>,
	#[serde(skip)]
	pub cancel: Option<tokio_util::sync::CancellationToken>,
	#[serde(skip)]
	pub telemetry: Option<Arc<dyn TelemetryContext>>,
	#[serde(skip)]
	pub fetch: Option<FetchFunction>,
	#[serde(skip)]
	pub on_payload: Option<OnPayloadHook>,
	#[serde(skip)]
	pub on_response: Option<OnResponseHook>,
	#[serde(skip)]
	pub transform_headers: Option<TransformHeadersHook>,
}

impl fmt::Debug for ClassifierOptions {
	fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
		formatter
			.debug_struct("ClassifierOptions")
			.field("api_key", &self.api_key)
			.field("env", &self.env)
			.field("headers", &self.headers)
			.field("identity", &self.identity)
			.field("timeout_ms", &self.timeout_ms)
			.field("max_retries", &self.max_retries)
			.field("max_retry_delay_ms", &self.max_retry_delay_ms)
			.field("temperature", &self.temperature)
			.field("session_id", &self.session_id)
			.field("has_cancel", &self.cancel.is_some())
			.field("has_telemetry", &self.telemetry.is_some())
			.field("has_fetch", &self.fetch.is_some())
			.field("has_on_payload", &self.on_payload.is_some())
			.field("has_on_response", &self.on_response.is_some())
			.field("has_transform_headers", &self.transform_headers.is_some())
			.finish()
	}
}

impl PartialEq for ClassifierOptions {
	fn eq(&self, other: &Self) -> bool {
		self.api_key == other.api_key
			&& self.env == other.env
			&& self.headers == other.headers
			&& self.identity == other.identity
			&& self.timeout_ms == other.timeout_ms
			&& self.max_retries == other.max_retries
			&& self.max_retry_delay_ms == other.max_retry_delay_ms
			&& self.temperature == other.temperature
			&& self.session_id == other.session_id
			&& self.cancel.is_some() == other.cancel.is_some()
			&& callback_ptr_eq(&self.telemetry, &other.telemetry)
			&& callback_ptr_eq(&self.fetch, &other.fetch)
			&& callback_ptr_eq(&self.on_payload, &other.on_payload)
			&& callback_ptr_eq(&self.on_response, &other.on_response)
			&& callback_ptr_eq(&self.transform_headers, &other.transform_headers)
	}
}
