//! Port of `packages/ai/src/api/google-interactions.ts`.

#![allow(clippy::collapsible_if, clippy::type_complexity, clippy::large_enum_variant)]

use std::collections::{BTreeMap, HashMap};
use std::time::Duration;

use futures::StreamExt;
use serde_json::{Map, Value, json};
use tokio_util::sync::CancellationToken;

use crate::api::constrained_sampling::get_json_schema_tool_parameters;
use crate::api::google_interactions_errors::classify_google_interactions_error;
use crate::api::google_shared::{ResolvedGoogleThinkingLevel, resolve_google_thinking_level};
use crate::api::simple_options::build_base_options;
use crate::api::transform_messages::transform_messages;
use crate::model_schema::{ModelThinkingLevel, ThinkingLevel};
use crate::models::{calculate_cost, clamp_thinking_level};
use crate::types::{
	AssistantMessage, AssistantMessageEvent, ContentBlock, DoneReason, ErrorReason, Message, MessageContent, Model,
	ProviderHeaders, SimpleStreamOptions, StopReason, StreamOptions, TextContent, ThinkingContent, ToolCall,
	TranscriptContext, Usage,
};
use crate::utils::diagnostics::now_ms;
use crate::utils::event_stream::{
	AssistantMessageEventStream, AssistantMessageEventStreamSender, create_assistant_message_event_stream,
};
use crate::utils::headers::provider_headers_to_record;
use crate::utils::identity::get_identity_headers;
use crate::utils::json_parse::parse_tool_call_arguments;
use crate::utils::provider_retry::{ProviderRetryError, ProviderRetryOptions, retry_provider_request};
use crate::utils::sanitize::sanitize_surrogates;
use crate::utils::sse::SseDecoder;
use crate::utils::streaming_json::ToolCallArgumentsStream;
use crate::utils::text::get_system_message_text;
use crate::utils::transcript::{
	collapse_system_messages, get_current_tools, get_initial_system_message, without_initial_system_message,
};

const SKIP_THOUGHT_SIGNATURE: &str = "skip_thought_signature_validator";

#[derive(Clone, Debug, Default)]
pub struct GoogleInteractionsOptions {
	pub stream: StreamOptions,
	pub tool_choice: Option<String>,
	pub thinking_level: Option<ResolvedGoogleThinkingLevel>,
}

impl GoogleInteractionsOptions {
	pub fn from_stream(stream: StreamOptions) -> Self {
		Self {
			stream,
			..Self::default()
		}
	}
}

fn level_name(level: ThinkingLevel) -> &'static str {
	match level {
		ThinkingLevel::Minimal => "minimal",
		ThinkingLevel::Low => "low",
		ThinkingLevel::Medium => "medium",
		ThinkingLevel::High => "high",
		ThinkingLevel::Xhigh => "xhigh",
		ThinkingLevel::Max => "max",
	}
}

fn to_model_level(level: ThinkingLevel) -> ModelThinkingLevel {
	match level {
		ThinkingLevel::Minimal => ModelThinkingLevel::Minimal,
		ThinkingLevel::Low => ModelThinkingLevel::Low,
		ThinkingLevel::Medium => ModelThinkingLevel::Medium,
		ThinkingLevel::High => ModelThinkingLevel::High,
		ThinkingLevel::Xhigh => ModelThinkingLevel::Xhigh,
		ThinkingLevel::Max => ModelThinkingLevel::Max,
	}
}

async fn cancelled(cancel: Option<&CancellationToken>) {
	match cancel {
		Some(cancel) => cancel.cancelled().await,
		None => std::future::pending::<()>().await,
	}
}

async fn timeout(ms: Option<u64>) {
	match ms.filter(|ms| *ms > 0) {
		Some(ms) => tokio::time::sleep(Duration::from_millis(ms)).await,
		None => std::future::pending::<()>().await,
	}
}

pub fn stream(
	model: &Model,
	context: &TranscriptContext,
	options: Option<GoogleInteractionsOptions>,
) -> AssistantMessageEventStream {
	let (sender, stream) = create_assistant_message_event_stream();
	let model = model.clone();
	let context = context.clone();
	let options = options.unwrap_or_default();
	tokio::spawn(async move {
		run_stream(model, context, options, sender).await;
	});
	stream
}

