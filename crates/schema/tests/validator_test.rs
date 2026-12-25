//! Ported from `packages/schema/test/validator.test.ts`: compile() and Validator, checks, errors, values, options,
//! schemas from other sources, unresolved references, leaf agreement and error messages.

use rusty_schema::value::Value;
use rusty_schema::{CompileOptions, Draft, UnresolvedRefs, compile, compile_coercing};
use serde_json::{Value as JsonValue, json};

fn value(json: JsonValue) -> Value {
	Value::from(&json)
}

fn check(schema: &JsonValue, value: JsonValue) -> bool {
	compile(schema).expect("compiles").check(&self::value(value))
}

fn errors(schema: &JsonValue, value: JsonValue) -> Vec<(String, String, String)> {
	compile(schema)
		.expect("compiles")
		.errors(&self::value(value))
		.into_iter()
		.map(|error| (error.path, error.keyword, error.message))
		.collect()
}

fn raw(path: &str, keyword: &str, message: &str) -> (String, String, String) {
	(path.to_owned(), keyword.to_owned(), message.to_owned())
}

fn read_schema() -> JsonValue {
	json!({
		"type": "object",
		"properties": { "path": { "type": "string" }, "offset": { "type": "integer", "minimum": 1 } },
		"required": ["path"],
		"additionalProperties": false
	})
}

fn block_schema() -> JsonValue {
	json!({
		"anyOf": [
			{
				"type": "object",
				"properties": { "kind": { "const": "text" }, "text": { "type": "string" } },
				"required": ["kind", "text"],
				"additionalProperties": false
			},
			{
				"type": "object",
				"properties": { "kind": { "const": "image" }, "width": { "type": "integer", "minimum": 0 } },
				"required": ["kind", "width"],
				"additionalProperties": false
			}
		]
	})
}

#[test]
fn reports_a_missing_field_and_an_unknown_field_at_the_field() {
	assert_eq!(
		errors(&read_schema(), json!({ "offset": 0, "extra": true })),
		vec![
			raw("/path", "required", "missing"),
			raw("/offset", "minimum", "expected >= 1"),
			raw("/extra", "additionalProperties", "unknown field"),
		]
	);
}

#[test]
fn errors_are_empty_for_a_valid_value() {
	assert!(errors(&read_schema(), json!({ "path": "a.ts" })).is_empty());
}

#[test]
fn reports_the_branch_a_tagged_union_tag_selects() {
	let schema = json!({ "type": "array", "items": block_schema() });
	assert_eq!(
		errors(
			&schema,
			json!([{ "kind": "text", "text": "a" }, { "kind": "image", "width": -1 }])
		),
		vec![raw("/1/width", "minimum", "expected >= 0")]
	);
	assert_eq!(
		errors(&schema, json!([{ "kind": "video" }])),
		vec![raw("/0/kind", "anyOf", "expected one of [\"text\",\"image\"]")]
	);
}

#[test]
fn escapes_tilde_and_slash_in_paths_as_json_pointer_does() {
	let schema = json!({ "type": "object", "properties": { "a/b~c": { "type": "string" } } });
	assert_eq!(
		errors(&schema, json!({ "a/b~c": 1 })),
		vec![raw("/a~1b~0c", "type", "expected string, got integer")]
	);
}

#[test]
fn follows_ref_into_the_referenced_schema() {
	let schema = json!({
		"$defs": { "point": { "type": "object", "properties": { "x": { "type": "number" } }, "required": ["x"] } },
		"type": "array",
		"items": { "$ref": "#/$defs/point" }
	});
	assert_eq!(
		errors(&schema, json!([{ "x": 1 }, {}])),
		vec![raw("/1/x", "required", "missing")]
	);
}

#[test]
fn treats_a_property_set_to_undefined_as_absent() {
	let validator = compile(&read_schema()).unwrap();
	let mut object = serde_json::Map::new();
	object.insert("path".into(), json!("a.ts"));
	object.insert("offset".into(), JsonValue::Null);
	let mut value = Value::Object(
		object
			.into_iter()
			.map(|(k, v)| (k, Value::from(&v)))
			.collect::<indexmap::IndexMap<_, _>>(),
	);
	if let Value::Object(map) = &mut value {
		map.insert("offset".into(), Value::Undefined);
	}
	assert!(validator.check(&value));
	let mut missing = Value::Object(indexmap::IndexMap::new());
	if let Value::Object(map) = &mut missing {
		map.insert("path".into(), Value::Undefined);
	}
	assert!(!validator.check(&missing));
}

