//! Port of `packages/ai/src/api/json-request.ts`.

use std::collections::BTreeMap;
use std::time::Duration;

use serde_json::Value;

use crate::api::http::{RetryOptions, send_with_retry};
use crate::models::calculate_cost;
use crate::types::{ImagesOptions, Model, Usage};
use crate::utils::headers::provider_headers_to_record;
use crate::utils::identity::get_identity_headers;

pub fn is_record(value: &Value) -> bool {
	value.is_object()
}

fn finite_non_negative(value: Option<&Value>) -> f64 {
	value
		.and_then(Value::as_f64)
		.filter(|value| value.is_finite() && *value >= 0.0)
		.unwrap_or(0.0)
}

#[derive(Debug, Clone, thiserror::Error)]
#[error("{message}")]
pub struct JsonHttpError {
	pub status: Option<u16>,
	pub headers: BTreeMap<String, String>,
	pub body: String,
	pub message: String,
}

fn resolve_api_key(model: &Model, options: Option<&ImagesOptions>) -> Result<String, String> {
	if let Some(api_key) = options
		.and_then(|options| options.api_key.clone())
		.filter(|key| !key.is_empty())
	{
		return Ok(api_key);
	}
	crate::auth::env_api_keys::get_env_api_key(&model.provider, options.and_then(|options| options.env.as_ref()))
		.ok_or_else(|| format!("No API key for provider: {}", model.provider))
}

/// Posts one JSON provider request with bearer auth, a fresh timeout per attempt, and provider retries.
pub async fn post_json_request(
	label: &str,
	url: &str,
	model: &Model,
	body: &Value,
	options: Option<&ImagesOptions>,
	no_retry_statuses: &[u16],
) -> Result<Value, JsonHttpError> {
	let api_key = resolve_api_key(model, options).map_err(|message| JsonHttpError {
		status: None,
		headers: BTreeMap::new(),
		body: String::new(),
		message,
	})?;
	let payload = match options {
		Some(options) => options
			.transform_payload(model, body.clone())
			.await
			.map_err(|message| JsonHttpError {
				status: None,
				headers: BTreeMap::new(),
				body: String::new(),
				message,
			})?,
		None => body.clone(),
	};
	let identity_headers = get_identity_headers(
		&model.provider,
		&model.base_url,
		options.and_then(|options| options.identity.as_ref()),
	);
	let mut headers: BTreeMap<String, String> = BTreeMap::new();
	for (name, value) in &identity_headers {
		if let Some(value) = value {
			headers.insert(name.clone(), value.clone());
		}
	}
	headers.insert(String::from("authorization"), format!("Bearer {api_key}"));
	headers.insert(String::from("content-type"), String::from("application/json"));
	if let Some(model_headers) = &model.headers {
		headers.extend(model_headers.clone());
	}
	if let Some(extra) = provider_headers_to_record(&[options.and_then(|options| options.headers.as_ref())]) {
		for (name, value) in extra {
			headers.insert(name, value);
		}
	}
	let client = reqwest::Client::new();
	let body = serde_json::to_string(&payload).unwrap_or_default();
	let mut retry = RetryOptions {
		max_retries: options.and_then(|options| options.max_retries).unwrap_or(2),
		max_retry_delay_ms: options
			.and_then(|options| options.max_retry_delay_ms)
			.map(|value| value as f64),
		cancel: options.and_then(|options| options.cancel.clone()),
		no_retry_statuses: no_retry_statuses.to_vec(),
		..RetryOptions::default()
	};
	retry = retry.with_response_hook(options.and_then(|options| options.on_response.as_ref()), model);
	retry.fetch = options.and_then(|options| options.fetch.clone());
	let timeout_ms = options.and_then(|options| options.timeout_ms);
	let response = send_with_retry(
		|| {
			let mut request = client
				.post(url)
				.body(body.clone())
				.timeout(Duration::from_millis(timeout_ms.unwrap_or(600_000)));
			for (name, value) in &headers {
				request = request.header(name, value);
			}
			request
		},
		&retry,
	)
	.await
	.map_err(|error| JsonHttpError {
		status: error.status,
		headers: error.headers,
		message: match error.status {
			Some(status) => format!("{label} returned {status}"),
			None => error.message,
		},
		body: error.body,
	})?;
	response.json::<Value>().await.map_err(|error| JsonHttpError {
		status: None,
		headers: BTreeMap::new(),
		body: String::new(),
		message: format!("{label} returned invalid JSON: {error}"),
	})
}

/// Parses a canonical pi `Usage` object returned by `pi-decision` / `pi-image` backends.
pub fn parse_pi_usage(value: &Value, model: &Model) -> Option<Usage> {
	if !is_record(value) {
		return None;
	}
	let has_tokens =
		value.get("input").and_then(Value::as_f64).is_some() || value.get("output").and_then(Value::as_f64).is_some();
	let raw_cost = value.get("cost").filter(|cost| cost.is_object());
	let has_provider_cost = raw_cost
		.and_then(|cost| cost.get("total"))
		.and_then(Value::as_f64)
		.is_some_and(f64::is_finite);
	if !has_tokens && !has_provider_cost {
		return None;
	}
	let input = finite_non_negative(value.get("input"));
	let output = finite_non_negative(value.get("output"));
	let cache_read = finite_non_negative(value.get("cacheRead"));
	let cache_write = finite_non_negative(value.get("cacheWrite"));
	let total_tokens = value
		.get("totalTokens")
		.and_then(Value::as_f64)
		.filter(|value| value.is_finite() && *value >= 0.0)
		.unwrap_or(input + output + cache_read + cache_write);
	let mut usage = Usage {
		input,
		output,
		cache_read,
		cache_write,
		reasoning: value
			.get("reasoning")
			.and_then(Value::as_f64)
			.filter(|value| value.is_finite() && *value >= 0.0),
		image_output: value
			.get("imageOutput")
			.and_then(Value::as_f64)
			.filter(|value| value.is_finite() && *value >= 0.0),
		total_tokens,
		..Usage::zero()
	};
	if let Some(cost) = raw_cost {
		usage.cost = crate::types::UsageCost {
			input: finite_non_negative(cost.get("input")),
			output: finite_non_negative(cost.get("output")),
			cache_read: finite_non_negative(cost.get("cacheRead")),
			cache_write: finite_non_negative(cost.get("cacheWrite")),
			total: finite_non_negative(cost.get("total")),
			total_from_provider: cost.get("totalFromProvider").and_then(Value::as_bool),
		};
	} else {
		calculate_cost(model, &mut usage);
	}
	Some(usage)
}
