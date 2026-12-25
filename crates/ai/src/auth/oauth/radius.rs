//! Port of `packages/ai/src/auth/oauth/radius.ts`.

use std::collections::BTreeMap;
use std::time::Duration;

use futures::future::BoxFuture;
use serde_json::{Value, json};
use tokio_util::sync::CancellationToken;

use crate::auth::oauth::callback_server::{
	AppOAuthRedirectOptions, authorization_code_from_redirect, catch_oauth_redirect_in_app,
};
use crate::auth::oauth::device_code::{DevicePoll, poll_oauth_device_code_flow};
use crate::auth::oauth::{
	CallbackOutcome, OAuthCallbackServerOptions, OAuthError, OAuthResult, start_oauth_callback_server,
	wait_for_callback_or_manual_input,
};
use crate::auth::types::{
	AuthEvent, AuthInteraction, AuthPrompt, AuthRedirectAccepts, AuthSelectOption, OAuthCredential,
};

pub const DEFAULT_RADIUS_GATEWAY: &str = "https://radius.pi.dev";
const CALLBACK_PORT: u16 = 1456;
const CALLBACK_PATH: &str = "/oauth/callback";
const TOKEN_EXPIRY_SKEW_MS: f64 = 60_000.0;
const OAUTH_CLIENT_ID: &str = "pi-gateway";
const OAUTH_SCOPE: &str = "gateway offline_access";
const OAUTH_DEVICE_CODE_GRANT_TYPE: &str = "urn:ietf:params:oauth:grant-type:device_code";

fn normalize_gateway(url: &str) -> OAuthResult<String> {
	let parsed =
		reqwest::Url::parse(url).map_err(|_| OAuthError::message(format!("Invalid Radius gateway URL: {url}")))?;
	if parsed.scheme() != "https" && parsed.scheme() != "http" {
		return Err(OAuthError::message(format!("Invalid Radius gateway URL: {url}")));
	}
	Ok(parsed.origin().ascii_serialization())
}

fn gateway() -> OAuthResult<String> {
	let url = crate::utils::provider_env::get_provider_env_value("RUSTY_RADIUS_GATEWAY", None)
		.unwrap_or_else(|| String::from(DEFAULT_RADIUS_GATEWAY));
	normalize_gateway(&url)
}

fn product() -> Option<String> {
	crate::utils::provider_env::get_provider_env_value("RUSTY_RADIUS_PRODUCT", None).filter(|value| !value.is_empty())
}

fn origin_of(url: &str) -> Option<String> {
	reqwest::Url::parse(url)
		.ok()
		.map(|url| url.origin().ascii_serialization())
}

async fn load_discovery(gateway: &str, cancel: CancellationToken) -> OAuthResult<String> {
	let url = format!("{gateway}/v1/oauth");
	let client = reqwest::Client::new();
	let response = tokio::select! {
		_ = cancel.cancelled() => return Err(OAuthError::Cancelled),
		result = client.get(&url).header("accept", "application/json").timeout(Duration::from_secs(30)).send() =>
			result.map_err(|error| OAuthError::message(error.to_string()))?,
	};
	if !response.status().is_success() {
		let status = response.status();
		let text = response.text().await.unwrap_or_default();
		return Err(OAuthError::message(format!(
			"Could not load Radius OAuth config from {gateway}: {status} {text}"
		)));
	}
	let data: Value = response
		.json()
		.await
		.map_err(|_| OAuthError::message(format!("Invalid Radius OAuth config from {gateway}")))?;
	let endpoint = data
		.get("authorizationEndpoint")
		.and_then(Value::as_str)
		.and_then(|value| reqwest::Url::parse(value).ok())
		.filter(|url| matches!(url.scheme(), "http" | "https"))
		.ok_or_else(|| OAuthError::message(format!("Invalid Radius OAuth config from {gateway}")))?;
	Ok(endpoint.to_string())
}

