//! Port of `packages/coding-agent/src/utils/text.ts`.

/// Split a leading UTF-8 byte order mark from decoded text.
///
/// Mirrors `splitBom` in the reference; returns `(bom, text)` where `bom` is
/// `"\u{FEFF}"` when present.
pub fn split_bom(content: &str) -> (&str, &str) {
	if let Some(rest) = content.strip_prefix('\u{FEFF}') {
		("\u{FEFF}", rest)
	} else {
		("", content)
	}
}

/// Remove a leading UTF-8 byte order mark from decoded text.
pub fn strip_bom(content: &str) -> &str {
	split_bom(content).1
}

#[cfg(test)]
mod tests {
	use super::*;

	#[test]
	fn split_bom_detects_bom() {
		assert_eq!(split_bom("\u{FEFF}hello"), ("\u{FEFF}", "hello"));
	}

	#[test]
	fn split_bom_without_bom() {
		assert_eq!(split_bom("hello"), ("", "hello"));
	}

	#[test]
	fn strip_bom_removes_only_leading_bom() {
		assert_eq!(strip_bom("\u{FEFF}\u{FEFF}x"), "\u{FEFF}x");
		assert_eq!(strip_bom("x"), "x");
	}
}
