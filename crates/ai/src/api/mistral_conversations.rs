//! Port of `packages/ai/src/api/mistral-conversations.ts`.

#![allow(
	clippy::collapsible_if,
	clippy::type_complexity,
	clippy::large_enum_variant,
	clippy::manual_map,
	clippy::unnecessary_filter_map
)]

use std::collections::{BTreeMap, HashMap};

use serde_json::{Map, Value, json};
use tokio_util::sync::CancellationToken;

use crate::api::constrained_sampling::{get_json_schema_tool_parameters, resolve_json_schema_strict_sampling};
use crate::api::simple_options::build_base_options;
use crate::api::transform_messages::transform_messages;
use crate::model_schema::{ModelInputModality, ModelThinkingLevel};
use crate::models::{calculate_cost, clamp_thinking_level};
use crate::types::{
	AssistantMessage, AssistantMessageEvent, ContentBlock, Message, MessageContent, Model, SimpleStreamOptions,
	StopReason, StreamOptions, TextContent, ThinkingContent, Tool, ToolCall, TranscriptContext, Usage,
};
use crate::utils::diagnostics::now_ms;
use crate::utils::error_body::truncate_error_text;
use crate::utils::event_stream::{
	AssistantMessageEventStream, AssistantMessageEventStreamSender, create_assistant_message_event_stream,
};
use crate::utils::hash::short_hash;
use crate::utils::identity::get_identity_headers;
use crate::utils::sanitize::sanitize_surrogates;
use crate::utils::sse::SseDecoder;
use crate::utils::streaming_json::ToolCallArgumentsStream;
use crate::utils::text::{get_system_message_text, render_system_message_update};
use crate::utils::transcript::{get_current_tools, resolve_transcript};

const MISTRAL_TOOL_CALL_ID_LENGTH: usize = 9;
const MAX_MISTRAL_ERROR_BODY_CHARS: usize = 4000;

#[derive(Clone, Debug, Default)]
pub struct MistralOptions {
	pub stream: StreamOptions,
	pub tool_choice: Option<String>,
	pub prompt_mode: Option<String>,
	pub reasoning_effort: Option<String>,
}

/// Normalizes tool call IDs to Mistral's 9-character alphanumeric format, keeping a stable map.
#[derive(Default)]
pub struct MistralToolCallIdNormalizer {
	id_map: HashMap<String, String>,
	reverse_map: HashMap<String, String>,
}

impl MistralToolCallIdNormalizer {
	pub fn normalize(&mut self, id: &str) -> String {
		if let Some(existing) = self.id_map.get(id) {
			return existing.clone();
		}
		let mut attempt = 0;
		loop {
			let candidate = derive_mistral_tool_call_id(id, attempt);
			match self.reverse_map.get(&candidate) {
				Some(owner) if owner != id => {
					attempt += 1;
				}
				_ => {
					self.id_map.insert(id.to_string(), candidate.clone());
					self.reverse_map.insert(candidate.clone(), id.to_string());
					return candidate;
				}
			}
		}
	}
}

fn derive_mistral_tool_call_id(id: &str, attempt: u32) -> String {
	let normalized: String = id.chars().filter(|char| char.is_ascii_alphanumeric()).collect();
	if attempt == 0 && normalized.len() == MISTRAL_TOOL_CALL_ID_LENGTH {
		return normalized;
	}
	let seed_base = if normalized.is_empty() { id } else { &normalized };
	let seed = if attempt == 0 {
		seed_base.to_string()
	} else {
		format!("{seed_base}:{attempt}")
	};
	short_hash(&seed)
		.chars()
		.filter(|char| char.is_ascii_alphanumeric())
		.take(MISTRAL_TOOL_CALL_ID_LENGTH)
		.collect()
}

fn create_output(model: &Model) -> AssistantMessage {
	AssistantMessage {
		api: model.api.clone(),
		provider: model.provider.clone(),
		model: model.id.clone(),
		usage: Usage::zero(),
		stop_reason: StopReason::Pending,
		timestamp: now_ms(),
		..AssistantMessage::default()
	}
}

fn js_number(value: f64) -> Value {
	if value.is_finite() && value.fract() == 0.0 && value.abs() < 9_007_199_254_740_992.0 {
		json!(value as i64)
	} else {
		json!(value)
	}
}

