//! Port of `packages/ai/src/auth/oauth/openrouter.ts`.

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

use serde_json::{Value, json};
use tokio_util::sync::CancellationToken;

use crate::auth::oauth::{
	CallbackOutcome, OAuthCallbackServerOptions, OAuthError, OAuthResult, parse_authorization_input, post_json,
	start_oauth_callback_server, wait_for_callback_or_manual_input,
};
use crate::auth::types::{AuthEvent, AuthInteraction, OAuthCredential};
use crate::utils::provider_env::get_provider_env_value;

const AUTHORIZE_URL: &str = "https://openrouter.ai/auth";
const TOKEN_URL: &str = "https://openrouter.ai/api/v1/auth/keys";
const LOGIN_TIMEOUT_MS: u64 = 5 * 60 * 1000;

fn callback_host() -> String {
	get_provider_env_value("RUSTY_OAUTH_CALLBACK_HOST", None).unwrap_or_else(|| String::from("127.0.0.1"))
}

pub async fn exchange_authorization_code(
	code: &str,
	verifier: &str,
	cancel: CancellationToken,
) -> OAuthResult<OAuthCredential> {
	let mut body = BTreeMap::new();
	body.insert(String::from("code"), json!(code));
	body.insert(String::from("code_verifier"), json!(verifier));
	body.insert(String::from("code_challenge_method"), json!("S256"));
	let (status, value) = post_json(TOKEN_URL, &body, cancel, Duration::from_secs(30)).await?;
	if !(200..300).contains(&status) {
		let detail = value
			.get("error_description")
			.and_then(Value::as_str)
			.or_else(|| value.get("message").and_then(Value::as_str))
			.or_else(|| value.get("error").and_then(Value::as_str));
		return Err(OAuthError::message(format!(
			"OpenRouter OAuth key exchange failed (HTTP {status}){}",
			detail.map(|detail| format!(": {detail}")).unwrap_or_default()
		)));
	}
	let key = value
		.get("key")
		.and_then(Value::as_str)
		.filter(|key| !key.is_empty())
		.ok_or_else(|| OAuthError::message("OpenRouter OAuth response carries no \"key\""))?;
	Ok(OAuthCredential {
		refresh: String::new(),
		access: key.to_string(),
		expires: 9_007_199_254_740_991.0,
		extra: serde_json::Map::new(),
	})
}

pub async fn login(interaction: &dyn AuthInteraction) -> OAuthResult<OAuthCredential> {
	let (verifier, challenge) = crate::auth::oauth::pkce::generate_pkce();
	let path = format!("/oauth/callback/{}", crate::utils::uuid::uuidv7(None).replace('-', ""));
	let callback = start_oauth_callback_server(OAuthCallbackServerOptions {
		provider_name: String::from("OpenRouter"),
		host: callback_host(),
		port: 0,
		path,
		redirect_host: None,
		state: None,
		signal: Some(interaction.signal()),
		timeout_ms: Some(LOGIN_TIMEOUT_MS),
	})
	.await
	.ok_or_else(|| OAuthError::message("Could not start the OpenRouter callback server"))?;
	let redirect_uri = callback.redirect_uri.clone();
	let query = format!(
		"callback_url={}&code_challenge={}&code_challenge_method=S256",
		urlencoding::encode(&redirect_uri),
		urlencoding::encode(&challenge)
	);
	interaction.notify(AuthEvent::Progress {
		message: format!("Listening for OpenRouter OAuth callback on {redirect_uri}"),
	});
	interaction.notify(AuthEvent::AuthUrl {
		url: format!("{AUTHORIZE_URL}?{query}"),
		instructions: Some(String::from(
			"Complete sign-in in your browser. If the browser is on another machine, paste the final redirect URL here.",
		)),
	});
	let outcome = wait_for_callback_or_manual_input(
		interaction,
		Some(callback),
		"Complete sign-in in your browser, or paste the authorization code / redirect URL here:",
		&redirect_uri,
	)
	.await?;
	let code = match outcome {
		CallbackOutcome::Callback(code) => code,
		CallbackOutcome::Manual(input) => parse_authorization_input(&input)
			.0
			.ok_or_else(|| OAuthError::message("Missing authorization code"))?,
	};
	interaction.notify(AuthEvent::Progress {
		message: String::from("Exchanging authorization code for an API key..."),
	});
	exchange_authorization_code(&code, &verifier, interaction.signal()).await
}
