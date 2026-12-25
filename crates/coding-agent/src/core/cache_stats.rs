//! Port of `packages/coding-agent/src/core/cache-stats.ts`.

use rusty_ai::types::{AssistantMessage, Usage};
use serde_json::Value;

use crate::core::session_manager::SessionEntry;

/// Prompt-cache TTL: idle gaps longer than this are worth mentioning as the
/// likely cause of a miss. Anthropic's default cache TTL is 5 minutes.
pub const CACHE_TTL_MS: i64 = 5 * 60 * 1000;

/// Per-turn misses at or below this are cache breakpoint granularity noise.
const NOISE_FLOOR_TOKENS: f64 = 1024.0;

/// A counted cache miss on a single assistant message.
#[derive(Debug, Clone, PartialEq)]
pub struct CacheMiss {
	pub missed_tokens: f64,
	pub missed_cost: f64,
	pub idle_ms: i64,
	pub model_changed: bool,
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct CacheWasteTotals {
	pub missed_tokens: f64,
	pub missed_cost: f64,
	pub miss_count: usize,
}

/// Minimal pricing lookup, satisfied by `ModelRuntime`. Cost is $/million tokens.
pub trait ModelPriceSource {
	fn cache_read_price(&self, provider: &str, model_id: &str) -> Option<f64>;
}

#[derive(Debug, Clone)]
struct PreviousRequest {
	prompt_tokens: f64,
	model_key: String,
	timestamp: i64,
	reported_cache: bool,
}

fn prompt_tokens(usage: &Usage) -> f64 {
	usage.input + usage.cache_read + usage.cache_write
}

fn served_model_key(message: &AssistantMessage) -> String {
	format!(
		"{}/{}",
		message.provider,
		message.response_model.as_deref().unwrap_or(&message.model)
	)
}

fn detect_miss(
	prev: Option<&PreviousRequest>,
	message: &AssistantMessage,
	models: &dyn ModelPriceSource,
) -> Option<CacheMiss> {
	let usage = &message.usage;
	let tokens = prompt_tokens(usage);
	let prev = prev?;
	if tokens <= 0.0 || (usage.cache_read + usage.cache_write == 0.0 && !prev.reported_cache) {
		return None;
	}
	let missed_tokens = prev.prompt_tokens.min(tokens) - usage.cache_read;
	if missed_tokens <= NOISE_FLOOR_TOKENS {
		return None;
	}
	let paid_tokens = usage.input + usage.cache_write;
	let paid_per_token = if paid_tokens > 0.0 {
		(usage.cost.input + usage.cost.cache_write) / paid_tokens
	} else {
		0.0
	};
	let read_per_token = if usage.cache_read > 0.0 {
		usage.cost.cache_read / usage.cache_read
	} else {
		models
			.cache_read_price(&message.provider, &message.model)
			.unwrap_or(0.0)
			/ 1_000_000.0
	};
	Some(CacheMiss {
		missed_tokens,
		missed_cost: missed_tokens * (paid_per_token - read_per_token).max(0.0),
		idle_ms: (message.timestamp - prev.timestamp).max(0),
		model_changed: served_model_key(message) != prev.model_key,
	})
}

fn as_previous_request(message: &AssistantMessage, reported_cache: bool) -> Option<PreviousRequest> {
	let usage = &message.usage;
	let tokens = prompt_tokens(usage);
	if tokens <= 0.0 {
		return None;
	}
	Some(PreviousRequest {
		prompt_tokens: tokens,
		model_key: served_model_key(message),
		timestamp: message.timestamp,
		reported_cache: reported_cache || usage.cache_read + usage.cache_write > 0.0,
	})
}

struct ScanResult {
	prev: Option<PreviousRequest>,
	totals: CacheWasteTotals,
	misses: Vec<(usize, CacheMiss)>,
}

fn entry_type(entry: &SessionEntry) -> Option<&str> {
	entry.get("type").and_then(Value::as_str)
}

fn scan(entries: &[SessionEntry], models: &dyn ModelPriceSource) -> ScanResult {
	let mut prev: Option<PreviousRequest> = None;
	let mut totals = CacheWasteTotals::default();
	let mut misses = Vec::new();
	for (index, entry) in entries.iter().enumerate() {
		match entry_type(entry) {
			Some("compaction") | Some("branch_summary") => prev = None,
			Some("usage") if entry.get("kind").and_then(Value::as_str) == Some("cache_warm") => {
				if let Some(usage) = entry
					.get("usage")
					.and_then(|value| serde_json::from_value::<Usage>(value.clone()).ok())
				{
					let tokens = prompt_tokens(&usage);
					if tokens > 0.0 {
						prev = Some(PreviousRequest {
							prompt_tokens: tokens,
							model_key: format!(
								"{}/{}",
								entry.get("provider").and_then(Value::as_str).unwrap_or(""),
								entry.get("model").and_then(Value::as_str).unwrap_or("")
							),
							timestamp: entry
								.get("timestamp")
								.and_then(Value::as_str)
								.and_then(crate::utils::time::parse_iso_ms)
								.unwrap_or(0),
							reported_cache: true,
						});
					}
				}
			}
			Some("message") => {
				if entry
					.get("message")
					.and_then(|message| message.get("role"))
					.and_then(Value::as_str)
					!= Some("assistant")
				{
					continue;
				}
				let Ok(message) = entry
					.get("message")
					.cloned()
					.map(serde_json::from_value::<AssistantMessage>)
					.unwrap_or(Err(serde_json::Error::io(std::io::Error::other("missing message"))))
				else {
					continue;
				};
				if let Some(miss) = detect_miss(prev.as_ref(), &message, models) {
					totals.missed_tokens += miss.missed_tokens;
					totals.missed_cost += miss.missed_cost;
					totals.miss_count += 1;
					misses.push((index, miss));
				}
				let reported = prev.as_ref().is_some_and(|previous| previous.reported_cache);
				if let Some(next) = as_previous_request(&message, reported) {
					prev = Some(next);
				}
			}
			_ => {}
		}
	}
	ScanResult { prev, totals, misses }
}

/// Cumulative cache waste across a session.
pub fn compute_cache_waste(entries: &[SessionEntry], models: &dyn ModelPriceSource) -> CacheWasteTotals {
	scan(entries, models).totals
}

/// All counted cache misses, with the entry index that paid for each.
pub fn collect_cache_misses(entries: &[SessionEntry], models: &dyn ModelPriceSource) -> Vec<(usize, CacheMiss)> {
	scan(entries, models).misses
}

/// Detect a cache miss on a just-completed assistant message.
pub fn detect_cache_miss(
	entries: &[SessionEntry],
	message: &AssistantMessage,
	models: &dyn ModelPriceSource,
) -> Option<CacheMiss> {
	let scan = scan(entries, models);
	detect_miss(scan.prev.as_ref(), message, models)
}

#[cfg(test)]
mod tests {
	use rusty_ai::types::AssistantMessage;

