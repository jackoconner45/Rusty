//! IDNA hostname validation, ported from TypeBox 1.3.27 (MIT) `formats/typebox/idna/hostname.ts`.

use super::label::ascii::is_ascii_label;
use super::label::puny::is_puny_label;

fn is_valid_label_length(value: &str) -> bool {
	!value.is_empty() && value.chars().count() <= 63
}

fn is_label(value: &str) -> bool {
	is_valid_label_length(value) && (is_puny_label(value) || is_ascii_label(value))
}

/// A valid hostname.
pub fn is_hostname(value: &str) -> bool {
	let length = value.chars().count();
	if length == 0 || length > 253 {
		return false;
	}
	if value.ends_with('.') {
		return false;
	}
	value.split('.').all(is_label)
}
