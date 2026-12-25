//! Port of `packages/ai/src/api/openai-codex-responses.ts`.
//!
//! The reference prefers the Responses WebSocket transport and falls back to SSE on transport
//! failures. This port implements both, without the cross-request socket cache/continuation state
//! (each request opens a fresh socket; the SSE fallback is identical).

#![allow(
	clippy::collapsible_if,
	clippy::type_complexity,
	clippy::large_enum_variant,
	clippy::manual_map,
	clippy::unnecessary_filter_map
)]

use std::collections::{BTreeMap, HashMap, HashSet};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex as StdMutex, OnceLock};
use std::time::Duration;

use base64::Engine;
use serde_json::{Map, Value, json};
use tokio::net::TcpStream;
use tokio::sync::Mutex as AsyncMutex;
use tokio_tungstenite::tungstenite::Message as WebSocketMessage;
use tokio_tungstenite::{MaybeTlsStream, WebSocketStream};
use tokio_util::sync::CancellationToken;

use crate::api::constrained_sampling::create_grammar_tool_input_properties;
use crate::api::openai_prompt_cache::clamp_open_ai_prompt_cache_key;
use crate::api::openai_responses_shared::{
	ResponsesPromptOptions, ResponsesStreamOptions, prepare_responses_prompt, process_responses_stream,
};
use crate::api::simple_options::build_base_options;
use crate::model_schema::{CacheRetention, ModelThinkingLevel};
use crate::models::clamp_thinking_level;
use crate::types::{
	AssistantMessage, AssistantMessageEvent, ErrorReason, Message, Model, ProviderHeaders, SimpleStreamOptions,
	StopReason, StreamOptions, TranscriptContext, Usage,
};
use crate::utils::diagnostics::{
	append_assistant_message_diagnostic, create_assistant_message_diagnostic, format_thrown_value, now_ms,
};
use crate::utils::error_body::{format_provider_error, normalize_provider_error};
use crate::utils::event_stream::{
	AssistantMessageEventStream, AssistantMessageEventStreamSender, create_assistant_message_event_stream,
};
use crate::utils::identity::get_identity_headers;
use crate::utils::sse::SseDecoder;
use crate::utils::transcript::{get_declared_tools, resolve_transcript};
use crate::utils::uuid::uuidv7;

const DEFAULT_CODEX_BASE_URL: &str = "https://chatgpt.com/backend-api";
const JWT_CLAIM_PATH: &str = "https://api.openai.com/auth";
const DEFAULT_MAX_RETRIES: u32 = 0;
const BASE_DELAY_MS: f64 = 1000.0;
const DEFAULT_MAX_RETRY_DELAY_MS: f64 = 60_000.0;
const DEFAULT_WEBSOCKET_CONNECT_TIMEOUT_MS: u64 = 15_000;
const CODEX_TOOL_CALL_PROVIDERS: [&str; 3] = ["openai", "openai-codex", "opencode"];
const WEBSOCKET_CONNECTION_LIMIT_REACHED_CODE: &str = "websocket_connection_limit_reached";
const PREVIOUS_RESPONSE_NOT_FOUND_CODE: &str = "previous_response_not_found";
const MIN_OUTPUT_TOKENS: f64 = 16.0;
const CODEX_RESPONSE_STATUSES: [&str; 6] = [
	"completed",
	"incomplete",
	"failed",
	"cancelled",
	"queued",
	"in_progress",
];

#[derive(Clone, Debug, Default)]
pub struct OpenAICodexResponsesOptions {
	pub stream: StreamOptions,
	pub reasoning_effort: Option<String>,
	pub reasoning_summary: Option<String>,
	pub service_tier: Option<String>,
	pub text_verbosity: Option<String>,
	pub tool_choice: Option<String>,
}

#[derive(Debug, Clone)]
enum CodexError {
	Api { message: String, code: Option<String> },
	Protocol(String),
	Transport(String),
}

impl std::fmt::Display for CodexError {
	fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
		formatter.write_str(match self {
			CodexError::Api { message, .. } => message,
			CodexError::Protocol(message) => message,
			CodexError::Transport(message) => message,
		})
	}
}

impl std::error::Error for CodexError {}

impl CodexError {
	fn message(&self) -> String {
		self.to_string()
	}

	fn is_non_transport(&self) -> bool {
		matches!(self, CodexError::Api { .. } | CodexError::Protocol(_))
	}

	fn code(&self) -> Option<&str> {
		match self {
			CodexError::Api { code, .. } => code.as_deref(),
			_ => None,
		}
	}
}

fn is_terminal_rate_limit_error(error_text: &str) -> bool {
	let lower = error_text.to_lowercase();
	[
		"gousagelimiterror",
		"freeusagelimiterror",
		"monthly usage limit reached",
		"available balance",
		"insufficient_quota",
		"out of budget",
		"quota exceeded",
		"billing",
	]
	.iter()
	.any(|pattern| lower.contains(pattern))
}

fn is_retryable_error(status: u16, error_text: &str) -> bool {
	if status == 429 && is_terminal_rate_limit_error(error_text) {
		return false;
	}
	if matches!(status, 429 | 500 | 502 | 503 | 504) {
		return true;
	}
	let lower = error_text.to_lowercase();
	[
		"rate limit",
		"rate_limit",
		"overloaded",
		"service unavailable",
		"connection refused",
	]
	.iter()
	.any(|pattern| lower.contains(pattern))
		|| lower.contains("upstream connect")
}

fn get_retry_after_delay_ms(headers: &BTreeMap<String, String>) -> Option<f64> {
	let header = |name: &str| {
		headers
			.iter()
			.find(|(key, _)| key.eq_ignore_ascii_case(name))
			.map(|(_, value)| value.as_str())
	};
	if let Some(value) = header("retry-after-ms") {
		if let Ok(millis) = value.parse::<f64>() {
			if millis.is_finite() {
				return Some(millis.max(0.0));
			}
		}
	}
	let value = header("retry-after")?;
	if let Ok(seconds) = value.parse::<f64>() {
		if seconds.is_finite() {
			return Some((seconds * 1000.0).max(0.0));
		}
	}
	http_retry_after_date_ms(value).map(|millis| (millis - now_ms() as f64).max(0.0))
}

fn http_retry_after_date_ms(value: &str) -> Option<f64> {
	let trimmed = value.trim();
	let comma = trimmed.find(',')?;
	let rest = trimmed[comma + 1..].trim();
	let mut parts = rest.split_whitespace();
	let day: i64 = parts.next()?.parse().ok()?;
	let month = match parts.next()? {
		"Jan" => 1,
		"Feb" => 2,
		"Mar" => 3,
		"Apr" => 4,
		"May" => 5,
		"Jun" => 6,
		"Jul" => 7,
		"Aug" => 8,
		"Sep" => 9,
		"Oct" => 10,
		"Nov" => 11,
		"Dec" => 12,
		_ => return None,
	};
	let year: i64 = parts.next()?.parse().ok()?;
	let mut clock = parts.next()?.split(':');
	let hour: i64 = clock.next()?.parse().ok()?;
	let minute: i64 = clock.next()?.parse().ok()?;
	let second: i64 = clock.next()?.parse().ok()?;
	Some((days_from_civil(year, month, day) * 86_400 + hour * 3600 + minute * 60 + second) as f64 * 1000.0)
}

fn days_from_civil(year: i64, month: i64, day: i64) -> i64 {
	let year = if month <= 2 { year - 1 } else { year };
	let era = if year >= 0 { year } else { year - 399 } / 400;
	let yoe = year - era * 400;
	let doy = (153 * (if month > 2 { month - 3 } else { month + 9 }) + 2) / 5 + day - 1;
	let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
	era * 146097 + doe - 719468
}

