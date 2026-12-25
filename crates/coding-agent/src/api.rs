//! Embedder hook surface.
//!
//! Runtime-loaded `.js` extensions are implemented in `crate::core::extensions`
//! (QuickJS/rquickjs; see `docs/EXTENSION_SYSTEM.md`). This module retains the
//! typed, inert hook trait for native embedders that want a Rust callback surface.
//! Built-in behavior does not consult it, and default implementations are no-ops.
//!
//! Payloads use `serde_json::Value` on purpose: they cross the boundary to
//! third-party code exactly like the reference's untyped hook arguments.

use serde_json::Value;

use crate::core::session_manager::SessionEntry;

/// Context handed to hooks that may read or influence a tool invocation.
#[derive(Debug, Clone)]
pub struct ToolCallContext {
	pub tool_name: String,
	pub arguments: Value,
}

/// Result of a tool invocation, as seen by `on_tool_result`.
#[derive(Debug, Clone)]
pub struct ToolResult {
	pub tool_name: String,
	pub is_error: bool,
	pub output: Value,
}

/// Decision returned by `on_tool_call`; `None` runs the tool normally.
#[derive(Debug, Clone, Default)]
pub struct ToolCallDecision {
	/// When set, skip the tool and use this result instead.
	pub override_result: Option<ToolResult>,
}

/// Embedder hooks. All methods default to inert behavior.
#[allow(unused_variables)]
pub trait Api {
	/// Called once after a session is loaded or created.
	fn on_session_start(&mut self, session_id: &str, cwd: &str) {}

	/// Called when a session is closed or switched away from.
	fn on_session_end(&mut self, session_id: &str) {}

	/// Called before a tool runs; may veto or replace it.
	fn on_tool_call(&mut self, context: &ToolCallContext) -> ToolCallDecision {
		ToolCallDecision::default()
	}

	/// Called after a tool completes, success or failure.
	fn on_tool_result(&mut self, result: &ToolResult) {}

	/// Called before compaction summarizes history; may rewrite the prompt.
	fn on_before_compact(&mut self, prompt: &str) -> Option<String> {
		None
	}

	/// Called for each raw agent event emitted by the loop.
	fn on_agent_event(&mut self, event: &Value) {}

	/// Called when the interactive UI renders a session entry.
	fn on_render_entry(&mut self, entry: &SessionEntry) {}

	/// Called before the process exits.
	fn on_shutdown(&mut self) {}
}

/// A bundle of no-op hooks, usable as a default embedder.
#[derive(Debug, Default, Clone, Copy)]
pub struct NoopApi;

impl Api for NoopApi {}

/// Hook list stored by the application; an empty list means no embedder hooks.
#[derive(Default)]
pub struct ApiHooks {
	api: Option<Box<dyn Api>>,
}

impl ApiHooks {
	/// Build a hook set from an embedder implementation.
	pub fn new(api: Box<dyn Api>) -> Self {
		Self { api: Some(api) }
	}

	/// The active hook set, if any.
	pub fn get(&mut self) -> Option<&mut (dyn Api + '_)> {
		match &mut self.api {
			Some(api) => Some(api.as_mut()),
			None => None,
		}
	}
}
