//! Port of `packages/mcp/src/protocol/http-headers.ts`: MCP 2026-07-28 header mirroring.

use base64::Engine;
use regex::Regex;
use serde_json::{Map, Value};
use std::sync::OnceLock;

/// One tool argument mirrored into a header: the `properties` path to it and the header name part.
#[derive(Clone, Debug, PartialEq)]
pub struct ToolHeaderBinding {
	pub path: Vec<String>,
	pub header: String,
}

/// A tool's header bindings, or why its `x-mcp-header` annotations are invalid.
#[derive(Clone, Debug, PartialEq)]
pub enum ToolHeaderBindings {
	Valid(Vec<ToolHeaderBinding>),
	Invalid(String),
}

const HEADER_ANNOTATION: &str = "x-mcp-header";
const MAX_SCHEMA_DEPTH: usize = 64;

fn header_token() -> &'static Regex {
	static TOKEN: OnceLock<Regex> = OnceLock::new();
	TOKEN.get_or_init(|| Regex::new(r"^[!#$%&'*+\-.^_`|~0-9A-Za-z]+$").expect("valid regex"))
}

fn base64_sentinel() -> &'static Regex {
	static SENTINEL: OnceLock<Regex> = OnceLock::new();
	SENTINEL.get_or_init(|| Regex::new(r"(?s)^=\?base64\?.*\?=$").expect("valid regex"))
}

fn is_data_keyword(key: &str) -> bool {
	matches!(key, "const" | "default" | "enum" | "examples")
}

/// A header value for `value`: plain ASCII without surrounding whitespace as is, otherwise Base64 of
/// its UTF-8 in the `=?base64?…?=` form.
pub fn encode_header_value(value: &str) -> String {
	let mut plain = value.trim() == value && !base64_sentinel().is_match(value);
	if plain {
		for character in value.chars() {
			let code = character as u32;
			if !(0x20..=0x7e).contains(&code) {
				plain = false;
				break;
			}
		}
	}
	if plain {
		value.to_owned()
	} else {
		let encoded = base64::engine::general_purpose::STANDARD.encode(value.as_bytes());
		format!("=?base64?{encoded}?=")
	}
}

/// `Mcp-Method`, and `Mcp-Name` for the methods that name a tool, prompt, or resource.
pub fn standard_request_headers(method: &str, params: Option<&Value>) -> Vec<(String, String)> {
	let mut headers = vec![("Mcp-Method".to_owned(), method.to_owned())];
	let params = params.and_then(Value::as_object);
	let name = match method {
		"resources/read" => params.and_then(|object| object.get("uri")),
		"tools/call" | "prompts/get" => params.and_then(|object| object.get("name")),
		_ => None,
	};
	if let Some(name) = name.and_then(Value::as_str) {
		headers.push(("Mcp-Name".to_owned(), encode_header_value(name)));
	}
	headers
}

struct Collector {
	bindings: Vec<ToolHeaderBinding>,
	seen: Vec<String>,
	problem: Option<String>,
}

impl Collector {
	fn visit(&mut self, schema: &Value, path: Option<&[String]>, depth: usize) {
		if self.problem.is_some() || depth > MAX_SCHEMA_DEPTH {
			return;
		}
		if let Some(items) = schema.as_array() {
			for item in items {
				self.visit(item, None, depth + 1);
			}
			return;
		}
		let Some(object) = schema.as_object() else {
			return;
		};
		if object.contains_key(HEADER_ANNOTATION) {
			let Some(path) = path else {
				self.problem = Some(format!("{HEADER_ANNOTATION} outside of nested properties"));
				return;
			};
			match read_annotation(object, &self.seen) {
				Ok(header) => {
					self.seen.push(header.to_lowercase());
					self.bindings.push(ToolHeaderBinding {
						path: path.to_vec(),
						header,
					});
				}
				Err(reason) => {
					self.problem = Some(reason);
					return;
				}
			}
		}
		for (key, value) in object {
			if key == "properties" && path.is_some() && value.is_object() {
				for (name, property) in value.as_object().expect("checked") {
					let mut child = path.expect("checked").to_vec();
					child.push(name.clone());
					self.visit(property, Some(&child), depth + 1);
				}
			} else if key != HEADER_ANNOTATION && !is_data_keyword(key) {
				self.visit(value, None, depth + 1);
			}
		}
	}
}