#[test]
fn checks_bytes_as_bytes_with_length_bounds() {
	let schema = json!({ "type": "object", "properties": { "data": { "type": "bytes", "maxLength": 4 } } });
	let validator = compile(&schema).unwrap();
	let mut short = indexmap::IndexMap::new();
	short.insert("data".into(), Value::Bytes(vec![0; 4]));
	assert!(validator.check(&Value::Object(short)));
	let mut long = indexmap::IndexMap::new();
	long.insert("data".into(), Value::Bytes(vec![0; 5]));
	assert!(!validator.check(&Value::Object(long)));
	assert!(!validator.check(&Value::from(&json!({ "data": [1, 2] }))));
	assert_eq!(
		validator.errors(&Value::from(&json!({ "data": [1] }))),
		vec![rusty_schema::ValidationError::new(
			"/data",
			"type",
			"expected bytes, got array"
		)]
	);
}

#[test]
fn does_not_treat_bytes_as_an_object() {
	assert!(
		!compile(&json!({ "type": "object" }))
			.unwrap()
			.check(&Value::Bytes(vec![1]))
	);
}

#[test]
fn checks_properties_named_like_object_prototype_members_as_own_properties() {
	let schema = json!({
		"type": "object",
		"properties": { "constructor": { "type": "string" }, "toString": { "type": "number" } },
		"required": ["constructor"],
		"additionalProperties": false
	});
	assert!(!check(&schema, json!({})));
	assert!(check(&schema, json!({ "constructor": "a" })));
	assert!(!check(&schema, json!({ "constructor": "a", "toString": "b" })));
}

#[test]
fn does_not_accept_every_value_for_an_unknown_type_name() {
	assert!(!check(&json!({ "type": "constructor" }), json!(1)));
}

#[test]
fn rejects_nan_and_infinity_as_a_number_or_an_integer() {
	for schema in [
		json!({ "type": "number" }),
		json!({ "type": "integer" }),
		json!({ "type": "number", "minimum": 0 }),
		json!({ "type": ["number", "string"] }),
		json!({ "anyOf": [{ "type": "number" }, { "type": "null" }] }),
		json!({ "type": "object", "properties": { "a": { "type": "number" } } }),
	] {
		let validator = compile(&schema).unwrap();
		for special in [f64::NAN, f64::INFINITY, f64::NEG_INFINITY] {
			let candidate = if schema.get("type").and_then(JsonValue::as_str) == Some("object") {
				let mut object = indexmap::IndexMap::new();
				object.insert("a".into(), Value::Number(special));
				Value::Object(object)
			} else {
				Value::Number(special)
			};
			assert!(!validator.check(&candidate), "{schema}: {special}");
		}
	}
	assert_eq!(
		compile(&json!({ "type": "number" }))
			.unwrap()
			.errors(&Value::Number(f64::NAN)),
		vec![rusty_schema::ValidationError::new(
			"",
			"type",
			"expected number, got NaN"
		)]
	);
}

#[test]
fn checks_a_detached_check_function() {
	let validator = compile(&read_schema()).unwrap();
	let check = validator.check_fn();
	let values = [value(json!({ "path": "a" })), value(json!({ "path": 1 }))];
	let accepted: Vec<bool> = values.iter().map(|v| check(v)).collect();
	assert_eq!(accepted, vec![true, false]);
}

#[test]
fn treats_format_as_an_annotation_unless_formats_are_given() {
	let schema = json!({ "type": "string", "format": "email" });
	assert!(compile(&schema).unwrap().check(&value(json!("not an email"))));
	let options = CompileOptions::default().formats(rusty_schema::formats::formats());
	assert!(
		!compile(&schema)
			.and_then(|_| rusty_schema::Validator::new(&schema, options.clone()))
			.unwrap()
			.check(&value(json!("not an email")))
	);
	assert!(
		rusty_schema::Validator::new(&schema, options)
			.unwrap()
			.check(&value(json!("a@example.com")))
	);
}

#[test]
fn resolves_ref_to_registered_documents() {
	let point = json!({ "type": "object", "properties": { "x": { "type": "number" } }, "required": ["x"] });
	let mut schemas = std::collections::HashMap::new();
	schemas.insert("https://example.com/point.json".to_owned(), point);
	let options = CompileOptions::default().schemas(schemas);
	let validator =
		rusty_schema::Validator::new(&json!({ "$ref": "https://example.com/point.json" }), options).unwrap();
	assert!(validator.check(&value(json!({ "x": 1 }))));
	assert!(!validator.check(&value(json!({}))));
}

