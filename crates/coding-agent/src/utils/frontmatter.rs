//! Port of `packages/coding-agent/src/utils/frontmatter.ts`.
//!
//! The reference parses frontmatter with the full `yaml` package. This port
//! implements the flat mapping used by skills and prompt templates: scalar
//! values (plain, single- or double-quoted), booleans, and `|`/`>` block
//! scalars. Nested maps and sequences are not interpreted.

use std::collections::BTreeMap;

use crate::utils::text::strip_bom;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FrontmatterValue {
	Str(String),
	Bool(bool),
}

impl FrontmatterValue {
	pub fn as_str(&self) -> Option<&str> {
		match self {
			FrontmatterValue::Str(value) => Some(value),
			FrontmatterValue::Bool(_) => None,
		}
	}

	pub fn as_bool(&self) -> Option<bool> {
		match self {
			FrontmatterValue::Bool(value) => Some(*value),
			FrontmatterValue::Str(_) => None,
		}
	}
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ParsedFrontmatter {
	pub frontmatter: BTreeMap<String, FrontmatterValue>,
	pub body: String,
}

fn normalize_newlines(value: &str) -> String {
	value.replace("\r\n", "\n").replace('\r', "\n")
}

fn extract_frontmatter(content: &str) -> (Option<String>, String) {
	let normalized = normalize_newlines(strip_bom(content));
	if !normalized.starts_with("---") {
		return (None, normalized);
	}
	let Some(end_index) = normalized[3..].find("\n---").map(|index| index + 3) else {
		return (None, normalized);
	};
	let yaml = normalized[4.min(normalized.len())..end_index].to_string();
	let body = normalized[end_index + 4..].trim().to_string();
	(Some(yaml), body)
}

fn unquote(value: &str) -> String {
	let trimmed = value.trim();
	if trimmed.len() >= 2 && trimmed.starts_with('"') && trimmed.ends_with('"') {
		let inner = &trimmed[1..trimmed.len() - 1];
		let mut out = String::with_capacity(inner.len());
		let mut chars = inner.chars();
		while let Some(ch) = chars.next() {
			if ch == '\\' {
				match chars.next() {
					Some('n') => out.push('\n'),
					Some('t') => out.push('\t'),
					Some('"') => out.push('"'),
					Some('\\') => out.push('\\'),
					Some(other) => {
						out.push('\\');
						out.push(other);
					}
					None => out.push('\\'),
				}
			} else {
				out.push(ch);
			}
		}
		return out;
	}
	if trimmed.len() >= 2 && trimmed.starts_with('\'') && trimmed.ends_with('\'') {
		return trimmed[1..trimmed.len() - 1].replace("''", "'");
	}
	trimmed.to_string()
}

fn scalar(value: &str) -> FrontmatterValue {
	let trimmed = value.trim();
	match trimmed {
		"true" => FrontmatterValue::Bool(true),
		"false" => FrontmatterValue::Bool(false),
		_ => FrontmatterValue::Str(unquote(trimmed)),
	}
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FrontmatterError {
	message: String,
}

impl std::fmt::Display for FrontmatterError {
	fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
		formatter.write_str(&self.message)
	}
}

impl std::error::Error for FrontmatterError {}

fn parse_error(detail: &str, line: usize, column: usize) -> FrontmatterError {
	FrontmatterError {
		message: format!("{detail} at line {line}, column {column}"),
	}
}

fn value_column(line: &str, value: &str) -> usize {
	let index = line.find(value).unwrap_or(0);
	line[..index].chars().count() + 1
}

fn parse_yaml(yaml: &str) -> Result<BTreeMap<String, FrontmatterValue>, FrontmatterError> {
	let lines: Vec<&str> = yaml.lines().collect();
	let mut map = BTreeMap::new();
	let mut index = 0;
	while index < lines.len() {
		let line = lines[index];
		let line_number = index + 1;
		let trimmed = line.trim();
		index += 1;
		if trimmed.is_empty() || trimmed.starts_with('#') || line.starts_with([' ', '\t']) {
			continue;
		}
		let Some((key, rest)) = line.split_once(':') else {
			continue;
		};
		let key = key.trim().to_string();
		let rest = rest.trim();
		if rest == "|" || rest == ">" || rest == "|-" || rest == ">-" {
			let folded = rest.starts_with('>');
			let mut block: Vec<String> = Vec::new();
			while index < lines.len() {
				let next = lines[index];
				if next.trim().is_empty() {
					block.push(String::new());
					index += 1;
					continue;
				}
				if !next.starts_with([' ', '\t']) {
					break;
				}
				block.push(next.trim_start().to_string());
				index += 1;
			}
			while block.last().is_some_and(|line| line.is_empty()) {
				block.pop();
			}
			let joined = if folded { block.join(" ") } else { block.join("\n") };
			map.insert(key, FrontmatterValue::Str(joined));
			continue;
		}
		if rest.is_empty() {
			continue;
		}
		let column = value_column(line, rest);
		if rest.starts_with('[') && !rest.ends_with(']') {
			return Err(parse_error("Flow sequence must be closed with ]", line_number, column));
		}
		if rest.starts_with('{') && !rest.ends_with('}') {
			return Err(parse_error("Flow mapping must be closed with }", line_number, column));
		}
		let quoted_double = rest.starts_with('"') && (rest.len() < 2 || !rest.ends_with('"') || rest.ends_with("\\\""));
		let quoted_single = rest.starts_with('\'') && (rest.len() < 2 || !rest.ends_with('\''));
		if quoted_double || quoted_single {
			return Err(parse_error("Unterminated quoted scalar", line_number, column));
		}
		if !rest.starts_with(['"', '\'']) && (rest.contains(": ") || rest.ends_with(':')) {
			return Err(parse_error(
				"Nested mappings are not allowed in compact mappings",
				line_number,
				column,
			));
		}
		map.insert(key, scalar(rest));
	}
	Ok(map)
}

/// Parse frontmatter, surfacing YAML errors to callers that report diagnostics.
pub fn parse_frontmatter_result(content: &str) -> Result<ParsedFrontmatter, FrontmatterError> {
	let (yaml, body) = extract_frontmatter(content);
	let Some(yaml) = yaml else {
		return Ok(ParsedFrontmatter {
			frontmatter: BTreeMap::new(),
			body,
		});
	};
	Ok(ParsedFrontmatter {
		frontmatter: parse_yaml(&yaml)?,
		body,
	})
}

pub fn parse_frontmatter(content: &str) -> ParsedFrontmatter {
	match parse_frontmatter_result(content) {
		Ok(parsed) => parsed,
		Err(_) => {
			let (_, body) = extract_frontmatter(content);
			ParsedFrontmatter {
				frontmatter: BTreeMap::new(),
				body,
			}
		}
	}
}

pub fn strip_frontmatter(content: &str) -> String {
	parse_frontmatter(content).body
}

#[cfg(test)]
mod tests {
	use super::*;

