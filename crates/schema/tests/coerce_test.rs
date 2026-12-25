//! Ported from `packages/schema/test/coerce.test.ts`: the three coercion passes and their order.

use rusty_schema::builders::{Property, array, integer, number, object, optional, string};
use rusty_schema::{CompileOptions, ParseResult, Value, compile_coercing};
use serde_json::{Value as JsonValue, json};

fn value(json: JsonValue) -> Value {
	Value::from(&json)
}

fn coerce(schema: &JsonValue, input: JsonValue) -> Value {
	compile_coercing(schema, CompileOptions::default())
		.unwrap()
		.coerce(&value(input))
}

fn coerce_value(schema: JsonValue, input: JsonValue) -> Value {
	let mut properties = serde_json::Map::new();
	properties.insert("value".into(), schema);
	let root = json!({
		"type": "object",
		"properties": properties,
		"required": ["value"]
	});
	coerce(&root, json!({ "value": input }))
		.get("value")
		.cloned()
		.unwrap_or(Value::Undefined)
}

#[test]
fn never_modifies_the_value() {
	let schema = object([
		("count", Property::Required(number())),
		("tags", Property::Required(array(string()))),
	]);
	let input = json!({ "count": "42", "tags": "a" });
	let coerced = coerce(schema.json(), input.clone());
	assert_eq!(coerced, value(json!({ "count": 42, "tags": ["a"] })));
	assert_eq!(input, json!({ "count": "42", "tags": "a" }));
}

#[test]
fn returns_the_value_when_nothing_changes() {
	let schema = object([
		(
			"a",
			Property::Required(object([("b", Property::Required(array(number())))])),
		),
		("c", Property::Required(string())),
	]);
	let input = json!({ "a": { "b": [1, 2] }, "c": "x" });
	assert_eq!(coerce(schema.json(), input.clone()), value(input));
}

#[test]
fn copies_only_the_changed_paths() {
	let schema = object([
		(
			"a",
			Property::Required(object([("b", Property::Required(array(number())))])),
		),
		("c", Property::Required(object([("d", Property::Required(number()))]))),
	]);
	let input = json!({ "a": { "b": [1, 2] }, "c": { "d": "1" } });
	assert_eq!(
		coerce(schema.json(), input),
		value(json!({ "a": { "b": [1, 2] }, "c": { "d": 1 } }))
	);
}

#[test]
fn leaves_values_it_cannot_coerce_for_the_check_to_report() {
	let coercing = compile_coercing(&json!({ "type": "integer" }), CompileOptions::default()).unwrap();
	assert_eq!(
		coercing.parse(&value(json!("nope"))),
		ParseResult::Err {
			errors: vec![rusty_schema::ValidationError::new(
				"",
				"type",
				"expected integer, got string"
			),]
		}
	);
}

#[test]
fn returns_the_coerced_value_when_it_is_valid() {
	let coercing = compile_coercing(&json!({ "type": "integer" }), CompileOptions::default()).unwrap();
	assert_eq!(
		coercing.parse(&value(json!("42"))),
		ParseResult::Ok {
			value: value(json!(42))
		}
	);
}

#[test]
fn converts_to_a_bigint_like_typebox() {
	for (input, expected) in [
		(json!("12n"), Value::BigInt(12)),
		(json!("12.5"), Value::BigInt(12)),
		(json!("12"), Value::BigInt(12)),
		(json!(true), Value::BigInt(1)),
		(json!(null), Value::BigInt(0)),
		(json!(12.9), Value::BigInt(12)),
	] {
		assert_eq!(coerce_value(json!({ "type": "bigint" }), input), expected);
	}
}

#[test]
fn converts_to_undefined_like_typebox() {
	for input in [
		json!(null),
		json!(false),
		json!(0),
		json!("undefined"),
		json!("null"),
		json!(""),
		json!("0"),
	] {
		assert_eq!(coerce_value(json!({ "type": "undefined" }), input), Value::Undefined);
	}
}

#[test]
fn drops_null_in_optional_non_nullable_properties_also_nested() {
	let schema = json!({
		"type": "object",
		"properties": {
			"a": { "type": "number" },
			"b": { "type": "object", "properties": { "c": { "type": "string" } } }
		}
	});
	assert_eq!(
		coerce(&schema, json!({ "a": null, "b": { "c": null } })),
		value(json!({ "b": {} }))
	);
}