async fn run_stream(
	model: Model,
	context: TranscriptContext,
	options: GoogleInteractionsOptions,
	mut sender: AssistantMessageEventStreamSender,
) {
	let mut output = AssistantMessage {
		content: Vec::new(),
		api: model.api.clone(),
		provider: model.provider.clone(),
		model: model.id.clone(),
		usage: Usage::zero(),
		stop_reason: StopReason::Pending,
		timestamp: now_ms(),
		..AssistantMessage::default()
	};
	let cancel = options.stream.cancel.clone();
	let result = async {
		let has_authorization = options
			.stream
			.headers
			.as_ref()
			.is_some_and(|headers| headers.keys().any(|name| name.eq_ignore_ascii_case("authorization")));
		if !has_authorization {
			return Err(format!("No credentials for provider: {}", model.provider));
		}
		if cancel.as_ref().is_some_and(CancellationToken::is_cancelled) {
			return Err(String::from("Request was aborted"));
		}
		let url = format!(
			"{}/interactions:createPerUserQuota",
			model.base_url.trim_end_matches('/')
		);
		let payload = build_request(&model, &context, &options);
		let payload = options.stream.transform_payload(&model, payload).await?;
		let mut header_sources: Vec<ProviderHeaders> = vec![
			get_identity_headers(&model.provider, &model.base_url, options.stream.identity.as_ref()),
			ProviderHeaders::from([
				(String::from("accept"), Some(String::from("text/event-stream"))),
				(String::from("content-type"), Some(String::from("application/json"))),
			]),
		];
		if let Some(headers) = &model.headers {
			header_sources.push(
				headers
					.iter()
					.map(|(name, value)| (name.clone(), Some(value.clone())))
					.collect(),
			);
		}
		let headers = provider_headers_to_record(&[
			Some(&header_sources[0]),
			Some(&header_sources[1]),
			header_sources.get(2),
			options.stream.headers.as_ref(),
		])
		.or_else(|| Some(BTreeMap::new()))
		.unwrap_or_default();
		let client = reqwest::Client::new();
		let body_text = serde_json::to_string(&payload).unwrap_or_default();
		let timeout_ms = options.stream.timeout_ms;
		let retry_options = ProviderRetryOptions {
			max_retries: options.stream.max_retries.unwrap_or(0),
			max_retry_delay_ms: options.stream.max_retry_delay_ms.map(|value| value as f64),
			cancel: cancel.clone(),
			no_retry_statuses: Vec::new(),
			on_error_response: None,
		};
		let stream_options = options.stream.clone();
		let response = {
			let client = client.clone();
			let url = url.clone();
			let headers = headers.clone();
			let body_text = body_text.clone();
			let model = model.clone();
			let cancel = cancel.clone();
			retry_provider_request(
				|| {
					let client = client.clone();
					let url = url.clone();
					let headers = headers.clone();
					let body_text = body_text.clone();
					let model = model.clone();
					let cancel = cancel.clone();
					let stream_options = stream_options.clone();
					async move {
						let mut request = client.post(&url).body(body_text);
						for (name, value) in &headers {
							request = request.header(name, value);
						}
						let response: crate::api::http::HttpResponse = if let Some(fetch) = &stream_options.fetch {
							let fetch_future = crate::api::http::fetch_request_with(request, fetch);
							tokio::select! {
								_ = cancelled(cancel.as_ref()) => return Err(ProviderRetryError::plain("Request was aborted")),
								_ = timeout(timeout_ms) => return Err(ProviderRetryError::plain(format!("Google response headers timed out after {}ms", timeout_ms.unwrap_or(0)))),
								result = fetch_future => result.map_err(|error| ProviderRetryError::plain(error.message))?,
							}
						} else {
							let send = request.send();
							let response = tokio::select! {
								_ = cancelled(cancel.as_ref()) => return Err(ProviderRetryError::plain("Request was aborted")),
								_ = timeout(timeout_ms) => return Err(ProviderRetryError::plain(format!("Google response headers timed out after {}ms", timeout_ms.unwrap_or(0)))),
								result = send => result.map_err(|error| ProviderRetryError::plain(crate::utils::error_body::with_cause_detail(&error)))?,
							};
							crate::api::http::HttpResponse::Reqwest(response)
						};
						let response_headers = crate::api::http::headers_to_record(response.headers());
						let status = response.status().as_u16();
						if let Some(hook) = &stream_options.on_response {
							hook(
								crate::types::ProviderResponse {
									status,
									headers: response_headers.clone(),
								},
								model.clone(),
							)
							.await
							.map_err(ProviderRetryError::plain)?;
						}
						if !response.status().is_success() {
							let body = response.text().await.unwrap_or_default();
							let error = classify_google_interactions_error(status, &response_headers, &body, &model.id);
							if error.is_final {
								return Err(ProviderRetryError::plain(error.message));
							}
							return Err(ProviderRetryError::provider(
								Some(status),
								response_headers,
								error.message,
							));
						}
						Ok(response)
					}
				},
				&retry_options,
			)
			.await
			.map_err(|error| error.message)?
		};

		sender.push(AssistantMessageEvent::Start {
			partial: output.clone(),
		});
		let mut stream = response.bytes_stream();
		let mut decoder = SseDecoder::new();
		let mut converter = StepConverter::new(model.clone());
		'outer: loop {
			let chunk = tokio::select! {
				_ = cancelled(cancel.as_ref()) => return Err(String::from("Request was aborted")),
				item = stream.next() => item,
			};
			let events = match chunk {
				None => {
					let events = decoder.end();
					for event in events {
						if let Ok(value) = serde_json::from_str::<Value>(event.data.trim()) {
							options.stream.notify_provider_stream_event_ref(&model, &value).await?;
						}
						handle_sse_event(&event, &model, &mut converter, &mut output, &mut sender)?;
						if converter.status.is_some() {
							break 'outer;
						}
					}
					break;
				}
				Some(Ok(bytes)) => decoder.push(&bytes),
				Some(Err(error)) => {
					return Err(error);
				}
			};
			for event in events {
				if let Ok(value) = serde_json::from_str::<Value>(event.data.trim()) {
					options.stream.notify_provider_stream_event_ref(&model, &value).await?;
				}
				handle_sse_event(&event, &model, &mut converter, &mut output, &mut sender)?;
				if converter.status.is_some() {
					break 'outer;
				}
			}
		}
		if cancel.as_ref().is_some_and(CancellationToken::is_cancelled) {
			return Err(String::from("Request was aborted"));
		}
		let Some(status) = converter.status.clone() else {
			return Err(String::from("Google stream ended before interaction.completed"));
		};
		output.raw_stop_reason = Some(status.clone());
		let reason = map_status(&status);
		if reason.is_none() {
			return Err(format!("Interaction ended with status {status}"));
		}
		let reason = reason.unwrap();
		output.stop_reason = reason;
		let done_reason = match reason {
			StopReason::Stop => DoneReason::Stop,
			StopReason::ToolUse => DoneReason::ToolUse,
			StopReason::Length => DoneReason::Length,
			_ => DoneReason::Stop,
		};
		sender.push(AssistantMessageEvent::Done {
			reason: done_reason,
			message: output.clone(),
		});
		Ok::<(), String>(())
	}
	.await;
	if let Err(error) = result {
		let aborted = cancel.as_ref().is_some_and(CancellationToken::is_cancelled);
		output.stop_reason = if aborted {
			StopReason::Aborted
		} else {
			StopReason::Error
		};
		output.error_message = Some(error);
		sender.push(AssistantMessageEvent::Error {
			reason: if aborted {
				ErrorReason::Aborted
			} else {
				ErrorReason::Error
			},
			error: output.clone(),
		});
		sender.end(Some(output));
	} else {
		sender.end(Some(output));
	}
}

