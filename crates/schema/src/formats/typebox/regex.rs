//! `regex` format check, ported from TypeBox 1.3.27 (MIT).

/// A regular expression string pattern, as ECMAScript with the `u` flag accepts it.
pub fn is_regex(value: &str) -> bool {
	crate::shared::is_ecmascript_regex(value)
}
