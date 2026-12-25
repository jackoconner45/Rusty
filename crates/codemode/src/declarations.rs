//! Port of `packages/codemode/src/declarations.ts`: TypeScript declarations for the script-visible API.

use std::collections::{BTreeSet, HashSet};

use serde_json::{Map, Value as JsonValue};

use crate::names::to_codemode_identifier;
use crate::types::{CodemodeJsonSchema, CodemodeTool};

const INDENT: &str = "  ";
pub const DEFAULT_INPUT_SCHEMA_MAX_CHARS: usize = 16_000;
const MAX_REF_EXPANSIONS: usize = 32;
const TAG_KEYWORDS: &[&str] = &[
	"minimum",
	"exclusiveMinimum",
	"maximum",
	"exclusiveMaximum",
	"multipleOf",
	"minLength",
	"maxLength",
	"pattern",
	"format",
	"minItems",
	"maxItems",
];
const LOWER_BOUNDS: &[&str] = &["minimum", "exclusiveMinimum", "minLength", "minItems"];
const UPPER_BOUNDS: &[&str] = &["maximum", "exclusiveMaximum", "maxLength", "maxItems"];
const MAX_TAG_CHARS: usize = 80;

fn is_identifier(name: &str) -> bool {
	let mut characters = name.chars();
	match characters.next() {
		Some(first) if first.is_ascii_alphabetic() || first == '_' || first == '$' => {
			characters.all(|character| character.is_ascii_alphanumeric() || character == '_' || character == '$')
		}
		_ => false,
	}
}

/// A JSON value as `JSON.stringify` writes it.
fn json_text(value: &JsonValue) -> String {
	serde_json::to_string(value).unwrap_or_else(|_| "null".into())
}

fn escape_line_terminators(text: &str) -> String {
	let mut out = String::with_capacity(text.len());
	for character in text.chars() {
		match character {
			'\r' => out.push_str("\\u000d"),
			'\n' => out.push_str("\\u000a"),
			'\u{2028}' => out.push_str("\\u2028"),
			'\u{2029}' => out.push_str("\\u2029"),
			other => out.push(other),
		}
	}
	out
}

#[derive(Clone, Debug, Default)]
pub struct RenderDeclarationsOptions {
	pub tools: Vec<CodemodeToolSpec>,
	pub globals: Vec<CodemodeToolSpec>,
}

/// The parts of a tool that declarations need.
#[derive(Clone, Debug, Default)]
pub struct CodemodeToolSpec {
	pub name: String,
	pub description: Option<String>,
	pub input_schema: Option<CodemodeJsonSchema>,
	pub output_schema: Option<CodemodeJsonSchema>,
	pub signature: Option<String>,
}

impl From<&dyn CodemodeTool> for CodemodeToolSpec {
	fn from(tool: &dyn CodemodeTool) -> Self {
		CodemodeToolSpec {
			name: tool.name().to_owned(),
			description: tool.description().map(str::to_owned),
			input_schema: tool.input_schema().cloned(),
			output_schema: tool.output_schema().cloned(),
			signature: tool.signature().map(str::to_owned),
		}
	}
}

impl From<std::sync::Arc<dyn CodemodeTool>> for CodemodeToolSpec {
	fn from(tool: std::sync::Arc<dyn CodemodeTool>) -> Self {
		CodemodeToolSpec::from(tool.as_ref())
	}
}

