//! Ported from `packages/schema/test/coerce-typebox.test.ts`: TypeBox 1.3.27's `Value.Convert` cases against the
//! conversion pass of pi-schema's coercion, using the reference test's TypeBox schemas and expectations.
//!
//! BigInt schema values (TypeBox's `Type.BigInt` bounds and `Literal(100n)` consts) have no JSON form; they are
//! encoded as JSON numbers, which `type: "bigint"` disambiguates.

#![allow(clippy::approx_constant, clippy::bool_assert_comparison)] // TypeBox test literals such as 3.14.

use indexmap::IndexMap;
use rusty_schema::coerce::Coercer;
use rusty_schema::compiler::Compiler;
use rusty_schema::{CompileOptions, Value};

fn parse_schema(json: &str) -> serde_json::Value {
	serde_json::from_str(json).expect("valid schema json")
}

fn object(pairs: Vec<(&str, Value)>) -> Value {
	Value::Object(
		pairs
			.into_iter()
			.map(|(key, value)| (key.to_owned(), value))
			.collect::<IndexMap<_, _>>(),
	)
}

fn convert_only(schema: &serde_json::Value, input: &Value) -> Value {
	let options = CompileOptions::new().formats(rusty_schema::formats());
	let compiler = Compiler::new(schema, &options);
	Coercer::new(compiler, schema.clone()).convert_only(input)
}

fn assert_value_eq(actual: &Value, expected: &Value, case: &str) {
	match (actual, expected) {
		(Value::Number(a), Value::Number(b)) => {
			assert!(
				a.to_bits() == b.to_bits() || (a.is_nan() && b.is_nan()),
				"{case}: expected {expected:?}, got {actual:?}"
			);
		}
		_ => assert_eq!(actual, expected, "{case}"),
	}
}