fn validate_retry_delay_ms(delay_ms: f64, options: &OpenAICodexResponsesOptions) -> Result<f64, CodexError> {
	let max = options
		.stream
		.max_retry_delay_ms
		.map(|value| value as f64)
		.unwrap_or(DEFAULT_MAX_RETRY_DELAY_MS);
	if max > 0.0 && delay_ms > max {
		return Err(CodexError::Transport(format!(
			"Server requested {}s retry delay (max: {}s). Request was aborted",
			(delay_ms / 1000.0).ceil(),
			(max / 1000.0).ceil()
		)));
	}
	Ok(delay_ms)
}

async fn sleep(ms: f64, cancel: Option<&CancellationToken>) -> Result<(), CodexError> {
	let duration = Duration::from_millis(ms.max(0.0) as u64);
	match cancel {
		Some(cancel) => tokio::select! {
			_ = tokio::time::sleep(duration) => Ok(()),
			_ = cancel.cancelled() => Err(CodexError::Transport(String::from("Request was aborted"))),
		},
		None => {
			tokio::time::sleep(duration).await;
			Ok(())
		}
	}
}

fn normalize_timeout_ms(value: Option<u64>) -> Option<u64> {
	value.filter(|value| *value > 0)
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

fn resolve_reasoning_effort(model: &Model, reasoning_effort: &str) -> Option<String> {
	if reasoning_effort == "none" {
		return match model
			.thinking_level_map
			.as_ref()
			.and_then(|map| map.get(ModelThinkingLevel::Off))
		{
			None => Some(String::from("none")),
			Some(None) => None,
			Some(Some(value)) => Some(value.to_string()),
		};
	}
	let mapped = crate::api::google_shared::model_thinking_level(match reasoning_effort {
		"minimal" => crate::model_schema::ThinkingLevel::Minimal,
		"low" => crate::model_schema::ThinkingLevel::Low,
		"medium" => crate::model_schema::ThinkingLevel::Medium,
		"high" => crate::model_schema::ThinkingLevel::High,
		"xhigh" => crate::model_schema::ThinkingLevel::Xhigh,
		"max" => crate::model_schema::ThinkingLevel::Max,
		_ => return Some(reasoning_effort.to_string()),
	});
	match model.thinking_level_map.as_ref().and_then(|map| map.get(mapped)) {
		Some(None) => None,
		Some(Some(value)) => Some(value.to_string()),
		None => Some(reasoning_effort.to_string()),
	}
}

fn get_configuration_update_effort(model: &Model, options: &OpenAICodexResponsesOptions) -> Option<String> {
	if model
		.compat
		.as_ref()
		.and_then(|compat| compat.supports_mid_convo_effort)
		!= Some(true)
	{
		return None;
	}
	options
		.reasoning_effort
		.as_deref()
		.and_then(|effort| resolve_reasoning_effort(model, effort))
}

/// Build the Codex Responses request body.
pub fn build_request_body(
	model: &Model,
	context: &TranscriptContext,
	options: &OpenAICodexResponsesOptions,
	cache_session_id: Option<&str>,
	grammar_tool_input_properties: BTreeMap<String, String>,
	configuration_update_effort: Option<&str>,
) -> Value {
	let compat = model.compat.as_ref();
	let prompt = prepare_responses_prompt(
		model,
		context,
		&CODEX_TOOL_CALL_PROVIDERS,
		&ResponsesPromptOptions {
			grammar_tool_input_properties,
			supports_mid_convo_system_messages: compat
				.and_then(|compat| compat.supports_mid_convo_system_messages)
				.unwrap_or(false),
			supports_additional_tools: compat
				.and_then(|compat| compat.supports_additional_tools)
				.unwrap_or(false),
			supports_tool_search: compat.and_then(|compat| compat.supports_tool_search).unwrap_or(false),
			supports_strict_mode: compat.and_then(|compat| compat.supports_strict_mode).unwrap_or(true),
			supports_open_ai_grammar_tools: compat
				.and_then(|compat| compat.supports_open_ai_grammar_tools)
				.unwrap_or(false),
			configuration_update_effort: configuration_update_effort.map(str::to_string),
		},
	);
	let mut body = Map::new();
	body.insert(String::from("model"), json!(model.id));
	body.insert(String::from("store"), json!(false));
	body.insert(String::from("stream"), json!(true));
	body.insert(String::from("input"), Value::Array(prompt.input));
	body.insert(
		String::from("text"),
		json!({ "verbosity": options.text_verbosity.clone().unwrap_or_else(|| String::from("low")) }),
	);
	body.insert(String::from("include"), json!(["reasoning.encrypted_content"]));
	if let Some(cache_session_id) = cache_session_id {
		body.insert(String::from("prompt_cache_key"), json!(cache_session_id));
	}
	body.insert(
		String::from("tool_choice"),
		json!(options.tool_choice.clone().unwrap_or_else(|| String::from("auto"))),
	);
	body.insert(String::from("parallel_tool_calls"), json!(true));
	if let Some(max_tokens) = options.stream.max_tokens {
		let supports = compat
			.and_then(|compat| compat.supports_max_output_tokens)
			.unwrap_or(true);
		if supports {
			body.insert(
				String::from("max_output_tokens"),
				json!(max_tokens.max(MIN_OUTPUT_TOKENS) as i64),
			);
		}
	}
	if let Some(temperature) = options.stream.temperature {
		body.insert(String::from("temperature"), json!(temperature));
	}
	if let Some(service_tier) = &options.service_tier {
		body.insert(String::from("service_tier"), json!(service_tier));
	}
	if !prompt.request_tools.is_empty() {
		body.insert(String::from("tools"), Value::Array(prompt.request_tools));
	}
	if let Some(effort_name) = &options.reasoning_effort {
		let effort = resolve_reasoning_effort(model, effort_name);
		if let Some(effort) = effort {
			body.insert(
				String::from("reasoning"),
				json!({
					"effort": effort,
					"summary": options.reasoning_summary.clone().unwrap_or_else(|| String::from("auto")),
				}),
			);
		}
	} else if model.reasoning
		&& model
			.thinking_level_map
			.as_ref()
			.and_then(|map| map.get(ModelThinkingLevel::Off))
			.is_some_and(|value| value.is_some())
	{
		let effort = model
			.thinking_level_map
			.as_ref()
			.and_then(|map| map.get(ModelThinkingLevel::Off))
			.flatten()
			.unwrap_or("none")
			.to_string();
		body.insert(String::from("reasoning"), json!({ "effort": effort }));
	}
	Value::Object(body)
}

fn resolve_codex_url(base_url: &str) -> String {
	let raw = if base_url.trim().is_empty() {
		DEFAULT_CODEX_BASE_URL
	} else {
		base_url
	};
	let normalized = raw.trim_end_matches('/');
	if normalized.ends_with("/codex/responses") {
		normalized.to_string()
	} else if normalized.ends_with("/codex") {
		format!("{normalized}/responses")
	} else {
		format!("{normalized}/codex/responses")
	}
}

fn resolve_codex_websocket_url(base_url: &str) -> String {
	let http = resolve_codex_url(base_url);
	if let Some(rest) = http.strip_prefix("https://") {
		format!("wss://{rest}")
	} else if let Some(rest) = http.strip_prefix("http://") {
		format!("ws://{rest}")
	} else {
		http
	}
}

fn extract_account_id(token: &str) -> Result<String, String> {
	let parts: Vec<&str> = token.split('.').collect();
	if parts.len() != 3 {
		return Err(String::from("Failed to extract accountId from token"));
	}
	let decoded = base64::engine::general_purpose::URL_SAFE_NO_PAD
		.decode(parts[1])
		.map_err(|_| String::from("Failed to extract accountId from token"))?;
	let payload: Value =
		serde_json::from_slice(&decoded).map_err(|_| String::from("Failed to extract accountId from token"))?;
	payload
		.get(JWT_CLAIM_PATH)
		.and_then(|auth| auth.get("chatgpt_account_id"))
		.and_then(Value::as_str)
		.filter(|value| !value.is_empty())
		.map(str::to_string)
		.ok_or_else(|| String::from("Failed to extract accountId from token"))
}

fn build_base_codex_headers(
	default_headers: &BTreeMap<String, String>,
	model_headers: Option<&BTreeMap<String, String>>,
	additional_headers: Option<&ProviderHeaders>,
	account_id: &str,
	token: &str,
) -> BTreeMap<String, String> {
	let mut headers = default_headers.clone();
	if let Some(model_headers) = model_headers {
		headers.extend(model_headers.clone());
	}
	if let Some(additional_headers) = additional_headers {
		for (key, value) in additional_headers {
			match value {
				Some(value) => {
					headers.insert(key.clone(), value.clone());
				}
				None => {
					headers.remove(key);
				}
			}
		}
	}
	headers.insert(String::from("Authorization"), format!("Bearer {token}"));
	headers.insert(String::from("chatgpt-account-id"), account_id.to_string());
	headers
}

fn build_sse_headers(
	default_headers: &BTreeMap<String, String>,
	model: &Model,
	options: &OpenAICodexResponsesOptions,
	account_id: &str,
	token: &str,
	session_id: Option<&str>,
) -> BTreeMap<String, String> {
	let mut headers = build_base_codex_headers(
		default_headers,
		model.headers.as_ref(),
		options.stream.headers.as_ref(),
		account_id,
		token,
	);
	headers.insert(String::from("OpenAI-Beta"), String::from("responses=experimental"));
	headers.insert(String::from("accept"), String::from("text/event-stream"));
	headers.insert(String::from("content-type"), String::from("application/json"));
	if let Some(session_id) = session_id {
		headers.insert(String::from("session-id"), session_id.to_string());
		headers.insert(String::from("x-client-request-id"), session_id.to_string());
	}
	headers
}

fn build_websocket_headers(
	default_headers: &BTreeMap<String, String>,
	model: &Model,
	options: &OpenAICodexResponsesOptions,
	account_id: &str,
	token: &str,
	request_id: &str,
) -> BTreeMap<String, String> {
	let mut headers = build_base_codex_headers(
		default_headers,
		model.headers.as_ref(),
		options.stream.headers.as_ref(),
		account_id,
		token,
	);
	for name in ["accept", "content-type", "OpenAI-Beta", "openai-beta"] {
		headers.remove(name);
	}
	headers.insert(
		String::from("OpenAI-Beta"),
		String::from("responses_websockets=2026-02-06"),
	);
	headers.insert(String::from("x-client-request-id"), request_id.to_string());
	headers.insert(String::from("session-id"), request_id.to_string());
	headers
}

fn identity_headers(model: &Model, options: &OpenAICodexResponsesOptions) -> BTreeMap<String, String> {
	let mut headers = BTreeMap::new();
	headers.insert(String::from("originator"), String::from("pi"));
	for (name, value) in get_identity_headers(&model.provider, &model.base_url, options.stream.identity.as_ref()) {
		if let Some(value) = value {
			headers.insert(name, value);
		}
	}
	headers
}

pub fn stream(
	model: &Model,
	context: &TranscriptContext,
	options: Option<OpenAICodexResponsesOptions>,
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
	options: &OpenAICodexResponsesOptions,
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
	let configuration_update_effort = get_configuration_update_effort(model, options);
	let api_key = options
		.stream
		.api_key
		.clone()
		.filter(|key| !key.is_empty())
		.ok_or_else(|| format!("No API key for provider: {}", model.provider))?;
	let account_id = extract_account_id(&api_key)?;
	let grammar_properties = create_grammar_tool_input_properties(
		Some(&get_declared_tools(&normalized_context.messages)),
		model
			.compat
			.as_ref()
			.and_then(|compat| compat.supports_open_ai_grammar_tools)
			.unwrap_or(false),
	)
	.map_err(|error| error.to_string())?;
	let cache_session_id = match options.stream.cache_retention {
		Some(CacheRetention::None) => None,
		_ => options.stream.session_id.clone(),
	};
	let codex_session_id = clamp_open_ai_prompt_cache_key(cache_session_id.as_deref());
	let body = build_request_body(
		model,
		&normalized_context,
		options,
		codex_session_id.as_deref(),
		grammar_properties.clone(),
		configuration_update_effort.as_deref(),
	);
	let body = options.stream.transform_payload(model, body).await?;
	let websocket_request_id = codex_session_id.clone().unwrap_or_else(|| uuidv7(None));
	let defaults = identity_headers(model, options);
	let sse_headers = build_sse_headers(
		&defaults,
		model,
		options,
		&account_id,
		&api_key,
		codex_session_id.as_deref(),
	);
	let websocket_headers =
		build_websocket_headers(&defaults, model, options, &account_id, &api_key, &websocket_request_id);
	let body_json = serde_json::to_string(&body).map_err(|error| error.to_string())?;
	let http_timeout_ms = normalize_timeout_ms(options.stream.timeout_ms);
	let websocket_connect_timeout_ms = normalize_timeout_ms(options.stream.websocket_connect_timeout_ms)
		.unwrap_or(DEFAULT_WEBSOCKET_CONNECT_TIMEOUT_MS);
	let transport = options.stream.transport.unwrap_or(crate::types::Transport::Auto);
	let transport_name = match transport {
		crate::types::Transport::Sse => "sse",
		crate::types::Transport::Websocket => "websocket",
		crate::types::Transport::WebsocketCached => "websocket-cached",
		crate::types::Transport::Auto => "auto",
	};
	let mut start_emitted = false;
	let mut output = AssistantMessage {
		api: model.api.clone(),
		provider: model.provider.clone(),
		model: model.id.clone(),
		usage: Usage::zero(),
		stop_reason: StopReason::Pending,
		timestamp: now_ms(),
		..AssistantMessage::default()
	};
	output.provider_thinking_level = configuration_update_effort.clone();

	let websocket_disabled_for_session =
		transport != crate::types::Transport::Sse && is_websocket_sse_fallback_active(cache_session_id.as_deref());
	if websocket_disabled_for_session {
		record_websocket_sse_fallback(cache_session_id.as_deref());
	}

	if transport != crate::types::Transport::Sse && !websocket_disabled_for_session {
		let mut retried_websocket_connection_limit = false;
		let mut retried_missing_websocket_continuation = false;
		loop {
			let result = run_websocket(
				model,
				options,
				&body,
				&websocket_headers,
				&mut output,
				sender,
				&mut start_emitted,
				http_timeout_ms,
				websocket_connect_timeout_ms,
				&grammar_properties,
				cache_session_id.as_deref(),
				&account_id,
			)
			.await;
			match result {
				Ok(()) => {
					if options
						.stream
						.cancel
						.as_ref()
						.is_some_and(CancellationToken::is_cancelled)
					{
						return Err(String::from("Request was aborted"));
					}
					assert_successful_output(&output)?;
					sender.push(AssistantMessageEvent::Done {
						reason: done_reason(output.stop_reason),
						message: output.clone(),
					});
					sender.end(None);
					return Ok(());
				}
				Err(error) => {
					let aborted = options
						.stream
						.cancel
						.as_ref()
						.is_some_and(CancellationToken::is_cancelled);
					let connection_limit_before_start =
						!start_emitted && error.code() == Some(WEBSOCKET_CONNECTION_LIMIT_REACHED_CODE);
					let previous_response_not_found = error.code() == Some(PREVIOUS_RESPONSE_NOT_FOUND_CODE);
					if !aborted && previous_response_not_found && !retried_missing_websocket_continuation {
						retried_missing_websocket_continuation = true;
						continue;
					}
					if !aborted && connection_limit_before_start && !retried_websocket_connection_limit {
						retried_websocket_connection_limit = true;
						continue;
					}
					if aborted || (error.is_non_transport() && !connection_limit_before_start) {
						return Err(error.message());
					}
					let mut details = Map::new();
					details.insert(String::from("configuredTransport"), json!(transport_name));
					if !start_emitted {
						details.insert(String::from("fallbackTransport"), json!("sse"));
					}
					details.insert(String::from("eventsEmitted"), json!(start_emitted));
					details.insert(
						String::from("phase"),
						json!(if start_emitted {
							"after_message_stream_start"
						} else {
							"before_message_stream_start"
						}),
					);
					details.insert(String::from("requestBytes"), json!(body_json.len()));
					append_assistant_message_diagnostic(
						&mut output,
						create_assistant_message_diagnostic("provider_transport_failure", &error, Some(details)),
					);
					record_websocket_failure(cache_session_id.as_deref(), &error);
					if start_emitted {
						return Err(error.message());
					}
					record_websocket_sse_fallback(cache_session_id.as_deref());
					break;
				}
			}
		}
	}

	let client = reqwest::Client::builder().build().map_err(|error| error.to_string())?;
	let url = resolve_codex_url(&model.base_url);
	let max_retries = options.stream.max_retries.unwrap_or(DEFAULT_MAX_RETRIES);
	let mut response: Option<crate::api::http::HttpResponse> = None;
	let mut last_error: Option<String> = None;
	for attempt in 0..=max_retries {
		if options
			.stream
			.cancel
			.as_ref()
			.is_some_and(CancellationToken::is_cancelled)
		{
			return Err(String::from("Request was aborted"));
		}
		let mut request = client
			.post(&url)
			.body(body_json.clone())
			.header("content-type", "application/json")
			.header("accept", "text/event-stream");
		for (name, value) in &sse_headers {
			request = request.header(name, value);
		}
		let sent: Result<crate::api::http::HttpResponse, String> = if let Some(fetch) = &options.stream.fetch {
			let fetch_future = crate::api::http::fetch_request_with(request, fetch);
			match http_timeout_ms {
				Some(timeout_ms) => match tokio::time::timeout(Duration::from_millis(timeout_ms), fetch_future).await {
					Err(_) => {
						return Err(format!("Codex SSE response headers timed out after {timeout_ms}ms"));
					}
					Ok(result) => result.map_err(|error| error.message),
				},
				None => fetch_future.await.map_err(|error| error.message),
			}
		} else {
			match http_timeout_ms {
				Some(timeout_ms) => match tokio::time::timeout(Duration::from_millis(timeout_ms), request.send()).await
				{
					Err(_) => {
						return Err(format!("Codex SSE response headers timed out after {timeout_ms}ms"));
					}
					Ok(result) => result
						.map(crate::api::http::HttpResponse::Reqwest)
						.map_err(|error| error.to_string()),
				},
				None => request
					.send()
					.await
					.map(crate::api::http::HttpResponse::Reqwest)
					.map_err(|error| error.to_string()),
			}
		};
		match sent {
			Ok(value) => {
				let status_code = value.status();
				let status = status_code.as_u16();
				let headers = headers_to_map(value.headers());
				if let Some(hook) = &options.stream.on_response {
					hook(
						crate::types::ProviderResponse {
							status,
							headers: headers.clone(),
						},
						model.clone(),
					)
					.await?;
				}
				if status_code.is_success() {
					response = Some(value);
					break;
				}
				let status_text = status_code.canonical_reason().unwrap_or_default().to_string();
				let error_text = value.text().await.unwrap_or_default();
				if attempt < max_retries && is_retryable_error(status, &error_text) {
					let delay_ms = match get_retry_after_delay_ms(&headers) {
						Some(delay_ms) => {
							validate_retry_delay_ms(delay_ms, options).map_err(|error| error.message())?
						}
						None => BASE_DELAY_MS * 2f64.powi(attempt as i32),
					};
					sleep(delay_ms, options.stream.cancel.as_ref())
						.await
						.map_err(|error| error.message())?;
					continue;
				}
				let message = parse_error_response(status, &status_text, &error_text);
				return Err(message);
			}
			Err(error) => {
				last_error = Some(error);
				if attempt < max_retries {
					let delay_ms = BASE_DELAY_MS * 2f64.powi(attempt as i32);
					sleep(delay_ms, options.stream.cancel.as_ref())
						.await
						.map_err(|error| error.message())?;
					continue;
				}
			}
		}
	}
	let Some(response) = response else {
		return Err(last_error.unwrap_or_else(|| String::from("Failed after retries")));
	};

	if !start_emitted {
		sender.push(AssistantMessageEvent::Start {
			partial: output.clone(),
		});
	}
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
				push_sse_event(&mut events, &event.data)?;
			}
		}
		for event in decoder.end() {
			push_sse_event(&mut events, &event.data)?;
		}
	}

	for event in &events {
		options.stream.notify_provider_stream_event_ref(model, event).await?;
	}
	let mapped = map_codex_events(events, &mut output).map_err(|error| error.message())?;
	process_responses_stream(
		mapped,
		&mut output,
		sender,
		model,
		&ResponsesStreamOptions {
			service_tier: options.service_tier.clone(),
			grammar_tool_input_properties: grammar_properties,
		},
		Some(apply_service_tier_pricing as fn(&mut Usage, Option<&str>, &Model)),
	)
	.map_err(|error| {
		let normalized = normalize_provider_error(None, None, &error);
		format_provider_error(&normalized, None)
	})?;

	if options
		.stream
		.cancel
		.as_ref()
		.is_some_and(CancellationToken::is_cancelled)
	{
		return Err(String::from("Request was aborted"));
	}
	assert_successful_output(&output)?;
	sender.push(AssistantMessageEvent::Done {
		reason: done_reason(output.stop_reason),
		message: output.clone(),
	});
	sender.end(None);
	Ok(())
}

