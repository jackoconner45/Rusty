//! Port of `packages/ai/src/api/openai-completions.ts`.

#![allow(
	clippy::collapsible_if,
	clippy::type_complexity,
	clippy::extend_with_drain,
	clippy::large_enum_variant,
	clippy::manual_map,
	clippy::unnecessary_filter_map
)]

use std::collections::{BTreeMap, HashMap};

use serde_json::{Map, Value, json};
use tokio_util::sync::CancellationToken;

use crate::api::constrained_sampling::{
	GrammarToolInputJsonBuffer, append_grammar_tool_input_json_delta, close_grammar_tool_input_json,
	create_grammar_tool_input_properties, get_grammar_tool_input, get_json_schema_tool_parameters,
	resolve_grammar_constrained_sampling, resolve_json_schema_strict_sampling,
};
use crate::api::github_copilot_headers::{build_copilot_dynamic_headers, has_copilot_vision_input};
use crate::api::http::{RetryOptions, send_with_retry};
use crate::api::openai_completions_reasoning::{
	CompletionsThinkingSignature, OPENAI_COMPLETIONS_REASONING_FIELDS, append_open_ai_reasoning_detail,
	decode_legacy_tool_call_reasoning_detail, decode_thinking_signature, encode_thinking_signature,
	parse_open_ai_reasoning_detail,
};
use crate::api::openai_prompt_cache::clamp_open_ai_prompt_cache_key;
use crate::api::simple_options::{
	build_base_options, clamp_thinking_budget_to_answer_room, resolve_sampling_params, thinking_budget_for_level,
};
use crate::api::transform_messages::transform_messages;
use crate::model_schema::{CacheRetention, ModelThinkingLevel, ThinkingLevel};
use crate::models::{calculate_cost, clamp_thinking_level};
use crate::types::{
	AssistantMessage, AssistantMessageEvent, ContentBlock, DoneReason, ErrorReason, Message, MessageContent, Model,
	SimpleStreamOptions, StopReason, StreamOptions, TextContent, ThinkingContent, Tool, ToolCall, TranscriptContext,
};
use crate::utils::diagnostics::now_ms;
use crate::utils::event_stream::{
	AssistantMessageEventStream, AssistantMessageEventStreamSender, create_assistant_message_event_stream,
};
use crate::utils::hash::short_hash;
use crate::utils::identity::get_identity_headers;
use crate::utils::openrouter::{
	OpenRouterCostDetails, OpenRouterUsageAccounting, apply_open_router_native_finish_reason,
	apply_open_router_reported_cost, flag_open_router_empty_stop, is_openrouter_model,
	read_open_router_native_finish_reason,
};
use crate::utils::provider_env::get_provider_env_value;
use crate::utils::sanitize::sanitize_surrogates;
use crate::utils::sse::SseDecoder;
use crate::utils::streaming_json::ToolCallArgumentsStream;
use crate::utils::text::{get_system_message_text, render_system_message_update};
use crate::utils::transcript::{
	TranscriptToolSupport, get_declared_tools, resolve_transcript, resolve_transcript_tools,
};

