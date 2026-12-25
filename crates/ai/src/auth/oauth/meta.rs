//! Port of `packages/ai/src/auth/oauth/meta.ts`.

use std::time::Duration;

use futures::future::BoxFuture;
use serde_json::{Value, json};
use tokio_util::sync::CancellationToken;

use crate::auth::oauth::device_code::{DevicePoll, poll_oauth_device_code_flow};
use crate::auth::oauth::{OAuthError, OAuthResult};
use crate::auth::types::{AuthEvent, AuthInteraction, OAuthCredential};

const CLIENT_ID: &str = "1031625952748946";
const DEVICE_AUTHORIZATION_URL: &str = "https://auth.meta.com/oidc/device/authorization/";
const DEVICE_TOKEN_URL: &str = "https://auth.meta.com/oidc/device/token/";
const API_KEY_MINT_URL: &str = "https://api.meta.ai/muse-code/key";
const API_KEY_LIFETIME_MS: f64 = 24.0 * 60.0 * 60.0 * 1000.0;

struct DeviceAuthorization {
	device_code: String,
	user_code: String,
	verification_uri: String,
	interval_seconds: Option<f64>,
	expires_in_seconds: Option<f64>,
}

fn positive_number(value: Option<&Value>) -> Option<f64> {
	value
		.and_then(Value::as_f64)
		.filter(|value| value.is_finite() && *value > 0.0)
}

fn trusted_http_url(value: Option<&Value>) -> Option<String> {
	let raw = value?.as_str()?;
	let url = reqwest::Url::parse(raw).ok()?;
	matches!(url.scheme(), "http" | "https").then(|| url.to_string())
}

async fn post_form(url: &str, fields: &[(&str, &str)], cancel: CancellationToken) -> OAuthResult<(bool, u16, Value)> {
	let client = reqwest::Client::new();
	let response = tokio::select! {
		_ = cancel.cancelled() => return Err(OAuthError::Cancelled),
		result = client.post(url)
			.header("Accept", "application/json")
			.form(fields)
			.timeout(Duration::from_secs(30))
			.send() => result.map_err(|error| OAuthError::message(error.to_string()))?,
	};
	let status = response.status();
	let text = response
		.text()
		.await
		.map_err(|error| OAuthError::message(error.to_string()))?;
	let body = serde_json::from_str(&text).unwrap_or(Value::Null);
	Ok((status.is_success(), status.as_u16(), body))
}

fn error_detail(json: &Value) -> String {
	for key in ["error_description", "detail", "message", "error"] {
		if let Some(value) = json
			.get(key)
			.and_then(Value::as_str)
			.filter(|value| !value.trim().is_empty())
		{
			return format!(": {}", value.trim());
		}
	}
	String::new()
}

async fn start_device_authorization(cancel: CancellationToken) -> OAuthResult<DeviceAuthorization> {
	let (ok, status, json) = post_form(DEVICE_AUTHORIZATION_URL, &[("client_id", CLIENT_ID)], cancel).await?;
	if !ok {
		return Err(OAuthError::message(format!(
			"Meta device authorization failed with status {status}{}",
			error_detail(&json)
		)));
	}
	let device_code = json
		.get("device_code")
		.and_then(Value::as_str)
		.filter(|value| !value.is_empty());
	let user_code = json
		.get("user_code")
		.and_then(Value::as_str)
		.filter(|value| !value.is_empty());
	let verification_uri = trusted_http_url(json.get("verification_uri_complete"))
		.or_else(|| trusted_http_url(json.get("verification_uri")));
	let (Some(device_code), Some(user_code), Some(verification_uri)) = (device_code, user_code, verification_uri)
	else {
		return Err(OAuthError::message(format!(
			"Invalid Meta device authorization response: {json}"
		)));
	};
	Ok(DeviceAuthorization {
		device_code: device_code.to_string(),
		user_code: user_code.to_string(),
		verification_uri,
		interval_seconds: positive_number(json.get("interval")),
		expires_in_seconds: positive_number(json.get("expires_in")),
	})
}

