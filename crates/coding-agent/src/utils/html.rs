//! Port of `packages/coding-agent/src/utils/html.ts`.

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DecodedHtmlEntity {
	pub text: String,
	pub length: usize,
}

fn decode_code_point(code_point: f64) -> Option<String> {
	if !code_point.is_finite() || code_point.fract() != 0.0 {
		return None;
	}
	if !(0.0..=1_114_111.0).contains(&code_point) {
		return None;
	}
	let code_point = code_point as u32;
	// Rust strings cannot hold lone UTF-16 surrogates; replacing them matches how JS encodes
	// a lone surrogate to UTF-8 on output.
	if (0xD800..=0xDFFF).contains(&code_point) {
		return Some(String::from("\u{FFFD}"));
	}
	char::from_u32(code_point).map(|ch| ch.to_string())
}

fn parse_int_prefix(value: &str, radix: u32) -> Option<f64> {
	let trimmed = value.trim_start();
	let mut chars = trimmed.chars().peekable();
	let mut sign = 1.0f64;
	if let Some(&ch) = chars.peek() {
		if ch == '+' {
			chars.next();
		} else if ch == '-' {
			sign = -1.0;
			chars.next();
		}
	}
	if radix == 16 && matches!(chars.peek(), Some('0')) && matches!(trimmed.chars().nth(1), Some('x') | Some('X')) {
		chars.next();
		chars.next();
	}
	let mut digits = String::new();
	for ch in chars {
		if ch.is_digit(radix) {
			digits.push(ch);
		} else {
			break;
		}
	}
	if digits.is_empty() {
		return None;
	}
	i64::from_str_radix(&digits, radix)
		.ok()
		.map(|value| value as f64 * sign)
}

/// Decode an HTML entity without its leading `&` and trailing `;`.
pub fn decode_html_entity(entity: &str) -> Option<String> {
	match entity {
		"amp" => return Some("&".to_string()),
		"lt" => return Some("<".to_string()),
		"gt" => return Some(">".to_string()),
		"quot" => return Some("\"".to_string()),
		"apos" => return Some("'".to_string()),
		_ => {}
	}
	if let Some(hex) = entity.strip_prefix("#x").or_else(|| entity.strip_prefix("#X")) {
		return parse_int_prefix(hex, 16).and_then(decode_code_point);
	}
	if let Some(decimal) = entity.strip_prefix('#') {
		return parse_int_prefix(decimal, 10).and_then(decode_code_point);
	}
	None
}

/// Decode the entity starting at `index` (which must point at `&`), returning its text and length.
pub fn decode_html_entity_at(html: &str, index: usize) -> Option<DecodedHtmlEntity> {
	if html.as_bytes().get(index) != Some(&b'&') {
		return None;
	}
	let semicolon_index = html[index + 1..].find(';')? + index + 1;
	if semicolon_index - index > 16 {
		return None;
	}
	let entity = &html[index + 1..semicolon_index];
	let text = decode_html_entity(entity)?;
	Some(DecodedHtmlEntity {
		text,
		length: semicolon_index - index + 1,
	})
}

#[cfg(test)]
mod tests {
	use super::*;

	#[test]
	fn decodes_named_numeric_and_invalid_entities() {
		assert_eq!(decode_html_entity("amp").as_deref(), Some("&"));
		assert_eq!(decode_html_entity("lt").as_deref(), Some("<"));
		assert_eq!(decode_html_entity("gt").as_deref(), Some(">"));
		assert_eq!(decode_html_entity("quot").as_deref(), Some("\""));
		assert_eq!(decode_html_entity("apos").as_deref(), Some("'"));
		assert_eq!(decode_html_entity("#x41").as_deref(), Some("A"));
		assert_eq!(decode_html_entity("#X41").as_deref(), Some("A"));
		assert_eq!(decode_html_entity("#65").as_deref(), Some("A"));
		assert_eq!(decode_html_entity("#x110000"), None);
		assert_eq!(decode_html_entity("#x"), None);
		assert_eq!(decode_html_entity("nope"), None);
	}

	#[test]
	fn decodes_entity_at_index_with_length() {
		assert_eq!(
			decode_html_entity_at("&amp;x", 0),
			Some(DecodedHtmlEntity {
				text: "&".into(),
				length: 5
			})
		);
		assert_eq!(decode_html_entity_at("&no-semicolon", 0), None);
		assert_eq!(decode_html_entity_at("&nope;", 0), None);
		assert_eq!(decode_html_entity_at("abc&amp;", 0), None);
		let long = format!("&{};", "a".repeat(20));
		assert_eq!(decode_html_entity_at(&long, 0), None);
	}
}
