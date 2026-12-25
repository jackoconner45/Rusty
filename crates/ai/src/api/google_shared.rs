//! Port of `packages/ai/src/api/google-shared.ts`.
//!
//! Shared request/response mapping for the Google Generative AI and Google Vertex providers. The
//! reference goes through the `@google/genai` SDK; this port builds the same REST JSON directly.

#![allow(
	clippy::collapsible_if,
	clippy::type_complexity,
	clippy::large_enum_variant,
	clippy::manual_map,
	clippy::unnecessary_filter_map
)]

use serde_json::{Map, Value, json};

use crate::api::constrained_sampling::{get_json_schema_tool_parameters, resolve_json_schema_strict_sampling};
use crate::api::transform_messages::transform_messages;
use crate::model_schema::{ModelInputModality, ModelThinkingLevel, ThinkingLevel};
use crate::models::clamp_thinking_level;
use crate::types::ThinkingBudgets;
use crate::types::{
	AssistantMessage, ContentBlock, Message, MessageContent, Model, StopReason, Tool, TranscriptContext,
};
use crate::utils::sanitize::sanitize_surrogates;
use crate::utils::transcript::{collapse_system_messages, without_initial_system_message};

/// Thinking level for Gemini models that use `thinkingLevel` instead of `thinkingBudget`.
pub type GoogleApiThinkingLevel = &'static str;
pub type ResolvedGoogleThinkingLevel = &'static str;

const BASE64_SIGNATURE_CHARS: &str = "ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/-_";

fn is_valid_thought_signature(signature: &str) -> bool {
	if signature.is_empty() || !signature.len().is_multiple_of(4) {
		return false;
	}
	let trimmed = signature.trim_end_matches('=');
	let padding = signature.len() - trimmed.len();
	padding <= 2 && trimmed.chars().all(|c| BASE64_SIGNATURE_CHARS.contains(c))
}

fn resolve_thought_signature(is_same_provider_and_model: bool, signature: Option<&str>) -> Option<String> {
	match signature {
		Some(signature) if is_same_provider_and_model && is_valid_thought_signature(signature) => {
			Some(signature.to_string())
		}
		_ => None,
	}
}

fn level_name(level: ModelThinkingLevel) -> &'static str {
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

pub fn model_thinking_level(level: ThinkingLevel) -> ModelThinkingLevel {
	match level {
		ThinkingLevel::Minimal => ModelThinkingLevel::Minimal,
		ThinkingLevel::Low => ModelThinkingLevel::Low,
		ThinkingLevel::Medium => ModelThinkingLevel::Medium,
		ThinkingLevel::High => ModelThinkingLevel::High,
		ThinkingLevel::Xhigh => ModelThinkingLevel::Xhigh,
		ThinkingLevel::Max => ModelThinkingLevel::Max,
	}
}

/// The major version in a Gemini model ID, such as 4 for `gemini-4-argon`.
pub fn get_gemini_major_version(model_id: &str) -> Option<u32> {
	let lower = model_id.to_lowercase();
	let index = lower.find("gemini")?;
	let rest = &lower[index + "gemini".len()..];
	let rest = rest.strip_prefix("-live").unwrap_or(rest);
	let rest = rest.strip_prefix('-')?;
	let digits: String = rest.chars().take_while(|c| c.is_ascii_digit()).collect();
	digits.parse::<u32>().ok()
}

/// Whether the model ID names Gemini 3 or later by its version.
pub fn is_gemini3_or_later_by_id(model_id: &str) -> bool {
	get_gemini_major_version(model_id).is_some_and(|version| version >= 3)
}

/// Whether the model ID names a model that takes `thinkingLevel`.
pub fn uses_thinking_level_by_id(model_id: &str) -> bool {
	let id = model_id.to_lowercase();
	let gemini_3_pro_or_flash = {
		let mut found = false;
		let mut search = id.as_str();
		while let Some(index) = search.find("gemini-3") {
			let after = &search[index + "gemini-3".len()..];
			let after = after.strip_prefix('.').map_or(after, |rest| {
				let skipped: usize = rest.chars().take_while(|c| c.is_ascii_digit()).count();
				&rest[skipped..]
			});
			if after.starts_with("-pro") || after.starts_with("-flash") {
				found = true;
				break;
			}
			search = &search[index + 1..];
		}
		found
	};
	gemini_3_pro_or_flash
		|| get_gemini_major_version(&id).unwrap_or(0) >= 4
		|| id == "gemini-flash-latest"
		|| id == "gemini-flash-lite-latest"
		|| id.contains("gemma4")
		|| id.contains("gemma-4")
}

