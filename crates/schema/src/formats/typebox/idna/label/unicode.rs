//! Unicode labels, ported from TypeBox 1.3.27 (MIT) `formats/typebox/idna/label/unicode.ts`.

use std::sync::LazyLock;

use fancy_regex::Regex;

use crate::formats::typebox::idna::format::{bidi, puny};
use crate::formats::typebox::idna::pattern::pattern::{
	RE_COMBINING_MARK, RE_COMMON_SEPARATOR, RE_CONTEXTO_EXCEPTIONS, RE_EUROPEAN_SEPARATOR, RE_LETTER,
	RE_MARK_NONSPACING, RE_MARK_SPACING_COMBINING, RE_NON_ASCII, RE_NUMBER_DECIMAL, RE_PVALID_EXCEPTIONS,
	RE_RFC5892_DISALLOWED, RE_SCRIPT_GREEK, RE_SCRIPT_HEBREW, RE_SCRIPT_JAPANESE, RE_VIRAMA, is_match,
};

static RE_NON_ASCII_RE: LazyLock<Regex> = LazyLock::new(|| Regex::new(RE_NON_ASCII).expect("non ascii"));
static RE_COMBINING: LazyLock<Regex> = LazyLock::new(|| Regex::new(RE_COMBINING_MARK).expect("combining"));
static RE_DISALLOWED: LazyLock<Regex> = LazyLock::new(|| Regex::new(RE_RFC5892_DISALLOWED).expect("disallowed"));
static RE_GREEK: LazyLock<Regex> = LazyLock::new(|| Regex::new(RE_SCRIPT_GREEK).expect("greek"));
static RE_HEBREW: LazyLock<Regex> = LazyLock::new(|| Regex::new(RE_SCRIPT_HEBREW).expect("hebrew"));
static RE_JAPANESE: LazyLock<Regex> = LazyLock::new(|| Regex::new(RE_SCRIPT_JAPANESE).expect("japanese"));
static RE_VIRAMA_RE: LazyLock<Regex> = LazyLock::new(|| Regex::new(RE_VIRAMA).expect("virama"));
static RE_PERMITTED_CATEGORY: LazyLock<Regex> = LazyLock::new(|| {
	let source = [
		RE_LETTER,
		RE_EUROPEAN_SEPARATOR,
		RE_COMMON_SEPARATOR,
		RE_NUMBER_DECIMAL,
		RE_MARK_NONSPACING,
		RE_MARK_SPACING_COMBINING,
		RE_CONTEXTO_EXCEPTIONS,
		RE_PVALID_EXCEPTIONS,
	]
	.join("|");
	Regex::new(&source).expect("permitted category")
});

/// RFC 5890 §2.3.2.1: an A-label must not exceed 63 octets.
fn exceeds_max_a_label_length(value: &str) -> bool {
	is_match(&RE_NON_ASCII_RE, value) && puny::encode(value).chars().count() + 4 > 63
}

/// RFC 5891 §4.2.3.2: label must not start or end with a hyphen, and no hyphen in the 3rd and 4th positions.
fn has_invalid_hyphens(chars: &[char]) -> bool {
	if chars.first() == Some(&'-') || chars.last() == Some(&'-') {
		return true;
	}
	let third_and_fourth: String = chars.iter().skip(2).take(2).collect();
	third_and_fourth == "--"
}

/// A valid U-label.
pub(crate) fn is_unicode_label(value: &str) -> bool {
	if exceeds_max_a_label_length(value) {
		return false;
	}
	if bidi::has_right_to_left_characters(value) && !bidi::satisfies_bidi_rule(value) {
		return false;
	}
	let chars: Vec<char> = value.chars().collect();
	let code_points: Vec<u32> = chars.iter().map(|c| *c as u32).collect();
	if has_invalid_hyphens(&chars) {
		return false;
	}
	let Some(first) = chars.first() else {
		return true;
	};
	if is_match(&RE_COMBINING, &first.to_string()) {
		return false;
	}
	let mut has_japanese = false;
	for (i, c) in chars.iter().enumerate() {
		let code_point = code_points[i];
		if is_match(&RE_DISALLOWED, &c.to_string()) {
			return false;
		}
		if !is_match(&RE_PERMITTED_CATEGORY, &c.to_string()) {
			return false;
		}
		if is_match(&RE_JAPANESE, &c.to_string()) {
			has_japanese = true;
		}
		let prev = i.checked_sub(1).and_then(|index| code_points.get(index)).copied();
		let next = code_points.get(i + 1).copied();
		match code_point {
			0x00b7 => {
				if prev != Some(0x006c) || next != Some(0x006c) {
					return false;
				}
			}
			0x0375 => {
				let Some(next_index) = next.and_then(char::from_u32) else {
					return false;
				};
				if !is_match(&RE_GREEK, &next_index.to_string()) {
					return false;
				}
			}
			0x05f3 | 0x05f4 => {
				let Some(prev_index) = prev.and_then(char::from_u32) else {
					return false;
				};
				if !is_match(&RE_HEBREW, &prev_index.to_string()) {
					return false;
				}
			}
			0x200c => {
				// Full validation needs a joining-type table; reject only when preceded by ASCII (never valid).
				let Some(prev_cp) = prev else {
					return false;
				};
				if prev_cp < 0x0080 {
					let prev_char = char::from_u32(prev_cp).map(|c| c.to_string()).unwrap_or_default();
					if !is_match(&RE_VIRAMA_RE, &prev_char) {
						return false;
					}
				}
			}
			0x200d => {
				let Some(prev_cp) = prev else {
					return false;
				};
				let prev_char = char::from_u32(prev_cp).map(|c| c.to_string()).unwrap_or_default();
				if !is_match(&RE_VIRAMA_RE, &prev_char) {
					return false;
				}
			}
			0x30fb => {}
			_ => {}
		}
	}
	if value.contains('\u{30fb}') && !has_japanese {
		return false;
	}
	true
}
