//! Port of `packages/mcp/src/protocol/types.ts`: protocol constants and wire types.

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

use super::content::ContentAnnotations;
use super::jsonrpc::JsonRpcId;

pub const LATEST_PROTOCOL_VERSION: &str = "2025-11-25";

/// Versions the client accepts from a server.
pub const SUPPORTED_PROTOCOL_VERSIONS: [&str; 4] = [LATEST_PROTOCOL_VERSION, "2025-06-18", "2025-03-26", "2024-11-05"];

/// The stateless protocol revision: no `initialize` handshake and no session.
pub const STATELESS_PROTOCOL_VERSION: &str = "2026-07-28";

/// How a client picks the protocol.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum McpProtocolMode {
	#[serde(rename = "auto")]
	Auto,
	#[serde(rename = "2026-07-28")]
	Stateless,
}

impl Default for McpProtocolMode {
	fn default() -> Self {
		McpProtocolMode::Auto
	}
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum LoggingLevel {
	Debug,
	Info,
	Notice,
	Warning,
	Error,
	Critical,
	Alert,
	Emergency,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
pub struct Implementation {
	pub name: String,
	pub version: String,
	#[serde(default, skip_serializing_if = "Option::is_none")]
	pub title: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Root {
	pub uri: String,
	#[serde(default, skip_serializing_if = "Option::is_none")]
	pub name: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
pub struct RootsCapability {
	#[serde(default, skip_serializing_if = "Option::is_none")]
	pub list_changed: Option<bool>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
pub struct ClientCapabilities {
	#[serde(default, skip_serializing_if = "Option::is_none")]
	pub experimental: Option<Map<String, Value>>,
	#[serde(default, skip_serializing_if = "Option::is_none")]
	pub extensions: Option<Map<String, Value>>,
	#[serde(default, skip_serializing_if = "Option::is_none")]
	pub roots: Option<Value>,
	#[serde(default, skip_serializing_if = "Option::is_none")]
	pub sampling: Option<Value>,
	#[serde(default, skip_serializing_if = "Option::is_none")]
	pub elicitation: Option<Value>,
}

impl ClientCapabilities {
	pub fn is_empty(&self) -> bool {
		self.experimental.is_none()
			&& self.extensions.is_none()
			&& self.roots.is_none()
			&& self.sampling.is_none()
			&& self.elicitation.is_none()
	}
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
pub struct ListChanged {
	#[serde(default, skip_serializing_if = "Option::is_none")]
	pub list_changed: Option<bool>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
pub struct ResourceCapabilities {
	#[serde(default, skip_serializing_if = "Option::is_none")]
	pub subscribe: Option<bool>,
	#[serde(default, skip_serializing_if = "Option::is_none")]
	pub list_changed: Option<bool>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
pub struct ServerCapabilities {
	#[serde(default, skip_serializing_if = "Option::is_none")]
	pub experimental: Option<Map<String, Value>>,
	#[serde(default, skip_serializing_if = "Option::is_none")]
	pub extensions: Option<Map<String, Value>>,
	#[serde(default, skip_serializing_if = "Option::is_none")]
	pub logging: Option<Value>,
	#[serde(default, skip_serializing_if = "Option::is_none")]
	pub prompts: Option<ListChanged>,
	#[serde(default, skip_serializing_if = "Option::is_none")]
	pub resources: Option<ResourceCapabilities>,
	#[serde(default, skip_serializing_if = "Option::is_none")]
	pub tools: Option<ListChanged>,
	#[serde(default, skip_serializing_if = "Option::is_none")]
	pub completions: Option<Value>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct InitializeParams {
	pub protocol_version: String,
	pub capabilities: ClientCapabilities,
	pub client_info: Implementation,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct InitializeResult {
	pub protocol_version: String,
	pub capabilities: ServerCapabilities,
	pub server_info: Implementation,
	#[serde(default, skip_serializing_if = "Option::is_none")]
	pub instructions: Option<String>,
}

/// The answer to `server/discover` (MCP 2026-07-28).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DiscoverResult {
	pub supported_versions: Vec<String>,
	pub capabilities: ServerCapabilities,
	#[serde(default, skip_serializing_if = "Option::is_none")]
	pub instructions: Option<String>,
	#[serde(default, rename = "_meta", skip_serializing_if = "Option::is_none")]
	pub meta: Option<Map<String, Value>>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
pub struct SubscriptionFilter {
	#[serde(default, skip_serializing_if = "Option::is_none")]
	pub tools_list_changed: Option<bool>,
	#[serde(default, skip_serializing_if = "Option::is_none")]
	pub prompts_list_changed: Option<bool>,
	#[serde(default, skip_serializing_if = "Option::is_none")]
	pub resources_list_changed: Option<bool>,
	#[serde(default, skip_serializing_if = "Option::is_none")]
	pub resource_subscriptions: Option<Vec<String>>,
}

/// A request the server needs answered before it can complete a request (MCP 2026-07-28).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct InputRequest {
	pub method: String,
	#[serde(default, skip_serializing_if = "Option::is_none")]
	pub params: Option<Map<String, Value>>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ProgressNotification {
	pub progress_token: JsonRpcId,
	pub progress: f64,
	#[serde(default, skip_serializing_if = "Option::is_none")]
	pub total: Option<f64>,
	#[serde(default, skip_serializing_if = "Option::is_none")]
	pub message: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CancelledNotification {
	pub request_id: JsonRpcId,
	#[serde(default, skip_serializing_if = "Option::is_none")]
	pub reason: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
pub struct ToolAnnotations {
	#[serde(default, skip_serializing_if = "Option::is_none")]
	pub title: Option<String>,
	#[serde(default, skip_serializing_if = "Option::is_none")]
	pub read_only_hint: Option<bool>,
	#[serde(default, skip_serializing_if = "Option::is_none")]
	pub destructive_hint: Option<bool>,
	#[serde(default, skip_serializing_if = "Option::is_none")]
	pub idempotent_hint: Option<bool>,
	#[serde(default, skip_serializing_if = "Option::is_none")]
	pub open_world_hint: Option<bool>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ToolExecution {
	#[serde(default, skip_serializing_if = "Option::is_none")]
	pub task_support: Option<String>,
}

/// A tool definition. Unknown fields are kept, as the reference keeps the whole object.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Tool {
	pub name: String,
	#[serde(default, skip_serializing_if = "Option::is_none")]
	pub title: Option<String>,
	#[serde(default, skip_serializing_if = "Option::is_none")]
	pub description: Option<String>,
	pub input_schema: Value,
	#[serde(default, skip_serializing_if = "Option::is_none")]
	pub output_schema: Option<Value>,
	#[serde(default, skip_serializing_if = "Option::is_none")]
	pub annotations: Option<ToolAnnotations>,
	#[serde(default, skip_serializing_if = "Option::is_none")]
	pub execution: Option<ToolExecution>,
	#[serde(default, rename = "_meta", skip_serializing_if = "Option::is_none")]
	pub meta: Option<Map<String, Value>>,
	#[serde(flatten)]
	pub extra: Map<String, Value>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ListToolsResult {
	pub tools: Vec<Tool>,
	#[serde(default, skip_serializing_if = "Option::is_none")]
	pub next_cursor: Option<String>,
	#[serde(default, rename = "_meta", skip_serializing_if = "Option::is_none")]
	pub meta: Option<Map<String, Value>>,
}

/// A resource a server lists in `resources/list`.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Resource {
	pub uri: String,
	#[serde(default)]
	pub name: String,
	#[serde(default, skip_serializing_if = "Option::is_none")]
	pub title: Option<String>,
	#[serde(default, skip_serializing_if = "Option::is_none")]
	pub description: Option<String>,
	#[serde(default, skip_serializing_if = "Option::is_none")]
	pub mime_type: Option<String>,
	#[serde(default, skip_serializing_if = "Option::is_none")]
	pub size: Option<Value>,
	#[serde(default, skip_serializing_if = "Option::is_none")]
	pub annotations: Option<ContentAnnotations>,
	#[serde(default, rename = "_meta", skip_serializing_if = "Option::is_none")]
	pub meta: Option<Map<String, Value>>,
	#[serde(flatten)]
	pub extra: Map<String, Value>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ResourceTemplate {
	pub uri_template: String,
	#[serde(default)]
	pub name: String,
	#[serde(default, skip_serializing_if = "Option::is_none")]
	pub title: Option<String>,
	#[serde(default, skip_serializing_if = "Option::is_none")]
	pub description: Option<String>,
	#[serde(default, skip_serializing_if = "Option::is_none")]
	pub mime_type: Option<String>,
	#[serde(default, skip_serializing_if = "Option::is_none")]
	pub annotations: Option<ContentAnnotations>,
	#[serde(default, rename = "_meta", skip_serializing_if = "Option::is_none")]
	pub meta: Option<Map<String, Value>>,
	#[serde(flatten)]
	pub extra: Map<String, Value>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ListResourcesResult {
	pub resources: Vec<Resource>,
	#[serde(default, skip_serializing_if = "Option::is_none")]
	pub next_cursor: Option<String>,
	#[serde(default, rename = "_meta", skip_serializing_if = "Option::is_none")]
	pub meta: Option<Map<String, Value>>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ListResourceTemplatesResult {
	pub resource_templates: Vec<ResourceTemplate>,
	#[serde(default, skip_serializing_if = "Option::is_none")]
	pub next_cursor: Option<String>,
	#[serde(default, rename = "_meta", skip_serializing_if = "Option::is_none")]
	pub meta: Option<Map<String, Value>>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ReadResourceResult {
	pub contents: Vec<Value>,
	#[serde(default, rename = "_meta", skip_serializing_if = "Option::is_none")]
	pub meta: Option<Map<String, Value>>,
}
