//! `iri-reference` format check, ported from TypeBox 1.3.27 (MIT).

use std::sync::LazyLock;

use fancy_regex::Regex;

const INVALID_IRI_CHARS: &str = r#"[\x00-\x20\x7F\\]|%(?![0-9a-fA-F]{2})"#;
const MALFORMED_SCHEME: &str = r#"^[a-zA-Z][a-zA-Z0-9+\-.]*//"#;

static INVALID_CHARS: LazyLock<Regex> = LazyLock::new(|| Regex::new(INVALID_IRI_CHARS).expect("invalid iri chars"));
static MALFORMED: LazyLock<Regex> = LazyLock::new(|| Regex::new(MALFORMED_SCHEME).expect("malformed scheme"));

/// A valid IRI reference (parsed against a base, as `URL.canParse(value, "http://example.com")`).
pub fn is_iri_reference(value: &str) -> bool {
	if INVALID_CHARS.is_match(value).unwrap_or(false) {
		return false;
	}
	if MALFORMED.is_match(value).unwrap_or(false) {
		return false;
	}
	match url::Url::parse("http://example.com") {
		Ok(base) => base.join(value).is_ok(),
		Err(_) => false,
	}
}
