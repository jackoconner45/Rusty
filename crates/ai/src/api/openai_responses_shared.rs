//! Port of `packages/ai/src/api/openai-responses-shared.ts`.

#![allow(
	clippy::collapsible_if,
	clippy::type_complexity,
	clippy::extend_with_drain,
	clippy::large_enum_variant,
	clippy::manual_map,
	clippy::unnecessary_filter_map,
	clippy::while_let_loop,
	clippy::explicit_counter_loop,
	clippy::never_loop,
	clippy::needless_return
)]

use std::collections::{HashMap, HashSet};

use serde_json::{Map, Value, json};

use crate::api::constrained_sampling::{
	GrammarToolInputJsonBuffer, append_grammar_tool_input_json_delta, close_grammar_tool_input_json,
	get_grammar_tool_input, get_json_schema_tool_parameters, resolve_grammar_constrained_sampling,
	resolve_json_schema_strict_sampling,
};
use crate::api::transform_messages::transform_messages;
use crate::model_schema::ModelInputModality;
use crate::models::calculate_cost;
use crate::types::{
	AssistantMessage, AssistantMessageDiagnostic, AssistantMessageEvent, ContentBlock, Message, MessageContent, Model,
	StopReason, TextContent, ThinkingContent, Tool, ToolCall, TranscriptContext,
};
use crate::utils::diagnostics::{append_assistant_message_diagnostic, now_ms};
use crate::utils::event_stream::AssistantMessageEventStreamSender;
use crate::utils::hash::short_hash;
use crate::utils::sanitize::sanitize_surrogates;
use crate::utils::streaming_json::ToolCallArgumentsStream;
use crate::utils::text::{get_system_message_text, render_system_message_update};
use crate::utils::transcript::{TranscriptToolSupport, resolve_transcript, resolve_transcript_tools};

fn encode_text_signature_v1(id: &str, phase: Option<&str>) -> String {
	let mut payload = Map::new();
	payload.insert(String::from("v"), json!(1));
	payload.insert(String::from("id"), json!(id));
	if let Some(phase) = phase {
		payload.insert(String::from("phase"), json!(phase));
	}
	Value::Object(payload).to_string()
}

fn parse_text_signature(signature: Option<&str>) -> Option<(String, Option<String>)> {
	let signature = signature?;
	if signature.is_empty() {
		return None;
	}
	if signature.starts_with('{') {
		if let Ok(parsed) = serde_json::from_str::<Value>(signature) {
			if parsed.get("v").and_then(Value::as_i64) == Some(1) {
				if let Some(id) = parsed.get("id").and_then(Value::as_str) {
					let phase = parsed
						.get("phase")
						.and_then(Value::as_str)
						.filter(|phase| matches!(*phase, "commentary" | "final_answer"))
						.map(str::to_string);
					return Some((id.to_string(), phase));
				}
			}
		}
	}
	Some((signature.to_string(), None))
}

fn convert_tool_result_output(model: &Model, content: &[ContentBlock]) -> Value {
	let text_result = content
		.iter()
		.filter_map(|block| match block {
			ContentBlock::Text(text) => Some(text.text.as_str()),
			_ => None,
		})
		.collect::<Vec<_>>()
		.join("\n");
	let images: Vec<&crate::types::ImageContent> = content
		.iter()
		.filter_map(|block| match block {
			ContentBlock::Image(image) => Some(image),
			_ => None,
		})
		.collect();
	let has_text = !text_result.trim().is_empty();
	if images.is_empty() || !model.input.contains(&ModelInputModality::Image) {
		let text = if has_text {
			text_result.to_string()
		} else if !images.is_empty() {
			String::from("(see attached image)")
		} else {
			String::from("(no tool output)")
		};
		return json!(sanitize_surrogates(&text));
	}
	let mut output = Vec::new();
	if has_text {
		output.push(json!({ "type": "input_text", "text": sanitize_surrogates(&text_result) }));
	}
	for image in images {
		output.push(json!({
			"type": "input_image",
			"detail": "auto",
			"image_url": format!("data:{};base64,{}", image.mime_type, image.data),
		}));
	}
	Value::Array(output)
}

#[derive(Clone, Debug, Default)]
pub struct ResponsesPromptOptions {
	pub grammar_tool_input_properties: std::collections::BTreeMap<String, String>,
	pub supports_mid_convo_system_messages: bool,
	pub supports_additional_tools: bool,
	pub supports_tool_search: bool,
	pub supports_strict_mode: bool,
	pub supports_open_ai_grammar_tools: bool,
	pub configuration_update_effort: Option<String>,
}

fn get_responses_tool_support(options: &ResponsesPromptOptions) -> TranscriptToolSupport {
	if options.supports_mid_convo_system_messages && options.supports_additional_tools {
		return TranscriptToolSupport::Changes;
	}
	if options.supports_tool_search {
		return TranscriptToolSupport::Additions;
	}
	TranscriptToolSupport::None
}

fn render_incremental_tools_notice(unavailable: &HashSet<String>) -> String {
	let notice = "This is an incremental tools update. Previously declared tools remain available unless explicitly marked unavailable. A tool declared again here is available again, and its latest definition replaces the earlier one.";
	if unavailable.is_empty() {
		notice.to_string()
	} else {
		let mut names: Vec<&str> = unavailable.iter().map(String::as_str).collect();
		names.sort_unstable();
		format!("{notice}\nStill unavailable: {}.", names.join(", "))
	}
}

