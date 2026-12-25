//! Port of `packages/ai/src/api/bedrock-converse-stream.ts`.
//!
//! The reference uses `@aws-sdk/client-bedrock-runtime`; this port signs SigV4 requests itself and
//! decodes the `application/vnd.amazon.eventstream` response framing.

#![allow(
	clippy::collapsible_if,
	clippy::type_complexity,
	clippy::large_enum_variant,
	clippy::manual_map,
	clippy::unnecessary_filter_map
)]

use std::collections::{BTreeMap, HashMap};

use base64::Engine;
use serde_json::{Map, Value, json};
use sha2::{Digest, Sha256};
use tokio_util::sync::CancellationToken;

use crate::api::constrained_sampling::{
	get_json_schema_tool_parameters, prefers_json_schema_strict_sampling, resolve_json_schema_strict_sampling,
};
use crate::api::http::{RetryOptions, send_with_retry};
use crate::api::simple_options::{
	adjust_max_tokens_for_thinking, build_base_options, clamp_max_tokens_to_context, clamp_reasoning,
};
use crate::api::strict_tool_rejections::{
	have_strict_tools_been_rejected, mark_strict_tools_rejected, strict_tool_rejection_reason,
};
use crate::api::transform_messages::{split_error_tool_result_images, transform_messages};
use crate::model_schema::{CacheRetention, ThinkingLevel};
use crate::models::calculate_cost;
use crate::types::{
	AssistantMessage, AssistantMessageEvent, ContentBlock, Message, MessageContent, Model, SimpleStreamOptions,
	StopReason, StreamOptions, TextContent, ThinkingContent, Tool, ToolCall, TranscriptContext, Usage,
};
use crate::utils::diagnostics::{append_assistant_message_diagnostic, now_ms};
use crate::utils::error_body::normalize_provider_error;
use crate::utils::event_stream::{
	AssistantMessageEventStream, AssistantMessageEventStreamSender, create_assistant_message_event_stream,
};
use crate::utils::provider_env::get_provider_env_value;
use crate::utils::sanitize::sanitize_surrogates;
use crate::utils::streaming_json::ToolCallArgumentsStream;
use crate::utils::text::get_system_message_text;
use crate::utils::transcript::{
	collapse_system_messages, get_current_tools, get_initial_system_message, without_initial_system_message,
};

const EMPTY_TEXT_PLACEHOLDER: &str = "<empty>";
const THINKING_BINDING_CONTROLS_BETA: &str = "thinking-binding-controls-2026-08-01";
const REDACTED_THINKING_PLACEHOLDER: &str = "[Reasoning redacted]";
const DEFAULT_MAX_RETRIES: u32 = 2;

#[derive(Clone, Debug, Default)]
pub struct BedrockOptions {
	pub stream: StreamOptions,
	pub region: Option<String>,
	pub profile: Option<String>,
	pub tool_choice: Option<Value>,
	pub reasoning: Option<ThinkingLevel>,
	pub thinking_budgets: Option<crate::types::ThinkingBudgets>,
	pub interleaved_thinking: Option<bool>,
	pub thinking_display: Option<String>,
	pub request_metadata: Option<BTreeMap<String, String>>,
	pub bearer_token: Option<String>,
}

/// Streaming state of one open Bedrock content block, kept off the content block.
struct OpenBlock {
	content_index: usize,
	arguments: Option<ToolCallArgumentsStream>,
	redacted_chunks: Option<Vec<u8>>,
}

fn js_number(value: f64) -> Value {
	if value.is_finite() && value.fract() == 0.0 && value.abs() < 9_007_199_254_740_992.0 {
		json!(value as i64)
	} else {
		json!(value)
	}
}

fn model_match_candidates(model_id: &str, model_name: &str) -> Vec<String> {
	let mut values = vec![model_id.to_string()];
	if !model_name.is_empty() {
		values.push(model_name.to_string());
	}
	values
		.into_iter()
		.flat_map(|value| {
			let lower = value.to_lowercase();
			let normalized: String = lower
				.chars()
				.map(|character| match character {
					' ' | '_' | '.' | ':' => '-',
					other => other,
				})
				.collect();
			vec![lower, normalized]
		})
		.collect()
}

fn supports_adaptive_thinking(model_id: &str, model_name: &str) -> bool {
	model_match_candidates(model_id, model_name).iter().any(|candidate| {
		[
			"opus-4-6",
			"opus-4-7",
			"opus-4-8",
			"opus-5",
			"sonnet-4-6",
			"sonnet-5",
			"haiku-5",
			"fable-5",
		]
		.iter()
		.any(|needle| candidate.contains(needle))
	})
}

fn supports_native_xhigh_effort(model: &Model) -> bool {
	model_match_candidates(&model.id, &model.name).iter().any(|candidate| {
		["opus-4-7", "opus-4-8", "opus-5", "sonnet-5", "haiku-5", "fable-5"]
			.iter()
			.any(|needle| candidate.contains(needle))
	})
}

fn supports_thinking_block_binding(model: &Model) -> bool {
	model_match_candidates(&model.id, &model.name).iter().any(|candidate| {
		["opus-4-7", "opus-4-8", "opus-5", "sonnet-5", "haiku-5", "fable-5"]
			.iter()
			.any(|needle| candidate.contains(needle))
	})
}

fn map_thinking_level_to_effort(model: &Model, level: Option<ThinkingLevel>) -> &'static str {
	if level == Some(ThinkingLevel::Xhigh) && supports_native_xhigh_effort(model) {
		return "xhigh";
	}
	let mapped = level
		.map(crate::api::google_shared::model_thinking_level)
		.and_then(|level| model.thinking_level_map.as_ref().and_then(|map| map.get(level)))
		.flatten();
	if let Some(mapped) = mapped {
		return match mapped {
			"low" => "low",
			"medium" => "medium",
			"high" => "high",
			"xhigh" => "xhigh",
			"max" => "max",
			_ => "high",
		};
	}
	match level {
		Some(ThinkingLevel::Minimal) | Some(ThinkingLevel::Low) => "low",
		Some(ThinkingLevel::Medium) => "medium",
		_ => "high",
	}
}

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

fn is_anthropic_claude_model(model: &Model) -> bool {
	let id = model.id.to_lowercase();
	let name = model.name.to_lowercase();
	id.contains("anthropic.claude")
		|| id.contains("anthropic/claude")
		|| name.contains("anthropic.claude")
		|| name.contains("anthropic/claude")
		|| name.contains("claude")
}

fn supports_prompt_caching(model: &Model, env: Option<&BTreeMap<String, String>>) -> bool {
	let candidates = model_match_candidates(&model.id, &model.name);
	let has_claude_ref = candidates.iter().any(|candidate| candidate.contains("claude"));
	if !has_claude_ref {
		return get_provider_env_value("AWS_BEDROCK_FORCE_CACHE", env).as_deref() == Some("1");
	}
	if candidates.iter().any(|candidate| {
		["fable-5", "opus-5", "sonnet-5", "haiku-5"]
			.iter()
			.any(|needle| candidate.contains(needle))
	}) {
		return true;
	}
	if candidates.iter().any(|candidate| candidate.contains("-4-")) {
		return true;
	}
	if candidates
		.iter()
		.any(|candidate| candidate.contains("claude-3-7-sonnet"))
	{
		return true;
	}
	candidates
		.iter()
		.any(|candidate| candidate.contains("claude-3-5-haiku"))
}

fn cache_point(cache_retention: CacheRetention) -> Value {
	let mut point = Map::new();
	point.insert(String::from("type"), json!("default"));
	if cache_retention == CacheRetention::Long {
		point.insert(String::from("ttl"), json!("1h"));
	}
	json!({ "cachePoint": Value::Object(point) })
}

