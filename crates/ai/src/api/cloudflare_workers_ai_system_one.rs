//! Port of `packages/ai/src/api/cloudflare-workers-ai-system-one.ts`.

use serde_json::{Map, Value, json};

use crate::api::classifier_shared::is_record;
use crate::api::system_one_shared::{SystemOneTransport, SystemOneWireRequest, classify_system_one};
use crate::types::{ClassifierContext, ClassifierOptions, ClassifierResult, Model};

const LABEL: &str = "Cloudflare Workers AI";

fn cloudflare_error_message(errors: Option<&Value>) -> String {
	if let Some(Value::Array(errors)) = errors {
		let messages: Vec<&str> = errors
			.iter()
			.filter_map(|error| {
				if is_record(error) {
					error.get("message").and_then(Value::as_str)
				} else {
					None
				}
			})
			.collect();
		if !messages.is_empty() {
			return format!("{LABEL} error: {}", messages.join("; "));
		}
	}
	format!("{LABEL} request failed")
}

fn js_string(value: Option<&Value>) -> String {
	match value {
		Some(Value::String(value)) => value.clone(),
		Some(Value::Null) | None => String::from("null"),
		Some(Value::Bool(value)) => value.to_string(),
		Some(Value::Number(value)) => value.to_string(),
		Some(other) => other.to_string(),
	}
}

fn detect_compat(model: &Model) -> (String, bool) {
	let input = if model.id.starts_with("@cf/cloudflare/clef") {
		"images"
	} else {
		"assets"
	};
	(String::from(input), false)
}

fn url(model: &Model) -> String {
	format!("{}/run", model.base_url.trim_end_matches('/'))
}

fn payload(model: &Model, request: &SystemOneWireRequest) -> Value {
	let mut input = Map::new();
	input.insert(String::from("state"), request.state.clone());
	input.insert(String::from("questions"), request.questions.clone());
	if let Some(assets) = &request.assets {
		input.insert(String::from("assets"), assets.clone());
	}
	if let Some(images) = &request.images {
		input.insert(String::from("images"), images.clone());
	}
	json!({ "model": model.id, "input": Value::Object(input) })
}

fn output(body: &Value) -> Result<Value, String> {
	if !is_record(body) {
		return Err(format!("{LABEL} returned an unexpected response"));
	}
	if body.get("success").and_then(Value::as_bool) == Some(false) {
		return Err(cloudflare_error_message(body.get("errors")));
	}
	let Some(result) = body.get("result").filter(|value| is_record(value)) else {
		return Err(format!("{LABEL} returned an unexpected response"));
	};
	if result.get("answers").is_some() {
		return Ok(result.clone());
	}
	let state = result.get("state");
	if state.and_then(Value::as_str) != Some("Completed") {
		let state_text = match state {
			Some(Value::String(value)) => value.clone(),
			None => String::from("undefined"),
			other => js_string(other),
		};
		return Err(format!("{LABEL} run did not complete (state: {state_text})"));
	}
	let Some(inner) = result.get("result").filter(|value| is_record(value)) else {
		return Err(format!("{LABEL} returned an unexpected response"));
	};
	Ok(inner.clone())
}

const TRANSPORT: SystemOneTransport = SystemOneTransport {
	api: "cloudflare-workers-ai-system-one",
	label: LABEL,
	detect_compat,
	url,
	payload,
	output,
};

/// Cloudflare Workers AI System One classification with public `bool` values mapped to `noul`.
pub async fn classify(
	model: &Model,
	context: &ClassifierContext,
	options: Option<&ClassifierOptions>,
) -> ClassifierResult {
	classify_system_one(TRANSPORT, model, context, options).await
}
