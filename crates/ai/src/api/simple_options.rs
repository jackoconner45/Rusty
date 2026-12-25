//! Port of `packages/ai/src/api/simple-options.ts`.

use crate::model_schema::{ModelThinkingLevel, ThinkingLevel};
use crate::models::clamp_thinking_level;
use crate::types::Model;
use crate::types::{SamplingParams, SimpleStreamOptions, StreamOptions, ThinkingBudgets, TranscriptContext};
use crate::utils::estimate::estimate_context_tokens;

const CONTEXT_SAFETY_TOKENS: f64 = 4096.0;
const CONTEXT_SAFETY_RATIO: f64 = 0.15;
const MIN_OUTPUT_WITH_RATIO_MARGIN: f64 = 32768.0;
const MIN_MAX_TOKENS: f64 = 1.0;

/// Fit maxTokens into the context window, leaving room for a higher provider count.
pub fn clamp_max_tokens_to_context(model: &Model, context: &TranscriptContext, max_tokens: f64) -> f64 {
	if model.context_window <= 0.0 {
		return max_tokens.max(MIN_MAX_TOKENS);
	}
	let input = estimate_context_tokens(context).tokens;
	let margin = CONTEXT_SAFETY_TOKENS.max((input * CONTEXT_SAFETY_RATIO).ceil());
	let mut room = model.context_window - input - margin;
	if room < MIN_OUTPUT_WITH_RATIO_MARGIN {
		room = MIN_OUTPUT_WITH_RATIO_MARGIN.min(model.context_window - input - CONTEXT_SAFETY_TOKENS);
	}
	max_tokens.min(room.max(MIN_MAX_TOKENS))
}

/// Merge model sampling params with per-thinking-level and per-request params.
pub fn resolve_sampling_params(
	model: &Model,
	thinking_level: ModelThinkingLevel,
	request_params: Option<&SamplingParams>,
) -> Option<SamplingParams> {
	let effective = clamp_thinking_level(model, thinking_level);
	let level_params = model
		.sampling_params_by_thinking_level
		.as_ref()
		.and_then(|params| params.get(&effective));
	if model.sampling_params.is_none() && level_params.is_none() && request_params.is_none() {
		return None;
	}
	let mut merged = SamplingParams::new();
	if let Some(params) = &model.sampling_params {
		merged.extend(params.clone());
	}
	if let Some(params) = level_params {
		merged.extend(params.clone());
	}
	if let Some(params) = request_params {
		merged.extend(params.clone());
	}
	Some(merged)
}

/// Base stream options derived from simple options.
pub fn build_base_options(
	model: &Model,
	context: &TranscriptContext,
	options: Option<&SimpleStreamOptions>,
	api_key: Option<&str>,
) -> StreamOptions {
	let sampling_params = resolve_sampling_params(
		model,
		options
			.and_then(|options| options.reasoning)
			.map(model_thinking_level)
			.unwrap_or(ModelThinkingLevel::Off),
		options.and_then(|options| options.stream.sampling_params.as_ref()),
	);
	let max_tokens = clamp_max_tokens_to_context(
		model,
		context,
		options
			.and_then(|options| options.stream.max_tokens)
			.unwrap_or(model.max_tokens),
	);
	let stream = options.map(|options| options.stream.clone()).unwrap_or_default();
	StreamOptions {
		temperature: stream.temperature,
		sampling_params,
		max_tokens: Some(max_tokens),
		api_key: api_key.map(String::from).or(stream.api_key),
		env: stream.env,
		headers: stream.headers,
		identity: stream.identity,
		timeout_ms: stream.timeout_ms,
		max_retries: stream.max_retries,
		max_retry_delay_ms: stream.max_retry_delay_ms,
		transport: stream.transport,
		cache_retention: stream.cache_retention,
		session_id: stream.session_id,
		disable_continuation: stream.disable_continuation,
		websocket_connect_timeout_ms: stream.websocket_connect_timeout_ms,
		metadata: stream.metadata,
		azure_api_version: stream.azure_api_version,
		azure_resource_name: stream.azure_resource_name,
		azure_base_url: stream.azure_base_url,
		azure_deployment_name: stream.azure_deployment_name,
		cancel: stream.cancel,
		telemetry: stream.telemetry,
		fetch: stream.fetch,
		on_payload: stream.on_payload,
		on_response: stream.on_response,
		on_provider_stream_event: stream.on_provider_stream_event,
		transform_headers: stream.transform_headers,
	}
}

