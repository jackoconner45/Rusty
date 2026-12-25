//! Port of `packages/coding-agent/src/utils/json.ts`.

/// Strip `//` line comments and trailing commas from JSON, leaving string
/// literals untouched.
///
/// Mirrors `stripJsonComments`. The reference runs two regex passes, each of
/// which skips over `"..."` string literals (respecting `\"` escapes); this is
/// a single scan with the same observable result.
pub fn strip_json_comments(input: &str) -> String {
	let bytes = input.as_bytes();
	let mut out: Vec<u8> = Vec::with_capacity(bytes.len());
	let mut i = 0usize;
	while i < bytes.len() {
		let byte = bytes[i];
		if byte == b'"' {
			// Copy the whole string literal verbatim (byte-for-byte), honoring escapes.
			out.push(b'"');
			i += 1;
			while i < bytes.len() {
				let current = bytes[i];
				out.push(current);
				if current == b'\\' {
					if i + 1 < bytes.len() {
						out.push(bytes[i + 1]);
						i += 2;
						continue;
					}
					i += 1;
					continue;
				}
				if current == b'"' {
					i += 1;
					break;
				}
				i += 1;
			}
			continue;
		}
		if byte == b'/' && i + 1 < bytes.len() && bytes[i + 1] == b'/' {
			while i < bytes.len() && bytes[i] != b'\n' {
				i += 1;
			}
			continue;
		}
		if byte == b',' {
			let mut j = i + 1;
			while j < bytes.len() && (bytes[j] as char).is_ascii_whitespace() {
				j += 1;
			}
			if j < bytes.len() && (bytes[j] == b'}' || bytes[j] == b']') {
				i += 1;
				continue;
			}
		}
		out.push(byte);
		i += 1;
	}
	String::from_utf8(out).unwrap_or_else(|_| input.to_string())
}

#[cfg(test)]
mod tests {
	use super::*;

	#[test]
	fn strips_line_comments() {
		assert_eq!(strip_json_comments("{\n// c\n\"a\":1\n}"), "{\n\n\"a\":1\n}");
	}

	#[test]
	fn leaves_string_literals_untouched() {
		let input = r#"{"url":"http://x","n":1}"#;
		assert_eq!(strip_json_comments(input), input);
	}

	#[test]
	fn strips_trailing_commas() {
		assert_eq!(strip_json_comments("{\"a\":1,}"), "{\"a\":1}");
		assert_eq!(strip_json_comments("[1,2, ]"), "[1,2 ]");
	}

	#[test]
	fn preserves_string_with_commas_and_braces() {
		let input = r#"{"a":"x,}","b":2}"#;
		assert_eq!(strip_json_comments(input), input);
	}
}
