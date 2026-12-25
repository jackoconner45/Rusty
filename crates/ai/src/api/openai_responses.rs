//! Port of `packages/ai/src/api/openai-responses.ts`.

#![allow(
	clippy::collapsible_if,
	clippy::type_complexity,
	clippy::extend_with_drain,
	clippy::large_enum_variant,
	clippy::manual_map,
	clippy::unnecessary_filter_map
)]

use std::collections::BTreeMap;

use serde_json::{Map, Value, json};
use tokio_util::sync::CancellationToken;

use crate::api::constrained_sampling::create_grammar_tool_input_properties;
use crate::api::github_copilot_headers::{build_copilot_dynamic_headers, has_copilot_vision_input};
use crate::api::http::{RetryOptions, send_with_retry};
use crate::api::openai_prompt_cache::clamp_open_ai_prompt_cache_key;
use crate::api::openai_responses_shared::{
	ResponsesPromptOptions, ResponsesStreamOptions, prepare_responses_prompt, process_responses_stream,
};
use crate::api::simple_options::{build_base_options, resolve_sampling_params};
use crate::model_schema::{CacheRetention, ModelThinkingLevel, ThinkingLevel};
use crate::models::clamp_thinking_level;
use crate::types::{
	AssistantMessage, AssistantMessageEvent, DoneReason, ErrorReason, Model, SimpleStreamOptions, StopReason,
	StreamOptions, TranscriptContext, Usage,
};
use crate::utils::diagnostics::now_ms;
use crate::utils::error_body::{format_provider_error, normalize_provider_error};
use crate::utils::event_stream::{
	AssistantMessageEventStream, AssistantMessageEventStreamSender, create_assistant_message_event_stream,
};
use crate::utils::identity::get_identity_headers;
use crate::utils::provider_env::get_provider_env_value;
use crate::utils::sse::SseDecoder;
use crate::utils::transcript::{get_declared_tools, resolve_transcript};

const OPENAI_TOOL_CALL_PROVIDERS: [&str; 3] = ["openai", "openai-codex", "opencode"];
const OPENAI_RESPONSES_MIN_OUTPUT_TOKENS: f64 = 16.0;
const CHATGPT_USAGE_URL: &str = "https://chatgpt.com/settings/usage";
const CHATGPT_WORKSPACE_LIMIT_HINT: &str = "You've reached your ChatGPT workspace's usage limit. Ask your workspace admin to increase it at admin.openai.com → Workspace → Usage limits.";
const CONFIGURATION_UPDATE_REQUEST_EFFORT: &str = "medium";

fn is_chatgpt_sign_in(model: &Model, api_key: Option<&str>) -> bool {
	model.provider == "openai"
		&& model.base_url == "https://api.openai.com/v1"
		&& api_key.is_some_and(|key| !key.starts_with("sk-"))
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
	if let Some(api_key) = api_key.filter(|key| !key.is_empty()) {
		return Ok(api_key.to_string());
	}
	if has_header(headers, "authorization") || has_header(headers, "cf-aig-authorization") {
		return Ok(String::from("unused"));
	}
	Err(format!("No API key for provider: {provider}"))
}