fn done_reason(reason: StopReason) -> crate::types::DoneReason {
	match reason {
		StopReason::Length => crate::types::DoneReason::Length,
		StopReason::ToolUse => crate::types::DoneReason::ToolUse,
		StopReason::Deferred => crate::types::DoneReason::Deferred,
		_ => crate::types::DoneReason::Stop,
	}
}

fn assert_successful_output(output: &AssistantMessage) -> Result<(), String> {
	if output.stop_reason == StopReason::Pending {
		return Err(String::from("Codex stream ended without a stop reason"));
	}
	if matches!(output.stop_reason, StopReason::Error | StopReason::Aborted) {
		return Err(output
			.error_message
			.clone()
			.unwrap_or_else(|| String::from("An unknown error occurred")));
	}
	Ok(())
}

fn headers_to_map(headers: &reqwest::header::HeaderMap) -> BTreeMap<String, String> {
	let mut map = BTreeMap::new();
	for (name, value) in headers {
		if let Ok(value) = value.to_str() {
			map.insert(name.as_str().to_string(), value.to_string());
		}
	}
	map
}

fn parse_error_response(status: u16, status_text: &str, raw: &str) -> String {
	let mut message = if raw.is_empty() {
		if status_text.is_empty() {
			String::from("Request failed")
		} else {
			status_text.to_string()
		}
	} else {
		raw.to_string()
	};
	let mut friendly: Option<String> = None;
	if let Ok(parsed) = serde_json::from_str::<Value>(raw) {
		if let Some(error) = parsed.get("error") {
			let code = error
				.get("code")
				.and_then(Value::as_str)
				.or_else(|| error.get("type").and_then(Value::as_str))
				.unwrap_or("");
			let code_lower = code.to_lowercase();
			if code_lower.contains("usage_limit_reached")
				|| code_lower.contains("usage_not_included")
				|| code_lower.contains("rate_limit_exceeded")
				|| status == 429
			{
				let plan = error
					.get("plan_type")
					.and_then(Value::as_str)
					.map(|plan| format!(" ({} plan)", plan.to_lowercase()))
					.unwrap_or_default();
				let when = error.get("resets_at").and_then(Value::as_f64).map(|resets_at| {
					let mins = ((resets_at * 1000.0 - now_ms() as f64) / 60_000.0).round().max(0.0);
					format!(" Try again in ~{} min.", mins as i64)
				});
				friendly = Some(
					format!(
						"You have hit your ChatGPT usage limit{plan}.{}",
						when.unwrap_or_default()
					)
					.trim()
					.to_string(),
				);
			}
			if let Some(error_message) = error.get("message").and_then(Value::as_str) {
				if !error_message.is_empty() {
					message = error_message.to_string();
				}
			}
		}
	}
	friendly.unwrap_or(message)
}