	#[test]
	fn parses_scalars_and_body() {
		let content =
			"---\nname: my-skill\ndescription: \"Quoted: value\"\ndisable-model-invocation: true\n---\nBody text\n";
		let parsed = parse_frontmatter(content);
		assert_eq!(
			parsed.frontmatter.get("name"),
			Some(&FrontmatterValue::Str("my-skill".into()))
		);
		assert_eq!(
			parsed.frontmatter.get("description"),
			Some(&FrontmatterValue::Str("Quoted: value".into()))
		);
		assert_eq!(
			parsed.frontmatter.get("disable-model-invocation"),
			Some(&FrontmatterValue::Bool(true))
		);
		assert_eq!(parsed.body, "Body text");
	}

	#[test]
	fn parses_block_scalar_and_bom() {
		let content = "\u{feff}---\ndescription: |\n  line one\n  line two\n---\nbody";
		let parsed = parse_frontmatter(content);
		assert_eq!(
			parsed.frontmatter.get("description"),
			Some(&FrontmatterValue::Str("line one\nline two".into()))
		);
		assert_eq!(parsed.body, "body");
	}

	#[test]
	fn missing_frontmatter_is_body() {
		let parsed = parse_frontmatter("hello");
		assert!(parsed.frontmatter.is_empty());
		assert_eq!(parsed.body, "hello");
	}
}
