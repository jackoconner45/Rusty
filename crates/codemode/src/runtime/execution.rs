//! Port of `packages/codemode/src/runtime/execution.ts`: host-side helpers shared by the sandbox.

use std::time::Instant;

use tokio_util::sync::CancellationToken;

pub use crate::types::{
	CodemodeCall, CodemodeCallStatus, CodemodeError, CodemodeErrorKind, CodemodeExecuteOptions, CodemodeOutputItem,
	CodemodeResult, CodemodeSandboxBaseOptions, CodemodeStoreWrites, DEFAULT_TIMEOUT_MS,
};

/// What a tool's `execute` receives: cancellation for the execution.
#[derive(Clone, Debug)]
pub struct CodemodeToolContext {
	pub signal: CancellationToken,
}

impl CodemodeToolContext {
	pub fn new(signal: CancellationToken) -> Self {
		Self { signal }
	}

	pub fn is_aborted(&self) -> bool {
		self.signal.is_cancelled()
	}
}

/// A number as JavaScript's `Number#toString` writes it.
pub fn js_number_text(number: f64) -> String {
	rusty_schema::value::js_number_string(number)
}

/// Records the calls a script makes, in call order.
#[derive(Default)]
pub(crate) struct CallRecorder {
	entries: std::sync::Mutex<std::collections::BTreeMap<u64, CallEntry>>,
	next_id: std::sync::atomic::AtomicU64,
}

struct CallEntry {
	name: String,
	started_at: Instant,
	status: CodemodeCallStatus,
	duration_ms: f64,
}

impl CallRecorder {
	/// Record a call starting now and return its id.
	pub fn begin(&self, name: String) -> u64 {
		let id = self.next_id.fetch_add(1, std::sync::atomic::Ordering::SeqCst) + 1;
		self.start(id, name);
		id
	}

	pub fn start(&self, id: u64, name: String) {
		self.entries.lock().expect("calls").insert(
			id,
			CallEntry {
				name,
				started_at: Instant::now(),
				status: CodemodeCallStatus::Ok,
				duration_ms: 0.0,
			},
		);
	}

	pub fn finish(&self, id: u64, status: CodemodeCallStatus) {
		if let Some(entry) = self.entries.lock().expect("calls").get_mut(&id) {
			entry.status = status;
			entry.duration_ms = entry.started_at.elapsed().as_millis() as f64;
		}
	}

	pub fn collect(&self) -> Vec<CodemodeCall> {
		self.entries
			.lock()
			.expect("calls")
			.values()
			.map(|entry| CodemodeCall {
				name: entry.name.clone(),
				status: entry.status,
				duration_ms: entry.duration_ms,
			})
			.collect()
	}
}