fn push_sse_event(events: &mut Vec<Value>, data: &str) -> Result<(), String> {
	let data = data.trim();
	if data.is_empty() || data == "[DONE]" {
		return Ok(());
	}
	serde_json::from_str::<Value>(data)
		.map(|value| events.push(value))
		.map_err(|error| format!("Invalid Codex SSE JSON: {}", format_thrown_value(&error)))
}

fn normalize_codex_status(status: &Value) -> Option<String> {
	let status = status.as_str()?;
	if CODEX_RESPONSE_STATUSES.contains(&status) {
		Some(status.to_string())
	} else {
		None
	}
}

fn map_codex_events(events: Vec<Value>, output: &mut AssistantMessage) -> Result<Vec<Value>, CodexError> {
	let mut mapped = Vec::new();
	for event in events {
		let Some(event_type) = event.get("type").and_then(Value::as_str) else {
			continue;
		};
		if event_type == "error" {
			let nested = event.get("error");
			let code = event
				.get("code")
				.and_then(Value::as_str)
				.or_else(|| nested.and_then(|error| error.get("code")).and_then(Value::as_str));
			let message = event
				.get("message")
				.and_then(Value::as_str)
				.or_else(|| nested.and_then(|error| error.get("message")).and_then(Value::as_str));
			let text = message
				.map(str::to_string)
				.or_else(|| code.map(str::to_string))
				.unwrap_or_else(|| serde_json::to_string(&event).unwrap_or_default());
			return Err(CodexError::Api {
				message: format!("Codex error: {text}"),
				code: code.map(str::to_string),
			});
		}
		if event_type == "response.failed" {
			let nested = event.get("response").and_then(|response| response.get("error"));
			let code = nested.and_then(|error| error.get("code")).and_then(Value::as_str);
			let message = nested
				.and_then(|error| error.get("message"))
				.and_then(Value::as_str)
				.unwrap_or("Codex response failed");
			return Err(CodexError::Api {
				message: message.to_string(),
				code: code.map(str::to_string),
			});
		}
		if matches!(
			event_type,
			"response.done" | "response.completed" | "response.incomplete"
		) {
			if let Some(response) = event.get("response") {
				if let Some(end_turn) = response.get("end_turn").and_then(Value::as_bool) {
					output.end_turn = Some(end_turn);
				}
				let mut normalized = response.clone();
				if let Some(status) = response.get("status") {
					if let Some(status) = normalize_codex_status(status) {
						if let Some(object) = normalized.as_object_mut() {
							object.insert(String::from("status"), json!(status));
						}
					}
				}
				mapped.push(json!({ "type": "response.completed", "response": normalized }));
			} else {
				mapped.push(json!({ "type": "response.completed" }));
			}
			return Ok(mapped);
		}
		mapped.push(event);
	}
	Ok(mapped)
}

