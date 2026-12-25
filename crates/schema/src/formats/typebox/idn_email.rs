//! `idn-email` format check, ported from TypeBox 1.3.27 (MIT).

use std::sync::LazyLock;

use fancy_regex::Regex;
use unicode_normalization::UnicodeNormalization;

const SOURCE: &str = r#"(?iu)^(?:[A-Za-z0-9!#$%&'*+/=?^_`{|}~\u{0080}-\u{10FFFF}-]+(?:\.[A-Za-z0-9!#$%&'*+/=?^_`{|}~\u{0080}-\u{10FFFF}-]+)*|"(?:[^"\\]|\\.)*")@[\p{L}\p{N}](?:[\p{L}\p{N}-]{0,62})(?<!-)(?:\.[\p{L}\p{N}](?:[\p{L}\p{N}-]{0,62})(?<!-))*$"#;

static PATTERN: LazyLock<Regex> =
	LazyLock::new(|| crate::shared::compile_ecmascript(SOURCE).expect("valid idn-email pattern"));

pub fn is_idn_email(value: &str) -> bool {
	let normalized: String = value.nfc().collect();
	PATTERN.is_match(&normalized).unwrap_or(false)
}
