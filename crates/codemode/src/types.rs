//! Port of `packages/codemode/src/types.ts`: tools, outputs, results and sandbox options.
//!
//! TypeScript's structural `execute(args, context)` callback becomes the [`CodemodeTool`] trait; every value that
//! crosses the sandbox boundary is JSON, as it is in the reference's worker protocol.

use std::collections::BTreeMap;
use std::sync::Arc;

use async_trait::async_trait;
use serde::{Deserialize, Serialize};
use serde_json::Value as JsonValue;
use tokio_util::sync::CancellationToken;

pub use crate::runtime::execution::CodemodeToolContext;

/// A JSON Schema document. Only used to render declarations; values are not validated against it.
pub type CodemodeJsonSchema = JsonValue;

/// A tool exposed to a code-mode script.
#[async_trait]
pub trait CodemodeTool: Send + Sync {
	/// The tool's name; scripts call it as `tools.<to_codemode_identifier(name)>(args)`.
	fn name(&self) -> &str;
	fn description(&self) -> Option<&str> {
		None
	}
	fn input_schema(&self) -> Option<&CodemodeJsonSchema> {
		None
	}
	fn output_schema(&self) -> Option<&CodemodeJsonSchema> {
		None
	}
	/// Globals only: `execute` receives all call arguments as an array instead of the first one.
	fn spread(&self) -> bool {
		false
	}
	/// Globals only: TypeScript parameter list and return type for declarations.
	fn signature(&self) -> Option<&str> {
		None
	}
	/// `args` is whatever the script passed, after a JSON round trip. The return value must be JSON-serializable;
	/// an error surfaces in the script as an `Error` with the same message.
	async fn execute(&self, args: JsonValue, context: CodemodeToolContext) -> Result<JsonValue, CodemodeToolError>;
}

/// A tool failure: the message reaches the script, and `properties` become own properties of its `Error`.
#[derive(Clone, Debug, Default, thiserror::Error)]
#[error("{message}")]
pub struct CodemodeToolError {
	pub message: String,
	pub properties: Option<serde_json::Map<String, JsonValue>>,
}

impl CodemodeToolError {
	pub fn new(message: impl Into<String>) -> Self {
		Self {
			message: message.into(),
			properties: None,
		}
	}
}

/// One item of the script's output, in the order the script produced it.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "camelCase")]
pub enum CodemodeOutputItem {
	Text {
		text: String,
		#[serde(default, skip_serializing_if = "Option::is_none")]
		console: Option<bool>,
	},
	Image {
		data: String,
		#[serde(rename = "mimeType")]
		mime_type: String,
	},
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum CodemodeCallStatus {
	Ok,
	Error,
	Cancelled,
}

/// One tool call the script made, as recorded for the result.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CodemodeCall {
	pub name: String,
	pub status: CodemodeCallStatus,
	pub duration_ms: f64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum CodemodeErrorKind {
	/// The script threw or failed to parse.
	Script,
	/// The overall deadline expired.
	Timeout,
	/// The caller's signal fired or the sandbox was closed.
	Aborted,
	/// The VM or its transport failed outside the script's control.
	Sandbox,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, thiserror::Error)]
#[error("{message}")]
pub struct CodemodeError {
	pub kind: CodemodeErrorKind,
	#[serde(default, skip_serializing_if = "Option::is_none")]
	pub name: Option<String>,
	pub message: String,
	#[serde(default, skip_serializing_if = "Option::is_none")]
	pub stack: Option<String>,
}

impl CodemodeError {
	pub fn sandbox(message: impl Into<String>) -> Self {
		Self {
			kind: CodemodeErrorKind::Sandbox,
			name: None,
			message: message.into(),
			stack: None,
		}
	}

	pub fn script(message: impl Into<String>) -> Self {
		Self {
			kind: CodemodeErrorKind::Script,
			name: None,
			message: message.into(),
			stack: None,
		}
	}
}

/// Keys the script changed with `store()`. Only successful executions report writes.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CodemodeStoreWrites {
	pub set: BTreeMap<String, JsonValue>,
	#[serde(rename = "delete")]
	pub delete: Vec<String>,
}

/// In a host-controlled run: the result the VM was processing when the script finished, and the calls issued.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CodemodeDuring {
	pub seq: u64,
	pub issued: u64,
}

#[derive(Clone, Debug, PartialEq)]
pub enum CodemodeResult {
	Ok {
		ok: bool,
		value: JsonValue,
		output: Vec<CodemodeOutputItem>,
		calls: Vec<CodemodeCall>,
		store_writes: CodemodeStoreWrites,
		during: Option<CodemodeDuring>,
	},
	Err {
		ok: bool,
		error: CodemodeError,
		output: Vec<CodemodeOutputItem>,
		calls: Vec<CodemodeCall>,
		during: Option<CodemodeDuring>,
	},
}

impl CodemodeResult {
	pub fn ok(value: JsonValue, output: Vec<CodemodeOutputItem>, calls: Vec<CodemodeCall>) -> Self {
		CodemodeResult::Ok {
			ok: true,
			value,
			output,
			calls,
			store_writes: CodemodeStoreWrites::default(),
			during: None,
		}
	}

	pub fn failure(error: CodemodeError, output: Vec<CodemodeOutputItem>, calls: Vec<CodemodeCall>) -> Self {
		CodemodeResult::Err {
			ok: false,
			error,
			output,
			calls,
			during: None,
		}
	}

