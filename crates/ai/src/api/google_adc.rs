//! Application Default Credentials for Google Vertex AI (service account, gcloud ADC, GCE metadata).

use std::path::PathBuf;
use std::time::{SystemTime, UNIX_EPOCH};

use base64::Engine;
use base64::engine::general_purpose::{STANDARD, URL_SAFE_NO_PAD};
use ring::rand::SystemRandom;
use ring::signature::{RSA_PKCS1_SHA256, RsaKeyPair};
use serde_json::Value;
use tokio_util::sync::CancellationToken;

use crate::types::StreamOptions;
use crate::utils::provider_env::get_provider_env_value;

const CLOUD_PLATFORM_SCOPE: &str = "https://www.googleapis.com/auth/cloud-platform";
const DEFAULT_TOKEN_URI: &str = "https://oauth2.googleapis.com/token";
const METADATA_TIMEOUT_MS: u64 = 3_000;

fn adc_error(message: impl Into<String>) -> String {
	format!("Vertex AI Application Default Credentials failed: {}", message.into())
}

fn credentials_path(env: Option<&crate::types::ProviderEnv>) -> Result<PathBuf, String> {
	if let Some(path) = get_provider_env_value("GOOGLE_APPLICATION_CREDENTIALS", env) {
		return Ok(PathBuf::from(path));
	}
	let home = std::env::var("HOME").map_err(|_| adc_error("no home directory for gcloud ADC credentials"))?;
	Ok(PathBuf::from(home).join(".config/gcloud/application_default_credentials.json"))
}

fn form_encode(value: &str) -> String {
	urlencoding::encode(value).into_owned()
}

fn unix_now() -> i64 {
	SystemTime::now()
		.duration_since(UNIX_EPOCH)
		.map(|duration| duration.as_secs() as i64)
		.unwrap_or(0)
}

fn der_from_pem(pem: &str) -> Result<Vec<u8>, String> {
	let mut lines = pem.lines().filter(|line| !line.starts_with("-----"));
	let encoded: String = lines.by_ref().map(str::trim).collect();
	STANDARD
		.decode(encoded)
		.map_err(|error| adc_error(format!("invalid service account private key: {error}")))
}

async fn exchange_service_account_token(
	credentials: &Value,
	env: Option<&crate::types::ProviderEnv>,
	cancel: Option<&CancellationToken>,
) -> Result<String, String> {
	let client_email = credentials
		.get("client_email")
		.and_then(Value::as_str)
		.ok_or_else(|| adc_error("service account credentials are missing client_email"))?;
	let private_key = credentials
		.get("private_key")
		.and_then(Value::as_str)
		.ok_or_else(|| adc_error("service account credentials are missing private_key"))?;
	let token_uri = credentials
		.get("token_uri")
		.and_then(Value::as_str)
		.unwrap_or(DEFAULT_TOKEN_URI);
	let mut header = serde_json::json!({ "alg": "RS256", "typ": "JWT" });
	if let Some(key_id) = credentials.get("private_key_id").and_then(Value::as_str) {
		header["kid"] = Value::String(key_id.to_string());
	}
	let now = unix_now();
	let claims = serde_json::json!({
		"iss": client_email,
		"scope": CLOUD_PLATFORM_SCOPE,
		"aud": token_uri,
		"iat": now,
		"exp": now + 3600,
	});
	let signing_input = format!(
		"{}.{}",
		URL_SAFE_NO_PAD.encode(header.to_string()),
		URL_SAFE_NO_PAD.encode(claims.to_string())
	);
	let der = der_from_pem(private_key)?;
	let key_pair = RsaKeyPair::from_pkcs8(&der)
		.map_err(|error| adc_error(format!("invalid service account private key: {error}")))?;
	let mut signature = vec![0; key_pair.public().modulus_len()];
	key_pair
		.sign(
			&RSA_PKCS1_SHA256,
			&SystemRandom::new(),
			signing_input.as_bytes(),
			&mut signature,
		)
		.map_err(|error| adc_error(format!("failed to sign service account JWT: {error}")))?;
	let assertion = format!("{signing_input}.{}", URL_SAFE_NO_PAD.encode(signature));
	let body = format!(
		"grant_type={}&assertion={}",
		form_encode("urn:ietf:params:oauth:grant-type:jwt-bearer"),
		form_encode(&assertion)
	);
	request_access_token(token_uri, body, env, cancel).await
}

async fn exchange_authorized_user_token(
	credentials: &Value,
	env: Option<&crate::types::ProviderEnv>,
	cancel: Option<&CancellationToken>,
) -> Result<String, String> {
	let client_id = credentials
		.get("client_id")
		.and_then(Value::as_str)
		.ok_or_else(|| adc_error("authorized user credentials are missing client_id"))?;
	let client_secret = credentials
		.get("client_secret")
		.and_then(Value::as_str)
		.ok_or_else(|| adc_error("authorized user credentials are missing client_secret"))?;
	let refresh_token = credentials
		.get("refresh_token")
		.and_then(Value::as_str)
		.ok_or_else(|| adc_error("authorized user credentials are missing refresh_token"))?;
	let token_uri = credentials
		.get("token_uri")
		.and_then(Value::as_str)
		.unwrap_or(DEFAULT_TOKEN_URI);
	let body = format!(
		"grant_type=refresh_token&client_id={}&client_secret={}&refresh_token={}",
		form_encode(client_id),
		form_encode(client_secret),
		form_encode(refresh_token)
	);
	request_access_token(token_uri, body, env, cancel).await
}

