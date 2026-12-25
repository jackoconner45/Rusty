//! Port of `packages/ai/src/api/anthropic-messages.ts`.
//!
//! The reference implements request building against the Anthropic SDK; this port builds the same
//! JSON bodies directly and consumes SSE responses with `SseDecoder`.

#![allow(
	clippy::collapsible_if,
	clippy::type_complexity,
	clippy::extend_with_drain,
	clippy::large_enum_variant,
	clippy::manual_map,
	clippy::unnecessary_filter_map
)]

use std::collections::{BTreeMap, HashMap, HashSet};
use std::sync::{Mutex, OnceLock};

use serde_json::{Map, Value, json};

use crate::api::constrained_sampling::{
	UnsupportedStrictJsonSchema, get_json_schema_tool_parameters, prefers_json_schema_strict_sampling,
	resolve_json_schema_strict_sampling,
};
use crate::api::github_copilot_headers::{build_copilot_dynamic_headers, has_copilot_vision_input};
use crate::api::http::{RetryOptions, send_with_retry};
use crate::api::simple_options::{adjust_max_tokens_for_thinking, build_base_options, clamp_max_tokens_to_context};
use crate::api::strict_tool_rejections::{
	have_strict_tools_been_rejected, mark_strict_tools_rejected, strict_tool_rejection_reason,
};
use crate::api::transform_messages::{split_error_tool_result_images, transform_messages};
use crate::model_schema::{CacheRetention, ModelThinkingLevel, ThinkingLevel};
use crate::models::calculate_cost;
use crate::types::{
	AssistantMessage, AssistantMessageEvent, ContentBlock, DoneReason, ErrorReason, ImageContent, Message,
	MessageContent, Model, SimpleStreamOptions, StopReason, StreamOptions, TextContent, ThinkingContent, Tool,
	ToolCall, TranscriptContext,
};
use crate::utils::diagnostics::{append_assistant_message_diagnostic, now_ms};
use crate::utils::event_stream::{AssistantMessageEventStream, create_assistant_message_event_stream};
use crate::utils::hash::short_hash;
use crate::utils::identity::get_identity_headers;
use crate::utils::json_parse::parse_json_with_repair;
use crate::utils::openrouter::{
	OpenRouterCostDetails, OpenRouterUsageAccounting, apply_open_router_reported_cost, is_openrouter_model,
};
use crate::utils::provider_env::get_provider_env_value;
use crate::utils::sanitize::sanitize_surrogates;
use crate::utils::sse::SseDecoder;
use crate::utils::streaming_json::ToolCallArgumentsStream;
use crate::utils::text::{get_system_message_text, render_system_message_update};
use crate::utils::transcript::{get_current_tools, get_initial_system_message, resolve_transcript};

const CLAUDE_CODE_VERSION: &str = "2.1.322";

const CLAUDE_CODE_TOOLS: [&str; 17] = [
	"Read",
	"Write",
	"Edit",
	"Bash",
	"Grep",
	"Glob",
	"AskUserQuestion",
	"EnterPlanMode",
	"ExitPlanMode",
	"KillShell",
	"NotebookEdit",
	"Skill",
	"Task",
	"TaskOutput",
	"TodoWrite",
	"WebFetch",
	"WebSearch",
];

fn to_claude_code_name(name: &str) -> String {
	let lower = name.to_lowercase();
	CLAUDE_CODE_TOOLS
		.iter()
		.find(|candidate| candidate.to_lowercase() == lower)
		.map(|candidate| candidate.to_string())
		.unwrap_or_else(|| name.to_string())
}

fn from_claude_code_name(name: &str, tools: Option<&[Tool]>) -> String {
	if let Some(tools) = tools {
		let lower = name.to_lowercase();
		if let Some(matched) = tools.iter().find(|tool| tool.name.to_lowercase() == lower) {
			return matched.name.clone();
		}
	}
	name.to_string()
}

/// Resolve cache retention preference (defaults to short; `RUSTY_CACHE_RETENTION` for compatibility).
pub fn resolve_cache_retention(
	cache_retention: Option<CacheRetention>,
	env: Option<&BTreeMap<String, String>>,
) -> CacheRetention {
	if let Some(retention) = cache_retention {
		return retention;
	}
	if get_provider_env_value("RUSTY_CACHE_RETENTION", env).as_deref() == Some("long") {
		return CacheRetention::Long;
	}
	CacheRetention::Short
}

fn get_cache_control(
	model: &Model,
	cache_retention: Option<CacheRetention>,
	env: Option<&BTreeMap<String, String>>,
) -> (CacheRetention, Option<Value>) {
	let retention = resolve_cache_retention(cache_retention, env);
	if retention == CacheRetention::None {
		return (retention, None);
	}
	let ttl = if retention == CacheRetention::Long && get_anthropic_compat(model).supports_long_cache_retention {
		Some("1h")
	} else {
		None
	};
	let mut control = Map::new();
	control.insert(String::from("type"), json!("ephemeral"));
	if let Some(ttl) = ttl {
		control.insert(String::from("ttl"), json!(ttl));
	}
	(retention, Some(Value::Object(control)))
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct AnthropicCompat {
	pub supports_eager_tool_input_streaming: bool,
	pub supports_long_cache_retention: bool,
	pub send_session_affinity_headers: bool,
	pub session_affinity_format: Option<String>,
	pub supports_cache_control_on_tools: bool,
	pub supports_temperature: bool,
	pub allow_empty_signature: bool,
	pub supports_strict_tools: bool,
	pub supports_mid_convo_system_messages: bool,
	pub supports_mid_convo_tool_changes: bool,
	pub supports_message_threads: bool,
}

pub fn get_anthropic_compat(model: &Model) -> AnthropicCompat {
	let is_openrouter = model.provider == "openrouter" || model.base_url.contains("openrouter.ai");
	let compat = model.compat.as_ref();
	AnthropicCompat {
		supports_eager_tool_input_streaming: compat
			.and_then(|compat| compat.supports_eager_tool_input_streaming)
			.unwrap_or(true),
		supports_long_cache_retention: compat
			.and_then(|compat| compat.supports_long_cache_retention)
			.unwrap_or(true),
		send_session_affinity_headers: compat
			.and_then(|compat| compat.send_session_affinity_headers)
			.unwrap_or(is_openrouter),
		session_affinity_format: compat
			.and_then(|compat| compat.session_affinity_format.clone())
			.or_else(|| is_openrouter.then(|| String::from("openrouter"))),
		supports_cache_control_on_tools: compat
			.and_then(|compat| compat.supports_cache_control_on_tools)
			.unwrap_or(true),
		supports_temperature: compat.and_then(|compat| compat.supports_temperature).unwrap_or(true),
		allow_empty_signature: compat.and_then(|compat| compat.allow_empty_signature).unwrap_or(false),
		supports_strict_tools: compat.and_then(|compat| compat.supports_strict_tools).unwrap_or(false),
		supports_mid_convo_system_messages: compat
			.and_then(|compat| compat.supports_mid_convo_system_messages)
			.unwrap_or(false),
		supports_mid_convo_tool_changes: compat
			.and_then(|compat| compat.supports_mid_convo_tool_changes)
			.unwrap_or(false),
		supports_message_threads: compat
			.and_then(|compat| compat.supports_message_threads)
			.unwrap_or_else(|| model.base_url.contains("api.anthropic.com")),
	}
}

struct ThreadEntry {
	prefix_count: usize,
	prefix_hash: String,
	reply_id: String,
}

enum ThreadStateValue {
	Entry(ThreadEntry),
	Off,
}

fn thread_state() -> &'static Mutex<Vec<(String, ThreadStateValue)>> {
	static STATE: OnceLock<Mutex<Vec<(String, ThreadStateValue)>>> = OnceLock::new();
	STATE.get_or_init(|| Mutex::new(Vec::new()))
}

const MAX_THREAD_STATE_ENTRIES: usize = 10_000;
const NEW_THREAD_ERRORS: [&str; 4] = [
	"thread_not_found",
	"thread_already_continued",
	"thread_continue_in_flight",
	"thread_fingerprint_mismatch",
];

fn set_thread_state(session_id: &str, value: ThreadStateValue) {
	let mut state = thread_state().lock().unwrap_or_else(|poisoned| poisoned.into_inner());
	state.retain(|(id, _)| id != session_id);
	state.push((session_id.to_string(), value));
	while state.len() > MAX_THREAD_STATE_ENTRIES {
		state.remove(0);
	}
}

fn get_thread_state(session_id: &str) -> Option<ThreadStateValue> {
	let state = thread_state().lock().unwrap_or_else(|poisoned| poisoned.into_inner());
	state
		.iter()
		.find(|(id, _)| id == session_id)
		.map(|(_, value)| match value {
			ThreadStateValue::Off => ThreadStateValue::Off,
			ThreadStateValue::Entry(entry) => ThreadStateValue::Entry(ThreadEntry {
				prefix_count: entry.prefix_count,
				prefix_hash: entry.prefix_hash.clone(),
				reply_id: entry.reply_id.clone(),
			}),
		})
}

fn clear_thread_state(session_id: &str) {
	let mut state = thread_state().lock().unwrap_or_else(|poisoned| poisoned.into_inner());
	match session_id.is_empty() {
		true => state.clear(),
		false => state.retain(|(id, _)| id != session_id),
	}
}

