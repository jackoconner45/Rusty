//! Port of `packages/ai/src/api/google-vertex.ts`.
//!
//! The reference drives the `@google/genai` SDK in Vertex mode; this port builds the same REST
//! body and consumes the SSE response, resolving Application Default Credentials for token auth.

#![allow(
	clippy::collapsible_if,
	clippy::type_complexity,
	clippy::large_enum_variant,
	clippy::manual_map,
	clippy::unnecessary_filter_map
)]

use std::collections::BTreeMap;
use std::sync::atomic::{AtomicU64, Ordering};

use serde_json::{Map, Value, json};
use tokio_util::sync::CancellationToken;

use crate::api::google_generative_ai::{GoogleThinking, done_reason};
use crate::api::google_shared::{
	convert_messages, convert_tools, format_google_prompt_block_error, get_disabled_google_thinking_config,
	get_google_budget, is_thinking_part, map_stop_reason, model_thinking_level, resolve_google_function_calling_mode,
	resolve_google_thinking_level, retain_thought_signature, supports_google_strict_tool_sampling,
	to_google_thinking_level, uses_google_thinking_level,
};
use crate::api::http::{RetryOptions, send_with_retry};
use crate::api::simple_options::build_base_options;
use crate::model_schema::ModelThinkingLevel;
use crate::models::{calculate_cost, clamp_thinking_level};
use crate::types::{
	AssistantMessage, AssistantMessageEvent, ContentBlock, Model, SimpleStreamOptions, StopReason, StreamOptions,
	TextContent, ThinkingContent, ToolCall, TranscriptContext, Usage,
};
use crate::utils::diagnostics::now_ms;
use crate::utils::error_body::{format_provider_error, normalize_provider_error};
use crate::utils::event_stream::{
	AssistantMessageEventStream, AssistantMessageEventStreamSender, create_assistant_message_event_stream,
};
use crate::utils::identity::get_identity_headers;
use crate::utils::provider_env::get_provider_env_value;
use crate::utils::sanitize::sanitize_surrogates;
use crate::utils::sse::SseDecoder;
use crate::utils::text::get_system_message_text;
use crate::utils::transcript::{collapse_system_messages, get_current_tools, get_initial_system_message};

const API_VERSION: &str = "v1";
const GCP_VERTEX_CREDENTIALS_MARKER: &str = "gcp-vertex-credentials";

static TOOL_CALL_COUNTER: AtomicU64 = AtomicU64::new(0);

#[derive(Clone, Debug, Default)]
pub struct GoogleVertexOptions {
	pub stream: StreamOptions,
	pub tool_choice: Option<String>,
	pub thinking: Option<GoogleThinking>,
	pub project: Option<String>,
	pub location: Option<String>,
}

fn js_number(value: f64) -> Value {
	if value.is_finite() && value.fract() == 0.0 && value.abs() < 9_007_199_254_740_992.0 {
		json!(value as i64)
	} else {
		json!(value)
	}
}

/// Build the REST request body the SDK would send for `generateContent`.
pub fn build_params(
	model: &Model,
	context: &TranscriptContext,
	options: &GoogleVertexOptions,
) -> Result<Value, String> {
	let contents = convert_messages(model, context);
	let initial_system_message = get_initial_system_message(&context.messages);
	let current_tools = get_current_tools(&context.messages);
	let supports_strict_mode = supports_google_strict_tool_sampling(model);
	let function_calling_mode = if current_tools.is_empty() {
		None
	} else {
		resolve_google_function_calling_mode(&current_tools, options.tool_choice.as_deref(), supports_strict_mode)?
	};
	let system_instruction = initial_system_message.map(get_system_message_text).unwrap_or_default();

	let mut generation_config = Map::new();
	if let Some(temperature) = options.stream.temperature {
		generation_config.insert(String::from("temperature"), js_number(temperature));
	}
	if let Some(max_tokens) = options.stream.max_tokens {
		generation_config.insert(String::from("maxOutputTokens"), js_number(max_tokens));
	}

	let mut params = Map::new();
	params.insert(String::from("contents"), Value::Array(contents));
	if !system_instruction.is_empty() {
		params.insert(
			String::from("systemInstruction"),
			json!({ "parts": [{ "text": sanitize_surrogates(&system_instruction) }] }),
		);
	}
	if !current_tools.is_empty() {
		if let Some(tools) = convert_tools(&current_tools, false, supports_strict_mode)? {
			params.insert(String::from("tools"), tools);
		}
	}
	if let Some(mode) = function_calling_mode {
		params.insert(
			String::from("toolConfig"),
			json!({ "functionCallingConfig": { "mode": mode } }),
		);
	}

	match &options.thinking {
		Some(thinking) if thinking.enabled && model.reasoning => {
			let mut thinking_config = Map::new();
			thinking_config.insert(String::from("includeThoughts"), json!(true));
			if let Some(level) = &thinking.level {
				thinking_config.insert(String::from("thinkingLevel"), json!(level));
			} else if let Some(budget) = thinking.budget_tokens {
				thinking_config.insert(String::from("thinkingBudget"), js_number(budget));
			}
			generation_config.insert(String::from("thinkingConfig"), Value::Object(thinking_config));
		}
		Some(thinking) if model.reasoning && !thinking.enabled => {
			generation_config.insert(
				String::from("thinkingConfig"),
				get_disabled_google_thinking_config(model),
			);
		}
		_ => {}
	}

	if !generation_config.is_empty() {
		params.insert(String::from("generationConfig"), Value::Object(generation_config));
	}

	Ok(Value::Object(params))
}