#[test]
fn throws_for_a_ref_that_names_nothing() {
	assert!(compile(&json!({ "$ref": "https://example.com/missing.json" })).is_err());
	assert!(compile(&json!({ "$ref": "#/$defs/missing" })).is_err());
}

#[test]
fn applies_draft_7_semantics_ref_overrides_its_siblings() {
	let schema = json!({ "definitions": { "s": { "type": "string" } }, "$ref": "#/definitions/s", "maxLength": 1 });
	let draft7 = CompileOptions::default().draft(Draft::Draft7);
	assert!(
		rusty_schema::Validator::new(&schema, draft7)
			.unwrap()
			.check(&value(json!("ab")))
	);
	assert!(!compile(&schema).unwrap().check(&value(json!("ab"))));
}

#[test]
fn compiles_recursive_schemas() {
	let tree = json!({
		"type": "object",
		"properties": { "value": { "type": "number" }, "children": { "type": "array", "items": { "$ref": "#" } } },
		"required": ["value"]
	});
	let validator = compile(&tree).unwrap();
	assert!(validator.check(&value(
		json!({ "value": 1, "children": [{ "value": 2, "children": [{ "value": 3 }] }] })
	)));
	assert_eq!(
		validator.errors(&value(
			json!({ "value": 1, "children": [{ "value": 2, "children": [{}] }] })
		)),
		vec![rusty_schema::ValidationError::new(
			"/children/0/children/0/value",
			"required",
			"missing"
		)]
	);
}

#[test]
fn applies_a_relative_root_id_once_when_resolving_local_references() {
	let schema = json!({
		"$id": "schemas/tool.json",
		"type": "object",
		"properties": { "count": { "$ref": "#/$defs/count" } },
		"required": ["count"],
		"$defs": { "count": { "type": "integer" } }
	});
	assert!(compile(&schema).unwrap().check(&value(json!({ "count": 2 }))));
	let options = CompileOptions::default().unresolved_refs(UnresolvedRefs::Reject);
	let validator = rusty_schema::Validator::new(&schema, options).unwrap();
	assert!(validator.check(&value(json!({ "count": 2 }))));
	assert_eq!(
		validator.errors(&value(json!({ "count": "a" }))),
		vec![rusty_schema::ValidationError::new(
			"/count",
			"type",
			"expected integer, got string"
		)]
	);
	let coercing = compile_coercing(&schema, CompileOptions::default()).unwrap();
	assert_eq!(
		coercing.parse(&value(json!({ "count": "2" }))),
		rusty_schema::ParseResult::Ok {
			value: value(json!({ "count": 2 }))
		}
	);
}

#[test]
fn applies_a_relative_root_id_once_with_unevaluated_keywords() {
	let props = json!({
		"$id": "schemas/tool.json",
		"type": "object",
		"properties": { "count": { "$ref": "#/$defs/count" } },
		"$defs": { "count": { "type": "integer" } },
		"unevaluatedProperties": false
	});
	let options = CompileOptions::default().unresolved_refs(UnresolvedRefs::Reject);
	let validator = rusty_schema::Validator::new(&props, options).unwrap();
	assert!(validator.check(&value(json!({ "count": 2 }))));
	assert_eq!(
		validator.errors(&value(json!({ "count": 2, "extra": 1 }))),
		vec![rusty_schema::ValidationError::new(
			"/extra",
			"unevaluatedProperties",
			"unknown field"
		)]
	);
	let items = json!({
		"$id": "schemas/list.json",
		"type": "array",
		"prefixItems": [{ "$ref": "#/$defs/count" }],
		"$defs": { "count": { "type": "integer" } },
		"unevaluatedItems": false
	});
	let options = CompileOptions::default().unresolved_refs(UnresolvedRefs::Reject);
	assert!(
		rusty_schema::Validator::new(&items, options)
			.unwrap()
			.check(&value(json!([2])))
	);
	assert!(!compile(&items).unwrap().check(&value(json!([2, 3]))));
}

#[test]
fn explains_errors_under_nested_resources_with_a_relative_id() {
	let cloned = json!({
		"$id": "https://example.com/root.json",
		"allOf": [{ "$ref": "#/$defs/child" }],
		"$defs": {
			"child": {
				"$id": "schemas/tool.json",
				"$ref": "#/$defs/props",
				"unevaluatedProperties": false,
				"$defs": { "props": { "properties": { "count": { "type": "integer" } } } }
			}
		}
	});
	assert_eq!(
		errors(&cloned, json!({ "count": 2, "extra": 1 })),
		vec![raw("/extra", "unevaluatedProperties", "unknown field")]
	);
	let branch = json!({
		"$id": "https://example.com/root.json",
		"anyOf": [{ "$id": "a/b.json", "$ref": "#/$defs/n", "$defs": { "n": { "type": "integer" } } }, { "type": "boolean" }]
	});
	assert_eq!(
		errors(&branch, json!({})),
		vec![raw("", "type", "expected integer, got object")]
	);
}

