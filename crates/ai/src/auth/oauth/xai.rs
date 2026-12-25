//! Port of `packages/ai/src/auth/oauth/xai.ts`.

#![allow(
	clippy::collapsible_if,
	clippy::type_complexity,
	clippy::extend_with_drain,
	clippy::large_enum_variant,
	clippy::manual_map,
	clippy::unnecessary_filter_map
)]

use std::collections::BTreeMap;
use std::time::Duration;

use futures::future::BoxFuture;
use serde_json::{Value, json};
use tokio_util::sync::CancellationToken;

use crate::auth::oauth::device_code::{DevicePoll, poll_oauth_device_code_flow};
use crate::auth::oauth::{OAuthError, OAuthResult};
use crate::auth::types::{AuthEvent, AuthInteraction, OAuthCredential};

const XAI_CLIENT_ID: &str = "b1a00492-073a-47ea-816f-4c329264a828";
const XAI_SCOPE: &str = "openid profile email offline_access grok-cli:access api:access";
const XAI_DEVICE_CODE_URL: &str = "https://auth.x.ai/oauth2/device/code";
const XAI_TOKEN_URL: &str = "https://auth.x.ai/oauth2/token";
const REFRESH_SKEW_MS: f64 = 5.0 * 60.0 * 1000.0;
const DEFAULT_TOKEN_LIFETIME_SECONDS: f64 = 3600.0;

struct XaiDeviceCode {
	device_code: String,
	user_code: String,
	verification_uri: String,
	verification_uri_complete: Option<String>,
	interval_seconds: Option<f64>,
	expires_in_seconds: f64,
}

fn required_string(body: &Value, field: &str) -> OAuthResult<String> {
	body.get(field)
		.and_then(Value::as_str)
		.filter(|value| !value.is_empty())
		.map(str::to_string)
		.ok_or_else(|| OAuthError::message(format!("Invalid xAI OAuth response field: {field}")))
}

fn positive_number(body: &Value, field: &str) -> OAuthResult<f64> {
	body.get(field)
		.and_then(Value::as_f64)
		.filter(|value| value.is_finite() && *value > 0.0)
		.ok_or_else(|| OAuthError::message(format!("Invalid xAI OAuth response field: {field}")))
}

fn validate_verification_uri(raw: &str) -> OAuthResult<String> {
	let url = reqwest::Url::parse(raw)
		.map_err(|_| OAuthError::message("Untrusted verification URI in xAI OAuth response"))?;
	if url.scheme() != "https" {
		return Err(OAuthError::message("Untrusted verification URI in xAI OAuth response"));
	}
	Ok(url.to_string())
}

async fn post_form(
	url: &str,
	fields: &BTreeMap<String, String>,
	cancel: CancellationToken,
) -> OAuthResult<(bool, u16, Value)> {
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
	let body = serde_json::from_str(&text).unwrap_or(Value::Object(Default::default()));
	Ok((status.is_success(), status.as_u16(), body))
}

fn request_failure(action: &str, status: u16, body: &Value) -> OAuthError {
	let error = body.get("error").and_then(Value::as_str).unwrap_or_default();
	let description = body
		.get("error_description")
		.and_then(Value::as_str)
		.unwrap_or_default();
	let detail = match (error.is_empty(), description.is_empty()) {
		(false, false) => format!(": {error}: {description}"),
		(false, true) => format!(": {error}"),
		(true, false) => format!(": {description}"),
		(true, true) => String::new(),
	};
	OAuthError::message(format!("xAI OAuth {action} failed (HTTP {status}){detail}"))
}

fn credentials_from_token_response(body: &Value, previous_refresh: Option<&str>) -> OAuthResult<OAuthCredential> {
	let access = required_string(body, "access_token")?;
	let refresh = match (body.get("refresh_token"), previous_refresh) {
		(None, Some(previous)) => previous.to_string(),
		_ => required_string(body, "refresh_token")?,
	};
	let expires_in = match body.get("expires_in") {
		Some(_) => positive_number(body, "expires_in")?,
		None => DEFAULT_TOKEN_LIFETIME_SECONDS,
	};
	Ok(OAuthCredential {
		access,
		refresh,
		expires: crate::utils::diagnostics::now_ms() as f64 + expires_in * 1000.0 - REFRESH_SKEW_MS,
		extra: serde_json::Map::new(),
	})
}