fn init_cleanup() {
	static REGISTERED: OnceLock<()> = OnceLock::new();
	REGISTERED.get_or_init(|| {
		crate::session_resources::register_session_resource_cleanup(std::sync::Arc::new(
			|session_id| match session_id {
				Some(session_id) => clear_thread_state(session_id),
				None => clear_thread_state(""),
			},
		));
	});
}

fn hash_thread_prefix(model: &Model, params: &Value, messages: &[Value]) -> String {
	let settings = json!([
		model.provider,
		model.base_url,
		params.get("model").cloned().unwrap_or(Value::Null),
		params.get("system").cloned().unwrap_or(Value::Null),
		params.get("tools").cloned().unwrap_or(Value::Null),
		params.get("thinking").cloned().unwrap_or(Value::Null),
		params.get("output_config").cloned().unwrap_or(Value::Null),
		params.get("tool_choice").cloned().unwrap_or(Value::Null),
		params.get("betas").cloned().unwrap_or(Value::Null),
		params.get("fallbacks").cloned().unwrap_or(Value::Null),
	]);
	let conversation = normalize_thread_messages(messages);
	short_hash(&format!("{settings}{conversation}"))
}

fn normalize_thread_messages(messages: &[Value]) -> String {
	let normalized: Vec<Value> = messages.iter().map(strip_cache_markers).collect();
	serde_json::to_string(&normalized).unwrap_or_default()
}

fn strip_cache_markers(value: &Value) -> Value {
	match value {
		Value::Object(object) => {
			let mut object = object.clone();
			object.remove("cache_control");
			for (key, child) in object.iter_mut() {
				if key == "content" {
					if let Value::String(text) = child {
						*child = json!([{ "type": "text", "text": text }]);
						continue;
					}
				}
				*child = strip_cache_markers(child);
			}
			Value::Object(object)
		}
		Value::Array(items) => Value::Array(items.iter().map(strip_cache_markers).collect()),
		other => other.clone(),
	}
}

#[derive(Clone)]
struct PreparedThreadRequest {
	session_id: String,
	body: Value,
}

fn create_thread_request(session_id: &str, params: &Value) -> PreparedThreadRequest {
	let mut body = params.clone();
	body.as_object_mut()
		.expect("object")
		.insert(String::from("thread"), json!({ "type": "create" }));
	PreparedThreadRequest {
		session_id: session_id.to_string(),
		body,
	}
}

fn prepare_thread_request(model: &Model, session_id: &str, params: &Value) -> Option<PreparedThreadRequest> {
	let state = get_thread_state(session_id)?;
	let ThreadStateValue::Entry(entry) = state else {
		return None;
	};
	let messages = params
		.get("messages")
		.and_then(Value::as_array)
		.cloned()
		.unwrap_or_default();
	if messages.len() > entry.prefix_count
		&& hash_thread_prefix(model, params, &messages[..entry.prefix_count]) == entry.prefix_hash
	{
		let mut state = thread_state().lock().unwrap_or_else(|poisoned| poisoned.into_inner());
		state.retain(|(id, _)| id != session_id);
		let mut body = params.clone();
		let object = body.as_object_mut().expect("object");
		object.remove("system");
		object.remove("tools");
		object.insert(
			String::from("messages"),
			Value::Array(messages[entry.prefix_count..].to_vec()),
		);
		object.insert(
			String::from("thread"),
			json!({ "type": "continue", "previous_message_id": entry.reply_id }),
		);
		return Some(PreparedThreadRequest {
			session_id: session_id.to_string(),
			body,
		});
	}
	Some(create_thread_request(session_id, params))
}

/// Thinking effort levels accepted by adaptive Claude models.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AnthropicEffort {
	Low,
	Medium,
	High,
	Xhigh,
	Max,
}

impl AnthropicEffort {
	pub fn as_str(self) -> &'static str {
		match self {
			AnthropicEffort::Low => "low",
			AnthropicEffort::Medium => "medium",
			AnthropicEffort::High => "high",
			AnthropicEffort::Xhigh => "xhigh",
			AnthropicEffort::Max => "max",
		}
	}

	fn parse(value: &str) -> Option<Self> {
		match value {
			"low" => Some(AnthropicEffort::Low),
			"medium" => Some(AnthropicEffort::Medium),
			"high" => Some(AnthropicEffort::High),
			"xhigh" => Some(AnthropicEffort::Xhigh),
			"max" => Some(AnthropicEffort::Max),
			_ => None,
		}
	}
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum AnthropicThinkingDisplay {
	#[default]
	Summarized,
	Omitted,
}

impl AnthropicThinkingDisplay {
	fn as_str(self) -> &'static str {
		match self {
			AnthropicThinkingDisplay::Summarized => "summarized",
			AnthropicThinkingDisplay::Omitted => "omitted",
		}
	}
}

#[derive(Clone, Debug, PartialEq)]
pub enum AnthropicToolChoice {
	Auto,
	Any,
	None,
	Tool(String),
}

#[derive(Clone, Debug, Default)]
pub struct AnthropicOptions {
	pub stream: StreamOptions,
	pub thinking_enabled: Option<bool>,
	pub thinking_budget_tokens: Option<f64>,
	pub effort: Option<AnthropicEffort>,
	pub thinking_display: Option<AnthropicThinkingDisplay>,
	pub interleaved_thinking: Option<bool>,
	pub tool_choice: Option<AnthropicToolChoice>,
	pub claude_code_tool_names: Option<bool>,
}

const FINE_GRAINED_TOOL_STREAMING_BETA: &str = "fine-grained-tool-streaming-2025-05-14";
const INTERLEAVED_THINKING_BETA: &str = "interleaved-thinking-2025-05-14";
const SERVER_SIDE_FALLBACK_BETA: &str = "server-side-fallback-2026-07-01";
const MID_CONVERSATION_OUTPUT_CONFIG_BETA: &str = "mid-conversation-output-config-2026-07-01";
const THINKING_BINDING_CONTROLS_BETA: &str = "thinking-binding-controls-2026-08-01";
const INLINE_TOOLS_BETA: &str = "inline-tools-2026-09-15";
const MESSAGE_THREADS_BETA: &str = "message-threads-2026-08-12";
const SCHEMA_ENFORCEMENT_FAILED: &str = "schema_enforcement_failed";
const ANTHROPIC_VERSION: &str = "2023-06-01";

fn fallback_diagnostic(kind: &str, reason: Option<&str>) -> crate::types::AssistantMessageDiagnostic {
	crate::types::AssistantMessageDiagnostic {
		diagnostic_type: kind.to_string(),
		timestamp: now_ms(),
		error: None,
		details: Some(
			match reason {
				Some(reason) => json!({ "reason": reason }),
				None => json!({}),
			}
			.as_object()
			.cloned()
			.unwrap_or_default(),
		),
	}
}

const ANTHROPIC_STRICT_UNSUPPORTED_KEYWORDS: [&str; 11] = [
	"minimum",
	"maximum",
	"exclusiveMinimum",
	"exclusiveMaximum",
	"multipleOf",
	"maxItems",
	"uniqueItems",
	"minContains",
	"maxContains",
	"minProperties",
	"maxProperties",
];

const ANTHROPIC_STRICT_STRING_FORMATS: [&str; 10] = [
	"date-time",
	"time",
	"date",
	"duration",
	"email",
	"hostname",
	"uri",
	"ipv4",
	"ipv6",
	"uuid",
];

fn is_anthropic_strict_unsupported_keyword(key: &str, value: &Value) -> bool {
	if ANTHROPIC_STRICT_UNSUPPORTED_KEYWORDS.contains(&key) {
		return true;
	}
	if key == "minItems" {
		return !matches!(value, Value::Number(number) if number.as_f64() == Some(0.0) || number.as_f64() == Some(1.0));
	}
	if key == "format" {
		return value
			.as_str()
			.is_none_or(|format| !ANTHROPIC_STRICT_STRING_FORMATS.contains(&format));
	}
	false
}

fn convert_image_block(image: &ImageContent) -> Value {
	json!({
		"type": "image",
		"source": {
			"type": "base64",
			"media_type": image.mime_type,
			"data": image.data,
		}
	})
}

fn convert_content_blocks(content: &[ContentBlock]) -> Value {
	let has_images = content.iter().any(|block| matches!(block, ContentBlock::Image(_)));
	if !has_images {
		let text = content
			.iter()
			.filter_map(|block| match block {
				ContentBlock::Text(text) => Some(text.text.as_str()),
				_ => None,
			})
			.collect::<Vec<_>>()
			.join("\n");
		return json!(sanitize_surrogates(&text));
	}
	let mut blocks: Vec<Value> = content
		.iter()
		.filter_map(|block| match block {
			ContentBlock::Text(text) => Some(json!({ "type": "text", "text": sanitize_surrogates(&text.text) })),
			ContentBlock::Image(image) => Some(convert_image_block(image)),
			_ => None,
		})
		.collect();
	if !blocks
		.iter()
		.any(|block| block.get("type").and_then(Value::as_str) == Some("text"))
	{
		blocks.insert(0, json!({ "type": "text", "text": "(see attached image)" }));
	}
	Value::Array(blocks)
}

struct ConvertedMessages {
	messages: Vec<Value>,
	assistant_levels: HashMap<usize, AnthropicEffort>,
}

