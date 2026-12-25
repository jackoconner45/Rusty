//! HTTP request retry shared by providers, porting `utils/provider-retry.ts` semantics on top of reqwest.

#![allow(
	clippy::collapsible_if,
	clippy::type_complexity,
	clippy::extend_with_drain,
	clippy::large_enum_variant,
	clippy::manual_map,
	clippy::unnecessary_filter_map
)]

use std::collections::{BTreeMap, HashSet};
use std::pin::Pin;
use std::sync::Arc;
use std::time::Duration;

use futures::future::BoxFuture;
use futures::{Stream, StreamExt};
use rand::Rng;
use serde::de::DeserializeOwned;
use tokio_util::sync::CancellationToken;

use crate::types::{
	FetchBody, FetchFunction, FetchRequest, FetchResponse, Model, OnResponseHook, ProviderResponse, StreamOptions,
};

const DEFAULT_MAX_RETRY_DELAY_MS: f64 = 60_000.0;

#[derive(Debug, Clone, thiserror::Error)]
#[error("{message}")]
pub struct ProviderHttpError {
	pub status: Option<u16>,
	pub headers: BTreeMap<String, String>,
	pub message: String,
	pub body: String,
	pub aborted: bool,
}

impl ProviderHttpError {
	pub fn aborted() -> Self {
		Self {
			status: None,
			headers: BTreeMap::new(),
			message: String::from("Request aborted"),
			body: String::new(),
			aborted: true,
		}
	}

	pub fn transport(message: impl Into<String>) -> Self {
		Self {
			status: None,
			headers: BTreeMap::new(),
			message: message.into(),
			body: String::new(),
			aborted: false,
		}
	}
}

pub type HttpResponseCallback = Arc<dyn Fn(ProviderResponse) -> BoxFuture<'static, Result<(), String>> + Send + Sync>;

#[derive(Default, Clone)]
pub struct RetryOptions {
	pub max_retries: u32,
	pub max_retry_delay_ms: Option<f64>,
	pub cancel: Option<CancellationToken>,
	pub no_retry_statuses: Vec<u16>,
	pub fetch: Option<FetchFunction>,
	pub on_response: Option<HttpResponseCallback>,
}

impl RetryOptions {
	/// Attach the provider's `fetch` and `onResponse` hooks for the request model.
	pub fn with_response_hook(mut self, hook: Option<&OnResponseHook>, model: &Model) -> Self {
		if let Some(hook) = hook {
			let hook = hook.clone();
			let model = model.clone();
			self.on_response = Some(Arc::new(move |response| {
				let hook = hook.clone();
				let model = model.clone();
				Box::pin(async move { hook(response, model).await })
			}));
		}
		self
	}

	/// Attach the provider's `fetch` and `onResponse` hooks from stream options.
	pub fn with_stream_hooks(self, stream: &StreamOptions, model: &Model) -> Self {
		self.with_response_hook(stream.on_response.as_ref(), model)
			.with_fetch(stream.fetch.clone())
	}

	pub fn with_fetch(mut self, fetch: Option<FetchFunction>) -> Self {
		self.fetch = fetch;
		self
	}
}

/// One HTTP response from reqwest or a custom fetch implementation.
pub enum HttpResponse {
	Reqwest(reqwest::Response),
	Custom {
		status: reqwest::StatusCode,
		headers: reqwest::header::HeaderMap,
		body: Option<FetchBody>,
	},
}

impl HttpResponse {
	fn from_fetch(response: FetchResponse) -> Self {
		let status =
			reqwest::StatusCode::from_u16(response.status).unwrap_or(reqwest::StatusCode::INTERNAL_SERVER_ERROR);
		let mut headers = reqwest::header::HeaderMap::new();
		for (name, value) in response.headers {
			if let (Ok(name), Ok(value)) = (
				reqwest::header::HeaderName::from_bytes(name.as_bytes()),
				reqwest::header::HeaderValue::from_str(&value),
			) {
				headers.append(name, value);
			}
		}
		Self::Custom {
			status,
			headers,
			body: Some(response.body),
		}
	}

	pub fn status(&self) -> reqwest::StatusCode {
		match self {
			Self::Reqwest(response) => response.status(),
			Self::Custom { status, .. } => *status,
		}
	}

	pub fn headers(&self) -> &reqwest::header::HeaderMap {
		match self {
			Self::Reqwest(response) => response.headers(),
			Self::Custom { headers, .. } => headers,
		}
	}

	pub fn header_value(&self, name: &str) -> Option<String> {
		headers_to_record(self.headers()).get(name).cloned()
	}

	pub async fn text(self) -> Result<String, String> {
		match self {
			Self::Reqwest(response) => response.text().await.map_err(|error| error.to_string()),
			Self::Custom { body, .. } => {
				let mut bytes = Vec::new();
				if let Some(mut body) = body {
					while let Some(chunk) = body.next().await {
						bytes.extend(chunk?);
					}
				}
				Ok(String::from_utf8_lossy(&bytes).into_owned())
			}
		}
	}