fn model_thinking_level(level: ThinkingLevel) -> ModelThinkingLevel {
	match level {
		ThinkingLevel::Minimal => ModelThinkingLevel::Minimal,
		ThinkingLevel::Low => ModelThinkingLevel::Low,
		ThinkingLevel::Medium => ModelThinkingLevel::Medium,
		ThinkingLevel::High => ModelThinkingLevel::High,
		ThinkingLevel::Xhigh => ModelThinkingLevel::Xhigh,
		ThinkingLevel::Max => ModelThinkingLevel::Max,
	}
}

/// Tokens always left for the answer when a thinking budget shares the response ceiling.
pub const MIN_ANSWER_TOKENS: f64 = 1024.0;

pub const DEFAULT_THINKING_BUDGETS: ThinkingBudgets = ThinkingBudgets {
	minimal: Some(1024),
	low: Some(2048),
	medium: Some(8192),
	high: Some(16384),
};

pub fn clamp_reasoning(effort: Option<ThinkingLevel>) -> Option<ThinkingLevel> {
	match effort {
		Some(ThinkingLevel::Xhigh) | Some(ThinkingLevel::Max) => Some(ThinkingLevel::High),
		other => other,
	}
}

pub fn thinking_budget_for_level(reasoning_level: ThinkingLevel, custom_budgets: Option<&ThinkingBudgets>) -> f64 {
	let level = clamp_reasoning(Some(reasoning_level)).unwrap_or(ThinkingLevel::High);
	let custom = custom_budgets.and_then(|budgets| match level {
		ThinkingLevel::Minimal => budgets.minimal,
		ThinkingLevel::Low => budgets.low,
		ThinkingLevel::Medium => budgets.medium,
		ThinkingLevel::High => budgets.high,
		_ => None,
	});
	custom.map(|value| value as f64).unwrap_or_else(|| match level {
		ThinkingLevel::Minimal => DEFAULT_THINKING_BUDGETS.minimal.unwrap_or(1024) as f64,
		ThinkingLevel::Low => DEFAULT_THINKING_BUDGETS.low.unwrap_or(2048) as f64,
		ThinkingLevel::Medium => DEFAULT_THINKING_BUDGETS.medium.unwrap_or(8192) as f64,
		_ => DEFAULT_THINKING_BUDGETS.high.unwrap_or(16384) as f64,
	})
}

/// Cap a thinking budget so at least `MIN_ANSWER_TOKENS` remain under a shared ceiling.
pub fn clamp_thinking_budget_to_answer_room(thinking_budget: f64, ceiling: f64) -> f64 {
	thinking_budget.min((ceiling - MIN_ANSWER_TOKENS).max(0.0))
}

/// Adjust max tokens and thinking budget for a reasoning level.
pub fn adjust_max_tokens_for_thinking(
	base_max_tokens: Option<f64>,
	model_max_tokens: f64,
	reasoning_level: ThinkingLevel,
	custom_budgets: Option<&ThinkingBudgets>,
) -> (f64, f64) {
	let mut thinking_budget = thinking_budget_for_level(reasoning_level, custom_budgets);
	let max_tokens = match base_max_tokens {
		None => model_max_tokens,
		Some(base) => (base + thinking_budget).min(model_max_tokens),
	};
	if max_tokens <= thinking_budget {
		thinking_budget = clamp_thinking_budget_to_answer_room(thinking_budget, max_tokens);
	}
	(max_tokens, thinking_budget)
}