async fn request_token(
	gateway: &str,
	fields: &BTreeMap<String, String>,
	cancel: CancellationToken,
) -> OAuthResult<OAuthCredential> {
	let url = format!("{gateway}/v1/oauth/token");
	let client = reqwest::Client::new();
	let form: Vec<(&str, &str)> = fields
		.iter()
		.map(|(key, value)| (key.as_str(), value.as_str()))
		.collect();
	let response = tokio::select! {
		_ = cancel.cancelled() => return Err(OAuthError::Cancelled),
		result = client.post(&url)
			.header("accept", "application/json")
			.form(&form)
			.timeout(Duration::from_secs(30))
			.send() => result.map_err(|error| OAuthError::message(error.to_string()))?,
	};
	let status = response.status().as_u16();
	let text = response.text().await.unwrap_or_default();
	let body: Value = serde_json::from_str(&text).unwrap_or(Value::String(text.clone()));
	if !(200..300).contains(&status) {
		let error = body.get("error").and_then(Value::as_str).unwrap_or_default();
		let description = body.get("error_description").and_then(Value::as_str).unwrap_or(&text);
		let detail = if error.is_empty() {
			description.to_string()
		} else if description.is_empty() || description == text {
			error.to_string()
		} else {
			format!("{error}: {description}")
		};
		return Err(OAuthError::message(format!(
			"Radius OAuth token request failed: {status} {detail}"
		)));
	}
	let access = body
		.get("access_token")
		.and_then(Value::as_str)
		.filter(|value| !value.is_empty())
		.ok_or_else(|| OAuthError::message("Radius OAuth token response is missing access_token"))?;
	let refresh = body
		.get("refresh_token")
		.and_then(Value::as_str)
		.filter(|value| !value.is_empty())
		.ok_or_else(|| OAuthError::message("Radius OAuth token response is missing refresh_token"))?;
	let expires_in = body
		.get("expires_in")
		.and_then(Value::as_f64)
		.ok_or_else(|| OAuthError::message("Radius OAuth token response is missing expires_in"))?;
	let mut extra = serde_json::Map::new();
	if let Some(scope) = body.get("scope").and_then(Value::as_str) {
		extra.insert(String::from("scope"), json!(scope));
	}
	if let Some(gateway) = origin_of(gateway) {
		extra.insert(String::from("gateway"), json!(gateway));
	}
	Ok(OAuthCredential {
		access: access.to_string(),
		refresh: refresh.to_string(),
		expires: crate::utils::diagnostics::now_ms() as f64 + expires_in * 1000.0 - TOKEN_EXPIRY_SKEW_MS,
		extra,
	})
}