fn build_system_prompt(
	system_prompt: Option<&str>,
	model: &Model,
	cache_retention: CacheRetention,
	env: Option<&BTreeMap<String, String>>,
) -> Option<Vec<Value>> {
	let system_prompt = system_prompt?;
	if system_prompt.is_empty() {
		return None;
	}
	let mut blocks = vec![json!({ "text": sanitize_surrogates(system_prompt) })];
	if cache_retention != CacheRetention::None && supports_prompt_caching(model, env) {
		blocks.push(cache_point(cache_retention));
	}
	Some(blocks)
}

fn normalize_tool_call_id(id: &str) -> String {
	let sanitized: String = id
		.chars()
		.map(|character| {
			if character.is_ascii_alphanumeric() || character == '_' || character == '-' {
				character
			} else {
				'_'
			}
		})
		.collect();
	sanitized.chars().take(64).collect()
}

fn create_non_blank_text_block(text: &str) -> Option<Value> {
	let sanitized = sanitize_surrogates(text);
	if sanitized.trim().is_empty() {
		None
	} else {
		Some(json!({ "text": sanitized }))
	}
}

fn sanitize_bedrock_document(value: &Value) -> Value {
	match value {
		Value::Array(items) => Value::Array(items.iter().map(sanitize_bedrock_document).collect()),
		Value::Object(object) => {
			let mut result = Map::new();
			for (key, value) in object {
				if key.is_empty() {
					continue;
				}
				result.insert(key.clone(), sanitize_bedrock_document(value));
			}
			Value::Object(result)
		}
		other => other.clone(),
	}
}

fn create_image_block(mime_type: &str, data: &str) -> Result<Value, String> {
	let format = match mime_type {
		"image/jpeg" | "image/jpg" => "jpeg",
		"image/png" => "png",
		"image/gif" => "gif",
		"image/webp" => "webp",
		other => return Err(format!("Unknown image type: {other}")),
	};
	Ok(json!({
		"image": {
			"format": format,
			"source": { "bytes": data },
		},
	}))
}

fn convert_tool_result_content(content: &[ContentBlock]) -> Result<Vec<Value>, String> {
	let mut result = Vec::new();
	for block in content {
		match block {
			ContentBlock::Image(image) => result.push(create_image_block(&image.mime_type, &image.data)?),
			ContentBlock::Text(text) => {
				if let Some(block) = create_non_blank_text_block(&text.text) {
					result.push(block);
				}
			}
			_ => {}
		}
	}
	if result.is_empty() {
		result.push(json!({ "text": EMPTY_TEXT_PLACEHOLDER }));
	}
	Ok(result)
}

/// Convert transcript messages to Bedrock Converse messages.
pub fn convert_messages(
	context: &TranscriptContext,
	model: &Model,
	cache_retention: CacheRetention,
	env: Option<&BTreeMap<String, String>>,
) -> Result<Vec<Value>, String> {
	let mut result: Vec<Value> = Vec::new();
	let transformed = transform_messages(
		&without_initial_system_message(&context.messages),
		model,
		Some(&|id: &str, _model: &Model, _source: &AssistantMessage| normalize_tool_call_id(id)),
	);
	let mut index = 0usize;
	while index < transformed.len() {
		match &transformed[index] {
			Message::User(user) => {
				let mut content = Vec::new();
				match &user.content {
					MessageContent::Text(text) => content.push(
						create_non_blank_text_block(text).unwrap_or_else(|| json!({ "text": EMPTY_TEXT_PLACEHOLDER })),
					),
					MessageContent::Blocks(blocks) => {
						for block in blocks {
							match block {
								ContentBlock::Text(text) => {
									if let Some(block) = create_non_blank_text_block(&text.text) {
										content.push(block);
									}
								}
								ContentBlock::Image(image) => {
									content.push(create_image_block(&image.mime_type, &image.data)?)
								}
								_ => {}
							}
						}
						if content.is_empty() {
							content.push(json!({ "text": EMPTY_TEXT_PLACEHOLDER }));
						}
					}
				}
				result.push(json!({ "role": "user", "content": content }));
			}
			Message::Assistant(assistant) => {
				if assistant.content.is_empty() {
					index += 1;
					continue;
				}
				let mut content = Vec::new();
				for block in &assistant.content {
					match block {
						ContentBlock::Text(text) => {
							if let Some(block) = create_non_blank_text_block(&text.text) {
								content.push(block);
							}
						}
						ContentBlock::ToolCall(tool_call) => {
							content.push(json!({
								"toolUse": {
									"toolUseId": tool_call.id,
									"name": tool_call.name,
									"input": sanitize_bedrock_document(&Value::Object(tool_call.arguments.clone())),
								},
							}));
						}
						ContentBlock::Thinking(thinking) => {
							if model
								.compat
								.as_ref()
								.and_then(|compat| compat.supports_reasoning_replay)
								== Some(false)
							{
								continue;
							}
							if thinking.redacted == Some(true) {
								if let Some(signature) = &thinking.thinking_signature {
									if base64::engine::general_purpose::STANDARD.decode(signature).is_ok() {
										content.push(json!({
											"reasoningContent": { "redactedContent": signature },
										}));
									}
								}
								continue;
							}
							let text = sanitize_surrogates(&thinking.thinking);
							if text.trim().is_empty() {
								continue;
							}
							if is_anthropic_claude_model(model) {
								let signature = thinking.thinking_signature.clone().unwrap_or_default();
								if signature.trim().is_empty() {
									content.push(json!({ "text": text }));
								} else {
									content.push(json!({
										"reasoningContent": {
											"reasoningText": { "text": text, "signature": signature },
										},
									}));
								}
							} else {
								content.push(json!({
									"reasoningContent": { "reasoningText": { "text": text } },
								}));
							}
						}
						ContentBlock::Image(_) => {}
					}
				}
				if content.is_empty() {
					index += 1;
					continue;
				}
				result.push(json!({ "role": "assistant", "content": content }));
			}
			Message::ToolResult(_) => {
				let mut tool_results: Vec<Value> = Vec::new();
				let mut error_images: Vec<Value> = Vec::new();
				let mut next = index;
				while next < transformed.len() {
					let Message::ToolResult(tool_message) = &transformed[next] else {
						break;
					};
					let tool_message = tool_message.clone();
					let split = if is_anthropic_claude_model(model) {
						split_error_tool_result_images(&tool_message)
					} else {
						None
					};
					let content_blocks: Vec<ContentBlock> = match &split {
						Some(split) => split
							.content
							.iter()
							.map(|text| ContentBlock::Text(text.clone()))
							.collect(),
						None => tool_message.content.clone(),
					};
					tool_results.push(json!({
						"toolResult": {
							"toolUseId": tool_message.tool_call_id,
							"content": convert_tool_result_content(&content_blocks)?,
							"status": if tool_message.is_error { "error" } else { "success" },
						},
					}));
					if let Some(split) = split {
						error_images.push(json!({ "text": split.caption }));
						for image in &split.images {
							error_images.push(create_image_block(&image.mime_type, &image.data)?);
						}
					}
					next += 1;
				}
				index = next;
				let mut content = tool_results;
				content.extend(error_images);
				result.push(json!({ "role": "user", "content": content }));
				continue;
			}
			Message::System(_) => {}
		}
		index += 1;
	}

	if cache_retention != CacheRetention::None && supports_prompt_caching(model, env) {
		if let Some(last) = result.last_mut() {
			if last.get("role").and_then(Value::as_str) == Some("user") {
				if let Some(content) = last.get_mut("content").and_then(Value::as_array_mut) {
					content.push(cache_point(cache_retention));
				}
			}
		}
	}

	Ok(result)
}

