//! Port of `packages/ai/src/utils/validation.ts`.
//!
//! The reference compiles the tool schema with pi-schema and validates with
//! coercion. This port implements the JSON Schema subset tool schemas use
//! (types, properties/required, items, enum/const, anyOf, bounds, patterns)
//! with the same lenient coercion models rely on. Constructs it cannot check
//! (for example `$ref`) fail loudly instead of passing silently.

use std::collections::BTreeSet;

use serde_json::Value;

use crate::types::{Tool, ToolCall};

#[derive(Debug, Clone, PartialEq)]
struct ValidationError {
	path: String,
	message: String,
}

fn format_path(pointer: &str) -> String {
	if pointer.is_empty() {
		return String::from("root");
	}
	pointer
		.trim_start_matches('/')
		.split('/')
		.map(|segment| segment.replace("~1", "/").replace("~0", "~"))
		.collect::<Vec<_>>()
		.join(".")
}

fn path_child(path: &str, key: &str) -> String {
	format!("{path}/{}", key.replace('~', "~0").replace('/', "~1"))
}

fn coerce_number(value: &Value) -> Option<f64> {
	match value {
		Value::Number(number) => number.as_f64(),
		Value::String(text) => {
			let trimmed = text.trim();
			if trimmed.is_empty() {
				None
			} else {
				trimmed.parse::<f64>().ok().filter(|value| value.is_finite())
			}
		}
		_ => None,
	}
}

fn coerce_boolean(value: &Value) -> Option<bool> {
	match value {
		Value::Bool(value) => Some(*value),
		Value::String(text) => match text.trim().to_ascii_lowercase().as_str() {
			"true" => Some(true),
			"false" => Some(false),
			_ => None,
		},
		Value::Number(number) => match number.as_i64() {
			Some(1) => Some(true),
			Some(0) => Some(false),
			_ => None,
		},
		_ => None,
	}
}

fn type_name(value: &Value) -> &'static str {
	match value {
		Value::Null => "null",
		Value::Bool(_) => "boolean",
		Value::Number(_) => "number",
		Value::String(_) => "string",
		Value::Array(_) => "array",
		Value::Object(_) => "object",
	}
}

fn schema_types(schema: &Value) -> Vec<String> {
	match schema.get("type") {
		Some(Value::String(value)) => vec![value.clone()],
		Some(Value::Array(values)) => values.iter().filter_map(Value::as_str).map(str::to_string).collect(),
		_ => Vec::new(),
	}
}

fn schema_allows_null(schema: &Value) -> bool {
	if schema_types(schema).iter().any(|value| value == "null") {
		return true;
	}
	if schema.get("const") == Some(&Value::Null) {
		return true;
	}
	match schema.get("anyOf") {
		Some(Value::Array(variants)) => variants.iter().any(schema_allows_null),
		_ => false,
	}
}

fn native_matches(expected: &str, value: &Value) -> bool {
	match expected {
		"string" => value.is_string(),
		"number" => value.is_number(),
		"integer" => value.as_f64().is_some_and(|number| number.fract() == 0.0),
		"boolean" => value.is_boolean(),
		"array" => value.is_array(),
		"object" => value.is_object(),
		"null" => value.is_null(),
		_ => false,
	}
}

fn coerce_for(expected: &str, value: &Value) -> Option<Value> {
	match expected {
		"string" => match value {
			Value::Null => Some(Value::String(String::from("null"))),
			Value::Bool(value) => Some(Value::String(value.to_string())),
			Value::Number(value) => Some(Value::String(value.to_string())),
			Value::String(_) => Some(value.clone()),
			_ => None,
		},
		"number" => match value {
			Value::Null => Some(Value::Number(serde_json::Number::from(0))),
			Value::Bool(value) => Some(Value::Number(serde_json::Number::from(if *value { 1 } else { 0 }))),
			_ => coerce_number(value).map(|number| {
				if number.fract() == 0.0 && number.abs() < 9_007_199_254_740_992.0 {
					Value::Number(serde_json::Number::from(number as i64))
				} else {
					serde_json::Number::from_f64(number)
						.map(Value::Number)
						.unwrap_or(Value::Null)
				}
			}),
		},
		"integer" => match value {
			Value::Null => Some(Value::Number(serde_json::Number::from(0))),
			Value::Bool(value) => Some(Value::Number(serde_json::Number::from(if *value { 1 } else { 0 }))),
			_ => coerce_number(value).map(|number| Value::Number(serde_json::Number::from(number.trunc() as i64))),
		},
		"boolean" => match value {
			Value::String(text) => match text.trim() {
				"1" => Some(Value::Bool(true)),
				"0" => Some(Value::Bool(false)),
				_ => coerce_boolean(value).map(Value::Bool),
			},
			_ => coerce_boolean(value).map(Value::Bool),
		},
		"array" => (!value.is_null()).then(|| Value::Array(vec![value.clone()])),
		"null" => (!matches!(value, Value::Array(_) | Value::Object(_))).then_some(Value::Null),
		_ => None,
	}
}

