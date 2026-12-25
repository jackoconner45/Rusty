//! `json_pointer_uri_fragment` format check, ported from TypeBox 1.3.27 (MIT).

use std::sync::LazyLock;

use fancy_regex::Regex;

const SOURCE: &str = r#"(?i)^#(?:\/(?:[a-z0-9_\-.!$&'()*+,;:=@]|%[0-9a-f]{2}|~0|~1)*)*$"#;

static PATTERN: LazyLock<Regex> =
	LazyLock::new(|| crate::shared::compile_ecmascript(SOURCE).expect("valid json_pointer_uri_fragment pattern"));

pub fn is_json_pointer_uri_fragment(value: &str) -> bool {
	PATTERN.is_match(value).unwrap_or(false)
}