/// Convert tools to the Bedrock `toolConfig`.
pub fn convert_tool_config(
	tools: &[Tool],
	tool_choice: Option<&Value>,
	supports_strict_mode: bool,
	disable_preferred_strict_tools: bool,
) -> Result<(Option<Value>, bool), String> {
	if tools.is_empty() || tool_choice.and_then(Value::as_str) == Some("none") {
		return Ok((None, false));
	}
	let mut has_preferred_strict_tools = false;
	let mut bedrock_tools = Vec::new();
	for tool in tools {
		let preferred = prefers_json_schema_strict_sampling(tool);
		let strict = if disable_preferred_strict_tools && preferred {
			None
		} else {
			resolve_json_schema_strict_sampling(tool, supports_strict_mode, None)?
		};
		if strict == Some(true) && preferred {
			has_preferred_strict_tools = true;
		}
		let mut spec = Map::new();
		spec.insert(String::from("name"), json!(tool.name));
		spec.insert(String::from("description"), json!(tool.description));
		spec.insert(
			String::from("inputSchema"),
			json!({ "json": get_json_schema_tool_parameters(tool, strict) }),
		);
		if strict == Some(true) {
			spec.insert(String::from("strict"), json!(true));
		}
		bedrock_tools.push(json!({ "toolSpec": Value::Object(spec) }));
	}
	let bedrock_tool_choice = match tool_choice {
		Some(Value::String(choice)) if choice == "auto" => Some(json!({ "auto": {} })),
		Some(Value::String(choice)) if choice == "any" => Some(json!({ "any": {} })),
		Some(Value::Object(object)) if object.get("type").and_then(Value::as_str) == Some("tool") => Some(json!({
			"tool": { "name": object.get("name").and_then(Value::as_str).unwrap_or_default() },
		})),
		_ => None,
	};
	let mut config = Map::new();
	config.insert(String::from("tools"), Value::Array(bedrock_tools));
	if let Some(choice) = bedrock_tool_choice {
		config.insert(String::from("toolChoice"), choice);
	}
	Ok((Some(Value::Object(config)), has_preferred_strict_tools))
}

fn is_gov_cloud_bedrock_target(model: &Model, options: &BedrockOptions) -> bool {
	let region = configured_region(options);
	if region
		.as_deref()
		.is_some_and(|region| region.to_lowercase().starts_with("us-gov-"))
	{
		return true;
	}
	let id = model.id.to_lowercase();
	id.starts_with("us-gov.") || id.starts_with("arn:aws-us-gov:")
}

/// `additionalModelRequestFields` for reasoning models.
pub fn build_additional_model_request_fields(model: &Model, options: &BedrockOptions) -> Option<Value> {
	if !model.reasoning {
		return None;
	}
	let candidates = model_match_candidates(&model.id, &model.name);
	let is_openai_gpt = candidates.iter().any(|candidate| candidate.contains("gpt-"));
	if !is_anthropic_claude_model(model) && !is_openai_gpt {
		let effort = options
			.reasoning
			.map(crate::api::google_shared::model_thinking_level)
			.and_then(|level| model.thinking_level_map.as_ref().and_then(|map| map.get(level)))
			.flatten();
		return effort.map(|effort| json!({ "reasoning_effort": effort }));
	}
	let reasoning = options.reasoning?;
	if is_anthropic_claude_model(model) {
		let is_gov_cloud = is_gov_cloud_bedrock_target(model, options);
		let display = if is_gov_cloud {
			None
		} else {
			Some(
				options
					.thinking_display
					.clone()
					.unwrap_or_else(|| String::from("summarized")),
			)
		};
		let use_block_binding = !is_gov_cloud && supports_thinking_block_binding(model);
		let mut result = if supports_adaptive_thinking(&model.id, &model.name) {
			let mut thinking = Map::new();
			thinking.insert(String::from("type"), json!("adaptive"));
			if let Some(display) = &display {
				thinking.insert(String::from("display"), json!(display));
			}
			if use_block_binding {
				thinking.insert(
					String::from("block_binding"),
					json!({ "prefix_mismatch_behavior": "drop_block" }),
				);
			}
			let mut result = Map::new();
			result.insert(String::from("thinking"), Value::Object(thinking));
			result.insert(
				String::from("output_config"),
				json!({ "effort": map_thinking_level_to_effort(model, options.reasoning) }),
			);
			if use_block_binding {
				result.insert(String::from("anthropic_beta"), json!([THINKING_BINDING_CONTROLS_BETA]));
			}
			result
		} else {
			let level = match reasoning {
				ThinkingLevel::Xhigh | ThinkingLevel::Max => ThinkingLevel::High,
				other => other,
			};
			let budget = options
				.thinking_budgets
				.as_ref()
				.and_then(|budgets| match level {
					ThinkingLevel::Minimal => budgets.minimal,
					ThinkingLevel::Low => budgets.low,
					ThinkingLevel::Medium => budgets.medium,
					ThinkingLevel::High => budgets.high,
					_ => None,
				})
				.unwrap_or(match reasoning {
					ThinkingLevel::Minimal => 1024,
					ThinkingLevel::Low => 2048,
					ThinkingLevel::Medium => 8192,
					_ => 16384,
				});
			let mut thinking = Map::new();
			thinking.insert(String::from("type"), json!("enabled"));
			thinking.insert(String::from("budget_tokens"), js_number(budget as f64));
			if let Some(display) = &display {
				thinking.insert(String::from("display"), json!(display));
			}
			let mut result = Map::new();
			result.insert(String::from("thinking"), Value::Object(thinking));
			result
		};
		if !supports_adaptive_thinking(&model.id, &model.name) && options.interleaved_thinking.unwrap_or(true) {
			result.insert(
				String::from("anthropic_beta"),
				json!(["interleaved-thinking-2025-05-14"]),
			);
		}
		return Some(Value::Object(result));
	}
	if candidates.iter().any(|candidate| candidate.contains("gpt-oss")) {
		let effort = match reasoning {
			ThinkingLevel::Minimal | ThinkingLevel::Low => "low",
			ThinkingLevel::Medium => "medium",
			_ => "high",
		};
		return Some(json!({ "reasoning_effort": effort }));
	}
	let mapped = model
		.thinking_level_map
		.as_ref()
		.and_then(|map| map.get(crate::api::google_shared::model_thinking_level(reasoning)))
		.flatten();
	let effort = match mapped {
		Some(mapped) => mapped.to_string(),
		None => match reasoning {
			ThinkingLevel::Minimal | ThinkingLevel::Low => "low",
			ThinkingLevel::Medium => "medium",
			ThinkingLevel::High => "high",
			ThinkingLevel::Xhigh => "xhigh",
			ThinkingLevel::Max => "max",
		}
		.to_string(),
	};
	Some(json!({ "reasoning": { "effort": effort } }))
}

fn configured_region(options: &BedrockOptions) -> Option<String> {
	options
		.region
		.clone()
		.or_else(|| get_provider_env_value("AWS_REGION", options.stream.env.as_ref()))
		.or_else(|| get_provider_env_value("AWS_DEFAULT_REGION", options.stream.env.as_ref()))
}