fn should_use_prompt_caching(options: &MistralOptions) -> bool {
	options
		.stream
		.cache_retention
		.map(|retention| retention != crate::model_schema::CacheRetention::None)
		.unwrap_or(true)
		&& options.stream.session_id.is_some()
}

fn build_chat_payload(
	model: &Model,
	context: &TranscriptContext,
	messages: &[Message],
	options: &MistralOptions,
) -> Result<Value, String> {
	let supports_images = model.input.contains(&ModelInputModality::Image);
	let mut payload = Map::new();
	payload.insert(String::from("model"), json!(model.id));
	payload.insert(String::from("stream"), json!(true));
	payload.insert(
		String::from("messages"),
		Value::Array(to_chat_messages(messages, supports_images)),
	);

	let current_tools = get_current_tools(&context.messages);
	if !current_tools.is_empty() {
		let supports_strict_mode = model
			.compat
			.as_ref()
			.and_then(|compat| compat.supports_strict_mode)
			.unwrap_or(false);
		payload.insert(
			String::from("tools"),
			Value::Array(to_function_tools(&current_tools, supports_strict_mode)?),
		);
	}
	if let Some(temperature) = options.stream.temperature {
		payload.insert(String::from("temperature"), js_number(temperature));
	}
	if let Some(max_tokens) = options.stream.max_tokens {
		payload.insert(String::from("maxTokens"), js_number(max_tokens));
	}
	if let Some(tool_choice) = &options.tool_choice {
		payload.insert(String::from("toolChoice"), json!(tool_choice));
	}
	if let Some(prompt_mode) = &options.prompt_mode {
		payload.insert(String::from("promptMode"), json!(prompt_mode));
	}
	if let Some(reasoning_effort) = &options.reasoning_effort {
		payload.insert(String::from("reasoningEffort"), json!(reasoning_effort));
	}
	if should_use_prompt_caching(options) {
		if let Some(session_id) = &options.stream.session_id {
			payload.insert(String::from("promptCacheKey"), json!(session_id));
		}
	}
	Ok(Value::Object(payload))
}

fn to_function_tools(tools: &[Tool], supports_strict_mode: bool) -> Result<Vec<Value>, String> {
	let mut result = Vec::new();
	for tool in tools {
		let strict = resolve_json_schema_strict_sampling(tool, supports_strict_mode, None)?;
		result.push(json!({
			"type": "function",
			"function": {
				"name": tool.name,
				"description": tool.description,
				"parameters": get_json_schema_tool_parameters(tool, strict),
				"strict": strict.unwrap_or(false),
			},
		}));
	}
	Ok(result)
}