fn handle_sse_event(
	event: &crate::utils::sse::ServerSentEvent,
	model: &Model,
	converter: &mut StepConverter,
	output: &mut AssistantMessage,
	sender: &mut AssistantMessageEventStreamSender,
) -> Result<(), String> {
	let data = event.data.as_str();
	if data.is_empty() || data == "[DONE]" {
		return Ok(());
	}
	let value: Value = serde_json::from_str(data).map_err(|error| error.to_string())?;
	let _ = model;
	converter.handle(&value, output, sender)
}

fn map_status(status: &str) -> Option<StopReason> {
	match status {
		"completed" => Some(StopReason::Stop),
		"requires_action" => Some(StopReason::ToolUse),
		"incomplete" => Some(StopReason::Length),
		_ => None,
	}
}

fn build_request(model: &Model, context: &TranscriptContext, options: &GoogleInteractionsOptions) -> Value {
	let normalized = collapse_system_messages(context);
	let system_message = get_initial_system_message(&normalized.messages);
	let system_instruction = system_message.map(get_system_message_text).unwrap_or_default();
	let tools = get_current_tools(&normalized.messages);
	let mut generation_config = Map::new();
	if let Some(thinking_level) = options.thinking_level {
		generation_config.insert(String::from("thinking_level"), json!(thinking_level));
		generation_config.insert(String::from("thinking_summaries"), json!("auto"));
	}
	if let Some(max_tokens) = options.stream.max_tokens {
		generation_config.insert(String::from("max_output_tokens"), json!(max_tokens));
	}
	if !tools.is_empty() {
		if let Some(tool_choice) = &options.tool_choice {
			generation_config.insert(String::from("tool_choice"), json!(tool_choice));
		}
	}
	let mut request = Map::new();
	request.insert(String::from("model"), json!(model.id));
	request.insert(String::from("store"), json!(false));
	request.insert(String::from("stream"), json!(true));
	if !system_instruction.is_empty() {
		request.insert(
			String::from("system_instruction"),
			json!(sanitize_surrogates(&system_instruction)),
		);
	}
	if !tools.is_empty() {
		let tools_value: Vec<Value> = tools
			.iter()
			.map(|tool| {
				json!({
					"type": "function",
					"name": tool.name,
					"description": tool.description,
					"parameters": get_json_schema_tool_parameters(tool, Some(false)),
				})
			})
			.collect();
		request.insert(String::from("tools"), Value::Array(tools_value));
	}
	if !generation_config.is_empty() {
		request.insert(String::from("generation_config"), Value::Object(generation_config));
	}
	request.insert(
		String::from("input"),
		Value::Array(convert_messages(model, &normalized)),
	);
	Value::Object(request)
}