#[allow(clippy::too_many_arguments)]
fn convert_messages(
	transformed_messages: &[Message],
	claude_code_tool_names: bool,
	cache_control: Option<&Value>,
	allow_empty_signature: bool,
	managed_provider: Option<&str>,
	convert_tool_definitions: Option<&dyn Fn(&[Tool]) -> Vec<Value>>,
) -> ConvertedMessages {
	let mut params: Vec<Value> = Vec::new();
	let mut assistant_levels: HashMap<usize, AnthropicEffort> = HashMap::new();
	let mut pending_system_messages: Vec<Value> = Vec::new();

	let mut index = 0usize;
	while index < transformed_messages.len() {
		let message = &transformed_messages[index];
		match message {
			Message::System(system) => {
				let text = render_system_message_update(system);
				let mut blocks: Vec<Value> = Vec::new();
				if !text.is_empty() {
					blocks.push(json!({ "type": "text", "text": sanitize_surrogates(&text) }));
				}
				if let Some(convert) = convert_tool_definitions {
					let added = system.tools_added.clone().unwrap_or_default();
					let redefined: HashSet<String> = added.iter().map(|tool| tool.name.clone()).collect();
					for removed in system.tools_removed.clone().unwrap_or_default() {
						if redefined.contains(&removed.name) {
							continue;
						}
						blocks.push(json!({
							"type": "tool_removal",
							"tool": {
								"type": "tool_reference",
								"name": if claude_code_tool_names { to_claude_code_name(&removed.name) } else { removed.name },
							}
						}));
					}
					for definition in convert(&added) {
						blocks.push(
							json!({ "type": "tool_addition", "tool": { "type": "tool_definition", "definition": definition } }),
						);
					}
				}
				if !blocks.is_empty() {
					pending_system_messages.push(json!({ "role": "system", "content": blocks }));
				}
			}
			Message::User(user) => match &user.content {
				MessageContent::Text(text) => {
					if !text.trim().is_empty() {
						params.push(json!({ "role": "user", "content": sanitize_surrogates(text) }));
					}
				}
				MessageContent::Blocks(blocks) => {
					let converted: Vec<Value> = blocks
						.iter()
						.filter_map(|block| match block {
							ContentBlock::Text(text) => {
								Some(json!({ "type": "text", "text": sanitize_surrogates(&text.text) }))
							}
							ContentBlock::Image(image) => Some(convert_image_block(image)),
							_ => None,
						})
						.filter(|block| match block.get("type").and_then(Value::as_str) {
							Some("text") => block
								.get("text")
								.and_then(Value::as_str)
								.is_some_and(|text| !text.trim().is_empty()),
							_ => true,
						})
						.collect();
					if !converted.is_empty() {
						params.push(json!({ "role": "user", "content": converted }));
					}
				}
			},
			Message::Assistant(assistant) => {
				let mut blocks: Vec<Value> = Vec::new();
				for block in &assistant.content {
					match block {
						ContentBlock::Text(text) => {
							if text.text.trim().is_empty() {
								continue;
							}
							blocks.push(json!({ "type": "text", "text": sanitize_surrogates(&text.text) }));
						}
						ContentBlock::Thinking(thinking) => {
							if thinking.redacted == Some(true) {
								blocks.push(json!({
									"type": "redacted_thinking",
									"data": thinking.thinking_signature.clone().unwrap_or_default(),
								}));
								continue;
							}
							let signature = thinking.thinking_signature.clone().unwrap_or_default();
							let has_signature = !signature.trim().is_empty();
							if thinking.thinking.trim().is_empty() && !has_signature {
								continue;
							}
							if !has_signature {
								if allow_empty_signature {
									blocks.push(json!({
										"type": "thinking",
										"thinking": sanitize_surrogates(&thinking.thinking),
										"signature": "",
									}));
								} else {
									blocks.push(json!({
										"type": "text",
										"text": sanitize_surrogates(&thinking.thinking),
									}));
								}
							} else {
								blocks.push(json!({
									"type": "thinking",
									"thinking": sanitize_surrogates(&thinking.thinking),
									"signature": signature,
								}));
							}
						}
						ContentBlock::ToolCall(call) => {
							blocks.push(json!({
								"type": "tool_use",
								"id": call.id,
								"name": if claude_code_tool_names { to_claude_code_name(&call.name) } else { call.name.clone() },
								"input": Value::Object(call.arguments.clone()),
							}));
						}
						ContentBlock::Image(_) => {}
					}
				}
				if blocks.is_empty() {
					continue;
				}
				params.extend(pending_system_messages.drain(..));
				let message_index = params.len();
				params.push(json!({ "role": "assistant", "content": blocks }));
				if let Some(provider) = managed_provider {
					if assistant.api == "anthropic-messages"
						&& assistant.provider == provider
						&& assistant
							.provider_thinking_level
							.as_deref()
							.and_then(AnthropicEffort::parse)
							.is_some()
					{
						assistant_levels.insert(
							message_index,
							AnthropicEffort::parse(assistant.provider_thinking_level.as_deref().unwrap_or_default())
								.expect("checked"),
						);
					}
				}
			}
			Message::ToolResult(_) => {
				let mut tool_results: Vec<Value> = Vec::new();
				let mut error_images: Vec<Value> = Vec::new();
				let mut next = index;
				while next < transformed_messages.len() {
					let Message::ToolResult(result) = &transformed_messages[next] else {
						break;
					};
					let split = split_error_tool_result_images(result);
					let content = match &split {
						Some(split) => Value::Array(
							split
								.content
								.iter()
								.map(|text| json!({ "type": "text", "text": text.text }))
								.collect(),
						),
						None => convert_content_blocks(&result.content),
					};
					tool_results.push(json!({
						"type": "tool_result",
						"tool_use_id": result.tool_call_id,
						"content": content,
						"is_error": result.is_error,
					}));
					if let Some(split) = split {
						error_images.push(json!({ "type": "text", "text": split.caption }));
						error_images.extend(split.images.iter().map(convert_image_block));
					}
					next += 1;
				}
				index = next - 1;
				let mut content = tool_results;
				content.extend(error_images);
				params.push(json!({ "role": "user", "content": content }));
			}
		}
		index += 1;
	}

	params.extend(pending_system_messages.drain(..));

	if let Some(cache_control) = cache_control {
		if let Some(last_message) = params.last_mut() {
			let role = last_message.get("role").and_then(Value::as_str).unwrap_or_default();
			if role == "user" || role == "system" {
				if let Some(content) = last_message.get_mut("content") {
					match content {
						Value::Array(blocks) => {
							if let Some(last_block) = blocks.last_mut() {
								let kind = last_block.get("type").and_then(Value::as_str).unwrap_or_default();
								if matches!(
									kind,
									"text" | "image" | "tool_result" | "tool_addition" | "tool_removal"
								) {
									last_block
										.as_object_mut()
										.expect("object")
										.insert(String::from("cache_control"), cache_control.clone());
								}
							}
						}
						Value::String(text) => {
							*content = json!([{ "type": "text", "text": text, "cache_control": cache_control }]);
						}
						_ => {}
					}
				}
			}
		}
	}

	ConvertedMessages {
		messages: params,
		assistant_levels,
	}
}

fn insert_thinking_level_messages(converted: ConvertedMessages, active_effort: AnthropicEffort) -> Vec<Value> {
	let mut messages = Vec::new();
	for (index, message) in converted.messages.into_iter().enumerate() {
		if let Some(effort) = converted.assistant_levels.get(&index) {
			messages.push(json!({ "role": "system", "content": [], "output_config": { "effort": effort.as_str() } }));
		}
		messages.push(message);
	}
	messages.push(json!({ "role": "system", "content": [], "output_config": { "effort": active_effort.as_str() } }));
	messages
}

fn should_use_fine_grained_tool_streaming(model: &Model, context: &TranscriptContext) -> bool {
	!get_current_tools(&context.messages).is_empty() && !get_anthropic_compat(model).supports_eager_tool_input_streaming
}

fn should_use_server_side_fallback(model: &Model) -> bool {
	model
		.compat
		.as_ref()
		.and_then(|compat| compat.allowed_fallback_models.as_ref())
		.is_some_and(|models| !models.is_empty())
}

fn convert_tools(
	tools: &[Tool],
	claude_code_tool_names: bool,
	supports_eager_tool_input_streaming: bool,
	supports_strict_tools: bool,
	cache_control: Option<&Value>,
	disable_preferred_strict_tools: bool,
) -> Result<Vec<Value>, UnsupportedStrictJsonSchema> {
	let mut definitions = Vec::new();
	for (index, tool) in tools.iter().enumerate() {
		let strict = if disable_preferred_strict_tools && prefers_json_schema_strict_sampling(tool) {
			None
		} else {
			resolve_json_schema_strict_sampling(
				tool,
				supports_strict_tools,
				Some(is_anthropic_strict_unsupported_keyword),
			)
			.ok()
			.flatten()
		};
		let parameters = get_json_schema_tool_parameters(tool, strict);
		let schema = parameters.as_object().cloned().unwrap_or_default();
		let mut legacy = Map::new();
		legacy.insert(String::from("type"), json!("object"));
		legacy.insert(
			String::from("properties"),
			schema.get("properties").cloned().unwrap_or_else(|| json!({})),
		);
		legacy.insert(
			String::from("required"),
			schema.get("required").cloned().unwrap_or_else(|| json!([])),
		);
		for key in ["additionalProperties", "$schema", "$defs", "definitions"] {
			if let Some(value) = schema.get(key) {
				legacy.insert(key.to_string(), value.clone());
			}
		}
		let input_schema = if strict == Some(true) {
			let mut merged = parameters.as_object().cloned().unwrap_or_default();
			for (key, value) in legacy {
				merged.insert(key, value);
			}
			Value::Object(merged)
		} else {
			Value::Object(legacy)
		};
		let mut definition = Map::new();
		definition.insert(
			String::from("name"),
			json!(if claude_code_tool_names {
				to_claude_code_name(&tool.name)
			} else {
				tool.name.clone()
			}),
		);
		definition.insert(String::from("description"), json!(tool.description));
		if supports_eager_tool_input_streaming {
			definition.insert(String::from("eager_input_streaming"), json!(true));
		}
		if strict == Some(true) {
			definition.insert(String::from("strict"), json!(true));
		}
		definition.insert(String::from("input_schema"), input_schema);
		if let Some(cache_control) = cache_control {
			if index == tools.len() - 1 {
				definition.insert(String::from("cache_control"), cache_control.clone());
			}
		}
		definitions.push(Value::Object(definition));
	}
	Ok(definitions)
}

