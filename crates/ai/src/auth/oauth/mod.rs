//! Port of `packages/ai/src/auth/oauth/**`: loopback and device login flows.

#![allow(
	clippy::collapsible_if,
	clippy::type_complexity,
	clippy::extend_with_drain,
	clippy::large_enum_variant,
	clippy::manual_map,
	clippy::unnecessary_filter_map
)]

pub mod anthropic;
pub mod callback_server;
pub mod device_code;
pub mod github_copilot;
pub mod google_ai_ultra;
pub mod kimi_coding;
pub mod load;
pub mod meta;
pub mod oauth_page;
pub mod openai_chatgpt;
pub mod openai_codex;
pub mod openrouter;
pub mod pkce;
pub mod radius;
pub mod trusted_url;
pub mod xai;

use std::collections::BTreeMap;

use serde_json::Value;
use tokio_util::sync::CancellationToken;

use crate::auth::types::{AuthInteraction, AuthPrompt, Credential, OAuthCredential};

pub use callback_server::{OAuthCallbackServer, OAuthCallbackServerOptions, start_oauth_callback_server};

/// Why an OAuth flow stopped.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum OAuthError {
	#[error("{0}")]
	Message(String),
	#[error("Login cancelled")]
	Cancelled,
	#[error("provider {0} has no OAuth flow")]
	Unsupported(String),
}

impl OAuthError {
	pub fn message(message: impl Into<String>) -> Self {
		OAuthError::Message(message.into())
	}
}

type OAuthResult<T> = Result<T, OAuthError>;

/// What the loopback wait produced.
pub enum CallbackOutcome {
	Callback(String),
	Manual(String),
}

pub async fn wait_for_callback_or_manual_input(
	interaction: &dyn AuthInteraction,
	callback: Option<OAuthCallbackServer>,
	message: &str,
	placeholder: &str,
) -> OAuthResult<CallbackOutcome> {
	let manual_abort = CancellationToken::new();
	let manual = interaction.prompt(AuthPrompt::ManualCode {
		message: message.to_string(),
		placeholder: placeholder.to_string(),
		signal: Some(manual_abort.clone()),
	});
	tokio::pin!(manual);
	let result = match callback {
		Some(callback) => {
			let callback_cancel = callback.cancel_token();
			let wait = callback.wait();
			tokio::pin!(wait);
			enum RaceOutcome {
				Callback(Result<Option<String>, String>),
				Manual(Result<String, String>),
			}
			let outcome = tokio::select! {
				result = &mut wait => RaceOutcome::Callback(result),
				input = &mut manual => RaceOutcome::Manual(input),
			};
			match outcome {
				RaceOutcome::Callback(Ok(Some(code))) => Ok(CallbackOutcome::Callback(code)),
				RaceOutcome::Callback(Ok(None)) => {
					manual.await.map(CallbackOutcome::Manual).map_err(OAuthError::Message)
				}
				RaceOutcome::Callback(Err(error)) => Err(OAuthError::Message(error)),
				RaceOutcome::Manual(input) => {
					callback_cancel.cancel();
					input.map(CallbackOutcome::Manual).map_err(OAuthError::Message)
				}
			}
		}
		None => manual.await.map(CallbackOutcome::Manual).map_err(OAuthError::Message),
	};
	manual_abort.cancel();
	result
}

pub(crate) async fn post_json(
	url: &str,
	body: &BTreeMap<String, Value>,
	cancel: CancellationToken,
	timeout: std::time::Duration,
) -> OAuthResult<(u16, Value)> {
	let client = reqwest::Client::builder()
		.build()
		.map_err(|error| OAuthError::message(error.to_string()))?;
	let response = tokio::select! {
		_ = cancel.cancelled() => return Err(OAuthError::Cancelled),
		result = client.post(url)
			.header("content-type", "application/json")
			.header("accept", "application/json")
			.json(&body)
			.timeout(timeout)
			.send() => result.map_err(|error| OAuthError::message(error.to_string()))?,
	};
	let status = response.status().as_u16();
	let text = response
		.text()
		.await
		.map_err(|error| OAuthError::message(error.to_string()))?;
	let parsed = serde_json::from_str(&text).unwrap_or(Value::String(text));
	Ok((status, parsed))
}

pub(crate) fn expires_at(expires_in: f64) -> f64 {
	crate::utils::diagnostics::now_ms() as f64 + expires_in * 1000.0 - 5.0 * 60.0 * 1000.0
}

/// Refresh a stored OAuth credential using the provider's refresh endpoint.
pub async fn refresh_oauth_credential(
	provider_id: &str,
	credential: &OAuthCredential,
	cancel: CancellationToken,
) -> OAuthResult<OAuthCredential> {
	match provider_id {
		"anthropic" => anthropic::refresh(&credential.refresh, cancel).await,
		"openrouter" => Ok(credential.clone()),
		"openai" => openai_chatgpt::refresh(credential, cancel).await,
		"openai-codex" => openai_codex::refresh(&credential.refresh, cancel).await,
		"xai" => xai::refresh(&credential.refresh, cancel).await,
		"github-copilot" => {
			let enterprise = credential
				.extra
				.get("enterpriseUrl")
				.and_then(Value::as_str)
				.and_then(normalize_copilot_domain);
			github_copilot::refresh(&credential.refresh, enterprise.as_deref(), cancel).await
		}
		"kimi-coding" => kimi_coding::refresh(&credential.refresh, cancel).await,
		"meta" => meta::refresh(&credential.refresh, cancel).await,
		"google-ai-ultra" => google_ai_ultra::refresh(credential, cancel).await,
		"radius" => radius::refresh(credential, cancel).await,
		other => Err(OAuthError::Unsupported(other.to_string())),
	}
}

