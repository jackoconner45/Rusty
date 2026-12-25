//! Port of `packages/ai/src/auth/oauth/anthropic.ts`.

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
	CallbackOutcome, OAuthCallbackServerOptions, OAuthError, OAuthResult, expires_at, parse_authorization_input,
	post_json, start_oauth_callback_server, wait_for_callback_or_manual_input,
};
use crate::auth::types::{AuthEvent, AuthInteraction, AuthPrompt, AuthSelectOption, OAuthCredential};
use crate::utils::provider_env::get_provider_env_value;

const CLIENT_ID: &str = "9d1c250a-e61b-44d9-88ed-5944d1962f5e";
const AUTHORIZE_URL: &str = "https://claude.ai/oauth/authorize";
const TOKEN_URL: &str = "https://platform.claude.com/v1/oauth/token";
const CALLBACK_PORT: u16 = 53692;
const CALLBACK_PATH: &str = "/callback";
const COPY_CODE_REDIRECT_URI: &str = "https://platform.claude.com/oauth/code/callback";
const SCOPES: &str =
	"org:create_api_key user:profile user:inference user:sessions:claude_code user:mcp_servers user:file_upload";

fn callback_host() -> String {
	get_provider_env_value("RUSTY_OAUTH_CALLBACK_HOST", None).unwrap_or_else(|| String::from("127.0.0.1"))
}

async fn exchange_authorization_code(
	code: &str,
	state: &str,
	verifier: &str,
	redirect_uri: &str,
	cancel: CancellationToken,
) -> OAuthResult<OAuthCredential> {
	let mut body = BTreeMap::new();
	body.insert(String::from("grant_type"), json!("authorization_code"));
	body.insert(String::from("client_id"), json!(CLIENT_ID));
	body.insert(String::from("code"), json!(code));
	body.insert(String::from("state"), json!(state));
	body.insert(String::from("redirect_uri"), json!(redirect_uri));
	body.insert(String::from("code_verifier"), json!(verifier));
	let (status, value) = post_json(TOKEN_URL, &body, cancel, Duration::from_secs(30)).await?;
	if !(200..300).contains(&status) {
		return Err(OAuthError::message(format!(
			"HTTP request failed. status={status}; url={TOKEN_URL}; body={value}"
		)));
	}
	let access = value.get("access_token").and_then(Value::as_str).ok_or_else(|| {
		OAuthError::message(format!(
			"Token exchange returned invalid JSON. url={TOKEN_URL}; body={value}"
		))
	})?;
	let refresh = value.get("refresh_token").and_then(Value::as_str).ok_or_else(|| {
		OAuthError::message(format!(
			"Token exchange returned invalid JSON. url={TOKEN_URL}; body={value}"
		))
	})?;
	let expires_in = value.get("expires_in").and_then(Value::as_f64).unwrap_or(0.0);
	Ok(OAuthCredential {
		refresh: refresh.to_string(),
		access: access.to_string(),
		expires: expires_at(expires_in),
		extra: serde_json::Map::new(),
	})
}

async fn login_browser(interaction: &dyn AuthInteraction) -> OAuthResult<OAuthCredential> {
	let (verifier, challenge) = crate::auth::oauth::pkce::generate_pkce();
	let signal = interaction.signal();
	let options = |port: u16, signal: CancellationToken| OAuthCallbackServerOptions {
		provider_name: String::from("Anthropic"),
		host: callback_host(),
		port,
		path: String::from(CALLBACK_PATH),
		redirect_host: Some(String::from("localhost")),
		state: Some(verifier.clone()),
		signal: Some(signal),
		timeout_ms: None,
	};
	let callback = match start_oauth_callback_server(options(CALLBACK_PORT, signal.clone())).await {
		Some(callback) => Some(callback),
		None => start_oauth_callback_server(options(0, signal.clone())).await,
	};
	let default_redirect = format!("http://localhost:{CALLBACK_PORT}{CALLBACK_PATH}");
	let redirect_uri = callback
		.as_ref()
		.map(|callback| callback.redirect_uri.clone())
		.unwrap_or(default_redirect);
	let mut params = vec![
		("code", "true"),
		("client_id", CLIENT_ID),
		("response_type", "code"),
		("redirect_uri", redirect_uri.as_str()),
		("scope", SCOPES),
		("code_challenge", challenge.as_str()),
		("code_challenge_method", "S256"),
		("state", verifier.as_str()),
	];
	let url = build_url(AUTHORIZE_URL, &params);
	interaction.notify(AuthEvent::AuthUrl {
		url,
		instructions: Some(String::from(
			"Complete login in your browser. If the browser is on another machine, paste the final redirect URL here.",
		)),
	});
	params.clear();
	let outcome = wait_for_callback_or_manual_input(
		interaction,
		callback,
		"Complete login in your browser, or paste the authorization code / redirect URL here:",
		&redirect_uri,
	)
	.await?;
	let (code, state) = match outcome {
		CallbackOutcome::Callback(code) => (code, verifier.clone()),
		CallbackOutcome::Manual(input) => {
			let (code, state) = parse_authorization_input(&input);
			if let Some(state) = &state {
				if state != &verifier {
					return Err(OAuthError::message("OAuth state mismatch"));
				}
			}
			(
				code.ok_or_else(|| OAuthError::message("Missing authorization code"))?,
				state.unwrap_or(verifier.clone()),
			)
		}
	};
	interaction.notify(AuthEvent::Progress {
		message: String::from("Exchanging authorization code for tokens..."),
	});
	exchange_authorization_code(&code, &state, &verifier, &redirect_uri, signal).await
}

