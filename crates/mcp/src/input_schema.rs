//! Port of `packages/mcp/src/input-schema.ts`: an MCP tool's input schema in the shape LLM tool APIs accept.

use regex::Regex;
use serde_json::{Map, Value};
use std::sync::OnceLock;

fn property_name() -> &'static Regex {
	static NAME: OnceLock<Regex> = OnceLock::new();
	NAME.get_or_init(|| Regex::new(r"^[a-zA-Z0-9_.-]{1,64}$").expect("valid regex"))
}

/// The tool's input schema as an object schema: defaults `type` to `object` and adds empty
/// `properties`. Other keywords are kept.
pub fn normalize_mcp_input_schema(schema: &Map<String, Value>) -> Map<String, Value> {
	let mut normalized = schema.clone();
	let type_missing = normalized.get("type").is_none_or(Value::is_null);
	if type_missing {
		normalized.insert("type".into(), Value::String("object".into()));
	}
	if !normalized.contains_key("properties") {
		normalized.insert("properties".into(), Value::Object(Map::new()));
	}
	normalized
}

/// Whether every property name in the input schema, at any depth, is one LLM tool APIs accept.
pub fn is_mcp_input_schema_declarable(schema: &Value) -> bool {
	if let Some(items) = schema.as_array() {
		return items.iter().all(is_mcp_input_schema_declarable);
	}
	let Some(object) = schema.as_object() else {
		return true;
	};
	object.iter().all(|(key, value)| {
		if key == "properties" {
			if let Some(properties) = value.as_object() {
				return properties.iter().all(|(name, property)| {
					property_name().is_match(name) && is_mcp_input_schema_declarable(property)
				});
			}
		}
		matches!(key.as_str(), "const" | "enum" | "default" | "examples") || is_mcp_input_schema_declarable(value)
	})
}