fn get_service_tier_cost_multiplier(model: &Model, service_tier: Option<&str>) -> f64 {
	match service_tier {
		Some("flex") => 0.5,
		Some("priority") => {
			if model.id == "gpt-5.5" {
				2.5
			} else {
				2.0
			}
		}
		_ => 1.0,
	}
}

fn apply_service_tier_pricing(usage: &mut Usage, service_tier: Option<&str>, model: &Model) {
	let multiplier = get_service_tier_cost_multiplier(model, service_tier);
	if multiplier == 1.0 {
		return;
	}
	usage.cost.input *= multiplier;
	usage.cost.output *= multiplier;
	usage.cost.cache_read *= multiplier;
	usage.cost.cache_write *= multiplier;
	usage.cost.total = usage.cost.input + usage.cost.output + usage.cost.cache_read + usage.cost.cache_write;
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct OpenAICodexWebSocketDebugStats {
	pub requests: u64,
	pub connections_created: u64,
	pub connections_reused: u64,
	pub cached_context_requests: u64,
	pub store_true_requests: u64,
	pub full_context_requests: u64,
	pub delta_requests: u64,
	pub last_input_items: u64,
	pub last_delta_input_items: Option<u64>,
	pub last_previous_response_id: Option<String>,
	pub websocket_failures: u64,
	pub sse_fallbacks: u64,
	pub websocket_fallback_active: Option<bool>,
	pub last_websocket_error: Option<String>,
}

type CodexSocket = WebSocketStream<MaybeTlsStream<TcpStream>>;
const SESSION_WEBSOCKET_CACHE_TTL_MS: u64 = 5 * 60 * 1000;
const SESSION_WEBSOCKET_MAX_AGE_MS: i64 = 45 * 60 * 1000;

#[derive(Clone, Debug)]
struct CachedWebSocketContinuation {
	last_request_body: Value,
	last_response_id: String,
	last_response_items: Vec<Value>,
}

struct CachedWebSocketConnection {
	socket: Arc<AsyncMutex<CodexSocket>>,
	busy: AtomicBool,
	created_at: i64,
	continuation: StdMutex<Option<CachedWebSocketContinuation>>,
	idle_generation: AtomicU64,
	closed: AtomicBool,
}

fn websocket_session_cache() -> &'static StdMutex<HashMap<String, HashMap<String, Arc<CachedWebSocketConnection>>>> {
	static CACHE: OnceLock<StdMutex<HashMap<String, HashMap<String, Arc<CachedWebSocketConnection>>>>> =
		OnceLock::new();
	CACHE.get_or_init(|| StdMutex::new(HashMap::new()))
}

fn websocket_debug_stats() -> &'static StdMutex<HashMap<String, OpenAICodexWebSocketDebugStats>> {
	static STATS: OnceLock<StdMutex<HashMap<String, OpenAICodexWebSocketDebugStats>>> = OnceLock::new();
	STATS.get_or_init(|| StdMutex::new(HashMap::new()))
}

fn websocket_sse_fallbacks() -> &'static StdMutex<HashSet<String>> {
	static FALLBACKS: OnceLock<StdMutex<HashSet<String>>> = OnceLock::new();
	FALLBACKS.get_or_init(|| StdMutex::new(HashSet::new()))
}

/// Debug counters for one session's Codex WebSocket transport.
pub fn get_open_ai_codex_websocket_debug_stats(session_id: &str) -> Option<OpenAICodexWebSocketDebugStats> {
	websocket_debug_stats()
		.lock()
		.unwrap_or_else(|poisoned| poisoned.into_inner())
		.get(session_id)
		.cloned()
}

/// Debug counters for one session's Codex WebSocket transport.
pub fn get_openai_codex_websocket_debug_stats(session_id: &str) -> Option<OpenAICodexWebSocketDebugStats> {
	get_open_ai_codex_websocket_debug_stats(session_id)
}

/// Reset debug counters and SSE fallback state for one session or all sessions.
pub fn reset_open_ai_codex_websocket_debug_stats(session_id: Option<&str>) {
	let mut stats = websocket_debug_stats()
		.lock()
		.unwrap_or_else(|poisoned| poisoned.into_inner());
	let mut fallbacks = websocket_sse_fallbacks()
		.lock()
		.unwrap_or_else(|poisoned| poisoned.into_inner());
	match session_id {
		Some(session_id) => {
			stats.remove(session_id);
			fallbacks.remove(session_id);
		}
		None => {
			stats.clear();
			fallbacks.clear();
		}
	}
}

