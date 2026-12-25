//! IDN hostname validation, ported from TypeBox 1.3.27 (MIT) `formats/typebox/idna/idn-hostname.ts`.

use unicode_normalization::UnicodeNormalization;

use super::format::bidi::{has_bidi_chars, satisfies_bidi_rule};
use super::label::puny::is_puny_label;
use super::label::unicode::is_unicode_label;

fn is_valid_label_length(value: &str) -> bool {
	!value.is_empty() && value.chars().count() <= 63
}

fn is_label(value: &str) -> bool {
	is_valid_label_length(value) && (is_puny_label(value) || is_unicode_label(value))
}

fn is_ignored_mapping(c: char) -> bool {
	matches!(
		c,
		'\u{00ad}'
			| '\u{034f}'
			| '\u{180b}'..='\u{180d}'
			| '\u{200b}'
			| '\u{fe00}'..='\u{fe0f}'
			| '\u{e0100}'..='\u{e01ef}'
	)
}

/// Maps fullwidth codepoints to ASCII, normalizes NFC, drops codepoints IDNA ignores, and folds full stops to `.`.
fn normalize_hostname(value: &str) -> String {
	let mut mapped = String::with_capacity(value.len());
	for c in value.chars() {
		let code = c as u32;
		if (0xff01..=0xff5e).contains(&code) {
			mapped.push(char::from_u32(code - 0xfee0).unwrap_or(c));
		} else {
			mapped.push(c);
		}
	}
	let normalized: String = mapped.nfc().filter(|c| !is_ignored_mapping(*c)).collect();
	let mut out = String::with_capacity(normalized.len());
	for c in normalized.chars() {
		out.push(match c {
			'\u{002e}' | '\u{3002}' | '\u{ff0e}' | '\u{ff61}' => '.',
			other => other,
		});
	}
	out
}

/// A valid internationalized (IDN) hostname.
pub fn is_idn_hostname(value: &str) -> bool {
	if value.is_empty() || value.contains(' ') {
		return false;
	}
	let normalized = normalize_hostname(value);
	if normalized.len() > 253 {
		return false;
	}
	let labels: Vec<&str> = normalized.split('.').collect();
	let has_bidi = labels.iter().any(|label| has_bidi_chars(label));
	labels
		.iter()
		.all(|label| is_label(label) && (!has_bidi || satisfies_bidi_rule(label)))
}