fn get_beta_features(
	model: &Model,
	context: &TranscriptContext,
	options: &AnthropicOptions,
	is_oauth_token: bool,
	native_tool_changes: bool,
	message_threads: bool,
) -> Vec<String> {
	let mut configured: Option<Option<String>> = None;
	if let Some(model_headers) = &model.headers {
		for (name, value) in model_headers {
			if name.eq_ignore_ascii_case("anthropic-beta") {
				configured = Some(Some(value.clone()));
			}
		}
	}
	if let Some(headers) = &options.stream.headers {
		for (name, value) in headers {
			if name.eq_ignore_ascii_case("anthropic-beta") {
				configured = Some(value.clone());
			}
		}
	}
	if let Some(configured) = configured {
		return match configured {
			None => Vec::new(),
			Some(value) => {
				let mut features = Vec::new();
				for feature in value.split(',') {
					let feature = feature.trim();
					if !feature.is_empty() && !features.iter().any(|existing| existing == feature) {
						features.push(feature.to_string());
					}
				}
				features
			}
		};
	}
	let mut features = Vec::new();
	if is_oauth_token {
		features.push(String::from("claude-code-20250219"));
		features.push(String::from("oauth-2025-04-20"));
	}
	if should_use_fine_grained_tool_streaming(model, context) {
		features.push(String::from(FINE_GRAINED_TOOL_STREAMING_BETA));
	}
	if model.reasoning
		&& options.thinking_enabled == Some(true)
		&& options.interleaved_thinking.unwrap_or(true)
		&& model.compat.as_ref().and_then(|compat| compat.force_adaptive_thinking) != Some(true)
	{
		features.push(String::from(INTERLEAVED_THINKING_BETA));
	}
	if should_use_server_side_fallback(model) {
		features.push(String::from(SERVER_SIDE_FALLBACK_BETA));
	}
	if model
		.compat
		.as_ref()
		.and_then(|compat| compat.supports_mid_convo_effort)
		== Some(true)
	{
		features.push(String::from(MID_CONVERSATION_OUTPUT_CONFIG_BETA));
		features.push(String::from(THINKING_BINDING_CONTROLS_BETA));
	}
	if native_tool_changes {
		features.push(String::from(INLINE_TOOLS_BETA));
	}
	if message_threads {
		features.push(String::from(MESSAGE_THREADS_BETA));
	}
	features
}

pub struct BuildParamsFlags {
	pub disable_preferred_strict_tools: bool,
	pub message_threads: bool,
}

pub struct BuiltParams {
	pub params: Value,
	pub has_preferred_strict_tools: bool,
	pub provider_thinking_level: Option<AnthropicEffort>,
}

pub fn build_params(
	model: &Model,
	context: &TranscriptContext,
	is_oauth_token: bool,
	options: &AnthropicOptions,
	flags: BuildParamsFlags,
) -> Result<BuiltParams, String> {
	let (_, cache_control) = get_cache_control(model, options.stream.cache_retention, options.stream.env.as_ref());
	let compat = get_anthropic_compat(model);
	let claude_code_tool_names = is_oauth_token && options.claude_code_tool_names != Some(false);
	let initial_system_message = get_initial_system_message(&context.messages);
	let initial_system_text = initial_system_message.map(get_system_message_text).unwrap_or_default();
	let transformed_messages = transform_messages(&context.messages, model, Some(&normalize_tool_call_id));
	let conversation_messages = if initial_system_message.is_some() {
		transformed_messages[1..].to_vec()
	} else {
		transformed_messages
	};

	let convert_definitions = |tools: &[Tool]| -> Vec<Value> {
		convert_tools(
			tools,
			claude_code_tool_names,
			compat.supports_eager_tool_input_streaming,
			compat.supports_strict_tools,
			cache_control.as_ref(),
			flags.disable_preferred_strict_tools,
		)
		.unwrap_or_default()
	};

	let initial_tools = initial_system_message
		.and_then(|message| message.tools_added.clone())
		.unwrap_or_default();
	let native_tool_changes = compat.supports_mid_convo_system_messages
		&& compat.supports_mid_convo_tool_changes
		&& !initial_tools.is_empty();
	let thinking_disabled = model.reasoning
		&& options.thinking_enabled == Some(false)
		&& model
			.thinking_level_map
			.as_ref()
			.and_then(|map| map.get(ModelThinkingLevel::Off))
			!= Some(None);
	let effort_messages = model
		.compat
		.as_ref()
		.and_then(|compat| compat.supports_mid_convo_effort)
		== Some(true)
		&& !thinking_disabled;
	let converted = convert_messages(
		&conversation_messages,
		claude_code_tool_names,
		cache_control.as_ref(),
		compat.allow_empty_signature,
		effort_messages.then_some(model.provider.as_str()),
		native_tool_changes.then_some(&convert_definitions as &dyn Fn(&[Tool]) -> Vec<Value>),
	);
	let active_effort = options.effort.unwrap_or(AnthropicEffort::High);
	let has_preferred_strict_tools = [&initial_tools, &get_current_tools(&context.messages)]
		.iter()
		.any(|tools| {
			convert_definitions(tools)
				.iter()
				.zip(tools.iter())
				.any(|(definition, tool)| {
					definition.get("strict") == Some(&json!(true)) && prefers_json_schema_strict_sampling(tool)
				})
		});
	let beta_features = get_beta_features(
		model,
		context,
		options,
		is_oauth_token,
		native_tool_changes,
		flags.message_threads,
	);

	let mut params = Map::new();
	params.insert(String::from("model"), json!(model.id));
	params.insert(
		String::from("messages"),
		Value::Array(if effort_messages {
			insert_thinking_level_messages(converted, active_effort)
		} else {
			converted.messages
		}),
	);
	params.insert(
		String::from("max_tokens"),
		js_number(options.stream.max_tokens.unwrap_or(model.max_tokens)),
	);
	params.insert(String::from("stream"), json!(true));
	if !beta_features.is_empty() {
		params.insert(String::from("betas"), json!(beta_features));
	}

	if is_oauth_token {
		let mut system = vec![json!({
			"type": "text",
			"text": "You are Claude Code, Anthropic's official CLI for Claude.",
		})];
		if let Some(control) = &cache_control {
			system[0]
				.as_object_mut()
				.expect("object")
				.insert(String::from("cache_control"), control.clone());
		}
		if !initial_system_text.is_empty() {
			let mut block = Map::new();
			block.insert(String::from("type"), json!("text"));
			block.insert(String::from("text"), json!(sanitize_surrogates(&initial_system_text)));
			if let Some(control) = &cache_control {
				block.insert(String::from("cache_control"), control.clone());
			}
			system.push(Value::Object(block));
		}
		params.insert(String::from("system"), Value::Array(system));
	} else if !initial_system_text.is_empty() {
		let mut block = Map::new();
		block.insert(String::from("type"), json!("text"));
		block.insert(String::from("text"), json!(sanitize_surrogates(&initial_system_text)));
		if let Some(control) = &cache_control {
			block.insert(String::from("cache_control"), control.clone());
		}
		params.insert(String::from("system"), json!([Value::Object(block)]));
	}

	let adaptive = model.compat.as_ref().and_then(|compat| compat.force_adaptive_thinking) == Some(true);
	if options.stream.temperature.is_some()
		&& options.thinking_enabled != Some(true)
		&& model
			.compat
			.as_ref()
			.and_then(|compat| compat.supports_mid_convo_effort)
			!= Some(true)
		&& compat.supports_temperature
	{
		params.insert(
			String::from("temperature"),
			js_number(options.stream.temperature.unwrap_or_default()),
		);
	}

	let tool_cache_control = compat
		.supports_cache_control_on_tools
		.then_some(cache_control.as_ref())
		.flatten();
	if native_tool_changes {
		let mut tools = convert_definitions(&initial_tools);
		if let Some(control) = tool_cache_control {
			if let Some(last) = tools.last_mut() {
				last.as_object_mut()
					.expect("object")
					.insert(String::from("cache_control"), control.clone());
			}
		}
		tools.push(json!({
			"name": "__pi_deferred_placeholder__",
			"description": "Reserved placeholder. Never available. Never call this.",
			"input_schema": { "type": "object", "properties": {}, "required": [] },
			"defer_loading": true,
		}));
		params.insert(String::from("tools"), Value::Array(tools));
	} else {
		let tools = get_current_tools(&context.messages);
		if !tools.is_empty() {
			params.insert(String::from("tools"), Value::Array(convert_definitions(&tools)));
		}
	}

	if thinking_disabled {
		params.insert(String::from("thinking"), json!({ "type": "disabled" }));
	} else if effort_messages {
		params.insert(
			String::from("thinking"),
			json!({
				"type": "adaptive",
				"display": options.thinking_display.unwrap_or_default().as_str(),
				"block_binding": { "prefix_mismatch_behavior": "drop_block" },
			}),
		);
		params.insert(String::from("output_config"), json!({ "effort": "low" }));
	} else if model.reasoning && options.thinking_enabled == Some(true) {
		let display = options.thinking_display.unwrap_or_default().as_str();
		if adaptive {
			let mut thinking = Map::new();
			thinking.insert(String::from("type"), json!("adaptive"));
			thinking.insert(String::from("display"), json!(display));
			params.insert(String::from("thinking"), Value::Object(thinking));
			if let Some(effort) = options.effort {
				params.insert(String::from("output_config"), json!({ "effort": effort.as_str() }));
			}
		} else {
			params.insert(
				String::from("thinking"),
				json!({
					"type": "enabled",
					"budget_tokens": js_number(options.thinking_budget_tokens.unwrap_or(1024.0)),
					"display": display,
				}),
			);
		}
	}

	if let Some(metadata) = &options.stream.metadata {
		if let Some(user_id) = metadata.get("user_id").and_then(Value::as_str) {
			params.insert(String::from("metadata"), json!({ "user_id": user_id }));
		}
	}

	if let Some(tool_choice) = &options.tool_choice {
		params.insert(
			String::from("tool_choice"),
			match tool_choice {
				AnthropicToolChoice::Auto => json!({ "type": "auto" }),
				AnthropicToolChoice::Any => json!({ "type": "any" }),
				AnthropicToolChoice::None => json!({ "type": "none" }),
				AnthropicToolChoice::Tool(name) => json!({ "type": "tool", "name": name }),
			},
		);
	}

	if let Some(fallbacks) = model
		.compat
		.as_ref()
		.and_then(|compat| compat.allowed_fallback_models.as_ref())
	{
		if !fallbacks.is_empty() {
			params.insert(
				String::from("fallbacks"),
				json!(
					fallbacks
						.iter()
						.map(|fallback| json!({ "model": fallback.model }))
						.collect::<Vec<_>>()
				),
			);
		}
	}

	Ok(BuiltParams {
		params: Value::Object(params),
		has_preferred_strict_tools,
		provider_thinking_level: effort_messages.then_some(active_effort),
	})
}