fn resolve_api_key(options: &GoogleVertexOptions) -> Option<String> {
	let api_key = options.stream.api_key.as_deref().map(str::trim).unwrap_or_default();
	if api_key.is_empty() || api_key == GCP_VERTEX_CREDENTIALS_MARKER || is_placeholder_api_key(api_key) {
		return None;
	}
	Some(api_key.to_string())
}

fn is_placeholder_api_key(api_key: &str) -> bool {
	api_key.len() >= 2 && api_key.starts_with('<') && api_key.ends_with('>')
}

fn resolve_project(options: &GoogleVertexOptions) -> Result<String, String> {
	let project = options
		.project
		.clone()
		.or_else(|| get_provider_env_value("GOOGLE_CLOUD_PROJECT", options.stream.env.as_ref()))
		.or_else(|| get_provider_env_value("GCLOUD_PROJECT", options.stream.env.as_ref()));
	project.ok_or_else(|| {
		String::from(
			"Vertex AI requires a project ID. Set GOOGLE_CLOUD_PROJECT/GCLOUD_PROJECT or pass project in options.",
		)
	})
}

fn resolve_location(options: &GoogleVertexOptions) -> Result<String, String> {
	options
		.location
		.clone()
		.or_else(|| get_provider_env_value("GOOGLE_CLOUD_LOCATION", options.stream.env.as_ref()))
		.ok_or_else(|| {
			String::from("Vertex AI requires a location. Set GOOGLE_CLOUD_LOCATION or pass location in options.")
		})
}

fn resolve_custom_base_url(base_url: &str) -> Option<String> {
	let trimmed = base_url.trim();
	if trimmed.is_empty() || trimmed.contains("{location}") {
		return None;
	}
	Some(trimmed.to_string())
}

fn base_url_includes_api_version(base_url: &str) -> bool {
	let without_scheme = base_url.split_once("://").map(|(_, rest)| rest).unwrap_or(base_url);
	let path = without_scheme
		.find('/')
		.map(|index| &without_scheme[index..])
		.unwrap_or("");
	path.split('/').any(|part| is_api_version(part))
}

fn is_api_version(part: &str) -> bool {
	let Some(rest) = part.strip_prefix('v') else {
		return false;
	};
	let digits: String = rest.chars().take_while(|c| c.is_ascii_digit()).collect();
	if digits.is_empty() {
		return false;
	}
	rest[digits.len()..].is_empty() || rest[digits.len()..].starts_with("beta")
}

fn build_url(model: &Model, options: &GoogleVertexOptions) -> Result<String, String> {
	if let Some(base) = resolve_custom_base_url(&model.base_url) {
		let base = base.trim_end_matches('/');
		let base = if base_url_includes_api_version(base) {
			base.to_string()
		} else {
			format!("{base}/{API_VERSION}")
		};
		return Ok(format!("{base}/models/{}:streamGenerateContent?alt=sse", model.id));
	}
	let location = resolve_location(options)?;
	let project = resolve_project(options)?;
	let base = if model.base_url.trim().is_empty() {
		String::from("https://{location}-aiplatform.googleapis.com")
	} else {
		model.base_url.trim().trim_end_matches('/').to_string()
	};
	let base = base.replace("{location}", &location);
	Ok(format!(
		"{base}/{API_VERSION}/projects/{project}/locations/{location}/publishers/google/models/{}:streamGenerateContent?alt=sse",
		model.id
	))
}

