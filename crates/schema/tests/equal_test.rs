//! Ported from `packages/schema/test/equal.test.ts`: `equal` compares JSON values structurally.

use indexmap::IndexMap;
use rusty_schema::Value;
use rusty_schema::equal;

fn object(pairs: Vec<(&str, Value)>) -> Value {
	Value::Object(
		pairs
			.into_iter()
			.map(|(key, value)| (key.to_owned(), value))
			.collect::<IndexMap<_, _>>(),
	)
}

#[test]
fn compares_json_values_structurally() {
	assert!(equal(&Value::Number(1.0), &Value::Number(1.0)));
	assert!(!equal(&Value::String("a".into()), &Value::String("b".into())));
	assert!(equal(&Value::Null, &Value::Null));
	assert!(!equal(&Value::Null, &Value::Undefined));
	let nested_a = object(vec![
		("a", Value::Number(1.0)),
		(
			"b",
			Value::Array(vec![Value::Number(1.0), object(vec![("c", Value::Number(2.0))])]),
		),
	]);
	let nested_b = object(vec![
		(
			"b",
			Value::Array(vec![Value::Number(1.0), object(vec![("c", Value::Number(2.0))])]),
		),
		("a", Value::Number(1.0)),
	]);
	assert!(equal(&nested_a, &nested_b));
	assert!(!equal(
		&object(vec![("a", Value::Number(1.0))]),
		&object(vec![("a", Value::Number(1.0)), ("b", Value::Number(2.0))])
	));
	assert!(!equal(
		&Value::Array(vec![Value::Number(1.0), Value::Number(2.0)]),
		&Value::Array(vec![Value::Number(2.0), Value::Number(1.0)])
	));
	assert!(!equal(
		&Value::Array(vec![Value::Number(1.0)]),
		&object(vec![("0", Value::Number(1.0))])
	));
	assert!(!equal(&object(vec![]), &Value::Array(vec![])));
	assert!(!equal(&object(vec![("a", Value::Undefined)]), &object(vec![])));
}
