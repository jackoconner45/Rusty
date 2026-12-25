// Archived reference crate kept as a workspace member; it is not wired into the Rusty product.
#![allow(warnings, clippy::all)]
use serde_json::{Map, Value, json};

use rusty_mcp::input_schema::{is_mcp_input_schema_declarable, normalize_mcp_input_schema};
use rusty_mcp::result_schema::create_mcp_result_schema;

fn object(value: Value) -> Map<String, Value> {
	value.as_object().cloned().expect("object")
}

#[test]
fn normalize_adds_type_object_and_empty_properties_when_missing() {
	assert_eq!(
		Value::Object(normalize_mcp_input_schema(&object(json!({})))),
		json!({"type": "object", "properties": {}})
	);
	assert_eq!(
		Value::Object(normalize_mcp_input_schema(&object(json!({"type": "object"})))),
		json!({"type": "object", "properties": {}})
	);
}

#[test]
fn normalize_keeps_the_schemas_own_keywords() {
	let schema = json!({
		"type": "object",
		"properties": {"query": {"type": "string"}},
		"required": ["query"],
		"additionalProperties": false
	});
	assert_eq!(
		Value::Object(normalize_mcp_input_schema(&object(schema.clone()))),
		schema
	);
	assert_eq!(
		Value::Object(normalize_mcp_input_schema(&object(
			json!({"properties": {"a": {}}, "$defs": {"x": {}}})
		))),
		json!({"type": "object", "properties": {"a": {}}, "$defs": {"x": {}}})
	);
}

#[test]
fn declarable_accepts_property_names_every_provider_takes() {
	assert!(is_mcp_input_schema_declarable(
		&json!({"type": "object", "properties": {"a.b-c_1": {"type": "string"}}})
	));
	assert!(is_mcp_input_schema_declarable(
		&json!({"properties": {"op": {"enum": ["$gt"], "default": {"$gt": 1}}}})
	));
}

#[test]
fn declarable_rejects_other_property_names() {
	assert!(!is_mcp_input_schema_declarable(
		&json!({"properties": {"$vectorSearch": {}}})
	));
	assert!(!is_mcp_input_schema_declarable(
		&json!({"properties": {"filter": {"properties": {"StartTime<": {}}}}})
	));
	assert!(!is_mcp_input_schema_declarable(
		&json!({"properties": {}, "$defs": {"x": {"properties": {"a b": {}}}}})
	));
	assert!(!is_mcp_input_schema_declarable(
		&json!({"properties": {"xxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxx": {}}})
	));
}

#[test]
fn result_schema_declares_the_call_tool_result() {
	let schema = create_mcp_result_schema(None);
	let properties = schema["properties"].as_object().expect("properties");
	assert_eq!(
		properties.keys().collect::<Vec<_>>(),
		vec!["content", "structuredContent", "isError"]
	);
	assert_eq!(properties["structuredContent"], json!({}));
	assert_eq!(schema["required"], json!(["content"]));
	assert_eq!(schema["additionalProperties"], json!(true));
}

#[test]
fn result_schema_moves_local_references_below_structured_content() {
	let hit = json!({"type": "object", "properties": {"id": {"type": "string"}}});
	let schema = create_mcp_result_schema(Some(&json!({
		"type": "object",
		"properties": {
			"hits": {"type": "array", "items": {"$ref": "#/$defs/Hit"}},
			"children": {"type": "array", "items": {"$ref": "#"}},
			"default": {"$ref": "#/definitions/Hit"},
			"remote": {"$ref": "https://example.com/schema.json"}
		},
		"$defs": {"Hit": {"type": "object", "properties": {"id": {"type": "string"}}, "default": {"$ref": "#/stays"}}},
		"definitions": {"Hit": hit}
	})));
	let moved = &schema["properties"]["structuredContent"];
	let at = "#/properties/structuredContent";
	assert_eq!(
		moved["properties"]["hits"],
		json!({"type": "array", "items": {"$ref": format!("{at}/$defs/Hit")}})
	);
	assert_eq!(
		moved["properties"]["children"],
		json!({"type": "array", "items": {"$ref": at}})
	);
	assert_eq!(
		moved["properties"]["default"],
		json!({"$ref": format!("{at}/definitions/Hit")})
	);
	assert_eq!(
		moved["properties"]["remote"],
		json!({"$ref": "https://example.com/schema.json"})
	);
	assert_eq!(moved["$defs"]["Hit"]["default"], json!({"$ref": "#/stays"}));
}