/// Normalize tool call IDs to match Anthropic's required pattern and length.
pub fn normalize_tool_call_id(id: &str, _model: &Model, _source: &AssistantMessage) -> String {
	let normalized: String = id
		.chars()
		.map(|character| {
			if character.is_ascii_alphanumeric() || character == '_' || character == '-' {
				character
			} else {
				'_'
			}
		})
		.collect();
	normalized.chars().take(64).collect()
}

fn map_stop_reason(reason: &str, stop_details: Option<&Value>) -> Result<(StopReason, Option<String>), String> {
	Ok(match reason {
		"end_turn" => (StopReason::Stop, None),
		"max_tokens" => (StopReason::Length, None),
		"tool_use" => (StopReason::ToolUse, None),
		"refusal" => {
			let explanation = stop_details
				.and_then(|details| details.get("explanation"))
				.and_then(Value::as_str)
				.map(str::to_string)
				.unwrap_or_else(|| String::from("The model refused to complete the request"));
			(StopReason::Error, Some(explanation))
		}
		"pause_turn" => (StopReason::Stop, None),
		"stop_sequence" => (StopReason::Stop, None),
		"sensitive" => (
			StopReason::Error,
			Some(String::from("Provider stopped with: sensitive")),
		),
		SCHEMA_ENFORCEMENT_FAILED => (
			StopReason::Error,
			Some(format!(
				"Claude's output did not match a strict schema ({SCHEMA_ENFORCEMENT_FAILED}); the request can be sent again"
			)),
		),
		other => return Err(format!("Unhandled stop reason: {other}")),
	})
}

fn is_oauth_token(api_key: &str) -> bool {
	api_key.contains("sk-ant-oat")
}

fn has_header(headers: &BTreeMap<String, String>, name: &str) -> bool {
	headers
		.iter()
		.any(|(key, value)| key.eq_ignore_ascii_case(name) && !value.trim().is_empty())
}

fn has_request_auth(api_key: Option<&str>, headers: Option<&BTreeMap<String, String>>) -> bool {
	api_key.is_some_and(|key| !key.is_empty())
		|| headers.is_some_and(|headers| {
			has_header(headers, "authorization")
				|| has_header(headers, "x-api-key")
				|| has_header(headers, "cf-aig-authorization")
		})
}

fn assert_request_auth(
	provider: &str,
	api_key: Option<&str>,
	headers: Option<&BTreeMap<String, String>>,
) -> Result<(), String> {
	if has_request_auth(api_key, headers) {
		Ok(())
	} else {
		Err(format!("No API key for provider: {provider}"))
	}
}

fn js_number(value: f64) -> Value {
	if value.fract() == 0.0 && value.abs() < 9_007_199_254_740_992.0 {
		json!(value as i64)
	} else {
		json!(value)
	}
}

/// Whether a response model differs and has a configured fallback cost.
fn fallback_cost<'a>(model: &'a Model, response_model: &str) -> Option<&'a crate::model_schema::ModelCostRates> {
	if response_model == model.id {
		return None;
	}
	model
		.compat
		.as_ref()
		.and_then(|compat| compat.allowed_fallback_models.as_ref())
		.and_then(|fallbacks| {
			fallbacks
				.iter()
				.find(|fallback| fallback.provider == model.provider && fallback.model == response_model)
		})
		.and_then(|fallback| fallback.cost.as_ref())
}

async fn read_sse_events(
	response: crate::api::http::HttpResponse,
	cancel: Option<tokio_util::sync::CancellationToken>,
) -> Result<Vec<(Option<String>, String)>, String> {
	use futures::StreamExt;
	let mut stream = response.bytes_stream();
	let mut decoder = SseDecoder::new();
	let mut events: Vec<(Option<String>, String)> = Vec::new();
	loop {
		if cancel.as_ref().is_some_and(|cancel| cancel.is_cancelled()) {
			return Err(String::from("Request was aborted"));
		}
		let next = match &cancel {
			Some(cancel) => tokio::select! {
				next = stream.next() => next,
				_ = cancel.cancelled() => return Err(String::from("Request was aborted")),
			},
			None => stream.next().await,
		};
		let Some(chunk) = next else {
			break;
		};
		let chunk = chunk.map_err(|error| error.to_string())?;
		for event in decoder.push(&chunk) {
			events.push((event.event, event.data));
		}
	}
	for event in decoder.end() {
		events.push((event.event, event.data));
	}
	Ok(events)
}

/// Streams an Anthropic Messages request.
pub fn stream(
	model: &Model,
	context: &TranscriptContext,
	options: Option<AnthropicOptions>,
) -> AssistantMessageEventStream {
	let (mut sender, stream) = create_assistant_message_event_stream();
	let model = model.clone();
	let context = context.clone();
	let options = options.unwrap_or_default();
	tokio::spawn(async move {
		if let Err(message) = run_stream(&model, &context, &options, &mut sender).await {
			let mut output = AssistantMessage {
				api: model.api.clone(),
				provider: model.provider.clone(),
				model: model.id.clone(),
				stop_reason: if options
					.stream
					.cancel
					.as_ref()
					.is_some_and(|cancel| cancel.is_cancelled())
				{
					StopReason::Aborted
				} else {
					StopReason::Error
				},
				timestamp: now_ms(),
				..AssistantMessage::default()
			};
			output.error_message = Some(message);
			sender.push(AssistantMessageEvent::Error {
				reason: if output.stop_reason == StopReason::Aborted {
					ErrorReason::Aborted
				} else {
					ErrorReason::Error
				},
				error: output.clone(),
			});
			sender.end(Some(output));
		}
	});
	stream
}