async fn request_access_token(
	token_uri: &str,
	body: String,
	env: Option<&crate::types::ProviderEnv>,
	cancel: Option<&CancellationToken>,
) -> Result<String, String> {
	let client = reqwest::Client::new();
	let timeout_ms = get_provider_env_value("GCE_METADATA_TIMEOUT_MS", env)
		.and_then(|value| value.parse::<u64>().ok())
		.unwrap_or(10_000);
	let request = client
		.post(token_uri)
		.header("content-type", "application/x-www-form-urlencoded")
		.body(body);
	let response = send_with_cancel(request, timeout_ms, cancel).await?;
	let status = response.status();
	let text = response.text().await.map_err(|error| adc_error(error.to_string()))?;
	if !status.is_success() {
		return Err(adc_error(format!("token exchange returned {status}: {text}")));
	}
	let value: Value = serde_json::from_str(&text)
		.map_err(|error| adc_error(format!("token exchange returned invalid JSON: {error}")))?;
	value
		.get("access_token")
		.and_then(Value::as_str)
		.filter(|token| !token.is_empty())
		.map(str::to_string)
		.ok_or_else(|| adc_error("token exchange response is missing access_token"))
}

async fn send_with_cancel(
	request: reqwest::RequestBuilder,
	timeout_ms: u64,
	cancel: Option<&CancellationToken>,
) -> Result<reqwest::Response, String> {
	let future = async {
		tokio::time::timeout(std::time::Duration::from_millis(timeout_ms), request.send())
			.await
			.map_err(|_| adc_error(format!("token request timed out after {timeout_ms}ms")))?
			.map_err(|error| adc_error(error.to_string()))
	};
	match cancel {
		Some(cancel) => tokio::select! {
			result = future => result,
			_ = cancel.cancelled() => Err(adc_error("request aborted")),
		},
		None => future.await,
	}
}

async fn metadata_access_token(
	env: Option<&crate::types::ProviderEnv>,
	cancel: Option<&CancellationToken>,
) -> Result<String, String> {
	let host =
		get_provider_env_value("GCE_METADATA_HOST", env).unwrap_or_else(|| String::from("metadata.google.internal"));
	let url = format!("http://{host}/computeMetadata/v1/instance/service-accounts/default/token");
	let client = reqwest::Client::new();
	let request = client.get(&url).header("Metadata-Flavor", "Google");
	let response = send_with_cancel(request, METADATA_TIMEOUT_MS, cancel).await?;
	let status = response.status();
	let text = response.text().await.map_err(|error| adc_error(error.to_string()))?;
	if !status.is_success() {
		return Err(adc_error(format!("metadata server returned {status}: {text}")));
	}
	let value: Value = serde_json::from_str(&text)
		.map_err(|error| adc_error(format!("metadata server returned invalid JSON: {error}")))?;
	value
		.get("access_token")
		.and_then(Value::as_str)
		.filter(|token| !token.is_empty())
		.map(str::to_string)
		.ok_or_else(|| adc_error("metadata server response is missing access_token"))
}

/// Resolve a bearer access token from Application Default Credentials.
pub async fn resolve_access_token(options: &StreamOptions) -> Result<String, String> {
	if let Some(token) = get_provider_env_value("GOOGLE_ACCESS_TOKEN", options.env.as_ref()) {
		return Ok(token);
	}
	let path = credentials_path(options.env.as_ref())?;
	if !path.is_file() {
		return metadata_access_token(options.env.as_ref(), options.cancel.as_ref()).await;
	}
	let text = std::fs::read_to_string(&path)
		.map_err(|error| adc_error(format!("failed to read {}: {error}", path.display())))?;
	let credentials: Value = serde_json::from_str(&text)
		.map_err(|error| adc_error(format!("invalid credentials JSON in {}: {error}", path.display())))?;
	let credentials_type = credentials
		.get("type")
		.and_then(Value::as_str)
		.unwrap_or("service_account");
	match credentials_type {
		"service_account" => {
			exchange_service_account_token(&credentials, options.env.as_ref(), options.cancel.as_ref()).await
		}
		"authorized_user" => {
			exchange_authorized_user_token(&credentials, options.env.as_ref(), options.cancel.as_ref()).await
		}
		"external_account" | "impersonated_service_account" => {
			Err(adc_error(format!("unsupported credentials type {credentials_type}")))
		}
		other => Err(adc_error(format!("unsupported credentials type {other}"))),
	}
}
