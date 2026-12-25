//! Port of `packages/mcp/src/protocol/jsonrpc.ts`: JSON-RPC 2.0 message shapes, error classes, and validation.

use std::fmt;

use serde::{Deserialize, Deserializer, Serialize, Serializer};
use serde_json::{Number, Value};

/// The client's request IDs and progress tokens. Servers may echo them back as strings.
#[derive(Clone, Debug)]
pub enum JsonRpcId {
	Number(Number),
	String(String),
}

impl JsonRpcId {
	pub fn from_i64(value: i64) -> Self {
		JsonRpcId::Number(Number::from(value))
	}
}

impl PartialEq for JsonRpcId {
	fn eq(&self, other: &Self) -> bool {
		match (self, other) {
			(JsonRpcId::Number(a), JsonRpcId::Number(b)) => a == b,
			(JsonRpcId::String(a), JsonRpcId::String(b)) => a == b,
			_ => false,
		}
	}
}

impl Eq for JsonRpcId {}

impl std::hash::Hash for JsonRpcId {
	fn hash<H: std::hash::Hasher>(&self, state: &mut H) {
		match self {
			JsonRpcId::Number(value) => {
				0u8.hash(state);
				value.to_string().hash(state);
			}
			JsonRpcId::String(value) => {
				1u8.hash(state);
				value.hash(state);
			}
		}
	}
}

impl fmt::Display for JsonRpcId {
	fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
		match self {
			JsonRpcId::Number(value) => write!(f, "{value}"),
			JsonRpcId::String(value) => write!(f, "{value}"),
		}
	}
}

impl Serialize for JsonRpcId {
	fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
		match self {
			JsonRpcId::Number(value) => value.serialize(serializer),
			JsonRpcId::String(value) => value.serialize(serializer),
		}
	}
}

impl<'de> Deserialize<'de> for JsonRpcId {
	fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
		let value = Value::deserialize(deserializer)?;
		id_from_value(&value).ok_or_else(|| serde::de::Error::custom("Invalid JSON-RPC id"))
	}
}

fn id_from_value(value: &Value) -> Option<JsonRpcId> {
	match value {
		Value::String(text) => Some(JsonRpcId::String(text.clone())),
		Value::Number(number) => Some(JsonRpcId::Number(number.clone())),
		_ => None,
	}
}

/// Some servers echo integer request IDs back as strings ("1" for 1); map those to the integer.
pub fn normalize_own_request_id(id: JsonRpcId) -> JsonRpcId {
	match id {
		JsonRpcId::String(text) => {
			let canonical = !text.is_empty()
				&& text.bytes().all(|byte| byte.is_ascii_digit())
				&& (text == "0" || !text.starts_with('0'));
			if !canonical {
				return JsonRpcId::String(text);
			}
			match text.parse::<i64>() {
				Ok(number) => JsonRpcId::from_i64(number),
				Err(_) => JsonRpcId::String(text),
			}
		}
		other => other,
	}
}

const JSONRPC_VERSION: &str = "2.0";

