//! Port of `packages/mcp/src/result-schema.ts`: output schema of an MCP tool for programs that call it.

use serde_json::{Map, Value, json};

fn content_block_schema() -> Value {
	json!({
		"title": "McpContent",
		"type": "object",
		"properties": {
			"type": { "enum": ["text", "image", "audio", "resource_link", "resource"] },
			"text": { "type": "string" },
			"data": { "type": "string" },
			"mimeType": { "type": "string" }
		},
		"required": ["type"],
		"additionalProperties": true
	})
}

/// Output schema of an MCP tool: the `CallToolResult` programs receive, with the tool's own output
/// schema as `structuredContent`. Without one, structured content may be any JSON value.
pub fn create_mcp_result_schema(structured_content_schema: Option<&Value>) -> Value {
	let structured = match structured_content_schema {
		Some(schema) => relocate_schema(schema, "#/properties/structuredContent"),
		None => Value::Object(Map::new()),
	};
	json!({
		"type": "object",
		"properties": {
			"content": { "type": "array", "items": content_block_schema() },
			"structuredContent": structured,
			"isError": { "type": "boolean" }
		},
		"required": ["content"],
		"additionalProperties": true
	})
}

/// Keywords whose values are data, so a `$ref` key in them is not a reference.
fn is_schema_data_keyword(key: &str) -> bool {
	matches!(key, "const" | "enum" | "default" | "examples")
}

/// Keywords whose values map names to schemas, so their keys are names, not keywords.
fn is_schema_map_keyword(key: &str) -> bool {
	matches!(
		key,
		"properties" | "patternProperties" | "dependentSchemas" | "dependencies" | "$defs" | "definitions"
	)
}

/// `schema` as a subschema at the JSON pointer `pointer` of another schema: local references are
/// rewritten to point below `pointer`, so they resolve to the same subschemas as before.
fn relocate_schema(schema: &Value, pointer: &str) -> Value {
	if let Some(items) = schema.as_array() {
		return Value::Array(items.iter().map(|item| relocate_schema(item, pointer)).collect());
	}
	let Some(object) = schema.as_object() else {
		return schema.clone();
	};
	let mut relocated = Map::new();
	for (key, value) in object {
		if key == "$ref" {
			if let Some(reference) = value.as_str() {
				if reference == "#" || reference.starts_with("#/") {
					relocated.insert(key.clone(), Value::String(format!("{pointer}{}", &reference[1..])));
					continue;
				}
			}
		}
		if is_schema_data_keyword(key) {
			relocated.insert(key.clone(), value.clone());
		} else if is_schema_map_keyword(key) {
			if let Some(map) = value.as_object() {
				let mut mapped = Map::new();
				for (name, subschema) in map {
					mapped.insert(name.clone(), relocate_schema(subschema, pointer));
				}
				relocated.insert(key.clone(), Value::Object(mapped));
			} else {
				relocated.insert(key.clone(), relocate_schema(value, pointer));
			}
		} else {
			relocated.insert(key.clone(), relocate_schema(value, pointer));
		}
	}
	Value::Object(relocated)
}