/// Render TypeScript declarations for the script-visible API.
pub fn render_declarations(options: &RenderDeclarationsOptions) -> String {
	let mut sections: Vec<String> = Vec::new();
	if !options.tools.is_empty() {
		let mut members = Vec::new();
		for tool in &options.tools {
			members.push(format!(
				"{}{INDENT}{}",
				doc_comment(tool.description.as_deref(), INDENT),
				render_tool_signature_spec(tool, None)
			));
		}
		sections.push(format!("declare const tools: {{\n{}\n}};", members.join("\n")));
	}
	let mut namespaces: Vec<(String, Vec<String>)> = Vec::new();
	for global in &options.globals {
		let Some(dot) = global.name.find('.') else {
			sections.push(render_global(&format!("declare function {}", global.name), global, ""));
			continue;
		};
		let namespace = &global.name[..dot];
		let member = render_global(&global.name[dot + 1..], global, INDENT);
		if let Some(entry) = namespaces.iter_mut().find(|(name, _)| name == namespace) {
			entry.1.push(member);
		} else {
			namespaces.push((namespace.to_owned(), vec![member]));
		}
	}
	for (namespace, members) in namespaces {
		sections.push(format!("declare const {namespace}: {{\n{}\n}};", members.join("\n")));
	}
	sections.join("\n\n")
}

fn render_global(head: &str, global: &CodemodeToolSpec, indent: &str) -> String {
	if let Some(signature) = &global.signature {
		return format!(
			"{}{indent}{head}{signature};",
			doc_comment(global.description.as_deref(), indent)
		);
	}
	let input = global
		.input_schema
		.as_ref()
		.map(|schema| schema_to_type(schema, None))
		.unwrap_or_else(|| "unknown".into());
	let output = global
		.output_schema
		.as_ref()
		.map(|schema| schema_to_type(schema, None))
		.unwrap_or_else(|| "unknown".into());
	format!(
		"{}{indent}{head}(args: {input}): Promise<{output}>;",
		doc_comment(global.description.as_deref(), indent)
	)
}

fn doc_comment(description: Option<&str>, indent: &str) -> String {
	let text = description.map(str::trim).unwrap_or("");
	if text.is_empty() {
		return String::new();
	}
	let lines: Vec<String> = text.replace("*/", "*\\/").split('\n').map(str::to_owned).collect();
	if lines.len() == 1 {
		return format!("{indent}/** {} */\n", lines[0]);
	}
	let body: Vec<String> = lines
		.iter()
		.map(|line| {
			if line.is_empty() {
				format!("{indent} *")
			} else {
				format!("{indent} * {line}")
			}
		})
		.collect();
	format!("{indent}/**\n{}\n{indent} */\n", body.join("\n"))
}

/// One tool as a member of the `tools` object.
pub fn render_tool_signature(tool: &CodemodeToolSpec, input_max_chars: Option<usize>) -> String {
	render_tool_signature_spec(tool, input_max_chars)
}

fn render_tool_signature_spec(tool: &CodemodeToolSpec, input_max_chars: Option<usize>) -> String {
	let input = match &tool.input_schema {
		None => "unknown".to_owned(),
		Some(schema) => schema_to_type(schema, Some(input_max_chars.unwrap_or(DEFAULT_INPUT_SCHEMA_MAX_CHARS))),
	};
	format!(
		"{}(args: {input}): Promise<{}>;",
		to_codemode_identifier(&tool.name),
		render_tool_output_type(tool.output_schema.as_ref())
	)
}

/// A tool's sample: the description followed by the tool's declaration.
pub fn render_tool_sample(tool: &CodemodeToolSpec, input_max_chars: Option<usize>) -> String {
	let declaration = format!(
		"declare const tools: {{ {} }};",
		render_tool_signature(tool, input_max_chars)
	);
	format!(
		"{}\n\ncodemode tool declaration:\n```ts\n{declaration}\n```",
		tool.description.as_deref().map(str::trim).unwrap_or("")
	)
}

/// The type a tool call resolves to: the output schema's type, and `unknown` without a schema.
pub fn render_tool_output_type(schema: Option<&CodemodeJsonSchema>) -> String {
	match schema {
		None => "unknown".into(),
		Some(schema) => schema_to_type(schema, None),
	}
}

