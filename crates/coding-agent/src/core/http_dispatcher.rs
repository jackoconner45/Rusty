//! Port of `packages/coding-agent/src/core/http-dispatcher.ts`.
//!
//! Rusty's HTTP clients use reqwest rather than a process-wide undici dispatcher.
//! This module keeps the reference's idle-timeout parsing/formatting, the proxy
//! environment setup, and the configured idle timeout used when clients are built.

#[cfg(test)]
use std::collections::HashMap;
use std::sync::atomic::{AtomicI64, Ordering};

use serde_json::Value;

pub use crate::core::settings_defaults::DEFAULT_HTTP_IDLE_TIMEOUT_MS;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct HttpIdleTimeoutChoice {
	pub label: &'static str,
	pub timeout_ms: i64,
}

pub const HTTP_IDLE_TIMEOUT_CHOICES: &[HttpIdleTimeoutChoice] = &[
	HttpIdleTimeoutChoice {
		label: "30 sec",
		timeout_ms: 30_000,
	},
	HttpIdleTimeoutChoice {
		label: "1 min",
		timeout_ms: 60_000,
	},
	HttpIdleTimeoutChoice {
		label: "2 min",
		timeout_ms: 120_000,
	},
	HttpIdleTimeoutChoice {
		label: "5 min",
		timeout_ms: 300_000,
	},
	HttpIdleTimeoutChoice {
		label: "disabled",
		timeout_ms: 0,
	},
];

static CONFIGURED_HTTP_IDLE_TIMEOUT_MS: AtomicI64 = AtomicI64::new(DEFAULT_HTTP_IDLE_TIMEOUT_MS);

fn parse_http_idle_timeout_number(value: f64) -> Option<i64> {
	if !value.is_finite() || value < 0.0 {
		return None;
	}
	Some(value.floor() as i64)
}

/// Parse a settings value (`number` or numeric string; `"disabled"` means 0).
pub fn parse_http_idle_timeout_ms(value: &Value) -> Option<i64> {
	match value {
		Value::String(text) => {
			let trimmed = text.trim();
			if trimmed.eq_ignore_ascii_case("disabled") {
				return Some(0);
			}
			if trimmed.is_empty() {
				return None;
			}
			trimmed.parse::<f64>().ok().and_then(parse_http_idle_timeout_number)
		}
		Value::Number(number) => number.as_f64().and_then(parse_http_idle_timeout_number),
		_ => None,
	}
}

/// Parse a raw timeout number (validating it like the reference).
pub fn parse_http_idle_timeout_ms_number(value: i64) -> Option<i64> {
	parse_http_idle_timeout_number(value as f64)
}

pub fn format_http_idle_timeout_ms(timeout_ms: i64) -> String {
	if let Some(choice) = HTTP_IDLE_TIMEOUT_CHOICES
		.iter()
		.find(|choice| choice.timeout_ms == timeout_ms)
	{
		return choice.label.to_string();
	}
	let seconds = timeout_ms as f64 / 1000.0;
	let seconds_text = if seconds.fract() == 0.0 {
		format!("{}", seconds as i64)
	} else {
		format!("{seconds}")
	};
	format!("{seconds_text} sec")
}

/// The idle timeout configured for HTTP clients.
pub fn configured_http_idle_timeout_ms() -> i64 {
	CONFIGURED_HTTP_IDLE_TIMEOUT_MS.load(Ordering::Relaxed)
}

/// Configure the HTTP idle timeout (milliseconds; 0 disables it).
pub fn configure_http_dispatcher(timeout_ms: i64) -> Result<(), String> {
	let Some(normalized) = parse_http_idle_timeout_ms_number(timeout_ms) else {
		return Err(format!("Invalid HTTP idle timeout: {timeout_ms}"));
	};
	CONFIGURED_HTTP_IDLE_TIMEOUT_MS.store(normalized, Ordering::Relaxed);
	Ok(())
}

