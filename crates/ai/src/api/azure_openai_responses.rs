//! Port of `packages/ai/src/api/azure-openai-responses.ts` and `azure-openai-config.ts`.

#![allow(
	clippy::collapsible_if,
	clippy::type_complexity,
	clippy::large_enum_variant,
	clippy::manual_map,
	clippy::unnecessary_filter_map
)]

use std::collections::BTreeMap;

use serde_json::{Map, Value, json};
use tokio_util::sync::CancellationToken;

use crate::api::constrained_sampling::create_grammar_tool_input_properties;
use crate::api::http::{ProviderHttpError, RetryOptions, send_with_retry};
use crate::api::openai_prompt_cache::clamp_open_ai_prompt_cache_key;
use crate::api::openai_responses_shared::{
	ResponsesPromptOptions, ResponsesStreamOptions, prepare_responses_prompt, process_responses_stream,
};
use crate::api::simple_options::{build_base_options, resolve_sampling_params};
use crate::model_schema::ModelThinkingLevel;
use crate::models::clamp_thinking_level;
use crate::types::{
	AssistantMessage, AssistantMessageEvent, ErrorReason, Model, SimpleStreamOptions, StopReason, StreamOptions,
	TranscriptContext, Usage,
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

const AZURE_TOOL_CALL_PROVIDERS: [&str; 4] = ["openai", "openai-codex", "opencode", "azure"];
const OPENAI_RESPONSES_MIN_OUTPUT_TOKENS: f64 = 16.0;
const DEFAULT_AZURE_API_VERSION: &str = "v1";

#[derive(Clone, Debug, Default)]
pub struct AzureOpenAIResponsesOptions {
	pub stream: StreamOptions,
	pub reasoning_effort: Option<String>,
	pub tool_choice: Option<Value>,
	pub reasoning_summary: Option<String>,
	pub azure_api_version: Option<String>,
	pub azure_resource_name: Option<String>,
	pub azure_base_url: Option<String>,
	pub azure_deployment_name: Option<String>,
}

fn js_number(value: f64) -> Value {
	if value.is_finite() && value.fract() == 0.0 && value.abs() < 9_007_199_254_740_992.0 {
		json!(value as i64)
	} else {
		json!(value)
	}
}

fn parse_deployment_name_map(value: Option<String>) -> BTreeMap<String, String> {
	let mut map = BTreeMap::new();
	let Some(value) = value else { return map };
	for entry in value.split(',') {
		let trimmed = entry.trim();
		if trimmed.is_empty() {
			continue;
		}
		let Some((model_id, deployment)) = trimmed.split_once('=') else {
			continue;
		};
		if model_id.is_empty() || deployment.is_empty() {
			continue;
		}
		map.insert(model_id.trim().to_string(), deployment.trim().to_string());
	}
	map
}

/// Azure deployment name for a model: explicit option, `AZURE_OPENAI_DEPLOYMENT_NAME_MAP`, then the id.
pub fn resolve_deployment_name(model: &Model, options: &AzureOpenAIResponsesOptions) -> String {
	if let Some(name) = options.azure_deployment_name.clone() {
		return name;
	}
	let mapped = parse_deployment_name_map(get_provider_env_value(
		"AZURE_OPENAI_DEPLOYMENT_NAME_MAP",
		options.stream.env.as_ref(),
	))
	.get(&model.id)
	.cloned();
	mapped.unwrap_or_else(|| model.id.clone())
}

fn normalize_azure_base_url(base_url: &str) -> Result<String, String> {
	let trimmed = base_url.trim().trim_end_matches('/');
	let mut url = reqwest::Url::parse(trimmed).map_err(|_| format!("Invalid Azure OpenAI base URL: {base_url}"))?;
	let host = url.host_str().unwrap_or_default().to_string();
	let is_azure_host = host.ends_with(".openai.azure.com")
		|| host.ends_with(".cognitiveservices.azure.com")
		|| host.ends_with(".ai.azure.com");
	let normalized_path = url.path().trim_end_matches('/').to_string();
	if is_azure_host && matches!(normalized_path.as_str(), "" | "/openai" | "/openai/v1/responses") {
		url.set_path("/openai/v1");
		url.set_query(None);
	}
	Ok(url.to_string().trim_end_matches('/').to_string())
}

fn build_default_base_url(resource_name: &str) -> String {
	format!("https://{resource_name}.openai.azure.com/openai/v1")
}

/// Resolve the Azure base URL: option, env, resource name, model base URL, then a loud error.
pub fn resolve_azure_base_url(model: &Model, options: &AzureOpenAIResponsesOptions) -> Result<String, String> {
	let base_url: Option<String> = options
		.azure_base_url
		.as_deref()
		.map(str::trim)
		.filter(|value| !value.is_empty())
		.map(str::to_string)
		.or_else(|| {
			get_provider_env_value("AZURE_OPENAI_BASE_URL", options.stream.env.as_ref())
				.map(|value| value.trim().to_string())
				.filter(|value| !value.is_empty())
		});
	let resource_name = options
		.azure_resource_name
		.clone()
		.or_else(|| get_provider_env_value("AZURE_OPENAI_RESOURCE_NAME", options.stream.env.as_ref()));
	let mut resolved = base_url;
	if resolved.is_none() {
		if let Some(resource_name) = resource_name {
			resolved = Some(build_default_base_url(&resource_name));
		}
	}
	if resolved.is_none() && !model.base_url.is_empty() {
		resolved = Some(model.base_url.clone());
	}
	let Some(resolved) = resolved else {
		return Err(String::from(
			"Azure OpenAI base URL is required. Set AZURE_OPENAI_BASE_URL or AZURE_OPENAI_RESOURCE_NAME, or pass azureBaseUrl, azureResourceName, or model.baseUrl.",
		));
	};
	normalize_azure_base_url(&resolved)
}

/// Resolved Azure endpoint: base URL and API version.
pub fn resolve_azure_config(model: &Model, options: &AzureOpenAIResponsesOptions) -> Result<(String, String), String> {
	let base_url = resolve_azure_base_url(model, options)?;
	let api_version = options
		.azure_api_version
		.clone()
		.or_else(|| get_provider_env_value("AZURE_OPENAI_API_VERSION", options.stream.env.as_ref()))
		.unwrap_or_else(|| DEFAULT_AZURE_API_VERSION.to_string());
	Ok((base_url, api_version))
}

fn thinking_level(name: &str) -> Option<ModelThinkingLevel> {
	match name {
		"off" => Some(ModelThinkingLevel::Off),
		"minimal" => Some(ModelThinkingLevel::Minimal),
		"low" => Some(ModelThinkingLevel::Low),
		"medium" => Some(ModelThinkingLevel::Medium),
		"high" => Some(ModelThinkingLevel::High),
		"xhigh" => Some(ModelThinkingLevel::Xhigh),
		"max" => Some(ModelThinkingLevel::Max),
		_ => None,
	}
}

/// Build the Azure OpenAI Responses request body.
pub fn build_params(
	model: &Model,
	context: &TranscriptContext,
	options: &AzureOpenAIResponsesOptions,
	deployment_name: &str,
	grammar_tool_input_properties: BTreeMap<String, String>,
) -> Value {
	let compat = model.compat.as_ref();
	let supports_additional_tools = compat
		.and_then(|compat| compat.supports_additional_tools)
		.unwrap_or(false);
	let supports_tool_search = compat.and_then(|compat| compat.supports_tool_search).unwrap_or(false);
	let prompt = prepare_responses_prompt(
		model,
		context,
		&AZURE_TOOL_CALL_PROVIDERS,
		&ResponsesPromptOptions {
			grammar_tool_input_properties,
			supports_mid_convo_system_messages: compat
				.and_then(|compat| compat.supports_mid_convo_system_messages)
				.unwrap_or(false),
			supports_additional_tools,
			supports_tool_search,
			supports_strict_mode: compat.and_then(|compat| compat.supports_strict_mode).unwrap_or(true),
			supports_open_ai_grammar_tools: compat
				.and_then(|compat| compat.supports_open_ai_grammar_tools)
				.unwrap_or(false),
			configuration_update_effort: None,
		},
	);

	let mut params = Map::new();
	params.insert(String::from("model"), json!(deployment_name));
	params.insert(String::from("input"), Value::Array(prompt.input));
	params.insert(String::from("stream"), json!(true));
	let prompt_cache_disabled = compat.and_then(|compat| compat.prompt_cache_key_mode.as_deref()) == Some("disabled");
	if !prompt_cache_disabled {
		if let Some(key) = clamp_open_ai_prompt_cache_key(options.stream.session_id.as_deref()) {
			params.insert(String::from("prompt_cache_key"), json!(key));
		}
	}
	params.insert(String::from("store"), json!(false));

	if let Some(max_tokens) = options.stream.max_tokens {
		params.insert(
			String::from("max_output_tokens"),
			js_number(max_tokens.max(OPENAI_RESPONSES_MIN_OUTPUT_TOKENS)),
		);
	}
	if let Some(temperature) = options.stream.temperature {
		params.insert(String::from("temperature"), js_number(temperature));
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
		if let Some(effort_name) = &reasoning_effort {
			let effort = if let Some(level) = options
				.reasoning_effort
				.as_deref()
				.and_then(thinking_level)
				.and_then(|level| model.thinking_level_map.as_ref().and_then(|map| map.get(level)))
				.flatten()
			{
				level.to_string()
			} else {
				effort_name.clone()
			};
			let mut reasoning = Map::new();
			reasoning.insert(String::from("effort"), json!(effort));
			reasoning.insert(
				String::from("summary"),
				json!(
					options
						.reasoning_summary
						.clone()
						.filter(|summary| !summary.is_empty())
						.unwrap_or_else(|| String::from("auto"))
				),
			);
			params.insert(String::from("reasoning"), Value::Object(reasoning));
			params.insert(String::from("include"), json!(["reasoning.encrypted_content"]));
		} else if model
			.thinking_level_map
			.as_ref()
			.and_then(|map| map.get(ModelThinkingLevel::Off))
			!= Some(None)
		{
			let effort = model
				.thinking_level_map
				.as_ref()
				.and_then(|map| map.get(ModelThinkingLevel::Off))
				.flatten()
				.unwrap_or("none")
				.to_string();
			params.insert(String::from("reasoning"), json!({ "effort": effort }));
		}
	}

	let sampling_level = reasoning_effort
		.as_deref()
		.and_then(thinking_level)
		.unwrap_or(ModelThinkingLevel::Off);
	if let Some(sampling_params) =
		resolve_sampling_params(model, sampling_level, options.stream.sampling_params.as_ref())
	{
		for (key, value) in sampling_params {
			params.insert(key, value);
		}
	}

	Value::Object(params)
}

fn build_headers(model: &Model, options: &AzureOpenAIResponsesOptions, api_key: &str) -> BTreeMap<String, String> {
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
	headers.insert(String::from("api-key"), api_key.to_string());
	headers
}

fn format_azure_error(error: &ProviderHttpError) -> String {
	let (status, body) = match error.status {
		Some(status) => {
			let prefix = format!("{status}: ");
			let body = error.message.strip_prefix(&prefix).unwrap_or(&error.message);
			(Some(status), Some(body))
		}
		None => (None, None),
	};
	let normalized = normalize_provider_error(status, body, &error.message);
	format_provider_error(&normalized, Some("Azure OpenAI API error"))
}

pub fn stream(
	model: &Model,
	context: &TranscriptContext,
	options: Option<AzureOpenAIResponsesOptions>,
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
	options: &AzureOpenAIResponsesOptions,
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
	let deployment_name = resolve_deployment_name(model, options);
	let api_key = options
		.stream
		.api_key
		.clone()
		.filter(|key| !key.is_empty())
		.ok_or_else(|| format!("No API key for provider: {}", model.provider))?;
	let (base_url, api_version) = resolve_azure_config(model, options)?;
	let grammar_properties = create_grammar_tool_input_properties(
		Some(&get_declared_tools(&normalized_context.messages)),
		model
			.compat
			.as_ref()
			.and_then(|compat| compat.supports_open_ai_grammar_tools)
			.unwrap_or(false),
	)?;
	let params = build_params(
		model,
		&normalized_context,
		options,
		&deployment_name,
		grammar_properties.clone(),
	);
	let params = options.stream.transform_payload(model, params).await?;
	let headers = build_headers(model, options, &api_key);
	let url = format!("{base_url}/responses?api-version={api_version}");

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
	.map_err(|error| format_azure_error(&error))?;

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

	process_responses_stream(
		events,
		&mut output,
		sender,
		model,
		&ResponsesStreamOptions {
			service_tier: None,
			grammar_tool_input_properties: grammar_properties,
		},
		None,
	)
	.map_err(|error| {
		let normalized = normalize_provider_error(None, None, &error);
		format_provider_error(&normalized, Some("Azure OpenAI API error"))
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
		return Err(String::from(
			"Azure OpenAI Responses stream ended without a stop reason",
		));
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
			StopReason::Deferred => crate::types::DoneReason::Deferred,
			_ => crate::types::DoneReason::Stop,
		},
		message: output.clone(),
	});
	sender.end(None);
	Ok(())
}