fn detect_session_affinity_format(model: &Model) -> String {
	if model.provider == "openrouter" || model.base_url.contains("openrouter.ai") {
		String::from("openrouter")
	} else {
		String::from("openai")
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

#[derive(Clone, Debug)]
pub struct ResponsesCompat {
	pub supports_developer_role: bool,
	pub supports_mid_convo_system_messages: bool,
	pub session_affinity_format: String,
	pub prompt_cache_key_mode: String,
	pub supports_long_cache_retention: bool,
	pub supports_strict_mode: bool,
	pub supports_open_ai_grammar_tools: bool,
	pub supports_additional_tools: bool,
	pub supports_tool_search: bool,
	pub supports_explicit_prompt_cache_mode: bool,
	pub supports_max_output_tokens: bool,
	pub supports_mid_convo_effort: bool,
}

pub fn get_compat(model: &Model) -> ResponsesCompat {
	let compat = model.compat.as_ref();
	ResponsesCompat {
		supports_developer_role: compat.and_then(|compat| compat.supports_developer_role).unwrap_or(true),
		supports_mid_convo_system_messages: compat
			.and_then(|compat| compat.supports_mid_convo_system_messages)
			.unwrap_or(false),
		session_affinity_format: compat
			.and_then(|compat| compat.session_affinity_format.clone())
			.unwrap_or_else(|| detect_session_affinity_format(model)),
		prompt_cache_key_mode: compat
			.and_then(|compat| compat.prompt_cache_key_mode.clone())
			.unwrap_or_else(|| String::from("auto")),
		supports_long_cache_retention: compat
			.and_then(|compat| compat.supports_long_cache_retention)
			.unwrap_or(true),
		supports_strict_mode: compat.and_then(|compat| compat.supports_strict_mode).unwrap_or(false),
		supports_open_ai_grammar_tools: compat
			.and_then(|compat| compat.supports_open_ai_grammar_tools)
			.unwrap_or(false),
		supports_additional_tools: compat
			.and_then(|compat| compat.supports_additional_tools)
			.unwrap_or(false),
		supports_tool_search: compat.and_then(|compat| compat.supports_tool_search).unwrap_or(false),
		supports_explicit_prompt_cache_mode: compat
			.and_then(|compat| compat.supports_explicit_prompt_cache_mode)
			.unwrap_or(false),
		supports_max_output_tokens: compat
			.and_then(|compat| compat.supports_max_output_tokens)
			.unwrap_or(true),
		supports_mid_convo_effort: compat
			.and_then(|compat| compat.supports_mid_convo_effort)
			.unwrap_or(false),
	}
}

fn get_configuration_update_effort(
	model: &Model,
	options: &OpenAIResponsesOptions,
	compat: &ResponsesCompat,
) -> Option<String> {
	let effort = options.reasoning_effort.as_deref()?;
	if !compat.supports_mid_convo_effort || is_chatgpt_sign_in(model, options.stream.api_key.as_deref()) {
		return None;
	}
	Some(
		model
			.thinking_level_map
			.as_ref()
			.and_then(|map| map.get(thinking_level(effort)))
			.flatten()
			.unwrap_or(effort)
			.to_string(),
	)
}

fn get_prompt_cache_retention(compat: &ResponsesCompat, cache_retention: CacheRetention) -> Option<&'static str> {
	(cache_retention == CacheRetention::Long
		&& compat.supports_long_cache_retention
		&& !compat.supports_explicit_prompt_cache_mode)
		.then_some("24h")
}

fn get_prompt_cache_options(compat: &ResponsesCompat, cache_retention: CacheRetention) -> Option<Value> {
	if !compat.supports_explicit_prompt_cache_mode {
		return None;
	}
	match cache_retention {
		CacheRetention::None => Some(json!({ "mode": "explicit" })),
		CacheRetention::Long if compat.supports_long_cache_retention => Some(json!({ "ttl": "30m" })),
		_ => None,
	}
}

#[derive(Clone, Debug, Default)]
pub struct OpenAIResponsesOptions {
	pub stream: StreamOptions,
	pub reasoning_effort: Option<String>,
	pub reasoning_summary: Option<String>,
	pub service_tier: Option<String>,
	pub tool_choice: Option<Value>,
}

fn thinking_level(level: &str) -> ModelThinkingLevel {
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

fn js_number(value: f64) -> Value {
	if value.fract() == 0.0 && value.abs() < 9_007_199_254_740_992.0 {
		json!(value as i64)
	} else {
		json!(value)
	}
}

pub fn build_params(
	model: &Model,
	context: &TranscriptContext,
	options: &OpenAIResponsesOptions,
	compat: &ResponsesCompat,
	grammar_properties: &BTreeMap<String, String>,
	configuration_update_effort: Option<&str>,
) -> Value {
	let prompt = prepare_responses_prompt(
		model,
		context,
		&OPENAI_TOOL_CALL_PROVIDERS,
		&ResponsesPromptOptions {
			grammar_tool_input_properties: grammar_properties.clone(),
			supports_mid_convo_system_messages: compat.supports_mid_convo_system_messages,
			supports_additional_tools: compat.supports_additional_tools,
			supports_tool_search: compat.supports_tool_search,
			supports_strict_mode: compat.supports_strict_mode,
			supports_open_ai_grammar_tools: compat.supports_open_ai_grammar_tools,
			configuration_update_effort: configuration_update_effort.map(str::to_string),
		},
	);
	let cache_retention = resolve_cache_retention(options.stream.cache_retention, options.stream.env.as_ref());
	let send_prompt_cache_key = cache_retention != CacheRetention::None && compat.prompt_cache_key_mode != "disabled";
	let omit_unsupported = is_chatgpt_sign_in(model, options.stream.api_key.as_deref());
	let mut params = Map::new();
	params.insert(String::from("model"), json!(model.id));
	params.insert(String::from("input"), Value::Array(prompt.input));
	params.insert(String::from("stream"), json!(true));
	if send_prompt_cache_key {
		if let Some(key) = clamp_open_ai_prompt_cache_key(options.stream.session_id.as_deref()) {
			params.insert(String::from("prompt_cache_key"), json!(key));
		}
	}
	if !omit_unsupported {
		if let Some(retention) = get_prompt_cache_retention(compat, cache_retention) {
			params.insert(String::from("prompt_cache_retention"), json!(retention));
		}
		if let Some(cache_options) = get_prompt_cache_options(compat, cache_retention) {
			params.insert(String::from("prompt_cache_options"), cache_options);
		}
	}
	params.insert(String::from("store"), json!(false));
	if let Some(max_tokens) = options.stream.max_tokens {
		if compat.supports_max_output_tokens && !omit_unsupported {
			params.insert(
				String::from("max_output_tokens"),
				js_number(max_tokens.max(OPENAI_RESPONSES_MIN_OUTPUT_TOKENS)),
			);
		}
	}
	if let Some(temperature) = options.stream.temperature {
		if !omit_unsupported {
			params.insert(String::from("temperature"), js_number(temperature));
		}
	}
	if let Some(service_tier) = &options.service_tier {
		params.insert(String::from("service_tier"), json!(service_tier));
	}
	if !prompt.request_tools.is_empty() {
		params.insert(String::from("tools"), Value::Array(prompt.request_tools));
	}
	if let Some(tool_choice) = &options.tool_choice {
		params.insert(String::from("tool_choice"), tool_choice.clone());
	}
	let reasoning_effort = options
		.reasoning_effort
		.clone()
		.or_else(|| options.reasoning_summary.as_ref().map(|_| String::from("medium")));
	if model.reasoning {
		if let Some(effort) = &reasoning_effort {
			let requested = options
				.reasoning_effort
				.as_ref()
				.map(|effort| {
					model
						.thinking_level_map
						.as_ref()
						.and_then(|map| map.get(thinking_level(effort)))
						.flatten()
						.unwrap_or(effort)
						.to_string()
				})
				.unwrap_or_else(|| effort.clone());
			let effort = if configuration_update_effort.is_some() {
				CONFIGURATION_UPDATE_REQUEST_EFFORT
			} else {
				requested.as_str()
			};
			params.insert(
				String::from("reasoning"),
				json!({ "effort": effort, "summary": options.reasoning_summary.clone().unwrap_or_else(|| String::from("auto")) }),
			);
			params.insert(String::from("include"), json!(["reasoning.encrypted_content"]));
		} else if model.provider != "github-copilot"
			&& model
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
		if model.provider == "xai" {
			params.insert(String::from("include"), json!(["reasoning.encrypted_content"]));
		}
	}
	if let Some(sampling) = resolve_sampling_params(
		model,
		reasoning_effort
			.as_deref()
			.map(thinking_level)
			.unwrap_or(ModelThinkingLevel::Off),
		options.stream.sampling_params.as_ref(),
	) {
		for (key, value) in sampling {
			params.insert(key, value);
		}
	}
	Value::Object(params)
}

fn service_tier_multiplier(model: &Model, service_tier: Option<&str>) -> f64 {
	match service_tier {
		Some("flex") => 0.5,
		Some("priority") | Some("fast") => {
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
	let multiplier = service_tier_multiplier(model, service_tier);
	if multiplier == 1.0 {
		return;
	}
	usage.cost.input *= multiplier;
	usage.cost.output *= multiplier;
	usage.cost.cache_read *= multiplier;
	usage.cost.cache_write *= multiplier;
	usage.cost.total = usage.cost.input + usage.cost.output + usage.cost.cache_read + usage.cost.cache_write;
}

/// Streams an OpenAI Responses request.
pub fn stream(
	model: &Model,
	context: &TranscriptContext,
	options: Option<OpenAIResponsesOptions>,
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
	options: &OpenAIResponsesOptions,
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
	let configuration_update_effort = get_configuration_update_effort(model, options, &compat);
	let params = build_params(
		model,
		&normalized,
		options,
		&compat,
		&grammar_properties,
		configuration_update_effort.as_deref(),
	);
	let params = options.stream.transform_payload(model, params).await?;
	let url = format!("{}/responses", model.base_url.trim_end_matches('/'));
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
		if compat.session_affinity_format == "openrouter" {
			headers.insert(String::from("x-session-id"), session_id.to_string());
		} else if compat.session_affinity_format == "openai" {
			headers.insert(String::from("session-id"), session_id.to_string());
		}
		headers.insert(String::from("x-client-request-id"), session_id.to_string());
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
		usage: Usage::zero(),
		stop_reason: StopReason::Pending,
		timestamp: now_ms(),
		..AssistantMessage::default()
	};
	if let Some(effort) = &configuration_update_effort {
		output.provider_thinking_level = Some(effort.clone());
	}
	sender.push(AssistantMessageEvent::Start {
		partial: output.clone(),
	});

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
	let model_for_pricing = model.clone();
	process_responses_stream(
		events,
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
		let _ = &model_for_pricing;
		let mut message = format_provider_error(&normalized, Some(&format!("{} API error", model.provider)));
		if message.contains("subscription_sharing_usage_limit_exceeded") {
			message.push_str(&format!("\nCheck your ChatGPT usage: {CHATGPT_USAGE_URL}"));
		} else if message.contains("subscription_sharing_workplace_individual_usage_limit_exceeded") {
			message.push_str(&format!("\n{CHATGPT_WORKSPACE_LIMIT_HINT}"));
		}
		message
	})?;

	if options
		.stream
		.cancel
		.as_ref()
		.is_some_and(CancellationToken::is_cancelled)
	{
		return Err(String::from("Request was aborted"));
	}
	if output.stop_reason == StopReason::Pending {
		return Err(String::from("OpenAI Responses stream ended without a stop reason"));
	}
	if matches!(output.stop_reason, StopReason::Aborted | StopReason::Error) {
		return Err(output
			.error_message
			.clone()
			.unwrap_or_else(|| String::from("An unknown error occurred")));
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

/// `streamSimple` for OpenAI Responses: maps a thinking level onto `reasoning_effort`.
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
			Some(OpenAIResponsesOptions {
				stream: base,
				..Default::default()
			}),
		);
	};
	let api_key = options.stream.api_key.clone();
	let base = build_base_options(model, context, Some(&options), api_key.as_deref());
	let clamped = options
		.reasoning
		.map(|reasoning| clamp_thinking_level(model, level(reasoning)));
	let reasoning_effort = clamped
		.filter(|level| *level != ModelThinkingLevel::Off)
		.map(|level| level_name(level).to_string());
	stream(
		model,
		context,
		Some(OpenAIResponsesOptions {
			stream: base,
			reasoning_effort,
			..OpenAIResponsesOptions::default()
		}),
	)
}

fn level(reasoning: ThinkingLevel) -> ModelThinkingLevel {
	match reasoning {
		ThinkingLevel::Minimal => ModelThinkingLevel::Minimal,
		ThinkingLevel::Low => ModelThinkingLevel::Low,
		ThinkingLevel::Medium => ModelThinkingLevel::Medium,
		ThinkingLevel::High => ModelThinkingLevel::High,
		ThinkingLevel::Xhigh => ModelThinkingLevel::Xhigh,
		ThinkingLevel::Max => ModelThinkingLevel::Max,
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