async fn poll_for_identity_token(device: &DeviceAuthorization, cancel: CancellationToken) -> OAuthResult<String> {
	let device_code = device.device_code.clone();
	let poll_cancel = cancel.clone();
	poll_oauth_device_code_flow(
		move || -> BoxFuture<'static, OAuthResult<DevicePoll<String>>> {
			let device_code = device_code.clone();
			let cancel = poll_cancel.clone();
			Box::pin(async move {
				let (ok, status, json) = post_form(
					DEVICE_TOKEN_URL,
					&[
						("grant_type", "urn:ietf:params:oauth:grant-type:device_code"),
						("device_code", device_code.as_str()),
						("client_id", CLIENT_ID),
					],
					cancel,
				)
				.await?;
				if ok {
					if let Some(token) = json
						.get("access_token")
						.and_then(Value::as_str)
						.filter(|value| !value.is_empty())
					{
						return Ok(DevicePoll::Complete(token.to_string()));
					}
				}
				match json.get("error").and_then(Value::as_str) {
					Some("authorization_pending") => Ok(DevicePoll::Pending),
					Some("slow_down") => Ok(DevicePoll::SlowDown(positive_number(json.get("interval")))),
					Some("access_denied") => Err(OAuthError::message("Meta login was denied.")),
					Some("expired_token") => Err(OAuthError::message(
						"Meta device authorization expired. Please restart login.",
					)),
					_ => Err(OAuthError::message(format!(
						"Meta device token request failed with status {status}{}",
						error_detail(&json)
					))),
				}
			})
		},
		device.interval_seconds,
		device.expires_in_seconds.unwrap_or(600.0),
		true,
		cancel,
	)
	.await
}

async fn mint_api_key(identity_token: &str, cancel: CancellationToken) -> OAuthResult<OAuthCredential> {
	let client = reqwest::Client::new();
	let response = tokio::select! {
		_ = cancel.cancelled() => return Err(OAuthError::Cancelled),
		result = client.post(API_KEY_MINT_URL)
			.header("Accept", "application/json")
			.header("Authorization", format!("Bearer {identity_token}"))
			.header("Content-Type", "application/json")
			.header("x-api-version", "1.0.0")
			.body("{}")
			.timeout(Duration::from_secs(30))
			.send() => result.map_err(|error| OAuthError::message(error.to_string()))?,
	};
	let status = response.status();
	let text = response.text().await.unwrap_or_default();
	let json: Value = serde_json::from_str(&text).unwrap_or(Value::Null);
	if status.as_u16() == 401 || status.as_u16() == 403 {
		return Err(OAuthError::message(format!(
			"Meta session expired (status {}). Run `/login meta` to sign in again.{}",
			status.as_u16(),
			error_detail(&json)
		)));
	}
	if !status.is_success() {
		return Err(OAuthError::message(format!(
			"Meta API key mint failed with status {}{}",
			status.as_u16(),
			error_detail(&json)
		)));
	}
	let Some(api_key) = json
		.get("api_key")
		.and_then(Value::as_str)
		.filter(|value| !value.is_empty())
	else {
		let action_url = trusted_http_url(json.get("action_url"));
		return Err(OAuthError::message(format!(
			"Meta did not issue an API key.{}",
			action_url
				.map(|url| format!(" Complete setup at {url}"))
				.unwrap_or_default()
		)));
	};
	Ok(OAuthCredential {
		refresh: identity_token.to_string(),
		access: api_key.to_string(),
		expires: crate::utils::diagnostics::now_ms() as f64 + API_KEY_LIFETIME_MS,
		extra: serde_json::Map::new(),
	})
}

pub async fn login(interaction: &dyn AuthInteraction) -> OAuthResult<OAuthCredential> {
	let cancel = interaction.signal();
	let device = start_device_authorization(cancel.clone()).await?;
	interaction.notify(AuthEvent::DeviceCode {
		open_browser_on_confirm: None,
		copy_code_on_confirm: None,
		user_code: device.user_code.clone(),
		verification_uri: device.verification_uri.clone(),
		interval_seconds: device.interval_seconds,
		expires_in_seconds: device.expires_in_seconds.unwrap_or(600.0),
	});
	let identity_token = poll_for_identity_token(&device, cancel.clone()).await?;
	interaction.notify(AuthEvent::Progress {
		message: String::from("Enabling Meta Model API access..."),
	});
	mint_api_key(&identity_token, cancel).await
}

pub async fn refresh(identity_token: &str, cancel: CancellationToken) -> OAuthResult<OAuthCredential> {
	mint_api_key(identity_token, cancel).await
}

pub fn extra_json() -> Value {
	json!({})
}
