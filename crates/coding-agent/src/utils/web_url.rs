//! Port of `packages/coding-agent/src/utils/web-url.ts`.

use url::Url;

/// The `http:` or `https:` URL `value` names, normalized, or `None`.
pub fn web_url(value: &str) -> Option<String> {
	let url = Url::parse(value).ok()?;
	match url.scheme() {
		"http" | "https" => Some(url.to_string()),
		_ => None,
	}
}

/// Replace each run of C0 and C1 control characters (ESC, BEL, newlines, ...) with one space.
fn replace_control_characters(value: &str) -> String {
	let mut result = String::with_capacity(value.len());
	let mut in_run = false;
	for ch in value.chars() {
		let code = ch as u32;
		let is_control = code <= 0x1f || (0x7f..=0x9f).contains(&code);
		if is_control {
			if !in_run {
				result.push(' ');
				in_run = true;
			}
		} else {
			result.push(ch);
			in_run = false;
		}
	}
	result
}

/// `value` normalized as a web URL, else with control characters replaced.
pub fn display_url(value: &str) -> String {
	web_url(value).unwrap_or_else(|| replace_control_characters(value))
}

#[cfg(test)]
mod tests {
	use super::*;

	#[test]
	fn accepts_web_urls() {
		assert_eq!(web_url("https://example.com/a"), Some("https://example.com/a".into()));
		assert_eq!(web_url("http://example.com"), Some("http://example.com/".into()));
	}

	#[test]
	fn rejects_other_schemes_and_garbage() {
		assert_eq!(web_url("file:///tmp/x"), None);
		assert_eq!(web_url("not a url"), None);
	}

	#[test]
	fn display_falls_back_to_sanitized_text() {
		assert!(display_url("file:///tmp/x").contains("file"));
	}
}
