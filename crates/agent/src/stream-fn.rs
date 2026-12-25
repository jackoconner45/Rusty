//! Port of `packages/agent/src/stream-fn.ts`: the fallback stream function hosts install.

use std::sync::{Mutex, OnceLock};

use crate::types::StreamFn;

fn default_slot() -> &'static Mutex<Option<StreamFn>> {
	static SLOT: OnceLock<Mutex<Option<StreamFn>>> = OnceLock::new();
	SLOT.get_or_init(|| Mutex::new(None))
}

/// Configure the fallback used by `Agent` and low-level loops when callers omit a stream function.
pub fn set_default_stream_fn(stream_fn: Option<StreamFn>) {
	*default_slot().lock().expect("default stream fn") = stream_fn;
}

/// The configured fallback; panics with the reference's message when none was installed.
pub fn get_default_stream_fn() -> StreamFn {
	match default_slot().lock().expect("default stream fn").clone() {
		Some(stream_fn) => stream_fn,
		None => panic!("No default stream function configured. Pass streamFn explicitly or call setDefaultStreamFn()."),
	}
}