fn version() -> String {
	JSONRPC_VERSION.to_owned()
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct JsonRpcRequest {
	#[serde(default = "version")]
	pub jsonrpc: String,
	pub id: JsonRpcId,
	pub method: String,
	#[serde(default, skip_serializing_if = "Option::is_none")]
	pub params: Option<Value>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct JsonRpcNotification {
	#[serde(default = "version")]
	pub jsonrpc: String,
	pub method: String,
	#[serde(default, skip_serializing_if = "Option::is_none")]
	pub params: Option<Value>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct JsonRpcErrorObject {
	pub code: i64,
	pub message: String,
	#[serde(default, skip_serializing_if = "Option::is_none")]
	pub data: Option<Value>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct JsonRpcSuccessResponse {
	pub id: JsonRpcId,
	pub result: Value,
}

#[derive(Clone, Debug, PartialEq)]
pub struct JsonRpcErrorResponse {
	pub id: JsonRpcId,
	pub error: JsonRpcErrorObject,
}

#[derive(Clone, Debug, PartialEq)]
pub enum JsonRpcResponse {
	Success(JsonRpcSuccessResponse),
	Error(JsonRpcErrorResponse),
}

impl JsonRpcResponse {
	pub fn id(&self) -> &JsonRpcId {
		match self {
			JsonRpcResponse::Success(response) => &response.id,
			JsonRpcResponse::Error(response) => &response.id,
		}
	}
}

impl Serialize for JsonRpcResponse {
	fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
		use serde::ser::SerializeMap;
		let mut map = serializer.serialize_map(None)?;
		map.serialize_entry("jsonrpc", JSONRPC_VERSION)?;
		match self {
			JsonRpcResponse::Success(response) => {
				map.serialize_entry("id", &response.id)?;
				map.serialize_entry("result", &response.result)?;
			}
			JsonRpcResponse::Error(response) => {
				map.serialize_entry("id", &response.id)?;
				map.serialize_entry("error", &response.error)?;
			}
		}
		map.end()
	}
}

#[derive(Clone, Debug, PartialEq)]
pub enum JsonRpcMessage {
	Request(JsonRpcRequest),
	Notification(JsonRpcNotification),
	Response(JsonRpcResponse),
}

impl Serialize for JsonRpcMessage {
	fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
		match self {
			JsonRpcMessage::Request(message) => message.serialize(serializer),
			JsonRpcMessage::Notification(message) => message.serialize(serializer),
			JsonRpcMessage::Response(message) => message.serialize(serializer),
		}
	}
}

impl JsonRpcMessage {
	pub fn to_json(&self) -> Value {
		serde_json::to_value(self).expect("JSON-RPC messages serialize")
	}
}

#[derive(Clone, Copy, Debug)]
pub struct JsonRpcErrorCodes {
	pub parse_error: i64,
	pub invalid_request: i64,
	pub method_not_found: i64,
	pub invalid_params: i64,
	pub internal_error: i64,
}

pub const JSON_RPC_ERROR_CODES: JsonRpcErrorCodes = JsonRpcErrorCodes {
	parse_error: -32700,
	invalid_request: -32600,
	method_not_found: -32601,
	invalid_params: -32602,
	internal_error: -32603,
};

pub use crate::oauth::errors::OAuthError;

/// Every library error. Ports the error classes of the reference package.
#[derive(Clone, Debug)]
pub enum McpError {
	/// A JSON-RPC error object from a server.
	Rpc {
		code: i64,
		message: String,
		data: Option<Value>,
	},
	/// The connection closed (transport closed, or the program was gone when written to).
	ConnectionClosed(String),
	Timeout(u64),
	/// The request was aborted by its caller.
	Aborted(String),
	/// An HTTP response with a non-success status.
	Http {
		status: u16,
		message: String,
		body: String,
	},
	/// A 401 (or 403 asking for more scope) from an MCP server.
	AuthRequired {
		body: String,
		www_authenticate: Option<String>,
	},
	/// A 404 while an established session was in use.
	SessionExpired(String),
	/// `connect()` failed after the server rejected `initialize`, and `server/discover` failed too.
	InitializeRejected {
		message: String,
		rejection: Box<McpError>,
		discover_error: Box<McpError>,
	},
	OAuth(OAuthError),
	SignInCancelled,
	Other(String),
	Io(String),
	Json(String),
	Url(String),
}

impl McpError {
	pub fn rpc(code: i64, message: impl Into<String>) -> Self {
		McpError::Rpc {
			code,
			message: message.into(),
			data: None,
		}
	}

	pub fn rpc_with_data(code: i64, message: impl Into<String>, data: Value) -> Self {
		McpError::Rpc {
			code,
			message: message.into(),
			data: Some(data),
		}
	}

	pub fn connection_closed(message: impl Into<String>) -> Self {
		McpError::ConnectionClosed(message.into())
	}

	pub fn other(message: impl Into<String>) -> Self {
		McpError::Other(message.into())
	}

	pub fn aborted() -> Self {
		McpError::Aborted("MCP request aborted".into())
	}

	/// The JSON-RPC error code, when the error is one.
	pub fn code(&self) -> Option<i64> {
		match self {
			McpError::Rpc { code, .. } => Some(*code),
			_ => None,
		}
	}

	pub fn message(&self) -> String {
		self.to_string()
	}

	pub fn is_connection_lost(&self) -> bool {
		matches!(self, McpError::ConnectionClosed(_))
	}

	pub fn into_error_object(self) -> JsonRpcErrorObject {
		match self {
			McpError::Rpc { code, message, data } => JsonRpcErrorObject { code, message, data },
			other => JsonRpcErrorObject {
				code: JSON_RPC_ERROR_CODES.internal_error,
				message: other.to_string(),
				data: None,
			},
		}
	}
}

impl fmt::Display for McpError {
	fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
		match self {
			McpError::Rpc { message, .. } => write!(f, "{message}"),
			McpError::ConnectionClosed(message) => write!(f, "{message}"),
			McpError::Timeout(timeout_ms) => write!(f, "MCP request timed out after {timeout_ms}ms"),
			McpError::Aborted(message) => write!(f, "{message}"),
			McpError::Http { message, .. } => write!(f, "{message}"),
			McpError::AuthRequired { .. } => write!(f, "MCP server requires authentication"),
			McpError::SessionExpired(_) => write!(f, "MCP session expired"),
			McpError::InitializeRejected { message, .. } => write!(f, "{message}"),
			McpError::OAuth(error) => write!(f, "{error}"),
			McpError::SignInCancelled => write!(f, "Sign-in cancelled"),
			McpError::Other(message) => write!(f, "{message}"),
			McpError::Io(message) => write!(f, "{message}"),
			McpError::Json(message) => write!(f, "{message}"),
			McpError::Url(message) => write!(f, "{message}"),
		}
	}
}

impl std::error::Error for McpError {}

impl From<OAuthError> for McpError {
	fn from(error: OAuthError) -> Self {
		McpError::OAuth(error)
	}
}

impl From<std::io::Error> for McpError {
	fn from(error: std::io::Error) -> Self {
		McpError::Io(error.to_string())
	}
}

impl From<serde_json::Error> for McpError {
	fn from(error: serde_json::Error) -> Self {
		McpError::Json(error.to_string())
	}
}

impl From<url::ParseError> for McpError {
	fn from(error: url::ParseError) -> Self {
		McpError::Url(error.to_string())
	}
}

impl From<McpError> for String {
	fn from(error: McpError) -> Self {
		error.to_string()
	}
}

pub fn error_message(error: &McpError) -> String {
	error.to_string()
}

pub fn is_object(value: &Value) -> bool {
	value.is_object()
}

pub fn is_json_rpc_id(value: &Value) -> bool {
	match value {
		Value::String(_) => true,
		Value::Number(number) => number.as_f64().is_some_and(f64::is_finite),
		_ => false,
	}
}

pub fn is_json_rpc_request(value: &Value) -> bool {
	value.as_object().is_some_and(|object| {
		object.get("jsonrpc").and_then(Value::as_str) == Some(JSONRPC_VERSION)
			&& object.get("id").is_some_and(is_json_rpc_id)
			&& object.get("method").is_some_and(Value::is_string)
	})
}

pub fn is_json_rpc_notification(value: &Value) -> bool {
	value.as_object().is_some_and(|object| {
		object.get("jsonrpc").and_then(Value::as_str) == Some(JSONRPC_VERSION)
			&& !object.contains_key("id")
			&& object.get("method").is_some_and(Value::is_string)
	})
}

pub fn is_json_rpc_response(value: &Value) -> bool {
	let Some(object) = value.as_object() else {
		return false;
	};
	if object.get("jsonrpc").and_then(Value::as_str) != Some(JSONRPC_VERSION) {
		return false;
	}
	if !object.get("id").is_some_and(is_json_rpc_id) {
		return false;
	}
	if object.contains_key("result") {
		return !object.contains_key("error");
	}
	let Some(error) = object.get("error").and_then(Value::as_object) else {
		return false;
	};
	error.get("code").is_some_and(Value::is_number) && error.get("message").is_some_and(Value::is_string)
}

/// Validate a message from the wire and classify it.
pub fn parse_json_rpc_message(value: &Value) -> Result<JsonRpcMessage, McpError> {
	if is_json_rpc_request(value) {
		let request: JsonRpcRequest = serde_json::from_value(value.clone()).map_err(|error| {
			McpError::rpc(
				JSON_RPC_ERROR_CODES.invalid_request,
				format!("Invalid JSON-RPC message: {error}"),
			)
		})?;
		return Ok(JsonRpcMessage::Request(request));
	}
	if is_json_rpc_notification(value) {
		let notification: JsonRpcNotification = serde_json::from_value(value.clone()).map_err(|error| {
			McpError::rpc(
				JSON_RPC_ERROR_CODES.invalid_request,
				format!("Invalid JSON-RPC message: {error}"),
			)
		})?;
		return Ok(JsonRpcMessage::Notification(notification));
	}
	if is_json_rpc_response(value) {
		let object = value.as_object().expect("checked");
		let id = id_from_value(object.get("id").expect("checked")).expect("checked");
		if let Some(result) = object.get("result") {
			return Ok(JsonRpcMessage::Response(JsonRpcResponse::Success(
				JsonRpcSuccessResponse {
					id,
					result: result.clone(),
				},
			)));
		}
		let error = object.get("error").expect("checked");
		let error: JsonRpcErrorObject = serde_json::from_value(error.clone()).map_err(|error| {
			McpError::rpc(
				JSON_RPC_ERROR_CODES.invalid_request,
				format!("Invalid JSON-RPC message: {error}"),
			)
		})?;
		return Ok(JsonRpcMessage::Response(JsonRpcResponse::Error(JsonRpcErrorResponse {
			id,
			error,
		})));
	}
	Err(McpError::rpc(
		JSON_RPC_ERROR_CODES.invalid_request,
		"Invalid JSON-RPC message",
	))
}

/// Parse a message from a JSON text (wire input).
pub fn parse_json_rpc_text(text: &str) -> Result<JsonRpcMessage, McpError> {
	let value: Value = serde_json::from_str(text)?;
	parse_json_rpc_message(&value)
}

#[cfg(test)]
mod tests {
	use super::*;

	#[test]
	fn normalizes_numeric_string_ids() {
		assert_eq!(
			normalize_own_request_id(JsonRpcId::String("12".into())),
			JsonRpcId::from_i64(12)
		);
		assert_eq!(
			normalize_own_request_id(JsonRpcId::String("01".into())),
			JsonRpcId::String("01".into())
		);
		assert_eq!(
			normalize_own_request_id(JsonRpcId::String("x".into())),
			JsonRpcId::String("x".into())
		);
	}

	#[test]
	fn classifies_messages() {
		let request = serde_json::json!({"jsonrpc": "2.0", "id": 1, "method": "ping"});
		assert!(matches!(
			parse_json_rpc_message(&request),
			Ok(JsonRpcMessage::Request(_))
		));
		let notification = serde_json::json!({"jsonrpc": "2.0", "method": "notifications/x"});
		assert!(matches!(
			parse_json_rpc_message(&notification),
			Ok(JsonRpcMessage::Notification(_))
		));
		let response = serde_json::json!({"jsonrpc": "2.0", "id": "1", "result": {}});
		assert!(matches!(
			parse_json_rpc_message(&response),
			Ok(JsonRpcMessage::Response(_))
		));
		assert!(parse_json_rpc_message(&serde_json::json!({"jsonrpc": "1.0"})).is_err());
	}
}