fn render_tool_removal_notice(names: &[String]) -> String {
	format!(
		"The following tools are no longer available. Do not call them:\n{}",
		names
			.iter()
			.map(|name| format!("- {name}"))
			.collect::<Vec<_>>()
			.join("\n")
	)
}

#[derive(Clone, Debug, Default)]
pub struct ResponsesPrompt {
	pub input: Vec<Value>,
	pub request_tools: Vec<Value>,
}

pub fn prepare_responses_prompt(
	model: &Model,
	context: &TranscriptContext,
	allowed_tool_call_providers: &[&str],
	options: &ResponsesPromptOptions,
) -> ResponsesPrompt {
	let normalized = resolve_transcript(context, options.supports_mid_convo_system_messages);
	let mut messages: Vec<Value> = Vec::new();
	let normalize_id_part = |part: &str| -> String {
		let sanitized: String = part
			.chars()
			.map(|c| {
				if c.is_ascii_alphanumeric() || c == '_' || c == '-' {
					c
				} else {
					'_'
				}
			})
			.collect();
		let truncated: String = sanitized.chars().take(64).collect();
		truncated.trim_end_matches('_').to_string()
	};
	let build_foreign_item_id = |item_id: &str| -> String {
		let normalized = format!("fc_{}", short_hash(item_id));
		normalized.chars().take(64).collect()
	};
	let allowed = allowed_tool_call_providers.contains(&model.provider.as_str());
	let normalize_tool_call_id = |id: &str, _model: &Model, source: &AssistantMessage| -> String {
		if !allowed {
			return normalize_id_part(id);
		}
		let Some(separator) = id.find('|') else {
			return normalize_id_part(id);
		};
		let call_id = normalize_id_part(&id[..separator]);
		let item_raw = &id[separator + 1..];
		let is_foreign = source.provider != model.provider || source.api != model.api;
		let mut item_id = if is_foreign {
			build_foreign_item_id(item_raw)
		} else {
			normalize_id_part(item_raw)
		};
		if !item_id.starts_with("fc_") {
			item_id = normalize_id_part(&format!("fc_{item_id}"));
		}
		format!("{call_id}|{item_id}")
	};
	let transformed = transform_messages(&normalized.messages, model, Some(&normalize_tool_call_id));
	let tool_support = get_responses_tool_support(options);
	let transcript_tools = resolve_transcript_tools(&normalized.messages, tool_support);
	let instruction_role =
		if model.reasoning && model.compat.as_ref().and_then(|compat| compat.supports_developer_role) != Some(false) {
			"developer"
		} else {
			"system"
		};
	let mut declared_additional_tools = false;
	let mut unavailable_tools: HashSet<String> = HashSet::new();
	let mut previous_effort: Option<String> = None;
	let mut request_effort_baseline: Option<String> = None;

	let convert_tools = |tools: &[Tool], tool_search_result: bool| -> Vec<Value> {
		convert_responses_tools(
			tools,
			options.supports_strict_mode,
			options.supports_open_ai_grammar_tools,
			tool_search_result,
		)
	};

	let mut push_configuration_update = |effort: &str, messages: &mut Vec<Value>| {
		if options.configuration_update_effort.is_some() {
			if previous_effort.as_deref() == Some(effort) {
				return;
			}
			previous_effort = Some(effort.to_string());
			if request_effort_baseline.is_none() {
				request_effort_baseline = Some(effort.to_string());
				return;
			}
		}
		messages.push(json!({ "type": "configuration_update", "reasoning": { "effort": effort } }));
	};

	let mut message_index = 0usize;
	let mut source_index = 0usize;
	let mut system_index = 0usize;
	for message in &transformed {
		let is_leading_system = source_index == 0 && matches!(message, Message::System(_));
		source_index += 1;
		match message {
			Message::System(system) => {
				let anchors = system_index >= transcript_tools.folded_system_messages;
				system_index += 1;
				if anchors {
					let tools = system.tools_added.clone().unwrap_or_default();
					for tool in &tools {
						unavailable_tools.remove(&tool.name);
					}
					if !tools.is_empty() {
						match tool_support {
							TranscriptToolSupport::Changes => {
								if declared_additional_tools {
									let notice = render_incremental_tools_notice(&unavailable_tools);
									messages.push(json!({ "role": instruction_role, "content": notice }));
								}
								declared_additional_tools = true;
								messages.push(json!({
									"type": "additional_tools",
									"role": "developer",
									"tools": convert_tools(&tools, false),
								}));
							}
							TranscriptToolSupport::Additions => {
								let names: Vec<String> = tools.iter().map(|tool| tool.name.clone()).collect();
								let call_id = format!(
									"pi_tool_load_{}",
									short_hash(&format!("system:{message_index}:{}", names.join(",")))
								);
								messages.push(json!({
									"type": "tool_search_call",
									"call_id": call_id,
									"execution": "client",
									"status": "completed",
									"arguments": { "query": names.join(" "), "limit": names.len() },
								}));
								messages.push(json!({
									"type": "tool_search_output",
									"call_id": call_id,
									"execution": "client",
									"status": "completed",
									"tools": convert_tools(&tools, true),
								}));
							}
							TranscriptToolSupport::None => {}
						}
					}
				}
				let mut parts = vec![if is_leading_system {
					get_system_message_text(system)
				} else {
					render_system_message_update(system)
				}];
				if anchors {
					let added: HashSet<String> = system
						.tools_added
						.clone()
						.unwrap_or_default()
						.iter()
						.map(|tool| tool.name.clone())
						.collect();
					let removed: Vec<String> = system
						.tools_removed
						.clone()
						.unwrap_or_default()
						.into_iter()
						.map(|tool| tool.name)
						.filter(|name| !added.contains(name))
						.collect();
					if !removed.is_empty() {
						parts.push(render_tool_removal_notice(&removed));
						for name in removed {
							unavailable_tools.insert(name);
						}
					}
				}
				let text = parts
					.into_iter()
					.filter(|part| !part.is_empty())
					.collect::<Vec<_>>()
					.join("\n\n");
				if !text.is_empty() {
					messages.push(json!({ "role": instruction_role, "content": sanitize_surrogates(&text) }));
				}
			}
			Message::User(user) => match &user.content {
				MessageContent::Text(text) => messages.push(json!({
					"role": "user",
					"content": [{ "type": "input_text", "text": sanitize_surrogates(text) }],
				})),
				MessageContent::Blocks(blocks) => {
					let content: Vec<Value> = blocks
						.iter()
						.filter_map(|block| match block {
							ContentBlock::Text(text) => Some(json!({
								"type": "input_text",
								"text": sanitize_surrogates(&text.text),
							})),
							ContentBlock::Image(image) => Some(json!({
								"type": "input_image",
								"detail": "auto",
								"image_url": format!("data:{};base64,{}", image.mime_type, image.data),
							})),
							_ => None,
						})
						.collect();
					if !content.is_empty() {
						messages.push(json!({ "role": "user", "content": content }));
					}
				}
			},
			Message::Assistant(assistant) => {
				let mut output: Vec<Value> = Vec::new();
				let is_same_provider_and_api = assistant.provider == model.provider && assistant.api == model.api;
				let is_same_model = is_same_provider_and_api && assistant.model == model.id;
				let is_different_model = is_same_provider_and_api && assistant.model != model.id;
				let mut text_block_index = 0usize;
				for block in &assistant.content {
					match block {
						ContentBlock::Thinking(thinking) => {
							if let Some(signature) = &thinking.thinking_signature {
								if let Ok(item) = serde_json::from_str::<Value>(signature) {
									output.push(item);
								}
							}
						}
						ContentBlock::Text(text) => {
							let parsed_signature = parse_text_signature(text.text_signature.as_deref());
							let fallback_message_id = if text_block_index == 0 {
								format!("msg_pi_{message_index}")
							} else {
								format!("msg_pi_{message_index}_{text_block_index}")
							};
							text_block_index += 1;
							let mut message_id = parsed_signature
								.as_ref()
								.map(|(id, _)| id.clone())
								.unwrap_or(fallback_message_id);
							if message_id.chars().count() > 64 {
								message_id = format!("msg_{}", short_hash(&message_id));
							}
							let mut item = Map::new();
							item.insert(String::from("type"), json!("message"));
							item.insert(String::from("role"), json!("assistant"));
							item.insert(
								String::from("content"),
								json!([{
									"type": "output_text",
									"text": sanitize_surrogates(&text.text),
									"annotations": [],
								}]),
							);
							item.insert(String::from("status"), json!("completed"));
							item.insert(String::from("id"), json!(message_id));
							if let Some((_, Some(phase))) = &parsed_signature {
								item.insert(String::from("phase"), json!(phase));
							}
							output.push(Value::Object(item));
						}
						ContentBlock::ToolCall(call) => {
							let (call_id, item_raw) = call.id.split_once('|').unwrap_or((call.id.as_str(), ""));
							let custom_property = options.grammar_tool_input_properties.get(&call.name);
							let prefix = if custom_property.is_some() { "ctc_" } else { "fc_" };
							let mut item_id = Some(item_raw.to_string());
							if is_different_model || !item_raw.starts_with(prefix) || item_raw.is_empty() {
								item_id = None;
							}
							let mut replayed = Map::new();
							if let Some(item_id) = &item_id {
								replayed.insert(String::from("id"), json!(item_id));
							}
							replayed.insert(String::from("call_id"), json!(call_id));
							replayed.insert(String::from("name"), json!(call.name));
							replayed.insert(String::from("status"), json!("completed"));
							if is_same_model {
								if let Some(namespace) = &call.namespace {
									replayed.insert(String::from("namespace"), json!(namespace));
								}
							}
							if let Some(property) = custom_property {
								replayed.insert(String::from("type"), json!("custom_tool_call"));
								replayed.insert(
									String::from("input"),
									json!(sanitize_surrogates(
										&get_grammar_tool_input(&call.name, &call.arguments, property)
											.unwrap_or_default()
									)),
								);
							} else {
								replayed.insert(String::from("type"), json!("function_call"));
								replayed.insert(
									String::from("arguments"),
									json!(Value::Object(call.arguments.clone()).to_string()),
								);
							}
							output.push(Value::Object(replayed));
						}
						ContentBlock::Image(_) => {}
					}
				}
				if output.is_empty() {
					continue;
				}
				if options.configuration_update_effort.is_some() && is_same_model {
					if let Some(level) = &assistant.provider_thinking_level {
						push_configuration_update(level, &mut messages);
					}
				}
				messages.extend(output);
			}
			Message::ToolResult(result) => {
				let call_id = result.tool_call_id.split('|').next().unwrap_or_default();
				let output = convert_tool_result_output(model, &result.content);
				if options.grammar_tool_input_properties.contains_key(&result.tool_name) {
					messages.push(json!({
						"type": "custom_tool_call_output",
						"call_id": call_id,
						"output": output,
					}));
				} else {
					messages.push(json!({
						"type": "function_call_output",
						"call_id": call_id,
						"output": output,
					}));
				}
			}
		}
		if !is_leading_system {
			message_index += 1;
		}
	}
	if let Some(effort) = &options.configuration_update_effort {
		push_configuration_update(effort, &mut messages);
	}
	let _ = request_effort_baseline;
	ResponsesPrompt {
		input: messages,
		request_tools: convert_tools(&transcript_tools.request_tools, false),
	}
}

