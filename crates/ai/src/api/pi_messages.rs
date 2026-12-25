//! Port of `packages/ai/src/api/pi-messages.ts`.
//!
//! Streams pi's own message protocol: `POST {model, context, options}` to `<baseUrl>/messages`, an
//! SSE stream of serialized assistant-message events plus a terminal `done`/`error` event.

#![allow(
	clippy::collapsible_if,
	clippy::type_complexity,
	clippy::large_enum_variant,
	clippy::manual_map,
	clippy::unnecessary_filter_map
)]

use std::collections::BTreeMap;
use std::collections::HashMap;

use serde_json::{Map, Value, json};
use tokio_util::sync::CancellationToken;

use crate::model_schema::{CacheRetention, ModelThinkingLevel, ThinkingLevel};
use crate::types::{
	AssistantMessage, AssistantMessageEvent, ContentBlock, ErrorReason, Model, SimpleStreamOptions, StopReason,
	StreamOptions, TextContent, ThinkingContent, ToolCall, TranscriptContext, Usage,
};
use crate::utils::diagnostics::{append_assistant_message_diagnostic, create_assistant_message_diagnostic, now_ms};
use crate::utils::event_stream::{
	AssistantMessageEventStream, AssistantMessageEventStreamSender, create_assistant_message_event_stream,
};
use crate::utils::identity::get_identity_headers;
use crate::utils::provider_env::get_provider_env_value;
use crate::utils::sse::SseDecoder;
use crate::utils::streaming_json::ToolCallArgumentsStream;
use crate::utils::text::owned_slice;

const MAX_DIAGNOSTIC_STRING: usize = 8192;

#[derive(Clone, Debug, Default)]
pub struct PiMessagesOptions {
	pub stream: StreamOptions,
	pub reasoning: Option<ThinkingLevel>,
	pub tool_choice: Option<Value>,
	pub debug: bool,
}

/// A pi-messages backend returned a non-2xx response.
#[derive(Debug, Clone)]
pub struct PiMessagesResponseError {
	pub message: String,
	pub code: Option<String>,
	pub diagnostic_details: crate::types::JsonObject,
}

impl std::fmt::Display for PiMessagesResponseError {
	fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
		formatter.write_str(&self.message)
	}
}

impl std::error::Error for PiMessagesResponseError {}

fn truncate_diagnostic_string(value: &str) -> String {
	if value.chars().count() > MAX_DIAGNOSTIC_STRING {
		format!("{}…", owned_slice(value, 0, MAX_DIAGNOSTIC_STRING))
	} else {
		value.to_string()
	}
}

fn parse_error_body(body: &str) -> Option<Value> {
	let parsed: Value = serde_json::from_str(body).ok()?;
	let error = parsed.get("error")?;
	if error.is_object() { Some(parsed) } else { None }
}

fn create_response_error(
	model: &Model,
	url: &str,
	status: u16,
	status_text: &str,
	body: &str,
) -> PiMessagesResponseError {
	let error_body = parse_error_body(body);
	let error = error_body.as_ref().and_then(|body| body.get("error"));
	let message = error
		.and_then(|error| error.get("message"))
		.and_then(Value::as_str)
		.map(str::to_string);
	let code = error
		.and_then(|error| error.get("code"))
		.and_then(Value::as_str)
		.map(str::to_string);
	let suffix = message.unwrap_or_else(|| body.to_string());
	let code_suffix = match &code {
		Some(code) => format!(" ({code})"),
		None => String::new(),
	};
	let mut details = Map::new();
	details.insert(String::from("version"), json!(1));
	details.insert(String::from("provider"), json!(model.provider));
	details.insert(String::from("model"), json!(model.id));
	details.insert(String::from("url"), json!(url));
	details.insert(String::from("status"), json!(status));
	details.insert(String::from("statusText"), json!(status_text));
	if let Some(error) = error {
		details.insert(String::from("error"), error.clone());
	}
	if error_body.is_none() {
		details.insert(String::from("body"), json!(truncate_diagnostic_string(body)));
	}
	details.insert(String::from("timestampMs"), json!(now_ms()));
	PiMessagesResponseError {
		message: format!("{status} {status_text}: {suffix}{code_suffix}"),
		code,
		diagnostic_details: details,
	}
}

