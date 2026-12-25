//! Port of `packages/coding-agent/src/utils/ansi.ts` (ansi-regex/strip-ansi subset).

use std::sync::OnceLock;

use regex::Regex;

/// Longest unfinished sequence held back while streaming.
const MAX_PENDING_ANSI_LENGTH: usize = 256;

fn ansi_regex() -> &'static Regex {
	static RE: OnceLock<Regex> = OnceLock::new();
	RE.get_or_init(|| {
		Regex::new(
			r"(?:\x1b\][\s\S]*?(?:\x07|\x1b\\|\x{9c}))|(?:(?:\x1b\[|\x9b)[<=>]|[\x1b\x9b][\[\]()#;?]*)(?:\d{1,4}(?:[;:]\d{0,4})*)?[\dA-PR-TZcf-nq-uy=><~]",
		)
		.expect("ANSI regex compiles")
	})
}

fn csi_start_only_unfinished(tail: &str) -> bool {
	let mut chars = tail.chars().peekable();
	let Some(first) = chars.next() else {
		return false;
	};
	let introduced = (first == '\u{1b}' && chars.peek() == Some(&'[')) || first == '\u{9b}';
	if !introduced {
		return false;
	}
	if first == '\u{1b}' {
		chars.next();
	}
	if matches!(chars.peek(), Some('<' | '=' | '>')) {
		chars.next();
	} else {
		while matches!(chars.peek(), Some('[' | ']' | '(' | ')' | '#' | ';' | '?')) {
			chars.next();
		}
	}
	if chars.peek().is_none() {
		return true;
	}
	let mut digits = 0;
	while chars.peek().is_some_and(|ch| ch.is_ascii_digit()) && digits < 4 {
		chars.next();
		digits += 1;
	}
	if digits == 0 {
		return false;
	}
	loop {
		if chars.peek().is_none() {
			return true;
		}
		if !matches!(chars.peek(), Some(';' | ':')) {
			return false;
		}
		chars.next();
		let mut digits = 0;
		while chars.peek().is_some_and(|ch| ch.is_ascii_digit()) && digits < 4 {
			chars.next();
			digits += 1;
		}
	}
}

fn osc_start_only_unfinished(tail: &str) -> bool {
	let rest = tail.strip_prefix("\u{1b}]").unwrap_or("");
	let mut chars = rest.chars().peekable();
	while let Some(ch) = chars.next() {
		match ch {
			'\u{7}' | '\u{9c}' => return false,
			'\u{1b}' if chars.peek() == Some(&'\\') => return false,
			'\u{1b}' => {}
			_ => {}
		}
	}
	true
}

/// True when `text` ends inside an ANSI escape sequence (no final byte yet).
fn has_unfinished_suffix(text: &str) -> Option<usize> {
	let mut window_start = text.len().saturating_sub(MAX_PENDING_ANSI_LENGTH);
	while window_start < text.len() && !text.is_char_boundary(window_start) {
		window_start += 1;
	}
	for (offset, ch) in text[window_start..].char_indices() {
		let index = window_start + offset;
		if ch == '\u{1b}' {
			if text[index..].starts_with("\u{1b}]") && osc_start_only_unfinished(&text[index..]) {
				return Some(index);
			}
			if csi_start_only_unfinished(&text[index..]) {
				return Some(index);
			}
		} else if ch == '\u{9b}' && csi_start_only_unfinished(&text[index..]) {
			return Some(index);
		}
	}
	None
}

/// Split streamed text into a part that is safe to strip now and a trailing
/// unfinished escape sequence to prepend to the next chunk.
pub fn split_incomplete_ansi_suffix(value: &str) -> (String, String) {
	if !value.contains('\u{1b}') && !value.contains('\u{9b}') {
		return (value.to_string(), String::new());
	}
	match has_unfinished_suffix(value) {
		Some(index) => (value[..index].to_string(), value[index..].to_string()),
		None => (value.to_string(), String::new()),
	}
}

pub fn strip_ansi(value: &str) -> String {
	if !value.contains('\u{1b}') && !value.contains('\u{9b}') {
		return value.to_string();
	}
	ansi_regex().replace_all(value, "").into_owned()
}

#[cfg(test)]
mod tests {
	use super::*;

	#[test]
	fn strips_csi_and_osc() {
		assert_eq!(strip_ansi("\u{1b}[31mred\u{1b}[0m"), "red");
		assert_eq!(strip_ansi("\u{1b}]0;title\u{7}text"), "text");
		assert_eq!(strip_ansi("plain"), "plain");
	}

	#[test]
	fn holds_unfinished_suffix() {
		let (complete, pending) = split_incomplete_ansi_suffix("hello\u{1b}[3");
		assert_eq!(complete, "hello");
		assert_eq!(pending, "\u{1b}[3");
		let (complete, pending) = split_incomplete_ansi_suffix("hi\u{1b}[31m");
		assert_eq!(complete, "hi\u{1b}[31m");
		assert_eq!(pending, "");
	}

	#[test]
	fn strips_c1_and_holds_only_unfinished_sequences() {
		assert_eq!(strip_ansi("\u{9b}[31mred\u{9b}[0m"), "red");
		assert_eq!(strip_ansi("\u{1b}]0;a\u{1b}b\u{7}c"), "c");
		let (complete, pending) = split_incomplete_ansi_suffix("hi\u{9b}[31m");
		assert_eq!(complete, "hi\u{9b}[31m");
		assert_eq!(pending, "");
		let (complete, pending) = split_incomplete_ansi_suffix("hi\u{1b}]0;title\u{1b}");
		assert_eq!(complete, "hi");
		assert_eq!(pending, "\u{1b}]0;title\u{1b}");
		let (complete, pending) = split_incomplete_ansi_suffix("hi\u{1b}[12;");
		assert_eq!(complete, "hi");
		assert_eq!(pending, "\u{1b}[12;");
		let (complete, pending) = split_incomplete_ansi_suffix("hi\u{1b}[12345");
		assert_eq!(complete, "hi\u{1b}[12345");
		assert_eq!(pending, "");
	}
}
