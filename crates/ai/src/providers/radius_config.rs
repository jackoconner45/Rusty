//! Port of `packages/ai/src/providers/radius-config.ts`.

use std::collections::BTreeMap;
use std::sync::OnceLock;
use std::time::Duration;

use regex::Regex;
use serde_json::{Map, Value, json};
use tokio_util::sync::CancellationToken;

use crate::auth::types::OAuthCredential;
use crate::types::{Model, ProviderEnv};
use crate::utils::text::owned_slice;

pub const DEFAULT_RADIUS_GATEWAY: &str = "https://radius.pi.dev";

/// Sanitized Radius gateway configuration.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct RadiusGatewayConfig {
	pub base_url: String,
	pub models: Vec<Value>,
	pub default_model: Option<String>,
	pub decision: Option<Vec<Value>>,
	pub images: Option<Vec<Value>>,
}

fn cost_is_object(value: &Value) -> bool {
	value.is_object()
}

fn is_radius_gateway_classifier_model(value: &Value) -> bool {
	let Some(model) = value.as_object() else { return false };
	model.get("id").is_some_and(Value::is_string)
		&& model.get("name").is_some_and(Value::is_string)
		&& model.get("input").is_some_and(Value::is_array)
		&& model.get("cost").is_some_and(cost_is_object)
		&& model.get("contextWindow").is_some_and(Value::is_number)
}

fn sanitize_modalities(values: &[Value]) -> Vec<Value> {
	values
		.iter()
		.filter(|value| matches!(value.as_str(), Some("text") | Some("image")))
		.cloned()
		.collect()
}

fn is_radius_gateway_image_model(value: &Value) -> bool {
	let Some(model) = value.as_object() else { return false };
	model.get("id").is_some_and(Value::is_string)
		&& model.get("name").is_some_and(Value::is_string)
		&& model.get("input").is_some_and(Value::is_array)
		&& model.get("output").is_some_and(Value::is_array)
		&& model
			.get("output")
			.and_then(Value::as_array)
			.is_some_and(|output| output.iter().any(|value| value.as_str() == Some("image")))
		&& model.get("cost").is_some_and(cost_is_object)
}

fn is_radius_gateway_model(value: &Value) -> bool {
	if !is_radius_gateway_classifier_model(value) {
		return false;
	}
	let Some(model) = value.as_object() else { return false };
	model.get("reasoning").is_some_and(Value::is_boolean) && model.get("maxTokens").is_some_and(Value::is_number)
}

fn sanitize_radius_gateway_config(config: &Value) -> Option<RadiusGatewayConfig> {
	let config = config.as_object()?;
	let base_url = config.get("baseUrl")?.as_str()?;
	let models_value = config.get("models")?.as_array()?;
	let default_model = config.get("defaultModel").and_then(Value::as_str).map(str::to_string);
	let models = models_value
		.iter()
		.filter(|model| is_radius_gateway_model(model))
		.cloned()
		.collect();
	let decision = config.get("decision").and_then(Value::as_array).map(|decision| {
		decision
			.iter()
			.filter(|model| is_radius_gateway_classifier_model(model))
			.cloned()
			.collect()
	});
	let images = config.get("images").and_then(Value::as_array).map(|images| {
		images
			.iter()
			.filter(|model| is_radius_gateway_image_model(model))
			.map(|model| {
				let mut model = model.as_object().cloned().unwrap_or_default();
				for key in ["input", "output"] {
					if let Some(Value::Array(values)) = model.get(key).cloned() {
						model.insert(key.to_string(), Value::Array(sanitize_modalities(&values)));
					}
				}
				Value::Object(model)
			})
			.collect()
	});
	Some(RadiusGatewayConfig {
		base_url: base_url.to_string(),
		models,
		default_model,
		decision,
		images,
	})
}

fn scheme_regex() -> &'static Regex {
	static REGEX: OnceLock<Regex> = OnceLock::new();
	REGEX.get_or_init(|| Regex::new(r"(?i)^https?://").unwrap())
}

/// Add a scheme when missing and strip trailing slashes.
pub fn normalize_radius_gateway_url(value: &str) -> String {
	let with_scheme = if scheme_regex().is_match(value) {
		value.to_string()
	} else {
		format!("https://{value}")
	};
	with_scheme.trim_end_matches('/').to_string()
}

fn gateway_origin(gateway: &str) -> Result<String, String> {
	let url = reqwest::Url::parse(gateway).map_err(|_| format!("Invalid Radius gateway URL: {gateway}"))?;
	Ok(url.origin().ascii_serialization())
}

/// Throws when another gateway than `gateway` issued `credential`.
pub fn assert_radius_credential_gateway(credential: &OAuthCredential, gateway: &str) -> Result<(), String> {
	let issuer = credential
		.extra
		.get("gateway")
		.and_then(Value::as_str)
		.map(str::to_string);
	let origin = gateway_origin(gateway)?;
	if let Some(issuer) = issuer {
		if issuer != origin {
			return Err(format!(
				"This Radius sign-in is from {issuer}, not {origin}. Sign in to Radius again."
			));
		}
	}
	Ok(())
}

