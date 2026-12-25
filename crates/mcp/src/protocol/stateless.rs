//! Port of `packages/mcp/src/protocol/stateless.ts`: wire rules of the stateless revision (2026-07-28).

use serde_json::{Map, Value, json};

use super::jsonrpc::{JSON_RPC_ERROR_CODES, McpError};
use super::types::{
	ClientCapabilities, DiscoverResult, Implementation, LoggingLevel, STATELESS_PROTOCOL_VERSION, SubscriptionFilter,
};

/// Error code of a request whose `Mcp-*` headers do not match its body (MCP 2026-07-28).
pub const HEADER_MISMATCH_ERROR_CODE: i64 = -32020;

/// Error codes MCP 2026-07-28 reserves: header mismatch, missing capability, unsupported version.
pub const STATELESS_ERROR_CODES: [i64; 3] = [HEADER_MISMATCH_ERROR_CODE, -32021, -32022];

/// What every stateless request declares about the client in its `_meta`.
#[derive(Clone, Debug)]
pub struct StatelessRequestMeta {
	pub protocol_version: &'static str,
	pub client_info: Implementation,
	pub client_capabilities: ClientCapabilities,
	pub log_level: Option<LoggingLevel>,
}

/// `params` with the stateless request metadata added to its `_meta`, keeping the keys it has.
pub fn with_stateless_meta(params: Option<Map<String, Value>>, meta: &StatelessRequestMeta) -> Map<String, Value> {
	let mut params = params.unwrap_or_default();
	let mut merged = params
		.get("_meta")
		.and_then(Value::as_object)
		.cloned()
		.unwrap_or_default();
	merged.insert(
		"io.modelcontextprotocol/protocolVersion".into(),
		json!(meta.protocol_version),
	);
	merged.insert(
		"io.modelcontextprotocol/clientInfo".into(),
		serde_json::to_value(&meta.client_info).unwrap_or(Value::Null),
	);
	merged.insert(
		"io.modelcontextprotocol/clientCapabilities".into(),
		serde_json::to_value(&meta.client_capabilities).unwrap_or(Value::Null),
	);
	if let Some(level) = &meta.log_level {
		merged.insert(
			"io.modelcontextprotocol/logLevel".into(),
			serde_json::to_value(level).unwrap_or(Value::Null),
		);
	}
	params.insert("_meta".into(), Value::Object(merged));
	params
}

/// A result of a stateless request, by `resultType`.
#[derive(Clone, Debug)]
pub enum StatelessResult {
	Complete(Value),
	InputRequired {
		input_requests: Map<String, Value>,
		request_state: Option<String>,
	},
	/// A result type an MCP extension defines; the whole result, unchecked.
	Extension {
		result_type: String,
		result: Map<String, Value>,
	},
}

/// Read the `resultType` of a stateless result (wire input).
pub fn read_stateless_result(method: &str, value: &Value) -> Result<StatelessResult, McpError> {
	let Some(object) = value.as_object() else {
		return Err(invalid(&format!("Invalid MCP {method} result")));
	};
	let result_type = object.get("resultType");
	match result_type {
		None => return Ok(StatelessResult::Complete(value.clone())),
		Some(Value::String(kind)) if kind == "complete" => {
			return Ok(StatelessResult::Complete(value.clone()));
		}
		Some(Value::String(kind)) if kind != "input_required" => {
			return Ok(StatelessResult::Extension {
				result_type: kind.clone(),
				result: object.clone(),
			});
		}
		Some(Value::String(_)) => {}
		Some(other) => {
			return Err(invalid(&format!(
				"Unsupported MCP {method} result type: {}",
				js_string(other)
			)));
		}
	}
	let input_requests = object.get("inputRequests");
	if let Some(input_requests) = input_requests {
		if !is_input_requests(input_requests) {
			return Err(invalid(&format!("Invalid input requests in MCP {method} result")));
		}
	}
	let request_state = object.get("requestState");
	if let Some(request_state) = request_state {
		if !request_state.is_string() {
			return Err(invalid(&format!("Invalid request state in MCP {method} result")));
		}
	}
	if input_requests.is_none() && request_state.is_none() {
		return Err(invalid(&format!(
			"MCP {method} result requires input but names neither input requests nor request state"
		)));
	}
	Ok(StatelessResult::InputRequired {
		input_requests: input_requests.and_then(Value::as_object).cloned().unwrap_or_default(),
		request_state: request_state.and_then(Value::as_str).map(str::to_owned),
	})
}

