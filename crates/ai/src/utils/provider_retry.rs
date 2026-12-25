//! Port of `packages/ai/src/utils/provider-retry.ts`.

#![allow(clippy::collapsible_if)]

use std::collections::BTreeMap;
use std::future::Future;
use std::sync::Arc;
use std::time::Duration;

use rand::Rng;
use tokio_util::sync::CancellationToken;

use crate::types::ProviderResponse;

const DEFAULT_MAX_RETRY_DELAY_MS: f64 = 60_000.0;

/// A provider failure carrying optional HTTP status and headers.
#[derive(Clone, Debug, PartialEq, thiserror::Error)]
#[error("{message}")]
pub struct ProviderRetryError {
	pub status: Option<u16>,
	pub headers: Option<BTreeMap<String, String>>,
	pub message: String,
	pub is_provider_error: bool,
	pub aborted: bool,
}

impl ProviderRetryError {
	pub fn provider(status: Option<u16>, headers: BTreeMap<String, String>, message: impl Into<String>) -> Self {
		Self {
			status,
			headers: Some(headers),
			message: message.into(),
			is_provider_error: true,
			aborted: false,
		}
	}

	pub fn plain(message: impl Into<String>) -> Self {
		Self {
			status: None,
			headers: None,
			message: message.into(),
			is_provider_error: false,
			aborted: false,
		}
	}

	pub fn aborted() -> Self {
		Self {
			status: None,
			headers: None,
			message: String::from("Request aborted"),
			is_provider_error: false,
			aborted: true,
		}
	}
}

type ErrorCallback = Arc<dyn Fn(&ProviderResponse) -> Result<(), ProviderRetryError> + Send + Sync>;

/// Options for one retried provider request.
#[derive(Clone, Default)]
pub struct ProviderRetryOptions {
	pub max_retries: u32,
	pub max_retry_delay_ms: Option<f64>,
	pub cancel: Option<CancellationToken>,
	pub no_retry_statuses: Vec<u16>,
	pub on_error_response: Option<ErrorCallback>,
}

fn header<'a>(headers: &'a BTreeMap<String, String>, name: &str) -> Option<&'a str> {
	headers
		.iter()
		.find(|(key, _)| key.eq_ignore_ascii_case(name))
		.map(|(_, value)| value.as_str())
}

fn is_retryable(error: &ProviderRetryError) -> bool {
	if let Some(headers) = &error.headers {
		if let Some(value) = header(headers, "x-should-retry") {
			return value.eq_ignore_ascii_case("true");
		}
	}
	match error.status {
		None => true,
		Some(status) => status == 408 || status == 409 || status == 429 || status >= 500,
	}
}

fn validate_retry_delay(
	delay_ms: f64,
	max_retry_delay_ms: Option<f64>,
	provider_message: &str,
) -> Result<f64, ProviderRetryError> {
	let max = max_retry_delay_ms.unwrap_or(DEFAULT_MAX_RETRY_DELAY_MS);
	if max > 0.0 && delay_ms > max {
		return Err(ProviderRetryError::plain(format!(
			"Server requested {}s retry delay (max: {}s). {provider_message}",
			(delay_ms / 1000.0).ceil(),
			(max / 1000.0).ceil()
		)));
	}
	Ok(delay_ms)
}

fn parse_float_prefix(value: &str) -> Option<f64> {
	let trimmed = value.trim_start();
	let bytes = trimmed.as_bytes();
	let mut index = 0;
	if index < bytes.len() && (bytes[index] == b'+' || bytes[index] == b'-') {
		index += 1;
	}
	let mut digits = 0;
	while index < bytes.len() && bytes[index].is_ascii_digit() {
		index += 1;
		digits += 1;
	}
	if index < bytes.len() && bytes[index] == b'.' {
		index += 1;
		while index < bytes.len() && bytes[index].is_ascii_digit() {
			index += 1;
			digits += 1;
		}
	}
	if digits == 0 {
		return None;
	}
	if index < bytes.len() && (bytes[index] == b'e' || bytes[index] == b'E') {
		let exponent_start = index;
		index += 1;
		if index < bytes.len() && (bytes[index] == b'+' || bytes[index] == b'-') {
			index += 1;
		}
		let mut exp_digits = 0;
		while index < bytes.len() && bytes[index].is_ascii_digit() {
			index += 1;
			exp_digits += 1;
		}
		if exp_digits == 0 {
			index = exponent_start;
		}
	}
	trimmed[..index].parse::<f64>().ok()
}

