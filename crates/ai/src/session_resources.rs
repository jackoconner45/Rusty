//! Port of `packages/ai/src/session-resources.ts`.

#![allow(
	clippy::collapsible_if,
	clippy::type_complexity,
	clippy::extend_with_drain,
	clippy::large_enum_variant,
	clippy::manual_map,
	clippy::unnecessary_filter_map
)]

use std::sync::{Arc, Mutex, OnceLock};

pub type SessionResourceCleanup = Arc<dyn Fn(Option<&str>) + Send + Sync>;

fn cleanups() -> &'static Mutex<Vec<(usize, SessionResourceCleanup)>> {
	static CLEANUPS: OnceLock<Mutex<Vec<(usize, SessionResourceCleanup)>>> = OnceLock::new();
	CLEANUPS.get_or_init(|| Mutex::new(Vec::new()))
}

fn next_id() -> usize {
	static NEXT: OnceLock<Mutex<usize>> = OnceLock::new();
	let mut next = NEXT
		.get_or_init(|| Mutex::new(0))
		.lock()
		.unwrap_or_else(|poisoned| poisoned.into_inner());
	*next += 1;
	*next
}

/// Registers a cleanup callback; dropping the returned handle unregisters it.
pub fn register_session_resource_cleanup(cleanup: SessionResourceCleanup) -> CleanupHandle {
	let id = next_id();
	cleanups()
		.lock()
		.unwrap_or_else(|poisoned| poisoned.into_inner())
		.push((id, cleanup));
	CleanupHandle { id }
}

pub struct CleanupHandle {
	id: usize,
}

impl Drop for CleanupHandle {
	fn drop(&mut self) {
		cleanups()
			.lock()
			.unwrap_or_else(|poisoned| poisoned.into_inner())
			.retain(|(id, _)| *id != self.id);
	}
}

pub fn cleanup_session_resources(session_id: Option<&str>) {
	let callbacks: Vec<SessionResourceCleanup> = cleanups()
		.lock()
		.unwrap_or_else(|poisoned| poisoned.into_inner())
		.iter()
		.map(|(_, cleanup)| cleanup.clone())
		.collect();
	for cleanup in callbacks {
		cleanup(session_id);
	}
}
