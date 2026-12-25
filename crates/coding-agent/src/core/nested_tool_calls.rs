//! Port of `packages/coding-agent/src/core/nested-tool-calls.ts` (recorder).

use std::time::Instant;

use rusty_ai::types::{NestedToolCallRecord, NestedToolCalls, Usage};
use serde_json::Value;

use crate::core::usage_totals::combine_usage;

pub const MAX_CALLS: usize = 256;
pub const MAX_ARGUMENT_BYTES_PER_CALL: usize = 8 * 1024;
pub const MAX_ARGUMENT_BYTES_TOTAL: usize = 32 * 1024;
pub const MAX_ERROR_CHARS: usize = 500;

/// What the nested calls of one model-issued tool call leave on its tool result message.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct NestedCallSummary {
	pub calls: Option<NestedToolCalls>,
	pub usage: Option<Usage>,
}

/// Collects nested calls of one model-issued tool call, including calls made by
/// nested tools.
#[derive(Debug, Default)]
pub struct NestedCallRecorder {
	calls: Vec<NestedToolCallRecord>,
	started_at: Vec<Option<Instant>>,
	complete: bool,
	argument_bytes: usize,
	usage: Option<Usage>,
}

impl NestedCallRecorder {
	pub fn new() -> Self {
		Self {
			complete: true,
			..Default::default()
		}
	}

	/// Record a call as it starts. Returns `None` when the call is dropped.
	pub fn start(&mut self, id: &str, name: &str, arguments: Option<&Value>) -> Option<usize> {
		if self.calls.len() >= MAX_CALLS {
			self.complete = false;
			return None;
		}
		let mut record = NestedToolCallRecord {
			id: id.to_string(),
			name: name.to_string(),
			arguments: None,
			arguments_bytes: None,
			status: "unfinished".into(),
			duration_ms: None,
			error: None,
		};
		let json = serde_json::to_string(arguments.unwrap_or(&Value::Object(Default::default())))
			.unwrap_or_else(|_| "{}".into());
		let bytes = json.len();
		if bytes > MAX_ARGUMENT_BYTES_PER_CALL || self.argument_bytes + bytes > MAX_ARGUMENT_BYTES_TOTAL {
			record.arguments_bytes = Some(bytes as u64);
			self.complete = false;
		} else {
			if let Ok(Value::Object(object)) = serde_json::from_str::<Value>(&json) {
				record.arguments = Some(object);
			}
			self.argument_bytes += bytes;
		}
		self.calls.push(record);
		self.started_at.push(Some(Instant::now()));
		Some(self.calls.len() - 1)
	}

	pub fn finish(&mut self, index: Option<usize>, is_error: bool, error_text: &str) {
		let Some(index) = index else {
			return;
		};
		let Some(record) = self.calls.get_mut(index) else {
			return;
		};
		record.status = if is_error { "error" } else { "ok" }.into();
		let started = self.started_at.get_mut(index).and_then(Option::take);
		record.duration_ms = Some(
			started
				.map(|started| started.elapsed().as_secs_f64() * 1000.0)
				.unwrap_or(0.0)
				.round(),
		);
		if is_error && !error_text.is_empty() {
			record.error = Some(error_text.chars().take(MAX_ERROR_CHARS).collect());
		}
	}

	pub fn add_usage(&mut self, usage: &Usage) {
		self.usage = Some(match self.usage.take() {
			Some(existing) => combine_usage(&existing, usage),
			None => usage.clone(),
		});
	}

	pub fn total_usage(&self) -> Option<&Usage> {
		self.usage.as_ref()
	}

	/// Copy of the record so far, or `None` when no nested call was made.
	pub fn snapshot(&self) -> Option<NestedToolCalls> {
		if self.calls.is_empty() && self.complete {
			return None;
		}
		let calls = self.calls.clone();
		Some(NestedToolCalls {
			complete: self.complete && calls.iter().all(|call| call.status != "unfinished"),
			calls,
		})
	}
}

#[cfg(test)]
mod tests {
	use rusty_ai::types::{Usage, UsageCost};

	use super::*;

	#[test]
	fn records_and_finishes_calls() {
		let mut recorder = NestedCallRecorder::new();
		let index = recorder.start("1", "read", Some(&serde_json::json!({"path": "x"})));
		recorder.finish(index, true, "boom");
		let snapshot = recorder.snapshot().unwrap();
		assert_eq!(snapshot.calls.len(), 1);
		assert_eq!(snapshot.calls[0].status, "error");
		assert_eq!(snapshot.calls[0].error.as_deref(), Some("boom"));
		assert!(snapshot.calls[0].arguments.is_some());
		assert!(snapshot.complete);
	}

	#[test]
	fn drops_oversized_arguments_and_marks_incomplete() {
		let mut recorder = NestedCallRecorder::new();
		let big = "x".repeat(MAX_ARGUMENT_BYTES_PER_CALL + 1);
		let index = recorder.start("1", "bash", Some(&serde_json::json!({ "command": big })));
		let snapshot = recorder.snapshot().unwrap();
		assert!(snapshot.calls[0].arguments.is_none());
		assert!(snapshot.calls[0].arguments_bytes.unwrap() > MAX_ARGUMENT_BYTES_PER_CALL as u64);
		recorder.finish(index, false, "");
		assert!(!recorder.snapshot().unwrap().complete);
	}

	#[test]
	fn empty_recorder_has_no_snapshot_and_sums_usage() {
		let mut recorder = NestedCallRecorder::new();
		assert!(recorder.snapshot().is_none());
		recorder.add_usage(&Usage {
			input: 1.0,
			cost: UsageCost::default(),
			..Usage::zero()
		});
		recorder.add_usage(&Usage {
			input: 2.0,
			cost: UsageCost::default(),
			..Usage::zero()
		});
		assert_eq!(recorder.total_usage().unwrap().input, 3.0);
	}
}