	pub fn is_ok(&self) -> bool {
		matches!(self, CodemodeResult::Ok { .. })
	}

	pub fn output(&self) -> &[CodemodeOutputItem] {
		match self {
			CodemodeResult::Ok { output, .. } | CodemodeResult::Err { output, .. } => output,
		}
	}

	pub fn calls(&self) -> &[CodemodeCall] {
		match self {
			CodemodeResult::Ok { calls, .. } | CodemodeResult::Err { calls, .. } => calls,
		}
	}
}

/// Options every sandbox accepts, wherever its VM runs.
#[derive(Clone, Default)]
pub struct CodemodeSandboxBaseOptions {
	pub tools: Vec<Arc<dyn CodemodeTool>>,
	/// Functions exposed as top-level identifiers instead of on `tools`.
	pub globals: Vec<Arc<dyn CodemodeTool>>,
	/// Overall deadline per execution, including time spent in tools. `None` disables it.
	pub timeout_ms: Option<u64>,
	pub memory_limit_bytes: Option<usize>,
}

#[derive(Clone, Default)]
pub struct CodemodeExecuteOptions {
	pub signal: Option<CancellationToken>,
	/// Namespaces whose tools may arrive while the script runs.
	pub pending_namespaces: Vec<String>,
	pub execute_pending: Option<crate::types::ExecutePending>,
	pub timeout_ms: Option<u64>,
	pub store: BTreeMap<String, JsonValue>,
}

/// The default execution deadline, as `CodemodeSandboxBase` uses it.
pub const DEFAULT_TIMEOUT_MS: u64 = 300_000;

/// A call the script made in a host-controlled run.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CodemodeHostCall {
	pub id: u64,
	pub target: HostCallTarget,
	pub name: String,
	pub args: JsonValue,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum HostCallTarget {
	Tool,
	Global,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CodemodeDeclaredTool {
	pub name: String,
	#[serde(default, skip_serializing_if = "Option::is_none")]
	pub js_name: Option<String>,
	pub description: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CodemodeDeclaredGlobal {
	pub name: String,
	#[serde(default, skip_serializing_if = "Option::is_none")]
	pub spread: Option<bool>,
}

#[derive(Clone, Debug, PartialEq)]
pub enum CodemodeOutcome {
	Ok {
		value: JsonValue,
	},
	Err {
		message: String,
		properties: Option<serde_json::Map<String, JsonValue>>,
	},
}

impl Serialize for CodemodeResult {
	fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
		use serde::ser::SerializeStruct;
		match self {
			CodemodeResult::Ok {
				value,
				output,
				calls,
				store_writes,
				during,
				..
			} => {
				let mut state = serializer.serialize_struct("CodemodeResult", 6)?;
				state.serialize_field("ok", &true)?;
				state.serialize_field("value", value)?;
				state.serialize_field("output", output)?;
				state.serialize_field("calls", calls)?;
				state.serialize_field("storeWrites", store_writes)?;
				if during.is_some() {
					state.serialize_field("during", during)?;
				}
				state.end()
			}
			CodemodeResult::Err {
				error,
				output,
				calls,
				during,
				..
			} => {
				let mut state = serializer.serialize_struct("CodemodeResult", 5)?;
				state.serialize_field("ok", &false)?;
				state.serialize_field("error", error)?;
				state.serialize_field("output", output)?;
				state.serialize_field("calls", calls)?;
				if during.is_some() {
					state.serialize_field("during", during)?;
				}
				state.end()
			}
		}
	}
}

pub type BoxFuture<T> = std::pin::Pin<Box<dyn std::future::Future<Output = T> + Send>>;

/// Runs a call to a pending namespace's tool.
pub type ExecutePending = Arc<
	dyn Fn(String, JsonValue, CodemodeToolContext) -> BoxFuture<Result<JsonValue, CodemodeToolError>> + Send + Sync,
>;

/// Callbacks and limits of a host-controlled deterministic run.
#[derive(Clone)]
pub struct CodemodeRunOptions {
	/// The VM clock's start, in ms since the epoch.
	pub started_at: i64,
	/// Seeds `Math.random()`; a 32-bit unsigned integer.
	pub seed: u32,
	pub tools: Vec<CodemodeDeclaredTool>,
	pub globals: Vec<CodemodeDeclaredGlobal>,
	pub pending_namespaces: Vec<String>,
	pub store: BTreeMap<String, JsonValue>,
	pub signal: Option<CancellationToken>,
	pub timeout_ms: Option<u64>,
	/// The VM's fingerprint, before the script runs and before any of its calls.
	pub on_started: Option<Arc<dyn Fn(String) + Send + Sync>>,
	/// The script made a call; answer it with [`crate::runtime::deterministic::CodemodeRun::deliver`].
	pub on_call: Arc<dyn Fn(CodemodeHostCall) + Send + Sync>,
	/// The VM processed result `seq` and waits again, having issued `issued` calls.
	pub on_idle: Option<Arc<dyn Fn(u64, u64) + Send + Sync>>,
}

impl std::fmt::Debug for CodemodeRunOptions {
	fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
		formatter
			.debug_struct("CodemodeRunOptions")
			.field("started_at", &self.started_at)
			.field("seed", &self.seed)
			.field("tools", &self.tools)
			.field("globals", &self.globals)
			.finish_non_exhaustive()
	}
}