/// The arguments a tool mirrors into headers (wire input).
pub fn tool_header_bindings(input_schema: &Value) -> ToolHeaderBindings {
	let mut collector = Collector {
		bindings: Vec::new(),
		seen: Vec::new(),
		problem: None,
	};
	let object = input_schema.as_object();
	if let Some(properties) = object
		.and_then(|object| object.get("properties"))
		.and_then(Value::as_object)
	{
		for (name, property) in properties {
			collector.visit(property, Some(std::slice::from_ref(name)), 1);
		}
	}
	if let Some(object) = object {
		for (key, value) in object {
			if key == HEADER_ANNOTATION {
				if collector.problem.is_none() {
					collector.problem = Some(format!("{HEADER_ANNOTATION} on the schema root"));
				}
			} else if key != "properties" && !is_data_keyword(key) {
				collector.visit(value, None, 1);
			}
		}
	}
	match collector.problem {
		Some(reason) => ToolHeaderBindings::Invalid(reason),
		None => ToolHeaderBindings::Valid(collector.bindings),
	}
}

fn read_annotation(object: &Map<String, Value>, seen: &[String]) -> Result<String, String> {
	let header = object.get(HEADER_ANNOTATION).and_then(Value::as_str).unwrap_or("");
	if header.is_empty() {
		return Err(format!("{HEADER_ANNOTATION} must be a non-empty string"));
	}
	if !header_token().is_match(header) {
		return Err(format!("{HEADER_ANNOTATION} \"{header}\" is not a valid header name"));
	}
	if seen.iter().any(|seen| seen == &header.to_lowercase()) {
		return Err(format!("{HEADER_ANNOTATION} \"{header}\" is not unique"));
	}
	let types: Vec<&str> = match object.get("type") {
		Some(Value::Array(items)) => items
			.iter()
			.filter_map(Value::as_str)
			.filter(|value| *value != "null")
			.collect(),
		Some(Value::String(value)) => vec![value.as_str()],
		_ => Vec::new(),
	};
	if types.len() != 1 || !matches!(types[0], "string" | "integer" | "boolean") {
		return Err(format!(
			"{HEADER_ANNOTATION} \"{header}\" must be on a string, integer, or boolean property"
		));
	}
	Ok(header.to_owned())
}

/// `Mcp-Param-*` headers for a tool call. Absent, null, or non-primitive arguments get no header.
pub fn tool_param_headers(bindings: &[ToolHeaderBinding], args: Option<&Map<String, Value>>) -> Vec<(String, String)> {
	let mut headers = Vec::new();
	for binding in bindings {
		if let Some(value) = args.and_then(|args| resolve_arg(args, &binding.path)) {
			if let Some(encoded) = param_header_value(value) {
				headers.push((format!("Mcp-Param-{}", binding.header), encoded));
			}
		}
	}
	headers
}

fn resolve_arg<'a>(args: &'a Map<String, Value>, path: &[String]) -> Option<&'a Value> {
	let mut node: Option<&Value> = None;
	for (index, key) in path.iter().enumerate() {
		node = if index == 0 {
			args.get(key)
		} else {
			node.and_then(Value::as_object).and_then(|object| object.get(key))
		};
		node?;
	}
	node
}

fn param_header_value(value: &Value) -> Option<String> {
	match value {
		Value::String(text) => Some(encode_header_value(text)),
		Value::Bool(flag) => Some(flag.to_string()),
		Value::Number(number) => match number.as_i64() {
			Some(integer) => Some(integer.to_string()),
			None => match number.as_u64() {
				Some(integer) => Some(integer.to_string()),
				None => number
					.as_f64()
					.filter(|float| float.fract() == 0.0 && float.is_finite())
					.map(|float| format!("{float:.0}")),
			},
		},
		_ => None,
	}
}
