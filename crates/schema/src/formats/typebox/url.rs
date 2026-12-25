//! `url` format check, ported from TypeBox 1.3.27 (MIT).

/// A valid URL, as `URL.canParse` decides it.
pub fn is_url(value: &str) -> bool {
	url::Url::parse(value).is_ok()
}
