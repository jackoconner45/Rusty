//! `uri_template` format check, ported from TypeBox 1.3.27 (MIT).

use std::sync::LazyLock;

use fancy_regex::Regex;

const SOURCE: &str = r#"(?i)^(?:(?:[^\x00-\x20"<>%\\^`{|}\x7f]|%[0-9a-f]{2})|\{[+#./;?&=,!@|]?(?:[a-z0-9_]|%[0-9a-f]{2})+(?:\.(?:[a-z0-9_]|%[0-9a-f]{2})+)*(?::[1-9]\d{0,3}|\*)?(?:,(?:[a-z0-9_]|%[0-9a-f]{2})+(?:\.(?:[a-z0-9_]|%[0-9a-f]{2})+)*(?::[1-9]\d{0,3}|\*)?)*\})*$"#;

static PATTERN: LazyLock<Regex> =
	LazyLock::new(|| crate::shared::compile_ecmascript(SOURCE).expect("valid uri_template pattern"));

pub fn is_uri_template(value: &str) -> bool {
	PATTERN.is_match(value).unwrap_or(false)
}
