//! Port of `packages/ai/src/cache-warming.ts`.

use crate::model_schema::CacheRetention;
use crate::models::calculate_cost;
use crate::types::{Model, SimpleStreamOptions, Usage};
use crate::utils::provider_env::get_provider_env_value;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CacheWarmingAction {
	Warm,
	Stop,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CacheWarmingPhase {
	Streaming,
	Idle,
}

#[derive(Clone, Debug, PartialEq)]
pub struct CacheWarmingDecision {
	pub phase: CacheWarmingPhase,
	pub warm_cost: f64,
	pub miss_cost: f64,
	pub continuation_probability: f64,
	pub expected_savings: f64,
	pub economics_available: bool,
	pub action: CacheWarmingAction,
}

pub const CACHE_WARMING_MAX_AGE_MS: f64 = 60.0 * 60_000.0;
pub const CACHE_WARMING_MAX_IDLE_AGE_MS: f64 = 30.0 * 60_000.0;
pub const CACHE_WARMING_MINIMUM_EXPECTED_SAVINGS: f64 = 0.05;
pub const CACHE_WARMING_IDLE_CONTINUATION_PROBABILITY: f64 = 0.15;

pub fn get_cache_warming_delay_ms(ttl_ms: f64) -> Option<f64> {
	if ttl_ms <= 10_000.0 {
		return None;
	}
	Some((ttl_ms * 0.9).min(ttl_ms - 10_000.0).floor().max(1.0))
}

pub fn get_prompt_cache_ttl_ms(model: &Model, options: Option<&SimpleStreamOptions>) -> Option<f64> {
	let retention = options
		.and_then(|options| options.stream.cache_retention)
		.unwrap_or_else(|| {
			if get_provider_env_value(
				"RUSTY_CACHE_RETENTION",
				options.and_then(|options| options.stream.env.as_ref()),
			)
			.as_deref() == Some("long")
			{
				CacheRetention::Long
			} else {
				CacheRetention::Short
			}
		});
	if retention == CacheRetention::None {
		return None;
	}
	let prompt_cache = model.prompt_cache.as_ref()?;
	let seconds = match retention {
		CacheRetention::Long => prompt_cache.long,
		_ => prompt_cache.short,
	}?;
	Some(seconds * 1000.0)
}

pub fn is_cache_warming_replayable(model: &Model, options: Option<&SimpleStreamOptions>) -> bool {
	if options.and_then(|options| options.reasoning).is_none() || model.api != "anthropic-messages" {
		return true;
	}
	model.compat.as_ref().and_then(|compat| compat.force_adaptive_thinking) == Some(true)
}

pub fn get_cache_warming_request_options(
	options: &SimpleStreamOptions,
	cancel: tokio_util::sync::CancellationToken,
) -> SimpleStreamOptions {
	let mut options = options.clone();
	options.stream.max_tokens = Some(1.0);
	options.stream.disable_continuation = Some(true);
	options.stream.max_retries = Some(0);
	options.stream.cancel = Some(cancel);
	options
}

fn price(model: &Model, input: f64, output: f64, cache_read: f64, cache_write: f64) -> f64 {
	let usage = Usage {
		input,
		output,
		cache_read,
		cache_write,
		total_tokens: input + output + cache_read + cache_write,
		..Usage::zero()
	};
	let mut usage = usage;
	calculate_cost(model, &mut usage);
	usage.cost.total
}

pub fn evaluate_cache_warming(model: &Model, prompt_tokens: f64, phase: CacheWarmingPhase) -> CacheWarmingDecision {
	let cache_hit_cost = price(model, 0.0, 0.0, prompt_tokens, 0.0);
	let cache_miss_cost = if model.cost.cache_write > 0.0 {
		price(model, 0.0, 0.0, 0.0, prompt_tokens)
	} else {
		price(model, prompt_tokens, 0.0, 0.0, 0.0)
	};
	let warm_cost = price(model, 0.0, 1.0, prompt_tokens, 0.0);
	let miss_cost = (cache_miss_cost - cache_hit_cost).max(0.0);
	let continuation_probability = if phase == CacheWarmingPhase::Idle {
		CACHE_WARMING_IDLE_CONTINUATION_PROBABILITY
	} else {
		1.0
	};
	let economics_available = prompt_tokens > 0.0 && (cache_hit_cost > 0.0 || cache_miss_cost > 0.0);
	let expected_savings = continuation_probability * miss_cost - warm_cost;
	CacheWarmingDecision {
		phase,
		warm_cost,
		miss_cost,
		continuation_probability,
		expected_savings,
		economics_available,
		action: if expected_savings >= CACHE_WARMING_MINIMUM_EXPECTED_SAVINGS {
			CacheWarmingAction::Warm
		} else {
			CacheWarmingAction::Stop
		},
	}
}
