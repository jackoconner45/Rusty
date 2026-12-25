//! Port of `packages/ai/src/api/openrouter-images-shared.ts`.

use serde_json::Value;

use crate::models::calculate_cost;
use crate::types::{AssistantImages, ContentBlock, ImageContent, Model, Usage};
use crate::utils::openrouter::{OpenRouterCostDetails, OpenRouterUsageAccounting, apply_open_router_reported_cost};

pub fn fail_image_result(mut output: AssistantImages, message: impl Into<String>) -> AssistantImages {
	output.stop_reason = crate::types::ImagesStopReason::Error;
	output.error_message = Some(message.into());
	output
}

pub fn finite_non_negative(value: Option<&Value>) -> f64 {
	value
		.and_then(Value::as_f64)
		.filter(|value| value.is_finite() && *value >= 0.0)
		.unwrap_or(0.0)
}

pub fn parse_open_router_error(value: Option<&Value>) -> Option<String> {
	let value = value?;
	if !value.is_object() {
		return None;
	}
	if let Some(message) = value
		.get("message")
		.and_then(Value::as_str)
		.filter(|message| !message.trim().is_empty())
	{
		return Some(message.trim().to_string());
	}
	if let Some(code) = value.get("code").filter(|code| code.is_string() || code.is_number()) {
		let code = code.as_str().map(str::to_string).unwrap_or_else(|| code.to_string());
		if !code.trim().is_empty() {
			return Some(format!("Provider error ({})", code.trim()));
		}
	}
	None
}

pub fn parse_data_url(value: &str) -> Option<ImageContent> {
	let rest = value.strip_prefix("data:")?;
	let (mime_type, data) = rest.split_once(";base64,")?;
	if mime_type.is_empty() || data.is_empty() {
		return None;
	}
	Some(ImageContent {
		data: data.to_string(),
		mime_type: mime_type.to_string(),
	})
}

pub fn parse_open_router_image_usage(
	value: Option<&Value>,
	model: &Model,
	allow_direct_cost_without_byok: bool,
) -> Option<Usage> {
	let value = value.filter(|value| value.is_object())?;
	let prompt_tokens = finite_non_negative(value.get("prompt_tokens"));
	let prompt_details = value.get("prompt_tokens_details").filter(|value| value.is_object());
	let reported_cached = finite_non_negative(prompt_details.and_then(|details| details.get("cached_tokens")));
	let cache_write = finite_non_negative(prompt_details.and_then(|details| details.get("cache_write_tokens")));
	let cache_read = if cache_write > 0.0 {
		(reported_cached - cache_write).max(0.0)
	} else {
		reported_cached
	};
	let input = (prompt_tokens - cache_read - cache_write).max(0.0);
	let output = finite_non_negative(value.get("completion_tokens"));
	let completion_details = value.get("completion_tokens_details").filter(|value| value.is_object());
	let reported_image_tokens = completion_details.and_then(|details| details.get("image_tokens"));
	let mut usage = Usage {
		input,
		output,
		cache_read,
		cache_write,
		reasoning: Some(finite_non_negative(
			completion_details.and_then(|details| details.get("reasoning_tokens")),
		)),
		image_output: reported_image_tokens
			.and_then(Value::as_f64)
			.filter(|value| value.is_finite() && *value >= 0.0),
		total_tokens: (input + output + cache_read + cache_write).max(finite_non_negative(value.get("total_tokens"))),
		..Usage::zero()
	};
	calculate_cost(model, &mut usage);
	if let Some(is_byok) = value.get("is_byok").and_then(Value::as_bool) {
		let cost_details = value
			.get("cost_details")
			.and_then(Value::as_object)
			.map(|details| OpenRouterCostDetails {
				upstream_inference_cost: details.get("upstream_inference_cost").and_then(Value::as_f64),
				upstream_inference_prompt_cost: details.get("upstream_inference_prompt_cost").and_then(Value::as_f64),
				upstream_inference_completions_cost: details
					.get("upstream_inference_completions_cost")
					.and_then(Value::as_f64),
				server_tool_cost: details.get("server_tool_cost").and_then(Value::as_f64),
			});
		apply_open_router_reported_cost(
			&mut usage,
			&OpenRouterUsageAccounting {
				cost: value.get("cost").and_then(Value::as_f64),
				is_byok: Some(is_byok),
				cost_details,
			},
		);
	} else if allow_direct_cost_without_byok {
		if let Some(cost) = value
			.get("cost")
			.and_then(Value::as_f64)
			.filter(|value| value.is_finite() && *value >= 0.0)
		{
			usage.cost.total = cost;
			usage.cost.total_from_provider = Some(true);
		}
	}
	Some(usage)
}

pub fn image_contents(output: &AssistantImages) -> Vec<&ImageContent> {
	output
		.output
		.iter()
		.filter_map(|block| match block {
			ContentBlock::Image(image) => Some(image),
			_ => None,
		})
		.collect()
}
