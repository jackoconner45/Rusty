//! Ported from `packages/schema/test/builders.test.ts`: the JSON Schema the builders produce and how it compiles.

use rusty_schema::builders::{
	Property, Schema, array, bigint, boolean, bytes, integer, literal, nullable, number, object, one_of, optional,
	record, recursive, string, tuple, union, unknown,
};
use rusty_schema::{Value, compile};
use serde_json::{Value as JsonValue, json};

fn value(json: JsonValue) -> Value {
	Value::from(&json)
}

#[test]
fn produce_plain_json_schema() {
	let schema = object([
		("path", Property::Required(string().describe("File path").min_length(1))),
		("offset", optional(integer().minimum(1.0))),
		("mode", Property::Required(one_of(vec![json!("read"), json!("write")]))),
	]);
	assert_eq!(
		schema.json(),
		&json!({
			"type": "object",
			"properties": {
				"path": { "type": "string", "description": "File path", "minLength": 1 },
				"offset": { "type": "integer", "minimum": 1 },
				"mode": { "enum": ["read", "write"] }
			},
			"required": ["path", "mode"],
			"additionalProperties": false
		})
	);
}

#[test]
fn produce_every_leaf() {
	assert_eq!(
		vec![
			string().json().clone(),
			number().json().clone(),
			integer().json().clone(),
			boolean().json().clone(),
			unknown().json().clone(),
			literal(json!(3)).json().clone(),
			bytes().max_length(8).json().clone(),
		],
		vec![
			json!({ "type": "string" }),
			json!({ "type": "number" }),
			json!({ "type": "integer" }),
			json!({ "type": "boolean" }),
			json!({}),
			json!({ "const": 3 }),
			json!({ "type": "bytes", "maxLength": 8 }),
		]
	);
	assert_eq!(
		array(string()).max_items(2).json(),
		&json!({ "type": "array", "items": { "type": "string" }, "maxItems": 2 })
	);
	assert_eq!(
		record(number()).json(),
		&json!({ "type": "object", "additionalProperties": { "type": "number" } })
	);
	assert_eq!(
		tuple(vec![string(), number()]).json(),
		&json!({
			"type": "array",
			"prefixItems": [{ "type": "string" }, { "type": "number" }],
			"items": false,
			"minItems": 2
		})
	);
	assert_eq!(
		nullable(string()).json(),
		&json!({ "anyOf": [{ "type": "string" }, { "type": "null" }] })
	);
	assert_eq!(
		object([("a", Property::Required(string()))]).open().json(),
		&json!({ "type": "object", "properties": { "a": { "type": "string" } }, "required": ["a"], "additionalProperties": true })
	);
}

#[test]
fn build_a_bigint_with_bounds() {
	let metric = nullable(bigint().minimum(0.0));
	assert_eq!(
		metric.json(),
		&json!({ "anyOf": [{ "type": "bigint", "minimum": 0 }, { "type": "null" }] })
	);
	let validator = compile(metric.json()).unwrap();
	assert!(validator.check(&Value::BigInt(3)));
	assert!(!validator.check(&Value::BigInt(-1)));
	assert!(!validator.check(&value(json!(3))));
}

#[test]
fn build_a_recursive_schema_that_checks_every_level() {
	let tree = recursive("Tree", |self_schema| {
		object([
			("name", Property::Required(string())),
			("children", Property::Required(array(self_schema))),
		])
	});
	assert_eq!(
		tree.json(),
		&json!({
			"type": "object",
			"properties": {
				"name": { "type": "string" },
				"children": { "type": "array", "items": { "$ref": "Tree" } }
			},
			"required": ["name", "children"],
			"additionalProperties": false,
			"$id": "Tree"
		})
	);
	let validator = compile(tree.json()).unwrap();
	assert!(validator.check(&value(
		json!({ "name": "a", "children": [{ "name": "b", "children": [] }] })
	)));
	assert_eq!(
		validator.errors(&value(
			json!({ "name": "a", "children": [{ "name": "b", "children": [{ "name": 1, "children": [] }] }] })
		)),
		vec![rusty_schema::ValidationError::new(
			"/children/0/children/0/name",
			"type",
			"expected string, got integer"
		)]
	);
}

#[test]
fn nest_recursive_schemas_with_distinct_ids_inside_other_schemas() {
	let tree = recursive("Tree", |self_schema| {
		object([
			("name", Property::Required(string())),
			("children", Property::Required(array(self_schema))),
		])
	});
	let list = recursive("List", |self_schema| {
		object([
			("value", Property::Required(number())),
			("next", Property::Required(nullable(self_schema))),
		])
	});
	let both = object([("tree", Property::Required(tree)), ("list", optional(list))]);
	let validator = compile(both.json()).unwrap();
	let root = json!({ "name": "a", "children": [{ "name": "b", "children": [] }] });
	assert!(validator.check(&value(json!({
		"tree": root,
		"list": { "value": 1, "next": { "value": 2, "next": null } }
	}))));
	assert!(!validator.check(&value(json!({
		"tree": root,
		"list": { "value": 1, "next": { "value": "2", "next": null } }
	}))));
	assert!(!validator.check(&value(json!({
		"tree": { "name": "a", "children": [{ "name": "b", "children": [{ "name": 3 }] }] }
	}))));
}

#[test]
fn compile_into_checks_with_the_declared_semantics() {
	let schema = object([
		("name", Property::Required(string().min_length(1))),
		("tags", optional(array(string()).unique_items(true))),
	]);
	let validator = compile(schema.json()).unwrap();
	assert!(validator.check(&value(json!({ "name": "a" }))));
	assert!(validator.check(&value(json!({ "name": "a", "tags": ["x", "y"] }))));
	assert_eq!(
		validator.errors(&value(json!({ "name": "", "tags": ["x", "x"], "other": 1 }))),
		vec![
			rusty_schema::ValidationError::new("/name", "minLength", "expected at least 1 characters"),
			rusty_schema::ValidationError::new("/tags", "uniqueItems", "expected unique items"),
			rusty_schema::ValidationError::new("/other", "additionalProperties", "unknown field"),
		]
	);
}

#[test]
fn unions_are_anyof() {
	let message = union([
		object([
			("kind", Property::Required(literal(json!("text")))),
			("text", Property::Required(string())),
		]),
		object([
			("kind", Property::Required(literal(json!("image")))),
			("url", Property::Required(string())),
		]),
	]);
	assert_eq!(message.json()["anyOf"].as_array().map(Vec::len), Some(2));
	assert!(
		compile(message.json())
			.unwrap()
			.check(&value(json!({ "kind": "text", "text": "a" })))
	);
	assert!(
		!compile(message.json())
			.unwrap()
			.check(&value(json!({ "kind": "text", "url": "a" })))
	);
}

#[test]
fn schemas_serialize_as_json() {
	let schema: Schema = object([("a", Property::Required(string()))]);
	let text = serde_json::to_string(&schema).unwrap();
	assert_eq!(
		text,
		r#"{"type":"object","properties":{"a":{"type":"string"}},"required":["a"],"additionalProperties":false}"#
	);
}