fn is_input_requests(value: &Value) -> bool {
	let Some(object) = value.as_object() else {
		return false;
	};
	object.values().all(|request| {
		request.as_object().is_some_and(|request| {
			request.get("method").is_some_and(Value::is_string)
				&& match request.get("params") {
					None => true,
					Some(params) => params.is_object(),
				}
		})
	})
}

/// Validate a `server/discover` result (wire input), with the server's info from its `_meta`.
pub fn validate_discover_result(value: &Value) -> Result<(DiscoverResult, Option<Implementation>), McpError> {
	let Some(object) = value.as_object() else {
		return Err(invalid("Invalid MCP server/discover result"));
	};
	let Some(versions) = object.get("supportedVersions").and_then(Value::as_array) else {
		return Err(invalid("Invalid MCP server/discover result"));
	};
	if !versions.iter().all(Value::is_string) {
		return Err(invalid("Invalid MCP server/discover result"));
	}
	if !object.get("capabilities").is_some_and(Value::is_object) {
		return Err(invalid("Invalid MCP server/discover result"));
	}
	if object.get("instructions").is_some_and(|value| !value.is_string()) {
		return Err(invalid("Invalid MCP server/discover result"));
	}
	let result: DiscoverResult =
		serde_json::from_value(value.clone()).map_err(|_| invalid("Invalid MCP server/discover result"))?;
	let info = object
		.get("_meta")
		.and_then(Value::as_object)
		.and_then(|meta| meta.get("io.modelcontextprotocol/serverInfo"));
	let Some(info) = info.and_then(Value::as_object) else {
		return Ok((result, None));
	};
	let (Some(name), Some(version)) = (
		info.get("name").and_then(Value::as_str),
		info.get("version").and_then(Value::as_str),
	) else {
		return Ok((result, None));
	};
	let server_info = Implementation {
		name: name.to_owned(),
		version: version.to_owned(),
		title: info.get("title").and_then(Value::as_str).map(str::to_owned),
	};
	Ok((result, Some(server_info)))
}

/// The subscription a notification belongs to (`_meta`), by its `subscriptions/listen` request id.
pub fn subscription_id_of(params: Option<&Value>) -> Option<&Value> {
	params
		.and_then(Value::as_object)
		.and_then(|params| params.get("_meta"))
		.and_then(Value::as_object)
		.and_then(|meta| meta.get("io.modelcontextprotocol/subscriptionId"))
}

/// The notification types a `notifications/subscriptions/acknowledged` agrees to (wire input).
pub fn read_subscription_filter(params: Option<&Value>) -> SubscriptionFilter {
	let value = params
		.and_then(Value::as_object)
		.and_then(|params| params.get("notifications"));
	let Some(value) = value.and_then(Value::as_object) else {
		return SubscriptionFilter::default();
	};
	let flag = |key: &str| value.get(key).and_then(Value::as_bool);
	let mut filter = SubscriptionFilter {
		tools_list_changed: flag("toolsListChanged"),
		prompts_list_changed: flag("promptsListChanged"),
		resources_list_changed: flag("resourcesListChanged"),
		resource_subscriptions: None,
	};
	if let Some(uris) = value.get("resourceSubscriptions").and_then(Value::as_array) {
		if uris.iter().all(Value::is_string) {
			filter.resource_subscriptions = Some(uris.iter().filter_map(Value::as_str).map(str::to_owned).collect());
		}
	}
	filter
}

/// JavaScript's `String(value)`, for error messages that name a wire value.
pub(crate) fn js_string(value: &Value) -> String {
	match value {
		Value::Null => "null".to_owned(),
		Value::Bool(flag) => flag.to_string(),
		Value::Number(number) => number.to_string(),
		Value::String(text) => text.clone(),
		Value::Array(items) => items
			.iter()
			.map(|item| match item {
				Value::Null => String::new(),
				other => js_string(other),
			})
			.collect::<Vec<_>>()
			.join(","),
		Value::Object(_) => "[object Object]".to_owned(),
	}
}

fn invalid(message: &str) -> McpError {
	McpError::rpc(JSON_RPC_ERROR_CODES.invalid_request, message)
}

/// The stateless revision's version string, for use as a `StatelessRequestMeta` literal.
pub const STATELESS_VERSION: &str = STATELESS_PROTOCOL_VERSION;
