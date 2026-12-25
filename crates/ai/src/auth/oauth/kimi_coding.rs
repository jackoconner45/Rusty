//! Port of `packages/ai/src/auth/oauth/kimi-coding.ts`.

use std::collections::BTreeMap;
use std::time::Duration;

use futures::future::BoxFuture;
use serde_json::Value;
use tokio_util::sync::CancellationToken;

use crate::auth::oauth::device_code::{DevicePoll, poll_oauth_device_code_flow};
use crate::auth::oauth::{OAuthError, OAuthResult};
use crate::auth::types::{AuthEvent, AuthInteraction, OAuthCredential};
use crate::utils::provider_env::get_provider_env_value;

const CLIENT_ID: &str = "17e5f671-d194-4dfb-9706-5516cb48c098";
const DEFAULT_OAUTH_HOST: &str = "https://auth.kimi.com";
const DEVICE_CODE_TIMEOUT_SECONDS: f64 = 15.0 * 60.0;
const DEFAULT_POLL_INTERVAL_SECONDS: f64 = 5.0;

fn oauth_host() -> String {
	let override_host = get_provider_env_value("KIMI_CODE_OAUTH_HOST", None)
		.or_else(|| get_provider_env_value("KIMI_OAUTH_HOST", None));
	override_host
		.unwrap_or_else(|| String::from(DEFAULT_OAUTH_HOST))
		.trim_end_matches('/')
		.to_string()
}

struct DeviceAuthorization {
	device_code: String,
	user_code: String,
	verification_uri: String,
	verification_uri_complete: String,
	interval_seconds: f64,
	expires_in_seconds: f64,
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

fn token_from_json(json: &Value, operation: &str) -> OAuthResult<OAuthCredential> {
	let access = json.get("access_token").and_then(Value::as_str);
	let refresh = json.get("refresh_token").and_then(Value::as_str);
	let expires_in = json.get("expires_in").and_then(Value::as_f64);
	let (Some(access), Some(refresh), Some(expires_in)) = (access, refresh, expires_in) else {
		return Err(OAuthError::message(format!(
			"Kimi Code token {operation} response missing fields: {json}"
		)));
	};
	if !expires_in.is_finite() || expires_in <= 0.0 {
		return Err(OAuthError::message(format!(
			"Kimi Code token {operation} response missing fields: {json}"
		)));
	}
	Ok(OAuthCredential {
		access: access.to_string(),
		refresh: refresh.to_string(),
		expires: crate::utils::diagnostics::now_ms() as f64 + expires_in * 1000.0,
		extra: serde_json::Map::new(),
	})
}

async fn start_device_authorization(host: &str, cancel: CancellationToken) -> OAuthResult<DeviceAuthorization> {
	let url = format!("{host}/api/oauth/device_authorization");
	let (ok, status, json) = post_form(&url, &[("client_id", CLIENT_ID)], cancel).await?;
	if !ok {
		return Err(OAuthError::message(format!(
			"Kimi Code device authorization failed with status {status}: {json}"
		)));
	}
	let device_code = json.get("device_code").and_then(Value::as_str);
	let user_code = json.get("user_code").and_then(Value::as_str);
	let verification_uri = json.get("verification_uri").and_then(Value::as_str);
	let verification_uri_complete = json.get("verification_uri_complete").and_then(Value::as_str);
	let (Some(device_code), Some(user_code), Some(verification_uri), Some(verification_uri_complete)) =
		(device_code, user_code, verification_uri, verification_uri_complete)
	else {
		return Err(OAuthError::message(format!(
			"Invalid Kimi Code device authorization response: {json}"
		)));
	};
	Ok(DeviceAuthorization {
		device_code: device_code.to_string(),
		user_code: user_code.to_string(),
		verification_uri: verification_uri.to_string(),
		verification_uri_complete: verification_uri_complete.to_string(),
		interval_seconds: json
			.get("interval")
			.and_then(Value::as_f64)
			.filter(|value| value.is_finite() && *value > 0.0)
			.unwrap_or(DEFAULT_POLL_INTERVAL_SECONDS),
		expires_in_seconds: json
			.get("expires_in")
			.and_then(Value::as_f64)
			.filter(|value| value.is_finite() && *value > 0.0)
			.unwrap_or(DEVICE_CODE_TIMEOUT_SECONDS),
	})
}

async fn poll_for_token(
	host: &str,
	device: &DeviceAuthorization,
	cancel: CancellationToken,
) -> OAuthResult<OAuthCredential> {
	let url = format!("{host}/api/oauth/token");
	let device_code = device.device_code.clone();
	let poll_cancel = cancel.clone();
	poll_oauth_device_code_flow(
		move || -> BoxFuture<'static, OAuthResult<DevicePoll<OAuthCredential>>> {
			let url = url.clone();
			let device_code = device_code.clone();
			let cancel = poll_cancel.clone();
			Box::pin(async move {
				let (ok, status, json) = post_form(
					&url,
					&[
						("client_id", CLIENT_ID),
						("device_code", device_code.as_str()),
						("grant_type", "urn:ietf:params:oauth:grant-type:device_code"),
					],
					cancel,
				)
				.await?;
				if ok {
					return Ok(DevicePoll::Complete(token_from_json(&json, "device")?));
				}
				match json.get("error").and_then(Value::as_str) {
					Some("authorization_pending") => Ok(DevicePoll::Pending),
					Some("slow_down") => Ok(DevicePoll::SlowDown(json.get("interval").and_then(Value::as_f64))),
					Some("access_denied") => Err(OAuthError::message("Kimi Code login was denied")),
					Some("expired_token") => Err(OAuthError::message("Kimi Code device code expired")),
					_ => Err(OAuthError::message(format!(
						"Kimi Code device token request failed with status {status}: {json}"
					))),
				}
			})
		},
		Some(device.interval_seconds),
		device.expires_in_seconds,
		false,
		cancel,
	)
	.await
}