fn append_rewrite_diagnostic(message: &mut AssistantMessage, rewrite: Option<&Value>) {
	let Some(rewrite) = rewrite else { return };
	let mut details = Map::new();
	for key in [
		"policyId",
		"policyVersion",
		"changed",
		"tokenCountChange",
		"messageCountChange",
		"systemPromptChanged",
	] {
		if let Some(value) = rewrite.get(key) {
			details.insert(key.to_string(), value.clone());
		}
	}
	append_assistant_message_diagnostic(
		message,
		crate::types::AssistantMessageDiagnostic {
			diagnostic_type: String::from("pi_messages_rewrite"),
			timestamp: now_ms(),
			error: None,
			details: Some(details),
		},
	);
}

fn resolve_cache_retention(
	cache_retention: Option<CacheRetention>,
	env: Option<&BTreeMap<String, String>>,
) -> Option<CacheRetention> {
	if let Some(retention) = cache_retention {
		return Some(retention);
	}
	if get_provider_env_value("RUSTY_CACHE_RETENTION", env).as_deref() == Some("long") {
		return Some(CacheRetention::Long);
	}
	None
}

fn usage_value(value: Option<&Value>) -> Usage {
	match value {
		Some(value) => serde_json::from_value(value.clone()).unwrap_or_else(|_| Usage::zero()),
		None => Usage::zero(),
	}
}

fn stop_reason_from(value: &Value) -> StopReason {
	match value.as_str() {
		Some("stop") => StopReason::Stop,
		Some("length") => StopReason::Length,
		Some("toolUse") => StopReason::ToolUse,
		Some("aborted") => StopReason::Aborted,
		Some("error") => StopReason::Error,
		Some("deferred") => StopReason::Deferred,
		_ => StopReason::Pending,
	}
}

struct PiMessagesConverter {
	partial: AssistantMessage,
	tool_arguments: HashMap<usize, ToolCallArgumentsStream>,
}

impl PiMessagesConverter {
	fn new(model: &Model) -> Self {
		Self {
			partial: AssistantMessage {
				api: model.api.clone(),
				provider: model.provider.clone(),
				model: model.id.clone(),
				usage: Usage::zero(),
				stop_reason: StopReason::Pending,
				timestamp: now_ms(),
				..AssistantMessage::default()
			},
			tool_arguments: HashMap::new(),
		}
	}

