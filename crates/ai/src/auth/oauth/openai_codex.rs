//! Port of `packages/ai/src/auth/oauth/openai-codex.ts`.

use std::time::Duration;

use base64::Engine;
use futures::future::BoxFuture;
use rand::RngCore;
use serde_json::{Value, json};
use tokio_util::sync::CancellationToken;

use crate::auth::oauth::device_code::{DevicePoll, poll_oauth_device_code_flow};
use crate::auth::oauth::{
	CallbackOutcome, OAuthCallbackServerOptions, OAuthError, OAuthResult, parse_authorization_input,
	start_oauth_callback_server, wait_for_callback_or_manual_input,
};
use crate::auth::types::{AuthEvent, AuthInteraction, AuthPrompt, AuthSelectOption, OAuthCredential};

const CLIENT_ID: &str = "app_EMoamEEZ73f0CkXaXp7hrann";
const AUTHORIZE_URL: &str = "https://auth.openai.com/oauth/authorize";
const TOKEN_URL: &str = "https://auth.openai.com/oauth/token";
const REDIRECT_URI: &str = "http://localhost:1455/auth/callback";
const DEVICE_USER_CODE_URL: &str = "https://auth.openai.com/api/accounts/deviceauth/usercode";
const DEVICE_TOKEN_URL: &str = "https://auth.openai.com/api/accounts/deviceauth/token";
const DEVICE_VERIFICATION_URI: &str = "https://auth.openai.com/codex/device";
const DEVICE_REDIRECT_URI: &str = "https://auth.openai.com/deviceauth/callback";
const DEVICE_CODE_TIMEOUT_SECONDS: f64 = 15.0 * 60.0;
const SCOPE: &str = "openid profile email offline_access";
const JWT_CLAIM_PATH: &str = "https://api.openai.com/auth";

fn create_state() -> String {
	let mut bytes = [0u8; 16];
	rand::rng().fill_bytes(&mut bytes);
	bytes.iter().map(|byte| format!("{byte:02x}")).collect()
}

fn decode_jwt(token: &str) -> Option<Value> {
	let mut parts = token.split('.');
	let _header = parts.next()?;
	let payload = parts.next()?;
	if parts.next().is_none() || parts.next().is_some() {
		return None;
	}
	let decoded = base64::engine::general_purpose::URL_SAFE_NO_PAD.decode(payload).ok()?;
	serde_json::from_slice(&decoded).ok()
}

fn get_account_id(access_token: &str) -> Option<String> {
	decode_jwt(access_token)?
		.get(JWT_CLAIM_PATH)?
		.get("chatgpt_account_id")?
		.as_str()
		.filter(|id| !id.is_empty())
		.map(str::to_string)
}

async fn read_token_response(response: reqwest::Response, operation: &str) -> OAuthResult<OAuthCredential> {
	let status = response.status();
	let text = response
		.text()
		.await
		.map_err(|error| OAuthError::message(error.to_string()))?;
	if !status.is_success() {
		return Err(OAuthError::message(format!(
			"OpenAI Codex token {operation} failed ({}): {text}",
			status.as_u16()
		)));
	}
	let json: Value = serde_json::from_str(&text).map_err(|_| {
		OAuthError::message(format!(
			"OpenAI Codex token {operation} response missing fields: {text}"
		))
	})?;
	let access = json.get("access_token").and_then(Value::as_str).ok_or_else(|| {
		OAuthError::message(format!(
			"OpenAI Codex token {operation} response missing fields: {text}"
		))
	})?;
	let refresh = json.get("refresh_token").and_then(Value::as_str).ok_or_else(|| {
		OAuthError::message(format!(
			"OpenAI Codex token {operation} response missing fields: {text}"
		))
	})?;
	let expires_in = json.get("expires_in").and_then(Value::as_f64).ok_or_else(|| {
		OAuthError::message(format!(
			"OpenAI Codex token {operation} response missing fields: {text}"
		))
	})?;
	credentials_from_token(
		access,
		refresh,
		crate::utils::diagnostics::now_ms() as f64 + expires_in * 1000.0,
	)
}

fn credentials_from_token(access: &str, refresh: &str, expires: f64) -> OAuthResult<OAuthCredential> {
	let account_id =
		get_account_id(access).ok_or_else(|| OAuthError::message("Failed to extract accountId from token"))?;
	let mut extra = serde_json::Map::new();
	extra.insert(String::from("accountId"), json!(account_id));
	Ok(OAuthCredential {
		access: access.to_string(),
		refresh: refresh.to_string(),
		expires,
		extra,
	})
}

async fn exchange_authorization_code(
	code: &str,
	verifier: &str,
	redirect_uri: &str,
	cancel: CancellationToken,
) -> OAuthResult<OAuthCredential> {
	let client = reqwest::Client::new();
	let response = tokio::select! {
		_ = cancel.cancelled() => return Err(OAuthError::Cancelled),
		result = client.post(TOKEN_URL)
			.form(&[
				("grant_type", "authorization_code"),
				("client_id", CLIENT_ID),
				("code", code),
				("code_verifier", verifier),
				("redirect_uri", redirect_uri),
			])
			.timeout(Duration::from_secs(30))
			.send() => result.map_err(|error| OAuthError::message(error.to_string()))?,
	};
	read_token_response(response, "exchange").await
}