/// `streamSimple` for Azure OpenAI Responses: maps a thinking level onto `reasoning_effort`.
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
			Some(AzureOpenAIResponsesOptions {
				stream: base,
				..AzureOpenAIResponsesOptions::default()
			}),
		);
	};
	let api_key = options.stream.api_key.clone();
	let base = build_base_options(model, context, Some(&options), api_key.as_deref());
	let tool_choice = options.tool_choice.as_ref().map(|choice| match choice {
		crate::types::ToolChoice::Auto => json!("auto"),
		crate::types::ToolChoice::None => json!("none"),
	});
	let clamped = options
		.reasoning
		.map(|reasoning| clamp_thinking_level(model, crate::api::google_shared::model_thinking_level(reasoning)));
	let reasoning_effort = clamped.filter(|level| *level != ModelThinkingLevel::Off).map(|level| {
		match level {
			ModelThinkingLevel::Minimal => "minimal",
			ModelThinkingLevel::Low => "low",
			ModelThinkingLevel::Medium => "medium",
			ModelThinkingLevel::High => "high",
			ModelThinkingLevel::Xhigh => "xhigh",
			ModelThinkingLevel::Max => "max",
			ModelThinkingLevel::Off => "off",
		}
		.to_string()
	});
	stream(
		model,
		context,
		Some(AzureOpenAIResponsesOptions {
			stream: base,
			reasoning_effort,
			tool_choice,
			..AzureOpenAIResponsesOptions::default()
		}),
	)
}