fn to_chat_messages(messages: &[Message], supports_images: bool) -> Vec<Value> {
	let mut result = Vec::new();
	for (index, message) in messages.iter().enumerate() {
		match message {
			Message::System(system) => {
				let text = if index == 0 {
					get_system_message_text(system)
				} else {
					render_system_message_update(system)
				};
				if !text.is_empty() {
					result.push(json!({ "role": "system", "content": sanitize_surrogates(&text) }));
				}
			}
			Message::User(user) => match &user.content {
				MessageContent::Text(text) => {
					result.push(json!({ "role": "user", "content": sanitize_surrogates(text) }));
				}
				MessageContent::Blocks(blocks) => {
					let had_images = blocks.iter().any(|block| matches!(block, ContentBlock::Image(_)));
					let mut content = Vec::new();
					for block in blocks {
						match block {
							ContentBlock::Text(text) => {
								content.push(json!({ "type": "text", "text": sanitize_surrogates(&text.text) }));
							}
							ContentBlock::Image(image) if supports_images => {
								content.push(json!({
									"type": "image_url",
									"imageUrl": format!("data:{};base64,{}", image.mime_type, image.data),
								}));
							}
							_ => {}
						}
					}
					if !content.is_empty() {
						result.push(json!({ "role": "user", "content": content }));
					} else if had_images && !supports_images {
						result.push(json!({
							"role": "user",
							"content": "(image omitted: model does not support images)",
						}));
					}
				}
			},
			Message::Assistant(assistant) => {
				let mut content_parts = Vec::new();
				let mut tool_calls = Vec::new();
				for block in &assistant.content {
					match block {
						ContentBlock::Text(text) => {
							if !text.text.trim().is_empty() {
								content_parts.push(json!({ "type": "text", "text": sanitize_surrogates(&text.text) }));
							}
						}
						ContentBlock::Thinking(thinking) => {
							if !thinking.thinking.trim().is_empty() {
								content_parts.push(json!({
									"type": "thinking",
									"thinking": [{
										"type": "text",
										"text": sanitize_surrogates(&thinking.thinking),
									}],
								}));
							}
						}
						ContentBlock::ToolCall(tool_call) => {
							tool_calls.push(json!({
								"id": tool_call.id,
								"type": "function",
								"function": {
									"name": tool_call.name,
									"arguments": serde_json::to_string(&tool_call.arguments)
										.unwrap_or_else(|_| String::from("{}")),
								},
								"index": 0,
							}));
						}
						ContentBlock::Image(_) => {}
					}
				}
				let mut assistant_message = Map::new();
				assistant_message.insert(String::from("role"), json!("assistant"));
				assistant_message.insert(String::from("prefix"), json!(false));
				if !content_parts.is_empty() {
					assistant_message.insert(String::from("content"), Value::Array(content_parts));
				}
				if !tool_calls.is_empty() {
					assistant_message.insert(String::from("toolCalls"), Value::Array(tool_calls));
				}
				if assistant_message.len() > 2 {
					result.push(Value::Object(assistant_message));
				}
			}
			Message::ToolResult(result_message) => {
				let text_result = result_message
					.content
					.iter()
					.filter_map(|block| match block {
						ContentBlock::Text(text) => Some(sanitize_surrogates(&text.text)),
						_ => None,
					})
					.collect::<Vec<_>>()
					.join("\n");
				let has_images = result_message
					.content
					.iter()
					.any(|block| matches!(block, ContentBlock::Image(_)));
				let tool_text =
					build_tool_result_text(&text_result, has_images, supports_images, result_message.is_error);
				let mut tool_content = vec![json!({ "type": "text", "text": tool_text })];
				if supports_images {
					for block in &result_message.content {
						if let ContentBlock::Image(image) = block {
							tool_content.push(json!({
								"type": "image_url",
								"imageUrl": format!("data:{};base64,{}", image.mime_type, image.data),
							}));
						}
					}
				}
				result.push(json!({
					"role": "tool",
					"toolCallId": result_message.tool_call_id,
					"name": result_message.tool_name,
					"content": tool_content,
				}));
			}
		}
	}
	result
}

fn build_tool_result_text(text: &str, has_images: bool, supports_images: bool, is_error: bool) -> String {
	let trimmed = text.trim();
	let error_prefix = if is_error { "[tool error] " } else { "" };
	if !trimmed.is_empty() {
		let image_suffix = if has_images && !supports_images {
			"\n[tool image omitted: model does not support images]"
		} else {
			""
		};
		return format!("{error_prefix}{trimmed}{image_suffix}");
	}
	if has_images {
		if supports_images {
			return if is_error {
				String::from("[tool error] (see attached image)")
			} else {
				String::from("(see attached image)")
			};
		}
		return if is_error {
			String::from("[tool error] (image omitted: model does not support images)")
		} else {
			String::from("(image omitted: model does not support images)")
		};
	}
	if is_error {
		String::from("[tool error] (no tool output)")
	} else {
		String::from("(no tool output)")
	}
}

fn remap_property(record: &mut Map<String, Value>, source: &str, target: &str) {
	if let Some(value) = record.remove(source) {
		record.insert(target.to_string(), value);
	}
}