async fn run_stream(
	model: &Model,
	context: &TranscriptContext,
	options: &AnthropicOptions,
	sender: &mut crate::utils::event_stream::AssistantMessageEventStreamSender,
) -> Result<(), String> {
	init_cleanup();
	let compat = get_anthropic_compat(model);
	let normalized_context = resolve_transcript(context, compat.supports_mid_convo_system_messages);
	let current_tools = get_current_tools(&normalized_context.messages);
	let cache_retention = resolve_cache_retention(options.stream.cache_retention, options.stream.env.as_ref());
	let cache_session_id = if cache_retention == CacheRetention::None {
		None
	} else {
		options.stream.session_id.clone()
	};
	let thread_session_id = if compat.supports_message_threads {
		cache_session_id.clone()
	} else {
		None
	};

	let api_key = options.stream.api_key.clone();
	let identity_headers = get_identity_headers(&model.provider, &model.base_url, options.stream.identity.as_ref());
	let mut headers: BTreeMap<String, String> = BTreeMap::new();
	for (name, value) in &identity_headers {
		if let Some(value) = value {
			headers.insert(name.clone(), value.clone());
		}
	}
	if let Some(model_headers) = &model.headers {
		headers.extend(model_headers.clone());
	}
	if let Some(extra) = &options.stream.headers {
		for (name, value) in extra {
			match value {
				Some(value) => {
					headers.insert(name.clone(), value.clone());
				}
				None => {
					headers.remove(name);
				}
			}
		}
	}
	if model.provider == "github-copilot" {
		let has_images = has_copilot_vision_input(&normalized_context.messages);
		for (name, value) in build_copilot_dynamic_headers(&normalized_context.messages, has_images) {
			headers.insert(name, value);
		}
	}
	let is_oauth = api_key.as_deref().is_some_and(is_oauth_token);
	if model.provider == "github-copilot" {
		if let Some(api_key) = &api_key {
			headers.insert(String::from("authorization"), format!("Bearer {api_key}"));
		}
	} else if is_oauth {
		headers.insert(
			String::from("authorization"),
			format!("Bearer {}", api_key.clone().unwrap_or_default()),
		);
		headers.insert(String::from("user-agent"), format!("claude-cli/{CLAUDE_CODE_VERSION}"));
		headers.insert(String::from("x-app"), String::from("cli"));
	} else if let Some(api_key) = &api_key {
		headers.insert(String::from("x-api-key"), api_key.clone());
	}
	headers.insert(String::from("accept"), String::from("application/json"));
	headers.insert(
		String::from("anthropic-dangerous-direct-browser-access"),
		String::from("true"),
	);
	headers.insert(String::from("anthropic-version"), String::from(ANTHROPIC_VERSION));

	if let Some(session_id) = &cache_session_id {
		if compat.send_session_affinity_headers {
			let header = if compat.session_affinity_format.as_deref() == Some("openrouter") {
				"x-session-id"
			} else {
				"x-session-affinity"
			};
			headers.insert(header.to_string(), session_id.clone());
		}
	}

	assert_request_auth(&model.provider, api_key.as_deref(), Some(&headers))?;
	let claude_code_tool_names = is_oauth && options.claude_code_tool_names != Some(false);
	let url = format!("{}/v1/messages", model.base_url.trim_end_matches('/'));
	let client = reqwest::Client::builder()
		.timeout(std::time::Duration::from_millis(
			options.stream.timeout_ms.unwrap_or(600_000),
		))
		.build()
		.map_err(|error| error.to_string())?;

	let mut output = AssistantMessage {
		api: model.api.clone(),
		provider: model.provider.clone(),
		model: model.id.clone(),
		usage: crate::types::Usage::zero(),
		stop_reason: StopReason::Pending,
		timestamp: now_ms(),
		..AssistantMessage::default()
	};
	let mut disable_preferred_strict_tools = have_strict_tools_been_rejected(options.stream.session_id.as_deref());
	let mut has_preferred_strict_tools: Option<bool>;
	let mut params: Value;

	let retry_options = RetryOptions {
		max_retries: options.stream.max_retries.unwrap_or(0),
		max_retry_delay_ms: options.stream.max_retry_delay_ms.map(|value| value as f64),
		cancel: options.stream.cancel.clone(),
		..RetryOptions::default()
	}
	.with_stream_hooks(&options.stream, model);

	let mut request_headers = headers.clone();
	loop {
		let built = build_params(
			model,
			&normalized_context,
			is_oauth,
			options,
			BuildParamsFlags {
				disable_preferred_strict_tools,
				message_threads: thread_session_id.is_some(),
			},
		)?;
		if let Some(level) = built.provider_thinking_level {
			output.provider_thinking_level = Some(level.as_str().to_string());
		}
		has_preferred_strict_tools = Some(built.has_preferred_strict_tools);
		params = options.stream.transform_payload(model, built.params).await?;
		if let Some(betas) = params.get("betas").and_then(Value::as_array) {
			let joined = betas.iter().filter_map(Value::as_str).collect::<Vec<_>>().join(",");
			if !joined.is_empty() {
				request_headers.insert(String::from("anthropic-beta"), joined);
			}
		}
		let prepared = thread_session_id
			.as_deref()
			.filter(|_| options.stream.disable_continuation != Some(true))
			.and_then(|session_id| prepare_thread_request(model, session_id, &params));
		let body = match &prepared {
			Some(prepared) => prepared.body.clone(),
			None => params.clone(),
		};
		let send_headers = request_headers.clone();
		let send_client = client.clone();
		let send_url = url.clone();
		let body_text = serde_json::to_string(&body).map_err(|error| error.to_string())?;
		let result = send_with_retry(
			|| {
				let mut request = send_client
					.post(&send_url)
					.header("content-type", "application/json")
					.body(body_text.clone());
				for (name, value) in &send_headers {
					request = request.header(name, value);
				}
				request
			},
			&retry_options,
		)
		.await;
		match result {
			Ok(response) => {
				let response_body = response;
				send_response_events(
					model,
					&normalized_context,
					&current_tools,
					claude_code_tool_names,
					&compat,
					&mut output,
					sender,
					response_body,
					options,
				)
				.await?;
				if let Some(prepared) = prepared {
					record_thread_reply(
						model,
						&prepared,
						&params,
						&output,
						claude_code_tool_names,
						compat.allow_empty_signature,
					);
				}
				break;
			}
			Err(error) => {
				let message = error.message.clone();
				if error.aborted {
					return Err(message);
				}
				if !disable_preferred_strict_tools
					&& has_preferred_strict_tools == Some(true)
					&& error.status == Some(400)
				{
					if let Some(reason) = strict_tool_rejection_reason(&message) {
						disable_preferred_strict_tools = true;
						mark_strict_tools_rejected(options.stream.session_id.as_deref());
						append_assistant_message_diagnostic(
							&mut output,
							fallback_diagnostic("anthropic_strict_tools_fallback", Some(reason.as_str())),
						);
						continue;
					}
				}
				if let Some(thread) = prepared {
					let start_new_thread = NEW_THREAD_ERRORS.iter().any(|code| message.contains(code));
					let threads_unsupported = message.contains("thread_unsupported_request")
						|| (error.status == Some(400) && message.contains("thread"));
					if start_new_thread || threads_unsupported {
						append_assistant_message_diagnostic(
							&mut output,
							fallback_diagnostic("anthropic_thread_fallback", Some(message.as_str())),
						);
						if start_new_thread {
							let created = create_thread_request(&thread.session_id, &params);
							let body_text = serde_json::to_string(&created.body).map_err(|error| error.to_string())?;
							let send_headers = request_headers.clone();
							let send_client = client.clone();
							let send_url = url.clone();
							let response = send_with_retry(
								|| {
									let mut request = send_client
										.post(&send_url)
										.header("content-type", "application/json")
										.body(body_text.clone());
									for (name, value) in &send_headers {
										request = request.header(name, value);
									}
									request
								},
								&retry_options,
							)
							.await
							.map_err(|error| error.message)?;
							send_response_events(
								model,
								&normalized_context,
								&current_tools,
								claude_code_tool_names,
								&compat,
								&mut output,
								sender,
								response,
								options,
							)
							.await?;
							break;
						}
						let session_id = thread.session_id.clone();
						set_thread_state(&session_id, ThreadStateValue::Off);
						let body_text = serde_json::to_string(&params).map_err(|error| error.to_string())?;
						let send_headers = request_headers.clone();
						let send_client = client.clone();
						let send_url = url.clone();
						let response = send_with_retry(
							|| {
								let mut request = send_client
									.post(&send_url)
									.header("content-type", "application/json")
									.body(body_text.clone());
								for (name, value) in &send_headers {
									request = request.header(name, value);
								}
								request
							},
							&retry_options,
						)
						.await
						.map_err(|error| error.message)?;
						send_response_events(
							model,
							&normalized_context,
							&current_tools,
							claude_code_tool_names,
							&compat,
							&mut output,
							sender,
							response,
							options,
						)
						.await?;
						break;
					}
				}
				return Err(message);
			}
		}
	}
	Ok(())
}

fn record_thread_reply(
	model: &Model,
	thread: &PreparedThreadRequest,
	params: &Value,
	output: &AssistantMessage,
	claude_code_tool_names: bool,
	allow_empty_signature: bool,
) {
	let Some(response_id) = &output.response_id else {
		return;
	};
	if output.response_model.is_some() {
		return;
	}
	let converted = convert_messages(
		&transform_messages(
			&[Message::Assistant(output.clone())],
			model,
			Some(&normalize_tool_call_id),
		),
		claude_code_tool_names,
		None,
		allow_empty_signature,
		None,
		None,
	);
	let reply: Vec<Value> = converted
		.messages
		.into_iter()
		.filter(|message| message.get("role").and_then(Value::as_str) == Some("assistant"))
		.collect();
	let mut prefix: Vec<Value> = params
		.get("messages")
		.and_then(Value::as_array)
		.cloned()
		.unwrap_or_default();
	prefix.extend(reply);
	set_thread_state(
		&thread.session_id,
		ThreadStateValue::Entry(ThreadEntry {
			prefix_count: prefix.len(),
			prefix_hash: hash_thread_prefix(model, params, &prefix),
			reply_id: response_id.clone(),
		}),
	);
}

