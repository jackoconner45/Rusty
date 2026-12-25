//! Port of `packages/ai/src/auth/oauth/openai-chatgpt.ts`.

#![allow(
	clippy::collapsible_if,
	clippy::type_complexity,
	clippy::extend_with_drain,
	clippy::large_enum_variant,
	clippy::manual_map,
	clippy::unnecessary_filter_map,
	clippy::while_let_loop,
	clippy::explicit_counter_loop,
	clippy::never_loop,
	clippy::needless_return
)]

use std::collections::BTreeMap;
use std::time::Duration;

use rand::RngCore;
use serde_json::{Value, json};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;
use tokio::sync::oneshot;
use tokio_util::sync::CancellationToken;

use crate::auth::oauth::oauth_page::{oauth_error_html, oauth_success_html};
use crate::auth::oauth::{OAuthError, OAuthResult};
use crate::auth::types::{AuthEvent, AuthInteraction, AuthPrompt, OAuthCredential};
use crate::utils::provider_env::get_provider_env_value;

const DYNAMIC_CLIENT_ID: &str = "dynamic_agent_client";
const AGENT_NAME_HINT: &str = "Rusty";
const AUTHORIZE_URL: &str = "https://auth.openai.com/api/accounts/authorize";
const TOKEN_URL: &str = "https://auth.openai.com/api/accounts/oauth/token";
const RESOURCE: &str = "https://api.openai.com/v1";
const CALLBACK_PORT: u16 = 1455;
const CALLBACK_PATH: &str = "/auth/callback";
const DIRECT_TOKEN_SCOPE: &str = "chatgpt.tokens.use.direct";
const SCOPE: &str = "openid profile email offline_access resource.invoke chatgpt.tokens.use.direct";
const EXPIRY_MARGIN_MS: f64 = 3.0 * 60.0 * 1000.0;

fn callback_host() -> String {
	get_provider_env_value("RUSTY_OAUTH_CALLBACK_HOST", None).unwrap_or_else(|| String::from("127.0.0.1"))
}

fn redirect_uri() -> String {
	format!("http://127.0.0.1:{CALLBACK_PORT}{CALLBACK_PATH}")
}

fn random_value() -> String {
	use base64::Engine;
	let mut bytes = [0u8; 32];
	rand::rng().fill_bytes(&mut bytes);
	base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(bytes)
}

#[derive(Clone, Debug)]
struct AuthorizationResult {
	code: String,
	client_id: String,
}

fn authorization_result_from_params(
	params: &std::collections::HashMap<String, String>,
	expected_state: &str,
) -> OAuthResult<AuthorizationResult> {
	let code = params
		.get("code")
		.filter(|code| !code.is_empty())
		.ok_or_else(|| OAuthError::message("Missing authorization code"))?;
	let state = params
		.get("state")
		.ok_or_else(|| OAuthError::message("Missing OAuth state"))?;
	if state != expected_state {
		return Err(OAuthError::message("OAuth state mismatch"));
	}
	let client_id = params
		.get("client_id")
		.map(|value| value.trim())
		.filter(|value| !value.is_empty())
		.ok_or_else(|| OAuthError::message("OpenAI OAuth registration callback did not contain an issued client ID"))?;
	Ok(AuthorizationResult {
		code: code.clone(),
		client_id: client_id.to_string(),
	})
}

fn parse_query(query: &str) -> std::collections::HashMap<String, String> {
	let mut params = std::collections::HashMap::new();
	for pair in query.split('&') {
		if pair.is_empty() {
			continue;
		}
		let (key, value) = pair.split_once('=').unwrap_or((pair, ""));
		if let (Ok(key), Ok(value)) = (urlencoding::decode(key), urlencoding::decode(value)) {
			params.insert(key.into_owned(), value.into_owned());
		}
	}
	params
}

struct CallbackServer {
	result: oneshot::Receiver<OAuthResult<AuthorizationResult>>,
	cancel: CancellationToken,
}