	use super::*;

	struct Prices;
	impl ModelPriceSource for Prices {
		fn cache_read_price(&self, _provider: &str, _model_id: &str) -> Option<f64> {
			Some(0.3)
		}
	}

	fn assistant(input: f64, cache_read: f64, timestamp: i64) -> AssistantMessage {
		let value = serde_json::json!({
			"role": "assistant",
			"content": [],
			"api": "test",
			"provider": "anthropic",
			"model": "m",
			"usage": {
				"input": input,
				"output": 0,
				"cacheRead": cache_read,
				"cacheWrite": 0,
				"totalTokens": 0,
				"cost": {"input": 0, "output": 0, "cacheRead": 0, "cacheWrite": 0, "total": 0}
			},
			"stopReason": "stop",
			"timestamp": timestamp
		});
		serde_json::from_value(value).expect("assistant message parses")
	}

	fn message_entry(message: AssistantMessage) -> SessionEntry {
		serde_json::json!({"type": "message", "message": message})
			.as_object()
			.unwrap()
			.clone()
	}

	#[test]
	fn counts_large_misses_above_noise_floor() {
		let entries = vec![message_entry(assistant(10_000.0, 0.0, 0))];
		let message = assistant(12_000.0, 1_000.0, 6 * 60 * 1000);
		let miss = detect_cache_miss(&entries, &message, &Prices).unwrap();
		assert_eq!(miss.missed_tokens, 9_000.0);
		assert!(miss.idle_ms > 0);
	}

	#[test]
	fn ignores_small_misses_and_first_turn() {
		let entries = vec![message_entry(assistant(10_000.0, 0.0, 0))];
		let small = assistant(10_500.0, 9_800.0, 1);
		assert!(detect_cache_miss(&entries, &small, &Prices).is_none());
		assert!(detect_cache_miss(&[], &assistant(1.0, 0.0, 0), &Prices).is_none());
	}
}
