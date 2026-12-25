//! Port of `packages/ai/src/utils/openrouter-cost.ts` and `openrouter-finish-reason.ts`.

use crate::types::{AssistantMessage, StopReason, Usage};

#[derive(Clone, Debug, Default)]
pub struct OpenRouterUsageAccounting {
	pub cost: Option<f64>,
	pub is_byok: Option<bool>,
	pub cost_details: Option<OpenRouterCostDetails>,
}

#[derive(Clone, Debug, Default)]
pub struct OpenRouterCostDetails {
	pub upstream_inference_cost: Option<f64>,
	pub upstream_inference_prompt_cost: Option<f64>,
	pub upstream_inference_completions_cost: Option<f64>,
	pub server_tool_cost: Option<f64>,
}

fn is_valid_cost(value: Option<f64>) -> Option<f64> {
	value.filter(|value| value.is_finite() && *value >= 0.0)
}

/// OpenRouter by provider ID, which survives baseUrl overrides, or by host.
pub fn is_openrouter_model(provider: &str, base_url: &str) -> bool {
	provider == "openrouter" || base_url.contains("openrouter.ai")
}

/// Replace the catalog total with OpenRouter's billed cost when the response has complete accounting.
pub fn apply_open_router_reported_cost(usage: &mut Usage, reported: &OpenRouterUsageAccounting) {
	let Some(cost) = is_valid_cost(reported.cost) else {
		return;
	};
	match reported.is_byok {
		Some(false) => {
			usage.cost.total = cost;
			usage.cost.total_from_provider = Some(true);
		}
		Some(true) => {
			let Some(details) = &reported.cost_details else { return };
			let upstream = match is_valid_cost(details.upstream_inference_cost) {
				Some(value) => value,
				None => {
					let (Some(prompt), Some(completions)) = (
						is_valid_cost(details.upstream_inference_prompt_cost),
						is_valid_cost(details.upstream_inference_completions_cost),
					) else {
						return;
					};
					prompt + completions
				}
			};
			usage.cost.total = cost + upstream;
			usage.cost.total_from_provider = Some(true);
		}
		None => {}
	}
}

/// Returns OpenRouter's `native_finish_reason` from a streamed choice, when present.
pub fn read_open_router_native_finish_reason(choice: &serde_json::Value) -> Option<String> {
	choice
		.get("native_finish_reason")
		.and_then(|value| value.as_str())
		.filter(|value| !value.is_empty())
		.map(String::from)
}

/// Record a native finish reason that differs from the normalized one.
pub fn apply_open_router_native_finish_reason(
	message: &mut AssistantMessage,
	finish_reason: &str,
	native_reason: &str,
) {
	if native_reason == finish_reason {
		return;
	}
	message.raw_stop_reason = Some(format!("{finish_reason}.{native_reason}"));
	if message.stop_reason == StopReason::Error {
		if let Some(error_message) = message.error_message.as_mut() {
			error_message.push_str(&format!(" (native_finish_reason: {native_reason})"));
		}
	}
}

/// Turn an OpenRouter `stop` with `native_finish_reason: "MALFORMED_RESPONSE"` and no visible
/// output into a retryable error.
pub fn flag_open_router_empty_stop(message: &mut AssistantMessage, native_reason: &str) {
	if message.stop_reason != StopReason::Stop || native_reason.to_lowercase() != "malformed_response" {
		return;
	}
	let has_visible_output = message.content.iter().any(|block| match block {
		crate::types::ContentBlock::ToolCall(_) => true,
		crate::types::ContentBlock::Text(text) => !text.text.trim().is_empty(),
		_ => false,
	});
	if has_visible_output {
		return;
	}
	message.stop_reason = StopReason::Error;
	message.error_message = Some(format!(
		"OpenRouter returned an empty response (native_finish_reason: {native_reason})"
	));
}