/// Reset debug counters and SSE fallback state for one session or all sessions.
pub fn reset_openai_codex_websocket_debug_stats(session_id: Option<&str>) {
	reset_open_ai_codex_websocket_debug_stats(session_id)
}

fn close_socket_task(socket: Arc<AsyncMutex<CodexSocket>>, code: u16, reason: &'static str) {
	tokio::spawn(async move {
		let mut guard = socket.lock().await;
		let frame = tokio_tungstenite::tungstenite::protocol::CloseFrame {
			code: tokio_tungstenite::tungstenite::protocol::frame::coding::CloseCode::from(code),
			reason: reason.into(),
		};
		let _ = guard.close(Some(frame)).await;
	});
}

/// Close cached WebSocket connections for one session or all sessions.
pub fn close_open_ai_codex_websocket_sessions(session_id: Option<&str>) {
	let mut cache = websocket_session_cache()
		.lock()
		.unwrap_or_else(|poisoned| poisoned.into_inner());
	let close_entry = |entry: Arc<CachedWebSocketConnection>| {
		entry.idle_generation.fetch_add(1, Ordering::SeqCst);
		entry.closed.store(true, Ordering::SeqCst);
		close_socket_task(Arc::clone(&entry.socket), 1000, "debug_close");
	};
	match session_id {
		Some(session_id) => {
			if let Some(entries) = cache.remove(session_id) {
				for entry in entries.into_values() {
					close_entry(entry);
				}
			}
		}
		None => {
			for entries in cache.drain().map(|(_, entries)| entries) {
				for entry in entries.into_values() {
					close_entry(entry);
				}
			}
		}
	}
}

/// Close cached WebSocket connections for one session or all sessions.
pub fn close_openai_codex_websocket_sessions(session_id: Option<&str>) {
	close_open_ai_codex_websocket_sessions(session_id)
}

fn is_websocket_sse_fallback_active(session_id: Option<&str>) -> bool {
	session_id.is_some_and(|session_id| {
		websocket_sse_fallbacks()
			.lock()
			.unwrap_or_else(|poisoned| poisoned.into_inner())
			.contains(session_id)
	})
}

fn record_websocket_sse_fallback(session_id: Option<&str>) {
	let Some(session_id) = session_id else {
		return;
	};
	let active = is_websocket_sse_fallback_active(Some(session_id));
	let mut stats = websocket_debug_stats()
		.lock()
		.unwrap_or_else(|poisoned| poisoned.into_inner());
	let entry = stats.entry(session_id.to_string()).or_default();
	entry.sse_fallbacks += 1;
	entry.websocket_fallback_active = Some(active);
}

fn record_websocket_failure(session_id: Option<&str>, error: &CodexError) {
	let Some(session_id) = session_id else {
		return;
	};
	websocket_sse_fallbacks()
		.lock()
		.unwrap_or_else(|poisoned| poisoned.into_inner())
		.insert(session_id.to_string());
	let mut stats = websocket_debug_stats()
		.lock()
		.unwrap_or_else(|poisoned| poisoned.into_inner());
	let entry = stats.entry(session_id.to_string()).or_default();
	entry.websocket_failures += 1;
	entry.last_websocket_error = Some(error.message());
	entry.websocket_fallback_active = Some(true);
}

fn update_websocket_stats(session_id: Option<&str>, reused: bool, use_cached_context: bool, request_body: &Value) {
	let Some(session_id) = session_id else {
		return;
	};
	let mut stats = websocket_debug_stats()
		.lock()
		.unwrap_or_else(|poisoned| poisoned.into_inner());
	let entry = stats.entry(session_id.to_string()).or_default();
	entry.requests += 1;
	if reused {
		entry.connections_reused += 1;
	} else {
		entry.connections_created += 1;
	}
	if use_cached_context {
		entry.cached_context_requests += 1;
	}
	if request_body.get("store").and_then(Value::as_bool) == Some(true) {
		entry.store_true_requests += 1;
	}
	let input_items = request_body
		.get("input")
		.and_then(Value::as_array)
		.map(|input| input.len() as u64)
		.unwrap_or(0);
	entry.last_input_items = input_items;
	if let Some(previous_response_id) = request_body
		.get("previous_response_id")
		.and_then(Value::as_str)
		.filter(|value| !value.is_empty())
	{
		entry.delta_requests += 1;
		entry.last_delta_input_items = Some(input_items);
		entry.last_previous_response_id = Some(previous_response_id.to_string());
	} else {
		entry.full_context_requests += 1;
		entry.last_delta_input_items = None;
		entry.last_previous_response_id = None;
	}
}

async fn connect_codex_socket(
	url: &str,
	headers: &BTreeMap<String, String>,
	cancel: Option<&CancellationToken>,
	connect_timeout_ms: u64,
) -> Result<CodexSocket, CodexError> {
	let mut client_request = tokio_tungstenite::tungstenite::client::IntoClientRequest::into_client_request(url)
		.map_err(|error| CodexError::Transport(error.to_string()))?;
	for (name, value) in headers {
		if name.eq_ignore_ascii_case("OpenAI-Beta") {
			continue;
		}
		if let (Ok(name), Ok(value)) = (
			reqwest::header::HeaderName::try_from(name.as_str()),
			reqwest::header::HeaderValue::try_from(value.as_str()),
		) {
			client_request.headers_mut().insert(name, value);
		}
	}
	let connect = tokio_tungstenite::connect_async(client_request);
	let timed = async {
		if connect_timeout_ms > 0 {
			tokio::time::timeout(Duration::from_millis(connect_timeout_ms), connect)
				.await
				.map_err(|_| CodexError::Transport(format!("WebSocket connect timeout after {connect_timeout_ms}ms")))?
				.map(|(socket, _response)| socket)
				.map_err(|error| CodexError::Transport(format!("WebSocket error: {error}")))
		} else {
			connect
				.await
				.map(|(socket, _response)| socket)
				.map_err(|error| CodexError::Transport(format!("WebSocket error: {error}")))
		}
	};
	match cancel {
		Some(cancel) => tokio::select! {
			result = timed => result,
			_ = cancel.cancelled() => Err(CodexError::Transport(String::from("Request was aborted"))),
		},
		None => timed.await,
	}
}

struct WebSocketLease {
	socket: Arc<AsyncMutex<CodexSocket>>,
	entry: Option<Arc<CachedWebSocketConnection>>,
	session_id: Option<String>,
	account_id: Option<String>,
	reused: bool,
}

impl WebSocketLease {
	async fn release(self, keep: bool) {
		let Some(entry) = self.entry else {
			close_socket_task(self.socket, 1000, "done");
			return;
		};
		let reusable = keep && !entry.closed.load(Ordering::SeqCst);
		if !reusable {
			entry.idle_generation.fetch_add(1, Ordering::SeqCst);
			entry.closed.store(true, Ordering::SeqCst);
			if let (Some(session_id), Some(account_id)) = (&self.session_id, &self.account_id) {
				let mut cache = websocket_session_cache()
					.lock()
					.unwrap_or_else(|poisoned| poisoned.into_inner());
				if let Some(entries) = cache.get_mut(session_id) {
					if entries
						.get(account_id)
						.is_some_and(|current| Arc::ptr_eq(current, &entry))
					{
						entries.remove(account_id);
					}
					if entries.is_empty() {
						cache.remove(session_id);
					}
				}
			}
			close_socket_task(entry.socket.clone(), 1000, "done");
			return;
		}
		entry.busy.store(false, Ordering::SeqCst);
		let Some(session_id) = self.session_id.clone() else {
			return;
		};
		let Some(account_id) = self.account_id.clone() else {
			return;
		};
		let generation = entry.idle_generation.fetch_add(1, Ordering::SeqCst) + 1;
		let entry_for_timer = Arc::clone(&entry);
		tokio::spawn(async move {
			tokio::time::sleep(Duration::from_millis(SESSION_WEBSOCKET_CACHE_TTL_MS)).await;
			if entry_for_timer.idle_generation.load(Ordering::SeqCst) != generation
				|| entry_for_timer.busy.load(Ordering::SeqCst)
			{
				return;
			}
			entry_for_timer.closed.store(true, Ordering::SeqCst);
			close_socket_task(entry_for_timer.socket.clone(), 1000, "idle_timeout");
			let mut cache = websocket_session_cache()
				.lock()
				.unwrap_or_else(|poisoned| poisoned.into_inner());
			if let Some(entries) = cache.get_mut(&session_id) {
				if entries
					.get(&account_id)
					.is_some_and(|current| Arc::ptr_eq(current, &entry_for_timer))
				{
					entries.remove(&account_id);
				}
				if entries.is_empty() {
					cache.remove(&session_id);
				}
			}
		});
	}
}

