//! Tool runtime contract for the coding-agent tools.
//!
//! Mirrors `AgentTool` / `AgentToolResult` from `packages/agent/src/types.ts`.
//! `rusty-agent` does not yet expose these types, so the coding-agent crate
//! carries this shape locally; it is intended to be replaced by (or re-exported
//! from) `rusty-agent` once that crate lands. Field names and semantics match the
//! reference so the migration is mechanical.

use std::future::Future;
use std::pin::Pin;

use rusty_ai::{ContentBlock, Usage};
use serde_json::Value;
use tokio_util::sync::CancellationToken;

/// A boxed future returned by [`AgentTool::execute`].
pub type ToolFuture<'a, T> = Pin<Box<dyn Future<Output = T> + Send + 'a>>;

/// Callback for streaming partial tool results.
pub type ToolUpdateCallback = Box<dyn Fn(ToolResult) + Send + Sync>;

/// Final or partial result produced by a tool (`AgentToolResult`).
#[derive(Debug, Clone, Default)]
pub struct ToolResult {
	/// Text or image content returned to the model.
	pub content: Vec<ContentBlock>,
	/// Arbitrary structured details for logs or UI rendering.
	pub details: Value,
	/// Machine-readable result matching the tool's output schema.
	pub structured_content: Option<Value>,
	/// Usage from the tool execution itself, if available.
	pub usage: Option<Usage>,
	/// Report a failure without throwing.
	pub is_error: bool,
	/// Hint that the agent should stop after the current tool batch.
	pub terminate: bool,
}

impl ToolResult {
	/// A successful result with a single text block.
	pub fn text(text: impl Into<String>) -> Self {
		Self {
			content: vec![ContentBlock::text(text)],
			..Self::default()
		}
	}

	/// An error result with a single text block.
	pub fn error(text: impl Into<String>) -> Self {
		Self {
			content: vec![ContentBlock::text(text)],
			is_error: true,
			..Self::default()
		}
	}

	/// Attach structured details.
	pub fn with_details(mut self, details: Value) -> Self {
		self.details = details;
		self
	}
}

/// Error thrown by a tool. The message is surfaced to the model as an error
/// result, matching a thrown `Error` in the reference.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum ToolError {
	#[error("Operation aborted")]
	Aborted,
	#[error("{0}")]
	Message(String),
}

impl ToolError {
	pub fn message(message: impl Into<String>) -> Self {
		ToolError::Message(message.into())
	}
}

impl From<std::io::Error> for ToolError {
	fn from(error: std::io::Error) -> Self {
		ToolError::Message(error.to_string())
	}
}

/// Per-call execution context.
#[derive(Debug, Clone, Default)]
pub struct ToolContext {
	/// Directory paths are resolved against.
	pub cwd: String,
	/// Cancellation token; cancelled means the operation was aborted.
	pub signal: Option<CancellationToken>,
	/// The live model selection, for tools that adapt to model capabilities.
	pub model: Option<rusty_ai::types::Model>,
}

impl ToolContext {
	pub fn new(cwd: impl Into<String>) -> Self {
		Self {
			cwd: cwd.into(),
			signal: None,
			model: None,
		}
	}

	/// Return `Err(Aborted)` when the signal has been cancelled.
	pub fn throw_if_aborted(&self) -> Result<(), ToolError> {
		match &self.signal {
			Some(token) if token.is_cancelled() => Err(ToolError::Aborted),
			_ => Ok(()),
		}
	}
}

/// Tool definition used by the agent runtime (`AgentTool`).
pub trait AgentTool: Send + Sync {
	/// Stable tool name (`read`, `bash`, ...).
	fn name(&self) -> &str;
	/// Human-readable label for UI display.
	fn label(&self) -> &str;
	/// Model-facing description.
	fn description(&self) -> &str;
	/// JSON Schema of the parameters object.
	fn parameters(&self) -> Value;
	/// JSON Schema of `structured_content`, when declared.
	fn output_schema(&self) -> Option<Value> {
		None
	}
	/// Optional pre-validation argument shim.
	fn prepare_arguments(&self, args: Value) -> Value {
		args
	}
	/// Optional provider-side constrained sampling request.
	fn constrained_sampling(&self) -> Option<rusty_ai::types::ConstrainedSamplingConfig> {
		None
	}
	/// Execute the tool call.
	fn execute(
		&self,
		tool_call_id: &str,
		params: Value,
		ctx: ToolContext,
		on_update: Option<ToolUpdateCallback>,
	) -> ToolFuture<'_, Result<ToolResult, ToolError>>;
}