fn standard_endpoint_region(base_url: &str) -> Option<String> {
	let without_scheme = base_url.split_once("://").map(|(_, rest)| rest).unwrap_or(base_url);
	let authority = without_scheme.split('/').next().unwrap_or("");
	let colon = authority.find(':').unwrap_or(authority.len());
	let host = authority[..colon].to_lowercase();
	let host = host.strip_suffix(".cn").unwrap_or(&host).to_string();
	let rest = host.strip_prefix("bedrock-runtime")?;
	let rest = rest.strip_prefix("-fips").unwrap_or(rest);
	let rest = rest.strip_prefix('.')?;
	let region = rest.strip_suffix(".amazonaws.com")?;
	if region.is_empty() {
		None
	} else {
		Some(region.to_string())
	}
}

fn should_use_explicit_endpoint(base_url: &str, configured_region: Option<&str>, has_ambient_profile: bool) -> bool {
	match standard_endpoint_region(base_url) {
		None => true,
		Some(_) => configured_region.is_none() && !has_ambient_profile,
	}
}

/// Map Bedrock stop reasons.
pub fn map_stop_reason(reason: Option<&str>) -> (StopReason, Option<String>) {
	match reason {
		Some("end_turn") | Some("stop_sequence") => (StopReason::Stop, None),
		Some("max_tokens") | Some("model_context_window_exceeded") => (StopReason::Length, None),
		Some("tool_use") => (StopReason::ToolUse, None),
		Some(reason) => (StopReason::Error, Some(format!("Provider stopped with: {reason}"))),
		None => (StopReason::Error, None),
	}
}

fn percent_encode_path_segment(value: &str) -> String {
	let mut encoded = String::new();
	for byte in value.bytes() {
		let unreserved = byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_' | b'.' | b'~');
		if unreserved {
			encoded.push(byte as char);
		} else {
			encoded.push_str(&format!("%{byte:02X}"));
		}
	}
	encoded
}

fn hex(bytes: &[u8]) -> String {
	bytes.iter().map(|byte| format!("{byte:02x}")).collect()
}

fn sha256_hex(data: &[u8]) -> String {
	hex(&Sha256::digest(data))
}

fn hmac_sha256(key: &[u8], data: &[u8]) -> [u8; 32] {
	const BLOCK: usize = 64;
	let mut block = [0u8; BLOCK];
	if key.len() > BLOCK {
		block[..32].copy_from_slice(&Sha256::digest(key));
	} else {
		block[..key.len()].copy_from_slice(key);
	}
	let mut inner = Vec::with_capacity(BLOCK + data.len());
	let mut outer = Vec::with_capacity(BLOCK + 32);
	for byte in block {
		inner.push(byte ^ 0x36);
		outer.push(byte ^ 0x5c);
	}
	inner.extend_from_slice(data);
	let inner_hash = Sha256::digest(&inner);
	outer.extend_from_slice(&inner_hash);
	Sha256::digest(&outer).into()
}

struct AwsCredentials {
	access_key: String,
	secret_key: String,
	session_token: Option<String>,
}

fn configured_credentials(env: Option<&BTreeMap<String, String>>) -> Option<AwsCredentials> {
	let access_key = get_provider_env_value("AWS_ACCESS_KEY_ID", env)?;
	let secret_key = get_provider_env_value("AWS_SECRET_ACCESS_KEY", env)?;
	let session_token = get_provider_env_value("AWS_SESSION_TOKEN", env);
	Some(AwsCredentials {
		access_key,
		secret_key,
		session_token,
	})
}

fn amz_date(timestamp: std::time::SystemTime) -> (String, String) {
	let millis = timestamp
		.duration_since(std::time::UNIX_EPOCH)
		.map(|value| value.as_millis() as i64)
		.unwrap_or(0);
	let (year, month, day, hour, minute, second) = civil_from_millis(millis);
	(
		format!("{year:04}{month:02}{day:02}T{hour:02}{minute:02}{second:02}Z"),
		format!("{year:04}{month:02}{day:02}"),
	)
}

fn civil_from_millis(millis: i64) -> (i64, i64, i64, i64, i64, i64) {
	let seconds = millis.div_euclid(1000);
	let days = seconds.div_euclid(86_400);
	let remainder = seconds.rem_euclid(86_400);
	// Howard Hinnant's civil_from_days.
	let z = days + 719_468;
	let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
	let doe = z - era * 146_097;
	let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
	let year = yoe + era * 400;
	let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
	let mp = (5 * doy + 2) / 153;
	let day = doy - (153 * mp + 2) / 5 + 1;
	let month = if mp < 10 { mp + 3 } else { mp - 9 };
	let year = if month <= 2 { year + 1 } else { year };
	(
		year,
		month,
		day,
		remainder / 3600,
		(remainder % 3600) / 60,
		remainder % 60,
	)
}

fn sign_request(
	method: &str,
	host: &str,
	path: &str,
	body: &str,
	region: &str,
	service: &str,
	credentials: &AwsCredentials,
	timestamp: std::time::SystemTime,
) -> BTreeMap<String, String> {
	let (amz_date_value, date_stamp) = amz_date(timestamp);
	let payload_hash = sha256_hex(body.as_bytes());
	let mut headers = BTreeMap::new();
	headers.insert(String::from("content-type"), String::from("application/json"));
	headers.insert(String::from("host"), host.to_string());
	headers.insert(String::from("x-amz-content-sha256"), payload_hash.clone());
	headers.insert(String::from("x-amz-date"), amz_date_value.clone());
	if let Some(token) = &credentials.session_token {
		headers.insert(String::from("x-amz-security-token"), token.clone());
	}
	let signed_names: Vec<&str> = {
		let mut names: Vec<&str> = headers.keys().map(String::as_str).collect();
		names.sort_unstable();
		names
	};
	let canonical_headers: String = signed_names
		.iter()
		.map(|name| format!("{name}:{}\n", headers[*name].trim()))
		.collect();
	let signed_headers = signed_names.join(";");
	let canonical_request = format!("{method}\n{path}\n\n{canonical_headers}\n{signed_headers}\n{payload_hash}");
	let scope = format!("{date_stamp}/{region}/{service}/aws4_request");
	let string_to_sign = format!(
		"AWS4-HMAC-SHA256\n{amz_date_value}\n{scope}\n{}",
		sha256_hex(canonical_request.as_bytes())
	);
	let mut key = hmac_sha256(
		format!("AWS4{}", credentials.secret_key).as_bytes(),
		date_stamp.as_bytes(),
	);
	key = hmac_sha256(&key, region.as_bytes());
	key = hmac_sha256(&key, service.as_bytes());
	key = hmac_sha256(&key, b"aws4_request");
	let signature = hex(&hmac_sha256(&key, string_to_sign.as_bytes()));
	headers.insert(
		String::from("authorization"),
		format!(
			"AWS4-HMAC-SHA256 Credential={}/{scope}, SignedHeaders={signed_headers}, Signature={signature}",
			credentials.access_key
		),
	);
	headers
}

pub fn stream(
	model: &Model,
	context: &TranscriptContext,
	options: Option<BedrockOptions>,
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
					crate::types::ErrorReason::Aborted
				} else {
					crate::types::ErrorReason::Error
				},
				error: output.clone(),
			});
			sender.end(Some(output));
		}
	});
	stream
}

fn bedrock_error_prefix(exception: &str) -> &'static str {
	match exception {
		"InternalServerException" => "Internal server error",
		"ModelStreamErrorException" => "Model stream error",
		"ValidationException" => "Validation error",
		"ThrottlingException" => "Throttling error",
		"ServiceUnavailableException" => "Service unavailable",
		_ => "",
	}
}