async fn acquire_websocket(
	url: &str,
	headers: &BTreeMap<String, String>,
	session_id: Option<&str>,
	account_id: &str,
	cancel: Option<&CancellationToken>,
	connect_timeout_ms: u64,
) -> Result<WebSocketLease, CodexError> {
	let Some(session_id) = session_id else {
		let socket = connect_codex_socket(url, headers, cancel, connect_timeout_ms).await?;
		return Ok(WebSocketLease {
			socket: Arc::new(AsyncMutex::new(socket)),
			entry: None,
			session_id: None,
			account_id: None,
			reused: false,
		});
	};
	let mut cached = websocket_session_cache()
		.lock()
		.unwrap_or_else(|poisoned| poisoned.into_inner())
		.get(session_id)
		.and_then(|entries| entries.get(account_id).cloned());
	if let Some(existing) = cached.take() {
		if !existing.busy.load(Ordering::SeqCst) {
			existing.idle_generation.fetch_add(1, Ordering::SeqCst);
			let expired = now_ms() - existing.created_at >= SESSION_WEBSOCKET_MAX_AGE_MS;
			let reusable = !expired && !existing.closed.load(Ordering::SeqCst);
			if reusable {
				if existing.compare_exchange_busy() {
					return Ok(WebSocketLease {
						socket: existing.socket.clone(),
						entry: Some(existing),
						session_id: Some(session_id.to_string()),
						account_id: Some(account_id.to_string()),
						reused: true,
					});
				}
			} else {
				existing.closed.store(true, Ordering::SeqCst);
				if let Some(entries) = websocket_session_cache()
					.lock()
					.unwrap_or_else(|poisoned| poisoned.into_inner())
					.get_mut(session_id)
				{
					entries.remove(account_id);
				}
				close_socket_task(existing.socket.clone(), 1000, "connection_age_limit");
			}
		} else {
			let socket = connect_codex_socket(url, headers, cancel, connect_timeout_ms).await?;
			return Ok(WebSocketLease {
				socket: Arc::new(AsyncMutex::new(socket)),
				entry: None,
				session_id: None,
				account_id: None,
				reused: false,
			});
		}
	}
	let socket = connect_codex_socket(url, headers, cancel, connect_timeout_ms).await?;
	let entry = Arc::new(CachedWebSocketConnection {
		socket: Arc::new(AsyncMutex::new(socket)),
		busy: AtomicBool::new(true),
		created_at: now_ms(),
		continuation: StdMutex::new(None),
		idle_generation: AtomicU64::new(0),
		closed: AtomicBool::new(false),
	});
	let mut cache = websocket_session_cache()
		.lock()
		.unwrap_or_else(|poisoned| poisoned.into_inner());
	cache
		.entry(session_id.to_string())
		.or_default()
		.insert(account_id.to_string(), Arc::clone(&entry));
	Ok(WebSocketLease {
		socket: entry.socket.clone(),
		entry: Some(entry),
		session_id: Some(session_id.to_string()),
		account_id: Some(account_id.to_string()),
		reused: false,
	})
}

impl CachedWebSocketConnection {
	fn compare_exchange_busy(&self) -> bool {
		self.busy
			.compare_exchange(false, true, Ordering::SeqCst, Ordering::SeqCst)
			.is_ok()
	}
}

fn request_body_without_input(body: &Value) -> Value {
	let mut map = body.as_object().cloned().unwrap_or_default();
	map.remove("input");
	map.remove("previous_response_id");
	map.remove("max_output_tokens");
	Value::Object(map)
}

fn json_equal(left: &Value, right: &Value) -> bool {
	serde_json::to_string(left).ok() == serde_json::to_string(right).ok()
}

fn request_bodies_match_except_input(left: &Value, right: &Value) -> bool {
	json_equal(&request_body_without_input(left), &request_body_without_input(right))
}

fn response_inputs_equal(left: &[Value], right: &[Value]) -> bool {
	left.len() == right.len()
		&& left
			.iter()
			.zip(right.iter())
			.all(|(left, right)| json_equal(left, right))
}

fn get_cached_websocket_input_delta(body: &Value, continuation: &CachedWebSocketContinuation) -> Option<Vec<Value>> {
	if !request_bodies_match_except_input(body, &continuation.last_request_body) {
		return None;
	}
	let current_input = body.get("input").and_then(Value::as_array).cloned().unwrap_or_default();
	let last_input = continuation
		.last_request_body
		.get("input")
		.and_then(Value::as_array)
		.cloned()
		.unwrap_or_default();
	let mut baseline = last_input;
	baseline.extend(continuation.last_response_items.iter().cloned());
	if current_input.len() < baseline.len() {
		return None;
	}
	if !response_inputs_equal(&current_input[..baseline.len()], &baseline) {
		return None;
	}
	Some(current_input[baseline.len()..].to_vec())
}

fn build_cached_websocket_request_body(entry: &CachedWebSocketConnection, body: &Value) -> Value {
	let continuation = entry
		.continuation
		.lock()
		.unwrap_or_else(|poisoned| poisoned.into_inner())
		.clone();
	let Some(continuation) = continuation else {
		return body.clone();
	};
	let delta = get_cached_websocket_input_delta(body, &continuation);
	if delta.is_none() || continuation.last_response_id.is_empty() {
		*entry
			.continuation
			.lock()
			.unwrap_or_else(|poisoned| poisoned.into_inner()) = None;
		return body.clone();
	}
	let mut request = body.as_object().cloned().unwrap_or_default();
	request.insert(
		String::from("previous_response_id"),
		Value::String(continuation.last_response_id.clone()),
	);
	request.insert(String::from("input"), Value::Array(delta.unwrap_or_default()));
	Value::Object(request)
}

fn response_continuation_items(
	model: &Model,
	output: &AssistantMessage,
	grammar_properties: &BTreeMap<String, String>,
) -> Vec<Value> {
	let context = TranscriptContext {
		messages: vec![Message::Assistant(output.clone())],
	};
	let prompt = prepare_responses_prompt(
		model,
		&context,
		&CODEX_TOOL_CALL_PROVIDERS,
		&ResponsesPromptOptions {
			grammar_tool_input_properties: grammar_properties.clone(),
			..ResponsesPromptOptions::default()
		},
	);
	prompt
		.input
		.into_iter()
		.filter(|item| {
			!matches!(
				item.get("type").and_then(Value::as_str),
				Some("function_call_output") | Some("custom_tool_call_output")
			)
		})
		.collect()
}