pub fn convert_responses_tools(
	tools: &[Tool],
	supports_strict_mode: bool,
	supports_open_ai_grammar_tools: bool,
	tool_search_result: bool,
) -> Vec<Value> {
	tools
		.iter()
		.filter_map(|tool| {
			if let Ok(Some(grammar)) = resolve_grammar_constrained_sampling(tool, supports_open_ai_grammar_tools) {
				let mut value = Map::new();
				value.insert(String::from("type"), json!("custom"));
				value.insert(String::from("name"), json!(tool.name));
				value.insert(String::from("description"), json!(tool.description));
				value.insert(
					String::from("format"),
					json!({
						"type": "grammar",
						"syntax": match grammar.format {
							crate::api::constrained_sampling::GrammarFormat::Lark => "lark",
							crate::api::constrained_sampling::GrammarFormat::Regex => "regex",
						},
						"definition": grammar.definition,
					}),
				);
				if tool_search_result {
					value.insert(String::from("defer_loading"), json!(true));
				}
				return Some(Value::Object(value));
			}
			let constrained_strict = resolve_json_schema_strict_sampling(tool, supports_strict_mode, None)
				.ok()
				.flatten();
			let strict = constrained_strict.unwrap_or(false);
			let mut function = Map::new();
			function.insert(String::from("type"), json!("function"));
			function.insert(String::from("name"), json!(tool.name));
			function.insert(String::from("description"), json!(tool.description));
			function.insert(
				String::from("parameters"),
				get_json_schema_tool_parameters(tool, Some(strict)),
			);
			if tool_search_result {
				function.insert(String::from("defer_loading"), json!(true));
			}
			if supports_strict_mode {
				function.insert(String::from("strict"), json!(strict));
			}
			Some(Value::Object(function))
		})
		.collect()
}

