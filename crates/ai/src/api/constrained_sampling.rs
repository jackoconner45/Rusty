//! Port of `packages/ai/src/api/constrained-sampling.ts`.

#![allow(
	clippy::collapsible_if,
	clippy::type_complexity,
	clippy::extend_with_drain,
	clippy::large_enum_variant,
	clippy::manual_map,
	clippy::unnecessary_filter_map
)]

use std::collections::{BTreeMap, BTreeSet};

use serde_json::{Map, Value};

use crate::types::{ConstrainedSamplingConfig, StrictMode, Tool};

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("{0}")]
pub struct UnsupportedStrictJsonSchema(pub String);

pub type UnsupportedStrictSchemaKeywordCheck = fn(&str, &Value) -> bool;

const UNSUPPORTED_STRICT_SCHEMA_KEYS: [&str; 16] = [
	"$ref",
	"$defs",
	"definitions",
	"allOf",
	"oneOf",
	"patternProperties",
	"dependentSchemas",
	"dependencies",
	"unevaluatedProperties",
	"propertyNames",
	"contains",
	"prefixItems",
	"not",
	"if",
	"then",
	"else",
];

fn is_json_schema_object(value: &Value) -> bool {
	value.is_object()
}

fn is_structured_schema(schema: &Value) -> bool {
	let Some(object) = schema.as_object() else {
		return false;
	};
	let types: Vec<&str> = match object.get("type") {
		Some(Value::String(value)) => vec![value.as_str()],
		Some(Value::Array(values)) => values.iter().filter_map(Value::as_str).collect(),
		_ => Vec::new(),
	};
	types.contains(&"object")
		|| types.contains(&"array")
		|| object.contains_key("properties")
		|| object.contains_key("items")
}

fn schema_allows_null(schema: &Value) -> bool {
	let Some(object) = schema.as_object() else {
		return false;
	};
	if object.get("type") == Some(&Value::String(String::from("null"))) {
		return true;
	}
	if let Some(Value::Array(types)) = object.get("type") {
		if types.iter().any(|value| value.as_str() == Some("null")) {
			return true;
		}
	}
	if object.get("const") == Some(&Value::Null) {
		return true;
	}
	if let Some(Value::Array(values)) = object.get("enum") {
		if values.iter().any(Value::is_null) {
			return true;
		}
	}
	matches!(object.get("anyOf"), Some(Value::Array(variants)) if variants.iter().any(schema_allows_null))
}

