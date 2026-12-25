//! Port of `packages/coding-agent/src/utils/version-check.ts`.

use semver::Version;
use serde_json::Value;

use crate::utils::management_http::{FetchInit, FetchRetryOptions, fetch_with_retry};
use crate::utils::pi_user_agent::get_pi_user_agent;

const LATEST_VERSION_URL: &str = "https://pi.dev/api/latest-version";
const DEFAULT_VERSION_CHECK_TIMEOUT_MS: f64 = 10000.0;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LatestPiRelease {
	pub version: String,
	pub package_name: Option<String>,
	pub note: Option<String>,
}

#[derive(Debug, Clone, Default)]
pub struct LatestVersionOptions {
	pub timeout_ms: Option<f64>,
	pub retry: bool,
}

fn env_truthy(name: &str) -> bool {
	std::env::var(name).ok().is_some_and(|value| !value.is_empty())
}

/// Include cause details hidden behind the top-level error message.
pub fn format_version_check_error(error: &(dyn std::error::Error + 'static)) -> String {
	let root_message = error.to_string();
	let mut cause_message = None;
	let mut source = error.source();
	while let Some(cause) = source {
		let message = cause.to_string();
		if !message.is_empty() {
			cause_message = Some(message);
			break;
		}
		source = cause.source();
	}
	match cause_message {
		Some(message) => format!("{root_message} (cause: {message})"),
		None => root_message,
	}
}

fn parse_package_version(raw: &str) -> Option<Version> {
	let trimmed = raw.trim();
	let without_v = trimmed
		.strip_prefix('v')
		.or_else(|| trimmed.strip_prefix('V'))
		.unwrap_or(trimmed);
	Version::parse(without_v).ok()
}

pub fn compare_package_versions(left_version: &str, right_version: &str) -> Option<i32> {
	let left = parse_package_version(left_version)?;
	let right = parse_package_version(right_version)?;
	Some(match left.cmp(&right) {
		std::cmp::Ordering::Less => -1,
		std::cmp::Ordering::Equal => 0,
		std::cmp::Ordering::Greater => 1,
	})
}

pub fn is_newer_package_version(candidate_version: &str, current_version: &str) -> bool {
	if let Some(comparison) = compare_package_versions(candidate_version, current_version) {
		return comparison > 0;
	}
	candidate_version.trim() != current_version.trim()
}

pub async fn get_latest_pi_release(
	current_version: &str,
	options: Option<&LatestVersionOptions>,
) -> Result<Option<LatestPiRelease>, String> {
	if env_truthy("RUSTY_OFFLINE") {
		return Ok(None);
	}
	let timeout_ms = options
		.and_then(|options| options.timeout_ms)
		.unwrap_or(DEFAULT_VERSION_CHECK_TIMEOUT_MS);
	let retry = options.is_some_and(|options| options.retry);
	let headers = vec![
		("User-Agent".to_string(), get_pi_user_agent(current_version)),
		("accept".to_string(), "application/json".to_string()),
	];
	let response = fetch_with_retry(
		LATEST_VERSION_URL,
		Some(&FetchInit {
			headers,
			..Default::default()
		}),
		&FetchRetryOptions {
			max_retries: Some(if retry { 2.0 } else { 0.0 }),
			timeout_ms: Some(timeout_ms),
			..Default::default()
		},
		None,
	)
	.await?;
	if !response.status().is_success() {
		return Ok(None);
	}
	let data: Value = response.json().await.map_err(|error| error.to_string())?;
	let version = data.get("version").and_then(Value::as_str).map(str::trim).unwrap_or("");
	if version.is_empty() {
		return Ok(None);
	}
	let trim_nonempty = |key: &str| {
		data.get(key)
			.and_then(Value::as_str)
			.map(str::trim)
			.filter(|value| !value.is_empty())
			.map(str::to_string)
	};
	Ok(Some(LatestPiRelease {
		version: version.to_string(),
		package_name: trim_nonempty("packageName"),
		note: trim_nonempty("note"),
	}))
}

pub async fn get_latest_pi_version(
	current_version: &str,
	options: Option<&LatestVersionOptions>,
) -> Result<Option<String>, String> {
	Ok(get_latest_pi_release(current_version, options)
		.await?
		.map(|release| release.version))
}

pub async fn check_for_new_pi_version(current_version: &str) -> Option<LatestPiRelease> {
	if env_truthy("RUSTY_SKIP_VERSION_CHECK") {
		return None;
	}
	let release = get_latest_pi_release(current_version, None).await.ok().flatten()?;
	is_newer_package_version(&release.version, current_version).then_some(release)
}

#[cfg(test)]
mod tests {
	use super::*;

	#[test]
	fn compares_semver_and_falls_back_for_invalid_versions() {
		assert_eq!(compare_package_versions("1.2.3", "1.2.2"), Some(1));
		assert_eq!(compare_package_versions("v1.2.3", "1.2.3"), Some(0));
		assert_eq!(compare_package_versions("1.2.3-beta.2", "1.2.3-beta.10"), Some(-1));
		assert_eq!(compare_package_versions("1.2", "1.2.3"), None);
		assert!(is_newer_package_version("1.2.3", "1.2.2"));
		assert!(!is_newer_package_version("1.2.3", "1.2.3"));
		assert!(is_newer_package_version("banana", "apple"));
		assert!(!is_newer_package_version("apple", "apple"));
	}

	#[derive(Debug)]
	struct TestError;
	impl std::fmt::Display for TestError {
		fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
			write!(f, "outer")
		}
	}
	impl std::error::Error for TestError {
		fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
			Some(&InnerError)
		}
	}
	#[derive(Debug)]
	struct InnerError;
	impl std::fmt::Display for InnerError {
		fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
			write!(f, "inner detail")
		}
	}
	impl std::error::Error for InnerError {}

	#[test]
	fn formats_error_with_first_cause() {
		assert_eq!(format_version_check_error(&TestError), "outer (cause: inner detail)");
	}
}