	pub async fn json<T: DeserializeOwned>(self) -> Result<T, String> {
		let text = self.text().await?;
		serde_json::from_str(&text).map_err(|error| error.to_string())
	}

	pub fn bytes_stream(self) -> Pin<Box<dyn Stream<Item = Result<Vec<u8>, String>> + Send>> {
		match self {
			Self::Reqwest(response) => Box::pin(response.bytes_stream().map(|result| {
				result
					.map(|bytes| bytes.to_vec())
					.map_err(|error| crate::utils::error_body::with_cause_detail(&error))
			})),
			Self::Custom { body, .. } => body.unwrap_or_else(|| Box::pin(futures::stream::empty())),
		}
	}
}

fn header<'a>(headers: &'a BTreeMap<String, String>, name: &str) -> Option<&'a str> {
	headers
		.iter()
		.find(|(key, _)| key.eq_ignore_ascii_case(name))
		.map(|(_, value)| value.as_str())
}

pub fn headers_to_record(headers: &reqwest::header::HeaderMap) -> BTreeMap<String, String> {
	let mut record = BTreeMap::new();
	for (name, value) in headers.iter() {
		if let Ok(value) = value.to_str() {
			record.insert(name.as_str().to_string(), value.to_string());
		}
	}
	record
}

fn is_retryable(error: &ProviderHttpError) -> bool {
	if let Some(value) = header(&error.headers, "x-should-retry") {
		return value.eq_ignore_ascii_case("true");
	}
	match error.status {
		None => true,
		Some(status) => status == 408 || status == 409 || status == 429 || status >= 500,
	}
}

fn validate_server_retry_delay(
	delay_ms: f64,
	max_retry_delay_ms: Option<f64>,
	message: &str,
) -> Result<f64, ProviderHttpError> {
	let max = max_retry_delay_ms.unwrap_or(DEFAULT_MAX_RETRY_DELAY_MS);
	if max > 0.0 && delay_ms > max {
		return Err(ProviderHttpError {
			status: None,
			headers: BTreeMap::new(),
			message: format!(
				"Server requested {}s retry delay (max: {}s). {message}",
				(delay_ms / 1000.0).ceil(),
				(max / 1000.0).ceil()
			),
			body: String::new(),
			aborted: false,
		});
	}
	Ok(delay_ms)
}

fn retry_delay_ms(
	error: &ProviderHttpError,
	retry_index: u32,
	max_retry_delay_ms: Option<f64>,
) -> Result<f64, ProviderHttpError> {
	if let Some(value) = header(&error.headers, "retry-after-ms") {
		if let Ok(parsed) = value.parse::<f64>() {
			if parsed.is_finite() {
				return validate_server_retry_delay(parsed, max_retry_delay_ms, &error.message);
			}
		}
	}
	if let Some(value) = header(&error.headers, "retry-after") {
		let delay = match value.parse::<f64>() {
			Ok(seconds) => Some(seconds * 1000.0),
			Err(_) => parse_http_date(value).and_then(|time| {
				time.duration_since(std::time::SystemTime::now())
					.ok()
					.map(|duration| duration.as_millis() as f64)
			}),
		};
		if let Some(delay) = delay {
			if delay.is_finite() {
				return validate_server_retry_delay(delay, max_retry_delay_ms, &error.message);
			}
		}
	}
	let exponential = 0.5 * 2f64.powi(retry_index as i32);
	let exponential = exponential.min(8.0) * 1000.0;
	let jitter = 1.0 - rand::rng().random::<f64>() * 0.25;
	Ok(exponential * jitter)
}

fn parse_http_date(value: &str) -> Option<std::time::SystemTime> {
	let parsed = httpdate_parse(value)?;
	Some(parsed)
}

fn httpdate_parse(value: &str) -> Option<std::time::SystemTime> {
	// Only the IMF-fixdate form is emitted by providers (`Sun, 06 Nov 1994 08:49:37 GMT`).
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
	let time = parts.next()?;
	let mut clock = time.split(':');
	let hour: u32 = clock.next()?.parse().ok()?;
	let minute: u32 = clock.next()?.parse().ok()?;
	let second: u32 = clock.next()?.parse().ok()?;
	Some(unix_epoch() + Duration::from_secs(http_date_to_unix(year, month, day, hour, minute, second)?))
}

fn unix_epoch() -> std::time::SystemTime {
	std::time::UNIX_EPOCH
}

fn http_date_to_unix(year: i32, month: u32, day: u32, hour: u32, minute: u32, second: u32) -> Option<u64> {
	// Days from civil algorithm (Howard Hinnant).
	let year = if month <= 2 { year - 1 } else { year };
	let era = if year >= 0 { year } else { year - 399 } / 400;
	let yoe = (year - era * 400) as u32;
	let doy = (153 * (if month > 2 { month - 3 } else { month + 9 }) + 2) / 5 + day - 1;
	let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
	let days = (era * 146097 + doe as i32 - 719468) as i64;
	if days < 0 {
		return None;
	}
	Some(days as u64 * 86_400 + hour as u64 * 3600 + minute as u64 * 60 + second as u64)
}

