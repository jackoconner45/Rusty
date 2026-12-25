//! Port of `packages/coding-agent/src/core/keybindings-schema.ts`.

use serde_json::{Map, Value, json};

use crate::core::key_id_schema::NAMED_KEYS;
use crate::core::keybindings::keybindings;

fn escape_regex(value: &str) -> String {
	let mut escaped = String::new();
	for ch in value.chars() {
		if matches!(
			ch,
			'\\' | '^' | '$' | '.' | '*' | '+' | '?' | '(' | ')' | '[' | ']' | '{' | '}' | '|'
		) {
			escaped.push('\\');
		}
		escaped.push(ch);
	}
	escaped
}

fn base_key_pattern() -> String {
	let mut parts = vec!["[a-z0-9]".to_string()];
	for key in NAMED_KEYS {
		parts.push(escape_regex(key));
	}
	format!("(?:{})", parts.join("|"))
}

fn key_id_schema(description: Option<&str>) -> Value {
	let modifiers = "ctrl|shift|alt|super";
	let duplicate_modifier_pattern = ["ctrl", "shift", "alt", "super"]
		.iter()
		.map(|modifier| format!("{modifier}\\+.*{modifier}\\+"))
		.collect::<Vec<_>>()
		.join("|");
	let pattern = format!(
		"^(?!.*(?:{duplicate_modifier_pattern}))(?:(?:{modifiers})\\+){{0,4}}{}$",
		base_key_pattern()
	);
	let mut schema = json!({
		"type": "string",
		"pattern": pattern,
		"description": description.unwrap_or("Key identifier with optional ctrl, shift, alt, or super modifiers.")
	});
	if let Some(description) = description {
		schema["description"] = json!(description);
	}
	schema
}

fn keybinding_value_schema(description: Option<&str>) -> Value {
	let key_id = key_id_schema(None);
	let mut schema = json!({
		"anyOf": [key_id, { "type": "array", "items": key_id_schema(None) }]
	});
	if let Some(description) = description {
		schema["description"] = json!(description);
	}
	schema
}

/// JSON Schema for `keybindings.json`, matching the TypeBox schema's properties.
pub fn keybindings_schema() -> Value {
	let mut properties = Map::new();
	properties.insert("$schema".to_string(), json!({"type": "string"}));
	for (id, definition) in keybindings() {
		properties.insert(id, keybinding_value_schema(Some(&definition.description)));
	}
	json!({
		"type": "object",
		"properties": properties,
		"additionalProperties": keybinding_value_schema(None)
	})
}

#[cfg(test)]
mod tests {
	use super::*;

	#[test]
	fn schema_contains_schema_key_and_all_keybindings() {
		let schema = keybindings_schema();
		assert_eq!(schema["type"], "object");
		let properties = schema["properties"].as_object().unwrap();
		assert_eq!(properties["$schema"]["type"], "string");
		assert!(properties.contains_key("app.interrupt"));
		assert!(properties.contains_key("tui.editor.cursorUp"));
		assert_eq!(properties["app.interrupt"]["description"], "Cancel or abort");
		let escaped = escape_regex("ctrl+]");
		assert!(escaped.contains("\\+"));
	}
}
