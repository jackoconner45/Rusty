//! Port of `packages/ai/src/api/google-interactions-errors.ts`.

use std::collections::BTreeMap;
use std::sync::OnceLock;

use regex::Regex;
use serde_json::Value;

const UPGRADE_URL: &str = "https://ai.dev/ultra";
const GUIDE_URL: &str = "https://ai.dev/connect";
const SIGN_IN_AGAIN: &str = "Please sign in again.";
const MIN_RESET_SECONDS: f64 = 300.0;

/// What the user sees, and whether the request fails at once instead of retrying.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct GoogleInteractionsError {
	pub message: String,
	pub is_final: bool,
}

#[derive(Clone, Debug, Default)]
struct ErrorBody {
	message: String,
	reason: Option<String>,
	quota: Option<Quota>,
}

#[derive(Clone, Debug, Default)]
struct Quota {
	allowance: bool,
	limit: Option<f64>,
}

enum RateLimit {
	PerMinute,
	NotOnPlan,
	Allowance {
		explained: bool,
		reset_seconds: Option<f64>,
	},
}

fn header<'a>(headers: &'a BTreeMap<String, String>, name: &str) -> Option<&'a str> {
	headers
		.iter()
		.find(|(key, _)| key.eq_ignore_ascii_case(name))
		.map(|(_, value)| value.as_str())
}

/// Classify a non-2xx response: Google's message plus a hint, and whether it is final.
pub fn classify_google_interactions_error(
	status: u16,
	headers: &BTreeMap<String, String>,
	body: &str,
	model_id: &str,
) -> GoogleInteractionsError {
	let error = parse_error_body(body);
	let message = |hint: Option<String>| -> String {
		let mut parts = vec![status.to_string(), error.message.clone()];
		if let Some(hint) = hint {
			if !hint.is_empty() {
				parts.push(hint);
			}
		}
		parts.join(" ")
	};
	if status == 429 {
		match classify_rate_limit(&error, headers) {
			RateLimit::PerMinute => {
				return GoogleInteractionsError {
					message: message(None),
					is_final: false,
				};
			}
			RateLimit::NotOnPlan => {
				return GoogleInteractionsError {
					message: message(Some(not_on_plan(model_id))),
					is_final: true,
				};
			}
			RateLimit::Allowance {
				explained,
				reset_seconds,
			} => {
				let resets_in = reset_seconds.map(format_duration);
				let learn_more = format!("Learn more: {GUIDE_URL}");
				let hint = if explained {
					match resets_in {
						Some(resets) => format!("Resets in {resets}. {learn_more}"),
						None => learn_more,
					}
				} else {
					let reset_part = match resets_in {
						Some(resets) => format!(" (resets in {resets})"),
						None => String::new(),
					};
					format!(
						"Monthly Google AI Ultra allowance reached{reset_part}. Use a Gemini API key until then. {learn_more}"
					)
				};
				return GoogleInteractionsError {
					message: message(Some(hint)),
					is_final: true,
				};
			}
		}
	}
	GoogleInteractionsError {
		message: message(hint_for(status, &error, model_id)),
		is_final: false,
	}
}

fn allowance_regex() -> &'static Regex {
	static REGEX: OnceLock<Regex> = OnceLock::new();
	REGEX.get_or_init(|| Regex::new(r"(?i)reached (?:your monthly|today's) .*?(?:allowance|limit)").unwrap())
}

fn sanitized_regex() -> &'static Regex {
	static REGEX: OnceLock<Regex> = OnceLock::new();
	REGEX.get_or_init(|| {
		Regex::new(r"(?i)rate limit exceeded(?: for model \S+)? \((?:limit: (\d+) )?(?:tokens|requests|usage|allowance) per (?:month|day)\)")
			.unwrap()
	})
}

fn allowance_quota_regex() -> &'static Regex {
	static REGEX: OnceLock<Regex> = OnceLock::new();
	REGEX.get_or_init(|| Regex::new(r"Month|Per30Days|Week|PerDay").unwrap())
}

fn not_supported_regex() -> &'static Regex {
	static REGEX: OnceLock<Regex> = OnceLock::new();
	REGEX.get_or_init(|| {
		Regex::new(r"(?i)not supported for per-user quota|(?:isn't|aren't) supported for this request").unwrap()
	})
}

fn insufficient_scopes_regex() -> &'static Regex {
	static REGEX: OnceLock<Regex> = OnceLock::new();
	REGEX.get_or_init(|| Regex::new(r"(?i)insufficient authentication scopes").unwrap())
}

fn oauth_client_regex() -> &'static Regex {
	static REGEX: OnceLock<Regex> = OnceLock::new();
	REGEX.get_or_init(|| Regex::new(r"(?i)oauth client is not authorized").unwrap())
}