async fn start_callback_server(expected_state: String) -> OAuthResult<CallbackServer> {
	let listener = TcpListener::bind((callback_host().as_str(), CALLBACK_PORT))
        .await
        .map_err(|_| {
            OAuthError::message(format!(
                "Port {CALLBACK_PORT} is in use, probably by an unfinished login in another rusty session or by the Codex CLI. Cancel that login and try again."
            ))
        })?;
	let (result_tx, result_rx) = oneshot::channel();
	let cancel = CancellationToken::new();
	let server_cancel = cancel.clone();
	tokio::spawn(async move {
		let mut result_tx = Some(result_tx);
		loop {
			let accept = tokio::select! {
				accept = listener.accept() => accept,
				_ = server_cancel.cancelled() => break,
			};
			let Ok((mut socket, _)) = accept else { break };
			let mut buffer = Vec::new();
			let mut chunk = [0u8; 4096];
			loop {
				let read = match socket.read(&mut chunk).await {
					Ok(read) => read,
					Err(_) => break,
				};
				if read == 0 {
					break;
				}
				buffer.extend_from_slice(&chunk[..read]);
				if buffer.windows(4).any(|window| window == b"\r\n\r\n") {
					break;
				}
			}
			let request = String::from_utf8_lossy(&buffer);
			let target = request
				.lines()
				.next()
				.and_then(|line| line.split_whitespace().nth(1))
				.unwrap_or("/");
			let (path, query) = target.split_once('?').unwrap_or((target, ""));
			if path != CALLBACK_PATH {
				send_page(
					&mut socket,
					404,
					"Not Found",
					&oauth_error_html("Callback route not found.", None),
				)
				.await;
				continue;
			}
			let params = parse_query(query);
			if let Some(error) = params.get("error") {
				send_page(
					&mut socket,
					400,
					"Bad Request",
					&oauth_error_html("ChatGPT was not connected.", Some(&format!("Error: {error}"))),
				)
				.await;
				if let Some(tx) = result_tx.take() {
					let _ = tx.send(Err(OAuthError::message(format!(
						"ChatGPT authorization failed: {error}"
					))));
				}
				break;
			}
			match authorization_result_from_params(&params, &expected_state) {
				Ok(result) => {
					send_page(
						&mut socket,
						200,
						"OK",
						&oauth_success_html("Signed in to ChatGPT. You may now close this page."),
					)
					.await;
					if let Some(tx) = result_tx.take() {
						let _ = tx.send(Ok(result));
					}
					break;
				}
				Err(error) => {
					send_page(
						&mut socket,
						400,
						"Bad Request",
						&oauth_error_html(&error.to_string(), None),
					)
					.await;
				}
			}
		}
	});
	Ok(CallbackServer {
		result: result_rx,
		cancel,
	})
}

async fn send_page(socket: &mut tokio::net::TcpStream, status: u16, reason: &str, html: &str) {
	let response = format!(
		"HTTP/1.1 {status} {reason}\r\ncontent-type: text/html; charset=utf-8\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{html}",
		html.len()
	);
	let _ = socket.write_all(response.as_bytes()).await;
	let _ = socket.shutdown().await;
}

async fn request_token(body: &BTreeMap<String, String>, cancel: CancellationToken) -> OAuthResult<Value> {
	let client = reqwest::Client::new();
	let response = tokio::select! {
		_ = cancel.cancelled() => return Err(OAuthError::Cancelled),
		result = client.post(TOKEN_URL)
			.header("accept", "application/json")
			.form(body)
			.timeout(Duration::from_secs(30))
			.send() => result.map_err(|error| OAuthError::message(error.to_string()))?,
	};
	let status = response.status().as_u16();
	let text = response
		.text()
		.await
		.map_err(|error| OAuthError::message(error.to_string()))?;
	if !(200..300).contains(&status) {
		return Err(OAuthError::message(format!(
			"OpenAI OAuth token request failed ({status}): {text}"
		)));
	}
	serde_json::from_str(&text).map_err(|_| OAuthError::message("OpenAI OAuth token response must be an object"))
}

fn require_token_string(token: &Value, field: &str) -> OAuthResult<String> {
	token
		.get(field)
		.and_then(Value::as_str)
		.filter(|value| !value.trim().is_empty())
		.map(str::to_string)
		.ok_or_else(|| OAuthError::message(format!("OpenAI OAuth token response has invalid {field}")))
}

fn credential_from_token_response(token: &Value, client_id: &str) -> OAuthResult<OAuthCredential> {
	let access = require_token_string(token, "access_token")?;
	let refresh = require_token_string(token, "refresh_token")?;
	let scope = require_token_string(token, "scope")?;
	let expires_in = token.get("expires_in").and_then(Value::as_f64).unwrap_or(0.0);
	if !expires_in.is_finite() || expires_in <= 0.0 {
		return Err(OAuthError::message(
			"OpenAI OAuth token response has invalid expires_in",
		));
	}
	let scopes: Vec<String> = scope.split_whitespace().map(str::to_string).collect();
	if !scopes.iter().any(|scope| scope == DIRECT_TOKEN_SCOPE) {
		return Err(OAuthError::message(format!(
			"OpenAI OAuth grant did not include {DIRECT_TOKEN_SCOPE}"
		)));
	}
	let mut extra = serde_json::Map::new();
	extra.insert(String::from("clientId"), json!(client_id));
	extra.insert(String::from("scopes"), json!(scopes));
	Ok(OAuthCredential {
		access,
		refresh,
		expires: crate::utils::diagnostics::now_ms() as f64 + expires_in * 1000.0 - EXPIRY_MARGIN_MS,
		extra,
	})
}