async fn request_device_code(cancel: CancellationToken) -> OAuthResult<XaiDeviceCode> {
	let mut fields = BTreeMap::new();
	fields.insert(String::from("client_id"), XAI_CLIENT_ID.to_string());
	fields.insert(String::from("scope"), XAI_SCOPE.to_string());
	fields.insert(String::from("referrer"), String::from("rusty"));
	let (ok, status, body) = post_form(XAI_DEVICE_CODE_URL, &fields, cancel).await?;
	if !ok {
		return Err(request_failure("device authorization", status, &body));
	}
	let interval = body
		.get("interval")
		.and_then(Value::as_f64)
		.filter(|value| value.is_finite() && *value > 0.0);
	let verification_uri_complete = body
		.get("verification_uri_complete")
		.and_then(Value::as_str)
		.filter(|value| !value.is_empty())
		.map(validate_verification_uri)
		.transpose()?;
	Ok(XaiDeviceCode {
		device_code: required_string(&body, "device_code")?,
		user_code: required_string(&body, "user_code")?,
		verification_uri: validate_verification_uri(&required_string(&body, "verification_uri")?)?,
		verification_uri_complete,
		interval_seconds: interval,
		expires_in_seconds: positive_number(&body, "expires_in")?,
	})
}

pub async fn login(interaction: &dyn AuthInteraction) -> OAuthResult<OAuthCredential> {
	let cancel = interaction.signal();
	let device = request_device_code(cancel.clone()).await?;
	interaction.notify(AuthEvent::DeviceCode {
		open_browser_on_confirm: None,
		copy_code_on_confirm: None,
		user_code: device.user_code.clone(),
		verification_uri: device
			.verification_uri_complete
			.clone()
			.unwrap_or_else(|| device.verification_uri.clone()),
		interval_seconds: device.interval_seconds,
		expires_in_seconds: device.expires_in_seconds,
	});
	let device_code = device.device_code.clone();
	let poll_cancel = cancel.clone();
	poll_oauth_device_code_flow(
		move || -> BoxFuture<'static, OAuthResult<DevicePoll<OAuthCredential>>> {
			let device_code = device_code.clone();
			let cancel = poll_cancel.clone();
			Box::pin(async move {
				let mut fields = BTreeMap::new();
				fields.insert(
					String::from("grant_type"),
					String::from("urn:ietf:params:oauth:grant-type:device_code"),
				);
				fields.insert(String::from("client_id"), XAI_CLIENT_ID.to_string());
				fields.insert(String::from("device_code"), device_code);
				let (ok, status, body) = post_form(XAI_TOKEN_URL, &fields, cancel).await?;
				if ok {
					return Ok(DevicePoll::Complete(credentials_from_token_response(&body, None)?));
				}
				match body.get("error").and_then(Value::as_str) {
					Some("authorization_pending") => Ok(DevicePoll::Pending),
					Some("slow_down") => Ok(DevicePoll::SlowDown(body.get("interval").and_then(Value::as_f64))),
					Some("access_denied") | Some("authorization_denied") => {
						Err(OAuthError::message("xAI device authorization was denied"))
					}
					Some("expired_token") => Err(OAuthError::message("xAI device code expired")),
					_ => Err(request_failure("device token polling", status, &body)),
				}
			})
		},
		device.interval_seconds,
		device.expires_in_seconds,
		true,
		cancel,
	)
	.await
}

pub async fn refresh(refresh_token: &str, cancel: CancellationToken) -> OAuthResult<OAuthCredential> {
	let mut fields = BTreeMap::new();
	fields.insert(String::from("grant_type"), String::from("refresh_token"));
	fields.insert(String::from("client_id"), XAI_CLIENT_ID.to_string());
	fields.insert(String::from("refresh_token"), refresh_token.to_string());
	let (ok, status, body) = post_form(XAI_TOKEN_URL, &fields, cancel).await?;
	if !ok {
		return Err(request_failure("token refresh", status, &body));
	}
	credentials_from_token_response(&body, Some(refresh_token))
}

pub fn to_auth(credential: &OAuthCredential) -> crate::auth::types::ModelAuth {
	crate::auth::types::ModelAuth {
		api_key: Some(credential.access.clone()),
		headers: None,
		base_url: None,
	}
}

pub fn extra_json() -> Value {
	json!({})
}