enum ToolCallInput {
	Json(ToolCallArgumentsStream),
	Custom {
		property: String,
		buffer: GrammarToolInputJsonBuffer,
		unsent: String,
	},
}

struct OutputSlot {
	kind: SlotKind,
	content_index: usize,
	input: Option<ToolCallInput>,
}

enum SlotKind {
	Thinking,
	Text,
	ToolCall,
}

fn apply_message_phase_stop_reason(output: &mut AssistantMessage, item: &Value) {
	if item.get("type").and_then(Value::as_str) == Some("message")
		&& item.get("phase").and_then(Value::as_str) == Some("final_answer")
	{
		output.stop_reason = StopReason::Stop;
	}
}

fn append_reasoning_removals(output: &mut AssistantMessage, transformations: Option<&Value>) {
	let Some(Value::Array(transformations)) = transformations else {
		return;
	};
	let removals: Vec<Value> = transformations
		.iter()
		.filter(|transformation| {
			transformation.get("type").and_then(Value::as_str) == Some("reasoning")
				&& transformation.get("action").and_then(Value::as_str) == Some("removed")
				&& transformation.get("reason").and_then(Value::as_str) != Some("turn_boundary")
		})
		.cloned()
		.collect();
	if removals.is_empty() {
		return;
	}
	let diagnostic = AssistantMessageDiagnostic {
		diagnostic_type: String::from("openai_input_transformations"),
		timestamp: now_ms(),
		error: None,
		details: Some(
			json!({ "transformations": removals })
				.as_object()
				.cloned()
				.unwrap_or_default(),
		),
	};
	append_assistant_message_diagnostic(output, diagnostic);
}

fn map_stop_reason(status: Option<&str>, incomplete_reason: Option<&str>) -> (StopReason, Option<String>) {
	match status {
		None | Some("completed") => (StopReason::Stop, None),
		Some("incomplete") => match incomplete_reason {
			Some("max_output_tokens") => (StopReason::Length, None),
			Some(reason) => (StopReason::Error, Some(format!("Response incomplete: {reason}"))),
			None => (
				StopReason::Error,
				Some(String::from("Response incomplete without a provider reason")),
			),
		},
		Some("failed") | Some("cancelled") => (StopReason::Error, None),
		Some("in_progress") | Some("queued") => (StopReason::Stop, None),
		Some(other) => (StopReason::Error, Some(format!("Unhandled stop reason: {other}"))),
	}
}

#[derive(Clone, Default)]
pub struct ResponsesStreamOptions {
	pub service_tier: Option<String>,
	pub grammar_tool_input_properties: std::collections::BTreeMap<String, String>,
}