fn convert_content(block: &ContentBlock) -> Option<Value> {
	match block {
		ContentBlock::Text(text) => Some(json!({ "type": "text", "text": sanitize_surrogates(&text.text) })),
		ContentBlock::Image(image) => {
			Some(json!({ "type": "image", "mime_type": image.mime_type, "data": image.data }))
		}
		_ => None,
	}
}

fn convert_messages(model: &Model, context: &TranscriptContext) -> Vec<Value> {
	let messages = transform_messages(&without_initial_system_message(&context.messages), model, None);
	let mut steps: Vec<Value> = Vec::new();
	for message in messages {
		match message {
			Message::User(user) => {
				let content: Vec<Value> = match &user.content {
					MessageContent::Text(text) => {
						if text.is_empty() {
							Vec::new()
						} else {
							vec![json!({ "type": "text", "text": sanitize_surrogates(text) })]
						}
					}
					MessageContent::Blocks(blocks) => blocks.iter().filter_map(convert_content).collect(),
				};
				if !content.is_empty() {
					steps.push(json!({ "type": "user_input", "content": content }));
				}
			}
			Message::Assistant(assistant) => {
				let mut signed = false;
				for block in &assistant.content {
					match block {
						ContentBlock::Thinking(thinking) => {
							if thinking
								.thinking_signature
								.as_deref()
								.is_some_and(|signature| !signature.is_empty())
							{
								signed = true;
							}
							let mut step = Map::new();
							step.insert(String::from("type"), json!("thought"));
							if let Some(signature) = thinking
								.thinking_signature
								.as_deref()
								.filter(|signature| !signature.is_empty())
							{
								step.insert(String::from("signature"), json!(signature));
							}
							if !thinking.thinking.trim().is_empty() {
								step.insert(
									String::from("summary"),
									json!([{ "type": "text", "text": sanitize_surrogates(&thinking.thinking) }]),
								);
							}
							steps.push(Value::Object(step));
						}
						ContentBlock::Text(text) => {
							if text.text.is_empty() {
								continue;
							}
							let content = json!({ "type": "text", "text": sanitize_surrogates(&text.text) });
							if let Some(Value::Object(previous)) = steps.last_mut() {
								if previous.get("type").and_then(Value::as_str) == Some("model_output") {
									if !previous.get("content").is_some_and(Value::is_array) {
										previous.insert(String::from("content"), json!([]));
									}
									if let Some(Value::Array(items)) = previous.get_mut("content") {
										items.push(content);
									}
									continue;
								}
							}
							steps.push(json!({ "type": "model_output", "content": [content] }));
						}
						ContentBlock::ToolCall(call) => {
							if !signed {
								steps.push(json!({ "type": "thought", "signature": SKIP_THOUGHT_SIGNATURE }));
								signed = true;
							}
							steps.push(json!({
								"type": "function_call",
								"id": call.id,
								"name": call.name,
								"arguments": Value::Object(call.arguments.clone()),
							}));
						}
						_ => {}
					}
				}
			}
			Message::ToolResult(result) => {
				let images: Vec<&ContentBlock> = result
					.content
					.iter()
					.filter(|block| matches!(block, ContentBlock::Image(_)))
					.collect();
				let text = result
					.content
					.iter()
					.filter_map(|block| match block {
						ContentBlock::Text(text) => Some(text.text.clone()),
						_ => None,
					})
					.collect::<Vec<_>>()
					.join("\n");
				let result_value = if !images.is_empty() {
					let mut content = Vec::new();
					if !text.is_empty() {
						content.push(json!({ "type": "text", "text": sanitize_surrogates(&text) }));
					}
					content.extend(images.iter().filter_map(|image| convert_content(image)));
					Value::Array(content)
				} else {
					Value::String(sanitize_surrogates(&text))
				};
				let mut step = Map::new();
				step.insert(String::from("type"), json!("function_result"));
				step.insert(String::from("call_id"), json!(result.tool_call_id));
				step.insert(String::from("name"), json!(result.tool_name));
				step.insert(String::from("result"), result_value);
				if result.is_error {
					step.insert(String::from("is_error"), json!(true));
				}
				steps.push(Value::Object(step));
			}
			Message::System(_) => {}
		}
	}
	steps
}

