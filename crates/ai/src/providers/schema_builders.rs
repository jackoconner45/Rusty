//! Port of `packages/ai/src/providers/schema-builders.ts`.

use serde_json::{Map, Value, json};

pub fn open_object(properties: Map<String, Value>) -> Value {
	json!({
		"type": "object",
		"properties": Value::Object(properties),
		"additionalProperties": true,
	})
}

pub fn string_literal(value: &str) -> Value {
	json!({ "type": "string", "const": value })
}

pub fn string_record(value: Value) -> Value {
	json!({
		"type": "object",
		"patternProperties": { "^.*$": value },
	})
}