#[test]
fn value_convert_any_should_convert_1() {
	let schema_value = parse_schema(r#"{}"#);
	let actual = convert_only(&schema_value, &Value::Null);
	assert_value_eq(&actual, &Value::Null, "Value.Convert.Any > Should Convert 1");
}

#[test]
fn value_convert_any_should_convert_2() {
	let schema_value = parse_schema(r#"{}"#);
	let actual = convert_only(&schema_value, &Value::Undefined);
	assert_value_eq(&actual, &Value::Undefined, "Value.Convert.Any > Should Convert 2");
}

#[test]
fn value_convert_any_should_convert_3() {
	let schema_value = parse_schema(r#"{}"#);
	let actual = convert_only(&schema_value, &Value::String("hello".to_owned()));
	assert_value_eq(
		&actual,
		&Value::String("hello".to_owned()),
		"Value.Convert.Any > Should Convert 3",
	);
}

#[test]
fn value_convert_any_should_convert_4() {
	let schema_value = parse_schema(r#"{}"#);
	let actual = convert_only(&schema_value, &Value::Number(42.0));
	assert_value_eq(&actual, &Value::Number(42.0), "Value.Convert.Any > Should Convert 4");
}

#[test]
fn value_convert_any_should_convert_5() {
	let schema_value = parse_schema(r#"{}"#);
	let actual = convert_only(&schema_value, &Value::Bool(true));
	assert_value_eq(&actual, &Value::Bool(true), "Value.Convert.Any > Should Convert 5");
}

#[test]
fn value_convert_any_should_convert_6() {
	let schema_value = parse_schema(r#"{}"#);
	let actual = convert_only(&schema_value, &object(vec![("x", Value::Number(1.0))]));
	assert_value_eq(
		&actual,
		&object(vec![("x", Value::Number(1.0))]),
		"Value.Convert.Any > Should Convert 6",
	);
}

#[test]
fn value_convert_any_should_convert_7() {
	let schema_value = parse_schema(r#"{}"#);
	let actual = convert_only(
		&schema_value,
		&Value::Array(vec![Value::Number(1.0), Value::Number(2.0), Value::Number(3.0)]),
	);
	assert_value_eq(
		&actual,
		&Value::Array(vec![Value::Number(1.0), Value::Number(2.0), Value::Number(3.0)]),
		"Value.Convert.Any > Should Convert 7",
	);
}

#[test]
fn value_convert_array_should_convert_1() {
	let schema_value = parse_schema(r#"{"type":"array","items":{"type":"number"}}"#);
	let actual = convert_only(
		&schema_value,
		&Value::Array(vec![
			Value::Number(1.0),
			Value::Number(3.14),
			Value::String("1".to_owned()),
			Value::String("3.14".to_owned()),
			Value::Bool(true),
			Value::Bool(false),
			Value::String("true".to_owned()),
			Value::String("false".to_owned()),
			Value::String("hello".to_owned()),
		]),
	);
	assert_value_eq(
		&actual,
		&Value::Array(vec![
			Value::Number(1.0),
			Value::Number(3.14),
			Value::Number(1.0),
			Value::Number(3.14),
			Value::Number(1.0),
			Value::Number(0.0),
			Value::Number(1.0),
			Value::Number(0.0),
			Value::String("hello".to_owned()),
		]),
		"Value.Convert.Array > Should Convert 1",
	);
}

#[test]
fn value_convert_array_should_convert_2() {
	let schema_value = parse_schema(r#"{"type":"array","items":{"type":"boolean"}}"#);
	let actual = convert_only(
		&schema_value,
		&Value::Array(vec![
			Value::Number(1.0),
			Value::Number(3.14),
			Value::String("1".to_owned()),
			Value::String("3.14".to_owned()),
			Value::Bool(true),
			Value::Bool(false),
			Value::String("true".to_owned()),
			Value::String("false".to_owned()),
			Value::String("hello".to_owned()),
		]),
	);
	assert_value_eq(
		&actual,
		&Value::Array(vec![
			Value::Bool(true),
			Value::Number(3.14),
			Value::Bool(true),
			Value::String("3.14".to_owned()),
			Value::Bool(true),
			Value::Bool(false),
			Value::Bool(true),
			Value::Bool(false),
			Value::String("hello".to_owned()),
		]),
		"Value.Convert.Array > Should Convert 2",
	);
}

#[test]
fn value_convert_array_should_convert_3() {
	let schema_value = parse_schema(r#"{"type":"array","items":{"type":"string"}}"#);
	let actual = convert_only(
		&schema_value,
		&Value::Array(vec![
			Value::Number(1.0),
			Value::Number(3.14),
			Value::String("1".to_owned()),
			Value::String("3.14".to_owned()),
			Value::Bool(true),
			Value::Bool(false),
			Value::String("true".to_owned()),
			Value::String("false".to_owned()),
			Value::String("hello".to_owned()),
		]),
	);
	assert_value_eq(
		&actual,
		&Value::Array(vec![
			Value::String("1".to_owned()),
			Value::String("3.14".to_owned()),
			Value::String("1".to_owned()),
			Value::String("3.14".to_owned()),
			Value::String("true".to_owned()),
			Value::String("false".to_owned()),
			Value::String("true".to_owned()),
			Value::String("false".to_owned()),
			Value::String("hello".to_owned()),
		]),
		"Value.Convert.Array > Should Convert 3",
	);
}

#[test]
fn value_convert_array_should_convert_4() {
	let schema_value = parse_schema(r#"{"type":"array","items":{"type":"number"}}"#);
	let actual = convert_only(&schema_value, &Value::String("1".to_owned()));
	assert_value_eq(
		&actual,
		&Value::Array(vec![Value::Number(1.0)]),
		"Value.Convert.Array > Should Convert 4",
	);
}

#[test]
fn value_convert_array_should_convert_5() {
	let schema_value = parse_schema(r#"{"type":"array","items":{"type":"number"}}"#);
	let actual = convert_only(&schema_value, &Value::Array(vec![]));
	assert_value_eq(&actual, &Value::Array(vec![]), "Value.Convert.Array > Should Convert 5");
}

#[test]
fn value_convert_array_should_convert_6() {
	let schema_value = parse_schema(r#"{"type":"array","items":{"type":"number"}}"#);
	let actual = convert_only(&schema_value, &Value::Number(42.0));
	assert_value_eq(
		&actual,
		&Value::Array(vec![Value::Number(42.0)]),
		"Value.Convert.Array > Should Convert 6",
	);
}

#[test]
fn value_convert_array_should_convert_7() {
	let schema_value = parse_schema(r#"{"type":"array","items":{"type":"boolean"}}"#);
	let actual = convert_only(&schema_value, &Value::Bool(true));
	assert_value_eq(
		&actual,
		&Value::Array(vec![Value::Bool(true)]),
		"Value.Convert.Array > Should Convert 7",
	);
}

#[test]
fn value_convert_array_should_convert_8() {
	let schema_value = parse_schema(r#"{"type":"array","items":{"type":"null"}}"#);
	let actual = convert_only(&schema_value, &Value::Null);
	assert_value_eq(
		&actual,
		&Value::Array(vec![Value::Null]),
		"Value.Convert.Array > Should Convert 8",
	);
}

#[test]
fn value_convert_array_should_convert_9() {
	let schema_value = parse_schema(r#"{"type":"array","items":{}}"#);
	let actual = convert_only(&schema_value, &Value::Undefined);
	assert_value_eq(
		&actual,
		&Value::Array(vec![Value::Undefined]),
		"Value.Convert.Array > Should Convert 9",
	);
}

#[test]
fn value_convert_array_should_convert_10() {
	let schema_value = parse_schema(r#"{"type":"array","items":{"type":"bigint"}}"#);
	let actual = convert_only(&schema_value, &Value::BigInt(1));
	assert_value_eq(
		&actual,
		&Value::Array(vec![Value::BigInt(1)]),
		"Value.Convert.Array > Should Convert 10",
	);
}

#[test]
fn value_convert_array_should_convert_11() {
	let schema_value = parse_schema(r#"{"type":"array","items":{"type":"object","properties":{}}}"#);
	let actual = convert_only(&schema_value, &object(vec![]));
	assert_value_eq(
		&actual,
		&Value::Array(vec![object(vec![])]),
		"Value.Convert.Array > Should Convert 11",
	);
}

#[test]
fn value_convert_array_should_convert_12() {
	let schema_value = parse_schema(
		r#"{"type":"array","items":{"type":"object","required":["x"],"properties":{"x":{"type":"number"}}}}"#,
	);
	let actual = convert_only(&schema_value, &object(vec![("x", Value::Number(1.0))]));
	assert_value_eq(
		&actual,
		&Value::Array(vec![object(vec![("x", Value::Number(1.0))])]),
		"Value.Convert.Array > Should Convert 12",
	);
}

#[test]
fn value_convert_array_should_convert_13() {
	let schema_value = parse_schema(r#"{"type":"array","items":{"type":"number"}}"#);
	let actual = convert_only(&schema_value, &Value::String("42".to_owned()));
	assert_value_eq(
		&actual,
		&Value::Array(vec![Value::Number(42.0)]),
		"Value.Convert.Array > Should Convert 13",
	);
}

#[test]
fn value_convert_array_should_convert_14() {
	let schema_value = parse_schema(r#"{"type":"array","items":{"type":"boolean"}}"#);
	let actual = convert_only(&schema_value, &Value::String("true".to_owned()));
	assert_value_eq(
		&actual,
		&Value::Array(vec![Value::Bool(true)]),
		"Value.Convert.Array > Should Convert 14",
	);
}

#[test]
fn value_convert_array_should_convert_15() {
	let schema_value = parse_schema(r#"{"type":"array","items":{"type":"boolean"}}"#);
	let actual = convert_only(&schema_value, &Value::Number(0.0));
	assert_value_eq(
		&actual,
		&Value::Array(vec![Value::Bool(false)]),
		"Value.Convert.Array > Should Convert 15",
	);
}

#[test]
fn value_convert_array_should_convert_16() {
	let schema_value = parse_schema(r#"{"type":"array","items":{"type":"number"}}"#);
	let actual = convert_only(&schema_value, &Value::String("hello".to_owned()));
	assert_value_eq(
		&actual,
		&Value::Array(vec![Value::String("hello".to_owned())]),
		"Value.Convert.Array > Should Convert 16",
	);
}

#[test]
fn value_convert_array_should_convert_17() {
	let schema_value = parse_schema(r#"{"type":"array","items":{"type":"number"}}"#);
	let actual = convert_only(&schema_value, &Value::Array(vec![Value::Number(1.0)]));
	assert_value_eq(
		&actual,
		&Value::Array(vec![Value::Number(1.0)]),
		"Value.Convert.Array > Should Convert 17",
	);
}

#[test]
fn value_convert_array_should_convert_18() {
	let schema_value = parse_schema(r#"{"type":"array","items":{"type":"array","items":{"type":"number"}}}"#);
	let actual = convert_only(
		&schema_value,
		&Value::Array(vec![Value::Number(1.0), Value::Number(2.0), Value::Number(3.0)]),
	);
	assert_value_eq(
		&actual,
		&Value::Array(vec![
			Value::Array(vec![Value::Number(1.0)]),
			Value::Array(vec![Value::Number(2.0)]),
			Value::Array(vec![Value::Number(3.0)]),
		]),
		"Value.Convert.Array > Should Convert 18",
	);
	let schema_value = parse_schema(r#"{"type":"array","items":{"type":"array","items":{"type":"number"}}}"#);
	let validator = rusty_schema::Validator::new(
		&schema_value,
		rusty_schema::CompileOptions::new().formats(rusty_schema::formats()),
	)
	.expect("compile");
	assert_eq!(
		validator.check(&Value::Array(vec![
			Value::Array(vec![Value::Number(1.0)]),
			Value::Array(vec![Value::Number(2.0)]),
			Value::Array(vec![Value::Number(3.0)])
		])),
		true,
		"Value.Convert.Array > Should Convert 18"
	);
}

#[test]
fn value_convert_array_should_convert_19() {
	let schema_value = parse_schema(r#"{"type":"array","items":{"type":"number"}}"#);
	let actual = convert_only(
		&schema_value,
		&object(vec![("0", Value::Number(1.0)), ("length", Value::Number(1.0))]),
	);
	assert_value_eq(
		&actual,
		&Value::Array(vec![object(vec![
			("0", Value::Number(1.0)),
			("length", Value::Number(1.0)),
		])]),
		"Value.Convert.Array > Should Convert 19",
	);
}

#[test]
fn value_convert_array_should_convert_20() {
	let schema_value = parse_schema(r#"{"type":"array","items":{"type":"array","items":{"type":"number"}}}"#);
	let actual = convert_only(&schema_value, &Value::Number(42.0));
	assert_value_eq(
		&actual,
		&Value::Array(vec![Value::Array(vec![Value::Number(42.0)])]),
		"Value.Convert.Array > Should Convert 20",
	);
	let schema_value = parse_schema(r#"{"type":"array","items":{"type":"array","items":{"type":"number"}}}"#);
	let validator = rusty_schema::Validator::new(
		&schema_value,
		rusty_schema::CompileOptions::new().formats(rusty_schema::formats()),
	)
	.expect("compile");
	assert_eq!(
		validator.check(&Value::Array(vec![Value::Array(vec![Value::Number(42.0)])])),
		true,
		"Value.Convert.Array > Should Convert 20"
	);
}

#[test]
fn value_convert_array_should_convert_21() {
	let schema_value = parse_schema(r#"{"type":"array","items":{"anyOf":[{"type":"number"},{"type":"string"}]}}"#);
	let actual = convert_only(&schema_value, &Value::Number(1.0));
	assert_value_eq(
		&actual,
		&Value::Array(vec![Value::Number(1.0)]),
		"Value.Convert.Array > Should Convert 21",
	);
	let schema_value = parse_schema(r#"{"type":"array","items":{"anyOf":[{"type":"number"},{"type":"string"}]}}"#);
	let validator = rusty_schema::Validator::new(
		&schema_value,
		rusty_schema::CompileOptions::new().formats(rusty_schema::formats()),
	)
	.expect("compile");
	assert_eq!(
		validator.check(&Value::Array(vec![Value::Number(1.0)])),
		true,
		"Value.Convert.Array > Should Convert 21"
	);
}

#[test]
fn value_convert_array_should_convert_22() {
	let schema_value = parse_schema(r#"{"type":"array","items":{"anyOf":[{"type":"number"},{"type":"string"}]}}"#);
	let actual = convert_only(&schema_value, &Value::String("hello".to_owned()));
	assert_value_eq(
		&actual,
		&Value::Array(vec![Value::String("hello".to_owned())]),
		"Value.Convert.Array > Should Convert 22",
	);
	let schema_value = parse_schema(r#"{"type":"array","items":{"anyOf":[{"type":"number"},{"type":"string"}]}}"#);
	let validator = rusty_schema::Validator::new(
		&schema_value,
		rusty_schema::CompileOptions::new().formats(rusty_schema::formats()),
	)
	.expect("compile");
	assert_eq!(
		validator.check(&Value::Array(vec![Value::String("hello".to_owned())])),
		true,
		"Value.Convert.Array > Should Convert 22"
	);
}

#[test]
fn value_convert_array_should_convert_23() {
	let schema_value = parse_schema(r#"{"type":"array","items":{"anyOf":[{"type":"number"},{"type":"string"}]}}"#);
	let actual = convert_only(
		&schema_value,
		&Value::Array(vec![
			Value::Number(1.0),
			Value::String("hello".to_owned()),
			Value::Bool(true),
			Value::String("3.14".to_owned()),
		]),
	);
	assert_value_eq(
		&actual,
		&Value::Array(vec![
			Value::Number(1.0),
			Value::String("hello".to_owned()),
			Value::Number(1.0),
			Value::String("3.14".to_owned()),
		]),
		"Value.Convert.Array > Should Convert 23",
	);
	let schema_value = parse_schema(r#"{"type":"array","items":{"anyOf":[{"type":"number"},{"type":"string"}]}}"#);
	let validator = rusty_schema::Validator::new(
		&schema_value,
		rusty_schema::CompileOptions::new().formats(rusty_schema::formats()),
	)
	.expect("compile");
	assert_eq!(
		validator.check(&Value::Array(vec![
			Value::Number(1.0),
			Value::String("hello".to_owned()),
			Value::Number(1.0),
			Value::String("3.14".to_owned())
		])),
		true,
		"Value.Convert.Array > Should Convert 23"
	);
}

#[test]
fn value_convert_array_should_convert_24() {
	let schema_value = parse_schema(r#"{"anyOf":[{"type":"array","items":{"type":"number"}},{"type":"string"}]}"#);
	let actual = convert_only(&schema_value, &Value::String("1".to_owned()));
	assert_value_eq(
		&actual,
		&Value::String("1".to_owned()),
		"Value.Convert.Array > Should Convert 24",
	);
	let schema_value = parse_schema(r#"{"anyOf":[{"type":"array","items":{"type":"number"}},{"type":"string"}]}"#);
	let validator = rusty_schema::Validator::new(
		&schema_value,
		rusty_schema::CompileOptions::new().formats(rusty_schema::formats()),
	)
	.expect("compile");
	assert_eq!(
		validator.check(&Value::String("1".to_owned())),
		true,
		"Value.Convert.Array > Should Convert 24"
	);
}

#[test]
fn value_convert_array_should_convert_25() {
	let schema_value = parse_schema(
		r#"{"type":"array","items":{"anyOf":[{"type":"array","items":{"type":"number"}},{"type":"string"}]}}"#,
	);
	let actual = convert_only(&schema_value, &Value::Number(42.0));
	assert_value_eq(
		&actual,
		&Value::Array(vec![Value::Array(vec![Value::Number(42.0)])]),
		"Value.Convert.Array > Should Convert 25",
	);
	let schema_value = parse_schema(
		r#"{"type":"array","items":{"anyOf":[{"type":"array","items":{"type":"number"}},{"type":"string"}]}}"#,
	);
	let validator = rusty_schema::Validator::new(
		&schema_value,
		rusty_schema::CompileOptions::new().formats(rusty_schema::formats()),
	)
	.expect("compile");
	assert_eq!(
		validator.check(&Value::Array(vec![Value::Array(vec![Value::Number(42.0)])])),
		true,
		"Value.Convert.Array > Should Convert 25"
	);
}

#[test]
fn value_convert_array_should_convert_26() {
	let schema_value = parse_schema(
		r#"{"type":"array","items":{"allOf":[{"type":"object","required":["x"],"properties":{"x":{"type":"number"}}},{"type":"object","required":["y"],"properties":{"y":{"type":"number"}}}]}}"#,
	);
	let actual = convert_only(
		&schema_value,
		&object(vec![("x", Value::Number(1.0)), ("y", Value::Number(2.0))]),
	);
	assert_value_eq(
		&actual,
		&Value::Array(vec![object(vec![("x", Value::Number(1.0)), ("y", Value::Number(2.0))])]),
		"Value.Convert.Array > Should Convert 26",
	);
	let schema_value = parse_schema(
		r#"{"type":"array","items":{"allOf":[{"type":"object","required":["x"],"properties":{"x":{"type":"number"}}},{"type":"object","required":["y"],"properties":{"y":{"type":"number"}}}]}}"#,
	);
	let validator = rusty_schema::Validator::new(
		&schema_value,
		rusty_schema::CompileOptions::new().formats(rusty_schema::formats()),
	)
	.expect("compile");
	assert_eq!(
		validator.check(&Value::Array(vec![object(vec![
			("x", Value::Number(1.0)),
			("y", Value::Number(2.0))
		])])),
		true,
		"Value.Convert.Array > Should Convert 26"
	);
}

#[test]
fn value_convert_array_should_convert_27() {
	let schema_value = parse_schema(
		r#"{"type":"array","items":{"allOf":[{"type":"object","required":["x"],"properties":{"x":{"type":"number"}}},{"type":"object","required":["y"],"properties":{"y":{"type":"number"}}}]}}"#,
	);
	let actual = convert_only(
		&schema_value,
		&Value::Array(vec![
			object(vec![
				("x", Value::String("1".to_owned())),
				("y", Value::String("2".to_owned())),
			]),
			object(vec![
				("x", Value::String("3".to_owned())),
				("y", Value::String("4".to_owned())),
			]),
		]),
	);
	assert_value_eq(
		&actual,
		&Value::Array(vec![
			object(vec![("x", Value::Number(1.0)), ("y", Value::Number(2.0))]),
			object(vec![("x", Value::Number(3.0)), ("y", Value::Number(4.0))]),
		]),
		"Value.Convert.Array > Should Convert 27",
	);
	let schema_value = parse_schema(
		r#"{"type":"array","items":{"allOf":[{"type":"object","required":["x"],"properties":{"x":{"type":"number"}}},{"type":"object","required":["y"],"properties":{"y":{"type":"number"}}}]}}"#,
	);
	let validator = rusty_schema::Validator::new(
		&schema_value,
		rusty_schema::CompileOptions::new().formats(rusty_schema::formats()),
	)
	.expect("compile");
	assert_eq!(
		validator.check(&Value::Array(vec![
			object(vec![("x", Value::Number(1.0)), ("y", Value::Number(2.0))]),
			object(vec![("x", Value::Number(3.0)), ("y", Value::Number(4.0))])
		])),
		true,
		"Value.Convert.Array > Should Convert 27"
	);
}

#[test]
fn value_convert_array_should_convert_28() {
	let schema_value = parse_schema(
		r#"{"allOf":[{"type":"array","items":{"type":"number"}},{"type":"array","items":{"type":"number"}}]}"#,
	);
	let actual = convert_only(&schema_value, &Value::Number(42.0));
	assert_value_eq(
		&actual,
		&Value::Array(vec![Value::Number(42.0)]),
		"Value.Convert.Array > Should Convert 28",
	);
	let schema_value = parse_schema(
		r#"{"allOf":[{"type":"array","items":{"type":"number"}},{"type":"array","items":{"type":"number"}}]}"#,
	);
	let validator = rusty_schema::Validator::new(
		&schema_value,
		rusty_schema::CompileOptions::new().formats(rusty_schema::formats()),
	)
	.expect("compile");
	assert_eq!(
		validator.check(&Value::Array(vec![Value::Number(42.0)])),
		true,
		"Value.Convert.Array > Should Convert 28"
	);
}

#[test]
fn value_convert_array_should_convert_29() {
	let schema_value = parse_schema(
		r#"{"allOf":[{"type":"array","items":{"type":"number"}},{"type":"object","required":["x"],"properties":{"x":{"type":"number"}}}]}"#,
	);
	let actual = convert_only(&schema_value, &Value::Number(42.0));
	assert_value_eq(
		&actual,
		&Value::Array(vec![Value::Number(42.0)]),
		"Value.Convert.Array > Should Convert 29",
	);
	let schema_value = parse_schema(
		r#"{"allOf":[{"type":"array","items":{"type":"number"}},{"type":"object","required":["x"],"properties":{"x":{"type":"number"}}}]}"#,
	);
	let validator = rusty_schema::Validator::new(
		&schema_value,
		rusty_schema::CompileOptions::new().formats(rusty_schema::formats()),
	)
	.expect("compile");
	assert_eq!(
		validator.check(&Value::Array(vec![Value::Number(42.0)])),
		false,
		"Value.Convert.Array > Should Convert 29"
	);
}

#[test]
fn value_convert_boolean_should_convert_1() {
	let schema_value = parse_schema(r#"{"type":"boolean"}"#);
	let actual = convert_only(&schema_value, &Value::String("1".to_owned()));
	assert_value_eq(&actual, &Value::Bool(true), "Value.Convert.Boolean > Should Convert 1");
}

#[test]
fn value_convert_boolean_should_convert_2() {
	let schema_value = parse_schema(r#"{"type":"boolean"}"#);
	let actual = convert_only(&schema_value, &Value::String("3.14".to_owned()));
	assert_value_eq(
		&actual,
		&Value::String("3.14".to_owned()),
		"Value.Convert.Boolean > Should Convert 2",
	);
}

#[test]
fn value_convert_boolean_should_convert_3() {
	let schema_value = parse_schema(r#"{"type":"boolean"}"#);
	let actual = convert_only(&schema_value, &Value::String("true".to_owned()));
	assert_value_eq(&actual, &Value::Bool(true), "Value.Convert.Boolean > Should Convert 3");
}

#[test]
fn value_convert_boolean_should_convert_4() {
	let schema_value = parse_schema(r#"{"type":"boolean"}"#);
	let actual = convert_only(&schema_value, &Value::String("false".to_owned()));
	assert_value_eq(&actual, &Value::Bool(false), "Value.Convert.Boolean > Should Convert 4");
}

#[test]
fn value_convert_boolean_should_convert_5() {
	let schema_value = parse_schema(r#"{"type":"boolean"}"#);
	let actual = convert_only(&schema_value, &Value::Number(1.0));
	assert_value_eq(&actual, &Value::Bool(true), "Value.Convert.Boolean > Should Convert 5");
}

#[test]
fn value_convert_boolean_should_convert_6() {
	let schema_value = parse_schema(r#"{"type":"boolean"}"#);
	let actual = convert_only(&schema_value, &Value::Number(3.14));
	assert_value_eq(
		&actual,
		&Value::Number(3.14),
		"Value.Convert.Boolean > Should Convert 6",
	);
}

#[test]
fn value_convert_boolean_should_convert_7() {
	let schema_value = parse_schema(r#"{"type":"boolean"}"#);
	let actual = convert_only(&schema_value, &Value::Number(1.1));
	assert_value_eq(&actual, &Value::Number(1.1), "Value.Convert.Boolean > Should Convert 7");
}

#[test]
fn value_convert_boolean_should_convert_8() {
	let schema_value = parse_schema(r#"{"type":"boolean"}"#);
	let actual = convert_only(&schema_value, &Value::Bool(true));
	assert_value_eq(&actual, &Value::Bool(true), "Value.Convert.Boolean > Should Convert 8");
}

#[test]
fn value_convert_boolean_should_convert_9() {
	let schema_value = parse_schema(r#"{"type":"boolean"}"#);
	let actual = convert_only(&schema_value, &Value::Bool(false));
	assert_value_eq(&actual, &Value::Bool(false), "Value.Convert.Boolean > Should Convert 9");
}

#[test]
fn value_convert_boolean_should_convert_10() {
	let schema_value = parse_schema(r#"{"type":"boolean"}"#);
	let actual = convert_only(&schema_value, &Value::String("hello".to_owned()));
	assert_value_eq(
		&actual,
		&Value::String("hello".to_owned()),
		"Value.Convert.Boolean > Should Convert 10",
	);
}

#[test]
fn value_convert_boolean_should_convert_11() {
	let schema_value = parse_schema(r#"{"type":"boolean"}"#);
	let actual = convert_only(&schema_value, &Value::String("true".to_owned()));
	assert_value_eq(&actual, &Value::Bool(true), "Value.Convert.Boolean > Should Convert 11");
}

#[test]
fn value_convert_boolean_should_convert_12() {
	let schema_value = parse_schema(r#"{"type":"boolean"}"#);
	let actual = convert_only(&schema_value, &Value::String("TRUE".to_owned()));
	assert_value_eq(&actual, &Value::Bool(true), "Value.Convert.Boolean > Should Convert 12");
}

#[test]
fn value_convert_boolean_should_convert_13() {
	let schema_value = parse_schema(r#"{"type":"boolean"}"#);
	let actual = convert_only(&schema_value, &Value::String("false".to_owned()));
	assert_value_eq(
		&actual,
		&Value::Bool(false),
		"Value.Convert.Boolean > Should Convert 13",
	);
}

#[test]
fn value_convert_boolean_should_convert_14() {
	let schema_value = parse_schema(r#"{"type":"boolean"}"#);
	let actual = convert_only(&schema_value, &Value::String("0".to_owned()));
	assert_value_eq(
		&actual,
		&Value::Bool(false),
		"Value.Convert.Boolean > Should Convert 14",
	);
}

#[test]
fn value_convert_boolean_should_convert_15() {
	let schema_value = parse_schema(r#"{"type":"boolean"}"#);
	let actual = convert_only(&schema_value, &Value::String("1".to_owned()));
	assert_value_eq(&actual, &Value::Bool(true), "Value.Convert.Boolean > Should Convert 15");
}

#[test]
fn value_convert_boolean_should_convert_16() {
	let schema_value = parse_schema(r#"{"type":"boolean","default":true}"#);
	let actual = convert_only(&schema_value, &Value::String("0".to_owned()));
	assert_value_eq(
		&actual,
		&Value::Bool(false),
		"Value.Convert.Boolean > Should Convert 16",
	);
}

#[test]
fn value_convert_boolean_should_convert_17() {
	let schema_value = parse_schema(r#"{"type":"boolean","default":false}"#);
	let actual = convert_only(&schema_value, &Value::String("1".to_owned()));
	assert_value_eq(&actual, &Value::Bool(true), "Value.Convert.Boolean > Should Convert 17");
}

#[test]
fn value_convert_boolean_should_convert_18() {
	let schema_value = parse_schema(r#"{"type":"boolean","default":true}"#);
	let actual = convert_only(&schema_value, &Value::String("2".to_owned()));
	assert_value_eq(
		&actual,
		&Value::String("2".to_owned()),
		"Value.Convert.Boolean > Should Convert 18",
	);
}

#[test]
fn value_convert_boolean_should_convert_19() {
	let schema_value = parse_schema(r#"{"type":"boolean"}"#);
	let actual = convert_only(&schema_value, &Value::Number(0.0));
	assert_value_eq(
		&actual,
		&Value::Bool(false),
		"Value.Convert.Boolean > Should Convert 19",
	);
}

#[test]
fn value_convert_boolean_should_convert_20() {
	let schema_value = parse_schema(r#"{"type":"boolean"}"#);
	let actual = convert_only(&schema_value, &Value::BigInt(1));
	assert_value_eq(&actual, &Value::Bool(true), "Value.Convert.Boolean > Should Convert 20");
}

#[test]
fn value_convert_boolean_should_convert_21() {
	let schema_value = parse_schema(r#"{"type":"boolean"}"#);
	let actual = convert_only(&schema_value, &Value::Number(1.0));
	assert_value_eq(&actual, &Value::Bool(true), "Value.Convert.Boolean > Should Convert 21");
}

#[test]
fn value_convert_boolean_should_convert_22() {
	let schema_value = parse_schema(r#"{"type":"boolean"}"#);
	let actual = convert_only(&schema_value, &Value::Number(2.0));
	assert_value_eq(
		&actual,
		&Value::Number(2.0),
		"Value.Convert.Boolean > Should Convert 22",
	);
}

#[test]
fn value_convert_boolean_should_convert_23() {
	let schema_value = parse_schema(r#"{"type":"boolean","default":true}"#);
	let actual = convert_only(&schema_value, &Value::Number(0.0));
	assert_value_eq(
		&actual,
		&Value::Bool(false),
		"Value.Convert.Boolean > Should Convert 23",
	);
}

#[test]
fn value_convert_boolean_should_convert_24() {
	let schema_value = parse_schema(r#"{"type":"boolean","default":false}"#);
	let actual = convert_only(&schema_value, &Value::Number(1.0));
	assert_value_eq(&actual, &Value::Bool(true), "Value.Convert.Boolean > Should Convert 24");
}

#[test]
fn value_convert_boolean_should_convert_25() {
	let schema_value = parse_schema(r#"{"type":"boolean","default":true}"#);
	let actual = convert_only(&schema_value, &Value::Number(2.0));
	assert_value_eq(
		&actual,
		&Value::Number(2.0),
		"Value.Convert.Boolean > Should Convert 25",
	);
}

#[test]
fn value_convert_boolean_should_convert_26() {
	let schema_value = parse_schema(r#"{"type":"boolean"}"#);
	let actual = convert_only(&schema_value, &Value::Bool(true));
	assert_value_eq(&actual, &Value::Bool(true), "Value.Convert.Boolean > Should Convert 26");
}

#[test]
fn value_convert_boolean_should_convert_27() {
	let schema_value = parse_schema(r#"{"type":"boolean"}"#);
	let actual = convert_only(&schema_value, &Value::Bool(false));
	assert_value_eq(
		&actual,
		&Value::Bool(false),
		"Value.Convert.Boolean > Should Convert 27",
	);
}

#[test]
fn value_convert_boolean_should_convert_28() {
	let schema_value = parse_schema(r#"{"type":"boolean"}"#);
	let actual = convert_only(&schema_value, &object(vec![]));
	assert_value_eq(&actual, &object(vec![]), "Value.Convert.Boolean > Should Convert 28");
}

#[test]
fn value_convert_boolean_should_convert_29() {
	let schema_value = parse_schema(r#"{"type":"boolean"}"#);
	let actual = convert_only(&schema_value, &Value::Array(vec![]));
	assert_value_eq(
		&actual,
		&Value::Array(vec![]),
		"Value.Convert.Boolean > Should Convert 29",
	);
}

#[test]
fn value_convert_boolean_should_convert_17_1() {
	let schema_value = parse_schema(r#"{"type":"boolean"}"#);
	let actual = convert_only(&schema_value, &Value::BigInt(0));
	assert_value_eq(
		&actual,
		&Value::Bool(false),
		"Value.Convert.Boolean > Should Convert 17",
	);
}

#[test]
fn value_convert_boolean_should_convert_18_1() {
	let schema_value = parse_schema(r#"{"type":"boolean"}"#);
	let actual = convert_only(&schema_value, &Value::BigInt(1));
	assert_value_eq(&actual, &Value::Bool(true), "Value.Convert.Boolean > Should Convert 18");
}

#[test]
fn value_convert_boolean_should_convert_19_1() {
	let schema_value = parse_schema(r#"{"type":"boolean"}"#);
	let actual = convert_only(&schema_value, &Value::BigInt(2));
	assert_value_eq(&actual, &Value::BigInt(2), "Value.Convert.Boolean > Should Convert 19");
}

#[test]
fn value_convert_boolean_should_convert_20_1() {
	let schema_value = parse_schema(r#"{"type":"boolean"}"#);
	let actual = convert_only(&schema_value, &Value::Bool(true));
	assert_value_eq(&actual, &Value::Bool(true), "Value.Convert.Boolean > Should Convert 20");
}

#[test]
fn value_convert_boolean_should_convert_21_1() {
	let schema_value = parse_schema(r#"{"type":"boolean"}"#);
	let actual = convert_only(&schema_value, &Value::Bool(false));
	assert_value_eq(
		&actual,
		&Value::Bool(false),
		"Value.Convert.Boolean > Should Convert 21",
	);
}

#[test]
fn value_convert_boolean_should_convert_22_1() {
	let schema_value = parse_schema(r#"{"type":"boolean"}"#);
	let actual = convert_only(&schema_value, &Value::Null);
	assert_value_eq(
		&actual,
		&Value::Bool(false),
		"Value.Convert.Boolean > Should Convert 22",
	);
}

#[test]
fn value_convert_boolean_should_convert_23_1() {
	let schema_value = parse_schema(r#"{"type":"boolean"}"#);
	let actual = convert_only(&schema_value, &Value::Undefined);
	assert_value_eq(
		&actual,
		&Value::Bool(false),
		"Value.Convert.Boolean > Should Convert 23",
	);
}

#[test]
fn value_convert_enum_should_convert_1() {
	let schema_value = parse_schema(r#"{"type":"object","required":["x"],"properties":{"x":{"enum":[1,2,"hello"]}}}"#);
	let actual = convert_only(&schema_value, &object(vec![("x", Value::String("1".to_owned()))]));
	assert_value_eq(
		&actual,
		&object(vec![("x", Value::Number(1.0))]),
		"Value.Convert.Enum > Should Convert 1",
	);
	let schema_value = parse_schema(r#"{"type":"object","required":["x"],"properties":{"x":{"enum":[1,2,"hello"]}}}"#);
	let actual = convert_only(&schema_value, &object(vec![("x", Value::String("2".to_owned()))]));
	assert_value_eq(
		&actual,
		&object(vec![("x", Value::Number(2.0))]),
		"Value.Convert.Enum > Should Convert 1",
	);
	let schema_value = parse_schema(r#"{"type":"object","required":["x"],"properties":{"x":{"enum":[1,2,"hello"]}}}"#);
	let actual = convert_only(&schema_value, &object(vec![("x", Value::String("hello".to_owned()))]));
	assert_value_eq(
		&actual,
		&object(vec![("x", Value::String("hello".to_owned()))]),
		"Value.Convert.Enum > Should Convert 1",
	);
	let schema_value = parse_schema(r#"{"type":"object","required":["x"],"properties":{"x":{"enum":[1,2,"hello"]}}}"#);
	let actual = convert_only(&schema_value, &object(vec![("x", Value::String("world".to_owned()))]));
	assert_value_eq(
		&actual,
		&object(vec![("x", Value::String("world".to_owned()))]),
		"Value.Convert.Enum > Should Convert 1",
	);
}

#[test]
fn value_convert_integer_should_convert_1() {
	let schema_value = parse_schema(r#"{"type":"integer"}"#);
	let actual = convert_only(&schema_value, &Value::String("3.14".to_owned()));
	assert_value_eq(&actual, &Value::Number(3.0), "Value.Convert.Integer > Should Convert 1");
}

#[test]
fn value_convert_integer_should_convert_2() {
	let schema_value = parse_schema(r#"{"type":"integer"}"#);
	let actual = convert_only(&schema_value, &Value::String("42".to_owned()));
	assert_value_eq(
		&actual,
		&Value::Number(42.0),
		"Value.Convert.Integer > Should Convert 2",
	);
}

#[test]
fn value_convert_integer_should_convert_3() {
	let schema_value = parse_schema(r#"{"type":"integer"}"#);
	let actual = convert_only(&schema_value, &Value::Bool(true));
	assert_value_eq(&actual, &Value::Number(1.0), "Value.Convert.Integer > Should Convert 3");
}

#[test]
fn value_convert_integer_should_convert_4() {
	let schema_value = parse_schema(r#"{"type":"integer"}"#);
	let actual = convert_only(&schema_value, &Value::Bool(false));
	assert_value_eq(&actual, &Value::Number(0.0), "Value.Convert.Integer > Should Convert 4");
}

#[test]
fn value_convert_integer_should_convert_5() {
	let schema_value = parse_schema(r#"{"type":"integer"}"#);
	let actual = convert_only(&schema_value, &Value::Number(3.14));
	assert_value_eq(&actual, &Value::Number(3.0), "Value.Convert.Integer > Should Convert 5");
}

#[test]
fn value_convert_integer_should_convert_6() {
	let schema_value = parse_schema(r#"{"type":"integer"}"#);
	let actual = convert_only(&schema_value, &Value::String("hello".to_owned()));
	assert_value_eq(
		&actual,
		&Value::String("hello".to_owned()),
		"Value.Convert.Integer > Should Convert 6",
	);
}

#[test]
fn value_convert_integer_should_convert_7() {
	let schema_value = parse_schema(r#"{"type":"integer"}"#);
	let actual = convert_only(&schema_value, &Value::String("3.14".to_owned()));
	assert_value_eq(&actual, &Value::Number(3.0), "Value.Convert.Integer > Should Convert 7");
}

#[test]
fn value_convert_integer_should_convert_8() {
	let schema_value = parse_schema(r#"{"type":"integer"}"#);
	let actual = convert_only(&schema_value, &Value::String("-0".to_owned()));
	assert_value_eq(
		&actual,
		&Value::Number(-0.0),
		"Value.Convert.Integer > Should Convert 8",
	);
}

#[test]
fn value_convert_integer_should_convert_9() {
	let schema_value = parse_schema(r#"{"type":"integer"}"#);
	let actual = convert_only(&schema_value, &Value::String("-100".to_owned()));
	assert_value_eq(
		&actual,
		&Value::Number(-100.0),
		"Value.Convert.Integer > Should Convert 9",
	);
}

#[test]
fn value_convert_integer_should_convert_10() {
	let schema_value = parse_schema(r#"{"type":"integer"}"#);
	let actual = convert_only(&schema_value, &Value::Number(42.0));
	assert_value_eq(
		&actual,
		&Value::Number(42.0),
		"Value.Convert.Integer > Should Convert 10",
	);
}

#[test]
fn value_convert_integer_should_convert_11() {
	let schema_value = parse_schema(r#"{"type":"integer"}"#);
	let actual = convert_only(&schema_value, &Value::Bool(true));
	assert_value_eq(
		&actual,
		&Value::Number(1.0),
		"Value.Convert.Integer > Should Convert 11",
	);
}

#[test]
fn value_convert_integer_should_convert_12() {
	let schema_value = parse_schema(r#"{"type":"integer"}"#);
	let actual = convert_only(&schema_value, &Value::Bool(false));
	assert_value_eq(
		&actual,
		&Value::Number(0.0),
		"Value.Convert.Integer > Should Convert 12",
	);
}

#[test]
fn value_convert_integer_should_convert_13() {
	let schema_value = parse_schema(r#"{"type":"integer"}"#);
	let actual = convert_only(&schema_value, &object(vec![]));
	assert_value_eq(&actual, &object(vec![]), "Value.Convert.Integer > Should Convert 13");
}

#[test]
fn value_convert_integer_should_convert_14() {
	let schema_value = parse_schema(r#"{"type":"integer"}"#);
	let actual = convert_only(&schema_value, &Value::Array(vec![]));
	assert_value_eq(
		&actual,
		&Value::Array(vec![]),
		"Value.Convert.Integer > Should Convert 14",
	);
}

#[test]
fn value_convert_integer_should_convert_15() {
	let schema_value = parse_schema(r#"{"type":"integer"}"#);
	let actual = convert_only(&schema_value, &Value::Number(1738213389080.0));
	assert_value_eq(
		&actual,
		&Value::Number(1738213389080.0),
		"Value.Convert.Integer > Should Convert 15",
	);
}

#[test]
fn value_convert_integer_should_convert_16() {
	let schema_value = parse_schema(r#"{"type":"integer"}"#);
	let actual = convert_only(&schema_value, &Value::Number(1738213389080.5554));
	assert_value_eq(
		&actual,
		&Value::Number(1738213389080.0),
		"Value.Convert.Integer > Should Convert 16",
	);
}

#[test]
fn value_convert_integer_should_convert_17() {
	let schema_value = parse_schema(r#"{"type":"integer"}"#);
	let actual = convert_only(&schema_value, &Value::String("1738213389080".to_owned()));
	assert_value_eq(
		&actual,
		&Value::Number(1738213389080.0),
		"Value.Convert.Integer > Should Convert 17",
	);
}

#[test]
fn value_convert_integer_should_convert_18() {
	let schema_value = parse_schema(r#"{"type":"integer"}"#);
	let actual = convert_only(&schema_value, &Value::String("1738213389080.555".to_owned()));
	assert_value_eq(
		&actual,
		&Value::Number(1738213389080.0),
		"Value.Convert.Integer > Should Convert 18",
	);
}

#[test]
fn value_convert_intersect_should_convert_intersected_objects() {
	let schema_value = parse_schema(
		r#"{"allOf":[{"type":"object","required":["x"],"properties":{"x":{"type":"number"}}},{"type":"object","required":["y"],"properties":{"y":{"type":"number"}}}]}"#,
	);
	let actual = convert_only(
		&schema_value,
		&object(vec![
			("x", Value::String("1".to_owned())),
			("y", Value::String("2".to_owned())),
		]),
	);
	assert_value_eq(
		&actual,
		&object(vec![("x", Value::Number(1.0)), ("y", Value::Number(2.0))]),
		"Value.Convert.Intersect > Should Convert intersected objects",
	);
}

#[test]
fn value_convert_intersect_should_complex_intersect_1() {
	let schema_value = parse_schema(
		r#"{"allOf":[{"type":"number"},{"type":"object","required":["x"],"properties":{"x":{"type":"number"}}},{"type":"object","required":["y"],"properties":{"y":{"type":"number"}}}]}"#,
	);
	let actual = convert_only(
		&schema_value,
		&object(vec![
			("x", Value::String("1".to_owned())),
			("y", Value::String("2".to_owned())),
		]),
	);
	assert_value_eq(
		&actual,
		&object(vec![("x", Value::Number(1.0)), ("y", Value::Number(2.0))]),
		"Value.Convert.Intersect > Should complex intersect 1",
	);
}

#[test]
fn value_convert_intersect_should_complex_intersect_2() {
	let schema_value = parse_schema(
		r#"{"allOf":[{"type":"object","required":["x"],"properties":{"x":{"type":"number"}}},{"type":"object","required":["y"],"properties":{"y":{"type":"number"}}},{"type":"number"}]}"#,
	);
	let actual = convert_only(
		&schema_value,
		&object(vec![
			("x", Value::String("3".to_owned())),
			("y", Value::String("4".to_owned())),
		]),
	);
	assert_value_eq(
		&actual,
		&object(vec![("x", Value::Number(3.0)), ("y", Value::Number(4.0))]),
		"Value.Convert.Intersect > Should complex intersect 2",
	);
}

#[test]
fn value_convert_intersect_should_complex_intersect_3() {
	let schema_value = parse_schema(
		r#"{"allOf":[{"type":"number"},{"type":"object","required":["x"],"properties":{"x":{"type":"number"}}},{"type":"object","required":["y"],"properties":{"y":{"type":"number"}}}]}"#,
	);
	let actual = convert_only(&schema_value, &Value::String("123".to_owned()));
	assert_value_eq(
		&actual,
		&Value::Number(123.0),
		"Value.Convert.Intersect > Should complex intersect 3",
	);
}

#[test]
fn value_convert_literal_literalstring_should_convert_1() {
	let schema_value = parse_schema(r#"{"type":"string","const":"1"}"#);
	let actual = convert_only(&schema_value, &Value::Number(1.0));
	assert_value_eq(
		&actual,
		&Value::String("1".to_owned()),
		"Value.Convert.Literal > LiteralString: Should convert 1",
	);
}

#[test]
fn value_convert_literal_literalstring_should_convert_2() {
	let schema_value = parse_schema(r#"{"type":"string","const":"1"}"#);
	let actual = convert_only(&schema_value, &Value::Number(2.0));
	assert_value_eq(
		&actual,
		&Value::Number(2.0),
		"Value.Convert.Literal > LiteralString: Should convert 2",
	);
}

#[test]
fn value_convert_literal_literalstring_should_convert_3() {
	let schema_value = parse_schema(r#"{"type":"string","const":"true"}"#);
	let actual = convert_only(&schema_value, &Value::Bool(true));
	assert_value_eq(
		&actual,
		&Value::String("true".to_owned()),
		"Value.Convert.Literal > LiteralString: Should convert 3",
	);
}

#[test]
fn value_convert_literal_literalnumber_should_convert_1() {
	let schema_value = parse_schema(r#"{"type":"number","const":3.14}"#);
	let actual = convert_only(&schema_value, &Value::String("3.14".to_owned()));
	assert_value_eq(
		&actual,
		&Value::Number(3.14),
		"Value.Convert.Literal > LiteralNumber: Should convert 1",
	);
}

#[test]
fn value_convert_literal_literalnumber_should_convert_2() {
	let schema_value = parse_schema(r#"{"type":"number","const":3.14}"#);
	let actual = convert_only(&schema_value, &Value::String("3.15".to_owned()));
	assert_value_eq(
		&actual,
		&Value::String("3.15".to_owned()),
		"Value.Convert.Literal > LiteralNumber: Should convert 2",
	);
}

#[test]
fn value_convert_literal_literalnumber_should_convert_3() {
	let schema_value = parse_schema(r#"{"type":"number","const":1}"#);
	let actual = convert_only(&schema_value, &Value::Bool(true));
	assert_value_eq(
		&actual,
		&Value::Number(1.0),
		"Value.Convert.Literal > LiteralNumber: Should convert 3",
	);
}

#[test]
fn value_convert_literal_literalnumber_should_convert_4() {
	let schema_value = parse_schema(r#"{"type":"number","const":0}"#);
	let actual = convert_only(&schema_value, &Value::Bool(false));
	assert_value_eq(
		&actual,
		&Value::Number(0.0),
		"Value.Convert.Literal > LiteralNumber: Should convert 4",
	);
}

#[test]
fn value_convert_literal_literalnumber_should_convert_5() {
	let schema_value = parse_schema(r#"{"type":"number","const":2}"#);
	let actual = convert_only(&schema_value, &Value::Bool(true));
	assert_value_eq(
		&actual,
		&Value::Bool(true),
		"Value.Convert.Literal > LiteralNumber: Should convert 5",
	);
}

#[test]
fn value_convert_literal_literalboolean_should_convert_1() {
	let schema_value = parse_schema(r#"{"type":"boolean","const":true}"#);
	let actual = convert_only(&schema_value, &Value::Number(3.14));
	assert_value_eq(
		&actual,
		&Value::Number(3.14),
		"Value.Convert.Literal > LiteralBoolean: Should convert 1",
	);
}

#[test]
fn value_convert_literal_literalboolean_should_convert_2() {
	let schema_value = parse_schema(r#"{"type":"boolean","const":true}"#);
	let actual = convert_only(&schema_value, &Value::Number(1.0));
	assert_value_eq(
		&actual,
		&Value::Bool(true),
		"Value.Convert.Literal > LiteralBoolean: Should convert 2",
	);
}

#[test]
fn value_convert_literal_literalboolean_should_convert_3() {
	let schema_value = parse_schema(r#"{"type":"boolean","const":true}"#);
	let actual = convert_only(&schema_value, &Value::String("true".to_owned()));
	assert_value_eq(
		&actual,
		&Value::Bool(true),
		"Value.Convert.Literal > LiteralBoolean: Should convert 3",
	);
}

#[test]
fn value_convert_literal_literalboolean_should_convert_4() {
	let schema_value = parse_schema(r#"{"type":"boolean","const":false}"#);
	let actual = convert_only(&schema_value, &Value::String("false".to_owned()));
	assert_value_eq(
		&actual,
		&Value::Bool(false),
		"Value.Convert.Literal > LiteralBoolean: Should convert 4",
	);
}

#[test]
fn value_convert_literal_literalboolean_should_convert_5() {
	let schema_value = parse_schema(r#"{"type":"boolean","const":true}"#);
	let actual = convert_only(&schema_value, &Value::String("1".to_owned()));
	assert_value_eq(
		&actual,
		&Value::Bool(true),
		"Value.Convert.Literal > LiteralBoolean: Should convert 5",
	);
}

#[test]
fn value_convert_literal_literalboolean_should_convert_6() {
	let schema_value = parse_schema(r#"{"type":"boolean","const":false}"#);
	let actual = convert_only(&schema_value, &Value::String("0".to_owned()));
	assert_value_eq(
		&actual,
		&Value::Bool(false),
		"Value.Convert.Literal > LiteralBoolean: Should convert 6",
	);
}

#[test]
fn value_convert_literal_literalboolean_should_convert_7() {
	let schema_value = parse_schema(r#"{"type":"boolean","const":false}"#);
	let actual = convert_only(&schema_value, &Value::String("2".to_owned()));
	assert_value_eq(
		&actual,
		&Value::String("2".to_owned()),
		"Value.Convert.Literal > LiteralBoolean: Should convert 7",
	);
}

#[test]
fn value_convert_literal_literalbigint_should_convert_1() {
	let schema_value = parse_schema(r#"{"type":"bigint","const":100}"#);
	let actual = convert_only(&schema_value, &Value::BigInt(100));
	assert_value_eq(
		&actual,
		&Value::BigInt(100),
		"Value.Convert.Literal > LiteralBigInt: Should convert 1",
	);
}

#[test]
fn value_convert_literal_literalbigint_should_convert_2() {
	let schema_value = parse_schema(r#"{"type":"bigint","const":100}"#);
	let actual = convert_only(&schema_value, &Value::Number(100.0));
	assert_value_eq(
		&actual,
		&Value::BigInt(100),
		"Value.Convert.Literal > LiteralBigInt: Should convert 2",
	);
}

#[test]
fn value_convert_literal_literalbigint_should_convert_3() {
	let schema_value = parse_schema(r#"{"type":"bigint","const":1}"#);
	let actual = convert_only(&schema_value, &Value::String("true".to_owned()));
	assert_value_eq(
		&actual,
		&Value::BigInt(1),
		"Value.Convert.Literal > LiteralBigInt: Should convert 3",
	);
}

#[test]
fn value_convert_literal_literalbigint_should_convert_4() {
	let schema_value = parse_schema(r#"{"type":"bigint","const":0}"#);
	let actual = convert_only(&schema_value, &Value::String("false".to_owned()));
	assert_value_eq(
		&actual,
		&Value::BigInt(0),
		"Value.Convert.Literal > LiteralBigInt: Should convert 4",
	);
}

#[test]
fn value_convert_literal_literalbigint_should_convert_5() {
	let schema_value = parse_schema(r#"{"type":"bigint","const":1}"#);
	let actual = convert_only(&schema_value, &Value::String("1".to_owned()));
	assert_value_eq(
		&actual,
		&Value::BigInt(1),
		"Value.Convert.Literal > LiteralBigInt: Should convert 5",
	);
}

#[test]
fn value_convert_literal_literalbigint_should_convert_6() {
	let schema_value = parse_schema(r#"{"type":"bigint","const":0}"#);
	let actual = convert_only(&schema_value, &Value::String("0".to_owned()));
	assert_value_eq(
		&actual,
		&Value::BigInt(0),
		"Value.Convert.Literal > LiteralBigInt: Should convert 6",
	);
}

#[test]
fn value_convert_literal_literalbigint_should_convert_7() {
	let schema_value = parse_schema(r#"{"type":"bigint","const":100}"#);
	let actual = convert_only(&schema_value, &Value::String("2".to_owned()));
	assert_value_eq(
		&actual,
		&Value::String("2".to_owned()),
		"Value.Convert.Literal > LiteralBigInt: Should convert 7",
	);
}

#[test]
fn value_convert_literal_literalbigint_should_convert_1_1() {
	let schema_value = parse_schema(r#"{"type":"bigint","const":100}"#);
	let actual = convert_only(&schema_value, &Value::BigInt(100));
	assert_value_eq(
		&actual,
		&Value::BigInt(100),
		"Value.Convert.Literal > LiteralBigInt: Should convert 1",
	);
}

#[test]
fn value_convert_literal_literalbigint_should_convert_2_1() {
	let schema_value = parse_schema(r#"{"type":"bigint","const":100}"#);
	let actual = convert_only(&schema_value, &Value::Number(100.0));
	assert_value_eq(
		&actual,
		&Value::BigInt(100),
		"Value.Convert.Literal > LiteralBigInt: Should convert 2",
	);
}

#[test]
fn value_convert_literal_literalbigint_should_convert_3_1() {
	let schema_value = parse_schema(r#"{"type":"bigint","const":1}"#);
	let actual = convert_only(&schema_value, &Value::String("true".to_owned()));
	assert_value_eq(
		&actual,
		&Value::BigInt(1),
		"Value.Convert.Literal > LiteralBigInt: Should convert 3",
	);
}

#[test]
fn value_convert_literal_literalbigint_should_convert_4_1() {
	let schema_value = parse_schema(r#"{"type":"bigint","const":0}"#);
	let actual = convert_only(&schema_value, &Value::String("false".to_owned()));
	assert_value_eq(
		&actual,
		&Value::BigInt(0),
		"Value.Convert.Literal > LiteralBigInt: Should convert 4",
	);
}

#[test]
fn value_convert_literal_literalbigint_should_convert_5_1() {
	let schema_value = parse_schema(r#"{"type":"bigint","const":1}"#);
	let actual = convert_only(&schema_value, &Value::String("1".to_owned()));
	assert_value_eq(
		&actual,
		&Value::BigInt(1),
		"Value.Convert.Literal > LiteralBigInt: Should convert 5",
	);
}

#[test]
fn value_convert_literal_literalbigint_should_convert_6_1() {
	let schema_value = parse_schema(r#"{"type":"bigint","const":0}"#);
	let actual = convert_only(&schema_value, &Value::String("0".to_owned()));
	assert_value_eq(
		&actual,
		&Value::BigInt(0),
		"Value.Convert.Literal > LiteralBigInt: Should convert 6",
	);
}

#[test]
fn value_convert_literal_literalbigint_should_convert_7_1() {
	let schema_value = parse_schema(r#"{"type":"bigint","const":100}"#);
	let actual = convert_only(&schema_value, &Value::String("2".to_owned()));
	assert_value_eq(
		&actual,
		&Value::String("2".to_owned()),
		"Value.Convert.Literal > LiteralBigInt: Should convert 7",
	);
}

#[test]
fn value_convert_never_should_not_1() {
	let schema_value = parse_schema(r#"{"not":{}}"#);
	let actual = convert_only(&schema_value, &Value::Bool(true));
	assert_value_eq(&actual, &Value::Bool(true), "Value.Convert.Never > Should not 1");
}

#[test]
fn value_convert_never_should_not_2() {
	let schema_value = parse_schema(r#"{"not":{}}"#);
	let actual = convert_only(&schema_value, &Value::Number(42.0));
	assert_value_eq(&actual, &Value::Number(42.0), "Value.Convert.Never > Should not 2");
}

#[test]
fn value_convert_never_should_not_3() {
	let schema_value = parse_schema(r#"{"not":{}}"#);
	let actual = convert_only(&schema_value, &Value::String("true".to_owned()));
	assert_value_eq(
		&actual,
		&Value::String("true".to_owned()),
		"Value.Convert.Never > Should not 3",
	);
}

#[test]
fn value_convert_null_should_convert_1() {
	let schema_value = parse_schema(r#"{"type":"null"}"#);
	let actual = convert_only(&schema_value, &Value::String("null".to_owned()));
	assert_value_eq(&actual, &Value::Null, "Value.Convert.Null > Should Convert 1");
}

#[test]
fn value_convert_null_should_convert_2() {
	let schema_value = parse_schema(r#"{"type":"null"}"#);
	let actual = convert_only(&schema_value, &Value::String("NULL".to_owned()));
	assert_value_eq(&actual, &Value::Null, "Value.Convert.Null > Should Convert 2");
}

#[test]
fn value_convert_null_should_convert_3() {
	let schema_value = parse_schema(r#"{"type":"null"}"#);
	let actual = convert_only(&schema_value, &Value::String("nil".to_owned()));
	assert_value_eq(
		&actual,
		&Value::String("nil".to_owned()),
		"Value.Convert.Null > Should Convert 3",
	);
}

#[test]
fn value_convert_null_should_convert_4() {
	let schema_value = parse_schema(r#"{"type":"null"}"#);
	let actual = convert_only(&schema_value, &Value::String("undefined".to_owned()));
	assert_value_eq(&actual, &Value::Null, "Value.Convert.Null > Should Convert 4");
}

#[test]
fn value_convert_null_should_convert_5() {
	let schema_value = parse_schema(r#"{"type":"null"}"#);
	let actual = convert_only(&schema_value, &Value::String("hello".to_owned()));
	assert_value_eq(
		&actual,
		&Value::String("hello".to_owned()),
		"Value.Convert.Null > Should Convert 5",
	);
}

#[test]
fn value_convert_null_should_convert_6() {
	let schema_value = parse_schema(r#"{"type":"null"}"#);
	let actual = convert_only(&schema_value, &Value::Null);
	assert_value_eq(&actual, &Value::Null, "Value.Convert.Null > Should Convert 6");
}

#[test]
fn value_convert_null_should_convert_7() {
	let schema_value = parse_schema(r#"{"type":"null"}"#);
	let actual = convert_only(&schema_value, &Value::Number(0.0));
	assert_value_eq(&actual, &Value::Null, "Value.Convert.Null > Should Convert 7");
}

#[test]
fn value_convert_null_should_convert_8() {
	let schema_value = parse_schema(r#"{"type":"null"}"#);
	let actual = convert_only(&schema_value, &Value::Bool(false));
	assert_value_eq(&actual, &Value::Null, "Value.Convert.Null > Should Convert 8");
}

#[test]
fn value_convert_null_should_convert_9() {
	let schema_value = parse_schema(r#"{"type":"null"}"#);
	let actual = convert_only(&schema_value, &Value::String("".to_owned()));
	assert_value_eq(&actual, &Value::Null, "Value.Convert.Null > Should Convert 9");
}

#[test]
fn value_convert_null_should_convert_10() {
	let schema_value = parse_schema(r#"{"type":"null"}"#);
	let actual = convert_only(&schema_value, &Value::BigInt(0));
	assert_value_eq(&actual, &Value::Null, "Value.Convert.Null > Should Convert 10");
}

#[test]
fn value_convert_null_should_convert_11() {
	let schema_value = parse_schema(r#"{"type":"null"}"#);
	let actual = convert_only(&schema_value, &Value::BigInt(1));
	assert_value_eq(&actual, &Value::BigInt(1), "Value.Convert.Null > Should Convert 11");
}

#[test]
fn value_convert_null_should_convert_12() {
	let schema_value = parse_schema(r#"{"type":"null"}"#);
	let actual = convert_only(&schema_value, &Value::Bool(false));
	assert_value_eq(&actual, &Value::Null, "Value.Convert.Null > Should Convert 12");
}

#[test]
fn value_convert_null_should_convert_13() {
	let schema_value = parse_schema(r#"{"type":"null"}"#);
	let actual = convert_only(&schema_value, &Value::Bool(true));
	assert_value_eq(&actual, &Value::Bool(true), "Value.Convert.Null > Should Convert 13");
}

#[test]
fn value_convert_null_should_convert_14() {
	let schema_value = parse_schema(r#"{"type":"null"}"#);
	let actual = convert_only(&schema_value, &Value::Number(0.0));
	assert_value_eq(&actual, &Value::Null, "Value.Convert.Null > Should Convert 14");
}

#[test]
fn value_convert_null_should_convert_15() {
	let schema_value = parse_schema(r#"{"type":"null"}"#);
	let actual = convert_only(&schema_value, &Value::Number(1.0));
	assert_value_eq(&actual, &Value::Number(1.0), "Value.Convert.Null > Should Convert 15");
}

#[test]
fn value_convert_null_should_convert_16() {
	let schema_value = parse_schema(r#"{"type":"null"}"#);
	let actual = convert_only(&schema_value, &Value::Null);
	assert_value_eq(&actual, &Value::Null, "Value.Convert.Null > Should Convert 16");
}

#[test]
fn value_convert_null_should_convert_17() {
	let schema_value = parse_schema(r#"{"type":"null"}"#);
	let actual = convert_only(&schema_value, &Value::Undefined);
	assert_value_eq(&actual, &Value::Null, "Value.Convert.Null > Should Convert 17");
}

#[test]
fn value_convert_number_should_convert_1() {
	let schema_value = parse_schema(r#"{"type":"number"}"#);
	let actual = convert_only(&schema_value, &Value::String("3.14".to_owned()));
	assert_value_eq(&actual, &Value::Number(3.14), "Value.Convert.Number > Should Convert 1");
}

#[test]
fn value_convert_number_should_convert_2() {
	let schema_value = parse_schema(r#"{"type":"number"}"#);
	let actual = convert_only(&schema_value, &Value::String("42".to_owned()));
	assert_value_eq(&actual, &Value::Number(42.0), "Value.Convert.Number > Should Convert 2");
}

#[test]
fn value_convert_number_should_convert_3() {
	let schema_value = parse_schema(r#"{"type":"number"}"#);
	let actual = convert_only(&schema_value, &Value::Bool(true));
	assert_value_eq(&actual, &Value::Number(1.0), "Value.Convert.Number > Should Convert 3");
}

#[test]
fn value_convert_number_should_convert_4() {
	let schema_value = parse_schema(r#"{"type":"number"}"#);
	let actual = convert_only(&schema_value, &Value::Bool(false));
	assert_value_eq(&actual, &Value::Number(0.0), "Value.Convert.Number > Should Convert 4");
}

#[test]
fn value_convert_number_should_convert_5() {
	let schema_value = parse_schema(r#"{"type":"number"}"#);
	let actual = convert_only(&schema_value, &Value::Number(3.14));
	assert_value_eq(&actual, &Value::Number(3.14), "Value.Convert.Number > Should Convert 5");
}

#[test]
fn value_convert_number_should_convert_6() {
	let schema_value = parse_schema(r#"{"type":"number"}"#);
	let actual = convert_only(&schema_value, &Value::String("hello".to_owned()));
	assert_value_eq(
		&actual,
		&Value::String("hello".to_owned()),
		"Value.Convert.Number > Should Convert 6",
	);
}

#[test]
fn value_convert_number_should_convert_7() {
	let schema_value = parse_schema(r#"{"type":"number"}"#);
	let actual = convert_only(&schema_value, &Value::String("3.14".to_owned()));
	assert_value_eq(&actual, &Value::Number(3.14), "Value.Convert.Number > Should Convert 7");
}

#[test]
fn value_convert_number_should_convert_8() {
	let schema_value = parse_schema(r#"{"type":"number"}"#);
	let actual = convert_only(&schema_value, &Value::String("-0".to_owned()));
	assert_value_eq(&actual, &Value::Number(-0.0), "Value.Convert.Number > Should Convert 8");
}

#[test]
fn value_convert_number_should_convert_9() {
	let schema_value = parse_schema(r#"{"type":"number"}"#);
	let actual = convert_only(&schema_value, &Value::String("-100".to_owned()));
	assert_value_eq(
		&actual,
		&Value::Number(-100.0),
		"Value.Convert.Number > Should Convert 9",
	);
}

#[test]
fn value_convert_number_should_convert_10() {
	let schema_value = parse_schema(r#"{"type":"number"}"#);
	let actual = convert_only(&schema_value, &Value::Number(42.0));
	assert_value_eq(
		&actual,
		&Value::Number(42.0),
		"Value.Convert.Number > Should Convert 10",
	);
}

#[test]
fn value_convert_number_should_convert_11() {
	let schema_value = parse_schema(r#"{"type":"number"}"#);
	let actual = convert_only(&schema_value, &Value::Bool(true));
	assert_value_eq(&actual, &Value::Number(1.0), "Value.Convert.Number > Should Convert 11");
}

#[test]
fn value_convert_number_should_convert_12() {
	let schema_value = parse_schema(r#"{"type":"number"}"#);
	let actual = convert_only(&schema_value, &Value::Bool(false));
	assert_value_eq(&actual, &Value::Number(0.0), "Value.Convert.Number > Should Convert 12");
}

#[test]
fn value_convert_number_should_convert_13() {
	let schema_value = parse_schema(r#"{"type":"number"}"#);
	let actual = convert_only(&schema_value, &object(vec![]));
	assert_value_eq(&actual, &object(vec![]), "Value.Convert.Number > Should Convert 13");
}

#[test]
fn value_convert_number_should_convert_14() {
	let schema_value = parse_schema(r#"{"type":"number"}"#);
	let actual = convert_only(&schema_value, &Value::Array(vec![]));
	assert_value_eq(
		&actual,
		&Value::Array(vec![]),
		"Value.Convert.Number > Should Convert 14",
	);
}

#[test]
fn value_convert_number_should_convert_10_1() {
	let schema_value = parse_schema(r#"{"type":"number"}"#);
	let actual = convert_only(&schema_value, &Value::BigInt(0));
	assert_value_eq(&actual, &Value::Number(0.0), "Value.Convert.Number > Should Convert 10");
}

#[test]
fn value_convert_number_should_convert_11_1() {
	let schema_value = parse_schema(r#"{"type":"number"}"#);
	let actual = convert_only(&schema_value, &Value::BigInt(170141183460469231731687303715884105727));
	assert_value_eq(
		&actual,
		&Value::BigInt(170141183460469231731687303715884105727),
		"Value.Convert.Number > Should Convert 11",
	);
}

#[test]
fn value_convert_number_should_convert_12_1() {
	let schema_value = parse_schema(r#"{"type":"number"}"#);
	let actual = convert_only(&schema_value, &Value::Null);
	assert_value_eq(&actual, &Value::Number(0.0), "Value.Convert.Number > Should Convert 12");
}

#[test]
fn value_convert_number_should_convert_13_1() {
	let schema_value = parse_schema(r#"{"type":"number"}"#);
	let actual = convert_only(&schema_value, &Value::String("false".to_owned()));
	assert_value_eq(&actual, &Value::Number(0.0), "Value.Convert.Number > Should Convert 13");
}

#[test]
fn value_convert_number_should_convert_14_1() {
	let schema_value = parse_schema(r#"{"type":"number"}"#);
	let actual = convert_only(&schema_value, &Value::String("true".to_owned()));
	assert_value_eq(&actual, &Value::Number(1.0), "Value.Convert.Number > Should Convert 14");
}

#[test]
fn value_convert_number_should_convert_15() {
	let schema_value = parse_schema(r#"{"type":"number"}"#);
	let actual = convert_only(&schema_value, &Value::String("123".to_owned()));
	assert_value_eq(
		&actual,
		&Value::Number(123.0),
		"Value.Convert.Number > Should Convert 15",
	);
}

#[test]
fn value_convert_number_should_convert_16() {
	let schema_value = parse_schema(r#"{"type":"number"}"#);
	let actual = convert_only(&schema_value, &Value::String("123.456".to_owned()));
	assert_value_eq(
		&actual,
		&Value::Number(123.456),
		"Value.Convert.Number > Should Convert 16",
	);
}

#[test]
fn value_convert_number_should_convert_17() {
	let schema_value = parse_schema(r#"{"type":"number"}"#);
	let actual = convert_only(&schema_value, &Value::String("123.456".to_owned()));
	assert_value_eq(
		&actual,
		&Value::Number(123.456),
		"Value.Convert.Number > Should Convert 17",
	);
}

#[test]
fn value_convert_number_should_convert_18() {
	let schema_value = parse_schema(r#"{"type":"number"}"#);
	let actual = convert_only(&schema_value, &Value::String("123n".to_owned()));
	assert_value_eq(
		&actual,
		&Value::Number(123.0),
		"Value.Convert.Number > Should Convert 18",
	);
}

#[test]
fn value_convert_number_should_convert_19() {
	let schema_value = parse_schema(r#"{"type":"number"}"#);
	let actual = convert_only(&schema_value, &Value::Undefined);
	assert_value_eq(&actual, &Value::Number(0.0), "Value.Convert.Number > Should Convert 19");
}

#[test]
fn value_convert_number_should_convert_20() {
	let schema_value = parse_schema(r#"{"type":"number"}"#);
	let actual = convert_only(&schema_value, &Value::String("90071992547409910n".to_owned()));
	assert_value_eq(
		&actual,
		&Value::String("90071992547409910n".to_owned()),
		"Value.Convert.Number > Should Convert 20",
	);
}

#[test]
fn value_convert_object_should_convert_1() {
	let schema_value = parse_schema(
		r#"{"type":"object","required":["x","y","z"],"properties":{"x":{"type":"number"},"y":{"type":"boolean"},"z":{"type":"boolean"}}}"#,
	);
	let actual = convert_only(
		&schema_value,
		&object(vec![
			("x", Value::String("42".to_owned())),
			("y", Value::String("true".to_owned())),
			("z", Value::String("hello".to_owned())),
		]),
	);
	assert_value_eq(
		&actual,
		&object(vec![
			("x", Value::Number(42.0)),
			("y", Value::Bool(true)),
			("z", Value::String("hello".to_owned())),
		]),
		"Value.Convert.Object > Should Convert 1",
	);
}

#[test]
fn value_convert_object_should_convert_2() {
	let schema_value = parse_schema(
		r#"{"type":"object","required":["x","y"],"properties":{"x":{"type":"number"},"y":{"type":"boolean"}}}"#,
	);
	let actual = convert_only(
		&schema_value,
		&object(vec![
			("x", Value::String("42".to_owned())),
			("y", Value::String("true".to_owned())),
			("z", Value::String("hello".to_owned())),
		]),
	);
	assert_value_eq(
		&actual,
		&object(vec![
			("x", Value::Number(42.0)),
			("y", Value::Bool(true)),
			("z", Value::String("hello".to_owned())),
		]),
		"Value.Convert.Object > Should Convert 2",
	);
}

#[test]
fn value_convert_object_should_convert_3() {
	let schema_value = parse_schema(r#"{"type":"object","required":["x"],"properties":{"x":{"type":"number"}}}"#);
	let actual = convert_only(&schema_value, &object(vec![]));
	assert_value_eq(&actual, &object(vec![]), "Value.Convert.Object > Should Convert 3");
}

#[test]
fn value_convert_object_should_convert_4() {
	let schema_value = parse_schema(
		r#"{"type":"object","required":["x"],"properties":{"x":{"type":"number"}},"additionalProperties":{"type":"null"}}"#,
	);
	let actual = convert_only(
		&schema_value,
		&object(vec![("x", Value::String("1".to_owned())), ("y", Value::Number(0.0))]),
	);
	assert_value_eq(
		&actual,
		&object(vec![("x", Value::Number(1.0)), ("y", Value::Null)]),
		"Value.Convert.Object > Should Convert 4",
	);
}

#[test]
fn value_convert_object_should_convert_5() {
	let schema_value = parse_schema(r#"{"type":"object","properties":{"x":{"type":"number"}}}"#);
	let actual = convert_only(&schema_value, &object(vec![("x", Value::Number(1.0))]));
	assert_value_eq(
		&actual,
		&object(vec![("x", Value::Number(1.0))]),
		"Value.Convert.Object > Should Convert 5",
	);
}

#[test]
fn value_convert_object_should_convert_6() {
	let schema_value = parse_schema(r#"{"type":"object","properties":{"x":{"type":"number"}}}"#);
	let actual = convert_only(&schema_value, &object(vec![("x", Value::String("1".to_owned()))]));
	assert_value_eq(
		&actual,
		&object(vec![("x", Value::Number(1.0))]),
		"Value.Convert.Object > Should Convert 6",
	);
}

#[test]
fn value_convert_object_should_convert_7() {
	let schema_value = parse_schema(r#"{"type":"object","properties":{"x":{"type":"number"}}}"#);
	let actual = convert_only(&schema_value, &object(vec![("x", Value::Undefined)]));
	assert_value_eq(
		&actual,
		&object(vec![("x", Value::Undefined)]),
		"Value.Convert.Object > Should Convert 7",
	);
}

#[test]
fn value_convert_record_should_convert_1() {
	let schema_value = parse_schema(r#"{"type":"object","patternProperties":{"^.*$":{"type":"number"}}}"#);
	let actual = convert_only(
		&schema_value,
		&object(vec![
			("x", Value::String("42".to_owned())),
			("y", Value::String("24".to_owned())),
			("z", Value::String("hello".to_owned())),
		]),
	);
	assert_value_eq(
		&actual,
		&object(vec![
			("x", Value::Number(42.0)),
			("y", Value::Number(24.0)),
			("z", Value::String("hello".to_owned())),
		]),
		"Value.Convert.Record > Should Convert 1",
	);
}

#[test]
fn value_convert_record_should_convert_2() {
	let schema_value = parse_schema(
		r#"{"anyOf":[{"type":"null"},{"type":"object","patternProperties":{"^-?(?:0|[1-9][0-9]*)(?:\\.[0-9]+)?$":{}}}]}"#,
	);
	let actual = convert_only(&schema_value, &object(vec![]));
	assert_value_eq(&actual, &object(vec![]), "Value.Convert.Record > Should Convert 2");
}

#[test]
fn value_convert_record_should_convert_3() {
	let schema_value = parse_schema(
		r#"{"anyOf":[{"type":"object","patternProperties":{"^-?(?:0|[1-9][0-9]*)(?:\\.[0-9]+)?$":{}}},{"type":"null"}]}"#,
	);
	let actual = convert_only(&schema_value, &object(vec![]));
	assert_value_eq(&actual, &object(vec![]), "Value.Convert.Record > Should Convert 3");
}

#[test]
fn value_convert_record_should_convert_4() {
	let schema_value = parse_schema(
		r#"{"anyOf":[{"type":"null"},{"type":"object","patternProperties":{"^-?(?:0|[1-9][0-9]*)(?:\\.[0-9]+)?$":{}}}]}"#,
	);
	let actual = convert_only(&schema_value, &Value::Null);
	assert_value_eq(&actual, &Value::Null, "Value.Convert.Record > Should Convert 4");
}

#[test]
fn value_convert_record_should_convert_5() {
	let schema_value = parse_schema(
		r#"{"anyOf":[{"type":"object","patternProperties":{"^-?(?:0|[1-9][0-9]*)(?:\\.[0-9]+)?$":{}}},{"type":"null"}]}"#,
	);
	let actual = convert_only(&schema_value, &Value::Null);
	assert_value_eq(&actual, &Value::Null, "Value.Convert.Record > Should Convert 5");
}

#[test]
fn value_convert_record_should_convert_6() {
	let schema_value = parse_schema(
		r#"{"anyOf":[{"type":"null"},{"type":"object","patternProperties":{"^-?(?:0|[1-9][0-9]*)(?:\\.[0-9]+)?$":{}}}]}"#,
	);
	let actual = convert_only(&schema_value, &Value::String("NULL".to_owned()));
	assert_value_eq(&actual, &Value::Null, "Value.Convert.Record > Should Convert 6");
}

#[test]
fn value_convert_record_should_convert_7() {
	let schema_value = parse_schema(
		r#"{"anyOf":[{"type":"object","patternProperties":{"^-?(?:0|[1-9][0-9]*)(?:\\.[0-9]+)?$":{}}},{"type":"null"}]}"#,
	);
	let actual = convert_only(&schema_value, &Value::String("NULL".to_owned()));
	assert_value_eq(&actual, &Value::Null, "Value.Convert.Record > Should Convert 7");
}

#[test]
fn value_convert_record_should_convert_8() {
	let schema_value = parse_schema(
		r#"{"type":"object","patternProperties":{"^-?(?:0|[1-9][0-9]*)(?:\\.[0-9]+)?$":{"type":"number"}},"additionalProperties":{"type":"null"}}"#,
	);
	let actual = convert_only(
		&schema_value,
		&object(vec![("0", Value::String("1".to_owned())), ("x", Value::Number(0.0))]),
	);
	assert_value_eq(
		&actual,
		&object(vec![("0", Value::Number(1.0)), ("x", Value::Null)]),
		"Value.Convert.Record > Should Convert 8",
	);
}

#[test]
fn value_convert_string_should_convert_1() {
	let schema_value = parse_schema(r#"{"type":"string"}"#);
	let actual = convert_only(&schema_value, &Value::Number(3.14));
	assert_value_eq(
		&actual,
		&Value::String("3.14".to_owned()),
		"Value.Convert.String > Should Convert 1",
	);
}

#[test]
fn value_convert_string_should_convert_2() {
	let schema_value = parse_schema(r#"{"type":"string"}"#);
	let actual = convert_only(&schema_value, &Value::Number(3.0));
	assert_value_eq(
		&actual,
		&Value::String("3".to_owned()),
		"Value.Convert.String > Should Convert 2",
	);
}

#[test]
fn value_convert_string_should_convert_3() {
	let schema_value = parse_schema(r#"{"type":"string"}"#);
	let actual = convert_only(&schema_value, &Value::Bool(true));
	assert_value_eq(
		&actual,
		&Value::String("true".to_owned()),
		"Value.Convert.String > Should Convert 3",
	);
}

#[test]
fn value_convert_string_should_convert_4() {
	let schema_value = parse_schema(r#"{"type":"string"}"#);
	let actual = convert_only(&schema_value, &Value::Bool(false));
	assert_value_eq(
		&actual,
		&Value::String("false".to_owned()),
		"Value.Convert.String > Should Convert 4",
	);
}

#[test]
fn value_convert_string_should_convert_5() {
	let schema_value = parse_schema(r#"{"type":"string"}"#);
	let actual = convert_only(&schema_value, &Value::BigInt(12345));
	assert_value_eq(
		&actual,
		&Value::String("12345".to_owned()),
		"Value.Convert.String > Should Convert 5",
	);
}

#[test]
fn value_convert_string_should_convert_6() {
	let schema_value = parse_schema(r#"{"type":"string"}"#);
	let actual = convert_only(&schema_value, &Value::String("hello".to_owned()));
	assert_value_eq(
		&actual,
		&Value::String("hello".to_owned()),
		"Value.Convert.String > Should Convert 6",
	);
}

#[test]
fn value_convert_string_should_convert_7() {
	let schema_value = parse_schema(r#"{"type":"string"}"#);
	let actual = convert_only(&schema_value, &Value::Number(42.0));
	assert_value_eq(
		&actual,
		&Value::String("42".to_owned()),
		"Value.Convert.String > Should Convert 7",
	);
}

#[test]
fn value_convert_string_should_convert_8() {
	let schema_value = parse_schema(r#"{"type":"string"}"#);
	let actual = convert_only(&schema_value, &Value::BigInt(42));
	assert_value_eq(
		&actual,
		&Value::String("42".to_owned()),
		"Value.Convert.String > Should Convert 8",
	);
}

#[test]
fn value_convert_string_should_convert_9() {
	let schema_value = parse_schema(r#"{"type":"string"}"#);
	let actual = convert_only(&schema_value, &Value::Bool(true));
	assert_value_eq(
		&actual,
		&Value::String("true".to_owned()),
		"Value.Convert.String > Should Convert 9",
	);
}

#[test]
fn value_convert_string_should_convert_10() {
	let schema_value = parse_schema(r#"{"type":"string"}"#);
	let actual = convert_only(&schema_value, &Value::Bool(false));
	assert_value_eq(
		&actual,
		&Value::String("false".to_owned()),
		"Value.Convert.String > Should Convert 10",
	);
}

#[test]
fn value_convert_string_should_convert_11() {
	let schema_value = parse_schema(r#"{"type":"string"}"#);
	let actual = convert_only(&schema_value, &object(vec![]));
	assert_value_eq(&actual, &object(vec![]), "Value.Convert.String > Should Convert 11");
}

#[test]
fn value_convert_string_should_convert_12() {
	let schema_value = parse_schema(r#"{"type":"string"}"#);
	let actual = convert_only(&schema_value, &Value::Array(vec![]));
	assert_value_eq(
		&actual,
		&Value::Array(vec![]),
		"Value.Convert.String > Should Convert 12",
	);
}

#[test]
fn value_convert_string_should_convert_13() {
	let schema_value = parse_schema(r#"{"type":"string"}"#);
	let actual = convert_only(&schema_value, &Value::Null);
	assert_value_eq(
		&actual,
		&Value::String("null".to_owned()),
		"Value.Convert.String > Should Convert 13",
	);
}

#[test]
fn value_convert_string_should_convert_14() {
	let schema_value = parse_schema(r#"{"type":"string"}"#);
	let actual = convert_only(&schema_value, &Value::Undefined);
	assert_value_eq(
		&actual,
		&Value::String("".to_owned()),
		"Value.Convert.String > Should Convert 14",
	);
}

#[test]
fn value_convert_templateliteral_should_convert_1() {
	let schema_value = parse_schema(r#"{"type":"string","pattern":"^(1|2|3)$"}"#);
	let actual = convert_only(&schema_value, &Value::Number(1.0));
	assert_value_eq(
		&actual,
		&Value::String("1".to_owned()),
		"Value.Convert.TemplateLiteral > Should Convert 1",
	);
	let schema_value = parse_schema(r#"{"type":"string","pattern":"^(1|2|3)$"}"#);
	let actual = convert_only(&schema_value, &Value::Number(2.0));
	assert_value_eq(
		&actual,
		&Value::String("2".to_owned()),
		"Value.Convert.TemplateLiteral > Should Convert 1",
	);
	let schema_value = parse_schema(r#"{"type":"string","pattern":"^(1|2|3)$"}"#);
	let actual = convert_only(&schema_value, &Value::Number(3.0));
	assert_value_eq(
		&actual,
		&Value::String("3".to_owned()),
		"Value.Convert.TemplateLiteral > Should Convert 1",
	);
	let schema_value = parse_schema(r#"{"type":"string","pattern":"^(1|2|3)$"}"#);
	let actual = convert_only(&schema_value, &Value::Number(4.0));
	assert_value_eq(
		&actual,
		&Value::String("4".to_owned()),
		"Value.Convert.TemplateLiteral > Should Convert 1",
	);
}

#[test]
fn value_convert_templateliteral_should_convert_2() {
	let schema_value = parse_schema(
		r#"{"type":"object","required":["test"],"properties":{"test":{"type":"string","pattern":"^-?(?:0|[1-9][0-9]*)(?:\\.[0-9]+)?(a|b|c)$"}}}"#,
	);
	let actual = convert_only(&schema_value, &object(vec![("test", Value::String("123b".to_owned()))]));
	assert_value_eq(
		&actual,
		&object(vec![("test", Value::String("123b".to_owned()))]),
		"Value.Convert.TemplateLiteral > Should Convert 2",
	);
}

#[test]
fn value_convert_tuple_should_convert_1() {
	let schema_value = parse_schema(
		r#"{"type":"array","additionalItems":false,"items":[{"type":"number"},{"type":"number"}],"minItems":2}"#,
	);
	let actual = convert_only(
		&schema_value,
		&Value::Array(vec![Value::String("1".to_owned()), Value::String("true".to_owned())]),
	);
	assert_value_eq(
		&actual,
		&Value::Array(vec![Value::Number(1.0), Value::Number(1.0)]),
		"Value.Convert.Tuple > Should Convert 1",
	);
}

#[test]
fn value_convert_tuple_should_convert_2() {
	let schema_value = parse_schema(
		r#"{"type":"array","additionalItems":false,"items":[{"type":"number"},{"type":"number"}],"minItems":2}"#,
	);
	let actual = convert_only(&schema_value, &Value::Array(vec![Value::String("1".to_owned())]));
	assert_value_eq(
		&actual,
		&Value::Array(vec![Value::Number(1.0)]),
		"Value.Convert.Tuple > Should Convert 2",
	);
}

#[test]
fn value_convert_tuple_should_convert_3() {
	let schema_value = parse_schema(
		r#"{"type":"array","additionalItems":false,"items":[{"type":"number"},{"type":"number"}],"minItems":2}"#,
	);
	let actual = convert_only(
		&schema_value,
		&Value::Array(vec![
			Value::String("1".to_owned()),
			Value::String("2".to_owned()),
			Value::String("3".to_owned()),
		]),
	);
	assert_value_eq(
		&actual,
		&Value::Array(vec![
			Value::Number(1.0),
			Value::Number(2.0),
			Value::String("3".to_owned()),
		]),
		"Value.Convert.Tuple > Should Convert 3",
	);
}

#[test]
fn value_convert_tuple_should_convert_4() {
	let schema_value = parse_schema(
		r#"{"type":"array","additionalItems":false,"items":[{"type":"number"},{"type":"number"}],"minItems":2}"#,
	);
	let actual = convert_only(&schema_value, &Value::String("not an array".to_owned()));
	assert_value_eq(
		&actual,
		&Value::String("not an array".to_owned()),
		"Value.Convert.Tuple > Should Convert 4",
	);
}

#[test]
fn value_convert_tuple_should_convert_5() {
	let schema_value = parse_schema(
		r#"{"type":"array","additionalItems":false,"items":[{"type":"number"},{"type":"number"}],"minItems":2}"#,
	);
	let actual = convert_only(&schema_value, &Value::Number(42.0));
	assert_value_eq(&actual, &Value::Number(42.0), "Value.Convert.Tuple > Should Convert 5");
}

#[test]
fn value_convert_tuple_should_convert_6() {
	let schema_value = parse_schema(
		r#"{"type":"array","additionalItems":false,"items":[{"type":"number"},{"type":"number"}],"minItems":2}"#,
	);
	let actual = convert_only(&schema_value, &Value::Null);
	assert_value_eq(&actual, &Value::Null, "Value.Convert.Tuple > Should Convert 6");
}

#[test]
fn value_convert_tuple_should_convert_7() {
	let schema_value = parse_schema(
		r#"{"type":"array","additionalItems":false,"items":[{"type":"number"},{"type":"number"}],"minItems":2}"#,
	);
	let actual = convert_only(
		&schema_value,
		&object(vec![
			("0", Value::String("1".to_owned())),
			("1", Value::String("2".to_owned())),
		]),
	);
	assert_value_eq(
		&actual,
		&object(vec![
			("0", Value::String("1".to_owned())),
			("1", Value::String("2".to_owned())),
		]),
		"Value.Convert.Tuple > Should Convert 7",
	);
}

#[test]
fn value_convert_union_should_convert_1() {
	let schema_value = parse_schema(
		r#"{"type":"object","required":["x"],"properties":{"x":{"anyOf":[{"type":"number"},{"type":"null"}]}}}"#,
	);
	let actual = convert_only(&schema_value, &object(vec![("x", Value::String("42".to_owned()))]));
	assert_value_eq(
		&actual,
		&object(vec![("x", Value::Number(42.0))]),
		"Value.Convert.Union > Should Convert 1",
	);
	let schema_value = parse_schema(
		r#"{"type":"object","required":["x"],"properties":{"x":{"anyOf":[{"type":"number"},{"type":"null"}]}}}"#,
	);
	let actual = convert_only(&schema_value, &object(vec![("x", Value::String("null".to_owned()))]));
	assert_value_eq(
		&actual,
		&object(vec![("x", Value::Null)]),
		"Value.Convert.Union > Should Convert 1",
	);
	let schema_value = parse_schema(
		r#"{"type":"object","required":["x"],"properties":{"x":{"anyOf":[{"type":"number"},{"type":"null"}]}}}"#,
	);
	let actual = convert_only(&schema_value, &object(vec![("x", Value::String("hello".to_owned()))]));
	assert_value_eq(
		&actual,
		&object(vec![("x", Value::String("hello".to_owned()))]),
		"Value.Convert.Union > Should Convert 1",
	);
}

#[test]
fn value_convert_union_should_convert_2() {
	let schema_value = parse_schema(
		r#"{"type":"object","required":["x"],"properties":{"x":{"anyOf":[{"type":"boolean"},{"type":"number"}]}}}"#,
	);
	let actual = convert_only(&schema_value, &object(vec![("x", Value::String("1".to_owned()))]));
	assert_value_eq(
		&actual,
		&object(vec![("x", Value::Bool(true))]),
		"Value.Convert.Union > Should Convert 2",
	);
}

#[test]
fn value_convert_union_should_convert_3() {
	let schema_value = parse_schema(
		r#"{"allOf":[{"anyOf":[{"type":"object","required":["a"],"properties":{"a":{"type":"number"}}},{"type":"object","required":["b"],"properties":{"b":{"type":"number"}}}]},{"type":"object","required":["c"],"properties":{"c":{"type":"number"}}}]}"#,
	);
	let actual = convert_only(
		&schema_value,
		&object(vec![
			("a", Value::String("1".to_owned())),
			("c", Value::String("2".to_owned())),
		]),
	);
	assert_value_eq(
		&actual,
		&object(vec![("a", Value::Number(1.0)), ("c", Value::Number(2.0))]),
		"Value.Convert.Union > Should Convert 3",
	);
	let schema_value = parse_schema(
		r#"{"allOf":[{"anyOf":[{"type":"object","required":["a"],"properties":{"a":{"type":"number"}}},{"type":"object","required":["b"],"properties":{"b":{"type":"number"}}}]},{"type":"object","required":["c"],"properties":{"c":{"type":"number"}}}]}"#,
	);
	let actual = convert_only(
		&schema_value,
		&object(vec![
			("b", Value::String("1".to_owned())),
			("c", Value::String("2".to_owned())),
		]),
	);
	assert_value_eq(
		&actual,
		&object(vec![("b", Value::Number(1.0)), ("c", Value::Number(2.0))]),
		"Value.Convert.Union > Should Convert 3",
	);
	let schema_value = parse_schema(
		r#"{"allOf":[{"anyOf":[{"type":"object","required":["a"],"properties":{"a":{"type":"number"}}},{"type":"object","required":["b"],"properties":{"b":{"type":"number"}}}]},{"type":"object","required":["c"],"properties":{"c":{"type":"number"}}}]}"#,
	);
	let actual = convert_only(
		&schema_value,
		&object(vec![
			("a", Value::String("1".to_owned())),
			("b", Value::String("2".to_owned())),
			("c", Value::String("3".to_owned())),
		]),
	);
	assert_value_eq(
		&actual,
		&object(vec![
			("a", Value::Number(1.0)),
			("b", Value::String("2".to_owned())),
			("c", Value::Number(3.0)),
		]),
		"Value.Convert.Union > Should Convert 3",
	);
}

#[test]
fn value_convert_union_should_guard_against_array_conversion_in_object() {
	let schema_value = parse_schema(
		r#"{"anyOf":[{"type":"object","required":["type","values"],"properties":{"type":{"type":"string","const":"A"},"values":{"anyOf":[{"type":"string"},{"type":"number"}]}}},{"type":"object","required":["type","values"],"properties":{"type":{"type":"string","const":"B"},"values":{"type":"string"}}}]}"#,
	);
	let actual = convert_only(
		&schema_value,
		&Value::Array(vec![object(vec![
			("type", Value::String("A".to_owned())),
			("values", Value::Number(1.0)),
		])]),
	);
	assert_value_eq(
		&actual,
		&Value::Array(vec![object(vec![
			("type", Value::String("A".to_owned())),
			("values", Value::Number(1.0)),
		])]),
		"Value.Convert.Union > Should guard against Array conversion in Object",
	);
}

#[test]
fn value_convert_union_should_guard_against_array_conversion_in_record() {
	let schema_value = parse_schema(
		r#"{"anyOf":[{"type":"object","patternProperties":{"^values$":{"anyOf":[{"type":"string"},{"type":"number"}]}}},{"type":"object","patternProperties":{"^type$":{"anyOf":[{"type":"string"},{"type":"number"}]}}}]}"#,
	);
	let actual = convert_only(
		&schema_value,
		&Value::Array(vec![object(vec![
			("type", Value::String("A".to_owned())),
			("values", Value::Number(1.0)),
		])]),
	);
	assert_value_eq(
		&actual,
		&Value::Array(vec![object(vec![
			("type", Value::String("A".to_owned())),
			("values", Value::Number(1.0)),
		])]),
		"Value.Convert.Union > Should guard against Array conversion in Record",
	);
}

#[test]
fn value_convert_unknown_should_convert_1() {
	let schema_value = parse_schema(r#"{}"#);
	let actual = convert_only(&schema_value, &Value::Null);
	assert_value_eq(&actual, &Value::Null, "Value.Convert.Unknown > Should Convert 1");
}

#[test]
fn value_convert_unknown_should_convert_2() {
	let schema_value = parse_schema(r#"{}"#);
	let actual = convert_only(&schema_value, &Value::Undefined);
	assert_value_eq(&actual, &Value::Undefined, "Value.Convert.Unknown > Should Convert 2");
}

#[test]
fn value_convert_unknown_should_convert_3() {
	let schema_value = parse_schema(r#"{}"#);
	let actual = convert_only(&schema_value, &Value::String("hello".to_owned()));
	assert_value_eq(
		&actual,
		&Value::String("hello".to_owned()),
		"Value.Convert.Unknown > Should Convert 3",
	);
}

#[test]
fn value_convert_unknown_should_convert_4() {
	let schema_value = parse_schema(r#"{}"#);
	let actual = convert_only(&schema_value, &Value::Number(42.0));
	assert_value_eq(
		&actual,
		&Value::Number(42.0),
		"Value.Convert.Unknown > Should Convert 4",
	);
}

#[test]
fn value_convert_unknown_should_convert_5() {
	let schema_value = parse_schema(r#"{}"#);
	let actual = convert_only(&schema_value, &Value::Bool(true));
	assert_value_eq(&actual, &Value::Bool(true), "Value.Convert.Unknown > Should Convert 5");
}

#[test]
fn value_convert_unknown_should_convert_6() {
	let schema_value = parse_schema(r#"{}"#);
	let actual = convert_only(&schema_value, &object(vec![("x", Value::Number(1.0))]));
	assert_value_eq(
		&actual,
		&object(vec![("x", Value::Number(1.0))]),
		"Value.Convert.Unknown > Should Convert 6",
	);
}

#[test]
fn value_convert_unknown_should_convert_7() {
	let schema_value = parse_schema(r#"{}"#);
	let actual = convert_only(
		&schema_value,
		&Value::Array(vec![Value::Number(1.0), Value::Number(2.0), Value::Number(3.0)]),
	);
	assert_value_eq(
		&actual,
		&Value::Array(vec![Value::Number(1.0), Value::Number(2.0), Value::Number(3.0)]),
		"Value.Convert.Unknown > Should Convert 7",
	);
}