struct StepConverter {
	status: Option<String>,
	model: Model,
	blocks: HashMap<u64, usize>,
	tool_arguments: HashMap<u64, ToolCallArgumentsStream>,
}

impl StepConverter {
	fn new(model: Model) -> Self {
		Self {
			status: None,
			model,
			blocks: HashMap::new(),
			tool_arguments: HashMap::new(),
		}
	}

	fn handle(
		&mut self,
		event: &Value,
		output: &mut AssistantMessage,
		sender: &mut AssistantMessageEventStreamSender,
	) -> Result<(), String> {
		match event.get("event_type").and_then(Value::as_str).unwrap_or_default() {
			"step.start" => {
				let index = event.get("index").and_then(Value::as_u64).unwrap_or_default();
				self.start(index, event.get("step"), output, sender);
			}
			"step.delta" => {
				let index = event.get("index").and_then(Value::as_u64).unwrap_or_default();
				self.delta(index, event.get("delta"), output, sender);
			}
			"step.stop" => {
				let index = event.get("index").and_then(Value::as_u64).unwrap_or_default();
				self.stop(index, output, sender);
			}
			"interaction.completed" => {
				let Some(interaction) = event.get("interaction").and_then(Value::as_object) else {
					return Ok(());
				};
				if let Some(id) = interaction.get("id").and_then(Value::as_str) {
					if output.response_id.as_deref().unwrap_or_default().is_empty() {
						output.response_id = Some(id.to_string());
					}
				}
				if let Some(usage) = interaction.get("usage").filter(|value| value.is_object()) {
					self.set_usage(&self.model.clone(), usage, &mut output.usage);
				}
				if let Some(status) = interaction.get("status").and_then(Value::as_str) {
					self.status = Some(status.to_string());
				} else if let Some(status) = interaction.get("status") {
					self.status = Some(match status {
						Value::String(value) => value.clone(),
						other => other.to_string(),
					});
				}
			}
			"error" => {
				let message = event
					.get("error")
					.and_then(|error| error.get("message"))
					.and_then(Value::as_str)
					.unwrap_or("Google stream error");
				return Err(message.to_string());
			}
			_ => {}
		}
		Ok(())
	}