async fn exchange_authorization_code(
	result: &AuthorizationResult,
	verifier: &str,
	cancel: CancellationToken,
) -> OAuthResult<OAuthCredential> {
	let mut body = BTreeMap::new();
	body.insert(String::from("grant_type"), String::from("authorization_code"));
	body.insert(String::from("client_id"), result.client_id.clone());
	body.insert(String::from("code"), result.code.clone());
	body.insert(String::from("code_verifier"), verifier.to_string());
	body.insert(String::from("redirect_uri"), redirect_uri());
	body.insert(String::from("resource"), RESOURCE.to_string());
	let token = request_token(&body, cancel).await?;
	if token
		.get("id_token")
		.and_then(Value::as_str)
		.is_none_or(|token| token.trim().is_empty())
	{
		return Err(OAuthError::message(
			"OpenAI OAuth token response did not contain an ID token",
		));
	}
	credential_from_token_response(&token, &result.client_id)
}

fn agent_host_id(device_id: &str) -> OAuthResult<String> {
	let valid = device_id.len() == 36
		&& device_id.chars().enumerate().all(|(index, character)| match index {
			8 | 13 | 18 | 23 => character == '-',
			_ => character.is_ascii_hexdigit(),
		});
	if !valid {
		return Err(OAuthError::message(
			"Sign in with ChatGPT requires a device ID (UUID) for this installation",
		));
	}
	Ok(format!("urn:uuid:{}", device_id.to_lowercase()))
}

pub async fn login(interaction: &dyn AuthInteraction, device_id: Option<&str>) -> OAuthResult<OAuthCredential> {
	let device_id = device_id
		.ok_or_else(|| OAuthError::message("Sign in with ChatGPT requires a device ID (UUID) for this installation"))?;
	let host_id = agent_host_id(device_id)?;
	let (verifier, challenge) = crate::auth::oauth::pkce::generate_pkce();
	let state = random_value();
	let nonce = random_value();
	let callback = start_callback_server(state.clone()).await?;
	let redirect = redirect_uri();
	let query = vec![
		("client_id", DYNAMIC_CLIENT_ID),
		("agent_name_hint", AGENT_NAME_HINT),
		("ext_agent_host_id", host_id.as_str()),
		("response_type", "code"),
		("redirect_uri", redirect.as_str()),
		("resource", RESOURCE),
		("scope", SCOPE),
		("state", state.as_str()),
		("code_challenge", challenge.as_str()),
		("code_challenge_method", "S256"),
		("nonce", nonce.as_str()),
	];
	let query: Vec<String> = query
		.iter()
		.map(|(key, value)| format!("{}={}", urlencoding::encode(key), urlencoding::encode(value)))
		.collect();
	interaction.notify(AuthEvent::AuthUrl {
		url: format!("{AUTHORIZE_URL}?{}", query.join("&")),
		instructions: Some(String::from(
			"Complete sign-in in your browser. If the callback does not complete, paste the final redirect URL here.",
		)),
	});
	let manual = async {
		let input = interaction
			.prompt(AuthPrompt::ManualCode {
				signal: None,
				message: String::from("Complete login in your browser, or paste the final redirect URL here:"),
				placeholder: redirect_uri(),
			})
			.await
			.map_err(OAuthError::Message)?;
		let url = reqwest::Url::parse(input.trim())
			.map_err(|_| OAuthError::message("Paste the full callback URL from the browser"))?;
		let expected = reqwest::Url::parse(&redirect_uri()).expect("valid redirect uri");
		if url.origin() != expected.origin() || url.path() != expected.path() {
			return Err(OAuthError::message(format!(
				"The pasted callback URL must start with {}",
				redirect_uri()
			)));
		}
		let params: std::collections::HashMap<String, String> = url
			.query_pairs()
			.map(|(key, value)| (key.into_owned(), value.into_owned()))
			.collect();
		if let Some(error) = params.get("error") {
			return Err(OAuthError::message(format!("ChatGPT authorization failed: {error}")));
		}
		authorization_result_from_params(&params, &state)
	};
	tokio::pin!(manual);
	let result = tokio::select! {
		result = callback.result => result.map_err(|_| OAuthError::message("OAuth callback server closed"))?,
		result = &mut manual => result,
	};
	callback.cancel.cancel();
	interaction.notify(AuthEvent::Progress {
		message: String::from("Exchanging authorization code for tokens..."),
	});
	exchange_authorization_code(&result?, &verifier, interaction.signal()).await
}

pub async fn refresh(credential: &OAuthCredential, cancel: CancellationToken) -> OAuthResult<OAuthCredential> {
	let client_id = credential
		.extra
		.get("clientId")
		.and_then(Value::as_str)
		.filter(|client_id| !client_id.trim().is_empty())
		.ok_or_else(|| {
			OAuthError::message(
				"Stored OpenAI OAuth credential does not contain an issued client ID; reconnect ChatGPT",
			)
		})?;
	let mut body = BTreeMap::new();
	body.insert(String::from("grant_type"), String::from("refresh_token"));
	body.insert(String::from("client_id"), client_id.to_string());
	body.insert(String::from("refresh_token"), credential.refresh.clone());
	body.insert(String::from("resource"), RESOURCE.to_string());
	let token = request_token(&body, cancel).await?;
	credential_from_token_response(&token, client_id)
}
