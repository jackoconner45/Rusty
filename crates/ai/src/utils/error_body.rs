//! Port of `packages/ai/src/utils/error-body.ts` adapted to explicit Rust error data.

use crate::utils::text::owned_slice;

pub const MAX_PROVIDER_ERROR_BODY_CHARS: usize = 4000;

/// Provider HTTP error normalized for display.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct NormalizedProviderError {
	pub status: Option<u16>,
	pub body: Option<String>,
	pub message: String,
	pub message_carries_body: bool,
}

/// Build a normalized error from the SDK-shaped fields a provider could extract.
pub fn normalize_provider_error(status: Option<u16>, body: Option<&str>, message: &str) -> NormalizedProviderError {
	let body = body.and_then(|text| {
		let trimmed = text.trim();
		if trimmed.is_empty() {
			None
		} else {
			Some(truncate_error_text(trimmed, MAX_PROVIDER_ERROR_BODY_CHARS))
		}
	});
	let message_carries_body = match &body {
		None => true,
		Some(body) => message.contains(body.as_str()),
	};
	let message = if status.is_none() && body.is_none() {
		message.to_string()
	} else {
		message.to_string()
	};
	NormalizedProviderError {
		status,
		body,
		message,
		message_carries_body,
	}
}

const MAX_CAUSE_DEPTH: usize = 5;

/// Append the deepest cause of an error chain, the way the reference surfaces transport reasons.
pub fn with_cause_detail(error: &dyn std::error::Error) -> String {
	let mut deepest: Option<&dyn std::error::Error> = None;
	let mut current = error.source();
	for _ in 0..MAX_CAUSE_DEPTH {
		let Some(source) = current else { break };
		deepest = Some(source);
		current = source.source();
	}
	let Some(deepest) = deepest else {
		return error.to_string();
	};
	let detail = deepest.to_string().trim().to_string();
	if detail.is_empty() || error.to_string().contains(&detail) {
		return error.to_string();
	}
	if error.to_string().is_empty() {
		detail
	} else {
		format!("{}: {detail}", error)
	}
}

/// Compose a display string from a normalized error.
pub fn format_provider_error(norm: &NormalizedProviderError, prefix: Option<&str>) -> String {
	let (Some(status), Some(body)) = (norm.status, norm.body.as_deref()) else {
		return match (prefix, norm.status) {
			(Some(prefix), Some(status)) => format!("{prefix} ({status}): {}", norm.message),
			_ => norm.message.clone(),
		};
	};
	if norm.message_carries_body {
		return match prefix {
			Some(prefix) => format!("{prefix} ({status}): {}", norm.message),
			None => norm.message.clone(),
		};
	}
	match prefix {
		Some(prefix) => format!("{prefix} ({status}): {body}"),
		None => format!("{status}: {body}"),
	}
}

pub fn truncate_error_text(text: &str, max_chars: usize) -> String {
	let length = text.chars().count();
	if length <= max_chars {
		return text.to_string();
	}
	format!(
		"{}... [truncated {} chars]",
		owned_slice(text, 0, max_chars),
		length - max_chars
	)
}

pub fn safe_json_stringify(value: &serde_json::Value) -> String {
	serde_json::to_string(value).unwrap_or_else(|_| value.to_string())
}
