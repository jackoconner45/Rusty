//! Port of `packages/ai/src/providers/openrouter-api.ts`.

use serde::{Deserialize, Serialize};

use crate::model_schema::{ModelCost, ModelCostTier};

/// OpenRouter's per-token prices, as decimal strings.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct OpenRouterPricing {
	pub prompt: Option<String>,
	pub completion: Option<String>,
	pub input_cache_read: Option<String>,
	pub input_cache_write: Option<String>,
	pub image_output: Option<String>,
	pub overrides: Option<Vec<OpenRouterPricingOverride>>,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct OpenRouterPricingOverride {
	pub min_prompt_tokens: Option<f64>,
	pub utc_start: Option<f64>,
	pub utc_end: Option<f64>,
	pub utc_days: Option<Vec<String>>,
	pub prompt: Option<String>,
	pub completion: Option<String>,
	pub input_cache_read: Option<String>,
	pub input_cache_write: Option<String>,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct OpenRouterTopProvider {
	pub context_length: Option<f64>,
	pub max_completion_tokens: Option<f64>,
}

/// The fields pi reads from a model in OpenRouter's `GET /models` and `GET /models/user`.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct OpenRouterModel {
	pub id: String,
	pub context_length: Option<f64>,
	pub top_provider: Option<OpenRouterTopProvider>,
	pub pricing: Option<OpenRouterPricing>,
}

fn parse_float_prefix(value: &str) -> Option<f64> {
	let trimmed = value.trim_start();
	let bytes = trimmed.as_bytes();
	let mut index = 0;
	if index < bytes.len() && (bytes[index] == b'+' || bytes[index] == b'-') {
		index += 1;
	}
	let mut digits = 0;
	while index < bytes.len() && bytes[index].is_ascii_digit() {
		index += 1;
		digits += 1;
	}
	if index < bytes.len() && bytes[index] == b'.' {
		index += 1;
		while index < bytes.len() && bytes[index].is_ascii_digit() {
			index += 1;
			digits += 1;
		}
	}
	if digits == 0 {
		return None;
	}
	if index < bytes.len() && (bytes[index] == b'e' || bytes[index] == b'E') {
		let exponent_start = index;
		index += 1;
		if index < bytes.len() && (bytes[index] == b'+' || bytes[index] == b'-') {
			index += 1;
		}
		let mut exp_digits = 0;
		while index < bytes.len() && bytes[index].is_ascii_digit() {
			index += 1;
			exp_digits += 1;
		}
		if exp_digits == 0 {
			index = exponent_start;
		}
	}
	trimmed[..index].parse::<f64>().ok()
}

fn per_million(value: Option<&String>, fallback: f64) -> f64 {
	let Some(per_token) = value
		.and_then(|value| parse_float_prefix(value))
		.filter(|value| *value >= 0.0)
	else {
		return fallback;
	};
	let scaled = per_token * 1_000_000.0;
	(scaled * 1_000_000.0).round() / 1_000_000.0
}

/// Convert OpenRouter's $/token prices to pi's $/1M tokens.
pub fn open_router_cost(pricing: Option<&OpenRouterPricing>) -> ModelCost {
	let base = ModelCost {
		input: per_million(pricing.and_then(|pricing| pricing.prompt.as_ref()), 0.0),
		output: per_million(pricing.and_then(|pricing| pricing.completion.as_ref()), 0.0),
		cache_read: per_million(pricing.and_then(|pricing| pricing.input_cache_read.as_ref()), 0.0),
		cache_write: per_million(pricing.and_then(|pricing| pricing.input_cache_write.as_ref()), 0.0),
		..ModelCost::default()
	};
	let Some(overrides) = pricing.and_then(|pricing| pricing.overrides.as_ref()) else {
		return base;
	};
	let tiers: Vec<ModelCostTier> = overrides
		.iter()
		.filter(|override_| {
			override_.min_prompt_tokens.is_some()
				&& override_.utc_start.is_none()
				&& override_.utc_end.is_none()
				&& override_.utc_days.is_none()
		})
		.map(|override_| ModelCostTier {
			input_tokens_above: override_.min_prompt_tokens.unwrap_or(0.0),
			input: per_million(override_.prompt.as_ref(), base.input),
			output: per_million(override_.completion.as_ref(), base.output),
			cache_read: per_million(override_.input_cache_read.as_ref(), base.cache_read),
			cache_write: per_million(override_.input_cache_write.as_ref(), base.cache_write),
		})
		.collect();
	if tiers.is_empty() {
		base
	} else {
		ModelCost {
			tiers: Some(tiers),
			..base
		}
	}
}

/// `open_router_cost` for image models, adding `image_output` as `imageOutput`.
pub fn open_router_image_cost(pricing: Option<&OpenRouterPricing>) -> ModelCost {
	let cost = open_router_cost(pricing);
	match pricing.and_then(|pricing| pricing.image_output.as_ref()) {
		None => cost,
		Some(image_output) => {
			let output = cost.output;
			ModelCost {
				image_output: Some(per_million(Some(image_output), output)),
				..cost
			}
		}
	}
}