pub async fn refresh(refresh_token: &str, cancel: CancellationToken) -> OAuthResult<OAuthCredential> {
	let client = reqwest::Client::new();
	let response = tokio::select! {
		_ = cancel.cancelled() => return Err(OAuthError::Cancelled),
		result = client.post(TOKEN_URL)
			.form(&[
				("grant_type", "refresh_token"),
				("refresh_token", refresh_token),
				("client_id", CLIENT_ID),
			])
			.timeout(Duration::from_secs(30))
			.send() => result.map_err(|error| OAuthError::message(error.to_string()))?,
	};
	read_token_response(response, "refresh").await
}

struct DeviceAuthInfo {
	device_auth_id: String,
	user_code: String,
	interval_seconds: f64,
}

async fn start_device_auth(cancel: CancellationToken) -> OAuthResult<DeviceAuthInfo> {
	let client = reqwest::Client::new();
	let response = tokio::select! {
		_ = cancel.cancelled() => return Err(OAuthError::Cancelled),
		result = client.post(DEVICE_USER_CODE_URL)
			.header("content-type", "application/json")
			.body(json!({ "client_id": CLIENT_ID }).to_string())
			.timeout(Duration::from_secs(30))
			.send() => result.map_err(|error| OAuthError::message(error.to_string()))?,
	};
	let status = response.status();
	if !status.is_success() {
		if status.as_u16() == 404 {
			return Err(OAuthError::message(
				"OpenAI Codex device code login is not enabled for this server. Use browser login or verify the server URL.",
			));
		}
		let body = response.text().await.unwrap_or_default();
		return Err(OAuthError::message(format!(
			"OpenAI Codex device code request failed with status {}{}",
			status.as_u16(),
			if body.is_empty() {
				String::new()
			} else {
				format!(": {body}")
			}
		)));
	}
	let json: Value = response
		.json()
		.await
		.map_err(|error| OAuthError::message(format!("Invalid OpenAI Codex device code response: {error}")))?;
	let device_auth_id = json.get("device_auth_id").and_then(Value::as_str).map(str::to_string);
	let user_code = json.get("user_code").and_then(Value::as_str).map(str::to_string);
	let interval = match json.get("interval") {
		Some(Value::String(value)) => value.trim().parse::<f64>().ok(),
		Some(Value::Number(value)) => value.as_f64(),
		_ => None,
	};
	let (Some(device_auth_id), Some(user_code), Some(interval_seconds)) = (device_auth_id, user_code, interval) else {
		return Err(OAuthError::message(format!(
			"Invalid OpenAI Codex device code response: {json}"
		)));
	};
	Ok(DeviceAuthInfo {
		device_auth_id,
		user_code,
		interval_seconds,
	})
}

struct DeviceTokenSuccess {
	authorization_code: String,
	code_verifier: String,
}

async fn poll_device_auth(device: &DeviceAuthInfo, cancel: CancellationToken) -> OAuthResult<DeviceTokenSuccess> {
	let device_auth_id = device.device_auth_id.clone();
	let user_code = device.user_code.clone();
	let poll_cancel = cancel.clone();
	poll_oauth_device_code_flow(
		move || -> BoxFuture<'static, OAuthResult<DevicePoll<DeviceTokenSuccess>>> {
			let device_auth_id = device_auth_id.clone();
			let user_code = user_code.clone();
			let cancel = poll_cancel.clone();
			Box::pin(async move {
				let client = reqwest::Client::new();
				let response = tokio::select! {
					_ = cancel.cancelled() => return Err(OAuthError::Cancelled),
					result = client.post(DEVICE_TOKEN_URL)
						.header("content-type", "application/json")
						.body(json!({ "device_auth_id": device_auth_id, "user_code": user_code }).to_string())
						.timeout(Duration::from_secs(30))
						.send() => result.map_err(|error| OAuthError::message(error.to_string()))?,
				};
				let status = response.status();
				if status.is_success() {
					let json: Value = response
						.json()
						.await
						.map_err(|error| OAuthError::message(error.to_string()))?;
					let authorization_code = json.get("authorization_code").and_then(Value::as_str);
					let code_verifier = json.get("code_verifier").and_then(Value::as_str);
					return match (authorization_code, code_verifier) {
						(Some(authorization_code), Some(code_verifier)) => {
							Ok(DevicePoll::Complete(DeviceTokenSuccess {
								authorization_code: authorization_code.to_string(),
								code_verifier: code_verifier.to_string(),
							}))
						}
						_ => Err(OAuthError::message(format!(
							"Invalid OpenAI Codex device auth token response: {json}"
						))),
					};
				}
				if status.as_u16() == 403 || status.as_u16() == 404 {
					return Ok(DevicePoll::Pending);
				}
				let body = response.text().await.unwrap_or_default();
				let error_code = serde_json::from_str::<Value>(&body)
					.ok()
					.and_then(|json| {
						json.get("error").map(|error| match error {
							Value::String(code) => code.clone(),
							Value::Object(object) => object
								.get("code")
								.and_then(Value::as_str)
								.unwrap_or_default()
								.to_string(),
							_ => String::new(),
						})
					})
					.unwrap_or_default();
				if error_code == "deviceauth_authorization_pending" {
					return Ok(DevicePoll::Pending);
				}
				if error_code == "slow_down" {
					return Ok(DevicePoll::SlowDown(None));
				}
				Err(OAuthError::message(format!(
					"OpenAI Codex device auth failed with status {}{}",
					status.as_u16(),
					if body.is_empty() {
						String::new()
					} else {
						format!(": {body}")
					}
				)))
			})
		},
		Some(device.interval_seconds),
		DEVICE_CODE_TIMEOUT_SECONDS,
		false,
		cancel,
	)
	.await
}