pub async fn login(interaction: &dyn AuthInteraction) -> OAuthResult<OAuthCredential> {
	let host = oauth_host();
	let cancel = interaction.signal();
	let device = start_device_authorization(&host, cancel.clone()).await?;
	interaction.notify(AuthEvent::DeviceCode {
		open_browser_on_confirm: None,
		copy_code_on_confirm: None,
		user_code: device.user_code.clone(),
		verification_uri: device.verification_uri_complete.clone(),
		interval_seconds: Some(device.interval_seconds),
		expires_in_seconds: device.expires_in_seconds,
	});
	let _ = device.verification_uri;
	poll_for_token(&host, &device, cancel).await
}

pub async fn refresh(refresh_token: &str, cancel: CancellationToken) -> OAuthResult<OAuthCredential> {
	let url = format!("{}/api/oauth/token", oauth_host());
	let mut last_error = None;
	for attempt in 0..3 {
		let (ok, status, json) = post_form(
			&url,
			&[
				("grant_type", "refresh_token"),
				("client_id", CLIENT_ID),
				("refresh_token", refresh_token),
			],
			cancel.clone(),
		)
		.await?;
		if ok {
			return token_from_json(&json, "refresh");
		}
		last_error = Some(OAuthError::message(format!(
			"Kimi Code token refresh failed with status {status}: {json}"
		)));
		if attempt < 2 {
			tokio::time::sleep(Duration::from_millis(500 * 2u64.pow(attempt))).await;
		}
	}
	Err(last_error.unwrap_or_else(|| OAuthError::message("Kimi Code token refresh failed")))
}

pub fn to_auth(credential: &OAuthCredential) -> crate::auth::types::ModelAuth {
	let mut headers = BTreeMap::new();
	headers.insert(
		String::from("Authorization"),
		Some(format!("Bearer {}", credential.access)),
	);
	crate::auth::types::ModelAuth {
		api_key: None,
		headers: Some(headers),
		base_url: None,
	}
}