	fn start(
		&mut self,
		index: u64,
		step: Option<&Value>,
		output: &mut AssistantMessage,
		sender: &mut AssistantMessageEventStreamSender,
	) {
		let Some(step) = step.filter(|value| value.is_object()) else {
			return;
		};
		let step_type = step.get("type").and_then(Value::as_str).unwrap_or_default();
		let content = &mut output.content;
		if step_type == "thought" {
			content.push(ContentBlock::Thinking(ThinkingContent {
				thinking: String::new(),
				thinking_signature: step
					.get("signature")
					.and_then(Value::as_str)
					.filter(|signature| !signature.is_empty())
					.map(str::to_string),
				redacted: None,
			}));
			let content_index = content.len() - 1;
			self.blocks.insert(index, content_index);
			sender.push(AssistantMessageEvent::ThinkingStart {
				content_index,
				partial: output.clone(),
			});
		} else if step_type == "model_output" {
			content.push(ContentBlock::Text(TextContent {
				text: String::new(),
				text_signature: None,
			}));
			let content_index = content.len() - 1;
			self.blocks.insert(index, content_index);
			sender.push(AssistantMessageEvent::TextStart {
				content_index,
				partial: output.clone(),
			});
		} else if step_type == "function_call" {
			let id = step.get("id").and_then(Value::as_str).unwrap_or_default();
			let name = step.get("name").and_then(Value::as_str).unwrap_or_default();
			content.push(ContentBlock::ToolCall(ToolCall {
				id: id.to_string(),
				name: name.to_string(),
				arguments: Map::new(),
				..ToolCall::default()
			}));
			let content_index = content.len() - 1;
			self.blocks.insert(index, content_index);
			self.tool_arguments.insert(index, ToolCallArgumentsStream::default());
			sender.push(AssistantMessageEvent::ToolcallStart {
				content_index,
				partial: output.clone(),
			});
		}
	}

	fn delta(
		&mut self,
		index: u64,
		delta: Option<&Value>,
		output: &mut AssistantMessage,
		sender: &mut AssistantMessageEventStreamSender,
	) {
		let Some(content_index) = self.blocks.get(&index).copied() else {
			return;
		};
		let Some(delta) = delta.filter(|value| value.is_object()) else {
			return;
		};
		let delta_type = delta.get("type").and_then(Value::as_str).unwrap_or_default();
		if delta_type == "text" {
			if let Some(ContentBlock::Text(block)) = output.content.get_mut(content_index) {
				let text = delta
					.get("text")
					.and_then(Value::as_str)
					.unwrap_or_default()
					.to_string();
				block.text.push_str(&text);
				sender.push(AssistantMessageEvent::TextDelta {
					content_index,
					delta: text,
					partial: output.clone(),
				});
			}
		} else if delta_type == "thought_summary" {
			let text = delta
				.get("content")
				.and_then(|content| content.get("type"))
				.and_then(Value::as_str)
				.map(|content_type| {
					if content_type == "text" {
						delta
							.get("content")
							.and_then(|content| content.get("text"))
							.and_then(Value::as_str)
							.unwrap_or_default()
							.to_string()
					} else {
						String::new()
					}
				})
				.unwrap_or_default();
			if text.is_empty() {
				return;
			}
			if let Some(ContentBlock::Thinking(block)) = output.content.get_mut(content_index) {
				block.thinking.push_str(&text);
				sender.push(AssistantMessageEvent::ThinkingDelta {
					content_index,
					delta: text,
					partial: output.clone(),
				});
			}
		} else if delta_type == "thought_signature" {
			if let Some(ContentBlock::Thinking(block)) = output.content.get_mut(content_index) {
				let signature = delta.get("signature").and_then(Value::as_str).unwrap_or_default();
				let existing = block.thinking_signature.take().unwrap_or_default();
				block.thinking_signature = Some(format!("{existing}{signature}"));
			}
		} else if delta_type == "arguments_delta" {
			let Some(arguments) = delta.get("arguments").and_then(Value::as_str) else {
				return;
			};
			if arguments.is_empty() {
				return;
			}
			if let Some(ContentBlock::ToolCall(block)) = output.content.get_mut(content_index) {
				if let Some(stream) = self.tool_arguments.get_mut(&index) {
					block.arguments = stream.append(arguments);
					sender.push(AssistantMessageEvent::ToolcallDelta {
						content_index,
						delta: arguments.to_string(),
						partial: output.clone(),
					});
				}
			}
		}
	}

