//! ASCII LDH labels, ported from TypeBox 1.3.27 (MIT) `formats/typebox/idna/label/ascii.ts`.

use std::sync::LazyLock;

use fancy_regex::Regex;

use crate::formats::typebox::idna::pattern::pattern::{
	RE_ASCII_LDH, RE_RULE_HYPHEN_PLACEMENT, RE_RULE_NOT_RESERVED_ACE, is_match,
};

static RE_HYPHEN_PLACEMENT: LazyLock<Regex> =
	LazyLock::new(|| Regex::new(RE_RULE_HYPHEN_PLACEMENT).expect("hyphen placement"));
static RE_NOT_RESERVED_ACE: LazyLock<Regex> =
	LazyLock::new(|| Regex::new(RE_RULE_NOT_RESERVED_ACE).expect("not reserved ace"));
static RE_LDH: LazyLock<Regex> = LazyLock::new(|| Regex::new(RE_ASCII_LDH).expect("ldh"));

/// An ASCII LDH label per RFC 5891 §4.2.3.1.
pub(crate) fn is_ascii_label(value: &str) -> bool {
	is_match(&RE_HYPHEN_PLACEMENT, value) && is_match(&RE_NOT_RESERVED_ACE, value) && is_match(&RE_LDH, value)
}