fn normalize_copilot_domain(value: &str) -> Option<String> {
	let trimmed = value.trim();
	if trimmed.is_empty() {
		return None;
	}
	if let Ok(url) = reqwest::Url::parse(trimmed) {
		return url.host_str().map(str::to_string);
	}
	let with_scheme = format!("https://{trimmed}");
	reqwest::Url::parse(&with_scheme)
		.ok()
		.and_then(|url| url.host_str().map(str::to_string))
}

/// Resolves a stored OAuth credential for a request, refreshing it when expired.
pub async fn resolve_oauth_credential(
	provider_id: &str,
	credential: &OAuthCredential,
	cancel: CancellationToken,
) -> OAuthResult<OAuthCredential> {
	if (credential.expires as i64) <= crate::utils::diagnostics::now_ms() {
		return refresh_oauth_credential(provider_id, credential, cancel).await;
	}
	Ok(credential.clone())
}

/// Login entry point for providers with an OAuth flow.
pub async fn login(provider_id: &str, interaction: &dyn AuthInteraction) -> OAuthResult<Credential> {
	login_with_options(provider_id, interaction, &crate::auth::types::LoginOptions::default()).await
}

/// Login entry point honouring app-supplied login options.
pub async fn login_with_options(
	provider_id: &str,
	interaction: &dyn AuthInteraction,
	options: &crate::auth::types::LoginOptions,
) -> OAuthResult<Credential> {
	match provider_id {
		"anthropic" => Ok(Credential::OAuth(anthropic::login(interaction).await?)),
		"openrouter" => Ok(Credential::OAuth(openrouter::login(interaction).await?)),
		"openai" => {
			let device_id = options.device_id.as_ref().map(|get| get());
			Ok(Credential::OAuth(
				openai_chatgpt::login(interaction, device_id.as_deref()).await?,
			))
		}
		"openai-codex" => Ok(Credential::OAuth(openai_codex::login(interaction).await?)),
		"github-copilot" => Ok(Credential::OAuth(github_copilot::login(interaction).await?)),
		"xai" => Ok(Credential::OAuth(xai::login(interaction).await?)),
		"kimi-coding" => Ok(Credential::OAuth(kimi_coding::login(interaction).await?)),
		"meta" => Ok(Credential::OAuth(meta::login(interaction).await?)),
		"google-ai-ultra" => Ok(Credential::OAuth(google_ai_ultra::login(interaction).await?)),
		"radius" => Ok(Credential::OAuth(radius::login(interaction).await?)),
		other => Err(OAuthError::Unsupported(other.to_string())),
	}
}

/// Side-effect-free derivation of request auth from a valid OAuth credential.
pub async fn to_auth(provider_id: &str, credential: &OAuthCredential) -> OAuthResult<crate::auth::types::ModelAuth> {
	use crate::auth::types::ModelAuth;
	match provider_id {
		"anthropic" | "openai" | "openai-codex" | "openrouter" | "xai" | "meta" | "radius" => Ok(ModelAuth {
			api_key: Some(credential.access.clone()),
			..ModelAuth::default()
		}),
		"github-copilot" => {
			let enterprise = credential
				.extra
				.get("enterpriseUrl")
				.and_then(Value::as_str)
				.and_then(normalize_copilot_domain);
			Ok(ModelAuth {
				api_key: Some(credential.access.clone()),
				headers: None,
				base_url: Some(crate::providers::auth::github_copilot_base_url(
					Some(&credential.access),
					enterprise.as_deref(),
				)),
			})
		}
		"kimi-coding" => Ok(kimi_coding::to_auth(credential)),
		"google-ai-ultra" => Ok(crate::providers::auth::model_auth_for_oauth(
			"google-ai-ultra",
			credential,
		)),
		other => Err(OAuthError::Unsupported(other.to_string())),
	}
}

/// Parses pasted `code`, `code#state`, query strings, or redirect URLs.
pub fn parse_authorization_input(input: &str) -> (Option<String>, Option<String>) {
	let value = input.trim();
	if value.is_empty() {
		return (None, None);
	}
	if let Ok(url) = reqwest::Url::parse(value) {
		let code = url
			.query_pairs()
			.find(|(key, _)| key == "code")
			.map(|(_, value)| value.into_owned());
		let state = url
			.query_pairs()
			.find(|(key, _)| key == "state")
			.map(|(_, value)| value.into_owned());
		return (code, state);
	}
	if let Some((code, state)) = value.split_once('#') {
		return (Some(code.to_string()), Some(state.to_string()));
	}
	if value.contains("code=") {
		let mut pairs: std::collections::HashMap<String, String> = std::collections::HashMap::new();
		for pair in value.split('&') {
			let (key, value) = pair.split_once('=').unwrap_or((pair, ""));
			if let (Ok(key), Ok(value)) = (urlencoding::decode(key), urlencoding::decode(value)) {
				pairs.insert(key.into_owned(), value.into_owned());
			}
		}
		return (pairs.get("code").cloned(), pairs.get("state").cloned());
	}
	(Some(value.to_string()), None)
}
