//! Port of `packages/ai/src/utils/string-enum.ts`.

use serde_json::{Map, Value, json};

/// A string enum schema compatible with Google's API: `{ type: "string", enum: [...] }`.
pub fn string_enum(values: &[&str], description: Option<&str>, default: Option<&str>) -> Value {
	let mut schema = Map::new();
	schema.insert(String::from("type"), json!("string"));
	schema.insert(String::from("enum"), json!(values));
	if let Some(description) = description.filter(|value| !value.is_empty()) {
		schema.insert(String::from("description"), json!(description));
	}
	if let Some(default) = default.filter(|value| !value.is_empty()) {
		schema.insert(String::from("default"), json!(default));
	}
	Value::Object(schema)
}