fn format_bedrock_error(exception: Option<&str>, body: &str, status: Option<u16>) -> String {
	let normalized = normalize_provider_error(status, Some(body).filter(|body| !body.trim().is_empty()), "");
	let core = if !normalized.message_carries_body && normalized.status.is_some() && normalized.body.is_some() {
		format!(
			"{}: {}",
			normalized.status.unwrap_or_default(),
			normalized.body.clone().unwrap_or_default()
		)
	} else if normalized.message.is_empty() {
		if body.trim().is_empty() {
			String::from("Unknown")
		} else {
			body.to_string()
		}
	} else {
		normalized.message.clone()
	};
	let hint = if core.to_lowercase().contains("data retention mode") {
		" See https://docs.aws.amazon.com/bedrock/latest/userguide/data-retention.html for supported data retention modes."
	} else {
		""
	};
	match exception {
		Some(exception) if !bedrock_error_prefix(exception).is_empty() => {
			format!("{}: {core}{hint}", bedrock_error_prefix(exception))
		}
		Some(exception) => format!("{exception}: {core}{hint}"),
		None => format!("{core}{hint}"),
	}
}

async fn run_stream(
	model: &Model,
	context: &TranscriptContext,
	options: &BedrockOptions,
	sender: &mut AssistantMessageEventStreamSender,
) -> Result<(), String> {
	let normalized_context = collapse_system_messages(context);
	let initial_system_message = get_initial_system_message(&normalized_context.messages);
	let initial_system_prompt = initial_system_message.map(get_system_message_text);
	let cache_retention = resolve_cache_retention(options.stream.cache_retention, options.stream.env.as_ref());
	let inference_max_tokens = options.stream.max_tokens.or(if is_anthropic_claude_model(model) {
		Some(model.max_tokens)
	} else {
		None
	});
	let supports_strict_mode = model
		.compat
		.as_ref()
		.and_then(|compat| compat.supports_strict_mode)
		.unwrap_or(false);
	let mut disable_preferred_strict_tools = have_strict_tools_been_rejected(options.stream.session_id.as_deref());

	let skip_auth =
		get_provider_env_value("AWS_BEDROCK_SKIP_AUTH", options.stream.env.as_ref()).as_deref() == Some("1");
	let bearer_token = options
		.bearer_token
		.clone()
		.or_else(|| options.stream.api_key.clone())
		.or_else(|| get_provider_env_value("AWS_BEARER_TOKEN_BEDROCK", options.stream.env.as_ref()));
	let use_bearer_token = bearer_token.is_some() && !skip_auth;

	let configured = configured_region(options);
	let has_ambient_profile = get_provider_env_value("AWS_PROFILE", options.stream.env.as_ref()).is_some();
	let endpoint_region = standard_endpoint_region(&model.base_url);
	let use_explicit_endpoint =
		should_use_explicit_endpoint(&model.base_url, configured.as_deref(), has_ambient_profile);
	let region = if let Some(arn_region) = bedrock_arn_region(&model.id) {
		arn_region
	} else if let Some(configured) = configured.clone() {
		configured
	} else if let Some(endpoint_region) = endpoint_region.clone().filter(|_| use_explicit_endpoint) {
		endpoint_region
	} else if !has_ambient_profile {
		String::from("us-east-1")
	} else {
		String::from("us-east-1")
	};
	let endpoint = if use_explicit_endpoint {
		model.base_url.trim_end_matches('/').to_string()
	} else {
		format!("https://bedrock-runtime.{region}.amazonaws.com")
	};
	let host = endpoint
		.split_once("://")
		.map(|(_, rest)| rest)
		.unwrap_or(&endpoint)
		.split('/')
		.next()
		.unwrap_or_default()
		.rsplit('@')
		.next()
		.unwrap_or_default()
		.to_string();
	let path = format!("/model/{}/converse-stream", percent_encode_path_segment(&model.id));

	let credentials = if skip_auth {
		Some(AwsCredentials {
			access_key: String::from("dummy-access-key"),
			secret_key: String::from("dummy-secret-key"),
			session_token: None,
		})
	} else {
		configured_credentials(options.stream.env.as_ref())
	};
	if !use_bearer_token && credentials.is_none() {
		return Err(String::from(
			"Amazon Bedrock credentials not found: set AWS_ACCESS_KEY_ID/AWS_SECRET_ACCESS_KEY, AWS_BEARER_TOKEN_BEDROCK, or AWS_BEDROCK_SKIP_AUTH=1. Profile-based credentials are not supported by this build.",
		));
	}

	let mut attempts = 0;
	let mut strict_fallback_diagnostic: Option<crate::types::AssistantMessageDiagnostic> = None;
	loop {
		let tools_result = convert_tool_config(
			&get_current_tools(&normalized_context.messages),
			options.tool_choice.as_ref(),
			supports_strict_mode,
			disable_preferred_strict_tools,
		)?;
		let (tool_config, has_preferred_strict_tools) = tools_result;
		let additional = build_additional_model_request_fields(model, options);
		let mut command_input = Map::new();
		command_input.insert(String::from("modelId"), json!(model.id));
		command_input.insert(
			String::from("messages"),
			Value::Array(convert_messages(
				&normalized_context,
				model,
				cache_retention,
				options.stream.env.as_ref(),
			)?),
		);
		if let Some(system) = build_system_prompt(
			initial_system_prompt.as_deref(),
			model,
			cache_retention,
			options.stream.env.as_ref(),
		) {
			command_input.insert(String::from("system"), Value::Array(system));
		}
		let mut inference_config = Map::new();
		if let Some(max_tokens) = inference_max_tokens {
			inference_config.insert(String::from("maxTokens"), js_number(max_tokens));
		}
		if let Some(temperature) = options.stream.temperature {
			inference_config.insert(String::from("temperature"), js_number(temperature));
		}
		if !inference_config.is_empty() {
			command_input.insert(String::from("inferenceConfig"), Value::Object(inference_config));
		}
		if let Some(tool_config) = tool_config {
			command_input.insert(String::from("toolConfig"), tool_config);
		}
		if let Some(additional) = additional {
			command_input.insert(String::from("additionalModelRequestFields"), additional);
		}
		if let Some(metadata) = &options.request_metadata {
			command_input.insert(String::from("requestMetadata"), json!(metadata));
		}
		let payload = options
			.stream
			.transform_payload(model, Value::Object(command_input))
			.await?;
		let body = serde_json::to_string(&payload).map_err(|error| error.to_string())?;
		let mut headers: BTreeMap<String, String> = BTreeMap::new();
		if use_bearer_token {
			headers.insert(
				String::from("authorization"),
				format!("Bearer {}", bearer_token.clone().unwrap_or_default()),
			);
		} else if let Some(credentials) = &credentials {
			let signed = sign_request(
				"POST",
				&host,
				&path,
				&body,
				&region,
				"bedrock",
				credentials,
				std::time::SystemTime::now(),
			);
			headers.extend(signed);
		}
		if let Some(extra) = &options.stream.headers {
			for (name, value) in extra {
				let lower = name.to_lowercase();
				if lower.starts_with("x-amz-") || matches!(lower.as_str(), "authorization" | "host") {
					continue;
				}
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
		headers.insert(String::from("content-type"), String::from("application/json"));

		let client = reqwest::Client::builder()
			.timeout(std::time::Duration::from_millis(
				options.stream.timeout_ms.unwrap_or(600_000),
			))
			.build()
			.map_err(|error| error.to_string())?;
		let retry = RetryOptions {
			max_retries: options.stream.max_retries.unwrap_or(DEFAULT_MAX_RETRIES),
			max_retry_delay_ms: options.stream.max_retry_delay_ms.map(|value| value as f64),
			cancel: options.stream.cancel.clone(),
			..RetryOptions::default()
		}
		.with_stream_hooks(&options.stream, model);
		let url = format!("{endpoint}{path}");
		let send = match send_with_retry(
			|| {
				let mut request = client.post(&url).body(body.clone());
				for (name, value) in &headers {
					request = request.header(name.as_str(), value.as_str());
				}
				request
			},
			&retry,
		)
		.await
		{
			Ok(response) => response,
			Err(error) => {
				if options
					.stream
					.cancel
					.as_ref()
					.is_some_and(CancellationToken::is_cancelled)
				{
					return Err(String::from("Request was aborted"));
				}
				let status = error.status;
				let body_text = match status {
					Some(status) => error
						.message
						.strip_prefix(&format!("{status}: "))
						.unwrap_or(&error.message)
						.to_string(),
					None => error.message.clone(),
				};
				let exception = exception_from_body(&body_text);
				let is_validation = exception.as_deref() == Some("ValidationException") || status == Some(400);
				if is_validation && !disable_preferred_strict_tools && has_preferred_strict_tools && attempts == 0 {
					let message = message_from_body(&body_text);
					if let Some(reason) = strict_tool_rejection_reason(&message) {
						disable_preferred_strict_tools = true;
						mark_strict_tools_rejected(options.stream.session_id.as_deref());
						attempts += 1;
						let mut details = Map::new();
						details.insert(String::from("reason"), json!(reason.as_str()));
						strict_fallback_diagnostic = Some(crate::types::AssistantMessageDiagnostic {
							diagnostic_type: String::from("bedrock_strict_tools_fallback"),
							timestamp: now_ms(),
							error: Some(crate::types::DiagnosticErrorInfo {
								name: None,
								message,
								stack: None,
								code: None,
							}),
							details: Some(details),
						});
						continue;
					}
				}
				return Err(format_bedrock_error(exception.as_deref(), &body_text, status));
			}
		};

		let request_id = header_value(&send, "x-amzn-requestid");
		let mut output = AssistantMessage {
			api: model.api.clone(),
			provider: model.provider.clone(),
			model: model.id.clone(),
			usage: Usage::zero(),
			stop_reason: StopReason::Pending,
			timestamp: now_ms(),
			..AssistantMessage::default()
		};
		if let Some(diagnostic) = strict_fallback_diagnostic.take() {
			append_assistant_message_diagnostic(&mut output, diagnostic);
		}
		let mut open_blocks: HashMap<usize, OpenBlock> = HashMap::new();
		let mut decoder = EventStreamDecoder::new();
		let mut pending: Vec<EventMessage> = Vec::new();
		{
			use futures::StreamExt;
			let mut byte_stream = send.bytes_stream();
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
				pending.extend(decoder.push(&chunk)?);
			}
			pending.extend(decoder.end()?);
		}

		for event in pending {
			if event.message_type == "exception" || event.message_type == "error" {
				let exception = event.exception_type.clone().unwrap_or_default();
				let body = String::from_utf8_lossy(&event.payload).to_string();
				let details = message_from_body(&body);
				let code = if exception.ends_with("Exception") {
					Some(exception.as_str())
				} else {
					None
				};
				let mut output = output.clone();
				if let Some(code) = code {
					let mut diag_details = Map::new();
					diag_details.insert(String::from("errorCode"), json!(code));
					if let Some(request_id) = &request_id {
						diag_details.insert(String::from("requestId"), json!(request_id));
					}
					append_assistant_message_diagnostic(
						&mut output,
						crate::types::AssistantMessageDiagnostic {
							diagnostic_type: String::from("bedrock_response_failure"),
							timestamp: now_ms(),
							error: Some(crate::types::DiagnosticErrorInfo {
								name: Some(exception.clone()),
								message: details.clone(),
								stack: None,
								code: None,
							}),
							details: Some(diag_details),
						},
					);
				}
				return Err(format_bedrock_error(Some(&exception), &body, None));
			}
			let payload: Value = serde_json::from_slice(&event.payload).map_err(|error| error.to_string())?;
			options.stream.notify_provider_stream_event_ref(model, &payload).await?;
			if let Some(message_start) = payload.get("messageStart") {
				let role = message_start.get("role").and_then(Value::as_str).unwrap_or("assistant");
				if role != "assistant" {
					return Err(String::from(
						"Unexpected assistant message start but got user message start instead",
					));
				}
				sender.push(AssistantMessageEvent::Start {
					partial: output.clone(),
				});
			} else if let Some(block_start) = payload.get("contentBlockStart") {
				handle_content_block_start(block_start, &mut open_blocks, &mut output, sender);
			} else if let Some(delta) = payload.get("contentBlockDelta") {
				handle_content_block_delta(delta, &mut open_blocks, &mut output, sender);
			} else if let Some(stop) = payload.get("contentBlockStop") {
				handle_content_block_stop(stop, &mut open_blocks, &mut output, sender);
			} else if let Some(message_stop) = payload.get("messageStop") {
				let reason = message_stop.get("stopReason").and_then(Value::as_str);
				output.raw_stop_reason = reason.map(str::to_string);
				let (stop_reason, error_message) = map_stop_reason(reason);
				output.stop_reason = stop_reason;
				if let Some(error_message) = error_message {
					output.error_message = Some(error_message);
				}
			} else if let Some(metadata) = payload.get("metadata") {
				handle_metadata(metadata, model, &mut output);
			}
		}

		if options
			.stream
			.cancel
			.as_ref()
			.is_some_and(CancellationToken::is_cancelled)
		{
			return Err(String::from("Request was aborted"));
		}
		if output.stop_reason == StopReason::Pending {
			return Err(String::from("Bedrock stream ended without a stop reason"));
		}
		if matches!(output.stop_reason, StopReason::Error | StopReason::Aborted) {
			return Err(output
				.error_message
				.clone()
				.unwrap_or_else(|| String::from("An unknown error occurred")));
		}
		flush_open_blocks(&mut open_blocks, &mut output);
		sender.push(AssistantMessageEvent::Done {
			reason: match output.stop_reason {
				StopReason::Length => crate::types::DoneReason::Length,
				StopReason::ToolUse => crate::types::DoneReason::ToolUse,
				StopReason::Deferred => crate::types::DoneReason::Deferred,
				_ => crate::types::DoneReason::Stop,
			},
			message: output.clone(),
		});
		sender.end(None);
		return Ok(());
	}
}

fn header_value(response: &crate::api::http::HttpResponse, name: &str) -> Option<String> {
	response.header_value(name)
}

fn message_from_body(body: &str) -> String {
	serde_json::from_str::<Value>(body)
		.ok()
		.and_then(|value| {
			value
				.get("message")
				.and_then(Value::as_str)
				.map(str::to_string)
				.or_else(|| value.get("Message").and_then(Value::as_str).map(str::to_string))
		})
		.unwrap_or_else(|| body.trim().to_string())
}

fn exception_from_body(body: &str) -> Option<String> {
	serde_json::from_str::<Value>(body).ok().and_then(|value| {
		value
			.get("__type")
			.and_then(Value::as_str)
			.map(|value| value.split('#').next().unwrap_or(value).to_string())
			.or_else(|| value.get("code").and_then(Value::as_str).map(str::to_string))
	})
}

fn bedrock_arn_region(model_id: &str) -> Option<String> {
	let rest = model_id.strip_prefix("arn:aws")?;
	let mut parts = rest.split(':');
	let _partition_extra = parts.next(); // empty or "-us-gov"
	let service = parts.next()?;
	if service != "bedrock" {
		return None;
	}
	parts.next().map(str::to_string)
}

fn handle_content_block_start(
	block_start: &Value,
	open_blocks: &mut HashMap<usize, OpenBlock>,
	output: &mut AssistantMessage,
	sender: &mut AssistantMessageEventStreamSender,
) {
	let Some(index) = block_start.get("contentBlockIndex").and_then(Value::as_u64) else {
		return;
	};
	let index = index as usize;
	if let Some(tool_use) = block_start.get("start").and_then(|start| start.get("toolUse")) {
		output.content.push(ContentBlock::ToolCall(ToolCall {
			id: tool_use
				.get("toolUseId")
				.and_then(Value::as_str)
				.unwrap_or_default()
				.to_string(),
			name: tool_use
				.get("name")
				.and_then(Value::as_str)
				.unwrap_or_default()
				.to_string(),
			arguments: Map::new(),
			thought_signature: None,
			namespace: None,
			arguments_error: None,
		}));
		let content_index = output.content.len() - 1;
		open_blocks.insert(
			index,
			OpenBlock {
				content_index,
				arguments: Some(ToolCallArgumentsStream::default()),
				redacted_chunks: None,
			},
		);
		sender.push(AssistantMessageEvent::ToolcallStart {
			content_index,
			partial: output.clone(),
		});
	}
}

fn handle_content_block_delta(
	delta_event: &Value,
	open_blocks: &mut HashMap<usize, OpenBlock>,
	output: &mut AssistantMessage,
	sender: &mut AssistantMessageEventStreamSender,
) {
	let Some(block_index) = delta_event.get("contentBlockIndex").and_then(Value::as_u64) else {
		return;
	};
	let block_index = block_index as usize;
	let Some(delta) = delta_event.get("delta") else {
		return;
	};
	let mut open = open_blocks.get_mut(&block_index);
	if let Some(text) = delta.get("text").and_then(Value::as_str) {
		if open.is_none() {
			output.content.push(ContentBlock::Text(TextContent {
				text: String::new(),
				text_signature: None,
			}));
			let content_index = output.content.len() - 1;
			open_blocks.insert(
				block_index,
				OpenBlock {
					content_index,
					arguments: None,
					redacted_chunks: None,
				},
			);
			sender.push(AssistantMessageEvent::TextStart {
				content_index,
				partial: output.clone(),
			});
			open = open_blocks.get_mut(&block_index);
		}
		if let Some(open) = open {
			let content_index = open.content_index;
			if let Some(ContentBlock::Text(block)) = output.content.get_mut(content_index) {
				block.text.push_str(text);
			}
			sender.push(AssistantMessageEvent::TextDelta {
				content_index,
				delta: text.to_string(),
				partial: output.clone(),
			});
		}
		return;
	}
	if let Some(tool_use) = delta.get("toolUse") {
		let Some(open) = open else { return };
		let content_index = open.content_index;
		let input = tool_use.get("input").and_then(Value::as_str).unwrap_or_default();
		if let (Some(arguments), Some(ContentBlock::ToolCall(block))) =
			(open.arguments.as_mut(), output.content.get_mut(content_index))
		{
			block.arguments = arguments.append(input);
			sender.push(AssistantMessageEvent::ToolcallDelta {
				content_index,
				delta: input.to_string(),
				partial: output.clone(),
			});
		}
		return;
	}
	if let Some(reasoning) = delta.get("reasoningContent") {
		if open.is_none() {
			output.content.push(ContentBlock::Thinking(ThinkingContent {
				thinking: String::new(),
				thinking_signature: Some(String::new()),
				redacted: None,
			}));
			let content_index = output.content.len() - 1;
			open_blocks.insert(
				block_index,
				OpenBlock {
					content_index,
					arguments: None,
					redacted_chunks: None,
				},
			);
			sender.push(AssistantMessageEvent::ThinkingStart {
				content_index,
				partial: output.clone(),
			});
			open = open_blocks.get_mut(&block_index);
		}
		let Some(open) = open else { return };
		let content_index = open.content_index;
		if let Some(text) = reasoning.get("text").and_then(Value::as_str) {
			if let Some(ContentBlock::Thinking(block)) = output.content.get_mut(content_index) {
				block.thinking.push_str(text);
			}
			sender.push(AssistantMessageEvent::ThinkingDelta {
				content_index,
				delta: text.to_string(),
				partial: output.clone(),
			});
		}
		if let Some(signature) = reasoning.get("signature").and_then(Value::as_str) {
			if let Some(ContentBlock::Thinking(block)) = output.content.get_mut(content_index) {
				if block.redacted != Some(true) {
					let existing = block.thinking_signature.clone().unwrap_or_default();
					block.thinking_signature = Some(format!("{existing}{signature}"));
				}
			}
		}
		if let Some(redacted) = reasoning.get("redactedContent").and_then(Value::as_str) {
			if !redacted.is_empty() {
				if let Some(ContentBlock::Thinking(block)) = output.content.get_mut(content_index) {
					if block.redacted != Some(true) {
						block.redacted = Some(true);
						block.thinking_signature = Some(String::new());
						block.thinking.push_str(REDACTED_THINKING_PLACEHOLDER);
						sender.push(AssistantMessageEvent::ThinkingDelta {
							content_index,
							delta: String::from(REDACTED_THINKING_PLACEHOLDER),
							partial: output.clone(),
						});
					}
				}
				if let Ok(bytes) = base64::engine::general_purpose::STANDARD.decode(redacted) {
					open.redacted_chunks.get_or_insert_with(Vec::new).extend(bytes);
				}
			}
		}
	}
}

fn flush_redacted_content(open: &mut OpenBlock, output: &mut AssistantMessage) {
	let Some(chunks) = open.redacted_chunks.take() else {
		return;
	};
	if let Some(ContentBlock::Thinking(block)) = output.content.get_mut(open.content_index) {
		block.thinking_signature = Some(base64::engine::general_purpose::STANDARD.encode(chunks));
	}
}

fn flush_open_blocks(open_blocks: &mut HashMap<usize, OpenBlock>, output: &mut AssistantMessage) {
	for open in open_blocks.values_mut() {
		flush_redacted_content(open, output);
	}
	open_blocks.clear();
}

fn handle_metadata(metadata: &Value, model: &Model, output: &mut AssistantMessage) {
	let Some(usage) = metadata.get("usage") else {
		return;
	};
	output.usage.input = usage.get("inputTokens").and_then(Value::as_f64).unwrap_or(0.0);
	output.usage.output = usage.get("outputTokens").and_then(Value::as_f64).unwrap_or(0.0);
	output.usage.cache_read = usage.get("cacheReadInputTokens").and_then(Value::as_f64).unwrap_or(0.0);
	output.usage.cache_write = usage
		.get("cacheWriteInputTokens")
		.and_then(Value::as_f64)
		.unwrap_or(0.0);
	output.usage.cache_write1h = usage.get("cacheDetails").and_then(Value::as_array).map(|details| {
		details
			.iter()
			.filter(|detail| detail.get("ttl").and_then(Value::as_str) == Some("1h"))
			.map(|detail| detail.get("inputTokens").and_then(Value::as_f64).unwrap_or(0.0))
			.sum()
	});
	let total = usage.get("totalTokens").and_then(Value::as_f64).unwrap_or(0.0);
	output.usage.total_tokens = if total != 0.0 {
		total
	} else {
		output.usage.input + output.usage.output
	};
	calculate_cost(model, &mut output.usage);
}

fn handle_content_block_stop(
	stop_event: &Value,
	open_blocks: &mut HashMap<usize, OpenBlock>,
	output: &mut AssistantMessage,
	sender: &mut AssistantMessageEventStreamSender,
) {
	let Some(block_index) = stop_event.get("contentBlockIndex").and_then(Value::as_u64) else {
		return;
	};
	let Some(open) = open_blocks.remove(&(block_index as usize)) else {
		return;
	};
	let index = open.content_index;
	let kind = match output.content.get(index) {
		Some(ContentBlock::Text(_)) => 0,
		Some(ContentBlock::Thinking(_)) => 1,
		Some(ContentBlock::ToolCall(_)) => 2,
		_ => 3,
	};
	match kind {
		0 => {
			let content = match output.content.get(index) {
				Some(ContentBlock::Text(block)) => block.text.clone(),
				_ => String::new(),
			};
			sender.push(AssistantMessageEvent::TextEnd {
				content_index: index,
				content,
				partial: output.clone(),
			});
		}
		1 => {
			let mut open = open;
			flush_redacted_content(&mut open, output);
			let content = match output.content.get(index) {
				Some(ContentBlock::Thinking(block)) => block.thinking.clone(),
				_ => String::new(),
			};
			sender.push(AssistantMessageEvent::ThinkingEnd {
				content_index: index,
				content,
				partial: output.clone(),
			});
		}
		2 => {
			if let (Some(arguments), Some(ContentBlock::ToolCall(block))) =
				(open.arguments, output.content.get_mut(index))
			{
				let (parsed, error) = arguments.finish();
				block.arguments = parsed;
				block.arguments_error = error;
			}
			let tool_call = match output.content.get(index) {
				Some(ContentBlock::ToolCall(block)) => block.clone(),
				_ => return,
			};
			sender.push(AssistantMessageEvent::ToolcallEnd {
				content_index: index,
				tool_call,
				partial: output.clone(),
			});
		}
		_ => {}
	}
}

/// `streamSimple` for Bedrock: maps thinking levels onto Claude thinking budgets/effort.
pub fn stream_simple(
	model: &Model,
	context: &TranscriptContext,
	options: Option<SimpleStreamOptions>,
) -> AssistantMessageEventStream {
	let base_options = build_base_options(model, context, options.as_ref(), None);
	let tool_choice = options.as_ref().and_then(|options| {
		options.tool_choice.as_ref().map(|choice| match choice {
			crate::types::ToolChoice::Auto => json!("auto"),
			crate::types::ToolChoice::None => json!("none"),
		})
	});
	let Some(options) = options else {
		return stream(
			model,
			context,
			Some(BedrockOptions {
				stream: base_options,
				tool_choice,
				..BedrockOptions::default()
			}),
		);
	};
	let Some(reasoning) = options.reasoning else {
		return stream(
			model,
			context,
			Some(BedrockOptions {
				stream: base_options,
				tool_choice,
				..BedrockOptions::default()
			}),
		);
	};
	if !is_anthropic_claude_model(model) || supports_adaptive_thinking(&model.id, &model.name) {
		return stream(
			model,
			context,
			Some(BedrockOptions {
				stream: base_options,
				tool_choice,
				reasoning: Some(reasoning),
				thinking_budgets: options.thinking_budgets.clone(),
				..BedrockOptions::default()
			}),
		);
	}
	let (adjusted_max_tokens, adjusted_thinking_budget) = adjust_max_tokens_for_thinking(
		base_options.max_tokens,
		model.max_tokens,
		reasoning,
		options.thinking_budgets.as_ref(),
	);
	let max_tokens = clamp_max_tokens_to_context(model, context, adjusted_max_tokens);
	let level = clamp_reasoning(Some(reasoning)).unwrap_or(ThinkingLevel::High);
	let mut budgets = options.thinking_budgets.clone().unwrap_or_default();
	let budget = adjusted_thinking_budget.min((max_tokens - 1024.0).max(0.0));
	match level {
		ThinkingLevel::Minimal => budgets.minimal = Some(budget as u64),
		ThinkingLevel::Low => budgets.low = Some(budget as u64),
		ThinkingLevel::Medium => budgets.medium = Some(budget as u64),
		ThinkingLevel::High => budgets.high = Some(budget as u64),
		_ => {}
	}
	let mut base = base_options;
	base.max_tokens = Some(max_tokens);
	stream(
		model,
		context,
		Some(BedrockOptions {
			stream: base,
			tool_choice,
			reasoning: Some(reasoning),
			thinking_budgets: Some(budgets),
			..BedrockOptions::default()
		}),
	)
}

// ============================================================================
// Event stream framing (`application/vnd.amazon.eventstream`)
// ============================================================================

#[derive(Debug, Clone)]
struct EventMessage {
	message_type: String,
	exception_type: Option<String>,
	payload: Vec<u8>,
}

struct EventStreamDecoder {
	buffer: Vec<u8>,
}

impl EventStreamDecoder {
	fn new() -> Self {
		Self { buffer: Vec::new() }
	}

	fn push(&mut self, bytes: &[u8]) -> Result<Vec<EventMessage>, String> {
		self.buffer.extend_from_slice(bytes);
		let mut messages = Vec::new();
		loop {
			if self.buffer.len() < 12 {
				break;
			}
			let total_length = u32::from_be_bytes(self.buffer[0..4].try_into().unwrap_or([0; 4])) as usize;
			let headers_length = u32::from_be_bytes(self.buffer[4..8].try_into().unwrap_or([0; 4])) as usize;
			if total_length < 16 || self.buffer.len() < total_length {
				break;
			}
			let message = self.buffer.drain(..total_length).collect::<Vec<u8>>();
			let headers_end = 12 + headers_length;
			if headers_end + 4 > message.len() {
				return Err(String::from("Invalid Bedrock event stream message"));
			}
			let mut headers = HashMap::new();
			let mut cursor = 12;
			while cursor < headers_end {
				let name_len = message[cursor] as usize;
				cursor += 1;
				if cursor + name_len + 1 > headers_end {
					return Err(String::from("Invalid Bedrock event stream header"));
				}
				let name = String::from_utf8_lossy(&message[cursor..cursor + name_len]).to_string();
				cursor += name_len;
				let value_type = message[cursor];
				cursor += 1;
				match value_type {
					7 => {
						if cursor + 2 > headers_end {
							return Err(String::from("Invalid Bedrock event stream header"));
						}
						let value_len = u16::from_be_bytes([message[cursor], message[cursor + 1]]) as usize;
						cursor += 2;
						if cursor + value_len > headers_end {
							return Err(String::from("Invalid Bedrock event stream header"));
						}
						let value = String::from_utf8_lossy(&message[cursor..cursor + value_len]).to_string();
						cursor += value_len;
						headers.insert(name, value);
					}
					2 => cursor += 1,
					3 => cursor += 2,
					4 => cursor += 4,
					5 => {
						if cursor + 4 > headers_end {
							return Err(String::from("Invalid Bedrock event stream header"));
						}
						let value_len =
							u32::from_be_bytes(message[cursor..cursor + 4].try_into().unwrap_or([0; 4])) as usize;
						cursor += 4 + value_len;
					}
					6 | 8 => {
						if cursor + 2 > headers_end {
							return Err(String::from("Invalid Bedrock event stream header"));
						}
						let value_len = u16::from_be_bytes([message[cursor], message[cursor + 1]]) as usize;
						cursor += 2 + value_len;
					}
					9 => cursor += 16,
					0 | 1 => {}
					_ => return Err(String::from("Unknown Bedrock event stream header type")),
				}
			}
			let payload = message[headers_end..message.len() - 4].to_vec();
			messages.push(EventMessage {
				message_type: headers.get(":message-type").cloned().unwrap_or_default(),
				exception_type: headers.get(":exception-type").cloned(),
				payload,
			});
		}
		Ok(messages)
	}

	fn end(&mut self) -> Result<Vec<EventMessage>, String> {
		self.push(&[])
	}
}
