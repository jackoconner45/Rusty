//! Port of `packages/ai/src/auth/oauth/github-copilot.ts` (device flow + Copilot token exchange).

#![allow(
	clippy::collapsible_if,
	clippy::type_complexity,
	clippy::extend_with_drain,
	clippy::large_enum_variant,
	clippy::manual_map,
	clippy::unnecessary_filter_map
)]

use std::time::Duration;

use serde_json::Value;
use tokio_util::sync::CancellationToken;

use crate::auth::oauth::{OAuthError, OAuthResult};
use crate::auth::types::{AuthEvent, AuthInteraction, AuthPrompt, OAuthCredential};

const CLIENT_ID: &str = "Iv1.b507a08c87ecfe98";
const COPILOT_HEADERS: [(&str, &str); 4] = [
	("User-Agent", "GitHubCopilotChat/0.35.0"),
	("Editor-Version", "vscode/1.107.0"),
	("Editor-Plugin-Version", "copilot-chat/0.35.0"),
	("Copilot-Integration-Id", "vscode-chat"),
];

struct DeviceCode {
	device_code: String,
	user_code: String,
	verification_uri: String,
	interval: Option<f64>,
	expires_in: f64,
}

fn normalize_domain(input: &str) -> Option<String> {
	let trimmed = input.trim();
	if trimmed.is_empty() {
		return None;
	}
	let with_scheme = if trimmed.contains("://") {
		trimmed.to_string()
	} else {
		format!("https://{trimmed}")
	};
	reqwest::Url::parse(&with_scheme)
		.ok()
		.and_then(|url| url.host_str().map(str::to_string))
}

fn get_urls(domain: &str) -> (String, String, String) {
	(
		format!("https://{domain}/login/device/code"),
		format!("https://{domain}/login/oauth/access_token"),
		format!("https://api.{domain}/copilot_internal/v2/token"),
	)
}

fn trusted_http_url(value: &str) -> Option<String> {
	let url = reqwest::Url::parse(value).ok()?;
	if matches!(url.scheme(), "http" | "https") {
		Some(url.to_string())
	} else {
		None
	}
}

async fn start_device_flow(domain: &str, cancel: CancellationToken) -> OAuthResult<DeviceCode> {
	let (device_code_url, _, _) = get_urls(domain);
	let client = reqwest::Client::new();
	let response = tokio::select! {
		_ = cancel.cancelled() => return Err(OAuthError::Cancelled),
		result = client.post(&device_code_url)
			.header("Accept", "application/json")
			.header("User-Agent", "GitHubCopilotChat/0.35.0")
			.form(&[("client_id", CLIENT_ID), ("scope", "read:user")])
			.timeout(Duration::from_secs(30))
			.send() => result.map_err(|error| OAuthError::message(error.to_string()))?,
	};
	if !response.status().is_success() {
		let status = response.status();
		let text = response.text().await.unwrap_or_default();
		return Err(OAuthError::message(format!("{status}: {text}")));
	}
	let data: Value = response
		.json()
		.await
		.map_err(|_| OAuthError::message("Invalid device code response"))?;
	let device_code = data.get("device_code").and_then(Value::as_str).map(str::to_string);
	let user_code = data.get("user_code").and_then(Value::as_str).map(str::to_string);
	let verification_uri = data.get("verification_uri").and_then(Value::as_str).map(str::to_string);
	let expires_in = data.get("expires_in").and_then(Value::as_f64);
	let interval = data.get("interval").and_then(Value::as_f64);
	let (Some(device_code), Some(user_code), Some(verification_uri), Some(expires_in)) =
		(device_code, user_code, verification_uri, expires_in)
	else {
		return Err(OAuthError::message("Invalid device code response fields"));
	};
	let verification_uri = trusted_http_url(&verification_uri)
		.ok_or_else(|| OAuthError::message("Untrusted verification_uri in device code response"))?;
	Ok(DeviceCode {
		device_code,
		user_code,
		verification_uri,
		interval,
		expires_in,
	})
}