fn make_json_schema_node_strict(
	schema: &mut Value,
	is_unsupported_keyword: Option<UnsupportedStrictSchemaKeywordCheck>,
) -> Result<(), UnsupportedStrictJsonSchema> {
	if !is_json_schema_object(schema) {
		return Err(UnsupportedStrictJsonSchema(String::from(
			"boolean schemas are unsupported",
		)));
	}
	{
		let object = schema.as_object().expect("checked above");
		for key in UNSUPPORTED_STRICT_SCHEMA_KEYS {
			if object.contains_key(key) {
				return Err(UnsupportedStrictJsonSchema(format!("{key} schemas are unsupported")));
			}
		}
		if let Some(check) = is_unsupported_keyword {
			for (key, value) in object {
				if check(key, value) {
					return Err(UnsupportedStrictJsonSchema(format!(
						"{key}: {} is unsupported",
						serde_json::to_string(value).unwrap_or_default()
					)));
				}
			}
		}
		if !object.contains_key("type") && !object.contains_key("anyOf") && !object.contains_key("enum") {
			return Err(UnsupportedStrictJsonSchema(String::from(
				"schemas without a type are unsupported",
			)));
		}
	}

	if let Some(any_of) = schema.get("anyOf").cloned() {
		let Value::Array(variants) = any_of else {
			return Err(UnsupportedStrictJsonSchema(String::from(
				"anyOf must contain at least one schema",
			)));
		};
		if variants.is_empty() {
			return Err(UnsupportedStrictJsonSchema(String::from(
				"anyOf must contain at least one schema",
			)));
		}
		for variant in variants {
			if is_structured_schema(&variant) {
				return Err(UnsupportedStrictJsonSchema(String::from(
					"object and array unions are unsupported",
				)));
			}
			let mut variant = variant;
			make_json_schema_node_strict(&mut variant, is_unsupported_keyword)?;
		}
	}

	if let Some(items) = schema.get("items").cloned() {
		if items.is_array() {
			return Err(UnsupportedStrictJsonSchema(String::from(
				"tuple schemas are unsupported",
			)));
		}
		let mut items = items;
		make_json_schema_node_strict(&mut items, is_unsupported_keyword)?;
		schema
			.as_object_mut()
			.expect("object")
			.insert(String::from("items"), items);
	}

	let object = schema.as_object().expect("object");
	let is_object_schema = object.get("type").and_then(Value::as_str) == Some("object");
	if object.contains_key("properties") && !is_object_schema {
		return Err(UnsupportedStrictJsonSchema(String::from(
			"properties require type object",
		)));
	}
	if !is_object_schema {
		return Ok(());
	}
	if let Some(additional) = object.get("additionalProperties") {
		if additional != &Value::Bool(false) {
			return Err(UnsupportedStrictJsonSchema(String::from(
				"schema-valued or true additionalProperties is unsupported",
			)));
		}
	}
	let Some(Value::Object(properties)) = object.get("properties") else {
		if object.contains_key("properties") {
			return Err(UnsupportedStrictJsonSchema(String::from(
				"object properties must be a schema map",
			)));
		}
		return Ok(());
	};
	let properties = properties.clone();
	let property_names: Vec<String> = properties.keys().cloned().collect();
	let required: BTreeSet<String> = match object.get("required") {
		None => BTreeSet::new(),
		Some(Value::Array(values)) => {
			let mut required = BTreeSet::new();
			for value in values {
				let Some(name) = value.as_str() else {
					return Err(UnsupportedStrictJsonSchema(String::from(
						"object required must be a string array",
					)));
				};
				required.insert(name.to_string());
			}
			required
		}
		Some(_) => {
			return Err(UnsupportedStrictJsonSchema(String::from(
				"object required must be a string array",
			)));
		}
	};
	if required.iter().any(|key| !property_names.contains(key)) {
		return Err(UnsupportedStrictJsonSchema(String::from(
			"required contains an unknown property",
		)));
	}

	let mut rewritten = Map::new();
	for (key, mut property) in properties {
		make_json_schema_node_strict(&mut property, is_unsupported_keyword)?;
		if !required.contains(&key) && !schema_allows_null(&property) {
			property = serde_json::json!({ "anyOf": [property, { "type": "null" }] });
		}
		rewritten.insert(key, property);
	}
	let object = schema.as_object_mut().expect("object");
	object.insert(String::from("properties"), Value::Object(rewritten));
	object.insert(
		String::from("required"),
		Value::Array(property_names.into_iter().map(Value::String).collect()),
	);
	object.insert(String::from("additionalProperties"), Value::Bool(false));
	Ok(())
}

/// Convert a tool schema to the strict subset expected by provider constrained sampling.
pub fn make_strict_json_schema(
	schema: &Value,
	is_unsupported_keyword: Option<UnsupportedStrictSchemaKeywordCheck>,
) -> Result<Value, UnsupportedStrictJsonSchema> {
	let mut cloned = schema.clone();
	if !is_json_schema_object(&cloned) {
		return Err(UnsupportedStrictJsonSchema(String::from(
			"root schema must have type object",
		)));
	}
	make_json_schema_node_strict(&mut cloned, is_unsupported_keyword)?;
	if cloned.get("type").and_then(Value::as_str) != Some("object") {
		return Err(UnsupportedStrictJsonSchema(String::from(
			"root schema must have type object",
		)));
	}
	Ok(cloned)
}

