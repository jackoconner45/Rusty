//! Port of `packages/codemode/src/source.ts`: JavaScript, optionally preceded by one options line.

use serde_json::Value as JsonValue;

pub const CODEMODE_OPTIONS_PREFIX: &str = "// @options:";

const SUPPORTED_FIELDS: &[&str] = &["max_output_tokens", "timeout_ms"];
const SUPPORTED_FIELDS_TEXT: &str = "`max_output_tokens` and `timeout_ms`";
const MAX_TIMEOUT_MS: f64 = 2_147_483_647.0;

/// Lark grammar for providers with grammar-constrained tool input.
pub const CODEMODE_SOURCE_GRAMMAR: &str = r#"
start: options_source | plain_source
options_source: OPTIONS_LINE NEWLINE SOURCE
plain_source: SOURCE

OPTIONS_LINE: /[ \t]*\/\/ @options:[^\r\n]*/
NEWLINE: /\r?\n/
SOURCE: /[\s\S]+/
"#;

#[derive(Clone, Debug, Default, PartialEq)]
pub struct CodemodeSourceOptions {
	pub max_output_tokens: Option<u64>,
	pub timeout_ms: Option<u64>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct ParsedCodemodeSource {
	/// The script with the options line replaced by an empty line, so line numbers are unchanged.
	pub code: String,
	pub options: CodemodeSourceOptions,
}

#[derive(Clone, Debug, thiserror::Error)]
#[error("{message}")]
pub struct CodemodeSourceError {
	pub message: String,
}

impl CodemodeSourceError {
	fn new(message: impl Into<String>) -> Self {
		Self {
			message: message.into(),
		}
	}
}

fn is_safe_integer(value: &JsonValue) -> Option<u64> {
	match value {
		JsonValue::Number(number) => {
			let value = number.as_f64()?;
			if value.fract() == 0.0 && (0.0..=9_007_199_254_740_991.0).contains(&value) {
				Some(value as u64)
			} else {
				None
			}
		}
		_ => None,
	}
}

fn parse_options(directive: &str) -> Result<CodemodeSourceOptions, CodemodeSourceError> {
	if directive.is_empty() {
		return Err(CodemodeSourceError::new(format!(
			"@options must be a JSON object with supported fields {SUPPORTED_FIELDS_TEXT}"
		)));
	}
	let value: JsonValue = serde_json::from_str(directive).map_err(|error| {
		CodemodeSourceError::new(format!(
			"@options must be valid JSON with supported fields {SUPPORTED_FIELDS_TEXT}: {error}"
		))
	})?;
	let Some(fields) = value.as_object() else {
		return Err(CodemodeSourceError::new(format!(
			"@options must be a JSON object with supported fields {SUPPORTED_FIELDS_TEXT}"
		)));
	};
	for key in fields.keys() {
		if !SUPPORTED_FIELDS.contains(&key.as_str()) {
			return Err(CodemodeSourceError::new(format!(
				"@options only supports {SUPPORTED_FIELDS_TEXT}; got `{key}`"
			)));
		}
	}
	let mut options = CodemodeSourceOptions::default();
	if let Some(value) = fields.get("max_output_tokens") {
		let Some(max_output_tokens) = is_safe_integer(value) else {
			return Err(CodemodeSourceError::new(
				"@options field `max_output_tokens` must be a non-negative safe integer",
			));
		};
		options.max_output_tokens = Some(max_output_tokens);
	}
	if let Some(value) = fields.get("timeout_ms") {
		let Some(timeout_ms) = is_safe_integer(value) else {
			return Err(CodemodeSourceError::new(format!(
				"@options field `timeout_ms` must be a positive integer up to {MAX_TIMEOUT_MS}"
			)));
		};
		if timeout_ms == 0 || timeout_ms as f64 > MAX_TIMEOUT_MS {
			return Err(CodemodeSourceError::new(format!(
				"@options field `timeout_ms` must be a positive integer up to {MAX_TIMEOUT_MS}"
			)));
		}
		options.timeout_ms = Some(timeout_ms);
	}
	Ok(options)
}

/// Split an optional first-line `// @options: {...}` from the script.
pub fn parse_codemode_source(input: &str) -> Result<ParsedCodemodeSource, CodemodeSourceError> {
	if input.trim().is_empty() {
		return Err(CodemodeSourceError::new(
			"Expected JavaScript source text (non-empty). Provide JS only, optionally with a first line `// @options: {\"max_output_tokens\": 1000}`.",
		));
	}
	let lines: Vec<&str> = input.split('\n').collect();
	if let Some(index) = lines
		.iter()
		.enumerate()
		.skip(1)
		.find(|(_, line)| line.trim_start().starts_with(CODEMODE_OPTIONS_PREFIX))
		.map(|(index, _)| index)
	{
		return Err(CodemodeSourceError::new(format!(
			"The {CODEMODE_OPTIONS_PREFIX} line must be the first line of the input; found one on line {}",
			index + 1
		)));
	}
	let first_line = lines[0].trim_end_matches('\r');
	let trimmed = first_line.trim_start();
	if !trimmed.starts_with(CODEMODE_OPTIONS_PREFIX) {
		return Ok(ParsedCodemodeSource {
			code: input.to_owned(),
			options: CodemodeSourceOptions::default(),
		});
	}
	let code = match input.find('\n') {
		Some(newline) => input[newline..].to_owned(),
		None => String::new(),
	};
	if code.trim().is_empty() {
		return Err(CodemodeSourceError::new(
			"The @options line must be followed by JavaScript source on subsequent lines",
		));
	}
	Ok(ParsedCodemodeSource {
		code,
		options: parse_options(trimmed[CODEMODE_OPTIONS_PREFIX.len()..].trim())?,
	})
}