/// Resolve a supported pi level or model-specific Google mapping to a standard Google level.
pub fn resolve_google_thinking_level(
	model: &Model,
	level: ModelThinkingLevel,
) -> Result<ResolvedGoogleThinkingLevel, String> {
	let mapped = model
		.thinking_level_map
		.as_ref()
		.and_then(|map| map.get(level))
		.flatten()
		.map(str::to_string);
	let resolved = match mapped {
		Some(ref mapped) => mapped.to_lowercase(),
		None => level_name(level).to_string(),
	};
	match resolved.as_str() {
		"minimal" => Ok("minimal"),
		"low" => Ok("low"),
		"medium" => Ok("medium"),
		"high" => Ok("high"),
		"xhigh" => Ok("xhigh"),
		_ => Err(format!(
			"Unsupported Google thinking level mapping for {}/{}: {} -> {:?}",
			model.provider,
			model.id,
			level_name(level),
			mapped
		)),
	}
}

/// Whether this model uses Gemini's discrete `thinkingLevel` instead of `thinkingBudget`.
pub fn uses_google_thinking_level(model: &Model) -> bool {
	match model
		.compat
		.as_ref()
		.and_then(|compat| compat.thinking_config.as_deref())
	{
		Some(format) => format == "level",
		None => uses_thinking_level_by_id(&model.id),
	}
}

pub fn to_google_thinking_level(level: ResolvedGoogleThinkingLevel) -> GoogleApiThinkingLevel {
	match level {
		"minimal" => "MINIMAL",
		"low" => "LOW",
		"medium" => "MEDIUM",
		"high" => "HIGH",
		_ => "XHIGH",
	}
}

/// Token budget for Gemini models that use `thinkingBudget`.
pub fn get_google_budget(
	model: &Model,
	resolved_level: ResolvedGoogleThinkingLevel,
	custom_budgets: Option<&ThinkingBudgets>,
) -> f64 {
	let level = if resolved_level == "xhigh" {
		"high"
	} else {
		resolved_level
	};
	let custom = custom_budgets.and_then(|budgets| match level {
		"minimal" => budgets.minimal,
		"low" => budgets.low,
		"medium" => budgets.medium,
		"high" => budgets.high,
		_ => None,
	});
	if let Some(custom) = custom {
		return custom as f64;
	}
	let budgets: Option<[f64; 4]> = if model.id.contains("2.5-pro") {
		Some([128.0, 2048.0, 8192.0, 32768.0])
	} else if model.id.contains("2.5-flash-lite") {
		Some([512.0, 2048.0, 8192.0, 24576.0])
	} else if model.id.contains("2.5-flash") {
		Some([128.0, 2048.0, 8192.0, 24576.0])
	} else {
		None
	};
	match budgets {
		Some(budgets) => match level {
			"minimal" => budgets[0],
			"low" => budgets[1],
			"medium" => budgets[2],
			_ => budgets[3],
		},
		None => -1.0,
	}
}

fn to_google_sdk_thinking_level(level: GoogleApiThinkingLevel) -> &'static str {
	match level {
		"MINIMAL" => "MINIMAL",
		"LOW" => "LOW",
		"MEDIUM" => "MEDIUM",
		"HIGH" => "HIGH",
		"XHIGH" => "XHIGH",
		_ => "THINKING_LEVEL_UNSPECIFIED",
	}
}

pub fn get_disabled_google_thinking_config(model: &Model) -> Value {
	if !uses_google_thinking_level(model) {
		return json!({ "thinkingBudget": 0 });
	}
	let fallback = clamp_thinking_level(model, ModelThinkingLevel::Off);
	if fallback == ModelThinkingLevel::Off {
		return json!({ "thinkingBudget": 0 });
	}
	match resolve_google_thinking_level(model, fallback) {
		Ok(resolved) => json!({ "thinkingLevel": to_google_sdk_thinking_level(to_google_thinking_level(resolved)) }),
		Err(_) => json!({ "thinkingBudget": 0 }),
	}
}

/// Whether a streamed Gemini `Part` should be treated as thinking.
pub fn is_thinking_part(part: &Value) -> bool {
	part.get("thought").and_then(Value::as_bool) == Some(true)
}

/// Retain thought signatures during streaming: later deltas may omit them.
pub fn retain_thought_signature(existing: Option<&str>, incoming: Option<&str>) -> Option<String> {
	match incoming {
		Some(incoming) if !incoming.is_empty() => Some(incoming.to_string()),
		_ => existing.map(str::to_string),
	}
}

