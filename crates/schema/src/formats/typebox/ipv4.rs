//! `ipv4` format check, ported from TypeBox 1.3.27 (MIT).

use std::sync::LazyLock;

use fancy_regex::Regex;

const SOURCE: &str = r#"^(?:(?:25[0-5]|2[0-4]\d|1\d\d|[1-9]?\d)\.){3}(?:25[0-5]|2[0-4]\d|1\d\d|[1-9]?\d)$"#;

static PATTERN: LazyLock<Regex> =
	LazyLock::new(|| crate::shared::compile_ecmascript(SOURCE).expect("valid ipv4 pattern"));

pub fn is_ipv4(value: &str) -> bool {
	PATTERN.is_match(value).unwrap_or(false)
}