fn validate_type(schema: &Value, value: &Value, path: &str) -> Result<Value, ValidationError> {
	let types = schema_types(schema);
	if types.is_empty() {
		return Ok(value.clone());
	}
	// A value that already has one of the union's types keeps its shape.
	if types.iter().any(|expected| native_matches(expected, value)) {
		return Ok(value.clone());
	}
	// Numeric strings match a numeric arm before boolean's "1"/"0" convenience.
	let numeric_first = value.is_string() && coerce_number(value).is_some();
	let mut ordered = types.clone();
	if numeric_first {
		ordered.sort_by_key(|expected| !matches!(expected.as_str(), "number" | "integer"));
	}
	for expected in &ordered {
		if let Some(coerced) = coerce_for(expected, value) {
			return Ok(coerced);
		}
	}
	Err(ValidationError {
		path: path.to_string(),
		message: format!("expected {}, got {}", types.join(" | "), type_name(value)),
	})
}

fn validate_node(schema: &Value, value: &Value, path: &str) -> Result<Value, ValidationError> {
	let Some(object) = schema.as_object() else {
		if schema == &Value::Bool(true) {
			return Ok(value.clone());
		}
		return Err(ValidationError {
			path: path.to_string(),
			message: String::from("invalid schema"),
		});
	};
	if object.contains_key("$ref") {
		return Err(ValidationError {
			path: path.to_string(),
			message: String::from("$ref schemas are not supported by this validator"),
		});
	}
	if let Some(Value::Array(variants)) = object.get("anyOf") {
		let mut last_error = None;
		// An arm that already accepts the value's type wins before coercing arms.
		let ordered: Vec<&Value> = {
			let mut ordered: Vec<&Value> = variants
				.iter()
				.filter(|variant| {
					schema_types(variant)
						.iter()
						.any(|expected| native_matches(expected, value))
				})
				.collect();
			ordered.extend(variants.iter().filter(|variant| {
				!schema_types(variant)
					.iter()
					.any(|expected| native_matches(expected, value))
			}));
			ordered
		};
		for variant in ordered {
			match validate_node(variant, value, path) {
				Ok(value) => return Ok(value),
				Err(error) => last_error = Some(error),
			}
		}
		return Err(last_error.unwrap_or(ValidationError {
			path: path.to_string(),
			message: String::from("value does not match any allowed schema"),
		}));
	}
	if let Some(Value::Array(constants)) = object.get("enum") {
		if !constants.contains(value) {
			return Err(ValidationError {
				path: path.to_string(),
				message: format!("value must be one of {constants:?}"),
			});
		}
	}
	if let Some(constant) = object.get("const") {
		if constant != value {
			return Err(ValidationError {
				path: path.to_string(),
				message: format!("value must be {constant}"),
			});
		}
	}
	let value = validate_type(schema, value, path)?;
	match &value {
		Value::String(text) => {
			if let Some(min) = object.get("minLength").and_then(Value::as_u64) {
				if (text.chars().count() as u64) < min {
					return Err(ValidationError {
						path: path.to_string(),
						message: format!("string must have at least {min} characters"),
					});
				}
			}
			if let Some(max) = object.get("maxLength").and_then(Value::as_u64) {
				if text.chars().count() as u64 > max {
					return Err(ValidationError {
						path: path.to_string(),
						message: format!("string must have at most {max} characters"),
					});
				}
			}
			if let Some(pattern) = object.get("pattern").and_then(Value::as_str) {
				let regex = fancy_regex::Regex::new(pattern).map_err(|error| ValidationError {
					path: path.to_string(),
					message: format!("invalid pattern {pattern}: {error}"),
				})?;
				if !matches!(regex.is_match(text), Ok(true)) {
					return Err(ValidationError {
						path: path.to_string(),
						message: format!("string must match pattern {pattern}"),
					});
				}
			}
		}
		Value::Number(number) => {
			let number = number.as_f64().unwrap_or(0.0);
			if let Some(minimum) = object.get("minimum").and_then(Value::as_f64) {
				if number < minimum {
					return Err(ValidationError {
						path: path.to_string(),
						message: format!("number must be at least {minimum}"),
					});
				}
			}
			if let Some(maximum) = object.get("maximum").and_then(Value::as_f64) {
				if number > maximum {
					return Err(ValidationError {
						path: path.to_string(),
						message: format!("number must be at most {maximum}"),
					});
				}
			}
		}
		Value::Array(items) => {
			if let Some(min) = object.get("minItems").and_then(Value::as_u64) {
				if (items.len() as u64) < min {
					return Err(ValidationError {
						path: path.to_string(),
						message: format!("array must have at least {min} items"),
					});
				}
			}
			if let Some(max) = object.get("maxItems").and_then(Value::as_u64) {
				if items.len() as u64 > max {
					return Err(ValidationError {
						path: path.to_string(),
						message: format!("array must have at most {max} items"),
					});
				}
			}
			if let Some(item_schema) = object.get("items") {
				let mut validated = Vec::with_capacity(items.len());
				for (index, item) in items.iter().enumerate() {
					validated.push(validate_node(item_schema, item, &path_child(path, &index.to_string()))?);
				}
				return Ok(Value::Array(validated));
			}
		}
		Value::Object(properties) => {
			let schema_properties = object.get("properties").and_then(Value::as_object);
			let required: BTreeSet<&str> = object
				.get("required")
				.and_then(Value::as_array)
				.map(|values| values.iter().filter_map(Value::as_str).collect())
				.unwrap_or_default();
			let additional = object.get("additionalProperties");
			let mut result = serde_json::Map::new();
			for (key, value) in properties {
				let Some(property_schema) = schema_properties.and_then(|properties| properties.get(key)) else {
					if additional == Some(&Value::Bool(false)) {
						return Err(ValidationError {
							path: path_child(path, key),
							message: String::from("unknown property"),
						});
					}
					result.insert(key.clone(), value.clone());
					continue;
				};
				if value.is_null() && !required.contains(key.as_str()) && !schema_allows_null(property_schema) {
					continue;
				}
				result.insert(
					key.clone(),
					validate_node(property_schema, value, &path_child(path, key))?,
				);
			}
			for key in required {
				if !properties.contains_key(key) {
					return Err(ValidationError {
						path: path_child(path, key),
						message: String::from("required property is missing"),
					});
				}
			}
			return Ok(Value::Object(result));
		}
		_ => {}
	}
	Ok(value)
}

/// Validates a tool call's arguments against its tool's JSON Schema.
pub fn validate_tool_call(tools: &[Tool], tool_call: &ToolCall) -> Result<Value, String> {
	let tool = tools
		.iter()
		.find(|tool| tool.name == tool_call.name)
		.ok_or_else(|| format!("Tool \"{}\" not found", tool_call.name))?;
	validate_tool_arguments(tool, tool_call)
}

/// Validates (and coerces) one tool call's arguments.
pub fn validate_tool_arguments(tool: &Tool, tool_call: &ToolCall) -> Result<Value, String> {
	if let Some(arguments_error) = &tool_call.arguments_error {
		return Err(format!(
			"Invalid arguments for tool \"{}\": {arguments_error}",
			tool.name
		));
	}
	let input = Value::Object(tool_call.arguments.clone());
	match validate_node(&tool.parameters, &input, "") {
		Ok(value) => Ok(value),
		Err(error) => {
			let received = serde_json::to_string_pretty(&input).unwrap_or_default();
			Err(format!(
				"Validation failed for tool \"{}\":\n  - {}: {}\n\nReceived arguments:\n{received}",
				tool.name,
				format_path(&error.path),
				error.message
			))
		}
	}
}
