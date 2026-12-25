// Archived reference crate kept as a workspace member; it is not wired into the Rusty product.
#![allow(warnings, clippy::all)]
use rusty_mcp::protocol::http_headers::{
	ToolHeaderBinding, ToolHeaderBindings, encode_header_value, standard_request_headers, tool_header_bindings,
	tool_param_headers,
};
use serde_json::{Map, Value, json};

fn headers(list: Vec<(String, String)>) -> Map<String, Value> {
	list.into_iter()
		.map(|(key, value)| (key, Value::String(value)))
		.collect()
}

#[test]
fn encodes_header_values_like_the_spec_examples() {
	let cases = [
		("us-west1", "us-west1"),
		("us west 1", "us west 1"),
		("", ""),
		("Hello, 世界", "=?base64?SGVsbG8sIOS4lueVjA==?="),
		(" padded ", "=?base64?IHBhZGRlZCA=?="),
		("line1\nline2", "=?base64?bGluZTEKbGluZTI=?="),
		("\tindented", "=?base64?CWluZGVudGVk?="),
		("=?base64?literal?=", "=?base64?PT9iYXNlNjQ/bGl0ZXJhbD89?="),
	];
	for (value, encoded) in cases {
		assert_eq!(encode_header_value(value), encoded);
	}
}

#[test]
fn standard_headers_name_the_method_and_the_tool_prompt_or_resource() {
	assert_eq!(
		headers(standard_request_headers("tools/list", Some(&json!({})))),
		headers(vec![("Mcp-Method".into(), "tools/list".into())])
	);
	assert_eq!(
		headers(standard_request_headers(
			"tools/call",
			Some(&json!({"name": "my-tool"}))
		)),
		headers(vec![
			("Mcp-Method".into(), "tools/call".into()),
			("Mcp-Name".into(), "my-tool".into())
		])
	);
	assert_eq!(
		headers(standard_request_headers("prompts/get", Some(&json!({"name": "greet"})))),
		headers(vec![
			("Mcp-Method".into(), "prompts/get".into()),
			("Mcp-Name".into(), "greet".into())
		])
	);
	assert_eq!(
		headers(standard_request_headers(
			"resources/read",
			Some(&json!({"uri": "file:///a%20b.txt"}))
		)),
		headers(vec![
			("Mcp-Method".into(), "resources/read".into()),
			("Mcp-Name".into(), "file:///a%20b.txt".into())
		])
	);
	let cafe = headers(standard_request_headers("tools/call", Some(&json!({"name": "café"}))));
	assert_eq!(cafe["Mcp-Name"], json!("=?base64?Y2Fmw6k=?="));
}

#[test]
fn collects_annotations_reached_through_properties_including_nested_objects() {
	assert_eq!(
		tool_header_bindings(&json!({
			"type": "object",
			"properties": {
				"region": {"type": "string", "x-mcp-header": "Region"},
				"options": {"type": "object", "properties": {"verbose": {"type": ["boolean", "null"], "x-mcp-header": "Verbose"}}},
				"count": {"type": "integer", "x-mcp-header": "Count"},
				"query": {"type": "string"}
			}
		})),
		ToolHeaderBindings::Valid(vec![
			ToolHeaderBinding {
				path: vec!["region".into()],
				header: "Region".into()
			},
			ToolHeaderBinding {
				path: vec!["options".into(), "verbose".into()],
				header: "Verbose".into()
			},
			ToolHeaderBinding {
				path: vec!["count".into()],
				header: "Count".into()
			},
		])
	);
}

#[test]
fn ignores_the_key_in_instance_data() {
	assert_eq!(
		tool_header_bindings(&json!({
			"type": "object",
			"properties": {"config": {"type": "object", "default": {"x-mcp-header": "nope"}}}
		})),
		ToolHeaderBindings::Valid(Vec::new())
	);
}

#[test]
fn rejects_invalid_annotations() {
	let cases = [
		json!({"value": {"type": "string", "x-mcp-header": ""}}),
		json!({"data": {"type": "object", "x-mcp-header": "Data"}}),
		json!({"items": {"type": "array", "items": {"type": "string"}, "x-mcp-header": "Items"}}),
		json!({"nil": {"type": "null", "x-mcp-header": "Nil"}}),
		json!({"ratio": {"type": "number", "x-mcp-header": "Ratio"}}),
		json!({"value": {"x-mcp-header": "Value"}}),
		json!({"field1": {"type": "string", "x-mcp-header": "Region"}, "field2": {"type": "string", "x-mcp-header": "Region"}}),
		json!({"field1": {"type": "string", "x-mcp-header": "MyField"}, "field2": {"type": "string", "x-mcp-header": "myfield"}}),
		json!({"value": {"type": "string", "x-mcp-header": "My Region"}}),
		json!({"value": {"type": "string", "x-mcp-header": "Region:Primary"}}),
		json!({"value": {"type": "string", "x-mcp-header": "Région"}}),
		json!({"value": {"type": "string", "x-mcp-header": "Region\t1"}}),
		json!({"list": {"type": "array", "items": {"type": "string", "x-mcp-header": "Item"}}}),
		json!({"value": {"anyOf": [{"type": "string", "x-mcp-header": "Value"}]}}),
	];
	for properties in cases {
		assert!(
			matches!(
				tool_header_bindings(&json!({"type": "object", "properties": properties})),
				ToolHeaderBindings::Invalid(_)
			),
			"expected invalid for {properties}"
		);
	}
}

#[test]
fn rejects_annotations_in_definitions_and_on_the_root() {
	assert!(matches!(
		tool_header_bindings(&json!({"type": "object", "$defs": {"id": {"type": "string", "x-mcp-header": "Id"}}})),
		ToolHeaderBindings::Invalid(_)
	));
	assert!(matches!(
		tool_header_bindings(&json!({"type": "object", "x-mcp-header": "Root"})),
		ToolHeaderBindings::Invalid(_)
	));
}

#[test]
fn mirrors_strings_integers_and_booleans_encoding_unsafe_strings() {
	let bindings = vec![
		ToolHeaderBinding {
			path: vec!["region".into()],
			header: "Region".into(),
		},
		ToolHeaderBinding {
			path: vec!["priority".into()],
			header: "Priority".into(),
		},
		ToolHeaderBinding {
			path: vec!["verbose".into()],
			header: "Verbose".into(),
		},
		ToolHeaderBinding {
			path: vec!["options".into(), "mode".into()],
			header: "Mode".into(),
		},
	];
	let args = json!({"region": " us-west1", "priority": 42, "verbose": false, "options": {"mode": "fast"}});
	assert_eq!(
		headers(tool_param_headers(&bindings, args.as_object())),
		headers(vec![
			("Mcp-Param-Region".into(), "=?base64?IHVzLXdlc3Qx?=".into()),
			("Mcp-Param-Priority".into(), "42".into()),
			("Mcp-Param-Verbose".into(), "false".into()),
			("Mcp-Param-Mode".into(), "fast".into()),
		])
	);
}

#[test]
fn omits_absent_null_and_non_primitive_values() {
	let bindings = vec![
		ToolHeaderBinding {
			path: vec!["region".into()],
			header: "Region".into(),
		},
		ToolHeaderBinding {
			path: vec!["priority".into()],
			header: "Priority".into(),
		},
		ToolHeaderBinding {
			path: vec!["options".into(), "mode".into()],
			header: "Mode".into(),
		},
	];
	let args = json!({"region": null, "priority": 1.5, "options": "flat"});
	assert!(tool_param_headers(&bindings, args.as_object()).is_empty());
	assert!(tool_param_headers(&bindings, None).is_empty());
}