/// Returns true for a tool that asks for strict JSON-schema sampling only when possible (`strict: "prefer"`).
pub fn prefers_json_schema_strict_sampling(tool: &Tool) -> bool {
	matches!(
		tool.constrained_sampling.as_ref(),
		Some(ConstrainedSamplingConfig::JsonSchema {
			strict: StrictMode::Prefer,
			..
		})
	)
}

pub fn get_json_schema_tool_parameters(tool: &Tool, strict: Option<bool>) -> Value {
	if strict == Some(true) {
		make_strict_json_schema(&tool.parameters, None).unwrap_or_else(|_| tool.parameters.clone())
	} else {
		tool.parameters.clone()
	}
}

/// The policy for choosing between Lark and regex grammar variants.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GrammarConstrainedSampling {
	pub format: GrammarFormat,
	pub definition: String,
	pub input_property: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GrammarFormat {
	Lark,
	Regex,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct GrammarToolInputJsonBuffer {
	pub input: String,
	pub started: bool,
	pub closed: bool,
}

pub fn get_grammar_tool_input(
	tool_name: &str,
	arguments: &Map<String, Value>,
	input_property: &str,
) -> Result<String, String> {
	match arguments.get(input_property) {
		Some(Value::String(input)) => Ok(input.clone()),
		_ => Err(format!(
			"Grammar tool call \"{tool_name}\" requires argument \"{input_property}\" to be a string."
		)),
	}
}

pub fn append_grammar_tool_input_json_delta(
	buffer: &mut GrammarToolInputJsonBuffer,
	input_property: &str,
	input_delta: &str,
) -> Result<Option<String>, String> {
	if buffer.closed {
		return Err(format!(
			"grammar tool input for property \"{input_property}\" changed after it was closed"
		));
	}
	if input_delta.is_empty() {
		return Ok(None);
	}
	buffer.input.push_str(input_delta);
	let start = grammar_tool_input_json_start(buffer, input_property);
	let encoded = serde_json::to_string(input_delta).unwrap_or_default();
	Ok(Some(format!("{start}{}", &encoded[1..encoded.len() - 1])))
}

pub fn close_grammar_tool_input_json(
	buffer: &mut GrammarToolInputJsonBuffer,
	input_property: &str,
	final_input: Option<&str>,
) -> Result<Option<String>, String> {
	if buffer.closed {
		return match final_input {
			None => Ok(None),
			Some(final_input) if final_input == buffer.input => Ok(None),
			Some(_) => Err(format!(
				"grammar tool input for property \"{input_property}\" changed after it was closed"
			)),
		};
	}
	if let Some(final_input) = final_input {
		if !final_input.starts_with(&buffer.input) {
			return Err(format!(
				"grammar tool input for property \"{input_property}\" changed non-monotonically"
			));
		}
	}
	let rest = final_input
		.map(|final_input| final_input[buffer.input.len()..].to_string())
		.unwrap_or_default();
	if let Some(final_input) = final_input {
		buffer.input = final_input.to_string();
	}
	buffer.closed = true;
	let start = grammar_tool_input_json_start(buffer, input_property);
	let encoded = serde_json::to_string(&rest).unwrap_or_default();
	Ok(Some(format!("{start}{}\"}}", &encoded[1..encoded.len() - 1])))
}

fn grammar_tool_input_json_start(buffer: &mut GrammarToolInputJsonBuffer, input_property: &str) -> String {
	if buffer.started {
		return String::new();
	}
	buffer.started = true;
	let name = serde_json::to_string(input_property).unwrap_or_default();
	format!("{{{name}:\"")
}

fn infer_grammar_input_property(tool: &Tool) -> Result<String, String> {
	let schema = tool.parameters.as_object().ok_or_else(|| String::from("schema"))?;
	if schema.get("type").and_then(Value::as_str) != Some("object") {
		return Err(String::from(
			"grammar constrained sampling requires an object parameter schema",
		));
	}
	let required = schema
		.get("required")
		.and_then(Value::as_array)
		.ok_or_else(|| String::from("grammar constrained sampling requires exactly one required string property"))?;
	if required.len() != 1 {
		return Err(String::from(
			"grammar constrained sampling requires exactly one required string property",
		));
	}
	let input_property = required[0]
		.as_str()
		.ok_or_else(|| String::from("grammar constrained sampling requires exactly one required string property"))?;
	let properties = schema.get("properties").and_then(Value::as_object);
	let Some(properties) = properties else {
		return Err(format!(
			"grammar constrained sampling requires a properties entry for {input_property}"
		));
	};
	let Some(property) = properties.get(input_property) else {
		return Err(format!(
			"grammar constrained sampling requires a properties entry for {input_property}"
		));
	};
	if property.get("type").and_then(Value::as_str) != Some("string") {
		return Err(format!(
			"grammar constrained sampling property {input_property} must have type string"
		));
	}
	Ok(input_property.to_string())
}

pub fn resolve_json_schema_strict_sampling(
	tool: &Tool,
	supports_strict_mode: bool,
	is_unsupported_keyword: Option<UnsupportedStrictSchemaKeywordCheck>,
) -> Result<Option<bool>, String> {
	let Some(ConstrainedSamplingConfig::JsonSchema { strict, .. }) = tool.constrained_sampling.as_ref() else {
		return Ok(None);
	};
	if supports_strict_mode {
		return match make_strict_json_schema(&tool.parameters, is_unsupported_keyword) {
			Ok(_) => Ok(Some(true)),
			Err(error) => {
				if *strict != StrictMode::Require {
					Ok(None)
				} else {
					Err(format!(
						"Tool \"{}\" requires JSON-schema constrained sampling, but {}.",
						tool.name, error
					))
				}
			}
		};
	}
	if *strict == StrictMode::Require {
		return Err(format!(
			"Tool \"{}\" requires JSON-schema constrained sampling, but strict tools are unsupported.",
			tool.name
		));
	}
	Ok(None)
}

pub fn resolve_grammar_constrained_sampling(
	tool: &Tool,
	supports_openai_grammar_tools: bool,
) -> Result<Option<GrammarConstrainedSampling>, String> {
	let Some(ConstrainedSamplingConfig::Grammar { variants }) = tool.constrained_sampling.as_ref() else {
		return Ok(None);
	};
	if !supports_openai_grammar_tools {
		return Ok(None);
	}
	let lark = variants
		.get("openai_lark")
		.map(|value| value.as_str())
		.filter(|value| !value.trim().is_empty());
	let regex = variants
		.get("openai_regex")
		.map(|value| value.as_str())
		.filter(|value| !value.trim().is_empty());
	if lark.is_none() && regex.is_none() {
		return Err(format!(
			"Tool \"{}\" cannot use grammar constrained sampling: no supported grammar variant was provided.",
			tool.name
		));
	}
	infer_grammar_input_property(tool)
		.map(|input_property| {
			Some(GrammarConstrainedSampling {
				format: if lark.is_some() {
					GrammarFormat::Lark
				} else {
					GrammarFormat::Regex
				},
				definition: lark.or(regex).unwrap_or_default().to_string(),
				input_property,
			})
		})
		.map_err(|message| {
			format!(
				"Tool \"{}\" cannot use grammar constrained sampling: {message}.",
				tool.name
			)
		})
}

pub fn create_grammar_tool_input_properties(
	tools: Option<&[Tool]>,
	supports_openai_grammar_tools: bool,
) -> Result<BTreeMap<String, String>, String> {
	let mut properties = BTreeMap::new();
	for tool in tools.unwrap_or(&[]) {
		if let Some(grammar) = resolve_grammar_constrained_sampling(tool, supports_openai_grammar_tools)? {
			properties.insert(tool.name.clone(), grammar.input_property);
		}
	}
	Ok(properties)
}