fn parse_http_date_ms(value: &str) -> Option<f64> {
	let trimmed = value.trim();
	let comma = trimmed.find(',')?;
	let rest = trimmed[comma + 1..].trim();
	let mut parts = rest.split_whitespace();
	let day: u32 = parts.next()?.parse().ok()?;
	let month = match parts.next()? {
		"Jan" => 1,
		"Feb" => 2,
		"Mar" => 3,
		"Apr" => 4,
		"May" => 5,
		"Jun" => 6,
		"Jul" => 7,
		"Aug" => 8,
		"Sep" => 9,
		"Oct" => 10,
		"Nov" => 11,
		"Dec" => 12,
		_ => return None,
	};
	let year: i32 = parts.next()?.parse().ok()?;
	let mut clock = parts.next()?.split(':');
	let hour: u32 = clock.next()?.parse().ok()?;
	let minute: u32 = clock.next()?.parse().ok()?;
	let second: u32 = clock.next()?.parse().ok()?;
	let year = if month <= 2 { year - 1 } else { year };
	let era = if year >= 0 { year } else { year - 399 } / 400;
	let yoe = (year - era * 400) as u32;
	let doy = (153 * (if month > 2 { month - 3 } else { month + 9 }) + 2) / 5 + day - 1;
	let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
	let days = era as i64 * 146097 + doe as i64 - 719468;
	Some((days * 86_400 + hour as i64 * 3600 + minute as i64 * 60 + second as i64) as f64 * 1000.0)
}

fn get_retry_delay_ms(
	error: &ProviderRetryError,
	retry_index: u32,
	max_retry_delay_ms: Option<f64>,
) -> Result<f64, ProviderRetryError> {
	if let Some(headers) = &error.headers {
		if let Some(value) = header(headers, "retry-after-ms") {
			if let Some(parsed) = parse_float_prefix(value) {
				if parsed.is_finite() {
					return validate_retry_delay(parsed, max_retry_delay_ms, &error.message);
				}
			}
		}
		if let Some(value) = header(headers, "retry-after") {
			let delay = match parse_float_prefix(value) {
				Some(seconds) => Some(seconds * 1000.0),
				None => parse_http_date_ms(value).map(|millis| millis - crate::utils::diagnostics::now_ms() as f64),
			};
			if let Some(delay) = delay {
				if delay.is_finite() {
					return validate_retry_delay(delay, max_retry_delay_ms, &error.message);
				}
			}
		}
	}
	let exponential = (0.5 * 2f64.powi(retry_index as i32)).min(8.0) * 1000.0;
	let jitter = 1.0 - rand::rng().random::<f64>() * 0.25;
	Ok(exponential * jitter)
}

async fn abortable_sleep(ms: f64, cancel: Option<&CancellationToken>) -> Result<(), ProviderRetryError> {
	let duration = Duration::from_millis(ms.max(0.0) as u64);
	match cancel {
		Some(cancel) => {
			if cancel.is_cancelled() {
				return Err(ProviderRetryError::aborted());
			}
			tokio::select! {
				_ = tokio::time::sleep(duration) => Ok(()),
				_ = cancel.cancelled() => Err(ProviderRetryError::aborted()),
			}
		}
		None => {
			tokio::time::sleep(duration).await;
			Ok(())
		}
	}
}

/// Retries a provider request following the OpenAI/Anthropic SDK policy, but interruptibly.
pub async fn retry_provider_request<T, F, Fut>(
	mut request: F,
	options: &ProviderRetryOptions,
) -> Result<T, ProviderRetryError>
where
	F: FnMut() -> Fut,
	Fut: Future<Output = Result<T, ProviderRetryError>>,
{
	let mut retries_remaining = options.max_retries;
	loop {
		match request().await {
			Ok(value) => return Ok(value),
			Err(error) => {
				if options.cancel.as_ref().is_some_and(CancellationToken::is_cancelled) {
					return Err(ProviderRetryError::aborted());
				}
				if error.is_provider_error {
					if let Some(status) = error.status {
						if let Some(callback) = &options.on_error_response {
							callback(&ProviderResponse {
								status,
								headers: error.headers.clone().unwrap_or_default(),
							})?;
						}
					}
				}
				if retries_remaining == 0 || !error.is_provider_error || !is_retryable(&error) {
					return Err(error);
				}
				if error
					.status
					.is_some_and(|status| options.no_retry_statuses.contains(&status))
				{
					return Err(error);
				}
				let retry_index = options.max_retries - retries_remaining;
				retries_remaining -= 1;
				let delay = get_retry_delay_ms(&error, retry_index, options.max_retry_delay_ms)?;
				abortable_sleep(delay, options.cancel.as_ref()).await?;
			}
		}
	}
}