	fn stop(&mut self, index: u64, output: &mut AssistantMessage, sender: &mut AssistantMessageEventStreamSender) {
		let Some(content_index) = self.blocks.remove(&index) else {
			return;
		};
		let block = output.content.get_mut(content_index).cloned();
		let Some(block) = block else { return };
		match block {
			ContentBlock::Text(text) => {
				sender.push(AssistantMessageEvent::TextEnd {
					content_index,
					content: text.text,
					partial: output.clone(),
				});
			}
			ContentBlock::Thinking(thinking) => {
				sender.push(AssistantMessageEvent::ThinkingEnd {
					content_index,
					content: thinking.thinking,
					partial: output.clone(),
				});
			}
			ContentBlock::ToolCall(mut call) => {
				let stream = self.tool_arguments.remove(&index);
				let raw_arguments = stream.map(|s| s.text().to_string());
				let (arguments, arguments_error) = parse_tool_call_arguments(raw_arguments.as_deref());
				call.arguments = arguments;
				call.arguments_error = arguments_error;
				if let Some(ContentBlock::ToolCall(existing)) = output.content.get_mut(content_index) {
					existing.arguments = call.arguments.clone();
					existing.arguments_error = call.arguments_error.clone();
				}
				sender.push(AssistantMessageEvent::ToolcallEnd {
					content_index,
					tool_call: call,
					partial: output.clone(),
				});
			}
			_ => {}
		}
	}

	fn set_usage(&self, model: &Model, usage: &Value, output: &mut Usage) {
		let cached = usage.get("total_cached_tokens").and_then(Value::as_f64).unwrap_or(0.0);
		let thought = usage.get("total_thought_tokens").and_then(Value::as_f64).unwrap_or(0.0);
		let input = usage.get("total_input_tokens").and_then(Value::as_f64).unwrap_or(0.0) - cached;
		let output_tokens = usage.get("total_output_tokens").and_then(Value::as_f64).unwrap_or(0.0) + thought;
		*output = Usage {
			input,
			output: output_tokens,
			cache_read: cached,
			cache_write: 0.0,
			reasoning: Some(thought),
			total_tokens: usage.get("total_tokens").and_then(Value::as_f64).unwrap_or(0.0),
			cost: crate::types::UsageCost::default(),
			..Usage::zero()
		};
		calculate_cost(model, output);
	}
}

pub fn stream_simple(
	model: &Model,
	context: &TranscriptContext,
	options: Option<SimpleStreamOptions>,
) -> AssistantMessageEventStream {
	let options_ref = options.as_ref();
	let base = build_base_options(model, context, options_ref, None);
	let tool_choice = options_ref
		.and_then(|options| options.tool_choice)
		.map(|choice| match choice {
			crate::types::ToolChoice::Auto => String::from("auto"),
			crate::types::ToolChoice::None => String::from("none"),
		});
	let level = options_ref
		.and_then(|options| options.reasoning)
		.map(to_model_level)
		.map(|level| clamp_thinking_level(model, level))
		.unwrap_or(ModelThinkingLevel::Off);
	if level == ModelThinkingLevel::Off {
		return stream(
			model,
			context,
			Some(GoogleInteractionsOptions {
				stream: base,
				tool_choice,
				thinking_level: None,
			}),
		);
	}
	match resolve_google_thinking_level(model, level) {
		Ok(thinking_level) => stream(
			model,
			context,
			Some(GoogleInteractionsOptions {
				stream: base,
				tool_choice,
				thinking_level: Some(thinking_level),
			}),
		),
		Err(error) => crate::models::error_stream(model, error),
	}
}

// Preserve the thinking level helper import surface for providers.
#[allow(dead_code)]
fn _level_marker(_: ThinkingLevel) -> &'static str {
	level_name(ThinkingLevel::High)
}