/// Whether function calls and responses must carry the tool call ID.
pub fn requires_tool_call_id(model: &Model) -> bool {
	if let Some(requires) = model.compat.as_ref().and_then(|compat| compat.requires_tool_call_id) {
		return requires;
	}
	model.id.starts_with("claude-") || model.id.starts_with("gpt-oss-") || is_gemini3_or_later_by_id(&model.id)
}

fn supports_multimodal_function_response(model_id: &str) -> bool {
	match get_gemini_major_version(model_id) {
		Some(version) => version >= 3,
		None => true,
	}
}

fn normalize_google_tool_call_id(id: &str) -> String {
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

fn text_part(text: &str) -> Value {
	json!({ "text": sanitize_surrogates(text) })
}

fn image_part(mime_type: &str, data: &str) -> Value {
	json!({ "inlineData": { "mimeType": mime_type, "data": data } })
}

/// Convert internal messages to Gemini `Content[]` format.
pub fn convert_messages(model: &Model, context: &TranscriptContext) -> Vec<Value> {
	let collapsed = collapse_system_messages(context);
	let conversation = without_initial_system_message(&collapsed.messages);
	let requires_id = requires_tool_call_id(model);
	let normalize = move |id: &str, _model: &Model, _source: &AssistantMessage| -> String {
		if requires_id {
			normalize_google_tool_call_id(id)
		} else {
			id.to_string()
		}
	};
	let transformed = transform_messages(&conversation, model, Some(&normalize));
	let mut contents: Vec<Value> = Vec::new();
	for message in &transformed {
		match message {
			Message::User(user) => match &user.content {
				MessageContent::Text(text) => {
					contents.push(json!({ "role": "user", "parts": [text_part(text)] }));
				}
				MessageContent::Blocks(blocks) => {
					let mut parts: Vec<Value> = Vec::new();
					for block in blocks {
						match block {
							ContentBlock::Text(text) => parts.push(text_part(&text.text)),
							ContentBlock::Image(image) => parts.push(image_part(&image.mime_type, &image.data)),
							_ => {}
						}
					}
					if parts.is_empty() {
						continue;
					}
					contents.push(json!({ "role": "user", "parts": parts }));
				}
			},
			Message::Assistant(assistant) => {
				let mut parts: Vec<Value> = Vec::new();
				let same = assistant.provider == model.provider && assistant.model == model.id;
				for block in &assistant.content {
					match block {
						ContentBlock::Text(text) => {
							let signature = resolve_thought_signature(same, text.text_signature.as_deref());
							if text.text.trim().is_empty() && signature.is_none() {
								continue;
							}
							let mut part = Map::new();
							part.insert(String::from("text"), json!(sanitize_surrogates(&text.text)));
							if let Some(signature) = signature {
								part.insert(String::from("thoughtSignature"), json!(signature));
							}
							parts.push(Value::Object(part));
						}
						ContentBlock::Thinking(thinking) => {
							if same {
								let signature = resolve_thought_signature(same, thinking.thinking_signature.as_deref());
								if thinking.thinking.trim().is_empty() && signature.is_none() {
									continue;
								}
								let mut part = Map::new();
								part.insert(String::from("thought"), json!(true));
								part.insert(String::from("text"), json!(sanitize_surrogates(&thinking.thinking)));
								if let Some(signature) = signature {
									part.insert(String::from("thoughtSignature"), json!(signature));
								}
								parts.push(Value::Object(part));
							} else {
								if thinking.thinking.trim().is_empty() {
									continue;
								}
								parts.push(text_part(&thinking.thinking));
							}
						}
						ContentBlock::ToolCall(tool_call) => {
							let signature = resolve_thought_signature(same, tool_call.thought_signature.as_deref());
							let mut function_call = Map::new();
							function_call.insert(String::from("name"), json!(tool_call.name));
							function_call.insert(String::from("args"), json!(tool_call.arguments));
							if requires_id {
								function_call.insert(String::from("id"), json!(tool_call.id));
							}
							let mut part = Map::new();
							part.insert(String::from("functionCall"), Value::Object(function_call));
							if let Some(signature) = signature {
								part.insert(String::from("thoughtSignature"), json!(signature));
							}
							parts.push(Value::Object(part));
						}
						ContentBlock::Image(_) => {}
					}
				}
				if parts.is_empty() {
					continue;
				}
				contents.push(json!({ "role": "model", "parts": parts }));
			}
			Message::ToolResult(result) => {
				let text_result = result
					.content
					.iter()
					.filter_map(|block| match block {
						ContentBlock::Text(text) => Some(text.text.as_str()),
						_ => None,
					})
					.collect::<Vec<_>>()
					.join("\n");
				let images: Vec<&crate::types::ImageContent> = if model.input.contains(&ModelInputModality::Image) {
					result
						.content
						.iter()
						.filter_map(|block| match block {
							ContentBlock::Image(image) => Some(image),
							_ => None,
						})
						.collect()
				} else {
					Vec::new()
				};
				let has_text = !text_result.trim().is_empty();
				let has_images = !images.is_empty();
				let multimodal = supports_multimodal_function_response(&model.id);
				let response_value = if has_text {
					sanitize_surrogates(&text_result)
				} else if has_images {
					String::from("(see attached image)")
				} else {
					String::new()
				};
				let image_parts: Vec<Value> = images
					.iter()
					.map(|image| image_part(&image.mime_type, &image.data))
					.collect();
				let mut function_response = Map::new();
				function_response.insert(String::from("name"), json!(result.tool_name));
				function_response.insert(
					String::from("response"),
					if result.is_error {
						json!({ "error": response_value })
					} else {
						json!({ "output": response_value })
					},
				);
				if has_images && multimodal {
					function_response.insert(String::from("parts"), json!(image_parts));
				}
				if requires_id {
					function_response.insert(String::from("id"), json!(result.tool_call_id));
				}
				let part = json!({ "functionResponse": Value::Object(function_response) });
				let merge = contents.last().is_some_and(|last| {
					last.get("role").and_then(Value::as_str) == Some("user")
						&& last
							.get("parts")
							.and_then(Value::as_array)
							.is_some_and(|parts| parts.iter().any(|p| p.get("functionResponse").is_some()))
				});
				if merge {
					if let Some(last) = contents.last_mut() {
						if let Some(parts) = last.get_mut("parts").and_then(Value::as_array_mut) {
							parts.push(part);
						}
					}
				} else {
					contents.push(json!({ "role": "user", "parts": [part] }));
				}
				if has_images && !multimodal {
					let mut parts = vec![text_part("Tool result image:")];
					parts.extend(image_parts);
					contents.push(json!({ "role": "user", "parts": parts }));
				}
			}
			Message::System(_) => {}
		}
	}
	contents
}

const JSON_SCHEMA_META_DECLARATIONS: [&str; 8] = [
	"$schema",
	"$id",
	"$anchor",
	"$dynamicAnchor",
	"$vocabulary",
	"$comment",
	"$defs",
	"definitions",
];

/// Strip meta-declarations from a schema object.
fn sanitize_for_open_api(schema: &Value) -> Value {
	match schema {
		Value::Object(object) => {
			let mut result = Map::new();
			for (key, value) in object {
				if JSON_SCHEMA_META_DECLARATIONS.contains(&key.as_str()) {
					continue;
				}
				result.insert(key.clone(), sanitize_for_open_api(value));
			}
			Value::Object(result)
		}
		other => other.clone(),
	}
}

const JSON_SCHEMA_NAME_MAPS: [&str; 6] = [
	"properties",
	"patternProperties",
	"$defs",
	"definitions",
	"dependentSchemas",
	"dependencies",
];

const JSON_SCHEMA_SUBSCHEMAS: [&str; 16] = [
	"additionalProperties",
	"unevaluatedProperties",
	"propertyNames",
	"items",
	"prefixItems",
	"additionalItems",
	"unevaluatedItems",
	"contains",
	"allOf",
	"anyOf",
	"oneOf",
	"not",
	"if",
	"then",
	"else",
	"contentSchema",
];

/// Rewrite string and number `const` values to single-value `enum`s.
fn rewrite_const_as_enum(schema: &Value, is_name_map: bool) -> Value {
	match schema {
		Value::Array(items) => Value::Array(items.iter().map(|item| rewrite_const_as_enum(item, false)).collect()),
		Value::Object(object) => {
			let mut result = Map::new();
			for (key, value) in object {
				if is_name_map || JSON_SCHEMA_SUBSCHEMAS.contains(&key.as_str()) {
					result.insert(key.clone(), rewrite_const_as_enum(value, false));
				} else if JSON_SCHEMA_NAME_MAPS.contains(&key.as_str()) {
					result.insert(key.clone(), rewrite_const_as_enum(value, true));
				} else {
					result.insert(key.clone(), value.clone());
				}
			}
			if !is_name_map && result.contains_key("const") && !result.contains_key("enum") {
				let value = result.get("const").cloned().unwrap_or(Value::Null);
				if matches!(value, Value::String(_) | Value::Number(_)) {
					result.remove("const");
					result.insert(String::from("enum"), json!([value]));
				}
			}
			Value::Object(result)
		}
		other => other.clone(),
	}
}

/// Convert tools to Gemini function declarations format.
pub fn convert_tools(
	tools: &[Tool],
	use_parameters: bool,
	supports_strict_mode: bool,
) -> Result<Option<Value>, String> {
	if tools.is_empty() {
		return Ok(None);
	}
	let mut declarations = Vec::new();
	for tool in tools {
		let strict = resolve_json_schema_strict_sampling(tool, supports_strict_mode, None)?;
		let parameters = get_json_schema_tool_parameters(tool, strict);
		let mut declaration = Map::new();
		declaration.insert(String::from("name"), json!(tool.name));
		declaration.insert(String::from("description"), json!(tool.description));
		if use_parameters {
			declaration.insert(String::from("parameters"), sanitize_for_open_api(&parameters));
		} else {
			declaration.insert(
				String::from("parametersJsonSchema"),
				rewrite_const_as_enum(&parameters, false),
			);
		}
		declarations.push(Value::Object(declaration));
	}
	Ok(Some(json!([{ "functionDeclarations": declarations }])))
}

/// Gemini 3+ enforces required function parameters in validated tool-calling modes.
pub fn supports_google_strict_tool_sampling(model: &Model) -> bool {
	model
		.compat
		.as_ref()
		.and_then(|compat| compat.supports_strict_mode)
		.unwrap_or_else(|| is_gemini3_or_later_by_id(&model.id))
}

fn map_tool_choice(choice: &str) -> &'static str {
	match choice {
		"none" => "NONE",
		"any" => "ANY",
		_ => "AUTO",
	}
}