type ServiceTierPricing = fn(&mut crate::types::Usage, Option<&str>, &Model);

/// Processes a Responses event stream into the assistant message.
pub fn process_responses_stream(
	events: Vec<Value>,
	output: &mut AssistantMessage,
	sender: &mut AssistantMessageEventStreamSender,
	model: &Model,
	options: &ResponsesStreamOptions,
	apply_pricing: Option<ServiceTierPricing>,
) -> Result<(), String> {
	let mut saw_terminal = false;
	let mut slots: HashMap<usize, OutputSlot> = HashMap::new();
	let mut unfinished: Vec<String> = Vec::new();
	let mut reasoning_blocks_by_id: HashMap<String, usize> = HashMap::new();

	for event in events {
		let event_type = event.get("type").and_then(Value::as_str).unwrap_or_default();
		match event_type {
			"response.created" => {
				if let Some(id) = event
					.get("response")
					.and_then(|response| response.get("id"))
					.and_then(Value::as_str)
				{
					output.response_id = Some(id.to_string());
				}
			}
			"response.output_item.added" => {
				let index = event.get("output_index").and_then(Value::as_u64).unwrap_or(0) as usize;
				let item = event.get("item").cloned().unwrap_or_default();
				create_slot(
					output,
					sender,
					&mut slots,
					&mut unfinished,
					index,
					&item,
					&options.grammar_tool_input_properties,
				);
			}
			"response.reasoning_summary_text.delta" | "response.reasoning_text.delta" => {
				let index = event.get("output_index").and_then(Value::as_u64).unwrap_or(0) as usize;
				let delta = event.get("delta").and_then(Value::as_str).unwrap_or_default();
				if let Some(slot) = slots.get(&index) {
					if matches!(slot.kind, SlotKind::Thinking) {
						let content_index = slot.content_index;
						if let Some(ContentBlock::Thinking(block)) = output.content.get_mut(content_index) {
							block.thinking.push_str(delta);
						}
						sender.push(AssistantMessageEvent::ThinkingDelta {
							content_index,
							delta: delta.to_string(),
							partial: output.clone(),
						});
					}
				}
			}
			"response.reasoning_summary_part.done" => {
				let index = event.get("output_index").and_then(Value::as_u64).unwrap_or(0) as usize;
				if let Some(slot) = slots.get(&index) {
					if matches!(slot.kind, SlotKind::Thinking) {
						let content_index = slot.content_index;
						if let Some(ContentBlock::Thinking(block)) = output.content.get_mut(content_index) {
							block.thinking.push_str("\n\n");
						}
						sender.push(AssistantMessageEvent::ThinkingDelta {
							content_index,
							delta: String::from("\n\n"),
							partial: output.clone(),
						});
					}
				}
			}
			"response.output_text.delta" | "response.refusal.delta" => {
				let index = event.get("output_index").and_then(Value::as_u64).unwrap_or(0) as usize;
				let delta = event.get("delta").and_then(Value::as_str).unwrap_or_default();
				if let Some(slot) = slots.get(&index) {
					if matches!(slot.kind, SlotKind::Text) {
						let content_index = slot.content_index;
						if let Some(ContentBlock::Text(block)) = output.content.get_mut(content_index) {
							block.text.push_str(delta);
						}
						sender.push(AssistantMessageEvent::TextDelta {
							content_index,
							delta: delta.to_string(),
							partial: output.clone(),
						});
					}
				}
			}
			"response.function_call_arguments.delta" => {
				let index = event.get("output_index").and_then(Value::as_u64).unwrap_or(0) as usize;
				let delta = event.get("delta").and_then(Value::as_str).unwrap_or_default();
				if let Some(slot) = slots.get_mut(&index) {
					if let Some(ToolCallInput::Json(stream)) = &mut slot.input {
						let parsed = stream.append(delta);
						if let Some(ContentBlock::ToolCall(call)) = output.content.get_mut(slot.content_index) {
							call.arguments = parsed;
						}
						sender.push(AssistantMessageEvent::ToolcallDelta {
							content_index: slot.content_index,
							delta: delta.to_string(),
							partial: output.clone(),
						});
					}
				}
			}
			"response.function_call_arguments.done" => {
				let index = event.get("output_index").and_then(Value::as_u64).unwrap_or(0) as usize;
				let arguments = event.get("arguments").and_then(Value::as_str).unwrap_or_default();
				if let Some(slot) = slots.get_mut(&index) {
					if let Some(ToolCallInput::Json(stream)) = &mut slot.input {
						let (delta, parsed) = stream.replace(arguments);
						if let Some(ContentBlock::ToolCall(call)) = output.content.get_mut(slot.content_index) {
							call.arguments = parsed;
						}
						if let Some(delta) = delta {
							sender.push(AssistantMessageEvent::ToolcallDelta {
								content_index: slot.content_index,
								delta,
								partial: output.clone(),
							});
						}
					}
				}
			}
			"response.custom_tool_call_input.delta" => {
				let index = event.get("output_index").and_then(Value::as_u64).unwrap_or(0) as usize;
				let delta = event.get("delta").and_then(Value::as_str).unwrap_or_default();
				let content_index = slots.get(&index).map(|slot| slot.content_index);
				if let (Some(content_index), Some(slot)) = (content_index, slots.get_mut(&index)) {
					if let Some(ToolCallInput::Custom {
						property,
						buffer,
						unsent,
					}) = &mut slot.input
					{
						let delta = append_grammar_tool_input_json_delta(buffer, property, delta)?;
						let property = property.clone();
						if let Some(ContentBlock::ToolCall(call)) = output.content.get_mut(content_index) {
							let mut arguments = crate::types::JsonObject::new();
							arguments.insert(property, Value::String(buffer.input.clone()));
							call.arguments = arguments;
						}
						let delta = send_custom_input(unsent, delta);
						if let Some(delta) = delta {
							sender.push(AssistantMessageEvent::ToolcallDelta {
								content_index,
								delta,
								partial: output.clone(),
							});
						}
					}
				}
			}
			"response.custom_tool_call_input.done" => {
				let index = event.get("output_index").and_then(Value::as_u64).unwrap_or(0) as usize;
				let input = event.get("input").and_then(Value::as_str);
				let content_index = slots.get(&index).map(|slot| slot.content_index);
				if let (Some(content_index), Some(slot)) = (content_index, slots.get_mut(&index)) {
					if let Some(ToolCallInput::Custom {
						property,
						buffer,
						unsent,
					}) = &mut slot.input
					{
						let delta = close_grammar_tool_input_json(buffer, property, input)?;
						let property = property.clone();
						if let Some(ContentBlock::ToolCall(call)) = output.content.get_mut(content_index) {
							let mut arguments = crate::types::JsonObject::new();
							arguments.insert(property, Value::String(buffer.input.clone()));
							call.arguments = arguments;
						}
						let delta = send_custom_input(unsent, delta);
						if let Some(delta) = delta {
							sender.push(AssistantMessageEvent::ToolcallDelta {
								content_index,
								delta,
								partial: output.clone(),
							});
						}
					}
				}
			}
			"response.output_item.done" => {
				let index = event.get("output_index").and_then(Value::as_u64).unwrap_or(0) as usize;
				let item = event.get("item").cloned().unwrap_or_default();
				apply_message_phase_stop_reason(output, &item);
				if !slots.contains_key(&index) {
					create_slot(
						output,
						sender,
						&mut slots,
						&mut unfinished,
						index,
						&item,
						&options.grammar_tool_input_properties,
					);
				}
				let item_type = item.get("type").and_then(Value::as_str).unwrap_or_default();
				let Some(slot) = slots.remove(&index) else {
					continue;
				};
				match (item_type, slot.kind) {
					("reasoning", SlotKind::Thinking) => {
						let summary = item
							.get("summary")
							.and_then(Value::as_array)
							.map(|summary| {
								summary
									.iter()
									.filter_map(|part| part.get("text").and_then(Value::as_str))
									.collect::<Vec<_>>()
									.join("\n\n")
							})
							.unwrap_or_default();
						let content = item
							.get("content")
							.and_then(Value::as_array)
							.map(|content| {
								content
									.iter()
									.filter_map(|part| part.get("text").and_then(Value::as_str))
									.collect::<Vec<_>>()
									.join("\n\n")
							})
							.unwrap_or_default();
						if let Some(ContentBlock::Thinking(block)) = output.content.get_mut(slot.content_index) {
							block.thinking = if !summary.is_empty() {
								summary
							} else if !content.is_empty() {
								content
							} else {
								block.thinking.clone()
							};
							block.thinking_signature = Some(item.to_string());
							if let Some(id) = item.get("id").and_then(Value::as_str) {
								reasoning_blocks_by_id.insert(id.to_string(), slot.content_index);
							}
							sender.push(AssistantMessageEvent::ThinkingEnd {
								content_index: slot.content_index,
								content: block.thinking.clone(),
								partial: output.clone(),
							});
						}
					}
					("message", SlotKind::Text) => {
						let text = item
							.get("content")
							.and_then(Value::as_array)
							.map(|content| {
								content
									.iter()
									.filter_map(|part| match part.get("type").and_then(Value::as_str) {
										Some("output_text") => part.get("text").and_then(Value::as_str),
										Some("refusal") => part.get("refusal").and_then(Value::as_str),
										_ => None,
									})
									.collect::<Vec<_>>()
									.join("")
							})
							.unwrap_or_default();
						let id = item.get("id").and_then(Value::as_str).unwrap_or_default();
						if let Some(ContentBlock::Text(block)) = output.content.get_mut(slot.content_index) {
							block.text = text;
							block.text_signature =
								Some(encode_text_signature_v1(id, item.get("phase").and_then(Value::as_str)));
							sender.push(AssistantMessageEvent::TextEnd {
								content_index: slot.content_index,
								content: block.text.clone(),
								partial: output.clone(),
							});
						}
					}
					("function_call", SlotKind::ToolCall) => {
						if let Some(ToolCallInput::Json(mut stream)) = slot.input {
							if let Some(item_arguments) = item.get("arguments").and_then(Value::as_str) {
								let _ = stream.replace(item_arguments);
							}
							let (parsed, _error) = stream.finish();
							if let Some(ContentBlock::ToolCall(call)) = output.content.get_mut(slot.content_index) {
								call.arguments = parsed;
								if let Some(namespace) = item.get("namespace").and_then(Value::as_str) {
									call.namespace = Some(namespace.to_string());
								}
								unfinished.retain(|id| id != &call.id);
								sender.push(AssistantMessageEvent::ToolcallEnd {
									content_index: slot.content_index,
									tool_call: call.clone(),
									partial: output.clone(),
								});
							}
						}
					}
					("custom_tool_call", SlotKind::ToolCall) => {
						if let Some(ToolCallInput::Custom {
							property,
							mut buffer,
							unsent,
						}) = slot.input
						{
							let final_input = item.get("input").and_then(Value::as_str);
							let delta = close_grammar_tool_input_json(&mut buffer, &property, final_input)?;
							let mut discard = String::new();
							let _ = send_custom_input(&mut discard, delta);
							if let Some(ContentBlock::ToolCall(call)) = output.content.get_mut(slot.content_index) {
								let mut arguments = crate::types::JsonObject::new();
								arguments.insert(property, Value::String(buffer.input));
								call.arguments = arguments;
								if let Some(namespace) = item.get("namespace").and_then(Value::as_str) {
									call.namespace = Some(namespace.to_string());
								}
								let _ = unsent;
								unfinished.retain(|id| id != &call.id);
								sender.push(AssistantMessageEvent::ToolcallEnd {
									content_index: slot.content_index,
									tool_call: call.clone(),
									partial: output.clone(),
								});
							}
						}
					}
					_ => {}
				}
			}
			"response.completed" | "response.incomplete" => {
				saw_terminal = true;
				let response = event.get("response").cloned().unwrap_or_default();
				if let Some(Value::Array(items)) = response.get("output") {
					for item in items {
						if item.get("type").and_then(Value::as_str) != Some("reasoning") {
							continue;
						}
						let Some(encrypted) = item.get("encrypted_content").and_then(Value::as_str) else {
							continue;
						};
						let Some(index) = item
							.get("id")
							.and_then(Value::as_str)
							.and_then(|id| reasoning_blocks_by_id.get(id))
						else {
							continue;
						};
						if let Some(ContentBlock::Thinking(block)) = output.content.get_mut(*index) {
							if let Some(signature) = &block.thinking_signature {
								if let Ok(mut stored) = serde_json::from_str::<Value>(signature) {
									if stored.get("encrypted_content").is_none() {
										if let Some(object) = stored.as_object_mut() {
											object.insert(String::from("encrypted_content"), json!(encrypted));
										}
										block.thinking_signature = Some(stored.to_string());
									}
								}
							}
						}
					}
				}
				append_reasoning_removals(output, response.get("input_transformations"));
				if let Some(id) = response.get("id").and_then(Value::as_str) {
					output.response_id = Some(id.to_string());
				}
				if let Some(usage) = response.get("usage").filter(|usage| !usage.is_null()) {
					let cached = usage
						.get("input_tokens_details")
						.and_then(|details| details.get("cached_tokens"))
						.and_then(Value::as_f64)
						.unwrap_or(0.0);
					let cache_write = usage
						.get("input_tokens_details")
						.and_then(|details| details.get("cache_write_tokens"))
						.and_then(Value::as_f64)
						.unwrap_or(0.0);
					let input_tokens = usage.get("input_tokens").and_then(Value::as_f64).unwrap_or(0.0);
					output.usage = crate::types::Usage {
						input: (input_tokens - cached - cache_write).max(0.0),
						output: usage.get("output_tokens").and_then(Value::as_f64).unwrap_or(0.0),
						cache_read: cached,
						cache_write,
						reasoning: Some(
							usage
								.get("output_tokens_details")
								.and_then(|details| details.get("reasoning_tokens"))
								.and_then(Value::as_f64)
								.unwrap_or(0.0),
						),
						total_tokens: usage.get("total_tokens").and_then(Value::as_f64).unwrap_or(0.0),
						..crate::types::Usage::zero()
					};
				}
				calculate_cost(model, &mut output.usage);
				if let Some(apply) = apply_pricing {
					let tier = response
						.get("service_tier")
						.and_then(Value::as_str)
						.map(str::to_string)
						.or_else(|| options.service_tier.clone());
					apply(&mut output.usage, tier.as_deref(), model);
				}
				let status = response.get("status").and_then(Value::as_str);
				let incomplete_reason = response
					.get("incomplete_details")
					.and_then(|details| details.get("reason"))
					.and_then(Value::as_str);
				output.raw_stop_reason = Some(match incomplete_reason {
					Some(reason) => format!("{}.{reason}", status.unwrap_or_default()),
					None => status.unwrap_or_default().to_string(),
				});
				let (mapped, error) = map_stop_reason(status, incomplete_reason);
				output.stop_reason = mapped;
				match error {
					Some(error) => output.error_message = Some(error),
					None => output.error_message = None,
				}
				if output.stop_reason == StopReason::Stop
					&& output
						.content
						.iter()
						.any(|block| matches!(block, ContentBlock::ToolCall(_)))
				{
					output.stop_reason = StopReason::ToolUse;
				}
			}
			"error" => {
				let code = event.get("code").and_then(Value::as_str).unwrap_or_default();
				let message = event.get("message").and_then(Value::as_str).unwrap_or_default();
				return Err(format!("Error Code {code}: {message}"));
			}
			"response.failed" => {
				let response = event.get("response").cloned().unwrap_or_default();
				output.raw_stop_reason = response.get("status").and_then(Value::as_str).map(str::to_string);
				let message = if let Some(error) = response.get("error") {
					format!(
						"{}: {}",
						error.get("code").and_then(Value::as_str).unwrap_or("unknown"),
						error.get("message").and_then(Value::as_str).unwrap_or("no message")
					)
				} else if let Some(reason) = response
					.get("incomplete_details")
					.and_then(|details| details.get("reason"))
					.and_then(Value::as_str)
				{
					format!("incomplete: {reason}")
				} else {
					String::from("Unknown error (no error details in response)")
				};
				return Err(message);
			}
			_ => {}
		}
	}
	if !saw_terminal {
		return Err(String::from(
			"OpenAI Responses stream ended before a terminal response event",
		));
	}
	if output.stop_reason == StopReason::ToolUse && !unfinished.is_empty() {
		return Err(format!(
			"OpenAI Responses stream completed with an unfinished tool call: {}",
			unfinished.join(", ")
		));
	}
	Ok(())
}