/// Rename the payload's camelCase request fields to Mistral's snake_case wire names.
pub fn to_mistral_wire_payload(payload: &Value) -> Value {
	let Some(source) = payload.as_object() else {
		return payload.clone();
	};
	let mut wire: Map<String, Value> = source.clone();
	for (source_name, target_name) in [
		("topP", "top_p"),
		("maxTokens", "max_tokens"),
		("randomSeed", "random_seed"),
		("responseFormat", "response_format"),
		("toolChoice", "tool_choice"),
		("presencePenalty", "presence_penalty"),
		("frequencyPenalty", "frequency_penalty"),
		("parallelToolCalls", "parallel_tool_calls"),
		("reasoningEffort", "reasoning_effort"),
		("promptMode", "prompt_mode"),
		("promptCacheKey", "prompt_cache_key"),
		("safePrompt", "safe_prompt"),
	] {
		remap_property(&mut wire, source_name, target_name);
	}
	if let Some(Value::Array(messages)) = wire.get("messages").cloned() {
		let messages: Vec<Value> = messages
			.into_iter()
			.map(|message| {
				let Value::Object(mut wire_message) = message else {
					return message;
				};
				remap_property(&mut wire_message, "toolCalls", "tool_calls");
				remap_property(&mut wire_message, "toolCallId", "tool_call_id");
				if let Some(Value::Array(chunks)) = wire_message.get("content").cloned() {
					let chunks: Vec<Value> = chunks
						.into_iter()
						.map(|chunk| {
							let Value::Object(mut wire_chunk) = chunk else {
								return chunk;
							};
							for (a, b) in [
								("imageUrl", "image_url"),
								("documentUrl", "document_url"),
								("documentName", "document_name"),
								("fileId", "file_id"),
								("referenceIds", "reference_ids"),
								("inputAudio", "input_audio"),
							] {
								remap_property(&mut wire_chunk, a, b);
							}
							Value::Object(wire_chunk)
						})
						.collect();
					wire_message.insert(String::from("content"), Value::Array(chunks));
				}
				Value::Object(wire_message)
			})
			.collect();
		wire.insert(String::from("messages"), Value::Array(messages));
	}
	Value::Object(wire)
}

fn has_mistral_header_override(overrides: Option<&BTreeMap<String, Option<String>>>, target: &str) -> bool {
	overrides.is_some_and(|overrides| overrides.keys().any(|name| name.eq_ignore_ascii_case(target)))
}