/// The configured catalog carried by a Radius credential.
pub fn get_radius_credential_config(credential: Option<&OAuthCredential>) -> Option<RadiusGatewayConfig> {
	credential
		.and_then(|credential| credential.extra.get("gatewayConfig"))
		.and_then(sanitize_radius_gateway_config)
}

fn model_from_config(
	value: &Value,
	api: &str,
	provider_id: &str,
	base_url: &str,
	model_type: Option<&str>,
) -> Option<Model> {
	let mut object = value.as_object()?.clone();
	object.insert(String::from("api"), json!(api));
	object.insert(String::from("provider"), json!(provider_id));
	object.insert(String::from("baseUrl"), json!(base_url));
	if let Some(model_type) = model_type {
		object.insert(String::from("type"), json!(model_type));
	}
	serde_json::from_value::<Model>(Value::Object(object)).ok()
}

pub fn get_radius_models_from_config(provider_id: &str, config: &RadiusGatewayConfig) -> Vec<Model> {
	config
		.models
		.iter()
		.filter_map(|model| model_from_config(model, "pi-messages", provider_id, &config.base_url, None))
		.collect()
}

pub fn get_radius_classifier_models_from_config(provider_id: &str, config: &RadiusGatewayConfig) -> Vec<Model> {
	config
		.decision
		.as_deref()
		.unwrap_or(&[])
		.iter()
		.filter_map(|model| model_from_config(model, "pi-decision", provider_id, &config.base_url, Some("classifier")))
		.collect()
}

pub fn get_radius_image_models_from_config(provider_id: &str, config: &RadiusGatewayConfig) -> Vec<Model> {
	config
		.images
		.as_deref()
		.unwrap_or(&[])
		.iter()
		.filter_map(|model| model_from_config(model, "pi-image", provider_id, &config.base_url, Some("image")))
		.collect()
}

pub fn get_radius_all_models_from_config(provider_id: &str, config: &RadiusGatewayConfig) -> Vec<Model> {
	let mut models = get_radius_models_from_config(provider_id, config);
	models.extend(get_radius_classifier_models_from_config(provider_id, config));
	models.extend(get_radius_image_models_from_config(provider_id, config));
	models
}

pub fn get_radius_models(provider_id: &str, credential: Option<&OAuthCredential>) -> Vec<Model> {
	match get_radius_credential_config(credential) {
		Some(config) => get_radius_models_from_config(provider_id, &config),
		None => Vec::new(),
	}
}

fn truncate_http_body(body: &str) -> String {
	let trimmed = body.trim();
	if trimmed.encode_utf16().count() > 512 {
		format!("{}…", owned_slice(trimmed, 0, 512))
	} else {
		trimmed.to_string()
	}
}

/// Load the Radius gateway catalog from `GET <gateway>/v1/config`.
pub async fn load_radius_gateway_config(
	gateway: &str,
	api_key: Option<&str>,
	cancel: Option<CancellationToken>,
) -> Result<RadiusGatewayConfig, String> {
	let base = reqwest::Url::parse(gateway).map_err(|_| format!("Invalid Radius gateway URL: {gateway}"))?;
	let url = base
		.join("/v1/config")
		.map_err(|_| format!("Invalid Radius gateway URL: {gateway}"))?;
	let mut headers = BTreeMap::new();
	headers.insert(String::from("accept"), String::from("application/json"));
	if let Some(api_key) = api_key {
		headers.insert(String::from("authorization"), format!("Bearer {api_key}"));
	}
	let client = reqwest::Client::new();
	let mut request = client
		.get(url.clone())
		.timeout(Duration::from_secs(30))
		.header("accept", headers.get("accept").unwrap());
	if let Some(authorization) = headers.get("authorization") {
		request = request.header("authorization", authorization);
	}
	let response = match &cancel {
		Some(cancel) => {
			tokio::select! {
				_ = cancel.cancelled() => return Err(String::from("Request aborted")),
				result = request.send() => result.map_err(|error| error.to_string())?,
			}
		}
		None => request.send().await.map_err(|error| error.to_string())?,
	};
	if !response.status().is_success() {
		let status = response.status();
		let body = response.text().await.unwrap_or_default();
		return Err(format!(
			"Could not load Radius config from {gateway}: {status}: {}",
			truncate_http_body(&body)
		));
	}
	let text = response.text().await.map_err(|error| error.to_string())?;
	let parsed: Value = serde_json::from_str(&text).unwrap_or(Value::Null);
	match sanitize_radius_gateway_config(&parsed) {
		Some(config) => Ok(config),
		None => Err(format!("Invalid Radius config from {gateway}")),
	}
}

// Preserve the provider env type in the module surface for callers wiring credentials.
#[allow(dead_code)]
fn _env_marker(_: &ProviderEnv) {}

#[allow(dead_code)]
fn _object_marker(_: &Map<String, Value>) {}