	/// Converts one wire event; `None` means the reference produces nothing for callers.
	fn convert(&mut self, event: &Value) -> Result<Option<AssistantMessageEvent>, String> {
		let event_type = event.get("type").and_then(Value::as_str).unwrap_or_default();
		if event.get("contentIndex").is_some() {
			let index = event.get("contentIndex").cloned().unwrap_or(Value::Null);
			let limit = if event_type.ends_with("_start") {
				self.partial.content.len()
			} else {
				self.partial.content.len().saturating_sub(1)
			};
			let valid = index.as_u64().map(|index| index as usize <= limit).unwrap_or(false)
				&& index.as_f64() == index.as_u64().map(|value| value as f64)
				&& index.as_f64().is_some_and(|value| value >= 0.0);
			if !valid {
				return Err(format!(
					"Invalid contentIndex {} in pi-messages {event_type} event",
					serde_json::to_string(&index).unwrap_or_else(|_| index.to_string())
				));
			}
		}
		let content_index = event.get("contentIndex").and_then(Value::as_u64).unwrap_or(0) as usize;
		match event_type {
			"done" => {
				self.partial.stop_reason = stop_reason_from(event.get("reason").unwrap_or(&Value::Null));
				self.partial.usage = usage_value(event.get("usage"));
				self.partial.response_id = event.get("responseId").and_then(Value::as_str).map(str::to_string);
				if let Some(model) = event.get("responseModel").and_then(Value::as_str) {
					self.partial.response_model = Some(model.to_string());
				}
				if let Some(level) = event.get("providerThinkingLevel").and_then(Value::as_str) {
					self.partial.provider_thinking_level = Some(level.to_string());
				}
				append_rewrite_diagnostic(&mut self.partial, event.get("rewrite"));
				let reason = match self.partial.stop_reason {
					StopReason::Length => crate::types::DoneReason::Length,
					StopReason::ToolUse => crate::types::DoneReason::ToolUse,
					StopReason::Deferred => crate::types::DoneReason::Deferred,
					_ => crate::types::DoneReason::Stop,
				};
				Ok(Some(AssistantMessageEvent::Done {
					reason,
					message: self.partial.clone(),
				}))
			}
			"error" => {
				self.partial.stop_reason = stop_reason_from(event.get("reason").unwrap_or(&Value::Null));
				self.partial.usage = usage_value(event.get("usage"));
				self.partial.error_message = event.get("errorMessage").and_then(Value::as_str).map(str::to_string);
				self.partial.response_id = event.get("responseId").and_then(Value::as_str).map(str::to_string);
				if let Some(model) = event.get("responseModel").and_then(Value::as_str) {
					self.partial.response_model = Some(model.to_string());
				}
				if let Some(level) = event.get("providerThinkingLevel").and_then(Value::as_str) {
					self.partial.provider_thinking_level = Some(level.to_string());
				}
				append_rewrite_diagnostic(&mut self.partial, event.get("rewrite"));
				let reason = if self.partial.stop_reason == StopReason::Aborted {
					ErrorReason::Aborted
				} else {
					ErrorReason::Error
				};
				Ok(Some(AssistantMessageEvent::Error {
					reason,
					error: self.partial.clone(),
				}))
			}
			"start" => Ok(Some(AssistantMessageEvent::Start {
				partial: self.partial.clone(),
			})),
			"text_start" => {
				self.partial.content.insert(
					content_index,
					ContentBlock::Text(TextContent {
						text: String::new(),
						text_signature: None,
					}),
				);
				Ok(Some(AssistantMessageEvent::TextStart {
					content_index,
					partial: self.partial.clone(),
				}))
			}
			"text_delta" => {
				let delta = event.get("delta").and_then(Value::as_str).unwrap_or_default();
				if let Some(ContentBlock::Text(block)) = self.partial.content.get_mut(content_index) {
					block.text.push_str(delta);
				}
				Ok(Some(AssistantMessageEvent::TextDelta {
					content_index,
					delta: delta.to_string(),
					partial: self.partial.clone(),
				}))
			}
			"text_end" => {
				let content = event.get("content").and_then(Value::as_str).unwrap_or_default();
				if let Some(ContentBlock::Text(block)) = self.partial.content.get_mut(content_index) {
					block.text = content.to_string();
					block.text_signature = event
						.get("contentSignature")
						.and_then(Value::as_str)
						.map(str::to_string);
				}
				Ok(Some(AssistantMessageEvent::TextEnd {
					content_index,
					content: content.to_string(),
					partial: self.partial.clone(),
				}))
			}
			"thinking_start" => {
				self.partial.content.insert(
					content_index,
					ContentBlock::Thinking(ThinkingContent {
						thinking: String::new(),
						thinking_signature: None,
						redacted: None,
					}),
				);
				Ok(Some(AssistantMessageEvent::ThinkingStart {
					content_index,
					partial: self.partial.clone(),
				}))
			}
			"thinking_delta" => {
				let delta = event.get("delta").and_then(Value::as_str).unwrap_or_default();
				if let Some(ContentBlock::Thinking(block)) = self.partial.content.get_mut(content_index) {
					block.thinking.push_str(delta);
				}
				Ok(Some(AssistantMessageEvent::ThinkingDelta {
					content_index,
					delta: delta.to_string(),
					partial: self.partial.clone(),
				}))
			}
			"thinking_end" => {
				let content = event.get("content").and_then(Value::as_str).unwrap_or_default();
				if let Some(ContentBlock::Thinking(block)) = self.partial.content.get_mut(content_index) {
					block.thinking = content.to_string();
					block.thinking_signature = event
						.get("contentSignature")
						.and_then(Value::as_str)
						.map(str::to_string);
					block.redacted = event.get("redacted").and_then(Value::as_bool);
				}
				Ok(Some(AssistantMessageEvent::ThinkingEnd {
					content_index,
					content: content.to_string(),
					partial: self.partial.clone(),
				}))
			}
			"toolcall_start" => {
				self.partial.content.insert(
					content_index,
					ContentBlock::ToolCall(ToolCall {
						id: event.get("id").and_then(Value::as_str).unwrap_or_default().to_string(),
						name: event
							.get("toolName")
							.and_then(Value::as_str)
							.unwrap_or_default()
							.to_string(),
						arguments: Map::new(),
						thought_signature: None,
						namespace: None,
						arguments_error: None,
					}),
				);
				self.tool_arguments
					.insert(content_index, ToolCallArgumentsStream::default());
				Ok(Some(AssistantMessageEvent::ToolcallStart {
					content_index,
					partial: self.partial.clone(),
				}))
			}
			"toolcall_delta" => {
				let delta = event.get("delta").and_then(Value::as_str).unwrap_or_default();
				if let Some(stream) = self.tool_arguments.get_mut(&content_index) {
					let arguments = stream.append(delta);
					if let Some(ContentBlock::ToolCall(block)) = self.partial.content.get_mut(content_index) {
						block.arguments = arguments;
					}
				}
				Ok(Some(AssistantMessageEvent::ToolcallDelta {
					content_index,
					delta: delta.to_string(),
					partial: self.partial.clone(),
				}))
			}
			"toolcall_end" => {
				let wire = event.get("toolCall").cloned().unwrap_or(Value::Null);
				if let Some(ContentBlock::ToolCall(block)) = self.partial.content.get_mut(content_index) {
					if let Some(id) = wire.get("id").and_then(Value::as_str) {
						block.id = id.to_string();
					}
					if let Some(name) = wire.get("name").and_then(Value::as_str) {
						block.name = name.to_string();
					}
					if let Some(arguments) = wire.get("arguments").and_then(Value::as_object) {
						block.arguments = arguments.clone();
					}
					if let Some(signature) = wire.get("thoughtSignature").and_then(Value::as_str) {
						block.thought_signature = Some(signature.to_string());
					}
				}
				self.tool_arguments.remove(&content_index);
				let tool_call = match self.partial.content.get(content_index) {
					Some(ContentBlock::ToolCall(block)) => block.clone(),
					_ => ToolCall::default(),
				};
				Ok(Some(AssistantMessageEvent::ToolcallEnd {
					content_index,
					tool_call,
					partial: self.partial.clone(),
				}))
			}
			_ => Ok(None),
		}
	}
}