fn build_mistral_headers(model: &Model, api_key: &str, options: &MistralOptions) -> BTreeMap<String, String> {
	let mut headers: BTreeMap<String, String> = BTreeMap::new();
	for (name, value) in get_identity_headers(&model.provider, &model.base_url, options.stream.identity.as_ref()) {
		if let Some(value) = value {
			headers.insert(name, value);
		}
	}
	headers.insert(String::from("accept"), String::from("text/event-stream"));
	headers.insert(String::from("authorization"), format!("Bearer {api_key}"));
	headers.insert(String::from("content-type"), String::from("application/json"));
	if let Some(model_headers) = &model.headers {
		for (name, value) in model_headers {
			headers.insert(name.clone(), value.clone());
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
	let has_explicit_affinity = model
		.headers
		.as_ref()
		.is_some_and(|headers| headers.keys().any(|name| name.eq_ignore_ascii_case("x-affinity")))
		|| has_mistral_header_override(options.stream.headers.as_ref(), "x-affinity");
	if should_use_prompt_caching(options) && !has_explicit_affinity {
		if let Some(session_id) = &options.stream.session_id {
			headers.insert(String::from("x-affinity"), session_id.clone());
		}
	}
	headers
}

pub fn stream(
	model: &Model,
	context: &TranscriptContext,
	options: Option<MistralOptions>,
) -> AssistantMessageEventStream {
	let (mut sender, stream) = create_assistant_message_event_stream();
	let model = model.clone();
	let context = context.clone();
	let options = options.unwrap_or_default();
	tokio::spawn(async move {
		let mut output = create_output(&model);
		if let Err(message) = run_stream(&model, &context, &options, &mut output, &mut sender).await {
			let aborted = options
				.stream
				.cancel
				.as_ref()
				.is_some_and(CancellationToken::is_cancelled);
			output.stop_reason = if aborted {
				StopReason::Aborted
			} else {
				StopReason::Error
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

async fn run_stream(
	model: &Model,
	context: &TranscriptContext,
	options: &MistralOptions,
	output: &mut AssistantMessage,
	sender: &mut AssistantMessageEventStreamSender,
) -> Result<(), String> {
	let normalized_context = resolve_transcript(
		context,
		model
			.compat
			.as_ref()
			.and_then(|compat| compat.supports_mid_convo_system_messages)
			.unwrap_or(false),
	);
	let api_key = options
		.stream
		.api_key
		.clone()
		.filter(|key| !key.is_empty())
		.ok_or_else(|| format!("No API key for provider: {}", model.provider))?;
	let normalizer = std::sync::Mutex::new(MistralToolCallIdNormalizer::default());
	let normalize = |id: &str, _model: &Model, _source: &AssistantMessage| -> String {
		normalizer
			.lock()
			.map(|mut normalizer| normalizer.normalize(id))
			.unwrap_or_else(|_| id.to_string())
	};
	let transformed = transform_messages(&normalized_context.messages, model, Some(&normalize));
	let payload = build_chat_payload(model, &normalized_context, &transformed, options)?;
	let payload = options.stream.transform_payload(model, payload).await?;
	let wire_payload = to_mistral_wire_payload(&payload);
	let body = serde_json::to_string(&wire_payload).map_err(|error| error.to_string())?;
	let headers = build_mistral_headers(model, &api_key, options);
	let url = format!("{}/v1/chat/completions", model.base_url.trim_end_matches('/'));

	let client = reqwest::Client::builder().build().map_err(|error| error.to_string())?;
	let timeout_ms = options.stream.timeout_ms.unwrap_or(60_000);
	let request = client
		.post(&url)
		.body(body)
		.header("content-type", "application/json")
		.headers(headers_to_header_map(&headers));
	let response: crate::api::http::HttpResponse = if let Some(fetch) = &options.stream.fetch {
		crate::api::http::fetch_request_with(request, fetch)
			.await
			.map_err(|error| error.message)?
	} else {
		match tokio::time::timeout(std::time::Duration::from_millis(timeout_ms), request.send()).await {
			Err(_) => {
				let aborted = options
					.stream
					.cancel
					.as_ref()
					.is_some_and(CancellationToken::is_cancelled);
				if aborted {
					return Err(String::from("Request was aborted"));
				}
				return Err(format!("Mistral response headers timed out after {timeout_ms}ms"));
			}
			Ok(Err(error)) => {
				if options
					.stream
					.cancel
					.as_ref()
					.is_some_and(CancellationToken::is_cancelled)
				{
					return Err(String::from("Request was aborted"));
				}
				return Err(error.to_string());
			}
			Ok(Ok(response)) => crate::api::http::HttpResponse::Reqwest(response),
		}
	};
	options
		.stream
		.notify_response(
			model,
			crate::types::ProviderResponse {
				status: response.status().as_u16(),
				headers: crate::api::http::headers_to_record(response.headers()),
			},
		)
		.await?;
	if !response.status().is_success() {
		let status = response.status().as_u16();
		let status_text = response.status().canonical_reason().unwrap_or_default().to_string();
		let body = response.text().await.unwrap_or_default();
		let body_text = body.trim();
		if !body_text.is_empty() {
			return Err(format!(
				"Mistral API error ({status}): {}",
				truncate_error_text(body_text, MAX_MISTRAL_ERROR_BODY_CHARS)
			));
		}
		let message = if status_text.is_empty() {
			format!("Request failed with status {status}")
		} else {
			status_text
		};
		return Err(format!("Mistral API error ({status}): {message}"));
	}

	sender.push(AssistantMessageEvent::Start {
		partial: output.clone(),
	});

	let mut current_block: Option<OpenBlock> = None;
	let mut tool_calls: HashMap<String, OpenToolCall> = HashMap::new();
	let mut decoder = SseDecoder::new();
	let mut done = false;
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
				if let Ok(value) = serde_json::from_str::<Value>(event.data.trim()) {
					options.stream.notify_provider_stream_event_ref(model, &value).await?;
				}
				if consume_mistral_event(model, output, sender, &mut current_block, &mut tool_calls, &event.data)? {
					done = true;
					break;
				}
			}
			if done {
				break;
			}
		}
		if !done {
			for event in decoder.end() {
				if let Ok(value) = serde_json::from_str::<Value>(event.data.trim()) {
					options.stream.notify_provider_stream_event_ref(model, &value).await?;
				}
				if consume_mistral_event(model, output, sender, &mut current_block, &mut tool_calls, &event.data)? {
					break;
				}
			}
		}
	}

	finish_open_block(&mut current_block, output, sender);
	for (_, open) in tool_calls.drain() {
		let block = match output.content.get_mut(open.content_index) {
			Some(ContentBlock::ToolCall(block)) => block.clone(),
			_ => continue,
		};
		sender.push(AssistantMessageEvent::ToolcallEnd {
			content_index: open.content_index,
			tool_call: block,
			partial: output.clone(),
		});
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
		return Err(String::from("Mistral stream ended without a finish reason"));
	}
	if matches!(output.stop_reason, StopReason::Aborted | StopReason::Error) {
		return Err(output
			.error_message
			.clone()
			.unwrap_or_else(|| String::from("An unknown error occurred")));
	}
	sender.push(AssistantMessageEvent::Done {
		reason: match output.stop_reason {
			StopReason::Length => crate::types::DoneReason::Length,
			StopReason::ToolUse => crate::types::DoneReason::ToolUse,
			_ => crate::types::DoneReason::Stop,
		},
		message: output.clone(),
	});
	sender.end(None);
	Ok(())
}

fn headers_to_header_map(headers: &BTreeMap<String, String>) -> reqwest::header::HeaderMap {
	let mut map = reqwest::header::HeaderMap::new();
	for (name, value) in headers {
		if let (Ok(name), Ok(value)) = (
			reqwest::header::HeaderName::try_from(name.as_str()),
			reqwest::header::HeaderValue::try_from(value.as_str()),
		) {
			map.insert(name, value);
		}
	}
	map
}

enum OpenBlock {
	Text(usize),
	Thinking(usize),
}

struct OpenToolCall {
	content_index: usize,
	arguments: ToolCallArgumentsStream,
}

fn finish_open_block(
	current_block: &mut Option<OpenBlock>,
	output: &AssistantMessage,
	sender: &mut AssistantMessageEventStreamSender,
) {
	match current_block.take() {
		Some(OpenBlock::Text(index)) => {
			let content = match output.content.get(index) {
				Some(ContentBlock::Text(text)) => text.text.clone(),
				_ => String::new(),
			};
			sender.push(AssistantMessageEvent::TextEnd {
				content_index: index,
				content,
				partial: output.clone(),
			});
		}
		Some(OpenBlock::Thinking(index)) => {
			let content = match output.content.get(index) {
				Some(ContentBlock::Thinking(thinking)) => thinking.thinking.clone(),
				_ => String::new(),
			};
			sender.push(AssistantMessageEvent::ThinkingEnd {
				content_index: index,
				content,
				partial: output.clone(),
			});
		}
		None => {}
	}
}

fn get_mistral_cached_prompt_tokens(usage: &Value, prompt_tokens: f64) -> f64 {
	let candidates = [
		usage
			.get("promptTokensDetails")
			.and_then(|details| details.get("cachedTokens")),
		usage
			.get("prompt_tokens_details")
			.and_then(|details| details.get("cached_tokens")),
		usage
			.get("promptTokenDetails")
			.and_then(|details| details.get("cachedTokens")),
		usage
			.get("prompt_token_details")
			.and_then(|details| details.get("cached_tokens")),
		usage.get("numCachedTokens"),
		usage.get("num_cached_tokens"),
	];
	for candidate in candidates.into_iter().flatten() {
		if let Some(value) = candidate.as_f64() {
			if value.is_finite() {
				return prompt_tokens.min(value.max(0.0));
			}
		}
	}
	0.0
}

/// Consume one Mistral SSE event; returns true when the stream signalled `[DONE]`.
fn consume_mistral_event(
	model: &Model,
	output: &mut AssistantMessage,
	sender: &mut AssistantMessageEventStreamSender,
	current_block: &mut Option<OpenBlock>,
	tool_calls: &mut HashMap<String, OpenToolCall>,
	data: &str,
) -> Result<bool, String> {
	let data = data.trim();
	if data.is_empty() {
		return Ok(false);
	}
	if data == "[DONE]" {
		return Ok(true);
	}
	let parsed: Value = serde_json::from_str(data).map_err(|error| error.to_string())?;
	let Some(choices) = parsed.get("choices").and_then(Value::as_array) else {
		return Err(String::from("Invalid Mistral streaming event"));
	};
	if output.response_id.is_none() {
		if let Some(id) = parsed.get("id").and_then(Value::as_str) {
			if !id.is_empty() {
				output.response_id = Some(id.to_string());
			}
		}
	}
	if let Some(usage) = parsed.get("usage").filter(|usage| !usage.is_null()) {
		let prompt_tokens = usage.get("prompt_tokens").and_then(Value::as_f64).unwrap_or(0.0);
		let cached = get_mistral_cached_prompt_tokens(usage, prompt_tokens);
		output.usage.input = (prompt_tokens - cached).max(0.0);
		output.usage.output = usage.get("completion_tokens").and_then(Value::as_f64).unwrap_or(0.0);
		output.usage.cache_read = cached;
		output.usage.cache_write = 0.0;
		output.usage.total_tokens = usage
			.get("total_tokens")
			.and_then(Value::as_f64)
			.filter(|total| *total != 0.0)
			.unwrap_or(output.usage.input + output.usage.output + output.usage.cache_read + output.usage.cache_write);
		calculate_cost(model, &mut output.usage);
	}
	let Some(choice) = choices.first() else {
		return Ok(false);
	};
	if let Some(finish_reason) = choice.get("finish_reason").filter(|value| !value.is_null()) {
		let reason = finish_reason.as_str().unwrap_or_default();
		output.raw_stop_reason = Some(reason.to_string());
		let (stop_reason, error_message) = map_chat_stop_reason(reason);
		output.stop_reason = stop_reason;
		if let Some(error_message) = error_message {
			output.error_message = Some(error_message);
		}
	}
	let Some(delta) = choice.get("delta") else {
		return Ok(false);
	};
	if let Some(content) = delta.get("content").filter(|value| !value.is_null()) {
		let items: Vec<Option<String>> = match content {
			Value::String(text) => vec![Some(text.clone())],
			Value::Array(items) => items
				.iter()
				.map(|item| item.get("text").and_then(Value::as_str).map(str::to_string))
				.collect(),
			_ => Vec::new(),
		};
		match content {
			Value::String(_) => {
				for item in items.into_iter().flatten() {
					let text = sanitize_surrogates(&item);
					if text.is_empty() {
						continue;
					}
					ensure_text_block(output, sender, current_block);
					if let Some(OpenBlock::Text(index)) = current_block {
						if let Some(ContentBlock::Text(block)) = output.content.get_mut(*index) {
							block.text.push_str(&text);
						}
						sender.push(AssistantMessageEvent::TextDelta {
							content_index: *index,
							delta: text,
							partial: output.clone(),
						});
					}
				}
			}
			Value::Array(parts) => {
				for part in parts {
					match part.get("type").and_then(Value::as_str) {
						Some("thinking") => {
							let delta_text: String = part
								.get("thinking")
								.and_then(Value::as_array)
								.map(|items| {
									items
										.iter()
										.filter_map(|item| item.get("text").and_then(Value::as_str))
										.collect::<Vec<_>>()
										.join("")
								})
								.unwrap_or_default();
							let text = sanitize_surrogates(&delta_text);
							if text.is_empty() {
								continue;
							}
							ensure_thinking_block(output, sender, current_block);
							if let Some(OpenBlock::Thinking(index)) = current_block {
								if let Some(ContentBlock::Thinking(block)) = output.content.get_mut(*index) {
									block.thinking.push_str(&text);
								}
								sender.push(AssistantMessageEvent::ThinkingDelta {
									content_index: *index,
									delta: text,
									partial: output.clone(),
								});
							}
						}
						Some("text") => {
							let delta_text = part.get("text").and_then(Value::as_str).unwrap_or_default();
							let text = sanitize_surrogates(delta_text);
							if text.is_empty() {
								continue;
							}
							ensure_text_block(output, sender, current_block);
							if let Some(OpenBlock::Text(index)) = current_block {
								if let Some(ContentBlock::Text(block)) = output.content.get_mut(*index) {
									block.text.push_str(&text);
								}
								sender.push(AssistantMessageEvent::TextDelta {
									content_index: *index,
									delta: text,
									partial: output.clone(),
								});
							}
						}
						_ => {}
					}
				}
			}
			_ => {}
		}
	}

	if let Some(calls) = delta.get("tool_calls").and_then(Value::as_array) {
		for tool_call in calls {
			finish_open_block(current_block, output, sender);
			let provided_id = tool_call.get("id").and_then(Value::as_str).filter(|id| *id != "null");
			let index = tool_call.get("index").and_then(Value::as_f64).unwrap_or(0.0);
			let call_id = match provided_id {
				Some(id) => id.to_string(),
				None => derive_mistral_tool_call_id(&format!("toolcall:{index}"), 0),
			};
			let key = match tool_call.get("index").and_then(Value::as_f64) {
				Some(index) => format!("index:{index}"),
				None => format!("id:{call_id}"),
			};
			if !tool_calls.contains_key(&key) {
				let name = tool_call
					.get("function")
					.and_then(|function| function.get("name"))
					.and_then(Value::as_str)
					.unwrap_or_default()
					.to_string();
				output.content.push(ContentBlock::ToolCall(ToolCall {
					id: call_id,
					name,
					arguments: Map::new(),
					thought_signature: None,
					namespace: None,
					arguments_error: None,
				}));
				let content_index = output.content.len() - 1;
				tool_calls.insert(
					key.clone(),
					OpenToolCall {
						content_index,
						arguments: ToolCallArgumentsStream::default(),
					},
				);
				sender.push(AssistantMessageEvent::ToolcallStart {
					content_index,
					partial: output.clone(),
				});
			}
			let Some(open) = tool_calls.get_mut(&key) else {
				continue;
			};
			let args_delta = match tool_call.get("function").and_then(|function| function.get("arguments")) {
				Some(Value::String(text)) => text.clone(),
				Some(Value::Object(_)) => tool_call
					.get("function")
					.and_then(|function| function.get("arguments"))
					.map(|value| serde_json::to_string(value).unwrap_or_else(|_| String::from("{}")))
					.unwrap_or_else(|| String::from("{}")),
				_ => String::from("{}"),
			};
			let arguments = open.arguments.append(&args_delta);
			if let Some(ContentBlock::ToolCall(block)) = output.content.get_mut(open.content_index) {
				block.arguments = arguments;
			}
			sender.push(AssistantMessageEvent::ToolcallDelta {
				content_index: open.content_index,
				delta: args_delta,
				partial: output.clone(),
			});
		}
	}
	Ok(false)
}

fn ensure_text_block(
	output: &mut AssistantMessage,
	sender: &mut AssistantMessageEventStreamSender,
	current_block: &mut Option<OpenBlock>,
) {
	if matches!(current_block, Some(OpenBlock::Text(_))) {
		return;
	}
	finish_open_block(current_block, output, sender);
	output.content.push(ContentBlock::Text(TextContent {
		text: String::new(),
		text_signature: None,
	}));
	let index = output.content.len() - 1;
	*current_block = Some(OpenBlock::Text(index));
	sender.push(AssistantMessageEvent::TextStart {
		content_index: index,
		partial: output.clone(),
	});
}

fn ensure_thinking_block(
	output: &mut AssistantMessage,
	sender: &mut AssistantMessageEventStreamSender,
	current_block: &mut Option<OpenBlock>,
) {
	if matches!(current_block, Some(OpenBlock::Thinking(_))) {
		return;
	}
	finish_open_block(current_block, output, sender);
	output.content.push(ContentBlock::Thinking(ThinkingContent {
		thinking: String::new(),
		thinking_signature: None,
		redacted: None,
	}));
	let index = output.content.len() - 1;
	*current_block = Some(OpenBlock::Thinking(index));
	sender.push(AssistantMessageEvent::ThinkingStart {
		content_index: index,
		partial: output.clone(),
	});
}

fn map_chat_stop_reason(reason: &str) -> (StopReason, Option<String>) {
	match reason {
		"stop" => (StopReason::Stop, None),
		"length" | "model_length" => (StopReason::Length, None),
		"tool_calls" => (StopReason::ToolUse, None),
		other => (StopReason::Error, Some(format!("Provider stopped with: {other}"))),
	}
}

/// `streamSimple` for Mistral: maps thinking levels onto `reasoning_effort` or `prompt_mode`.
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
			Some(MistralOptions {
				stream: base,
				..MistralOptions::default()
			}),
		);
	};
	let api_key = options.stream.api_key.clone();
	let base = build_base_options(model, context, Some(&options), api_key.as_deref());
	let tool_choice = options.tool_choice.as_ref().map(|choice| match choice {
		crate::types::ToolChoice::Auto => String::from("auto"),
		crate::types::ToolChoice::None => String::from("none"),
	});
	let clamped = options
		.reasoning
		.map(|reasoning| clamp_thinking_level(model, crate::api::google_shared::model_thinking_level(reasoning)));
	let reasoning = clamped.filter(|level| *level != ModelThinkingLevel::Off);
	let effort_map = if model.reasoning {
		model.thinking_level_map.as_ref()
	} else {
		None
	};
	let reasoning_effort = match effort_map {
		Some(map) => match reasoning {
			Some(level) => map
				.get(level)
				.flatten()
				.map(str::to_string)
				.or_else(|| Some(String::from("high"))),
			None => map.get(ModelThinkingLevel::Off).flatten().map(str::to_string),
		},
		None => None,
	};
	let prompt_mode = if model.reasoning && effort_map.is_none() && reasoning.is_some() {
		Some(String::from("reasoning"))
	} else {
		None
	};
	stream(
		model,
		context,
		Some(MistralOptions {
			stream: base,
			tool_choice,
			prompt_mode,
			reasoning_effort,
		}),
	)
}
