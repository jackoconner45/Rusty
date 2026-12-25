//! Port of `packages/coding-agent/src/core/usage-totals.ts`.

use rusty_ai::types::{Usage, UsageCost};
use serde_json::Value;

use crate::core::session_manager::SessionEntry;

#[derive(Debug, Clone, Default, PartialEq)]
pub struct UsageTotals {
	pub input: f64,
	pub output: f64,
	pub cache_read: f64,
	pub cache_write: f64,
	pub cost: f64,
}

pub fn create_usage_totals() -> UsageTotals {
	UsageTotals::default()
}

pub fn add_usage_to_totals(totals: &mut UsageTotals, usage: &Usage) {
	totals.input += usage.input;
	totals.output += usage.output;
	totals.cache_read += usage.cache_read;
	totals.cache_write += usage.cache_write;
	totals.cost += usage.cost.total;
}

fn optional_sum(first: Option<f64>, second: Option<f64>) -> Option<f64> {
	match (first, second) {
		(None, None) => None,
		(a, b) => Some(a.unwrap_or(0.0) + b.unwrap_or(0.0)),
	}
}

/// Sum of two usages, keeping the optional token splits when either side reports them.
pub fn combine_usage(first: &Usage, second: &Usage) -> Usage {
	Usage {
		input: first.input + second.input,
		output: first.output + second.output,
		cache_read: first.cache_read + second.cache_read,
		cache_write: first.cache_write + second.cache_write,
		cache_write1h: optional_sum(first.cache_write1h, second.cache_write1h),
		reasoning: optional_sum(first.reasoning, second.reasoning),
		image_output: optional_sum(first.image_output, second.image_output),
		total_tokens: first.total_tokens + second.total_tokens,
		cost: UsageCost {
			input: first.cost.input + second.cost.input,
			output: first.cost.output + second.cost.output,
			cache_read: first.cost.cache_read + second.cost.cache_read,
			cache_write: first.cost.cache_write + second.cost.cache_write,
			total: first.cost.total + second.cost.total,
			total_from_provider: if first.cost.total_from_provider == Some(true)
				&& second.cost.total_from_provider == Some(true)
			{
				Some(true)
			} else {
				None
			},
		},
	}
}

#[derive(Debug, Clone, PartialEq)]
pub struct UsageCostBreakdownEntry {
	pub key: String,
	pub cost: f64,
	pub tokens: f64,
}

fn usage_from_entry(entry: &SessionEntry) -> Option<(Option<String>, Usage)> {
	let value = entry.get("usage")?;
	let usage: Usage = serde_json::from_value(value.clone()).ok()?;
	let model = entry
		.get("provider")
		.and_then(Value::as_str)
		.zip(entry.get("model").and_then(Value::as_str))
		.map(|(provider, model)| format!("{provider}/{model}"));
	Some((model, usage))
}

/// Group model-attributed usage by model and all other usage into a separate bucket.
pub fn get_usage_cost_breakdown(entries: &[SessionEntry]) -> Vec<UsageCostBreakdownEntry> {
	let mut totals: Vec<(String, UsageTotals)> = Vec::new();
	for entry in entries {
		if entry.get("type").and_then(Value::as_str) != Some("message") {
			continue;
		}
		let Some((model, usage)) = usage_from_entry(entry) else {
			continue;
		};
		let key = model.unwrap_or_else(|| "other".to_string());
		let totals_entry = match totals.iter_mut().find(|(existing, _)| *existing == key) {
			Some((_, totals)) => totals,
			None => {
				totals.push((key.clone(), UsageTotals::default()));
				&mut totals.last_mut().expect("just pushed").1
			}
		};
		add_usage_to_totals(totals_entry, &usage);
	}
	totals
		.into_iter()
		.map(|(key, totals)| UsageCostBreakdownEntry {
			key,
			cost: totals.cost,
			tokens: totals.input + totals.output + totals.cache_read + totals.cache_write,
		})
		.collect()
}

#[cfg(test)]
mod tests {
	use super::*;

	fn usage(input: f64, output: f64, cost: f64) -> Usage {
		Usage {
			input,
			output,
			cost: UsageCost {
				total: cost,
				..Default::default()
			},
			total_tokens: input + output,
			..Usage::zero()
		}
	}

	#[test]
	fn combines_optional_splits() {
		let mut first = usage(1.0, 2.0, 0.5);
		first.cache_write1h = Some(3.0);
		let second = usage(4.0, 5.0, 1.5);
		let combined = combine_usage(&first, &second);
		assert_eq!(combined.input, 5.0);
		assert_eq!(combined.cache_write1h, Some(3.0));
		assert_eq!(combined.reasoning, None);
		assert_eq!(combined.cost.total, 2.0);
	}

	#[test]
	fn totals_accumulate() {
		let mut totals = create_usage_totals();
		add_usage_to_totals(&mut totals, &usage(1.0, 1.0, 0.25));
		add_usage_to_totals(&mut totals, &usage(2.0, 2.0, 0.75));
		assert_eq!(totals.input, 3.0);
		assert_eq!(totals.cost, 1.0);
	}
}
