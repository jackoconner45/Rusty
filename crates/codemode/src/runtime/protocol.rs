//! Port of `packages/codemode/src/runtime/protocol.ts`: the messages between host and VM.

use serde::{Deserialize, Serialize};
use serde_json::Value as JsonValue;

use crate::types::{CodemodeDuring, CodemodeOutputItem};

/// Everything a VM needs to run one script, independent of where it runs.
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct VmStartData {
	pub code: String,
	/// `js_name` is the identifier the script uses; `description` is listed in `ALL_TOOLS`.
	pub tools: Vec<VmTool>,
	pub globals: Vec<VmGlobal>,
	pub pending_namespaces: Vec<String>,
	pub memory_limit_bytes: Option<usize>,
	/// Snapshot for `load()`: key to JSON text.
	pub store: std::collections::BTreeMap<String, String>,
	#[serde(default, skip_serializing_if = "Option::is_none")]
	pub deterministic: Option<VmDeterministic>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct VmTool {
	pub name: String,
	pub js_name: String,
	pub description: String,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct VmGlobal {
	pub name: String,
	pub spread: bool,
}

#[derive(Clone, Copy, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct VmDeterministic {
	pub started_at: i64,
	pub seed: u32,
}

/// JSON-encoded `{ name?, message, stack? }` of an error thrown by the script.
pub type ScriptErrorJson = String;

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "camelCase")]
pub enum WorkerToHostMessage {
	Call {
		id: u64,
		target: Target,
		name: String,
		#[serde(default, skip_serializing_if = "Option::is_none")]
		args: Option<String>,
	},
	Output {
		item: CodemodeOutputItem,
	},
	Done {
		ok: bool,
		#[serde(default, skip_serializing_if = "Option::is_none")]
		value: Option<String>,
		#[serde(default, skip_serializing_if = "Option::is_none")]
		writes: Option<String>,
		#[serde(default, skip_serializing_if = "Option::is_none")]
		error: Option<ScriptErrorJson>,
		#[serde(default, skip_serializing_if = "Option::is_none")]
		during: Option<CodemodeDuring>,
	},
	Crash {
		message: String,
	},
	Started {
		fingerprint: String,
	},
	Idle {
		seq: u64,
		issued: u64,
	},
}

#[derive(Clone, Copy, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum Target {
	Tool,
	Global,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "camelCase")]
pub enum HostToWorkerMessage {
	Result {
		id: u64,
		ok: bool,
		#[serde(default, skip_serializing_if = "Option::is_none")]
		payload: Option<String>,
		#[serde(default, skip_serializing_if = "Option::is_none")]
		seq: Option<u64>,
		#[serde(default, skip_serializing_if = "Option::is_none")]
		now: Option<f64>,
		#[serde(default, skip_serializing_if = "Option::is_none")]
		properties: Option<String>,
	},
}

/// Whether `value` is a worker message, as the host validates incoming data.
pub fn is_worker_to_host_message(value: &JsonValue) -> bool {
	value
		.get("type")
		.and_then(JsonValue::as_str)
		.is_some_and(|kind| matches!(kind, "call" | "output" | "done" | "crash" | "started" | "idle"))
}

/// Whether `value` is a host message.
pub fn is_host_to_worker_message(value: &JsonValue) -> bool {
	value.get("type").and_then(JsonValue::as_str) == Some("result")
}