/// What a call of tool `name` resolves to, in one line, or `None` for a string output.
pub fn describe_tool_output(_name: &str, schema: Option<&CodemodeJsonSchema>) -> Option<String> {
	let type_text = render_tool_output_type(schema);
	if type_text == "string" {
		return None;
	}
	let fields =
		schema.and_then(|schema| describe_fields(schema, schema, 1).or_else(|| describe_union_fields(schema, schema)));
	if let Some(fields) = fields {
		return Some(format!("`{fields}`"));
	}
	if !type_text.contains('\n') {
		return Some(format!("`{type_text}`"));
	}
	Some("a value; `await api(<name>)` shows its type".into())
}

fn describe_fields(schema: &JsonValue, root: &JsonValue, depth: i32) -> Option<String> {
	let resolved = follow_ref(schema, root);
	let object = resolved.as_object()?;
	if object.get("type").and_then(JsonValue::as_str) != Some("object") {
		return None;
	}
	let properties = object.get("properties")?.as_object()?;
	let required: HashSet<&str> = object
		.get("required")
		.and_then(JsonValue::as_array)
		.map(|list| list.iter().filter_map(JsonValue::as_str).collect())
		.unwrap_or_default();
	let fields: Vec<String> = properties
		.iter()
		.map(|(name, field)| {
			let const_value = follow_ref(field, root)
				.as_object()
				.and_then(|object| object.get("const"))
				.cloned();
			let nested = match const_value {
				Some(value) => Some(json_text(&value)),
				None if depth > 0 => describe_fields(field, root, depth - 1),
				None => None,
			};
			format!(
				"{name}{}{}",
				if required.contains(name.as_str()) { "" } else { "?" },
				nested.map(|nested| format!(": {nested}")).unwrap_or_default()
			)
		})
		.collect();
	Some(format!("{{ {} }}", fields.join(", ")))
}

fn describe_union_fields(schema: &JsonValue, root: &JsonValue) -> Option<String> {
	let resolved = follow_ref(schema, root);
	let object = resolved.as_object()?;
	let variants = object.get("anyOf").or_else(|| object.get("oneOf"))?.as_array()?;
	if variants.is_empty() {
		return None;
	}
	let described: Vec<Option<String>> = variants
		.iter()
		.map(|variant| describe_fields(variant, root, 0))
		.collect();
	described
		.into_iter()
		.collect::<Option<Vec<_>>>()
		.map(|parts| parts.join(" | "))
}

/// The subschema the local `$ref` chain of `schema` names in `root`.
fn follow_ref(schema: &JsonValue, root: &JsonValue) -> JsonValue {
	let mut seen: HashSet<String> = HashSet::new();
	let mut current = schema.clone();
	while let Some(reference) = current.get("$ref").and_then(JsonValue::as_str) {
		if seen.contains(reference) {
			break;
		}
		let Some(target) = resolve_schema_ref(reference, root) else {
			break;
		};
		seen.insert(reference.to_owned());
		current = JsonValue::Object(target);
	}
	current
}

/// Convert a JSON Schema to a TypeScript type expression.
pub fn schema_to_type(schema: &CodemodeJsonSchema, max_chars: Option<usize>) -> String {
	let mut context = SchemaContext {
		root: schema.clone(),
		resolving: HashSet::new(),
		expansions: 0,
		tags: true,
	};
	let type_text = to_type(schema, &mut context);
	let Some(max_chars) = max_chars else {
		return type_text;
	};
	if type_text.chars().count() <= max_chars {
		return type_text;
	}
	context = SchemaContext {
		root: schema.clone(),
		resolving: HashSet::new(),
		expansions: 0,
		tags: false,
	};
	let untagged = to_type(schema, &mut context);
	if untagged.chars().count() <= max_chars {
		untagged
	} else {
		"unknown".into()
	}
}

struct SchemaContext {
	root: JsonValue,
	resolving: HashSet<String>,
	expansions: usize,
	tags: bool,
}

