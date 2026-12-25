//! Port of `packages/ai/src/utils/json-parse.ts`.
//!
//! The reference delegates partial parsing to the `partial-json` package. Rusty uses its own
//! incremental parser (`streaming_json::StreamingJsonParser`) which follows the same rules and
//! documents the few observable differences; `parse_streaming_json` reads a snapshot of it.

use serde_json::Value;

use crate::types::{JsonObject, ToolCall};
use crate::utils::streaming_json::StreamingJsonParser;

fn is_valid_escape(char: char) -> bool {
	matches!(char, '"' | '\\' | '/' | 'b' | 'f' | 'n' | 'r' | 't')
}

fn escape_control_character(char: char) -> String {
	match char {
		'\u{0008}' => String::from("\\b"),
		'\u{000c}' => String::from("\\f"),
		'\n' => String::from("\\n"),
		'\r' => String::from("\\r"),
		'\t' => String::from("\\t"),
		other => format!("\\u{:04x}", other as u32),
	}
}

/// Repair malformed JSON string literals by escaping raw control characters and doubling
/// backslashes before invalid escape characters.
pub fn repair_json(json: &str) -> String {
	let chars: Vec<char> = json.chars().collect();
	let mut repaired = String::with_capacity(json.len());
	let mut in_string = false;
	let mut index = 0;
	while index < chars.len() {
		let char = chars[index];
		if !in_string {
			repaired.push(char);
			if char == '"' {
				in_string = true;
			}
			index += 1;
			continue;
		}
		if char == '"' {
			repaired.push(char);
			in_string = false;
			index += 1;
			continue;
		}
		if char == '\\' {
			let Some(next) = chars.get(index + 1).copied() else {
				repaired.push_str("\\\\");
				index += 1;
				continue;
			};
			if next == 'u' {
				let digits: String = chars.iter().skip(index + 2).take(4).collect();
				if digits.len() == 4 && digits.chars().all(|digit| digit.is_ascii_hexdigit()) {
					repaired.push_str("\\u");
					repaired.push_str(&digits);
					index += 6;
					continue;
				}
			}
			if is_valid_escape(next) {
				repaired.push('\\');
				repaired.push(next);
				index += 2;
				continue;
			}
			repaired.push_str("\\\\");
			index += 1;
			continue;
		}
		if (char as u32) <= 0x1f {
			repaired.push_str(&escape_control_character(char));
		} else {
			repaired.push(char);
		}
		index += 1;
	}
	repaired
}

pub fn parse_json_with_repair(json: &str) -> Result<Value, serde_json::Error> {
	match serde_json::from_str::<Value>(json) {
		Ok(value) => Ok(value),
		Err(error) => {
			let repaired = repair_json(json);
			if repaired != json {
				return serde_json::from_str(&repaired);
			}
			Err(error)
		}
	}
}

/// Parse the complete arguments text of a finished tool call.
pub fn parse_tool_call_arguments(json: Option<&str>) -> (JsonObject, Option<String>) {
	let Some(json) = json.filter(|value| !value.trim().is_empty()) else {
		return (JsonObject::new(), None);
	};
	match parse_json_with_repair(json) {
		Ok(Value::Object(map)) => (map, None),
		Ok(_) => (
			JsonObject::new(),
			Some(format!(
				"Tool arguments must be a JSON object\n\nReceived arguments:\n{json}"
			)),
		),
		Err(error) => (
			JsonObject::new(),
			Some(format!("{error}\n\nReceived arguments:\n{json}")),
		),
	}
}

/// Attempt to parse potentially incomplete JSON during streaming; always returns an object.
pub fn parse_streaming_json(partial_json: Option<&str>) -> JsonObject {
	let Some(partial_json) = partial_json.filter(|value| !value.trim().is_empty()) else {
		return JsonObject::new();
	};
	if let Ok(value) = parse_json_with_repair(partial_json) {
		return match value {
			Value::Object(map) => map,
			_ => JsonObject::new(),
		};
	}
	let mut parser = StreamingJsonParser::default();
	parser.append(partial_json);
	match parser.snapshot() {
		Some(Value::Object(map)) => map,
		_ => JsonObject::new(),
	}
}

/// Helper used by `parse_tool_call_arguments` callers that expect a `ToolCall` fragment.
pub fn tool_call_arguments_result(json: Option<&str>) -> ToolCall {
	let (arguments, arguments_error) = parse_tool_call_arguments(json);
	ToolCall {
		arguments,
		arguments_error,
		..ToolCall::default()
	}
}