async fn login_browser(
	gateway: &str,
	authorization_endpoint: &str,
	product: Option<&str>,
	interaction: &dyn AuthInteraction,
) -> OAuthResult<OAuthCredential> {
	let (verifier, challenge) = crate::auth::oauth::pkce::generate_pkce();
	let state = crate::utils::uuid::uuidv7(None);
	let start = |port: u16| {
		start_oauth_callback_server(OAuthCallbackServerOptions {
			provider_name: String::from("Radius"),
			host: String::from("127.0.0.1"),
			port,
			path: String::from(CALLBACK_PATH),
			redirect_host: None,
			state: Some(state.clone()),
			signal: Some(interaction.signal()),
			timeout_ms: None,
		})
	};
	let caught = catch_oauth_redirect_in_app(
		interaction,
		AppOAuthRedirectOptions {
			provider_name: String::from("Radius"),
			accepts: AuthRedirectAccepts::Loopback { path: None },
			state: Some(state.clone()),
		},
	)
	.await
	.map_err(OAuthError::Message)?;
	let caught_redirect = caught.is_some();
	let callback = match caught {
		Some(callback) => callback,
		None => match start(CALLBACK_PORT).await {
			Some(callback) => callback,
			None => start(0)
				.await
				.ok_or_else(|| OAuthError::message("Could not start the Radius callback server"))?,
		},
	};
	let redirect_uri = callback.redirect_uri.clone();
	let mut query = vec![
		("response_type", "code"),
		("client_id", OAUTH_CLIENT_ID),
		("redirect_uri", redirect_uri.as_str()),
		("scope", OAUTH_SCOPE),
		("code_challenge", challenge.as_str()),
		("code_challenge_method", "S256"),
		("handoff", "url"),
		("state", state.as_str()),
	];
	if let Some(product) = product {
		query.push(("product", product));
	}
	let query: Vec<String> = query
		.iter()
		.map(|(key, value)| format!("{}={}", urlencoding::encode(key), urlencoding::encode(value)))
		.collect();
	if !caught_redirect {
		interaction.notify(AuthEvent::Progress {
			message: format!("Listening for OAuth callback on {redirect_uri}"),
		});
	}
	interaction.notify(AuthEvent::AuthUrl {
		url: format!("{authorization_endpoint}?{}", query.join("&")),
		instructions: Some(String::from("Continue in your browser.")),
	});
	let outcome = wait_for_callback_or_manual_input(
		interaction,
		Some(callback),
		"Continue in your browser. If the browser is on another machine, paste the final address from its address bar here:",
		&redirect_uri,
	)
	.await?;
	let code = match outcome {
		CallbackOutcome::Callback(code) => code,
		CallbackOutcome::Manual(input) => {
			authorization_code_from_redirect(&input, "Radius", Some(&state)).map_err(OAuthError::Message)?
		}
	};
	let mut fields = BTreeMap::new();
	fields.insert(String::from("grant_type"), String::from("authorization_code"));
	fields.insert(String::from("client_id"), String::from(OAUTH_CLIENT_ID));
	fields.insert(String::from("redirect_uri"), redirect_uri);
	fields.insert(String::from("code"), code);
	fields.insert(String::from("code_verifier"), verifier);
	request_token(gateway, &fields, interaction.signal()).await
}

struct DeviceAuthorization {
	device_code: String,
	user_code: String,
	verification_uri: String,
	expires_in: f64,
	interval: Option<f64>,
}

async fn login_device_code(
	gateway: &str,
	product: Option<&str>,
	interaction: &dyn AuthInteraction,
) -> OAuthResult<OAuthCredential> {
	let cancel = interaction.signal();
	let url = format!("{gateway}/v1/oauth/device");
	let client = reqwest::Client::new();
	let mut form = vec![("client_id", OAUTH_CLIENT_ID), ("scope", OAUTH_SCOPE)];
	if let Some(product) = product {
		form.push(("product", product));
	}
	let response = tokio::select! {
		_ = cancel.cancelled() => return Err(OAuthError::Cancelled),
		result = client.post(&url).header("accept", "application/json").form(&form).timeout(Duration::from_secs(30)).send() =>
			result.map_err(|error| OAuthError::message(error.to_string()))?,
	};
	let status = response.status();
	let text = response.text().await.unwrap_or_default();
	if !status.is_success() {
		return Err(OAuthError::message(format!(
			"Radius OAuth device authorization failed: {} {text}",
			status.as_u16()
		)));
	}
	let data: Value = serde_json::from_str(&text)
		.map_err(|_| OAuthError::message("Radius OAuth device authorization response is missing required fields"))?;
	let field = |name: &str| data.get(name).and_then(Value::as_str).map(str::to_string);
	let (Some(device_code), Some(user_code), Some(verification_uri), Some(expires_in)) = (
		field("device_code"),
		field("user_code"),
		field("verification_uri"),
		data.get("expires_in").and_then(Value::as_f64),
	) else {
		return Err(OAuthError::message(
			"Radius OAuth device authorization response is missing required fields",
		));
	};
	let verification_uri = reqwest::Url::parse(&verification_uri)
		.ok()
		.filter(|url| matches!(url.scheme(), "http" | "https"))
		.ok_or_else(|| OAuthError::message("Untrusted verification_uri in Radius OAuth device authorization response"))?
		.to_string();
	let device = DeviceAuthorization {
		device_code,
		user_code,
		verification_uri,
		expires_in,
		interval: data.get("interval").and_then(Value::as_f64),
	};
	interaction.notify(AuthEvent::DeviceCode {
		open_browser_on_confirm: None,
		copy_code_on_confirm: None,
		user_code: device.user_code.clone(),
		verification_uri: device.verification_uri.clone(),
		interval_seconds: device.interval,
		expires_in_seconds: device.expires_in,
	});
	let device_code = device.device_code.clone();
	let gateway = gateway.to_string();
	let poll_cancel = cancel.clone();
	poll_oauth_device_code_flow(
		move || -> BoxFuture<'static, OAuthResult<DevicePoll<OAuthCredential>>> {
			let device_code = device_code.clone();
			let gateway = gateway.clone();
			let cancel = poll_cancel.clone();
			Box::pin(async move {
				let mut fields = BTreeMap::new();
				fields.insert(String::from("grant_type"), String::from(OAUTH_DEVICE_CODE_GRANT_TYPE));
				fields.insert(String::from("client_id"), String::from(OAUTH_CLIENT_ID));
				fields.insert(String::from("device_code"), device_code);
				match request_token(&gateway, &fields, cancel).await {
					Ok(credentials) => Ok(DevicePoll::Complete(credentials)),
					Err(OAuthError::Message(message)) => {
						if message.contains("authorization_pending") {
							Ok(DevicePoll::Pending)
						} else if message.contains("slow_down") {
							Ok(DevicePoll::SlowDown(None))
						} else if message.contains("expired_token") {
							Err(OAuthError::message("Device authorization expired."))
						} else if message.contains("access_denied") {
							Err(OAuthError::message("Device authorization was denied."))
						} else {
							Err(OAuthError::message(message))
						}
					}
					Err(error) => Err(error),
				}
			})
		},
		device.interval,
		device.expires_in,
		false,
		cancel,
	)
	.await
}

