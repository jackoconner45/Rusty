//! `json_pointer` format check, ported from TypeBox 1.3.27 (MIT).

use std::sync::LazyLock;

use fancy_regex::Regex;

const SOURCE: &str = r#"^(?:\/(?:[^~/]|~0|~1)*)*$"#;

static PATTERN: LazyLock<Regex> =
	LazyLock::new(|| crate::shared::compile_ecmascript(SOURCE).expect("valid json_pointer pattern"));

pub fn is_json_pointer(value: &str) -> bool {
	PATTERN.is_match(value).unwrap_or(false)
}