fn create_error_event(
	model: &Model,
	message: &str,
	error: Option<&PiMessagesResponseError>,
	aborted: bool,
) -> AssistantMessageEvent {
	let reason = if aborted {
		ErrorReason::Aborted
	} else {
		ErrorReason::Error
	};
	let mut assistant_message = AssistantMessage {
		api: model.api.clone(),
		provider: model.provider.clone(),
		model: model.id.clone(),
		usage: Usage::zero(),
		stop_reason: if aborted {
			StopReason::Aborted
		} else {
			StopReason::Error
		},
		timestamp: now_ms(),
		..AssistantMessage::default()
	};
	assistant_message.error_message = Some(message.to_string());
	if !aborted {
		if let Some(error) = error {
			append_assistant_message_diagnostic(
				&mut assistant_message,
				create_assistant_message_diagnostic(
					"pi_messages_response_failure",
					error,
					Some(error.diagnostic_details.clone()),
				),
			);
		}
	}
	AssistantMessageEvent::Error {
		reason,
		error: assistant_message,
	}
}

fn build_request_headers(model: &Model, api_key: &str, options: &PiMessagesOptions) -> BTreeMap<String, String> {
	let mut headers: BTreeMap<String, String> = BTreeMap::new();
	for (name, value) in get_identity_headers(&model.provider, &model.base_url, options.stream.identity.as_ref()) {
		if let Some(value) = value {
			headers.insert(name, value);
		}
	}
	headers.insert(String::from("authorization"), format!("Bearer {api_key}"));
	headers.insert(String::from("accept"), String::from("text/event-stream"));
	headers.insert(String::from("content-type"), String::from("application/json"));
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
	headers
}