/// The subschema a local `$ref` (`#`, `#/$defs/Item`) names in `root`; `None` for remote or dangling references.
/// The reference returns the target object itself; this port returns a copy (schemas are immutable here).
pub fn resolve_schema_ref(reference: &str, root: &JsonValue) -> Option<Map<String, JsonValue>> {
	if reference != "#" && !reference.starts_with("#/") {
		return None;
	}
	let mut current = root;
	for segment in reference
		.get(2..)
		.unwrap_or("")
		.split('/')
		.filter(|part| !part.is_empty())
	{
		let decoded = percent_decode(segment)?;
		let key = decoded.replace("~1", "/").replace("~0", "~");
		let object = current.as_object()?;
		current = object.get(&key)?;
	}
	match current {
		JsonValue::Bool(_) => None,
		JsonValue::Object(object) => Some(object.clone()),
		_ => None,
	}
}

fn percent_decode(segment: &str) -> Option<String> {
	let bytes = segment.as_bytes();
	let mut out: Vec<u8> = Vec::with_capacity(bytes.len());
	let mut index = 0;
	while index < bytes.len() {
		if bytes[index] == b'%' {
			let hex = std::str::from_utf8(bytes.get(index + 1..index + 3)?).ok()?;
			out.push(u8::from_str_radix(hex, 16).ok()?);
			index += 3;
		} else {
			out.push(bytes[index]);
			index += 1;
		}
	}
	String::from_utf8(out).ok()
}

fn union(types: Vec<String>) -> String {
	let unique: Vec<String> = types.into_iter().collect::<BTreeSet<_>>().into_iter().collect();
	if unique.iter().any(|type_text| type_text == "unknown") {
		return "unknown".into();
	}
	if unique.is_empty() {
		"never".into()
	} else {
		unique.join(" | ")
	}
}

fn to_type(schema: &JsonValue, context: &mut SchemaContext) -> String {
	match schema {
		JsonValue::Bool(true) => "unknown".into(),
		JsonValue::Bool(false) => "never".into(),
		JsonValue::Object(object) => {
			if let Some(reference) = object.get("$ref").and_then(JsonValue::as_str) {
				if context.resolving.contains(reference) || context.expansions >= MAX_REF_EXPANSIONS {
					return "unknown".into();
				}
				let Some(target) = resolve_schema_ref(reference, &context.root) else {
					return "unknown".into();
				};
				context.expansions += 1;
				context.resolving.insert(reference.to_owned());
				let result = to_type(&JsonValue::Object(target), context);
				context.resolving.remove(reference);
				return result;
			}
			if let Some(value) = object.get("const") {
				return json_text(value);
			}
			if let Some(JsonValue::Array(values)) = object.get("enum") {
				return union(values.iter().map(json_text).collect());
			}
			let variants = object
				.get("anyOf")
				.and_then(JsonValue::as_array)
				.or_else(|| object.get("oneOf").and_then(JsonValue::as_array));
			if let Some(variants) = variants {
				return union(variants.iter().map(|variant| to_type(variant, context)).collect());
			}
			if let Some(JsonValue::Array(parts)) = object.get("allOf") {
				let rendered: Vec<String> = parts
					.iter()
					.map(|part| to_type(part, context))
					.filter(|part| part != "unknown")
					.collect();
				if rendered.is_empty() {
					return "unknown".into();
				}
				return rendered
					.into_iter()
					.map(|part| {
						if part.contains(" | ") {
							format!("({part})")
						} else {
							part
						}
					})
					.collect::<Vec<_>>()
					.join(" & ");
			}
			if let Some(JsonValue::Array(types)) = object.get("type") {
				return union(
					types
						.iter()
						.map(|entry| {
							let mut copy = object.clone();
							copy.insert("type".into(), entry.clone());
							to_type(&JsonValue::Object(copy), context)
						})
						.collect(),
				);
			}
			match object.get("type").and_then(JsonValue::as_str) {
				Some("string") => "string".into(),
				Some("number" | "integer") => "number".into(),
				Some("boolean") => "boolean".into(),
				Some("null") => "null".into(),
				Some("array") => array_type(object, context),
				Some("object") => object_type(object, context),
				Some(_) => "unknown".into(),
				None => {
					if object.contains_key("properties")
						|| object.contains_key("additionalProperties")
						|| object.contains_key("required")
					{
						return object_type(object, context);
					}
					if object.contains_key("items") || object.contains_key("prefixItems") {
						return array_type(object, context);
					}
					"unknown".into()
				}
			}
		}
		_ => "unknown".into(),
	}
}

