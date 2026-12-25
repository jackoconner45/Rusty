//! `iri` format check, ported from TypeBox 1.3.27 (MIT).

use std::sync::LazyLock;

use fancy_regex::Regex;

const INVALID_IRI_CHARS: &str = r#"[\x00-\x20<>^`{|}\\]"#;
const INVALID_PERCENT_ENCODING: &str = r#"%(?![0-9a-fA-F]{2})"#;
const IPV_FUTURE: &str = r#"\[[vV][0-9a-fA-F]+\.[^\]]+\]"#;

const IPV_FUTURE_MATCH_MAX_LENGTH: usize = 2048;

static INVALID_CHARS: LazyLock<Regex> = LazyLock::new(|| Regex::new(INVALID_IRI_CHARS).expect("invalid iri chars"));
static INVALID_PERCENT: LazyLock<Regex> =
	LazyLock::new(|| Regex::new(INVALID_PERCENT_ENCODING).expect("invalid percent"));
static IPV_FUTURE_RE: LazyLock<Regex> = LazyLock::new(|| Regex::new(IPV_FUTURE).expect("ipv future"));

// WHATWG's URL parser rejects IPvFuture literals, which RFC 3987 allows; substitute a loopback address for them.
fn narrow_ipv_future(value: &str) -> String {
	if value.len() < IPV_FUTURE_MATCH_MAX_LENGTH {
		IPV_FUTURE_RE.replace_all(value, "[::1]").into_owned()
	} else {
		value.to_owned()
	}
}

/// A valid Internationalized Resource Identifier.
pub fn is_iri(value: &str) -> bool {
	if INVALID_CHARS.is_match(value).unwrap_or(false) {
		return false;
	}
	if INVALID_PERCENT.is_match(value).unwrap_or(false) {
		return false;
	}
	url::Url::parse(&narrow_ipv_future(value)).is_ok()
}
