//! Bidi validation (RFC 5893), ported from TypeBox 1.3.27 (MIT) `formats/typebox/idna/format/bidi.ts`.

use std::sync::LazyLock;

use fancy_regex::Regex;

use super::puny::{decode, is_ace_prefixed};
use crate::formats::typebox::idna::pattern::pattern::{
	RE_ARABIC_INDIC_DIGIT, RE_ASCII_DIGIT, RE_EXT_ARABIC_INDIC_DIGIT, RE_LETTER as RE_LETTER_SOURCE, RE_MARK_NONSPACING, RE_SCRIPT_ARABIC_LETTER, RE_SCRIPT_HEBREW, is_match,
};

static RE_EUROPEAN_NUMBER: LazyLock<Regex> = LazyLock::new(|| {
	let source = [RE_ASCII_DIGIT, RE_EXT_ARABIC_INDIC_DIGIT].join("|");
	Regex::new(&source).expect("european number")
});
static RE_ARABIC_DIGIT: LazyLock<Regex> =
	LazyLock::new(|| Regex::new(RE_ARABIC_INDIC_DIGIT).expect("arabic digit"));
static RE_NSM: LazyLock<Regex> = LazyLock::new(|| Regex::new(RE_MARK_NONSPACING).expect("nsm"));
static RE_HEBREW: LazyLock<Regex> = LazyLock::new(|| Regex::new(RE_SCRIPT_HEBREW).expect("hebrew"));
static RE_ARABIC_CLASS: LazyLock<Regex> =
	LazyLock::new(|| Regex::new(RE_SCRIPT_ARABIC_LETTER).expect("arabic"));
static RE_LETTER: LazyLock<Regex> = LazyLock::new(|| Regex::new(RE_LETTER_SOURCE).expect("letter"));

#[derive(Clone, Copy, PartialEq, Eq)]
enum BidiClass {
	L,
	R,
	Al,
	En,
	An,
	Nsm,
	On,
}

fn get_bidi_class(code_point: u32) -> BidiClass {
	let Some(c) = char::from_u32(code_point) else {
		return BidiClass::On;
	};
	let text = c.to_string();
	if is_match(&RE_EUROPEAN_NUMBER, &text) {
		BidiClass::En
	} else if is_match(&RE_ARABIC_DIGIT, &text) {
		BidiClass::An
	} else if is_match(&RE_NSM, &text) {
		BidiClass::Nsm
	} else if is_match(&RE_HEBREW, &text) {
		BidiClass::R
	} else if is_match(&RE_ARABIC_CLASS, &text) {
		BidiClass::Al
	} else if is_match(&RE_LETTER, &text) {
		BidiClass::L
	} else {
		BidiClass::On
	}
}

/// Whether a label is an RTL label per RFC 5893 §1.4.
pub(crate) fn has_right_to_left_characters(value: &str) -> bool {
	value
		.chars()
		.any(|c| matches!(get_bidi_class(c as u32), BidiClass::R | BidiClass::Al | BidiClass::An))
}

/// Whether a label has bidi characters, decoding an A-label first.
pub(crate) fn has_bidi_chars(value: &str) -> bool {
	if is_ace_prefixed(value) {
		return match decode(value.get(4..).unwrap_or("").to_lowercase().as_str()) {
			Some(decoded) => has_right_to_left_characters(&decoded),
			None => false,
		};
	}
	has_right_to_left_characters(value)
}

/// The RFC 5893 bidi rule.
pub(crate) fn satisfies_bidi_rule(value: &str) -> bool {
	let mut is_rtl = false;
	let mut saw_en = false;
	let mut saw_an = false;
	let mut is_first = true;
	for c in value.chars() {
		let bidi_class = get_bidi_class(c as u32);
		if is_first {
			if !matches!(bidi_class, BidiClass::L | BidiClass::R | BidiClass::Al) {
				return false;
			}
			is_rtl = matches!(bidi_class, BidiClass::R | BidiClass::Al);
			is_first = false;
		}
		let allowed = if is_rtl {
			matches!(
				bidi_class,
				BidiClass::R | BidiClass::Al | BidiClass::An | BidiClass::En | BidiClass::On | BidiClass::Nsm
			)
		} else {
			matches!(
				bidi_class,
				BidiClass::L | BidiClass::En | BidiClass::On | BidiClass::Nsm
			)
		};
		if !allowed {
			return false;
		}
		match bidi_class {
			BidiClass::En => saw_en = true,
			BidiClass::An => saw_an = true,
			_ => {}
		}
	}
	!(is_rtl && saw_en && saw_an)
}