#[test]
fn keeps_a_null_whose_property_is_a_ref() {
	let schema = json!({
		"type": "object",
		"properties": { "value": { "$ref": "#/$defs/value" } },
		"$defs": { "value": { "anyOf": [{ "type": "number" }, { "type": "null" }] } }
	});
	assert_eq!(
		coerce(&schema, json!({ "value": null })),
		value(json!({ "value": null }))
	);
}

#[test]
fn walks_array_items() {
	let schema = json!({ "type": "array", "items": { "type": "integer" } });
	assert_eq!(coerce(&schema, json!(["1", 2, "3"])), value(json!([1, 2, 3])));
}

#[test]
fn converts_primitives_by_type() {
	assert_eq!(coerce_value(json!({ "type": "number" }), json!(true)), value(json!(1)));
	assert_eq!(coerce_value(json!({ "type": "number" }), json!(null)), value(json!(0)));
	assert_eq!(
		coerce_value(json!({ "type": "integer" }), json!("42")),
		value(json!(42))
	);
	assert_eq!(
		coerce_value(json!({ "type": "boolean" }), json!("true")),
		value(json!(true))
	);
	assert_eq!(
		coerce_value(json!({ "type": "boolean" }), json!(0)),
		value(json!(false))
	);
	assert_eq!(
		coerce_value(json!({ "type": "string" }), json!(true)),
		value(json!("true"))
	);
	assert_eq!(coerce_value(json!({ "type": "null" }), json!("")), value(json!(null)));
	assert_eq!(coerce_value(json!({ "type": "null" }), json!(0)), value(json!(null)));
	assert_eq!(
		coerce_value(json!({ "type": "null" }), json!(false)),
		value(json!(null))
	);
}

#[test]
fn wraps_a_single_value_into_an_array_and_converts_the_items() {
	assert_eq!(
		coerce_value(json!({ "type": "array", "items": { "type": "number" } }), json!("1")),
		value(json!([1]))
	);
	assert_eq!(
		coerce_value(json!({ "type": "array", "items": { "type": "string" } }), json!(null)),
		value(json!(["null"]))
	);
}

#[test]
fn converts_tuple_items_in_place_and_never_wraps_for_a_tuple() {
	let schema =
		json!({ "type": "array", "prefixItems": [{ "type": "integer" }, { "type": "boolean" }], "items": false });
	assert_eq!(coerce(&schema, json!(["1", "true"])), value(json!([1, true])));
	assert_eq!(coerce(&schema, json!("1")), value(json!("1")));
}

#[test]
fn converts_const_and_enum_values_only_when_the_result_is_a_member() {
	assert_eq!(coerce_value(json!({ "const": 1 }), json!("1")), value(json!(1)));
	assert_eq!(coerce_value(json!({ "const": 1 }), json!("2")), value(json!("2")));
	assert_eq!(
		coerce_value(json!({ "enum": [1, 2, "hello"] }), json!("2")),
		value(json!(2))
	);
	assert_eq!(
		coerce_value(json!({ "enum": [1, 2, "hello"] }), json!("world")),
		value(json!("world"))
	);
}

#[test]
fn keeps_a_value_one_union_branch_accepts_else_takes_the_first_accepting_conversion() {
	let union = json!({ "anyOf": [{ "type": "number" }, { "type": "null" }] });
	assert_eq!(coerce_value(union.clone(), json!(null)), value(json!(null)));
	assert_eq!(coerce_value(union, json!("42")), value(json!(42)));
	assert_eq!(
		coerce_value(
			json!({ "oneOf": [{ "type": "boolean" }, { "type": "number" }] }),
			json!("1")
		),
		value(json!(true))
	);
}

#[test]
fn converts_all_of_with_each_member_in_turn() {
	let schema = json!({
		"allOf": [
			{ "type": "object", "properties": { "a": { "type": "number" } }, "additionalProperties": true },
			{ "type": "object", "properties": { "b": { "type": "boolean" } }, "additionalProperties": true }
		]
	});
	assert_eq!(
		coerce(&schema, json!({ "a": "1", "b": "true" })),
		value(json!({ "a": 1, "b": true }))
	);
}