#[allow(clippy::too_many_arguments)]
async fn send_response_events(
	model: &Model,
	context: &TranscriptContext,
	current_tools: &[Tool],
	claude_code_tool_names: bool,
	_compat: &AnthropicCompat,
	output: &mut AssistantMessage,
	sender: &mut crate::utils::event_stream::AssistantMessageEventStreamSender,
	response: crate::api::http::HttpResponse,
	options: &AnthropicOptions,
) -> Result<(), String> {
	let _ = context;
	sender.push(AssistantMessageEvent::Start {
		partial: output.clone(),
	});
	let events = read_sse_events(response, options.stream.cancel.clone()).await?;
	let mut open_blocks: HashMap<i64, (usize, Option<ToolCallArgumentsStream>)> = HashMap::new();
	let mut saw_message_start = false;
	let mut saw_message_end = false;
	let mut input_transformations: Option<Vec<Value>> = None;
	let mut usage_model = model.clone();

	for (event_name, data) in events {
		if options.stream.on_provider_stream_event.is_some() {
			let event = serde_json::from_str::<Value>(&data).unwrap_or_else(|_| Value::String(data.clone()));
			options.stream.notify_provider_stream_event_ref(model, &event).await?;
		}
		if event_name.as_deref() == Some("error") {
			return Err(data);
		}
		let allowed = matches!(
			event_name.as_deref(),
			Some(
				"message_start"
					| "message_delta"
					| "message_stop"
					| "content_block_start"
					| "content_block_delta"
					| "content_block_stop"
			)
		);
		if !allowed {
			continue;
		}
		let event: Value = parse_json_with_repair(&data)
			.map_err(|error| format!("Could not parse Anthropic SSE event {event_name:?}: {error}; data={data}"))?;
		let event_type = event.get("type").and_then(Value::as_str).unwrap_or_default();
		if event_type == "message_start" {
			saw_message_start = true;
			let message = event.get("message").cloned().unwrap_or_default();
			output.response_id = message.get("id").and_then(Value::as_str).map(str::to_string);
			if let Some(transformations) = message.get("input_transformations").and_then(Value::as_array) {
				input_transformations = Some(transformations.clone());
			}
			if let Some(response_model) = message.get("model").and_then(Value::as_str) {
				if response_model != model.id {
					output.response_model = Some(response_model.to_string());
					if let Some(cost) = fallback_cost(model, response_model) {
						usage_model.cost.input = cost.input;
						usage_model.cost.output = cost.output;
						usage_model.cost.cache_read = cost.cache_read;
						usage_model.cost.cache_write = cost.cache_write;
					}
				}
			}
			let usage = message.get("usage").cloned().unwrap_or_default();
			output.usage.input = usage.get("input_tokens").and_then(Value::as_f64).unwrap_or(0.0);
			output.usage.output = usage.get("output_tokens").and_then(Value::as_f64).unwrap_or(0.0);
			output.usage.cache_read = usage
				.get("cache_read_input_tokens")
				.and_then(Value::as_f64)
				.unwrap_or(0.0);
			output.usage.cache_write = usage
				.get("cache_creation_input_tokens")
				.and_then(Value::as_f64)
				.unwrap_or(0.0);
			output.usage.cache_write1h = usage
				.get("cache_creation")
				.and_then(|value| value.get("ephemeral_1h_input_tokens"))
				.and_then(Value::as_f64);
			output.usage.total_tokens =
				output.usage.input + output.usage.output + output.usage.cache_read + output.usage.cache_write;
			calculate_cost(&usage_model, &mut output.usage);
		} else if event_type == "content_block_start" {
			let index = event.get("index").and_then(Value::as_i64).unwrap_or(0);
			let block = event.get("content_block").cloned().unwrap_or_default();
			match block.get("type").and_then(Value::as_str).unwrap_or_default() {
				"fallback" => {
					if !output.content.is_empty() {
						return Err(String::from(
							"Anthropic performed an unsupported mid-output model fallback",
						));
					}
					continue;
				}
				"text" => {
					output.content.push(ContentBlock::Text(TextContent {
						text: block
							.get("text")
							.and_then(Value::as_str)
							.unwrap_or_default()
							.to_string(),
						text_signature: None,
					}));
					let content_index = output.content.len() - 1;
					open_blocks.insert(index, (content_index, None));
					sender.push(AssistantMessageEvent::TextStart {
						content_index,
						partial: output.clone(),
					});
				}
				"thinking" => {
					output.content.push(ContentBlock::Thinking(ThinkingContent {
						thinking: block
							.get("thinking")
							.and_then(Value::as_str)
							.unwrap_or_default()
							.to_string(),
						thinking_signature: Some(
							block
								.get("signature")
								.and_then(Value::as_str)
								.unwrap_or_default()
								.to_string(),
						),
						redacted: None,
					}));
					let content_index = output.content.len() - 1;
					open_blocks.insert(index, (content_index, None));
					sender.push(AssistantMessageEvent::ThinkingStart {
						content_index,
						partial: output.clone(),
					});
				}
				"redacted_thinking" => {
					output.content.push(ContentBlock::Thinking(ThinkingContent {
						thinking: String::from("[Reasoning redacted]"),
						thinking_signature: block.get("data").and_then(Value::as_str).map(str::to_string),
						redacted: Some(true),
					}));
					let content_index = output.content.len() - 1;
					open_blocks.insert(index, (content_index, None));
					sender.push(AssistantMessageEvent::ThinkingStart {
						content_index,
						partial: output.clone(),
					});
				}
				"tool_use" => {
					let name = block.get("name").and_then(Value::as_str).unwrap_or_default();
					let name = if claude_code_tool_names {
						from_claude_code_name(name, Some(current_tools))
					} else {
						name.to_string()
					};
					let arguments = block
						.get("input")
						.and_then(Value::as_object)
						.cloned()
						.unwrap_or_default();
					output.content.push(ContentBlock::ToolCall(ToolCall {
						id: block.get("id").and_then(Value::as_str).unwrap_or_default().to_string(),
						name,
						arguments,
						..ToolCall::default()
					}));
					let content_index = output.content.len() - 1;
					open_blocks.insert(index, (content_index, Some(ToolCallArgumentsStream::default())));
					sender.push(AssistantMessageEvent::ToolcallStart {
						content_index,
						partial: output.clone(),
					});
				}
				_ => {}
			}
		} else if event_type == "content_block_delta" {
			let index = event.get("index").and_then(Value::as_i64).unwrap_or(0);
			let delta = event.get("delta").cloned().unwrap_or_default();
			let delta_type = delta.get("type").and_then(Value::as_str).unwrap_or_default();
			let Some((content_index, arguments)) = open_blocks.get_mut(&index) else {
				continue;
			};
			let content_index = *content_index;
			match delta_type {
				"text_delta" => {
					let text = delta.get("text").and_then(Value::as_str).unwrap_or_default();
					if let Some(ContentBlock::Text(block)) = output.content.get_mut(content_index) {
						block.text.push_str(text);
						sender.push(AssistantMessageEvent::TextDelta {
							content_index,
							delta: text.to_string(),
							partial: output.clone(),
						});
					}
				}
				"thinking_delta" => {
					let thinking = delta.get("thinking").and_then(Value::as_str).unwrap_or_default();
					if let Some(ContentBlock::Thinking(block)) = output.content.get_mut(content_index) {
						block.thinking.push_str(thinking);
						sender.push(AssistantMessageEvent::ThinkingDelta {
							content_index,
							delta: thinking.to_string(),
							partial: output.clone(),
						});
					}
				}
				"input_json_delta" => {
					let partial_json = delta.get("partial_json").and_then(Value::as_str).unwrap_or_default();
					if let (Some(arguments), Some(ContentBlock::ToolCall(block))) =
						(arguments.as_mut(), output.content.get_mut(content_index))
					{
						block.arguments = arguments.append(partial_json);
						sender.push(AssistantMessageEvent::ToolcallDelta {
							content_index,
							delta: partial_json.to_string(),
							partial: output.clone(),
						});
					}
				}
				"signature_delta" => {
					let signature = delta.get("signature").and_then(Value::as_str).unwrap_or_default();
					if let Some(ContentBlock::Thinking(block)) = output.content.get_mut(content_index) {
						block
							.thinking_signature
							.get_or_insert_with(String::new)
							.push_str(signature);
					}
				}
				_ => {}
			}
		} else if event_type == "content_block_stop" {
			let index = event.get("index").and_then(Value::as_i64).unwrap_or(0);
			let Some((content_index, arguments)) = open_blocks.remove(&index) else {
				continue;
			};
			match output.content.get_mut(content_index).cloned() {
				Some(ContentBlock::Text(block)) => {
					sender.push(AssistantMessageEvent::TextEnd {
						content_index,
						content: block.text.clone(),
						partial: output.clone(),
					});
				}
				Some(ContentBlock::Thinking(block)) => {
					sender.push(AssistantMessageEvent::ThinkingEnd {
						content_index,
						content: block.thinking.clone(),
						partial: output.clone(),
					});
				}
				Some(ContentBlock::ToolCall(mut call)) => {
					if let Some(arguments) = arguments {
						let (parsed, error) = arguments.finish();
						call.arguments = parsed;
						if let Some(error) = error {
							append_assistant_message_diagnostic(
								output,
								fallback_diagnostic("toolcall_arguments_error", Some(&error)),
							);
						}
						if let Some(slot) = output.content.get_mut(content_index) {
							*slot = ContentBlock::ToolCall(call.clone());
						}
					}
					sender.push(AssistantMessageEvent::ToolcallEnd {
						content_index,
						tool_call: call,
						partial: output.clone(),
					});
				}
				_ => {}
			}
		} else if event_type == "message_delta" {
			if let Some(transformations) = event.get("input_transformations").and_then(Value::as_array) {
				input_transformations = Some(transformations.clone());
			}
			let delta = event.get("delta").cloned().unwrap_or_default();
			if let Some(stop_reason) = delta.get("stop_reason").and_then(Value::as_str) {
				output.raw_stop_reason = Some(stop_reason.to_string());
				let (mapped, error_message) = map_stop_reason(stop_reason, delta.get("stop_details"))?;
				output.stop_reason = mapped;
				if let Some(error_message) = error_message {
					output.error_message = Some(error_message);
				}
			}
			if let Some(usage) = event.get("usage") {
				if let Some(value) = usage.get("input_tokens").and_then(Value::as_f64) {
					output.usage.input = value;
				}
				if let Some(value) = usage.get("output_tokens").and_then(Value::as_f64) {
					output.usage.output = value;
				}
				if let Some(value) = usage.get("cache_read_input_tokens").and_then(Value::as_f64) {
					output.usage.cache_read = value;
				}
				if let Some(value) = usage.get("cache_creation_input_tokens").and_then(Value::as_f64) {
					output.usage.cache_write = value;
				}
				if let Some(value) = usage
					.get("cache_creation")
					.and_then(|value| value.get("ephemeral_1h_input_tokens"))
					.and_then(Value::as_f64)
				{
					output.usage.cache_write1h = Some(value);
				}
				if let Some(value) = usage
					.get("output_tokens_details")
					.and_then(|value| value.get("thinking_tokens"))
					.and_then(Value::as_f64)
				{
					output.usage.reasoning = Some(value);
				}
				if is_openrouter_model(&model.provider, &model.base_url) {
					let cost = usage.get("cost").and_then(Value::as_f64);
					let is_byok = usage.get("is_byok").and_then(Value::as_bool);
					let cost_details =
						usage
							.get("cost_details")
							.and_then(Value::as_object)
							.map(|details| OpenRouterCostDetails {
								upstream_inference_cost: details.get("upstream_inference_cost").and_then(Value::as_f64),
								upstream_inference_prompt_cost: details
									.get("upstream_inference_prompt_cost")
									.and_then(Value::as_f64),
								upstream_inference_completions_cost: details
									.get("upstream_inference_completions_cost")
									.and_then(Value::as_f64),
								server_tool_cost: details.get("server_tool_cost").and_then(Value::as_f64),
							});
					apply_open_router_reported_cost(
						&mut output.usage,
						&OpenRouterUsageAccounting {
							cost,
							is_byok,
							cost_details,
						},
					);
				}
			}
			output.usage.total_tokens =
				output.usage.input + output.usage.output + output.usage.cache_read + output.usage.cache_write;
			calculate_cost(&usage_model, &mut output.usage);
		} else if event_type == "message_stop" {
			saw_message_end = true;
		}
	}

	if saw_message_start && !saw_message_end {
		return Err(String::from("Anthropic stream ended before message_stop"));
	}
	if options
		.stream
		.cancel
		.as_ref()
		.is_some_and(|cancel| cancel.is_cancelled())
	{
		return Err(String::from("Request was aborted"));
	}
	if output.stop_reason == StopReason::Pending {
		return Err(String::from("Anthropic stream ended without a stop reason"));
	}
	if output.raw_stop_reason.as_deref() == Some(SCHEMA_ENFORCEMENT_FAILED) {
		mark_strict_tools_rejected(options.stream.session_id.as_deref());
		append_assistant_message_diagnostic(
			output,
			fallback_diagnostic("anthropic_strict_tools_fallback", Some("schema_enforcement_failed")),
		);
	}
	if matches!(output.stop_reason, StopReason::Aborted | StopReason::Error) {
		return Err(output
			.error_message
			.clone()
			.unwrap_or_else(|| String::from("An unknown error occurred")));
	}
	if let Some(transformations) = input_transformations {
		if !transformations.is_empty() {
			append_assistant_message_diagnostic(
				output,
				fallback_diagnostic(
					"anthropic_input_transformations",
					Some(
						&transformations
							.iter()
							.filter_map(|transformation| transformation.get("type"))
							.filter_map(Value::as_str)
							.collect::<Vec<_>>()
							.join(","),
					),
				),
			);
		}
	}
	let reason = match output.stop_reason {
		StopReason::Stop => DoneReason::Stop,
		StopReason::Length => DoneReason::Length,
		StopReason::ToolUse => DoneReason::ToolUse,
		StopReason::Aborted => DoneReason::Stop,
		StopReason::Pending | StopReason::Error | StopReason::Deferred => DoneReason::Stop,
	};
	sender.push(AssistantMessageEvent::Done {
		reason,
		message: output.clone(),
	});
	sender.end(None);
	let _ = sender;
	Ok(())
}