async fn abortable_sleep(ms: f64, cancel: Option<&CancellationToken>) -> Result<(), ProviderHttpError> {
	let duration = Duration::from_millis(ms.max(0.0) as u64);
	match cancel {
		Some(cancel) => {
			tokio::select! {
				_ = tokio::time::sleep(duration) => Ok(()),
				_ = cancel.cancelled() => Err(ProviderHttpError::aborted()),
			}
		}
		None => {
			tokio::time::sleep(duration).await;
			Ok(())
		}
	}
}

fn build_fetch_request(request: &reqwest::Request) -> Result<FetchRequest, ProviderHttpError> {
	let body = match request.body() {
		None => Vec::new(),
		Some(body) => body
			.as_bytes()
			.map(|bytes| bytes.to_vec())
			.ok_or_else(|| ProviderHttpError::transport("Custom fetch cannot send a streaming request body"))?,
	};
	Ok(FetchRequest {
		method: request.method().to_string(),
		url: request.url().to_string(),
		headers: headers_to_record(request.headers()),
		body,
		timeout_ms: request.timeout().map(|timeout| timeout.as_millis() as u64),
	})
}

async fn fetch_http_response(
	fetch: &FetchFunction,
	request: &reqwest::Request,
) -> Result<HttpResponse, ProviderHttpError> {
	let request = build_fetch_request(request)?;
	let response = fetch(request).await.map_err(ProviderHttpError::transport)?;
	Ok(HttpResponse::from_fetch(response))
}

/// Send one request through a custom fetch implementation without retrying or status classification.
pub async fn fetch_request_with(
	builder: reqwest::RequestBuilder,
	fetch: &FetchFunction,
) -> Result<HttpResponse, ProviderHttpError> {
	let request = builder
		.build()
		.map_err(|error| ProviderHttpError::transport(crate::utils::error_body::with_cause_detail(&error)))?;
	fetch_http_response(fetch, &request).await
}

/// Sends a request built by `build`, retrying transport failures and retryable statuses.
pub async fn send_with_retry<F>(build: F, options: &RetryOptions) -> Result<HttpResponse, ProviderHttpError>
where
	F: Fn() -> reqwest::RequestBuilder,
{
	let mut retries_remaining = options.max_retries;
	let no_retry: HashSet<u16> = options.no_retry_statuses.iter().copied().collect();
	loop {
		if options.cancel.as_ref().is_some_and(|cancel| cancel.is_cancelled()) {
			return Err(ProviderHttpError::aborted());
		}
		let result: Result<HttpResponse, ProviderHttpError> = if let Some(fetch) = &options.fetch {
			match build().build() {
				Err(error) => Err(ProviderHttpError::transport(
					crate::utils::error_body::with_cause_detail(&error),
				)),
				Ok(request) => fetch_http_response(fetch, &request).await,
			}
		} else {
			build()
				.send()
				.await
				.map(HttpResponse::Reqwest)
				.map_err(|error| ProviderHttpError::transport(crate::utils::error_body::with_cause_detail(&error)))
		};
		let result = match result {
			Ok(response) if response.status().is_success() => Ok(response),
			Ok(response) => {
				let status = response.status().as_u16();
				let headers = headers_to_record(response.headers());
				let body = response.text().await.unwrap_or_default();
				let normalized = crate::utils::error_body::normalize_provider_error(Some(status), Some(&body), "");
				let message = crate::utils::error_body::format_provider_error(&normalized, None);
				Err(ProviderHttpError {
					status: Some(status),
					headers,
					message: if message.is_empty() {
						format!("HTTP {status}")
					} else {
						message
					},
					body,
					aborted: false,
				})
			}
			Err(error) => Err(error),
		};
		let error = match result {
			Ok(response) => {
				if let Some(on_response) = &options.on_response {
					let response_record = ProviderResponse {
						status: response.status().as_u16(),
						headers: headers_to_record(response.headers()),
					};
					if let Err(error) = on_response(response_record).await {
						return Err(ProviderHttpError::transport(error));
					}
				}
				return Ok(response);
			}
			Err(error) => error,
		};
		if let (Some(status), Some(on_response)) = (error.status, &options.on_response) {
			if let Err(message) = on_response(ProviderResponse {
				status,
				headers: error.headers.clone(),
			})
			.await
			{
				return Err(ProviderHttpError::transport(message));
			}
		}
		if retries_remaining == 0 || !is_retryable(&error) {
			return Err(error);
		}
		if error.status.is_some_and(|status| no_retry.contains(&status)) {
			return Err(error);
		}
		let retry_index = options.max_retries - retries_remaining;
		retries_remaining -= 1;
		let delay = retry_delay_ms(&error, retry_index, options.max_retry_delay_ms)?;
		abortable_sleep(delay, options.cancel.as_ref()).await?;
	}
}