fn resolve_cache_retention(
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

fn has_header(headers: Option<&BTreeMap<String, Option<String>>>, name: &str) -> bool {
	headers.is_some_and(|headers| {
		headers.iter().any(|(key, value)| {
			key.eq_ignore_ascii_case(name) && value.as_deref().is_some_and(|value| !value.trim().is_empty())
		})
	})
}

fn get_client_api_key(
	provider: &str,
	api_key: Option<&str>,
	headers: Option<&BTreeMap<String, Option<String>>>,
) -> Result<String, String> {
	if let Some(api_key) = api_key {
		if !api_key.is_empty() {
			return Ok(api_key.to_string());
		}
	}
	if has_header(headers, "authorization") || has_header(headers, "cf-aig-authorization") {
		return Ok(String::from("unused"));
	}
	Err(format!("No API key for provider: {provider}"))
}

fn has_tool_history(messages: &[Message]) -> bool {
	messages.iter().any(|message| match message {
		Message::ToolResult(_) => true,
		Message::Assistant(assistant) => assistant
			.content
			.iter()
			.any(|block| matches!(block, ContentBlock::ToolCall(_))),
		_ => false,
	})
}

#[derive(Clone, Debug, Default)]
pub struct OpenAICompletionsOptions {
	pub stream: StreamOptions,
	pub tool_choice: Option<Value>,
	pub reasoning_effort: Option<String>,
	pub thinking_budgets: Option<crate::types::ThinkingBudgets>,
}

#[derive(Clone, Debug)]
pub struct ResolvedCompat {
	pub supports_store: bool,
	pub supports_developer_role: bool,
	pub supports_reasoning_effort: bool,
	pub supports_usage_in_streaming: bool,
	pub supports_finish_reason: bool,
	pub max_tokens_field: String,
	pub requires_tool_result_name: bool,
	pub requires_assistant_after_tool_result: bool,
	pub requires_non_null_assistant_content: bool,
	pub requires_tools_with_tool_history: bool,
	pub requires_thinking_as_text: bool,
	pub requires_reasoning_content_on_assistant_messages: bool,
	pub thinking_format: String,
	pub chat_template_kwargs: Map<String, Value>,
	pub chat_template_args: Map<String, Value>,
	pub zai_tool_stream: bool,
	pub thinking_token_budget_field: Option<String>,
	pub supports_strict_mode: bool,
	pub supports_open_ai_grammar_tools: bool,
	pub supports_mid_convo_system_messages: bool,
	pub supports_mid_convo_tool_additions: bool,
	pub cache_control_format: Option<String>,
	pub send_session_affinity_headers: bool,
	pub session_affinity_format: Option<String>,
	pub supports_long_cache_retention: bool,
	pub prompt_cache_key_mode: Option<String>,
	pub vllm_priority: Option<Value>,
	pub open_router_routing: Option<Value>,
	pub vercel_gateway_routing: Option<Value>,
}

fn detect_compat(model: &Model) -> ResolvedCompat {
	let provider = model.provider.as_str();
	let base_url = model.base_url.as_str();
	let is_zai = matches!(provider, "zai" | "zai-coding-cn")
		|| base_url.contains("api.z.ai")
		|| base_url.contains("open.bigmodel.cn");
	let is_together =
		provider == "together" || base_url.contains("api.together.ai") || base_url.contains("api.together.xyz");
	let is_moonshot = matches!(provider, "moonshotai" | "moonshotai-cn") || base_url.contains("api.moonshot.");
	let is_openrouter = provider == "openrouter" || base_url.contains("openrouter.ai");
	let is_cloudflare_workers = provider == "cloudflare-workers-ai" || base_url.contains("api.cloudflare.com");
	let is_cloudflare_gateway = provider == "cloudflare-ai-gateway" || base_url.contains("gateway.ai.cloudflare.com");
	let is_nvidia = provider == "nvidia" || base_url.contains("integrate.api.nvidia.com");
	let is_ant_ling = provider == "ant-ling" || base_url.contains("api.ant-ling.com");
	let is_cerebras = provider == "cerebras" || base_url.contains("cerebras.ai");
	let is_deepseek = provider == "deepseek" || base_url.to_lowercase().contains("deepseek.com");
	let is_non_standard = is_nvidia
		|| is_cerebras
		|| provider == "xai"
		|| base_url.contains("api.x.ai")
		|| is_together
		|| base_url.contains("chutes.ai")
		|| is_deepseek
		|| is_zai
		|| is_moonshot
		|| provider == "opencode"
		|| base_url.contains("opencode.ai")
		|| is_cloudflare_workers
		|| is_cloudflare_gateway
		|| is_ant_ling;
	let use_max_tokens = base_url.contains("chutes.ai")
		|| is_deepseek
		|| is_moonshot
		|| is_cloudflare_gateway
		|| is_together
		|| is_nvidia
		|| is_ant_ling
		|| is_zai;
	let is_grok = provider == "xai" || base_url.contains("api.x.ai");
	let is_openai = provider == "openai" || base_url.contains("api.openai.com");
	let cache_control_format =
		(provider == "openrouter" && model.id.starts_with("anthropic/")).then(|| String::from("anthropic"));
	ResolvedCompat {
		supports_store: !is_non_standard,
		supports_developer_role: is_openai,
		supports_reasoning_effort: !is_grok
			&& !is_zai
			&& !is_moonshot
			&& !is_together
			&& !is_cloudflare_gateway
			&& !is_nvidia
			&& !is_ant_ling,
		supports_usage_in_streaming: true,
		supports_finish_reason: true,
		max_tokens_field: if use_max_tokens {
			String::from("max_tokens")
		} else {
			String::from("max_completion_tokens")
		},
		requires_tool_result_name: false,
		requires_assistant_after_tool_result: false,
		requires_non_null_assistant_content: false,
		requires_tools_with_tool_history: false,
		requires_thinking_as_text: false,
		requires_reasoning_content_on_assistant_messages: is_deepseek,
		thinking_format: if is_deepseek || is_ant_ling {
			String::from("deepseek")
		} else if is_zai {
			String::from("zai")
		} else if is_together {
			String::from("together")
		} else if is_openrouter {
			String::from("openrouter")
		} else {
			String::from("openai")
		},
		chat_template_kwargs: Map::new(),
		chat_template_args: Map::new(),
		zai_tool_stream: false,
		thinking_token_budget_field: None,
		supports_strict_mode: false,
		supports_open_ai_grammar_tools: false,
		supports_mid_convo_system_messages: false,
		supports_mid_convo_tool_additions: false,
		cache_control_format,
		send_session_affinity_headers: is_openrouter,
		session_affinity_format: Some(String::from(if is_openrouter { "openrouter" } else { "openai" })),
		supports_long_cache_retention: !(is_together
			|| is_cloudflare_workers
			|| is_cloudflare_gateway
			|| is_nvidia
			|| is_ant_ling),
		prompt_cache_key_mode: None,
		vllm_priority: None,
		open_router_routing: None,
		vercel_gateway_routing: None,
	}
}

pub fn get_compat(model: &Model) -> ResolvedCompat {
	let detected = detect_compat(model);
	let Some(compat) = &model.compat else {
		return detected;
	};
	ResolvedCompat {
		supports_store: compat.supports_store.unwrap_or(detected.supports_store),
		supports_developer_role: compat
			.supports_developer_role
			.unwrap_or(detected.supports_developer_role),
		supports_reasoning_effort: compat
			.supports_reasoning_effort
			.unwrap_or(detected.supports_reasoning_effort),
		supports_usage_in_streaming: compat
			.supports_usage_in_streaming
			.unwrap_or(detected.supports_usage_in_streaming),
		supports_finish_reason: compat.supports_finish_reason.unwrap_or(detected.supports_finish_reason),
		max_tokens_field: compat.max_tokens_field.clone().unwrap_or(detected.max_tokens_field),
		requires_tool_result_name: compat
			.requires_tool_result_name
			.unwrap_or(detected.requires_tool_result_name),
		requires_assistant_after_tool_result: compat
			.requires_assistant_after_tool_result
			.unwrap_or(detected.requires_assistant_after_tool_result),
		requires_non_null_assistant_content: compat
			.requires_non_null_assistant_content
			.unwrap_or(detected.requires_non_null_assistant_content),
		requires_tools_with_tool_history: compat
			.requires_tools_with_tool_history
			.unwrap_or(detected.requires_tools_with_tool_history),
		requires_thinking_as_text: compat
			.requires_thinking_as_text
			.unwrap_or(detected.requires_thinking_as_text),
		requires_reasoning_content_on_assistant_messages: compat
			.requires_reasoning_content_on_assistant_messages
			.unwrap_or(detected.requires_reasoning_content_on_assistant_messages),
		thinking_format: match compat.thinking_format.as_deref() {
			Some("ant-ling") => String::from("deepseek"),
			Some(value) => value.to_string(),
			None => detected.thinking_format,
		},
		chat_template_kwargs: compat
			.chat_template_kwargs
			.as_ref()
			.and_then(Value::as_object)
			.cloned()
			.unwrap_or(detected.chat_template_kwargs),
		chat_template_args: compat
			.chat_template_args
			.as_ref()
			.and_then(Value::as_object)
			.cloned()
			.unwrap_or(detected.chat_template_args),
		zai_tool_stream: compat.zai_tool_stream.unwrap_or(detected.zai_tool_stream),
		thinking_token_budget_field: compat
			.thinking_token_budget_field
			.clone()
			.or_else(|| {
				compat
					.supports_thinking_token_budget
					.unwrap_or(false)
					.then(|| String::from("thinking_token_budget"))
			})
			.or(detected.thinking_token_budget_field),
		supports_strict_mode: compat.supports_strict_mode.unwrap_or(detected.supports_strict_mode),
		supports_open_ai_grammar_tools: compat
			.supports_open_ai_grammar_tools
			.unwrap_or(detected.supports_open_ai_grammar_tools),
		supports_mid_convo_system_messages: compat
			.supports_mid_convo_system_messages
			.unwrap_or(detected.supports_mid_convo_system_messages),
		supports_mid_convo_tool_additions: compat
			.supports_mid_convo_tool_additions
			.unwrap_or(detected.supports_mid_convo_tool_additions),
		cache_control_format: compat.cache_control_format.clone().or(detected.cache_control_format),
		send_session_affinity_headers: compat
			.send_session_affinity_headers
			.unwrap_or(detected.send_session_affinity_headers),
		session_affinity_format: compat
			.session_affinity_format
			.clone()
			.or(detected.session_affinity_format),
		supports_long_cache_retention: compat
			.supports_long_cache_retention
			.unwrap_or(detected.supports_long_cache_retention),
		prompt_cache_key_mode: compat.prompt_cache_key_mode.clone(),
		vllm_priority: compat.vllm_priority.clone(),
		open_router_routing: compat.open_router_routing.clone(),
		vercel_gateway_routing: compat.vercel_gateway_routing.clone(),
	}
}

fn js_number(value: f64) -> Value {
	if value.fract() == 0.0 && value.abs() < 9_007_199_254_740_992.0 {
		json!(value as i64)
	} else {
		json!(value)
	}
}

fn reasoning_effort_mapped(model: &Model, effort: &str) -> Value {
	let mapped = model
		.thinking_level_map
		.as_ref()
		.and_then(|map| map.get(model_thinking_level(effort)));
	match mapped {
		Some(Some(value)) => json!(value),
		_ => json!(effort),
	}
}

fn model_thinking_level(level: &str) -> ModelThinkingLevel {
	match level {
		"minimal" => ModelThinkingLevel::Minimal,
		"low" => ModelThinkingLevel::Low,
		"medium" => ModelThinkingLevel::Medium,
		"high" => ModelThinkingLevel::High,
		"xhigh" => ModelThinkingLevel::Xhigh,
		"max" => ModelThinkingLevel::Max,
		_ => ModelThinkingLevel::Off,
	}
}

fn compat_cache_control(compat: &ResolvedCompat, cache_retention: CacheRetention) -> Option<Value> {
	if compat.cache_control_format.as_deref() != Some("anthropic") || cache_retention == CacheRetention::None {
		return None;
	}
	let mut control = Map::new();
	control.insert(String::from("type"), json!("ephemeral"));
	if cache_retention == CacheRetention::Long && compat.supports_long_cache_retention {
		control.insert(String::from("ttl"), json!("1h"));
	}
	Some(Value::Object(control))
}

fn add_cache_control_to_text_content(message: &mut Map<String, Value>, control: &Value) -> bool {
	let Some(content) = message.get_mut("content") else {
		return false;
	};
	match content {
		Value::String(text) => {
			if text.is_empty() {
				return false;
			}
			let text = std::mem::take(text);
			*content = json!([{ "type": "text", "text": text, "cache_control": control }]);
			true
		}
		Value::Array(parts) => {
			for part in parts.iter_mut().rev() {
				if part.get("type").and_then(Value::as_str) == Some("text") {
					part.as_object_mut()
						.expect("object")
						.insert(String::from("cache_control"), control.clone());
					return true;
				}
			}
			false
		}
		_ => false,
	}
}

fn apply_anthropic_cache_control(messages: &mut [Value], tools: Option<&mut Vec<Value>>, control: &Value) {
	for message in messages.iter_mut() {
		let role = message.get("role").and_then(Value::as_str).unwrap_or_default();
		if role == "system" || role == "developer" {
			add_cache_control_to_text_content(message.as_object_mut().expect("object"), control);
			break;
		}
	}
	if let Some(tools) = tools {
		if let Some(last) = tools.last_mut() {
			last.as_object_mut()
				.expect("object")
				.insert(String::from("cache_control"), control.clone());
		}
	}
	for message in messages.iter_mut().rev() {
		let role = message.get("role").and_then(Value::as_str).unwrap_or_default();
		if matches!(role, "user" | "assistant" | "tool")
			&& add_cache_control_to_text_content(message.as_object_mut().expect("object"), control)
		{
			return;
		}
	}
}

fn normalize_completions_tool_call_id(id: &str, model: &Model) -> String {
	if let Some(separator) = id.find('|') {
		let call_id: String = id[..separator]
			.chars()
			.map(|c| {
				if c.is_ascii_alphanumeric() || c == '_' || c == '-' {
					c
				} else {
					'_'
				}
			})
			.collect();
		let item_id: String = id[separator + 1..]
			.chars()
			.map(|c| {
				if c.is_ascii_alphanumeric() || c == '_' || c == '-' {
					c
				} else {
					'_'
				}
			})
			.collect();
		let combined = if item_id.is_empty() {
			call_id.clone()
		} else {
			format!("{call_id}_{item_id}")
		};
		if combined.chars().count() <= 40 {
			return combined;
		}
		let hash: String = short_hash(id);
		let hash = hash.chars().take(8).collect::<String>();
		let prefix: String = call_id
			.chars()
			.take(40usize.saturating_sub(hash.len() + 1).max(1))
			.collect();
		return format!("{prefix}_{hash}");
	}
	if model.provider == "openai" {
		return id.chars().take(40).collect();
	}
	id.to_string()
}

pub fn convert_messages(
	model: &Model,
	context: &TranscriptContext,
	compat: &ResolvedCompat,
	grammar_tool_input_properties: &BTreeMap<String, String>,
) -> Vec<Value> {
	let normalized = resolve_transcript(context, compat.supports_mid_convo_system_messages);
	let transformed = transform_messages(
		&normalized.messages,
		model,
		Some(&|id: &str, model: &Model, _source: &AssistantMessage| normalize_completions_tool_call_id(id, model)),
	);
	let tool_support = if compat.supports_mid_convo_system_messages && compat.supports_mid_convo_tool_additions {
		TranscriptToolSupport::Additions
	} else {
		TranscriptToolSupport::None
	};
	let transcript_tools = resolve_transcript_tools(&normalized.messages, tool_support);
	let instruction_role = if model.reasoning && compat.supports_developer_role {
		"developer"
	} else {
		"system"
	};

	let mut params: Vec<Value> = Vec::new();
	let mut last_role = String::new();
	let mut system_index = 0usize;
	let mut index = 0usize;
	while index < transformed.len() {
		let message = &transformed[index];
		if compat.requires_assistant_after_tool_result
			&& last_role == "toolResult"
			&& matches!(message, Message::User(_))
		{
			params.push(json!({ "role": "assistant", "content": "I have processed the tool results." }));
		}
		match message {
			Message::System(system) => {
				let added_tools = if system_index >= transcript_tools.folded_system_messages {
					system.tools_added.clone().unwrap_or_default()
				} else {
					Vec::new()
				};
				system_index += 1;
				if !added_tools.is_empty() {
					params.push(json!({ "role": "system", "tools": convert_tools(&added_tools, compat) }));
				}
				let text = if index == 0 {
					get_system_message_text(system)
				} else {
					render_system_message_update(system)
				};
				if !text.is_empty() {
					params.push(json!({ "role": instruction_role, "content": sanitize_surrogates(&text) }));
				}
			}
			Message::User(user) => match &user.content {
				MessageContent::Text(text) => {
					params.push(json!({ "role": "user", "content": sanitize_surrogates(text) }))
				}
				MessageContent::Blocks(blocks) => {
					let content: Vec<Value> = blocks
						.iter()
						.filter(|block| match block {
							ContentBlock::Text(text) => !text.text.is_empty(),
							_ => true,
						})
						.filter_map(|block| match block {
							ContentBlock::Text(text) => {
								Some(json!({ "type": "text", "text": sanitize_surrogates(&text.text) }))
							}
							ContentBlock::Image(image) => Some(json!({
								"type": "image_url",
								"image_url": { "url": format!("data:{};base64,{}", image.mime_type, image.data) },
							})),
							_ => None,
						})
						.collect();
					if !content.is_empty() {
						params.push(json!({ "role": "user", "content": content }));
					}
				}
			},
			Message::Assistant(assistant) => {
				let mut assistant_message = Map::new();
				assistant_message.insert(String::from("role"), json!("assistant"));
				assistant_message.insert(
					String::from("content"),
					if compat.requires_assistant_after_tool_result || compat.requires_non_null_assistant_content {
						json!("")
					} else {
						Value::Null
					},
				);
				let text_parts: Vec<String> = assistant
					.content
					.iter()
					.filter_map(|block| match block {
						ContentBlock::Text(text) if !text.text.trim().is_empty() => {
							Some(sanitize_surrogates(&text.text))
						}
						_ => None,
					})
					.collect();
				let assistant_text = text_parts.join("");
				let thinking: Vec<&ThinkingContent> = assistant
					.content
					.iter()
					.filter_map(|block| match block {
						ContentBlock::Thinking(thinking) => Some(thinking),
						_ => None,
					})
					.collect();
				let tool_calls: Vec<ToolCall> = assistant
					.content
					.iter()
					.filter_map(|block| match block {
						ContentBlock::ToolCall(call) => Some(call.clone()),
						_ => None,
					})
					.collect();
				let reasoning_replay = resolve_reasoning_replay(&thinking, &tool_calls);
				let non_empty: Vec<&&ThinkingContent> = thinking
					.iter()
					.filter(|block| !block.thinking.trim().is_empty())
					.collect();
				if !non_empty.is_empty() {
					if compat.requires_thinking_as_text {
						let thinking_text = non_empty
							.iter()
							.map(|block| sanitize_surrogates(&block.thinking))
							.collect::<Vec<_>>()
							.join("\n\n");
						let mut content = vec![json!({ "type": "text", "text": thinking_text })];
						content.extend(text_parts.iter().map(|text| json!({ "type": "text", "text": text })));
						assistant_message.insert(String::from("content"), Value::Array(content));
					} else {
						if !assistant_text.is_empty() {
							assistant_message.insert(String::from("content"), json!(assistant_text));
						}
						if !matches!(reasoning_replay, Some(CompletionsThinkingSignature::Details(_))) {
							if let Some(CompletionsThinkingSignature::Field(field)) = &reasoning_replay {
								let field = if model.provider == "opencode-go" && field == "reasoning" {
									"reasoning_content"
								} else {
									field.as_str()
								};
								let text = non_empty
									.iter()
									.map(|block| block.thinking.as_str())
									.collect::<Vec<_>>()
									.join("\n");
								assistant_message.insert(field.to_string(), json!(text));
							}
						}
					}
				} else if !assistant_text.is_empty() {
					assistant_message.insert(String::from("content"), json!(assistant_text));
				}

				if !tool_calls.is_empty() {
					let converted: Vec<Value> = tool_calls
						.iter()
						.map(|call| {
							if let Some(property) = grammar_tool_input_properties.get(&call.name) {
								let input =
									get_grammar_tool_input(&call.name, &call.arguments, property).unwrap_or_default();
								json!({
									"id": call.id,
									"type": "custom",
									"custom": { "name": call.name, "input": sanitize_surrogates(&input) },
								})
							} else {
								json!({
									"id": call.id,
									"type": "function",
									"function": {
										"name": call.name,
										"arguments": Value::Object(call.arguments.clone()).to_string(),
									},
								})
							}
						})
						.collect();
					assistant_message.insert(String::from("tool_calls"), Value::Array(converted));
				}
				match &reasoning_replay {
					Some(CompletionsThinkingSignature::Details(details)) => {
						assistant_message.insert(String::from("reasoning_details"), Value::Array(details.clone()));
					}
					Some(CompletionsThinkingSignature::Opaque { opaque, .. }) => {
						assistant_message.insert(String::from("reasoning_opaque"), json!(opaque));
					}
					_ => {}
				}
				if compat.requires_reasoning_content_on_assistant_messages
					&& model.reasoning
					&& !assistant_message.contains_key("reasoning_content")
				{
					assistant_message.insert(String::from("reasoning_content"), json!(""));
				}
				let content = assistant_message.get("content").cloned().unwrap_or(Value::Null);
				let has_content = match &content {
					Value::String(text) => !text.is_empty(),
					Value::Array(items) => !items.is_empty(),
					_ => false,
				};
				if !has_content && !assistant_message.contains_key("tool_calls") {
					index += 1;
					continue;
				}
				params.push(Value::Object(assistant_message));
			}
			Message::ToolResult(_) => {
				let mut image_blocks: Vec<Value> = Vec::new();
				let mut next = index;
				while next < transformed.len() {
					let Message::ToolResult(result) = &transformed[next] else {
						break;
					};
					let text_result = result
						.content
						.iter()
						.filter_map(|block| match block {
							ContentBlock::Text(text) => Some(text.text.as_str()),
							_ => None,
						})
						.collect::<Vec<_>>()
						.join("\n");
					let has_images = result
						.content
						.iter()
						.any(|block| matches!(block, ContentBlock::Image(_)));
					let has_text = !text_result.trim().is_empty();
					let tool_result_text = if has_text {
						text_result
					} else if has_images {
						String::from("(see attached image)")
					} else {
						String::from("(no tool output)")
					};
					let mut tool_message = Map::new();
					tool_message.insert(String::from("role"), json!("tool"));
					tool_message.insert(String::from("content"), json!(sanitize_surrogates(&tool_result_text)));
					tool_message.insert(String::from("tool_call_id"), json!(result.tool_call_id));
					if compat.requires_tool_result_name && !result.tool_name.is_empty() {
						tool_message.insert(String::from("name"), json!(result.tool_name));
					}
					params.push(Value::Object(tool_message));
					if has_images && model.input.contains(&crate::model_schema::ModelInputModality::Image) {
						for block in &result.content {
							if let ContentBlock::Image(image) = block {
								image_blocks.push(json!({
									"type": "image_url",
									"image_url": { "url": format!("data:{};base64,{}", image.mime_type, image.data) },
								}));
							}
						}
					}
					next += 1;
				}
				index = next - 1;
				if !image_blocks.is_empty() {
					if compat.requires_assistant_after_tool_result {
						params.push(json!({ "role": "assistant", "content": "I have processed the tool results." }));
					}
					let mut content = vec![json!({ "type": "text", "text": "Attached image(s) from tool result:" })];
					content.extend(image_blocks);
					params.push(json!({ "role": "user", "content": content }));
					last_role = String::from("user");
				} else {
					last_role = String::from("toolResult");
				}
				index += 1;
				continue;
			}
		}
		last_role = match message {
			Message::System(_) => String::from("system"),
			Message::User(_) => String::from("user"),
			Message::Assistant(_) => String::from("assistant"),
			Message::ToolResult(_) => String::from("toolResult"),
		};
		index += 1;
	}
	params
}

fn resolve_reasoning_replay(
	thinking_blocks: &[&ThinkingContent],
	tool_calls: &[ToolCall],
) -> Option<CompletionsThinkingSignature> {
	let signatures: Vec<Option<CompletionsThinkingSignature>> = thinking_blocks
		.iter()
		.map(|block| decode_thinking_signature(block.thinking_signature.as_deref()))
		.collect();
	if let Some(details) = signatures.iter().flatten().find_map(|signature| match signature {
		CompletionsThinkingSignature::Details(details) => Some(CompletionsThinkingSignature::Details(details.clone())),
		_ => None,
	}) {
		return Some(details);
	}
	let legacy: Vec<Value> = tool_calls
		.iter()
		.filter_map(|call| decode_legacy_tool_call_reasoning_detail(call.thought_signature.as_deref()))
		.collect();
	if !legacy.is_empty() {
		return Some(CompletionsThinkingSignature::Details(legacy));
	}
	if let Some(opaque) = signatures.iter().flatten().rev().find_map(|signature| match signature {
		CompletionsThinkingSignature::Opaque { field, opaque } => Some(CompletionsThinkingSignature::Opaque {
			field: field.clone(),
			opaque: opaque.clone(),
		}),
		_ => None,
	}) {
		return Some(opaque);
	}
	let first_with_text = thinking_blocks
		.iter()
		.position(|block| !block.thinking.trim().is_empty())
		.and_then(|index| signatures.get(index).cloned().flatten());
	match first_with_text {
		Some(signature @ CompletionsThinkingSignature::Field(_)) => Some(signature),
		_ => None,
	}
}

fn convert_tools(tools: &[Tool], compat: &ResolvedCompat) -> Vec<Value> {
	tools
		.iter()
		.filter_map(|tool| {
			if let Ok(Some(grammar)) = resolve_grammar_constrained_sampling(tool, compat.supports_open_ai_grammar_tools)
			{
				return Some(json!({
					"type": "custom",
					"custom": {
						"name": tool.name,
						"description": tool.description,
						"format": {
							"type": "grammar",
							"grammar": {
								"syntax": match grammar.format {
									crate::api::constrained_sampling::GrammarFormat::Lark => "lark",
									crate::api::constrained_sampling::GrammarFormat::Regex => "regex",
								},
								"definition": grammar.definition,
							},
						},
					},
				}));
			}
			let strict = resolve_json_schema_strict_sampling(tool, compat.supports_strict_mode, None)
				.ok()
				.flatten();
			let parameters = get_json_schema_tool_parameters(tool, strict);
			let mut function = Map::new();
			function.insert(String::from("name"), json!(tool.name));
			function.insert(String::from("description"), json!(tool.description));
			function.insert(String::from("parameters"), parameters);
			if compat.supports_strict_mode {
				function.insert(String::from("strict"), json!(strict.unwrap_or(false)));
			}
			Some(json!({ "type": "function", "function": Value::Object(function) }))
		})
		.collect()
}

fn build_chat_template_values(
	model: &Model,
	options: &OpenAICompletionsOptions,
	values: &Map<String, Value>,
	thinking_budget: Option<f64>,
) -> Option<Map<String, Value>> {
	let mut resolved = Map::new();
	for (key, value) in values {
		let result = match value {
			Value::Object(object) => {
				let effort = options.reasoning_effort.as_deref();
				if effort.is_none() && object.get("omitWhenOff").and_then(Value::as_bool) == Some(true) {
					None
				} else if object.get("$var").and_then(Value::as_str) == Some("thinking.enabled") {
					Some(json!(effort.is_some()))
				} else if object.get("$var").and_then(Value::as_str) == Some("thinking.budget") {
					thinking_budget.map(js_number)
				} else {
					let mapped = effort.map(|effort| reasoning_effort_mapped(model, effort));
					match mapped {
						Some(Value::String(text)) => Some(json!(text)),
						_ => effort.map(|effort| json!(effort)),
					}
				}
			}
			other => Some(other.clone()),
		};
		if let Some(result) = result {
			resolved.insert(key.clone(), result);
		}
	}
	(!resolved.is_empty()).then_some(resolved)
}

/// Build a Chat Completions request body.
#[allow(clippy::too_many_arguments)]
pub fn build_params(
	model: &Model,
	context: &TranscriptContext,
	options: &OpenAICompletionsOptions,
	compat: &ResolvedCompat,
	cache_retention: CacheRetention,
	grammar_tool_input_properties: &BTreeMap<String, String>,
) -> Result<Value, String> {
	let tool_support = if compat.supports_mid_convo_system_messages && compat.supports_mid_convo_tool_additions {
		TranscriptToolSupport::Additions
	} else {
		TranscriptToolSupport::None
	};
	let transcript_tools = resolve_transcript_tools(&context.messages, tool_support);
	let mut messages = convert_messages(model, context, compat, grammar_tool_input_properties);
	let cache_control = compat_cache_control(compat, cache_retention);
	let prompt_cache_key_mode = compat.prompt_cache_key_mode.as_deref().unwrap_or("auto");
	let supports_prompt_cache_key = prompt_cache_key_mode == "enabled"
		|| (prompt_cache_key_mode == "auto"
			&& (model.base_url.contains("api.openai.com")
				|| (cache_retention == CacheRetention::Long && compat.supports_long_cache_retention)));

	let mut params = Map::new();
	params.insert(String::from("model"), json!(model.id));
	params.insert(String::from("messages"), Value::Array(messages.clone()));
	params.insert(String::from("stream"), json!(true));
	if cache_retention != CacheRetention::None && supports_prompt_cache_key {
		if let Some(key) = clamp_open_ai_prompt_cache_key(options.stream.session_id.as_deref()) {
			params.insert(String::from("prompt_cache_key"), json!(key));
		}
	}
	if cache_retention == CacheRetention::Long && compat.supports_long_cache_retention {
		params.insert(String::from("prompt_cache_retention"), json!("24h"));
	}
	if compat.supports_usage_in_streaming {
		params.insert(String::from("stream_options"), json!({ "include_usage": true }));
	}
	if compat.supports_store {
		params.insert(String::from("store"), json!(false));
	}
	if let Some(max_tokens) = options.stream.max_tokens {
		params.insert(compat.max_tokens_field.clone(), js_number(max_tokens));
	}
	if let Some(temperature) = options.stream.temperature {
		params.insert(String::from("temperature"), js_number(temperature));
	}
	let mut tools: Option<Vec<Value>> = None;
	if !transcript_tools.request_tools.is_empty() {
		let converted = convert_tools(&transcript_tools.request_tools, compat);
		params.insert(String::from("tools"), Value::Array(converted.clone()));
		if compat.zai_tool_stream {
			params.insert(String::from("tool_stream"), json!(true));
		}
		tools = Some(converted);
	} else if compat.requires_tools_with_tool_history && has_tool_history(&context.messages) {
		params.insert(String::from("tools"), json!([]));
	}
	if let Some(control) = &cache_control {
		apply_anthropic_cache_control(&mut messages, tools.as_mut(), control);
		params.insert(String::from("messages"), Value::Array(messages));
		if let Some(tools) = &tools {
			params.insert(String::from("tools"), Value::Array(tools.clone()));
		}
	}
	if let Some(tool_choice) = &options.tool_choice {
		params.insert(String::from("tool_choice"), tool_choice.clone());
	}
	if let Some(priority) = &compat.vllm_priority {
		params.insert(String::from("priority"), priority.clone());
	}

	let thinking_budget = resolve_clamped_thinking_budget(model, options, &params);
	let effort = options.reasoning_effort.as_deref();
	if model.reasoning {
		match compat.thinking_format.as_str() {
			"zai" => {
				params.insert(
					String::from("thinking"),
					if effort.is_some() {
						json!({ "type": "enabled", "clear_thinking": false })
					} else {
						json!({ "type": "disabled" })
					},
				);
				if effort.is_some() && compat.supports_reasoning_effort {
					params.insert(
						String::from("reasoning_effort"),
						reasoning_effort_mapped(model, effort.unwrap_or_default()),
					);
				}
			}
			"qwen" => {
				params.insert(String::from("enable_thinking"), json!(effort.is_some()));
				if effort.is_some() && compat.supports_reasoning_effort {
					params.insert(
						String::from("reasoning_effort"),
						reasoning_effort_mapped(model, effort.unwrap_or_default()),
					);
				}
			}
			"qwen-chat-template" => {
				params.insert(
					String::from("chat_template_kwargs"),
					json!({ "enable_thinking": effort.is_some(), "preserve_thinking": true }),
				);
			}
			"chat-template" => {
				if let Some(values) =
					build_chat_template_values(model, options, &compat.chat_template_kwargs, thinking_budget)
				{
					params.insert(String::from("chat_template_kwargs"), Value::Object(values));
				}
			}
			"baseten" => {
				if let Some(values) =
					build_chat_template_values(model, options, &compat.chat_template_args, thinking_budget)
				{
					params.insert(String::from("chat_template_args"), Value::Object(values));
				}
				if compat.supports_reasoning_effort {
					let effort_value = effort.map(|effort| reasoning_effort_mapped(model, effort));
					if let Some(Value::String(text)) = effort_value {
						params.insert(String::from("reasoning_effort"), json!(text));
					}
				}
			}
			"deepseek" => {
				if effort.is_some() {
					params.insert(String::from("thinking"), json!({ "type": "enabled" }));
				} else if model
					.thinking_level_map
					.as_ref()
					.and_then(|map| map.get(ModelThinkingLevel::Off))
					!= Some(None)
				{
					params.insert(String::from("thinking"), json!({ "type": "disabled" }));
				}
				if effort.is_some() && compat.supports_reasoning_effort {
					params.insert(
						String::from("reasoning_effort"),
						reasoning_effort_mapped(model, effort.unwrap_or_default()),
					);
				}
			}
			"openrouter" => {
				if let Some(effort) = effort {
					params.insert(
						String::from("reasoning"),
						json!({ "effort": reasoning_effort_mapped(model, effort) }),
					);
				} else if model
					.thinking_level_map
					.as_ref()
					.and_then(|map| map.get(ModelThinkingLevel::Off))
					!= Some(None)
				{
					let off = model
						.thinking_level_map
						.as_ref()
						.and_then(|map| map.get(ModelThinkingLevel::Off))
						.flatten()
						.unwrap_or("none");
					params.insert(String::from("reasoning"), json!({ "effort": off }));
				}
			}
			"together" => {
				params.insert(String::from("reasoning"), json!({ "enabled": effort.is_some() }));
				if effort.is_some() && compat.supports_reasoning_effort {
					params.insert(
						String::from("reasoning_effort"),
						reasoning_effort_mapped(model, effort.unwrap_or_default()),
					);
				}
			}
			"string-thinking" => {
				if let Some(effort) = effort {
					params.insert(String::from("thinking"), reasoning_effort_mapped(model, effort));
				} else if model
					.thinking_level_map
					.as_ref()
					.and_then(|map| map.get(ModelThinkingLevel::Off))
					!= Some(None)
				{
					let off = model
						.thinking_level_map
						.as_ref()
						.and_then(|map| map.get(ModelThinkingLevel::Off))
						.flatten()
						.unwrap_or("none");
					params.insert(String::from("thinking"), json!(off));
				}
			}
			_ => {
				if let Some(effort) = effort {
					if compat.supports_reasoning_effort {
						params.insert(String::from("reasoning_effort"), reasoning_effort_mapped(model, effort));
					}
				} else if compat.supports_reasoning_effort {
					if let Some(off) = model
						.thinking_level_map
						.as_ref()
						.and_then(|map| map.get(ModelThinkingLevel::Off))
						.flatten()
					{
						params.insert(String::from("reasoning_effort"), json!(off));
					}
				}
			}
		}
	}
	if let (Some(field), Some(budget)) = (&compat.thinking_token_budget_field, thinking_budget) {
		params.insert(field.clone(), js_number(budget));
	}
	if let Some(routing) = &compat.open_router_routing {
		params.insert(String::from("provider"), routing.clone());
	}
	if let Some(routing) = &compat.vercel_gateway_routing {
		let only = routing.get("only").cloned().filter(|value| !value.is_null());
		let order = routing.get("order").cloned().filter(|value| !value.is_null());
		if only.is_some() || order.is_some() {
			let mut gateway = Map::new();
			if let Some(only) = only {
				gateway.insert(String::from("only"), only);
			}
			if let Some(order) = order {
				gateway.insert(String::from("order"), order);
			}
			params.insert(
				String::from("providerOptions"),
				json!({ "gateway": Value::Object(gateway) }),
			);
		}
	}
	if let Some(sampling) = resolve_sampling_params(
		model,
		model_thinking_level(effort.unwrap_or("off")),
		options.stream.sampling_params.as_ref(),
	) {
		for (key, value) in sampling {
			params.insert(key, value);
		}
	}
	Ok(Value::Object(params))
}

fn resolve_clamped_thinking_budget(
	model: &Model,
	options: &OpenAICompletionsOptions,
	params: &Map<String, Value>,
) -> Option<f64> {
	let effort = options.reasoning_effort.as_deref()?;
	if !model.reasoning {
		return None;
	}
	let ceiling = params
		.get("max_tokens")
		.or_else(|| params.get("max_completion_tokens"))
		.and_then(Value::as_f64)
		.unwrap_or(model.max_tokens);
	let budget = clamp_thinking_budget_to_answer_room(
		thinking_budget_for_level(thinking_level_from_str(effort), options.thinking_budgets.as_ref()),
		ceiling,
	);
	(budget > 0.0).then_some(budget)
}

fn thinking_level_from_str(level: &str) -> ThinkingLevel {
	match level {
		"minimal" => ThinkingLevel::Minimal,
		"low" => ThinkingLevel::Low,
		"medium" => ThinkingLevel::Medium,
		"xhigh" => ThinkingLevel::Xhigh,
		"max" => ThinkingLevel::Max,
		_ => ThinkingLevel::High,
	}
}

fn parse_chunk_usage(raw: &Value, model: &Model) -> crate::types::Usage {
	let prompt_tokens = raw.get("prompt_tokens").and_then(Value::as_f64).unwrap_or(0.0);
	let prompt_details = raw.get("prompt_tokens_details");
	let cache_read = prompt_details
		.and_then(|details| details.get("cached_tokens"))
		.and_then(Value::as_f64)
		.or_else(|| raw.get("prompt_cache_hit_tokens").and_then(Value::as_f64))
		.or_else(|| raw.get("cached_tokens").and_then(Value::as_f64))
		.unwrap_or(0.0);
	let cache_write = prompt_details
		.and_then(|details| details.get("cache_write_tokens"))
		.and_then(Value::as_f64)
		.unwrap_or(0.0);
	let input = (prompt_tokens - cache_read - cache_write).max(0.0);
	let output = raw.get("completion_tokens").and_then(Value::as_f64).unwrap_or(0.0);
	let reasoning = raw
		.get("completion_tokens_details")
		.and_then(|details| details.get("reasoning_tokens"))
		.and_then(Value::as_f64)
		.or_else(|| raw.get("reasoning_tokens").and_then(Value::as_f64))
		.unwrap_or(0.0);
	let mut usage = crate::types::Usage {
		input,
		output,
		cache_read,
		cache_write,
		reasoning: Some(reasoning),
		total_tokens: input + output + cache_read + cache_write,
		..crate::types::Usage::zero()
	};
	calculate_cost(model, &mut usage);
	if is_openrouter_model(&model.provider, &model.base_url) {
		let cost = raw.get("cost").and_then(Value::as_f64);
		let is_byok = raw.get("is_byok").and_then(Value::as_bool);
		let cost_details = raw
			.get("cost_details")
			.and_then(Value::as_object)
			.map(|details| OpenRouterCostDetails {
				upstream_inference_cost: details.get("upstream_inference_cost").and_then(Value::as_f64),
				upstream_inference_prompt_cost: details.get("upstream_inference_prompt_cost").and_then(Value::as_f64),
				upstream_inference_completions_cost: details
					.get("upstream_inference_completions_cost")
					.and_then(Value::as_f64),
				server_tool_cost: details.get("server_tool_cost").and_then(Value::as_f64),
			});
		apply_open_router_reported_cost(
			&mut usage,
			&OpenRouterUsageAccounting {
				cost,
				is_byok,
				cost_details,
			},
		);
	}
	usage
}

fn map_stop_reason(reason: Option<&str>) -> (StopReason, Option<String>) {
	match reason {
		None => (StopReason::Stop, None),
		Some("stop") | Some("end") => (StopReason::Stop, None),
		Some("length") => (StopReason::Length, None),
		Some("function_call") | Some("tool_calls") => (StopReason::ToolUse, None),
		Some("content_filter") => (
			StopReason::Error,
			Some(String::from("Provider finish_reason: content_filter")),
		),
		Some("network_error") => (
			StopReason::Error,
			Some(String::from("Provider finish_reason: network_error")),
		),
		Some(other) => (StopReason::Error, Some(format!("Provider finish_reason: {other}"))),
	}
}

enum ToolInput {
	Json(ToolCallArgumentsStream),
	Custom {
		property: String,
		buffer: GrammarToolInputJsonBuffer,
	},
}

/// Streams a Chat Completions request.
pub fn stream(
	model: &Model,
	context: &TranscriptContext,
	options: Option<OpenAICompletionsOptions>,
) -> AssistantMessageEventStream {
	let (mut sender, stream) = create_assistant_message_event_stream();
	let model = model.clone();
	let context = context.clone();
	let options = options.unwrap_or_default();
	tokio::spawn(async move {
		if let Err(message) = run_stream(&model, &context, &options, &mut sender).await {
			let aborted = options
				.stream
				.cancel
				.as_ref()
				.is_some_and(CancellationToken::is_cancelled);
			let mut output = AssistantMessage {
				api: model.api.clone(),
				provider: model.provider.clone(),
				model: model.id.clone(),
				stop_reason: if aborted {
					StopReason::Aborted
				} else {
					StopReason::Error
				},
				timestamp: now_ms(),
				..AssistantMessage::default()
			};
			output.error_message = Some(message);
			sender.push(AssistantMessageEvent::Error {
				reason: if aborted {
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
	options: &OpenAICompletionsOptions,
	sender: &mut AssistantMessageEventStreamSender,
) -> Result<(), String> {
	let compat = get_compat(model);
	let normalized = resolve_transcript(context, compat.supports_mid_convo_system_messages);
	let api_key = get_client_api_key(
		model.provider.as_str(),
		options.stream.api_key.as_deref(),
		options.stream.headers.as_ref(),
	)?;
	let grammar_properties = create_grammar_tool_input_properties(
		Some(&get_declared_tools(&normalized.messages)),
		compat.supports_open_ai_grammar_tools,
	)?;
	let cache_retention = resolve_cache_retention(options.stream.cache_retention, options.stream.env.as_ref());
	let params = build_params(
		model,
		&normalized,
		options,
		&compat,
		cache_retention,
		&grammar_properties,
	)?;
	let params = options.stream.transform_payload(model, params).await?;
	let url = format!("{}/chat/completions", model.base_url.trim_end_matches('/'));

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
	if model.provider == "github-copilot" {
		let has_images = has_copilot_vision_input(&normalized.messages);
		for (name, value) in build_copilot_dynamic_headers(&normalized.messages, has_images) {
			headers.insert(name, value);
		}
	}
	if let Some(session_id) = options.stream.session_id.as_deref() {
		if compat.send_session_affinity_headers {
			if compat.session_affinity_format.as_deref() == Some("openrouter") {
				headers.insert(String::from("x-session-id"), session_id.to_string());
			} else {
				if compat.session_affinity_format.as_deref() == Some("openai") {
					headers.insert(String::from("session_id"), session_id.to_string());
				}
				headers.insert(String::from("x-client-request-id"), session_id.to_string());
				headers.insert(String::from("x-session-affinity"), session_id.to_string());
			}
		}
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
	if api_key != "unused" {
		headers.insert(String::from("authorization"), format!("Bearer {api_key}"));
	}

	let client = reqwest::Client::builder()
		.timeout(std::time::Duration::from_millis(
			options.stream.timeout_ms.unwrap_or(600_000),
		))
		.build()
		.map_err(|error| error.to_string())?;
	let body = serde_json::to_string(&params).map_err(|error| error.to_string())?;
	let retry = RetryOptions {
		max_retries: options.stream.max_retries.unwrap_or(0),
		max_retry_delay_ms: options.stream.max_retry_delay_ms.map(|value| value as f64),
		cancel: options.stream.cancel.clone(),
		..RetryOptions::default()
	}
	.with_stream_hooks(&options.stream, model);
	let send_headers = headers.clone();
	let send_client = client.clone();
	let send_url = url.clone();
	let response = send_with_retry(
		|| {
			let mut request = send_client
				.post(&send_url)
				.header("content-type", "application/json")
				.header("accept", "text/event-stream")
				.body(body.clone());
			for (name, value) in &send_headers {
				request = request.header(name, value);
			}
			request
		},
		&retry,
	)
	.await
	.map_err(|error| error.message)?;

	let mut output = AssistantMessage {
		api: model.api.clone(),
		provider: model.provider.clone(),
		model: model.id.clone(),
		usage: crate::types::Usage::zero(),
		stop_reason: StopReason::Pending,
		timestamp: now_ms(),
		..AssistantMessage::default()
	};
	sender.push(AssistantMessageEvent::Start {
		partial: output.clone(),
	});

	let mut decoder = SseDecoder::new();
	let mut chunks: Vec<Value> = Vec::new();
	{
		use futures::StreamExt;
		let mut byte_stream = response.bytes_stream();
		loop {
			let next = match &options.stream.cancel {
				Some(cancel) => tokio::select! {
					next = byte_stream.next() => next,
					_ = cancel.cancelled() => return Err(String::from("Request was aborted")),
				},
				None => byte_stream.next().await,
			};
			let Some(chunk) = next else { break };
			let chunk = chunk.map_err(|error| error.to_string())?;
			for event in decoder.push(&chunk) {
				for data in event.data.split("\n\n") {
					let trimmed = data.trim();
					if trimmed.is_empty() || trimmed == "[DONE]" {
						continue;
					}
					if let Ok(value) = serde_json::from_str::<Value>(trimmed) {
						options.stream.notify_provider_stream_event_ref(model, &value).await?;
						chunks.push(value);
					}
				}
			}
		}
		for event in decoder.end() {
			let trimmed = event.data.trim();
			if !trimmed.is_empty() && trimmed != "[DONE]" {
				if let Ok(value) = serde_json::from_str::<Value>(trimmed) {
					options.stream.notify_provider_stream_event_ref(model, &value).await?;
					chunks.push(value);
				}
			}
		}
	}

	process_chunks(model, &compat, grammar_properties, &mut output, sender, chunks).await?;
	Ok(())
}

async fn process_chunks(
	model: &Model,
	compat: &ResolvedCompat,
	grammar_tool_input_properties: BTreeMap<String, String>,
	output: &mut AssistantMessage,
	sender: &mut AssistantMessageEventStreamSender,
	chunks: Vec<Value>,
) -> Result<(), String> {
	let mut text_index: Option<usize> = None;
	let mut thinking_index: Option<usize> = None;
	let mut streamed_reasoning_details: Option<Vec<Value>> = None;
	let mut streamed_reasoning_field: Option<String> = None;
	let mut streamed_reasoning_opaque: Option<String> = None;
	let mut tool_inputs: HashMap<usize, ToolInput> = HashMap::new();
	let mut tool_by_stream_index: HashMap<usize, usize> = HashMap::new();
	let mut tool_by_id: HashMap<String, usize> = HashMap::new();
	let mut has_finish_reason = false;
	let mut native_finish_reason: Option<String> = None;
	let is_openrouter = is_openrouter_model(&model.provider, &model.base_url);

	for chunk in chunks {
		if let Some(id) = chunk.get("id").and_then(Value::as_str) {
			if output.response_id.is_none() && !id.is_empty() {
				output.response_id = Some(id.to_string());
			}
		}
		if let Some(chunk_model) = chunk.get("model").and_then(Value::as_str) {
			if !chunk_model.is_empty() && chunk_model != model.id && output.response_model.is_none() {
				output.response_model = Some(chunk_model.to_string());
			}
		}
		if let Some(usage) = chunk.get("usage").filter(|value| !value.is_null()) {
			output.usage = parse_chunk_usage(usage, model);
		}
		let Some(choice) = chunk
			.get("choices")
			.and_then(Value::as_array)
			.and_then(|choices| choices.first())
		else {
			continue;
		};
		if chunk.get("usage").is_none_or(Value::is_null) {
			if let Some(usage) = choice.get("usage").filter(|value| !value.is_null()) {
				output.usage = parse_chunk_usage(usage, model);
			}
		}
		if is_openrouter {
			if let Some(native) = read_open_router_native_finish_reason(choice) {
				native_finish_reason = Some(native);
			}
		}
		if let Some(reason) = choice.get("finish_reason").and_then(Value::as_str) {
			output.raw_stop_reason = Some(reason.to_string());
			let (mapped, error) = map_stop_reason(Some(reason));
			output.stop_reason = mapped;
			if let Some(error) = error {
				output.error_message = Some(error);
			}
			if let Some(native) = &native_finish_reason {
				apply_open_router_native_finish_reason(output, reason, native);
			}
			has_finish_reason = true;
		}
		let Some(delta) = choice.get("delta").and_then(Value::as_object) else {
			continue;
		};
		let delta_value = Value::Object(delta.clone());
		let found_reasoning = OPENAI_COMPLETIONS_REASONING_FIELDS
			.iter()
			.find(|field| {
				delta_value
					.get(**field)
					.and_then(Value::as_str)
					.is_some_and(|text| !text.is_empty())
			})
			.copied();
		if let Some(field) = found_reasoning {
			let text = delta_value.get(field).and_then(Value::as_str).unwrap_or_default();
			let signature = if model.provider == "opencode-go" && field == "reasoning" {
				String::from("reasoning_content")
			} else {
				field.to_string()
			};
			streamed_reasoning_field = Some(signature.clone());
			let index = match thinking_index {
				Some(index) => index,
				None => {
					output.content.push(ContentBlock::Thinking(ThinkingContent {
						thinking: String::new(),
						thinking_signature: Some(signature.clone()),
						redacted: None,
					}));
					let index = output.content.len() - 1;
					thinking_index = Some(index);
					sender.push(AssistantMessageEvent::ThinkingStart {
						content_index: index,
						partial: output.clone(),
					});
					index
				}
			};
			if let Some(ContentBlock::Thinking(block)) = output.content.get_mut(index) {
				block.thinking.push_str(text);
			}
			sender.push(AssistantMessageEvent::ThinkingDelta {
				content_index: index,
				delta: text.to_string(),
				partial: output.clone(),
			});
		}
		if let Some(opaque) = delta
			.get("reasoning_opaque")
			.and_then(Value::as_str)
			.filter(|value| !value.is_empty())
		{
			if thinking_index.is_none() {
				output.content.push(ContentBlock::Thinking(ThinkingContent::default()));
				let index = output.content.len() - 1;
				thinking_index = Some(index);
				sender.push(AssistantMessageEvent::ThinkingStart {
					content_index: index,
					partial: output.clone(),
				});
			}
			streamed_reasoning_opaque = Some(opaque.to_string());
		}
		if let Some(details) = delta.get("reasoning_details").and_then(Value::as_array) {
			for raw in details {
				let Some(detail) = parse_open_ai_reasoning_detail(raw) else {
					continue;
				};
				if thinking_index.is_none() {
					output.content.push(ContentBlock::Thinking(ThinkingContent::default()));
					let index = output.content.len() - 1;
					thinking_index = Some(index);
					sender.push(AssistantMessageEvent::ThinkingStart {
						content_index: index,
						partial: output.clone(),
					});
				}
				append_open_ai_reasoning_detail(streamed_reasoning_details.get_or_insert_with(Vec::new), detail);
			}
		}
		if let Some(content) = delta
			.get("content")
			.and_then(Value::as_str)
			.filter(|value| !value.is_empty())
		{
			let index = match text_index {
				Some(index) => index,
				None => {
					output.content.push(ContentBlock::Text(TextContent::default()));
					let index = output.content.len() - 1;
					text_index = Some(index);
					sender.push(AssistantMessageEvent::TextStart {
						content_index: index,
						partial: output.clone(),
					});
					index
				}
			};
			if let Some(ContentBlock::Text(block)) = output.content.get_mut(index) {
				block.text.push_str(content);
			}
			sender.push(AssistantMessageEvent::TextDelta {
				content_index: index,
				delta: content.to_string(),
				partial: output.clone(),
			});
		}
		if let Some(tool_calls) = delta.get("tool_calls").and_then(Value::as_array) {
			for tool_call in tool_calls {
				let stream_index = tool_call
					.get("index")
					.and_then(Value::as_i64)
					.map(|value| value as usize);
				let name = tool_call
					.get("function")
					.and_then(|function| function.get("name"))
					.and_then(Value::as_str)
					.or_else(|| {
						tool_call
							.get("custom")
							.and_then(|custom| custom.get("name"))
							.and_then(Value::as_str)
					})
					.unwrap_or_default();
				let id = tool_call.get("id").and_then(Value::as_str).unwrap_or_default();
				let mut content_index = stream_index.and_then(|index| tool_by_stream_index.get(&index).copied());
				if content_index.is_none() && !id.is_empty() {
					content_index = tool_by_id.get(id).copied();
				}
				let content_index = match content_index {
					Some(index) => {
						if !id.is_empty() {
							tool_by_id.insert(id.to_string(), index);
						}
						if let Some(stream_index) = stream_index {
							tool_by_stream_index.insert(stream_index, index);
						}
						index
					}
					None => {
						let is_custom = tool_call.get("custom").is_some() && tool_call.get("function").is_none();
						let property = if is_custom {
							Some(
								grammar_tool_input_properties
									.get(name)
									.cloned()
									.unwrap_or_else(|| String::from("input")),
							)
						} else {
							None
						};
						let mut arguments = crate::types::JsonObject::new();
						if let Some(property) = &property {
							arguments.insert(property.clone(), Value::String(String::new()));
						}
						output.content.push(ContentBlock::ToolCall(ToolCall {
							id: id.to_string(),
							name: name.to_string(),
							arguments,
							..ToolCall::default()
						}));
						let index = output.content.len() - 1;
						tool_inputs.insert(
							index,
							match property {
								Some(property) => ToolInput::Custom {
									property,
									buffer: GrammarToolInputJsonBuffer::default(),
								},
								None => ToolInput::Json(ToolCallArgumentsStream::default()),
							},
						);
						if let Some(stream_index) = stream_index {
							tool_by_stream_index.insert(stream_index, index);
						}
						if !id.is_empty() {
							tool_by_id.insert(id.to_string(), index);
						}
						sender.push(AssistantMessageEvent::ToolcallStart {
							content_index: index,
							partial: output.clone(),
						});
						index
					}
				};
				if let Some(ContentBlock::ToolCall(call)) = output.content.get_mut(content_index) {
					if call.id.is_empty() && !id.is_empty() {
						call.id = id.to_string();
					}
					if call.name.is_empty() && !name.is_empty() {
						call.name = name.to_string();
					}
				}
				let function_arguments = tool_call
					.get("function")
					.and_then(|function| function.get("arguments"))
					.and_then(Value::as_str);
				let custom_input = tool_call
					.get("custom")
					.and_then(|custom| custom.get("input"))
					.and_then(Value::as_str);
				let delta_text = if let Some(arguments) = function_arguments {
					if let Some(ToolInput::Json(stream)) = tool_inputs.get_mut(&content_index) {
						let parsed = stream.append(arguments);
						if let Some(ContentBlock::ToolCall(call)) = output.content.get_mut(content_index) {
							call.arguments = parsed;
						}
						arguments.to_string()
					} else {
						String::new()
					}
				} else if let Some(input) = custom_input {
					if let Some(ToolInput::Custom { property, buffer }) = tool_inputs.get_mut(&content_index) {
						let property = property.clone();
						let delta = append_grammar_tool_input_json_delta(buffer, &property, input)?;
						if let Some(ContentBlock::ToolCall(call)) = output.content.get_mut(content_index) {
							let mut arguments = crate::types::JsonObject::new();
							arguments.insert(property, Value::String(buffer.input.clone()));
							call.arguments = arguments;
						}
						delta.unwrap_or_default()
					} else {
						String::new()
					}
				} else {
					String::new()
				};
				sender.push(AssistantMessageEvent::ToolcallDelta {
					content_index,
					delta: delta_text,
					partial: output.clone(),
				});
			}
		}
	}

	let mut content_indices: Vec<usize> = tool_inputs.keys().copied().collect();
	content_indices.sort_unstable();
	for content_index in content_indices {
		match tool_inputs.remove(&content_index) {
			Some(ToolInput::Custom { property, mut buffer }) => {
				if let Ok(Some(delta)) = close_grammar_tool_input_json(&mut buffer, &property, None) {
					sender.push(AssistantMessageEvent::ToolcallDelta {
						content_index,
						delta,
						partial: output.clone(),
					});
				}
			}
			Some(ToolInput::Json(stream)) => {
				let (parsed, _error) = stream.finish();
				if let Some(ContentBlock::ToolCall(call)) = output.content.get_mut(content_index) {
					call.arguments = parsed;
				}
			}
			None => {}
		}
		finish_block(output, sender, content_index);
	}
	if let Some(index) = text_index {
		finish_block(output, sender, index);
	}
	if let Some(index) = thinking_index {
		let signature = if let Some(details) = &streamed_reasoning_details {
			Some(encode_thinking_signature(&CompletionsThinkingSignature::Details(
				details.clone(),
			)))
		} else if let Some(opaque) = &streamed_reasoning_opaque {
			Some(encode_thinking_signature(&CompletionsThinkingSignature::Opaque {
				field: streamed_reasoning_field.clone(),
				opaque: opaque.clone(),
			}))
		} else {
			None
		};
		if let Some(signature) = signature {
			if let Some(ContentBlock::Thinking(block)) = output.content.get_mut(index) {
				block.thinking_signature = Some(signature);
			}
		}
		finish_block(output, sender, index);
	}

	if !has_finish_reason && !compat.supports_finish_reason {
		output.stop_reason = if output
			.content
			.iter()
			.any(|block| matches!(block, ContentBlock::ToolCall(_)))
		{
			StopReason::ToolUse
		} else {
			StopReason::Stop
		};
	}
	if let Some(native) = &native_finish_reason {
		flag_open_router_empty_stop(output, native);
	}
	if output.stop_reason == StopReason::Error {
		return Err(output
			.error_message
			.clone()
			.unwrap_or_else(|| String::from("Provider returned an error stop reason")));
	}
	if (compat.supports_finish_reason && !has_finish_reason) || output.stop_reason == StopReason::Pending {
		return Err(String::from("Stream ended without finish_reason"));
	}
	let reason = match output.stop_reason {
		StopReason::Stop => DoneReason::Stop,
		StopReason::Length => DoneReason::Length,
		StopReason::ToolUse => DoneReason::ToolUse,
		StopReason::Deferred => DoneReason::Deferred,
		StopReason::Pending | StopReason::Error | StopReason::Aborted => DoneReason::Stop,
	};
	sender.push(AssistantMessageEvent::Done {
		reason,
		message: output.clone(),
	});
	sender.end(None);
	Ok(())
}

fn finish_block(output: &mut AssistantMessage, sender: &mut AssistantMessageEventStreamSender, content_index: usize) {
	let Some(block) = output.content.get(content_index).cloned() else {
		return;
	};
	match block {
		ContentBlock::Text(text) => sender.push(AssistantMessageEvent::TextEnd {
			content_index,
			content: text.text,
			partial: output.clone(),
		}),
		ContentBlock::Thinking(thinking) => sender.push(AssistantMessageEvent::ThinkingEnd {
			content_index,
			content: thinking.thinking,
			partial: output.clone(),
		}),
		ContentBlock::ToolCall(mut call) => {
			sender.push(AssistantMessageEvent::ToolcallEnd {
				content_index,
				tool_call: std::mem::take(&mut call),
				partial: output.clone(),
			});
		}
		ContentBlock::Image(_) => {}
	}
}

/// `streamSimple` for Chat Completions: maps a thinking level onto `reasoning_effort`.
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
			Some(OpenAICompletionsOptions {
				stream: base,
				..Default::default()
			}),
		);
	};
	let api_key = options.stream.api_key.clone();
	let base = build_base_options(model, context, Some(&options), api_key.as_deref());
	let clamped = options
		.reasoning
		.map(|reasoning| clamp_thinking_level(model, model_thinking_level_of(reasoning)));
	let reasoning_effort = clamped
		.filter(|level| *level != ModelThinkingLevel::Off)
		.map(|level| thinking_level_name(level).to_string());
	stream(
		model,
		context,
		Some(OpenAICompletionsOptions {
			stream: base,
			tool_choice: options.tool_choice.map(|choice| match choice {
				crate::types::ToolChoice::Auto => json!("auto"),
				crate::types::ToolChoice::None => json!("none"),
			}),
			reasoning_effort,
			thinking_budgets: options.thinking_budgets.clone(),
		}),
	)
}

fn model_thinking_level_of(level: ThinkingLevel) -> ModelThinkingLevel {
	match level {
		ThinkingLevel::Minimal => ModelThinkingLevel::Minimal,
		ThinkingLevel::Low => ModelThinkingLevel::Low,
		ThinkingLevel::Medium => ModelThinkingLevel::Medium,
		ThinkingLevel::High => ModelThinkingLevel::High,
		ThinkingLevel::Xhigh => ModelThinkingLevel::Xhigh,
		ThinkingLevel::Max => ModelThinkingLevel::Max,
	}
}

fn thinking_level_name(level: ModelThinkingLevel) -> &'static str {
	match level {
		ModelThinkingLevel::Off => "off",
		ModelThinkingLevel::Minimal => "minimal",
		ModelThinkingLevel::Low => "low",
		ModelThinkingLevel::Medium => "medium",
		ModelThinkingLevel::High => "high",
		ModelThinkingLevel::Xhigh => "xhigh",
		ModelThinkingLevel::Max => "max",
	}
}