async fn poll_for_access_token(domain: &str, device: &DeviceCode, cancel: CancellationToken) -> OAuthResult<String> {
	let (_, access_token_url, _) = get_urls(domain);
	let mut interval = device.interval.unwrap_or(5.0).max(1.0);
	let deadline = tokio::time::Instant::now() + Duration::from_secs_f64(device.expires_in);
	// GitHub rejects a poll sent before the first interval elapses.
	tokio::select! {
		_ = cancel.cancelled() => return Err(OAuthError::Cancelled),
		_ = tokio::time::sleep(Duration::from_secs_f64(interval)) => {}
	}
	let client = reqwest::Client::new();
	loop {
		if tokio::time::Instant::now() >= deadline {
			return Err(OAuthError::message("Device code expired"));
		}
		let response = tokio::select! {
			_ = cancel.cancelled() => return Err(OAuthError::Cancelled),
			result = client.post(&access_token_url)
				.header("Accept", "application/json")
				.header("User-Agent", "GitHubCopilotChat/0.35.0")
				.form(&[
					("client_id", CLIENT_ID),
					("device_code", device.device_code.as_str()),
					("grant_type", "urn:ietf:params:oauth:grant-type:device_code"),
				])
				.timeout(Duration::from_secs(30))
				.send() => result.map_err(|error| OAuthError::message(error.to_string()))?,
		};
		let data: Value = response
			.json()
			.await
			.map_err(|_| OAuthError::message("Invalid device token response"))?;
		if let Some(access_token) = data.get("access_token").and_then(Value::as_str) {
			return Ok(access_token.to_string());
		}
		match data.get("error").and_then(Value::as_str) {
			Some("authorization_pending") => {}
			Some("slow_down") => {
				interval = data.get("interval").and_then(Value::as_f64).unwrap_or(interval + 5.0);
			}
			Some(error) => {
				let description = data
					.get("error_description")
					.and_then(Value::as_str)
					.map(|description| format!(": {description}"))
					.unwrap_or_default();
				return Err(OAuthError::message(format!("Device flow failed: {error}{description}")));
			}
			None => return Err(OAuthError::message("Invalid device token response")),
		}
		tokio::select! {
			_ = cancel.cancelled() => return Err(OAuthError::Cancelled),
			_ = tokio::time::sleep(Duration::from_secs_f64(interval)) => {}
		}
	}
}

pub async fn refresh(
	github_token: &str,
	enterprise_domain: Option<&str>,
	cancel: CancellationToken,
) -> OAuthResult<OAuthCredential> {
	let domain = enterprise_domain.unwrap_or("github.com");
	let (_, _, copilot_token_url) = get_urls(domain);
	let client = reqwest::Client::new();
	let mut request = client
		.get(&copilot_token_url)
		.header("Accept", "application/json")
		.header("Authorization", format!("Bearer {github_token}"));
	for (name, value) in COPILOT_HEADERS {
		request = request.header(name, value);
	}
	let response = tokio::select! {
		_ = cancel.cancelled() => return Err(OAuthError::Cancelled),
		result = request.timeout(Duration::from_secs(30)).send() => result.map_err(|error| OAuthError::message(error.to_string()))?,
	};
	if !response.status().is_success() {
		let status = response.status();
		let text = response.text().await.unwrap_or_default();
		return Err(OAuthError::message(format!("{status}: {text}")));
	}
	let data: Value = response
		.json()
		.await
		.map_err(|_| OAuthError::message("Invalid Copilot token response"))?;
	let token = data
		.get("token")
		.and_then(Value::as_str)
		.ok_or_else(|| OAuthError::message("Invalid Copilot token response fields"))?;
	let expires_at = data
		.get("expires_at")
		.and_then(Value::as_f64)
		.ok_or_else(|| OAuthError::message("Invalid Copilot token response fields"))?;
	let mut extra = serde_json::Map::new();
	if let Some(domain) = enterprise_domain {
		extra.insert(String::from("enterpriseUrl"), serde_json::json!(domain));
	}
	Ok(OAuthCredential {
		refresh: github_token.to_string(),
		access: token.to_string(),
		expires: expires_at * 1000.0 - 5.0 * 60.0 * 1000.0,
		extra,
	})
}

pub async fn login(interaction: &dyn AuthInteraction) -> OAuthResult<OAuthCredential> {
	let input = interaction
		.prompt(AuthPrompt::ManualCode {
			signal: None,
			message: String::from("GitHub Enterprise URL/domain (blank for github.com)"),
			placeholder: String::from("company.ghe.com"),
		})
		.await
		.map_err(OAuthError::Message)?;
	let trimmed = input.trim().to_string();
	let enterprise_domain = normalize_domain(&input);
	if !trimmed.is_empty() && enterprise_domain.is_none() {
		return Err(OAuthError::message("Invalid GitHub Enterprise URL/domain"));
	}
	let domain = enterprise_domain.clone().unwrap_or_else(|| String::from("github.com"));
	let cancel = interaction.signal();
	let device = start_device_flow(&domain, cancel.clone()).await?;
	interaction.notify(AuthEvent::DeviceCode {
		open_browser_on_confirm: None,
		copy_code_on_confirm: None,
		user_code: device.user_code.clone(),
		verification_uri: device.verification_uri.clone(),
		interval_seconds: device.interval,
		expires_in_seconds: device.expires_in,
	});
	let github_access_token = poll_for_access_token(&domain, &device, cancel.clone()).await?;
	refresh(&github_access_token, enterprise_domain.as_deref(), cancel).await
}