pub fn stream(
	model: &Model,
	context: &TranscriptContext,
	options: Option<PiMessagesOptions>,
) -> AssistantMessageEventStream {
	let (mut sender, stream) = create_assistant_message_event_stream();
	let model = model.clone();
	let context = context.clone();
	let options = options.unwrap_or_default();
	tokio::spawn(async move {
		let mut converter = PiMessagesConverter::new(&model);
		let result = run_stream(&model, &context, &options, &mut converter, &mut sender).await;
		if let Err((message, error)) = result {
			let aborted = options
				.stream
				.cancel
				.as_ref()
				.is_some_and(CancellationToken::is_cancelled);
			let event = create_error_event(&model, &message, error.as_ref(), aborted);
			sender.push(event);
			sender.end(None);
		}
	});
	stream
}

type RunError = (String, Option<PiMessagesResponseError>);

#[allow(clippy::result_large_err)]
async fn run_stream(
	model: &Model,
	context: &TranscriptContext,
	options: &PiMessagesOptions,
	converter: &mut PiMessagesConverter,
	sender: &mut AssistantMessageEventStreamSender,
) -> Result<(), RunError> {
	let api_key = options
		.stream
		.api_key
		.clone()
		.filter(|key| !key.is_empty())
		.ok_or_else(|| (format!("No API key provided for provider \"{}\"", model.provider), None))?;
	let mut url = format!("{}/messages", model.base_url.trim_end_matches('/'));
	if options.debug {
		url.push_str("?debug=1");
	}

	let mut request_options = Map::new();
	if let Some(temperature) = options.stream.temperature {
		request_options.insert(String::from("temperature"), json!(temperature));
	}
	if let Some(max_tokens) = options.stream.max_tokens {
		request_options.insert(String::from("maxTokens"), json!(max_tokens));
	}
	if let Some(reasoning) = options.reasoning {
		request_options.insert(String::from("reasoning"), json!(reasoning));
	}
	if let Some(retention) = resolve_cache_retention(options.stream.cache_retention, options.stream.env.as_ref()) {
		request_options.insert(String::from("cacheRetention"), json!(retention));
	}
	if let Some(session_id) = &options.stream.session_id {
		request_options.insert(String::from("sessionId"), json!(session_id));
	}
	if let Some(tool_choice) = &options.tool_choice {
		request_options.insert(String::from("toolChoice"), tool_choice.clone());
	}
	let payload = json!({
		"model": model.id,
		"context": { "messages": context.messages },
		"options": Value::Object(request_options),
	});
	let payload = options
		.stream
		.transform_payload(model, payload)
		.await
		.map_err(|error| (error, None))?;
	let body = serde_json::to_string(&payload).map_err(|error| (error.to_string(), None))?;
	let headers = build_request_headers(model, &api_key, options);

	let client = reqwest::Client::builder()
		.build()
		.map_err(|error| (error.to_string(), None))?;
	let mut request = client
		.post(&url)
		.body(body)
		.header("content-type", "application/json")
		.header("accept", "text/event-stream");
	for (name, value) in &headers {
		request = request.header(name, value);
	}
	let response: crate::api::http::HttpResponse = if let Some(fetch) = &options.stream.fetch {
		crate::api::http::fetch_request_with(request, fetch)
			.await
			.map_err(|error| (error.message, None))?
	} else {
		match &options.stream.cancel {
			Some(cancel) => tokio::select! {
				result = request.send() => result
					.map(crate::api::http::HttpResponse::Reqwest)
					.map_err(|error| (error.to_string(), None))?,
				_ = cancel.cancelled() => return Err((String::from("Request was aborted"), None)),
			},
			None => request
				.send()
				.await
				.map(crate::api::http::HttpResponse::Reqwest)
				.map_err(|error| (error.to_string(), None))?,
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
		.await
		.map_err(|error| (error, None))?;

	let status = response.status();
	if !status.is_success() {
		let status_text = status.canonical_reason().unwrap_or_default().to_string();
		let body = response.text().await.unwrap_or_default();
		let error = create_response_error(model, &url, status.as_u16(), &status_text, &body);
		return Err((error.message.clone(), Some(error)));
	}

	let mut decoder = SseDecoder::new();
	{
		use futures::StreamExt;
		let mut byte_stream = response.bytes_stream();
		loop {
			let next = match &options.stream.cancel {
				Some(cancel) => tokio::select! {
					next = byte_stream.next() => next,
					_ = cancel.cancelled() => return Err((String::from("Request was aborted"), None)),
				},
				None => byte_stream.next().await,
			};
			let Some(chunk) = next else { break };
			let chunk = chunk.map_err(|error| (error.to_string(), None))?;
			for event in decoder.push(&chunk) {
				if let Ok(value) = serde_json::from_str::<Value>(event.data.trim()) {
					options
						.stream
						.notify_provider_stream_event_ref(model, &value)
						.await
						.map_err(|error| (error, None))?;
				}
				if handle_event(converter, sender, &event.data)? {
					return Ok(());
				}
			}
		}
		for event in decoder.end() {
			if let Ok(value) = serde_json::from_str::<Value>(event.data.trim()) {
				options
					.stream
					.notify_provider_stream_event_ref(model, &value)
					.await
					.map_err(|error| (error, None))?;
			}
			if handle_event(converter, sender, &event.data)? {
				return Ok(());
			}
		}
	}

	Err((
		format!("{} stream ended without a terminal event", model.provider),
		None,
	))
}

#[allow(clippy::result_large_err)]
fn handle_event(
	converter: &mut PiMessagesConverter,
	sender: &mut AssistantMessageEventStreamSender,
	data: &str,
) -> Result<bool, RunError> {
	let text = data.trim();
	if text.is_empty() || text == "[DONE]" {
		return Ok(false);
	}
	let event: Value = serde_json::from_str(text).map_err(|error| (error.to_string(), None))?;
	let Some(mapped) = converter.convert(&event).map_err(|error| (error, None))? else {
		return Ok(false);
	};
	let terminal = matches!(
		mapped,
		AssistantMessageEvent::Done { .. } | AssistantMessageEvent::Error { .. }
	);
	sender.push(mapped);
	Ok(terminal)
}

/// `streamSimple` for pi-messages.
pub fn stream_simple(
	model: &Model,
	context: &TranscriptContext,
	options: Option<SimpleStreamOptions>,
) -> AssistantMessageEventStream {
	let options = options.unwrap_or_default();
	let tool_choice = options.tool_choice.map(|choice| match choice {
		crate::types::ToolChoice::Auto => json!("auto"),
		crate::types::ToolChoice::None => json!("none"),
	});
	stream(
		model,
		context,
		Some(PiMessagesOptions {
			stream: options.stream,
			reasoning: options.reasoning,
			tool_choice,
			debug: false,
		}),
	)
}

impl From<ThinkingLevel> for ModelThinkingLevel {
	fn from(level: ThinkingLevel) -> Self {
		crate::api::google_shared::model_thinking_level(level)
	}
}
