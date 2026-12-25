//! Puny labels, ported from TypeBox 1.3.27 (MIT) `formats/typebox/idna/label/puny.ts`.

use std::sync::LazyLock;

use fancy_regex::Regex;

use super::unicode::is_unicode_label;
use crate::formats::typebox::idna::format::puny::{decode, is_ace_prefixed};
use crate::formats::typebox::idna::pattern::pattern::{RE_NON_ASCII, is_match};

static RE_NON_ASCII_RE: LazyLock<Regex> = LazyLock::new(|| Regex::new(RE_NON_ASCII).expect("non ascii"));

/// An A-label: `xn--` plus a punycode payload that decodes to a valid U-label.
pub(crate) fn is_puny_label(value: &str) -> bool {
	if !is_ace_prefixed(value) {
		return false;
	}
	let body = value.get(4..).unwrap_or("").to_lowercase();
	if body.find('-') == Some(0) {
		return false;
	}
	let Some(decoded) = decode(&body) else {
		return false;
	};
	if !is_match(&RE_NON_ASCII_RE, &decoded) {
		return false;
	}
	is_unicode_label(&decoded)
}
