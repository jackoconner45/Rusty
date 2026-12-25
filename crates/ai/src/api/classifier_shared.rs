//! Port of `packages/ai/src/api/classifier-shared.ts`.

use serde_json::{Value, json};

use crate::api::json_request::{JsonHttpError, post_json_request};
use crate::models::calculate_cost;
use crate::types::{ClassifierOptions, ImagesOptions, Model, Usage};
use crate::utils::error_body::{format_provider_error, normalize_provider_error};

pub use crate::api::json_request::is_record;

/// An HTTP failure in the shape retry and error normalization understand.
pub type ClassifierHttpError = JsonHttpError;

/// Format a classifier failure the way the reference's catch blocks do.
pub fn format_classifier_error(label: &str, error: &JsonHttpError) -> String {
	let normalized = normalize_provider_error(error.status, Some(&error.body), &error.message);
	format_provider_error(&normalized, Some(&format!("{label} error")))
}

/// Format a local validation or protocol error that has no HTTP status.
pub fn format_classifier_message(error: &str) -> String {
	error.to_string()
}

pub fn required_number(label: &str, value: Option<&Value>, field: &str) -> Result<f64, String> {
	match value.and_then(Value::as_f64).filter(|value| value.is_finite()) {
		Some(value) => Ok(value),
		None => Err(format!("{label} returned an invalid {field}")),
	}
}

/// Posts one JSON classifier request; classifier options share the provider request fields.
pub async fn post_classifier_request(
	label: &str,
	url: &str,
	model: &Model,
	body: &Value,
	options: Option<&ClassifierOptions>,
	no_retry_statuses: &[u16],
) -> Result<Value, JsonHttpError> {
	let mapped = ImagesOptions {
		api_key: options.and_then(|options| options.api_key.clone()),
		env: options.and_then(|options| options.env.clone()),
		headers: options.and_then(|options| options.headers.clone()),
		identity: options.and_then(|options| options.identity.clone()),
		timeout_ms: options.and_then(|options| options.timeout_ms),
		max_retries: options.and_then(|options| options.max_retries),
		max_retry_delay_ms: options.and_then(|options| options.max_retry_delay_ms),
		session_id: options.and_then(|options| options.session_id.clone()),
		cancel: options.and_then(|options| options.cancel.clone()),
		telemetry: options.and_then(|options| options.telemetry.clone()),
		fetch: options.and_then(|options| options.fetch.clone()),
		on_payload: options.and_then(|options| options.on_payload.clone()),
		on_response: options.and_then(|options| options.on_response.clone()),
		transform_headers: options.and_then(|options| options.transform_headers.clone()),
		..ImagesOptions::default()
	};
	post_json_request(label, url, model, body, Some(&mapped), no_retry_statuses).await
}

fn token_count(value: Option<&Value>) -> f64 {
	value
		.and_then(Value::as_f64)
		.filter(|value| value.is_finite() && *value > 0.0)
		.unwrap_or(0.0)
}

/// Usage from `{ input_tokens, output_tokens }`, priced from the model catalog.
pub fn parse_classifier_usage(value: Option<&Value>, model: &Model) -> Option<Usage> {
	let value = value.filter(|value| value.is_object())?;
	if value.get("input_tokens").is_none() && value.get("output_tokens").is_none() {
		return None;
	}
	let total_input = token_count(value.get("input_tokens"));
	let output = token_count(value.get("output_tokens"));
	let details = value.get("input_tokens_details").filter(|value| value.is_object());
	let cache_read = token_count(details.and_then(|details| details.get("cached_tokens"))).min(total_input);
	let cache_write =
		token_count(details.and_then(|details| details.get("cache_write_tokens"))).min(total_input - cache_read);
	let mut usage = Usage {
		input: total_input - cache_read - cache_write,
		output,
		cache_read,
		cache_write,
		total_tokens: total_input + output,
		..Usage::zero()
	};
	calculate_cost(model, &mut usage);
	Some(usage)
}

/// Canonical JSON text for classifier state.
pub fn state_json(state: &serde_json::Map<String, Value>) -> String {
	Value::Object(state.clone()).to_string()
}

pub fn image_input_part(image: &crate::types::ImageContent) -> Value {
	json!({
		"type": "input_image",
		"image_url": format!("data:{};base64,{}", image.mime_type, image.data),
	})
}