fn array_type(schema: &Map<String, JsonValue>, context: &mut SchemaContext) -> String {
	if let Some(items) = schema.get("items")
		&& !items.is_array()
	{
		return format!("Array<{}>", to_type(items, context));
	}
	let tuple: &[JsonValue] = match schema.get("prefixItems").and_then(JsonValue::as_array) {
		Some(items) => items,
		None => match schema.get("items").and_then(JsonValue::as_array) {
			Some(items) => items,
			None => &[],
		},
	};
	if !tuple.is_empty() {
		return format!(
			"[{}]",
			tuple
				.iter()
				.map(|item| to_type(item, context))
				.collect::<Vec<_>>()
				.join(", ")
		);
	}
	"unknown[]".into()
}

fn description_of(property: &JsonValue) -> String {
	property
		.get("description")
		.and_then(JsonValue::as_str)
		.map(str::trim)
		.unwrap_or("")
		.to_owned()
}

fn constraint_tags(schema: &JsonValue) -> String {
	let Some(property) = schema.as_object() else {
		return String::new();
	};
	let variants = property
		.get("anyOf")
		.and_then(JsonValue::as_array)
		.or_else(|| property.get("oneOf").and_then(JsonValue::as_array));
	let non_null: Vec<&JsonValue> = match variants {
		Some(variants) => variants
			.iter()
			.filter(|variant| variant.get("type").and_then(JsonValue::as_str) != Some("null"))
			.collect(),
		None => Vec::new(),
	};
	let branch = if non_null.len() == 1 {
		Some(non_null[0].clone())
	} else {
		None
	};
	let branches: Vec<Map<String, JsonValue>> = match branch {
		Some(branch) if branch.is_object() => vec![property.clone(), branch.as_object().cloned().unwrap_or_default()],
		_ => vec![property.clone()],
	};
	let schemas: Vec<Map<String, JsonValue>> = branches
		.into_iter()
		.map(|mut schema| {
			if schema.get("exclusiveMinimum") == Some(&JsonValue::Bool(true))
				&& let Some(minimum) = schema.get("minimum").cloned()
			{
				schema.insert("minimum".into(), JsonValue::Null);
				schema.insert("exclusiveMinimum".into(), minimum);
			}
			if schema.get("exclusiveMaximum") == Some(&JsonValue::Bool(true))
				&& let Some(maximum) = schema.get("maximum").cloned()
			{
				schema.insert("maximum".into(), JsonValue::Null);
				schema.insert("exclusiveMaximum".into(), maximum);
			}
			schema
		})
		.collect();
	let is_integer = |value: Option<&JsonValue>| match value {
		Some(JsonValue::String(name)) => name == "integer",
		Some(JsonValue::Array(types)) => types.iter().any(|value| value.as_str() == Some("integer")),
		_ => false,
	};
	let mut tags: Vec<String> = Vec::new();
	if schemas.iter().any(|schema| is_integer(schema.get("type"))) {
		tags.push("@integer".into());
	}
	for keyword in TAG_KEYWORDS {
		let values: Vec<Option<&JsonValue>> = schemas.iter().map(|schema| schema.get(*keyword)).collect();
		if LOWER_BOUNDS.contains(keyword) || UPPER_BOUNDS.contains(keyword) {
			let numbers: Vec<f64> = values.iter().flatten().filter_map(|value| value.as_f64()).collect();
			if numbers.is_empty() {
				continue;
			}
			let value = if LOWER_BOUNDS.contains(keyword) {
				numbers.iter().copied().fold(f64::NEG_INFINITY, f64::max)
			} else {
				numbers.iter().copied().fold(f64::INFINITY, f64::min)
			};
			tags.push(format!(
				"@{keyword} {}",
				crate::runtime::execution::js_number_text(value)
			));
			continue;
		}
		let mut seen: HashSet<String> = HashSet::new();
		for value in values.iter().flatten() {
			if value.is_number() || value.is_string() {
				let text = match value {
					JsonValue::String(text) => text.clone(),
					other => json_text(other),
				};
				if seen.insert(text.clone()) {
					tags.push(format!("@{keyword} {text}"));
				}
			}
		}
	}
	if schemas
		.iter()
		.any(|schema| schema.get("uniqueItems") == Some(&JsonValue::Bool(true)))
	{
		tags.push("@uniqueItems".into());
	}
	if let Some(default) = property.get("default")
		&& !default.is_null()
	{
		tags.push(format!("@default {}", json_text(default)));
	}
	if property.get("deprecated") == Some(&JsonValue::Bool(true)) {
		tags.push("@deprecated".into());
	}
	tags.into_iter()
		.filter(|tag| tag.chars().count() <= MAX_TAG_CHARS)
		.map(|tag| escape_line_terminators(&tag))
		.collect::<Vec<_>>()
		.join(" ")
}

