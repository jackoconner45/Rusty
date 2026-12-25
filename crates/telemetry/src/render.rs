//! Port of `packages/telemetry/src/render.ts`.

use std::collections::HashMap;

use indexmap::IndexMap;

use crate::{SpanAttributes, SpanStatus, StoredSpan};

/// `text` with every control character written as a `\uXXXX` escape.
fn escaped(text: &str) -> String {
	let mut out = String::with_capacity(text.len());
	for char in text.chars() {
		let code = char as u32;
		if code <= 0x1f || (0x7f..=0x9f).contains(&code) {
			out.push_str(&format!("\\u{code:04x}"));
		} else {
			out.push(char);
		}
	}
	out
}

fn microseconds(ms: f64) -> f64 {
	(ms * 1000.0).round() / 1000.0
}

fn format_number(value: f64) -> String {
	if value.fract() == 0.0 && value.abs() < 9_007_199_254_740_992.0 {
		format!("{}", value as i64)
	} else {
		format!("{value}")
	}
}

fn format_json_value(value: &serde_json::Value) -> String {
	match value {
		serde_json::Value::Number(number) => number.as_f64().map(format_number).unwrap_or_else(|| number.to_string()),
		other => serde_json::to_string(other).unwrap_or_default(),
	}
}

fn format_attributes(attributes: &SpanAttributes) -> String {
	attributes
		.iter()
		.map(|(key, value)| format!(" {}={}", escaped(key), format_json_value(&value.to_json())))
		.collect()
}

/// Render stored spans as a chronological forest, treating absent parents as roots.
pub fn render_trace(spans: &[StoredSpan]) -> String {
	let mut by_id: IndexMap<&str, &StoredSpan> = IndexMap::new();
	for span in spans {
		by_id.insert(span.id.as_str(), span);
	}
	let mut ordered: Vec<&StoredSpan> = by_id.values().copied().collect();
	ordered.sort_by(|left, right| {
		left.started_ms
			.partial_cmp(&right.started_ms)
			.unwrap_or(std::cmp::Ordering::Equal)
	});

	let mut roots: Vec<&StoredSpan> = Vec::new();
	let mut children: HashMap<&str, Vec<&StoredSpan>> = HashMap::new();
	for span in ordered {
		match &span.parent_id {
			Some(parent) if by_id.contains_key(parent.as_str()) => {
				children.entry(parent.as_str()).or_default().push(span);
			}
			_ => roots.push(span),
		}
	}

	let mut lines: Vec<String> = Vec::new();
	let mut pending: Vec<(&StoredSpan, usize)> = roots.iter().rev().map(|span| (*span, 0usize)).collect();
	while let Some((span, depth)) = pending.pop() {
		let indent = "  ".repeat(depth);
		let mut error = String::new();
		if let SpanStatus::Error {
			error: Some(status_error),
		} = &span.status
		{
			error = format!(
				" error {}: {}",
				escaped(&status_error.name),
				escaped(&status_error.message)
			);
		} else if matches!(span.status, SpanStatus::Error { .. }) {
			error = String::from(" error");
		}
		lines.push(format!(
			"{indent}{}{} ({}ms){error}",
			escaped(&span.name),
			format_attributes(&span.attributes),
			format_number(microseconds(span.ended_ms - span.started_ms))
		));
		for event in &span.events {
			lines.push(format!(
				"{indent}  · {}{} (+{}ms)",
				escaped(&event.name),
				format_attributes(&event.attributes),
				format_number(microseconds(event.time_ms))
			));
		}
		for link in &span.links {
			lines.push(format!(
				"{indent}  → link trace {} span {}{}",
				escaped(&link.trace_id),
				escaped(&link.span_id),
				format_attributes(&link.attributes)
			));
		}
		if let Some(descendants) = children.get(span.id.as_str()) {
			for descendant in descendants.iter().rev() {
				pending.push((*descendant, depth + 1));
			}
		}
	}
	lines.join("\n")
}