fn build_headers(
	model: &Model,
	options: &GoogleVertexOptions,
	api_key: Option<&str>,
	access_token: Option<&str>,
) -> Result<BTreeMap<String, String>, String> {
	let mut headers: BTreeMap<String, String> = BTreeMap::new();
	for (name, value) in get_identity_headers(&model.provider, &model.base_url, options.stream.identity.as_ref()) {
		if let Some(value) = value {
			headers.insert(name, value);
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
	match api_key {
		Some(api_key) => {
			headers.insert(String::from("x-goog-api-key"), api_key.to_string());
		}
		None => {
			let Some(access_token) = access_token else {
				return Err(String::from(
					"Vertex AI Application Default Credentials are missing: pass an API key or configure ADC.",
				));
			};
			headers.insert(String::from("authorization"), format!("Bearer {access_token}"));
		}
	}
	headers.insert(String::from("content-type"), String::from("application/json"));
	headers.insert(String::from("accept"), String::from("text/event-stream"));
	Ok(headers)
}

pub fn stream(
	model: &Model,
	context: &TranscriptContext,
	options: Option<GoogleVertexOptions>,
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
			let normalized = normalize_provider_error(None, None, &message);
			output.error_message = Some(format_provider_error(&normalized, None));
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
	options: &GoogleVertexOptions,
	sender: &mut AssistantMessageEventStreamSender,
) -> Result<(), String> {
	let normalized_context = collapse_system_messages(context);
	let api_key = resolve_api_key(options);
	let access_token = if api_key.is_none() {
		Some(crate::api::google_adc::resolve_access_token(&options.stream).await?)
	} else {
		None
	};
	let url = build_url(model, options)?;
	let headers = build_headers(model, options, api_key.as_deref(), access_token.as_deref())?;
	let params = build_params(model, &normalized_context, options)?;
	let params = options.stream.transform_payload(model, params).await?;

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
	let response = send_with_retry(
		|| {
			let mut request = client
				.post(&url)
				.header("content-type", "application/json")
				.header("accept", "text/event-stream")
				.body(body.clone());
			for (name, value) in &headers {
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
		usage: Usage::zero(),
		stop_reason: StopReason::Pending,
		timestamp: now_ms(),
		..AssistantMessage::default()
	};
	sender.push(AssistantMessageEvent::Start {
		partial: output.clone(),
	});

	let mut current_block: Option<CurrentBlock> = None;
	let mut received_chunk_count: u64 = 0;
	let mut prompt_block_error: Option<String> = None;
	let mut decoder = SseDecoder::new();
	let mut events: Vec<Value> = Vec::new();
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
					events.push(value);
				}
			}
		}
		for event in decoder.end() {
			if let Ok(value) = serde_json::from_str::<Value>(event.data.trim()) {
				options.stream.notify_provider_stream_event_ref(model, &value).await?;
				events.push(value);
			}
		}
	}

	for chunk in events {
		received_chunk_count += 1;
		if let Some(feedback) = chunk.get("promptFeedback") {
			if feedback.get("blockReason").and_then(Value::as_str).is_some() && prompt_block_error.is_none() {
				prompt_block_error = Some(format_google_prompt_block_error("Google Vertex", feedback));
			}
		}
		if output.response_id.is_none() {
			if let Some(response_id) = chunk.get("responseId").and_then(Value::as_str) {
				if !response_id.is_empty() {
					output.response_id = Some(response_id.to_string());
				}
			}
		}
		let candidate = chunk
			.get("candidates")
			.and_then(Value::as_array)
			.and_then(|list| list.first());
		if let Some(parts) = candidate
			.and_then(|candidate| candidate.get("content"))
			.and_then(|content| content.get("parts"))
			.and_then(Value::as_array)
		{
			for part in parts {
				if let Some(text) = part.get("text").and_then(Value::as_str) {
					let thinking = is_thinking_part(part);
					let signature = part.get("thoughtSignature").and_then(Value::as_str);
					let needs_new = match &current_block {
						None => true,
						Some(CurrentBlock::Text(_)) => thinking,
						Some(CurrentBlock::Thinking(_)) => !thinking,
					};
					if needs_new {
						finish_current_block(&mut current_block, &output, sender);
						if thinking {
							output.content.push(ContentBlock::Thinking(ThinkingContent {
								thinking: String::new(),
								thinking_signature: None,
								redacted: None,
							}));
							current_block = Some(CurrentBlock::Thinking(output.content.len() - 1));
							sender.push(AssistantMessageEvent::ThinkingStart {
								content_index: output.content.len() - 1,
								partial: output.clone(),
							});
						} else {
							output.content.push(ContentBlock::Text(TextContent {
								text: String::new(),
								text_signature: None,
							}));
							current_block = Some(CurrentBlock::Text(output.content.len() - 1));
							sender.push(AssistantMessageEvent::TextStart {
								content_index: output.content.len() - 1,
								partial: output.clone(),
							});
						}
					}
					let index = match &current_block {
						Some(CurrentBlock::Text(index)) | Some(CurrentBlock::Thinking(index)) => *index,
						None => 0,
					};
					match current_block {
						Some(CurrentBlock::Thinking(index)) => {
							if let Some(ContentBlock::Thinking(block)) = output.content.get_mut(index) {
								block.thinking.push_str(text);
								block.thinking_signature =
									retain_thought_signature(block.thinking_signature.as_deref(), signature);
							}
							sender.push(AssistantMessageEvent::ThinkingDelta {
								content_index: index,
								delta: text.to_string(),
								partial: output.clone(),
							});
						}
						_ => {
							if let Some(ContentBlock::Text(block)) = output.content.get_mut(index) {
								block.text.push_str(text);
								block.text_signature =
									retain_thought_signature(block.text_signature.as_deref(), signature);
							}
							sender.push(AssistantMessageEvent::TextDelta {
								content_index: index,
								delta: text.to_string(),
								partial: output.clone(),
							});
						}
					}
				}

				if let Some(function_call) = part.get("functionCall") {
					finish_current_block(&mut current_block, &output, sender);
					current_block = None;
					let provided_id = function_call.get("id").and_then(Value::as_str);
					let duplicate = provided_id.is_some_and(|id| {
						output
							.content
							.iter()
							.any(|block| matches!(block, ContentBlock::ToolCall(call) if call.id == id))
					});
					let tool_call_id = match provided_id {
						Some(id) if !duplicate => id.to_string(),
						_ => {
							let counter = TOOL_CALL_COUNTER.fetch_add(1, Ordering::Relaxed) + 1;
							format!(
								"{}_{}_{}",
								function_call.get("name").and_then(Value::as_str).unwrap_or_default(),
								now_ms(),
								counter
							)
						}
					};
					let arguments = function_call
						.get("args")
						.and_then(Value::as_object)
						.cloned()
						.unwrap_or_default();
					let tool_call = ToolCall {
						id: tool_call_id,
						name: function_call
							.get("name")
							.and_then(Value::as_str)
							.unwrap_or_default()
							.to_string(),
						arguments,
						thought_signature: part.get("thoughtSignature").and_then(Value::as_str).map(str::to_string),
						namespace: None,
						arguments_error: None,
					};
					output.content.push(ContentBlock::ToolCall(tool_call.clone()));
					let index = output.content.len() - 1;
					sender.push(AssistantMessageEvent::ToolcallStart {
						content_index: index,
						partial: output.clone(),
					});
					sender.push(AssistantMessageEvent::ToolcallDelta {
						content_index: index,
						delta: serde_json::to_string(&tool_call.arguments).unwrap_or_default(),
						partial: output.clone(),
					});
					sender.push(AssistantMessageEvent::ToolcallEnd {
						content_index: index,
						tool_call,
						partial: output.clone(),
					});
				}
			}
		}

		if let Some(finish_reason) = candidate
			.and_then(|candidate| candidate.get("finishReason"))
			.and_then(Value::as_str)
		{
			output.raw_stop_reason = Some(finish_reason.to_string());
			output.stop_reason = map_stop_reason(finish_reason)?;
			if output.stop_reason == StopReason::Stop
				&& output
					.content
					.iter()
					.any(|block| matches!(block, ContentBlock::ToolCall(_)))
			{
				output.stop_reason = StopReason::ToolUse;
			}
		}

		if let Some(usage) = chunk.get("usageMetadata") {
			let prompt = usage.get("promptTokenCount").and_then(Value::as_f64).unwrap_or(0.0);
			let cached = usage
				.get("cachedContentTokenCount")
				.and_then(Value::as_f64)
				.unwrap_or(0.0);
			let candidates = usage.get("candidatesTokenCount").and_then(Value::as_f64).unwrap_or(0.0);
			let thoughts = usage.get("thoughtsTokenCount").and_then(Value::as_f64).unwrap_or(0.0);
			let total = usage.get("totalTokenCount").and_then(Value::as_f64).unwrap_or(0.0);
			output.usage = Usage {
				input: prompt - cached,
				output: candidates + thoughts,
				cache_read: cached,
				cache_write: 0.0,
				reasoning: Some(thoughts),
				total_tokens: total,
				..Usage::zero()
			};
			calculate_cost(model, &mut output.usage);
		}
	}

	finish_current_block(&mut current_block, &output, sender);

	if options
		.stream
		.cancel
		.as_ref()
		.is_some_and(CancellationToken::is_cancelled)
	{
		return Err(String::from("Request was aborted"));
	}

	if output.stop_reason == StopReason::Pending {
		if let Some(error) = prompt_block_error {
			return Err(error);
		}
		let label = if received_chunk_count == 1 { "chunk" } else { "chunks" };
		return Err(format!(
			"Google Vertex stream ended without a finish reason after receiving {received_chunk_count} {label}"
		));
	}
	if matches!(output.stop_reason, StopReason::Aborted | StopReason::Error) {
		let message = match &output.raw_stop_reason {
			Some(reason) => format!("Provider stopped with: {reason}"),
			None => String::from("An unknown error occurred"),
		};
		return Err(message);
	}

	sender.push(AssistantMessageEvent::Done {
		reason: done_reason(output.stop_reason),
		message: output.clone(),
	});
	sender.end(None);
	Ok(())
}