#[test]
fn follows_ref() {
	let schema = json!({
		"type": "object",
		"properties": { "item": { "$ref": "#/$defs/item" } },
		"$defs": { "item": { "type": "object", "properties": { "id": { "type": "integer" } } } }
	});
	assert_eq!(
		coerce(&schema, json!({ "item": { "id": "7" } })),
		value(json!({ "item": { "id": 7 } }))
	);
}

#[test]
fn converts_pattern_properties_and_additional_properties() {
	let schema = json!({
		"type": "object",
		"properties": { "a": { "type": "number" } },
		"patternProperties": { "^n_": { "type": "number" } },
		"additionalProperties": { "type": "boolean" }
	});
	assert_eq!(
		coerce(&schema, json!({ "a": "1", "n_x": "2", "other": "true" })),
		value(json!({ "a": 1, "n_x": 2, "other": true }))
	);
}

#[test]
fn leaves_a_value_that_matches_one_of_a_type_array_else_takes_the_first_coercible_type() {
	assert_eq!(
		coerce_value(json!({ "type": ["number", "string"] }), json!("1")),
		value(json!("1"))
	);
	assert_eq!(
		coerce_value(json!({ "type": ["boolean", "number"] }), json!("1")),
		value(json!(1))
	);
	assert_eq!(
		coerce_value(json!({ "type": ["integer", "null"] }), json!("5")),
		value(json!(5))
	);
}

#[test]
fn accepts_null_for_nullable_array_schemas_with_items() {
	assert_eq!(
		coerce_value(
			json!({ "type": ["array", "null"], "items": { "type": "string" } }),
			json!(null)
		),
		value(json!(null))
	);
}

#[test]
fn pass_two_turns_null_into_the_string_null_for_a_required_string() {
	assert_eq!(
		coerce_value(json!({ "type": "string" }), json!(null)),
		value(json!("null"))
	);
}

#[test]
fn pass_two_turns_empty_string_into_zero_for_a_number() {
	assert_eq!(coerce_value(json!({ "type": "number" }), json!("")), value(json!(0)));
}

#[test]
fn pass_two_turns_one_and_zero_into_booleans() {
	assert_eq!(
		coerce_value(json!({ "type": "boolean" }), json!("1")),
		value(json!(true))
	);
	assert_eq!(
		coerce_value(json!({ "type": "boolean" }), json!("0")),
		value(json!(false))
	);
}

#[test]
fn pass_two_truncates_42_point_1_for_an_integer() {
	assert_eq!(
		coerce_value(json!({ "type": "integer" }), json!("42.1")),
		value(json!(42))
	);
}

#[test]
fn drops_an_optional_null_before_converting_it() {
	let schema = object([("n", optional(number()))]);
	assert_eq!(coerce(schema.json(), json!({ "n": null })), value(json!({})));
}

#[test]
fn converts_through_a_recursive_union_by_its_first_accepting_branch() {
	let schema = json!({
		"type": "object",
		"properties": { "value": { "$ref": "#/$defs/v" } },
		"$defs": {
			"v": {
				"anyOf": [
					{ "type": "integer" },
					{ "type": "array", "items": { "$ref": "#/$defs/v" } }
				]
			}
		}
	});
	assert_eq!(
		coerce(&schema, json!({ "value": ["1", ["2"]] })),
		value(json!({ "value": [1, [2]] }))
	);
}

#[test]
fn keeps_a_pattern_matched_property_from_additional_properties_in_every_pass() {
	let schema = json!({
		"type": "object",
		"patternProperties": { "^n_": { "type": "integer" } },
		"additionalProperties": false
	});
	assert_eq!(
		coerce(&schema, json!({ "n_a": "1", "n_b": "2" })),
		value(json!({ "n_a": 1, "n_b": 2 }))
	);
}

#[test]
fn coerces_tuple_items_by_type_in_pass_three() {
	let schema = json!({
		"type": "array",
		"prefixItems": [{ "type": "integer" }, { "type": "integer" }]
	});
	assert_eq!(coerce(&schema, json!(["1", "2"])), value(json!([1, 2])));
}

#[test]
fn builder_integer_and_string_round_trip() {
	let schema = object([
		("n", Property::Required(integer())),
		("s", Property::Required(string())),
	]);
	assert_eq!(
		coerce(schema.json(), json!({ "n": "3", "s": 4 })),
		value(json!({ "n": 3, "s": "4" }))
	);
}