pub async fn login(interaction: &dyn AuthInteraction) -> OAuthResult<OAuthCredential> {
	let gateway = gateway()?;
	let product = product();
	let method = interaction
		.prompt(AuthPrompt::Select {
			signal: None,
			message: String::from("Sign in to Radius:"),
			options: vec![
				AuthSelectOption {
					id: String::from("browser"),
					label: String::from("Sign in with browser (recommended)"),
					description: None,
				},
				AuthSelectOption {
					id: String::from("device-code"),
					label: String::from("Sign in with device code (when signing in from another device)"),
					description: None,
				},
			],
			default: Some(String::from("browser")),
		})
		.await
		.map_err(OAuthError::Message)?;
	match method.as_str() {
		"device-code" => login_device_code(&gateway, product.as_deref(), interaction).await,
		"browser" => {
			let endpoint = load_discovery(&gateway, interaction.signal()).await?;
			login_browser(&gateway, &endpoint, product.as_deref(), interaction).await
		}
		other => Err(OAuthError::message(format!("Unknown Radius sign-in method: {other}"))),
	}
}

pub async fn refresh(credential: &OAuthCredential, cancel: CancellationToken) -> OAuthResult<OAuthCredential> {
	let gateway = gateway()?;
	if let Some(origin) = credential.extra.get("gateway").and_then(Value::as_str) {
		if origin_of(&gateway).as_deref() != Some(origin) {
			return Err(OAuthError::message(
				"Stored Radius credential belongs to another gateway; sign in again",
			));
		}
	}
	let mut fields = BTreeMap::new();
	fields.insert(String::from("grant_type"), String::from("refresh_token"));
	fields.insert(String::from("client_id"), String::from(OAUTH_CLIENT_ID));
	fields.insert(String::from("refresh_token"), credential.refresh.clone());
	request_token(&gateway, &fields, cancel).await
}

#[cfg(test)]
mod tests {
	use super::*;

	#[test]
	fn gateway_is_normalized_to_origin() {
		assert_eq!(
			normalize_gateway("https://radius.example.com/some/path?x=1").unwrap(),
			"https://radius.example.com"
		);
		assert!(normalize_gateway("ftp://radius.example.com").is_err());
		assert!(normalize_gateway("not a url").is_err());
	}
}