enum CurrentBlock {
	Text(usize),
	Thinking(usize),
}

fn finish_current_block(
	current_block: &mut Option<CurrentBlock>,
	output: &AssistantMessage,
	sender: &mut AssistantMessageEventStreamSender,
) {
	match current_block.take() {
		Some(CurrentBlock::Text(index)) => {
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
		Some(CurrentBlock::Thinking(index)) => {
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

/// `streamSimple` for Google Vertex: maps a thinking level onto `thinkingBudget`/`thinkingLevel`.
pub fn stream_simple(
	model: &Model,
	context: &TranscriptContext,
	options: Option<SimpleStreamOptions>,
) -> AssistantMessageEventStream {
	let base_options = build_base_options(model, context, options.as_ref(), None);
	let tool_choice = options.as_ref().and_then(|options| {
		options.tool_choice.as_ref().map(|choice| match choice {
			crate::types::ToolChoice::Auto => String::from("auto"),
			crate::types::ToolChoice::None => String::from("none"),
		})
	});
	let Some(options) = options else {
		return stream(
			model,
			context,
			Some(GoogleVertexOptions {
				stream: base_options,
				tool_choice,
				thinking: Some(GoogleThinking {
					enabled: false,
					..GoogleThinking::default()
				}),
				..GoogleVertexOptions::default()
			}),
		);
	};
	let Some(reasoning) = options.reasoning else {
		return stream(
			model,
			context,
			Some(GoogleVertexOptions {
				stream: base_options,
				tool_choice,
				thinking: Some(GoogleThinking {
					enabled: false,
					..GoogleThinking::default()
				}),
				..GoogleVertexOptions::default()
			}),
		);
	};
	let clamped = clamp_thinking_level(model, model_thinking_level(reasoning));
	if clamped == ModelThinkingLevel::Off {
		return stream(
			model,
			context,
			Some(GoogleVertexOptions {
				stream: base_options,
				tool_choice,
				thinking: Some(GoogleThinking {
					enabled: false,
					..GoogleThinking::default()
				}),
				..GoogleVertexOptions::default()
			}),
		);
	}
	let Ok(resolved) = resolve_google_thinking_level(model, clamped) else {
		return stream(
			model,
			context,
			Some(GoogleVertexOptions {
				stream: base_options,
				tool_choice,
				thinking: Some(GoogleThinking {
					enabled: false,
					..GoogleThinking::default()
				}),
				..GoogleVertexOptions::default()
			}),
		);
	};
	if uses_google_thinking_level(model) {
		return stream(
			model,
			context,
			Some(GoogleVertexOptions {
				stream: base_options,
				tool_choice,
				thinking: Some(GoogleThinking {
					enabled: true,
					level: Some(to_google_thinking_level(resolved).to_string()),
					budget_tokens: None,
				}),
				..GoogleVertexOptions::default()
			}),
		);
	}
	stream(
		model,
		context,
		Some(GoogleVertexOptions {
			stream: base_options,
			tool_choice,
			thinking: Some(GoogleThinking {
				enabled: true,
				level: None,
				budget_tokens: Some(get_google_budget(model, resolved, options.thinking_budgets.as_ref())),
			}),
			..GoogleVertexOptions::default()
		}),
	)
}