fn classify_rate_limit(error: &ErrorBody, headers: &BTreeMap<String, String>) -> RateLimit {
	let wait = header(headers, "retry-after")
		.and_then(|value| value.trim().parse::<f64>().ok())
		.filter(|value| value.is_finite() && *value >= 0.0);
	let allowance_message = allowance_regex().is_match(&error.message);
	let sanitized = sanitized_regex().captures(&error.message);
	let upgrade_only = error.message.contains("Please upgrade your tier")
		&& !error.message.contains("Please retry in")
		&& wait.is_none();
	let sanitized_zero = sanitized
		.as_ref()
		.and_then(|captures| captures.get(1))
		.is_some_and(|value| value.as_str() == "0");
	if sanitized_zero
		|| (!allowance_message && (error.quota.as_ref().and_then(|quota| quota.limit) == Some(0.0) || upgrade_only))
	{
		return RateLimit::NotOnPlan;
	}
	if allowance_message
		|| sanitized.is_some()
		|| error.quota.as_ref().is_some_and(|quota| quota.allowance)
		|| wait.is_some_and(|wait| wait >= MIN_RESET_SECONDS)
	{
		return RateLimit::Allowance {
			explained: allowance_message,
			reset_seconds: wait.filter(|wait| *wait >= MIN_RESET_SECONDS),
		};
	}
	RateLimit::PerMinute
}

fn hint_for(status: u16, error: &ErrorBody, model_id: &str) -> Option<String> {
	if status == 400 && not_supported_regex().is_match(&error.message) {
		return Some(not_on_plan(model_id));
	}
	if status == 401 {
		return Some(String::from(SIGN_IN_AGAIN));
	}
	if status == 403
		&& (error.reason.as_deref() == Some("ACCESS_TOKEN_SCOPE_INSUFFICIENT")
			|| insufficient_scopes_regex().is_match(&error.message))
	{
		return Some(String::from(SIGN_IN_AGAIN));
	}
	if status == 403
		&& (error.reason.as_deref() == Some("SERVICE_DISABLED") || oauth_client_regex().is_match(&error.message))
	{
		return Some(String::from("The Google AI Ultra plan is currently unavailable in Pi."));
	}
	if status == 402 || status == 403 {
		return Some(format!(
			"Your Google account does not have an eligible Google AI Ultra plan. Upgrade at {UPGRADE_URL}, or use a Gemini API key."
		));
	}
	None
}

fn not_on_plan(model_id: &str) -> String {
	format!("{model_id} is not available on the Google AI Ultra plan. Choose another model.")
}

fn format_duration(seconds: f64) -> String {
	let total_minutes = (seconds / 60.0).ceil() as i64;
	let days = total_minutes / 1440;
	let hours = (total_minutes % 1440) / 60;
	let minutes = total_minutes % 60;
	if days > 0 {
		format!("{days}d {hours}h")
	} else if hours > 0 {
		format!("{hours}h {minutes}m")
	} else {
		format!("{minutes}m")
	}
}

fn parse_error_body(body: &str) -> ErrorBody {
	let trimmed = body.trim();
	let json_text: String = if trimmed.starts_with('[') || trimmed.starts_with('{') {
		trimmed.to_string()
	} else {
		trimmed
			.lines()
			.find(|line| line.starts_with("data:"))
			.map(|line| line[5..].trim().to_string())
			.unwrap_or_default()
	};
	let parsed: Value = match serde_json::from_str(&json_text) {
		Ok(value) => value,
		Err(_) => {
			return ErrorBody {
				message: trimmed.to_string(),
				reason: None,
				quota: None,
			};
		}
	};
	let first: Value = if let Value::Array(mut values) = parsed {
		if values.is_empty() {
			Value::Null
		} else {
			values.remove(0)
		}
	} else {
		parsed
	};
	let error = first.get("error");
	let Some(message) = error.and_then(|error| error.get("message")).and_then(Value::as_str) else {
		return ErrorBody {
			message: trimmed.to_string(),
			reason: None,
			quota: None,
		};
	};
	let details: Vec<&Value> = error
		.and_then(|error| error.get("details"))
		.and_then(Value::as_array)
		.map(|details| details.iter().collect())
		.unwrap_or_default();
	let type_matches = |detail: &Value, suffix: &str| {
		detail
			.get("@type")
			.map(|value| match value {
				Value::String(value) => value.clone(),
				other => other.to_string(),
			})
			.is_some_and(|value| value.ends_with(suffix))
	};
	let reason = details
		.iter()
		.find(|detail| type_matches(detail, "google.rpc.ErrorInfo"))
		.and_then(|detail| detail.get("reason"))
		.and_then(Value::as_str)
		.map(str::to_string);
	let violations: Vec<&Value> = details
		.iter()
		.find(|detail| type_matches(detail, "google.rpc.QuotaFailure"))
		.and_then(|detail| detail.get("violations"))
		.and_then(Value::as_array)
		.map(|violations| violations.iter().collect())
		.unwrap_or_default();
	let is_allowance = |violation: &Value| {
		violation
			.get("quotaId")
			.and_then(Value::as_str)
			.is_some_and(|id| allowance_quota_regex().is_match(id))
	};
	let violation = violations
		.iter()
		.find(|violation| is_allowance(violation))
		.or_else(|| violations.first())
		.copied();
	let quota = violation.map(|violation| {
		let value = violation.get("quotaValue");
		let limit = match value {
			Some(Value::Number(number)) => number.as_f64(),
			Some(Value::String(text)) if !text.trim().is_empty() => text.trim().parse::<f64>().ok(),
			_ => None,
		}
		.filter(|value| value.is_finite());
		Quota {
			allowance: is_allowance(violation),
			limit,
		}
	});
	ErrorBody {
		message: message.to_string(),
		reason,
		quota,
	}
}