fn create_slot(
	output: &mut AssistantMessage,
	sender: &mut AssistantMessageEventStreamSender,
	slots: &mut HashMap<usize, OutputSlot>,
	unfinished: &mut Vec<String>,
	index: usize,
	item: &Value,
	grammar_properties: &std::collections::BTreeMap<String, String>,
) {
	match item.get("type").and_then(Value::as_str).unwrap_or_default() {
		"reasoning" => {
			output.content.push(ContentBlock::Thinking(ThinkingContent::default()));
			let content_index = output.content.len() - 1;
			slots.insert(
				index,
				OutputSlot {
					kind: SlotKind::Thinking,
					content_index,
					input: None,
				},
			);
			sender.push(AssistantMessageEvent::ThinkingStart {
				content_index,
				partial: output.clone(),
			});
		}
		"message" => {
			apply_message_phase_stop_reason(output, item);
			output.content.push(ContentBlock::Text(TextContent::default()));
			let content_index = output.content.len() - 1;
			slots.insert(
				index,
				OutputSlot {
					kind: SlotKind::Text,
					content_index,
					input: None,
				},
			);
			sender.push(AssistantMessageEvent::TextStart {
				content_index,
				partial: output.clone(),
			});
		}
		"function_call" => {
			let call_id = item.get("call_id").and_then(Value::as_str).unwrap_or_default();
			let item_id = item.get("id").and_then(Value::as_str).unwrap_or_default();
			let name = item.get("name").and_then(Value::as_str).unwrap_or_default();
			let arguments = item.get("arguments").and_then(Value::as_str).unwrap_or_default();
			let mut stream = ToolCallArgumentsStream::default();
			let parsed = if arguments.is_empty() {
				crate::types::JsonObject::new()
			} else {
				stream.append(arguments)
			};
			let mut call = ToolCall {
				id: format!("{call_id}|{item_id}"),
				name: name.to_string(),
				arguments: parsed,
				..ToolCall::default()
			};
			if let Some(namespace) = item.get("namespace").and_then(Value::as_str) {
				call.namespace = Some(namespace.to_string());
			}
			output.content.push(ContentBlock::ToolCall(call.clone()));
			unfinished.push(call.id);
			let content_index = output.content.len() - 1;
			slots.insert(
				index,
				OutputSlot {
					kind: SlotKind::ToolCall,
					content_index,
					input: Some(ToolCallInput::Json(stream)),
				},
			);
			sender.push(AssistantMessageEvent::ToolcallStart {
				content_index,
				partial: output.clone(),
			});
		}
		"custom_tool_call" => {
			let call_id = item.get("call_id").and_then(Value::as_str).unwrap_or_default();
			let item_id = item.get("id").and_then(Value::as_str).unwrap_or_default();
			let name = item.get("name").and_then(Value::as_str).unwrap_or_default();
			let property = grammar_properties
				.get(name)
				.cloned()
				.unwrap_or_else(|| String::from("input"));
			let input = item.get("input").and_then(Value::as_str).unwrap_or_default();
			let mut buffer = GrammarToolInputJsonBuffer::default();
			let unsent = append_grammar_tool_input_json_delta(&mut buffer, &property, input)
				.ok()
				.flatten()
				.unwrap_or_default();
			let mut arguments = crate::types::JsonObject::new();
			arguments.insert(property.clone(), json!(buffer.input.clone()));
			let mut call = ToolCall {
				id: format!("{call_id}|{item_id}"),
				name: name.to_string(),
				arguments,
				..ToolCall::default()
			};
			if let Some(namespace) = item.get("namespace").and_then(Value::as_str) {
				call.namespace = Some(namespace.to_string());
			}
			output.content.push(ContentBlock::ToolCall(call.clone()));
			unfinished.push(call.id);
			let content_index = output.content.len() - 1;
			slots.insert(
				index,
				OutputSlot {
					kind: SlotKind::ToolCall,
					content_index,
					input: Some(ToolCallInput::Custom {
						property,
						buffer,
						unsent,
					}),
				},
			);
			sender.push(AssistantMessageEvent::ToolcallStart {
				content_index,
				partial: output.clone(),
			});
		}
		_ => {}
	}
}

fn send_custom_input(unsent: &mut String, json_delta: Option<String>) -> Option<String> {
	if unsent.is_empty() {
		return json_delta;
	}
	let sent = format!("{unsent}{}", json_delta.unwrap_or_default());
	unsent.clear();
	Some(sent)
}