fn object_type(schema: &Map<String, JsonValue>, context: &mut SchemaContext) -> String {
	let properties = schema
		.get("properties")
		.and_then(JsonValue::as_object)
		.cloned()
		.unwrap_or_default();
	let required: HashSet<String> = schema
		.get("required")
		.and_then(JsonValue::as_array)
		.map(|list| list.iter().filter_map(JsonValue::as_str).map(str::to_owned).collect())
		.unwrap_or_default();
	let mut names: Vec<String> = properties.keys().cloned().collect();
	names.sort();
	let mut members: Vec<String> = names
		.iter()
		.map(|name| {
			let optional = if required.contains(name) { "" } else { "?" };
			let key = if is_identifier(name) {
				name.clone()
			} else {
				json_text(&JsonValue::String(name.clone()))
			};
			format!(
				"{key}{optional}: {};",
				to_type(properties.get(name).unwrap_or(&JsonValue::Null), context)
			)
		})
		.collect();
	match schema.get("additionalProperties") {
		Some(JsonValue::Bool(false)) => {}
		Some(JsonValue::Bool(true)) => members.push("[key: string]: unknown;".into()),
		Some(additional) => members.push(format!("[key: string]: {};", to_type(additional, context))),
		None => {
			if names.is_empty() {
				members.push("[key: string]: unknown;".into());
			}
		}
	}
	if members.is_empty() {
		return "{}".into();
	}
	let comments: Vec<Vec<String>> = names
		.iter()
		.map(|name| {
			let property = properties.get(name).unwrap_or(&JsonValue::Null);
			let mut lines: Vec<String> = description_of(property)
				.split(['\r', '\n', '\u{2028}', '\u{2029}'])
				.map(|line| line.trim().to_owned())
				.filter(|line| !line.is_empty())
				.collect();
			if context.tags {
				let tags = constraint_tags(property);
				if !tags.is_empty() {
					lines.push(tags);
				}
			}
			lines
		})
		.collect();
	if !comments.iter().any(|comment| !comment.is_empty()) {
		return format!("{{ {} }}", members.join(" "));
	}
	let mut lines: Vec<String> = vec!["{".into()];
	for (index, comment) in comments.iter().enumerate() {
		for line in comment {
			lines.push(format!("{INDENT}// {line}"));
		}
		lines.push(format!("{INDENT}{}", members[index]));
	}
	for member in &members[names.len()..] {
		lines.push(format!("{INDENT}{member}"));
	}
	lines.push("}".into());
	lines.join("\n")
}