/// `streamSimple` for Anthropic models: maps a thinking level onto effort or thinking budgets.
pub fn stream_simple(
	model: &Model,
	context: &TranscriptContext,
	options: Option<SimpleStreamOptions>,
) -> AssistantMessageEventStream {
	let Some(options) = options else {
		let base = build_base_options(model, context, None, None);
		return stream(
			model,
			context,
			Some(AnthropicOptions {
				stream: base,
				thinking_enabled: Some(false),
				..AnthropicOptions::default()
			}),
		);
	};
	let api_key = options.stream.api_key.clone();
	let base = build_base_options(model, context, Some(&options), api_key.as_deref());
	let mut anthropic_options = AnthropicOptions {
		stream: base.clone(),
		tool_choice: options.tool_choice.map(|choice| match choice {
			crate::types::ToolChoice::Auto => AnthropicToolChoice::Auto,
			crate::types::ToolChoice::None => AnthropicToolChoice::None,
		}),
		..AnthropicOptions::default()
	};
	let Some(reasoning) = options.reasoning else {
		anthropic_options.thinking_enabled = Some(false);
		return stream(model, context, Some(anthropic_options));
	};
	if model.compat.as_ref().and_then(|compat| compat.force_adaptive_thinking) == Some(true) {
		anthropic_options.thinking_enabled = Some(true);
		anthropic_options.effort = Some(map_thinking_level_to_effort(model, reasoning));
		return stream(model, context, Some(anthropic_options));
	}
	let adjusted = adjust_max_tokens_for_thinking(
		base.max_tokens,
		model.max_tokens,
		reasoning,
		options.thinking_budgets.as_ref(),
	);
	let (adjusted_max_tokens, adjusted_thinking_budget) = adjusted;
	let max_tokens = clamp_max_tokens_to_context(model, context, adjusted_max_tokens);
	anthropic_options.stream.max_tokens = Some(max_tokens);
	anthropic_options.thinking_enabled = Some(true);
	anthropic_options.thinking_budget_tokens = Some(adjusted_thinking_budget.min((max_tokens - 1024.0).max(0.0)));
	stream(model, context, Some(anthropic_options))
}

fn map_thinking_level_to_effort(model: &Model, level: ThinkingLevel) -> AnthropicEffort {
	let mapped = model
		.thinking_level_map
		.as_ref()
		.and_then(|map| map.get(model_thinking_level(level)))
		.flatten()
		.and_then(AnthropicEffort::parse);
	if let Some(effort) = mapped {
		return effort;
	}
	match level {
		ThinkingLevel::Minimal | ThinkingLevel::Low => AnthropicEffort::Low,
		ThinkingLevel::Medium => AnthropicEffort::Medium,
		ThinkingLevel::High | ThinkingLevel::Xhigh | ThinkingLevel::Max => AnthropicEffort::High,
	}
}

fn model_thinking_level(level: ThinkingLevel) -> ModelThinkingLevel {
	match level {
		ThinkingLevel::Minimal => ModelThinkingLevel::Minimal,
		ThinkingLevel::Low => ModelThinkingLevel::Low,
		ThinkingLevel::Medium => ModelThinkingLevel::Medium,
		ThinkingLevel::High => ModelThinkingLevel::High,
		ThinkingLevel::Xhigh => ModelThinkingLevel::Xhigh,
		ThinkingLevel::Max => ModelThinkingLevel::Max,
	}
}

/// Settings applied to every request of a provider stream pair.
#[derive(Clone, Debug, Default)]
pub struct AnthropicMessagesSettings {
	pub claude_code_tool_names: Option<bool>,
}

#[allow(clippy::type_complexity)]
pub fn anthropic_messages_streams(
	settings: AnthropicMessagesSettings,
) -> (
	Box<dyn Fn(&Model, &TranscriptContext, Option<AnthropicOptions>) -> AssistantMessageEventStream + Send + Sync>,
	Box<dyn Fn(&Model, &TranscriptContext, Option<SimpleStreamOptions>) -> AssistantMessageEventStream + Send + Sync>,
) {
	let settings2 = settings.clone();
	(
		Box::new(move |model, context, options| {
			let mut merged = options.unwrap_or_default();
			if merged.claude_code_tool_names.is_none() {
				merged.claude_code_tool_names = settings.claude_code_tool_names;
			}
			stream(model, context, Some(merged))
		}),
		Box::new(move |model, context, options| {
			let mut merged = options.unwrap_or_default();
			merged.tool_choice = merged.tool_choice.or(None);
			let stream = stream_simple(model, context, Some(merged));
			let _ = &settings2;
			stream
		}),
	)
}