#[test]
fn throws_for_a_malformed_schema() {
	assert!(compile(&json!({ "properties": { "a": 1 } })).is_err());
}

#[test]
fn rejects_unresolved_references_only_at_their_place() {
	let dangling = json!({ "type": "object", "properties": { "t": { "$ref": "#/definitions/Missing" } } });
	let external = json!({ "type": "object", "properties": { "t": { "$ref": "https://example.com/schemas/t.json" } } });
	for schema in [&dangling, &external] {
		let options = CompileOptions::default().unresolved_refs(UnresolvedRefs::Reject);
		let validator = rusty_schema::Validator::new(schema, options).unwrap();
		assert!(validator.check(&value(json!({}))));
		assert!(!validator.check(&value(json!({ "t": 1 }))));
	}
	let options = CompileOptions::default().unresolved_refs(UnresolvedRefs::Reject);
	assert_eq!(
		rusty_schema::Validator::new(&dangling, options)
			.unwrap()
			.errors(&value(json!({ "t": 1 }))),
		vec![rusty_schema::ValidationError::new(
			"/t",
			"$ref",
			"unresolved reference #/definitions/Missing"
		)]
	);
}

#[test]
fn leaves_values_at_an_unresolved_reference_uncoerced() {
	let dangling = json!({ "type": "object", "properties": { "t": { "$ref": "#/definitions/Missing" } } });
	let options = CompileOptions::default().unresolved_refs(UnresolvedRefs::Reject);
	let coercing = compile_coercing(&dangling, options).unwrap();
	assert_eq!(
		coercing.parse(&value(json!({ "t": "1" }))),
		rusty_schema::ParseResult::Err {
			errors: vec![rusty_schema::ValidationError::new(
				"/t",
				"$ref",
				"unresolved reference #/definitions/Missing"
			)]
		}
	);
}

#[test]
fn leaf_checks_agree_as_a_property_a_pattern_property_and_an_item() {
	let leaves: Vec<(JsonValue, Vec<JsonValue>)> = vec![
		(
			json!({ "const": "a" }),
			vec![json!("a"), json!("b"), json!(1), json!(null)],
		),
		(
			json!({ "const": null }),
			vec![json!(null), json!(0), json!(false), json!("null")],
		),
		(
			json!({ "enum": ["a", 1, null] }),
			vec![json!("a"), json!(1), json!(null), json!("b"), json!(2), json!(true)],
		),
		(
			json!({ "type": ["string", "null"] }),
			vec![json!("a"), json!(null), json!(1), json!({}), json!([])],
		),
		(
			json!({ "type": ["integer", "boolean"] }),
			vec![json!(1), json!(1.5), json!(true), json!("1")],
		),
		(
			json!({ "anyOf": [{ "type": "integer" }, { "type": "string", "minLength": 2 }] }),
			vec![json!(1), json!(1.5), json!("ab"), json!("a")],
		),
		(
			json!({ "type": "integer", "minimum": 1, "exclusiveMaximum": 5 }),
			vec![json!(1), json!(4), json!(5), json!(0), json!(2.5), json!("2")],
		),
		(
			json!({ "type": "string", "minLength": 2, "maxLength": 3 }),
			vec![json!("ab"), json!("abc"), json!("a"), json!("abcd"), json!(12)],
		),
		(
			json!({ "type": "string", "pattern": "^a+$" }),
			vec![json!("aa"), json!("ab"), json!(1)],
		),
		(
			json!({ "minimum": 1 }),
			vec![json!(1), json!(0), json!("x"), json!(null)],
		),
	];
	for (schema, values) in leaves {
		let alone = compile(&schema).unwrap();
		let closed =
			compile(&json!({ "type": "object", "properties": { "p": schema }, "additionalProperties": false }))
				.unwrap();
		let open = compile(&json!({ "type": "object", "properties": { "p": schema }, "required": ["q"] })).unwrap();
		let items = compile(&json!({ "type": "array", "items": schema })).unwrap();
		for candidate in values {
			let expected = alone.check(&value(candidate.clone()));
			let mut closed_value = indexmap::IndexMap::new();
			closed_value.insert("p".into(), value(candidate.clone()));
			let mut open_value = indexmap::IndexMap::new();
			open_value.insert("p".into(), value(candidate.clone()));
			open_value.insert("q".into(), value(json!(1)));
			let items_value = Value::Array(vec![value(candidate.clone())]);
			assert_eq!(
				closed.check(&Value::Object(closed_value)),
				expected,
				"{schema} {candidate}"
			);
			assert_eq!(open.check(&Value::Object(open_value)), expected, "{schema} {candidate}");
			assert_eq!(items.check(&items_value), expected, "{schema} {candidate}");
		}
	}
}