async fn exchange_websocket_stream(
	socket: &mut CodexSocket,
	request_body: &Value,
	model: &Model,
	options: &OpenAICodexResponsesOptions,
	output: &mut AssistantMessage,
	sender: &mut AssistantMessageEventStreamSender,
	start_emitted: &mut bool,
	idle_timeout_ms: Option<u64>,
	grammar_properties: &BTreeMap<String, String>,
) -> Result<(), CodexError> {
	use futures::{SinkExt, StreamExt};
	let mut frame = Map::new();
	frame.insert(String::from("type"), json!("response.create"));
	if let Some(body) = request_body.as_object() {
		for (key, value) in body {
			frame.insert(key.clone(), value.clone());
		}
	}
	socket
		.send(WebSocketMessage::Text(
			serde_json::to_string(&frame).unwrap_or_default().into(),
		))
		.await
		.map_err(|error| CodexError::Transport(error.to_string()))?;

	let mut events: Vec<Value> = Vec::new();
	let mut saw_completion = false;
	let mut ended_on_error = false;
	loop {
		if options
			.stream
			.cancel
			.as_ref()
			.is_some_and(CancellationToken::is_cancelled)
		{
			return Err(CodexError::Transport(String::from("Request was aborted")));
		}
		let next = match idle_timeout_ms {
			Some(timeout_ms) => match tokio::time::timeout(Duration::from_millis(timeout_ms), socket.next()).await {
				Err(_) => {
					let _ = socket.close(None).await;
					return Err(CodexError::Transport(format!(
						"WebSocket idle timeout after {timeout_ms}ms"
					)));
				}
				Ok(next) => next,
			},
			None => socket.next().await,
		};
		match next {
			None => break,
			Some(Err(error)) => return Err(CodexError::Transport(format!("WebSocket error: {error}"))),
			Some(Ok(WebSocketMessage::Text(text))) => {
				let parsed: Value = serde_json::from_str(&text)
					.map_err(|error| CodexError::Protocol(format!("Invalid Codex WebSocket JSON: {error}")))?;
				options
					.stream
					.notify_provider_stream_event_ref(model, &parsed)
					.await
					.map_err(|message| CodexError::Api { message, code: None })?;
				let event_type = parsed.get("type").and_then(Value::as_str).unwrap_or_default();
				if matches!(
					event_type,
					"response.completed" | "response.done" | "response.incomplete"
				) {
					saw_completion = true;
					events.push(parsed);
					break;
				}
				if matches!(event_type, "error" | "response.failed") {
					ended_on_error = true;
					events.push(parsed);
					break;
				}
				events.push(parsed);
			}
			Some(Ok(WebSocketMessage::Binary(bytes))) => {
				let text = String::from_utf8_lossy(&bytes);
				let parsed: Value = serde_json::from_str(&text)
					.map_err(|error| CodexError::Protocol(format!("Invalid Codex WebSocket JSON: {error}")))?;
				options
					.stream
					.notify_provider_stream_event_ref(model, &parsed)
					.await
					.map_err(|message| CodexError::Api { message, code: None })?;
				let event_type = parsed.get("type").and_then(Value::as_str).unwrap_or_default();
				if matches!(
					event_type,
					"response.completed" | "response.done" | "response.incomplete"
				) {
					saw_completion = true;
					events.push(parsed);
					break;
				}
				if matches!(event_type, "error" | "response.failed") {
					ended_on_error = true;
					events.push(parsed);
					break;
				}
				events.push(parsed);
			}
			Some(Ok(WebSocketMessage::Close(frame))) => {
				if !saw_completion && !ended_on_error {
					let reason = frame
						.map(|frame| format!("WebSocket closed {} {}", frame.code, frame.reason))
						.unwrap_or_else(|| String::from("WebSocket closed"));
					return Err(CodexError::Transport(reason));
				}
				break;
			}
			Some(Ok(_)) => {}
		}
	}
	if !saw_completion && !ended_on_error {
		return Err(CodexError::Transport(String::from(
			"WebSocket stream closed before response.completed",
		)));
	}
	let mapped = map_codex_events(events, output)?;
	if !*start_emitted && !mapped.is_empty() {
		*start_emitted = true;
		sender.push(AssistantMessageEvent::Start {
			partial: output.clone(),
		});
	}
	process_responses_stream(
		mapped,
		output,
		sender,
		model,
		&ResponsesStreamOptions {
			service_tier: options.service_tier.clone(),
			grammar_tool_input_properties: grammar_properties.clone(),
		},
		Some(apply_service_tier_pricing as fn(&mut Usage, Option<&str>, &Model)),
	)
	.map_err(stream_error_to_codex)
}

#[allow(clippy::too_many_arguments)]
async fn run_websocket(
	model: &Model,
	options: &OpenAICodexResponsesOptions,
	body: &Value,
	headers: &BTreeMap<String, String>,
	output: &mut AssistantMessage,
	sender: &mut AssistantMessageEventStreamSender,
	start_emitted: &mut bool,
	idle_timeout_ms: Option<u64>,
	connect_timeout_ms: u64,
	grammar_properties: &BTreeMap<String, String>,
	cache_session_id: Option<&str>,
	account_id: &str,
) -> Result<(), CodexError> {
	let url = resolve_codex_websocket_url(&model.base_url);
	let lease = acquire_websocket(
		&url,
		headers,
		cache_session_id,
		account_id,
		options.stream.cancel.as_ref(),
		connect_timeout_ms,
	)
	.await?;
	let use_cached_context = matches!(
		options.stream.transport,
		Some(crate::types::Transport::WebsocketCached) | Some(crate::types::Transport::Auto)
	);
	let request_body = if use_cached_context {
		match &lease.entry {
			Some(entry) => build_cached_websocket_request_body(entry, body),
			None => body.clone(),
		}
	} else {
		body.clone()
	};
	update_websocket_stats(cache_session_id, lease.reused, use_cached_context, &request_body);
	let outcome = {
		let socket_mutex = lease.socket.clone();
		let mut socket = socket_mutex.lock().await;
		exchange_websocket_stream(
			&mut socket,
			&request_body,
			model,
			options,
			output,
			sender,
			start_emitted,
			idle_timeout_ms,
			grammar_properties,
		)
		.await
	};
	let aborted = options
		.stream
		.cancel
		.as_ref()
		.is_some_and(CancellationToken::is_cancelled);
	let mut keep_connection = outcome.is_ok() && !aborted;
	if outcome.is_err() {
		if let Some(entry) = &lease.entry {
			*entry
				.continuation
				.lock()
				.unwrap_or_else(|poisoned| poisoned.into_inner()) = None;
		}
	}
	if outcome.is_ok() && use_cached_context {
		if let (Some(entry), Some(response_id)) = (&lease.entry, output.response_id.clone()) {
			let items = response_continuation_items(model, output, grammar_properties);
			*entry
				.continuation
				.lock()
				.unwrap_or_else(|poisoned| poisoned.into_inner()) = Some(CachedWebSocketContinuation {
				last_request_body: body.clone(),
				last_response_id: response_id,
				last_response_items: items,
			});
		}
	}
	if !keep_connection {
		keep_connection = false;
	}
	lease.release(keep_connection).await;
	outcome
}

fn stream_error_to_codex(message: String) -> CodexError {
	CodexError::Api { message, code: None }
}

/// `streamSimple` for OpenAI Codex Responses.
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
			Some(OpenAICodexResponsesOptions {
				stream: base,
				..OpenAICodexResponsesOptions::default()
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
		.map(|reasoning| clamp_thinking_level(model, crate::api::google_shared::model_thinking_level(reasoning)))
		.unwrap_or(ModelThinkingLevel::Off);
	let reasoning_effort = Some(if clamped != ModelThinkingLevel::Off {
		level_name(clamped).to_string()
	} else if model.reasoning {
		String::from("none")
	} else {
		return stream(
			model,
			context,
			Some(OpenAICodexResponsesOptions {
				stream: base,
				tool_choice,
				..OpenAICodexResponsesOptions::default()
			}),
		);
	});
	stream(
		model,
		context,
		Some(OpenAICodexResponsesOptions {
			stream: base,
			reasoning_effort,
			tool_choice,
			..OpenAICodexResponsesOptions::default()
		}),
	)
}