#[cfg(test)]
fn apply_proxy_to_env(env: &mut HashMap<String, String>, proxy: &str) {
	for key in ["HTTP_PROXY", "HTTPS_PROXY"] {
		if !env.contains_key(key) {
			env.insert(key.to_string(), proxy.to_string());
		}
	}
}

/// Apply `httpProxy` to `HTTP_PROXY`/`HTTPS_PROXY` when those variables are unset.
pub fn apply_http_proxy_settings(http_proxy: Option<&str>) {
	let Some(proxy) = http_proxy.map(str::trim).filter(|proxy| !proxy.is_empty()) else {
		return;
	};
	for key in ["HTTP_PROXY", "HTTPS_PROXY"] {
		if std::env::var_os(key).is_none() {
			set_env_var(key, proxy);
		}
	}
}

#[allow(unsafe_code)]
fn set_env_var(name: &str, value: &str) {
	// Matches the reference's startup-time environment update; Rust 2024 marks it unsafe.
	unsafe {
		std::env::set_var(name, value);
	}
}

#[cfg(test)]
mod tests {
	use super::*;
	use serde_json::json;

	#[test]
	fn parses_timeout_values_like_the_reference() {
		assert_eq!(parse_http_idle_timeout_ms(&json!("disabled")), Some(0));
		assert_eq!(parse_http_idle_timeout_ms(&json!(" 30000 ")), Some(30_000));
		assert_eq!(parse_http_idle_timeout_ms(&json!("1500.9")), Some(1500));
		assert_eq!(parse_http_idle_timeout_ms(&json!(1234.9)), Some(1234));
		assert_eq!(parse_http_idle_timeout_ms(&json!(0)), Some(0));
		assert_eq!(parse_http_idle_timeout_ms(&json!(-1)), None);
		assert_eq!(parse_http_idle_timeout_ms(&json!("")), None);
		assert_eq!(parse_http_idle_timeout_ms(&json!("  ")), None);
		assert_eq!(parse_http_idle_timeout_ms(&json!("Infinity")), None);
		assert_eq!(parse_http_idle_timeout_ms(&json!(true)), None);
	}

	#[test]
	fn formats_timeouts_and_configures_dispatcher() {
		assert_eq!(format_http_idle_timeout_ms(30_000), "30 sec");
		assert_eq!(format_http_idle_timeout_ms(60_000), "1 min");
		assert_eq!(format_http_idle_timeout_ms(120_000), "2 min");
		assert_eq!(format_http_idle_timeout_ms(300_000), "5 min");
		assert_eq!(format_http_idle_timeout_ms(0), "disabled");
		assert_eq!(format_http_idle_timeout_ms(4_500), "4.5 sec");
		assert_eq!(format_http_idle_timeout_ms(1_500), "1.5 sec");

		assert!(configure_http_dispatcher(-1).is_err());
		configure_http_dispatcher(45_000).unwrap();
		assert_eq!(configured_http_idle_timeout_ms(), 45_000);
		configure_http_dispatcher(DEFAULT_HTTP_IDLE_TIMEOUT_MS).unwrap();
	}

	#[test]
	fn proxy_settings_fill_missing_environment_values_only() {
		let mut env = HashMap::new();
		apply_proxy_to_env(&mut env, "http://127.0.0.1:7890");
		assert_eq!(env.get("HTTP_PROXY").map(String::as_str), Some("http://127.0.0.1:7890"));
		assert_eq!(
			env.get("HTTPS_PROXY").map(String::as_str),
			Some("http://127.0.0.1:7890")
		);

		let mut existing = HashMap::new();
		existing.insert("HTTP_PROXY".to_string(), "http://env-http:8080".to_string());
		existing.insert("HTTPS_PROXY".to_string(), "http://env-https:8080".to_string());
		apply_proxy_to_env(&mut existing, "http://settings:7890");
		assert_eq!(
			existing.get("HTTP_PROXY").map(String::as_str),
			Some("http://env-http:8080")
		);
		assert_eq!(
			existing.get("HTTPS_PROXY").map(String::as_str),
			Some("http://env-https:8080")
		);
	}
}