#[test]
fn finds_properties_in_any_order() {
	let schema = json!({
		"type": "object",
		"properties": { "a": { "const": 1 }, "b": { "type": "string" }, "c": { "type": "integer", "minimum": 0 } },
		"required": ["a", "c"],
		"additionalProperties": false
	});
	assert!(check(&schema, json!({ "a": 1, "b": "x", "c": 0 })));
	assert!(check(&schema, json!({ "c": 0, "b": "x", "a": 1 })));
	assert!(check(&schema, json!({ "b": "x", "c": 0, "a": 1 })));
	assert!(!check(&schema, json!({ "a": 1, "c": 0, "a2": 1 })));
	assert!(!check(&schema, json!({ "c": -1, "a": 1 })));
	assert!(!check(&schema, json!({ "c": 0, "b": 1, "a": 1 })));
	assert!(!check(&schema, json!({ "c": 0, "b": "x" })));
}

#[test]
fn counts_string_lengths_in_code_points() {
	assert!(check(&json!({ "type": "string", "minLength": 2 }), json!("😀a")));
	assert!(!check(&json!({ "type": "string", "maxLength": 1 }), json!("😀a")));
	assert!(check(&json!({ "type": "string", "maxLength": 1 }), json!("😀")));
}

#[test]
fn lists_at_most_twenty_enum_values() {
	let values: Vec<JsonValue> = (0..5000).map(|i| json!(format!("v{i}"))).collect();
	let validator =
		compile(&json!({ "type": "object", "properties": { "e": { "type": "string", "enum": values } } })).unwrap();
	assert!(validator.check(&value(json!({ "e": "v4999" }))));
	let found = validator.errors(&value(json!({ "e": "v5000" })));
	let listed: Vec<String> = (0..20).map(|i| format!("\"v{i}\"")).collect();
	assert_eq!(
		found[0].message,
		format!("expected one of [{}, ... and 4980 more]", listed.join(","))
	);
	assert_eq!(
		errors(&json!({ "enum": ["a", "b"] }), json!("c")),
		vec![raw("", "enum", "expected one of [\"a\",\"b\"]")]
	);
}

#[test]
fn accepts_a_ten_thousand_value_enum() {
	let values: Vec<JsonValue> = (0..10_000).map(|i| json!(format!("member{i}"))).collect();
	assert!(check(&json!({ "enum": values }), json!("member9999")));
}

#[test]
fn describes_contains_bounds_in_words() {
	let at = |schema: JsonValue| {
		let mut full = schema;
		if let JsonValue::Object(object) = &mut full {
			object.insert("type".into(), json!("array"));
		}
		errors(&full, json!(["a"])).first().map(|error| error.2.clone())
	};
	assert_eq!(
		at(json!({ "contains": { "type": "number" } })),
		Some("expected at least 1 matching item".into())
	);
	assert_eq!(
		at(json!({ "contains": { "type": "number" }, "minContains": 2 })),
		Some("expected at least 2 matching items".into())
	);
	assert_eq!(
		at(json!({ "contains": { "type": "string" }, "maxContains": 0, "minContains": 0 })),
		Some("expected at most 0 matching items".into())
	);
	assert_eq!(
		at(json!({ "contains": { "type": "number" }, "minContains": 1, "maxContains": 3 })),
		Some("expected between 1 and 3 matching items".into())
	);
}

#[test]
fn blames_a_one_of_failure_on_the_branch_that_declares_most_properties() {
	let filter = json!({
		"type": "object",
		"properties": { "where": { "$ref": "#/$defs/F" } },
		"$defs": {
			"F": {
				"oneOf": [
					{ "type": "object", "properties": { "a": { "type": "integer" } }, "required": ["a"] },
					{ "type": "object", "properties": { "b": { "type": "integer" } }, "required": ["b"] }
				]
			}
		}
	});
	assert_eq!(
		errors(&filter, json!({ "where": { "b": "x" } })),
		vec![raw("/where/b", "type", "expected integer, got string")]
	);
}