async fn login_device_code(interaction: &dyn AuthInteraction) -> OAuthResult<OAuthCredential> {
	let cancel = interaction.signal();
	let device = start_device_auth(cancel.clone()).await?;
	interaction.notify(AuthEvent::DeviceCode {
		open_browser_on_confirm: None,
		copy_code_on_confirm: None,
		user_code: device.user_code.clone(),
		verification_uri: String::from(DEVICE_VERIFICATION_URI),
		interval_seconds: Some(device.interval_seconds),
		expires_in_seconds: DEVICE_CODE_TIMEOUT_SECONDS,
	});
	let code = poll_device_auth(&device, cancel.clone()).await?;
	exchange_authorization_code(
		&code.authorization_code,
		&code.code_verifier,
		DEVICE_REDIRECT_URI,
		cancel,
	)
	.await
}

async fn login_browser(interaction: &dyn AuthInteraction, agent_name: Option<&str>) -> OAuthResult<OAuthCredential> {
	let (verifier, challenge) = crate::auth::oauth::pkce::generate_pkce();
	let state = create_state();
	let query = [
		("response_type", "code"),
		("client_id", CLIENT_ID),
		("redirect_uri", REDIRECT_URI),
		("scope", SCOPE),
		("code_challenge", challenge.as_str()),
		("code_challenge_method", "S256"),
		("state", state.as_str()),
		("id_token_add_organizations", "true"),
		("codex_cli_simplified_flow", "true"),
		("originator", agent_name.unwrap_or("rusty")),
	]
	.iter()
	.map(|(key, value)| format!("{}={}", urlencoding::encode(key), urlencoding::encode(value)))
	.collect::<Vec<_>>()
	.join("&");
	let callback = start_oauth_callback_server(OAuthCallbackServerOptions {
		provider_name: String::from("OpenAI"),
		host: crate::utils::provider_env::get_provider_env_value("RUSTY_OAUTH_CALLBACK_HOST", None)
			.unwrap_or_else(|| String::from("127.0.0.1")),
		port: 1455,
		path: String::from("/auth/callback"),
		redirect_host: None,
		state: Some(state.clone()),
		signal: Some(interaction.signal()),
		timeout_ms: None,
	})
	.await;
	interaction.notify(AuthEvent::AuthUrl {
		url: format!("{AUTHORIZE_URL}?{query}"),
		instructions: Some(String::from("A browser window should open. Complete login to finish.")),
	});
	let outcome = wait_for_callback_or_manual_input(
		interaction,
		callback,
		"Complete login in your browser, or paste the authorization code / redirect URL here:",
		REDIRECT_URI,
	)
	.await?;
	let code = match outcome {
		CallbackOutcome::Callback(code) => code,
		CallbackOutcome::Manual(input) => {
			let (code, parsed_state) = parse_authorization_input(&input);
			if let Some(parsed_state) = parsed_state {
				if parsed_state != state {
					return Err(OAuthError::message("State mismatch"));
				}
			}
			code.ok_or_else(|| OAuthError::message("Missing authorization code"))?
		}
	};
	exchange_authorization_code(&code, &verifier, REDIRECT_URI, interaction.signal()).await
}

pub async fn login(interaction: &dyn AuthInteraction) -> OAuthResult<OAuthCredential> {
	let method = interaction
		.prompt(AuthPrompt::Select {
			signal: None,
			message: String::from("Select OpenAI Codex login method:"),
			options: vec![
				AuthSelectOption {
					id: String::from("browser"),
					label: String::from("Browser login (default)"),
					description: None,
				},
				AuthSelectOption {
					id: String::from("device_code"),
					label: String::from("Device code login (headless)"),
					description: None,
				},
			],
			default: Some(String::from("browser")),
		})
		.await
		.map_err(OAuthError::Message)?;
	match method.as_str() {
		"device_code" => login_device_code(interaction).await,
		"browser" => login_browser(interaction, None).await,
		other => Err(OAuthError::message(format!(
			"Unknown OpenAI Codex login method: {other}"
		))),
	}
}
