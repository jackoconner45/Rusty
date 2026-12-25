//! Port of `packages/ai/src/auth/oauth/trusted-url.ts`.

/// The `http:` or `https:` URL `value` names, normalized, or None.
pub fn trusted_http_url(value: Option<&str>) -> Option<String> {
	let value = value?;
	let url = reqwest::Url::parse(value).ok()?;
	if matches!(url.scheme(), "http" | "https") {
		Some(url.to_string())
	} else {
		None
	}
}