pub fn resolve_google_function_calling_mode(
	tools: &[Tool],
	tool_choice: Option<&str>,
	supports_strict_mode: bool,
) -> Result<Option<&'static str>, String> {
	let mut use_strict_mode = false;
	for tool in tools {
		if resolve_json_schema_strict_sampling(tool, supports_strict_mode, None)? == Some(true) {
			use_strict_mode = true;
			break;
		}
	}
	if matches!(tool_choice, Some("none") | Some("any")) {
		return Ok(tool_choice.map(map_tool_choice));
	}
	if use_strict_mode {
		return Ok(Some("VALIDATED"));
	}
	Ok(tool_choice.map(map_tool_choice))
}

/// Format prompt-block metadata returned instead of response candidates.
pub fn format_google_prompt_block_error(provider_name: &str, feedback: &Value) -> String {
	let block_reason = feedback.get("blockReason").and_then(Value::as_str);
	let mut details = vec![format!(
		"{provider_name} prompt blocked: {}",
		block_reason.unwrap_or("unknown reason")
	)];
	if let Some(message) = feedback.get("blockReasonMessage").and_then(Value::as_str) {
		details.push(message.to_string());
	}
	if let Some(ratings) = feedback.get("safetyRatings").and_then(Value::as_array) {
		let ratings: Vec<String> = ratings
			.iter()
			.filter_map(|rating| {
				let category = rating.get("category").and_then(Value::as_str)?;
				let probability = rating.get("probability").and_then(Value::as_str);
				Some(match probability {
					Some(probability) => format!("{category} ({probability})"),
					None => category.to_string(),
				})
			})
			.collect();
		if !ratings.is_empty() {
			details.push(format!(
				"Safety rating{}: {}",
				if ratings.len() == 1 { "" } else { "s" },
				ratings.join(", ")
			));
		}
	}
	details.join(". ")
}

/// Map Gemini `FinishReason` to our `StopReason`.
pub fn map_stop_reason(reason: &str) -> Result<StopReason, String> {
	Ok(match reason {
		"STOP" => StopReason::Stop,
		"MAX_TOKENS" | "CONTINUATION" => StopReason::Length,
		"BLOCKLIST"
		| "PROHIBITED_CONTENT"
		| "SPII"
		| "SAFETY"
		| "IMAGE_SAFETY"
		| "IMAGE_PROHIBITED_CONTENT"
		| "IMAGE_RECITATION"
		| "IMAGE_OTHER"
		| "RECITATION"
		| "FINISH_REASON_UNSPECIFIED"
		| "OTHER"
		| "LANGUAGE"
		| "MALFORMED_FUNCTION_CALL"
		| "UNEXPECTED_TOOL_CALL"
		| "TOO_MANY_TOOL_CALLS"
		| "NO_IMAGE"
		| "MISSING_THOUGHT_SIGNATURE"
		| "MALFORMED_RESPONSE"
		| "ESCALATION"
		| "PUP_LIMITED_DISABLED"
		| "MODEL_ARMOR" => StopReason::Error,
		other => return Err(format!("Unhandled stop reason: {other}")),
	})
}
