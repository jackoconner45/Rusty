//! Port of `packages/coding-agent/src/core/timings.ts`.
//!
//! Startup timing instrumentation, enabled with `RUSTY_TIMING=1`.

use std::collections::HashMap;
use std::sync::{Mutex, OnceLock};
use std::time::Instant;

fn enabled() -> bool {
	std::env::var("RUSTY_TIMING").map(|value| value == "1").unwrap_or(false)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum TimingNamespace {
	Main,
}

impl TimingNamespace {
	fn as_str(self) -> &'static str {
		match self {
			TimingNamespace::Main => "main",
		}
	}
}

struct TimingEntry {
	label: String,
	ms: u128,
}

struct NamespaceState {
	timings: Vec<TimingEntry>,
	last: Instant,
}

fn namespaces() -> &'static Mutex<HashMap<TimingNamespace, NamespaceState>> {
	static NAMESPACES: OnceLock<Mutex<HashMap<TimingNamespace, NamespaceState>>> = OnceLock::new();
	NAMESPACES.get_or_init(|| Mutex::new(HashMap::new()))
}

pub fn reset_timings(namespace: TimingNamespace) {
	if !enabled() {
		return;
	}
	namespaces().lock().unwrap().insert(
		namespace,
		NamespaceState {
			timings: Vec::new(),
			last: Instant::now(),
		},
	);
}

pub fn time(label: impl Into<String>, namespace: TimingNamespace) {
	if !enabled() {
		return;
	}
	let mut map = namespaces().lock().unwrap();
	let state = map.entry(namespace).or_insert_with(|| NamespaceState {
		timings: Vec::new(),
		last: Instant::now(),
	});
	let now = Instant::now();
	let ms = now.duration_since(state.last).as_millis();
	state.timings.push(TimingEntry {
		label: label.into(),
		ms,
	});
	state.last = now;
}

pub fn print_timings() {
	if !enabled() {
		return;
	}
	let map = namespaces().lock().unwrap();
	let mut entries: Vec<_> = map.iter().collect();
	entries.sort_by_key(|(namespace, _)| namespace.as_str());
	for (namespace, state) in entries {
		print_timing_group(&format!("Startup Timings: {}", namespace.as_str()), &state.timings);
	}
}

fn print_timing_group(title: &str, timings: &[TimingEntry]) {
	if timings.is_empty() {
		return;
	}
	eprintln!("\n--- {title} ---");
	for timing in timings {
		eprintln!("  {}: {}ms", timing.label, timing.ms);
	}
	let total: u128 = timings.iter().map(|timing| timing.ms).sum();
	eprintln!("  TOTAL: {total}ms");
	eprintln!("{}\n", "-".repeat(title.chars().count() + 8));
}

#[cfg(test)]
mod tests {
	use super::*;

	#[test]
	fn records_only_when_enabled() {
		// Without RUSTY_TIMING=1 the functions are no-ops; calling them must not panic.
		reset_timings(TimingNamespace::Main);
		time("parseArgs", TimingNamespace::Main);
		print_timings();
	}
}