async fn login_copy_code(interaction: &dyn AuthInteraction) -> OAuthResult<OAuthCredential> {
	let (verifier, challenge) = crate::auth::oauth::pkce::generate_pkce();
	let params = vec![
		("code", "true"),
		("client_id", CLIENT_ID),
		("response_type", "code"),
		("redirect_uri", COPY_CODE_REDIRECT_URI),
		("scope", SCOPES),
		("code_challenge", challenge.as_str()),
		("code_challenge_method", "S256"),
		("state", verifier.as_str()),
	];
	interaction.notify(AuthEvent::AuthUrl {
		url: build_url(AUTHORIZE_URL, &params),
		instructions: Some(String::from(
			"Complete login in your browser, then copy the code Anthropic shows and paste it here.",
		)),
	});
	let input = interaction
		.prompt(AuthPrompt::ManualCode {
			signal: None,
			message: String::from("Paste the code Anthropic shows after you sign in:"),
			placeholder: String::from("code#state"),
		})
		.await
		.map_err(OAuthError::Message)?;
	let (code, state) = parse_authorization_input(&input);
	if let Some(state) = &state {
		if state != &verifier {
			return Err(OAuthError::message("OAuth state mismatch"));
		}
	}
	let code = code.ok_or_else(|| OAuthError::message("Missing authorization code"))?;
	interaction.notify(AuthEvent::Progress {
		message: String::from("Exchanging authorization code for tokens..."),
	});
	exchange_authorization_code(
		&code,
		state.as_deref().unwrap_or(&verifier),
		&verifier,
		COPY_CODE_REDIRECT_URI,
		interaction.signal(),
	)
	.await
}

fn build_url(base: &str, params: &[(&str, &str)]) -> String {
	let query: Vec<String> = params
		.iter()
		.map(|(key, value)| format!("{}={}", urlencoding::encode(key), urlencoding::encode(value)))
		.collect();
	format!("{base}?{}", query.join("&"))
}

pub async fn login(interaction: &dyn AuthInteraction) -> OAuthResult<OAuthCredential> {
	let method = interaction
		.prompt(AuthPrompt::Select {
			signal: None,
			message: String::from("Select Anthropic login method:"),
			options: vec![
				AuthSelectOption {
					id: String::from("browser"),
					label: String::from("Browser login (default)"),
					description: None,
				},
				AuthSelectOption {
					id: String::from("copy_code"),
					label: String::from("Copy code login (headless)"),
					description: None,
				},
			],
			default: Some(String::from("browser")),
		})
		.await
		.map_err(OAuthError::Message)?;
	match method.as_str() {
		"copy_code" => login_copy_code(interaction).await,
		"browser" => login_browser(interaction).await,
		other => Err(OAuthError::message(format!("Unknown Anthropic login method: {other}"))),
	}
}

pub async fn refresh(refresh_token: &str, cancel: CancellationToken) -> OAuthResult<OAuthCredential> {
	let mut body = BTreeMap::new();
	body.insert(String::from("grant_type"), json!("refresh_token"));
	body.insert(String::from("client_id"), json!(CLIENT_ID));
	body.insert(String::from("refresh_token"), json!(refresh_token));
	let (status, value) = post_json(TOKEN_URL, &body, cancel, Duration::from_secs(30)).await?;
	if !(200..300).contains(&status) {
		return Err(OAuthError::message(format!(
			"Anthropic token refresh request failed. url={TOKEN_URL}; status={status}; body={value}"
		)));
	}
	let access = value.get("access_token").and_then(Value::as_str).ok_or_else(|| {
		OAuthError::message(format!(
			"Anthropic token refresh returned invalid JSON. url={TOKEN_URL}; body={value}"
		))
	})?;
	let refresh = value
		.get("refresh_token")
		.and_then(Value::as_str)
		.unwrap_or(refresh_token);
	let expires_in = value.get("expires_in").and_then(Value::as_f64).unwrap_or(0.0);
	Ok(OAuthCredential {
		refresh: refresh.to_string(),
		access: access.to_string(),
		expires: expires_at(expires_in),
		extra: serde_json::Map::new(),
	})
}
