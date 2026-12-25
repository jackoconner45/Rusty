//! Port of `packages/ai/src/providers/openrouter-user-models.ts`.

use std::collections::BTreeMap;
use std::time::Duration;

use serde_json::Value;
use tokio_util::sync::CancellationToken;

use crate::auth::types::Credential;
use crate::providers::openrouter_api::{OpenRouterModel, open_router_cost};
use crate::types::Model;

/// OpenRouter's API address, the provider's default.
pub const OPENROUTER_BASE_URL: &str = "https://openrouter.ai/api/v1";

const OPENROUTER_USER_MODELS_TIMEOUT_MS: u64 = 15_000;

/// Inputs for personalizing an OpenRouter catalog.
#[derive(Clone, Debug, Default)]
pub struct PersonalizeContext {
	pub credential: Option<Credential>,
	pub base_url: Option<String>,
	pub cancel: Option<CancellationToken>,
}

fn model_type(model: &Model) -> &str {
	model.model_type.as_deref().unwrap_or("chat")
}

/// Restrict an OpenRouter catalog to the chat models the key may use, with the key's price limits.
pub async fn personalize_openrouter_catalog(
	catalog: Vec<Model>,
	context: &PersonalizeContext,
) -> Result<Vec<Model>, String> {
	let key = context.credential.as_ref().and_then(|credential| match credential {
		Credential::OAuth(credential) => Some(credential.access.clone()),
		Credential::ApiKey(credential) => credential.key.clone(),
	});
	let Some(key) = key.filter(|key| !key.is_empty()) else {
		return Ok(catalog);
	};
	let base_url = context
		.base_url
		.clone()
		.unwrap_or_else(|| String::from(OPENROUTER_BASE_URL));
	let url = format!("{}/models/user", base_url.trim_end_matches('/'));
	let client = reqwest::Client::new();
	let request = client
		.get(url)
		.header("accept", "application/json")
		.header("authorization", format!("Bearer {key}"))
		.timeout(Duration::from_millis(OPENROUTER_USER_MODELS_TIMEOUT_MS));
	let response = match &context.cancel {
		Some(cancel) => {
			tokio::select! {
				_ = cancel.cancelled() => return Err(String::from("Request aborted")),
				result = request.send() => result.map_err(|error| error.to_string())?,
			}
		}
		None => request.send().await.map_err(|error| error.to_string())?,
	};
	let status = response.status().as_u16();
	if matches!(status, 401 | 403 | 404) {
		return Ok(catalog);
	}
	if !response.status().is_success() {
		return Err(format!("OpenRouter model list request failed: {status}"));
	}
	let body: Value = response.json().await.map_err(|error| error.to_string())?;
	let Some(data) = body.get("data").and_then(Value::as_array) else {
		return Err(String::from("Invalid OpenRouter model list response"));
	};
	let mut allowed: BTreeMap<String, OpenRouterModel> = BTreeMap::new();
	for entry in data {
		let Some(id) = entry.get("id").and_then(Value::as_str) else {
			continue;
		};
		if let Ok(model) = serde_json::from_value::<OpenRouterModel>(entry.clone()) {
			if !model.id.is_empty() {
				allowed.insert(id.to_string(), model);
			}
		}
	}
	let mut personalized = Vec::new();
	for model in catalog {
		if model_type(&model) != "chat" {
			personalized.push(model);
			continue;
		}
		let Some(entry) = allowed.get(&model.id) else {
			continue;
		};
		let mut updated = model.clone();
		let context_length = entry
			.top_provider
			.as_ref()
			.and_then(|top| top.context_length)
			.filter(|value| *value != 0.0)
			.or_else(|| entry.context_length.filter(|value| *value != 0.0));
		if let Some(context_length) = context_length {
			updated.context_window = context_length;
		}
		let max_tokens = entry
			.top_provider
			.as_ref()
			.and_then(|top| top.max_completion_tokens)
			.filter(|value| *value != 0.0);
		if let Some(max_tokens) = max_tokens {
			updated.max_tokens = max_tokens;
		}
		if let Some(pricing) = &entry.pricing {
			updated.cost = open_router_cost(Some(pricing));
		}
		personalized.push(updated);
	}
	Ok(personalized)
}

// Keep the module surface aligned with the reference factory.
#[allow(dead_code)]
fn _value_marker(_: &Value) {}
