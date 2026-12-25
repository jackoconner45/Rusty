//! Port of `packages/ai/src/auth/oauth/google-ai-ultra.ts` (PKCE + DPoP token binding).

use std::time::Duration;

use base64::Engine;
use p256::ecdsa::{Signature, SigningKey, signature::Signer};
use rand::RngCore;
use serde_json::{Map, Value, json};
use tokio_util::sync::CancellationToken;

use crate::auth::oauth::{
	CallbackOutcome, OAuthCallbackServerOptions, OAuthError, OAuthResult, parse_authorization_input,
	start_oauth_callback_server, wait_for_callback_or_manual_input,
};
use crate::auth::types::{AuthEvent, AuthInteraction, OAuthCredential};

const AUTHORIZE_URL: &str = "https://accounts.google.com/o/oauth2/v2/auth";
const TOKEN_URL: &str = "https://oauth2.googleapis.com/token";
const QUOTA_SCOPE: &str = "https://www.googleapis.com/auth/generative-language.peruserquota";
const SCOPES: &str = "openid email profile https://www.googleapis.com/auth/generative-language.peruserquota";
const CALLBACK_PATH: &str = "/oauth2callback";
const CALLBACK_TIMEOUT_MS: u64 = 10 * 60 * 1000;

fn base64url(bytes: &[u8]) -> String {
	base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(bytes)
}

fn random_token(byte_length: usize) -> String {
	let mut bytes = vec![0u8; byte_length];
	rand::rng().fill_bytes(&mut bytes);
	base64url(&bytes)
}

#[derive(Clone, Debug)]
struct DpopKey {
	x: String,
	y: String,
	d: String,
}

impl DpopKey {
	fn generate() -> Self {
		let signing_key = loop {
			let mut bytes = [0u8; 32];
			rand::rng().fill_bytes(&mut bytes);
			if let Ok(key) = SigningKey::from_slice(&bytes) {
				break key;
			}
		};
		let point = signing_key.verifying_key().to_encoded_point(false);
		Self {
			x: base64url(point.x().map(|x| x.as_slice()).unwrap_or_default()),
			y: base64url(point.y().map(|y| y.as_slice()).unwrap_or_default()),
			d: base64url(&signing_key.to_bytes()),
		}
	}

	fn signing_key(&self) -> OAuthResult<SigningKey> {
		let bytes = base64::engine::general_purpose::URL_SAFE_NO_PAD
			.decode(&self.d)
			.map_err(|_| OAuthError::message("Stored Google DPoP key is invalid"))?;
		SigningKey::from_slice(&bytes).map_err(|_| OAuthError::message("Stored Google DPoP key is invalid"))
	}

	fn create_proof(&self, jti: &str, nonce: Option<&str>) -> OAuthResult<String> {
		let header = json!({
			"typ": "dpop+jwt",
			"alg": "ES256",
			"jwk": { "kty": "EC", "crv": "P-256", "x": self.x, "y": self.y },
		});
		let mut payload = Map::new();
		payload.insert(String::from("jti"), json!(jti));
		if let Some(nonce) = nonce {
			payload.insert(String::from("nonce"), json!(nonce));
		}
		payload.insert(String::from("htm"), json!("POST"));
		payload.insert(String::from("htu"), json!(TOKEN_URL));
		payload.insert(String::from("iat"), json!(crate::utils::diagnostics::now_ms() / 1000));
		let input = format!(
			"{}.{}",
			base64url(header.to_string().as_bytes()),
			base64url(Value::Object(payload).to_string().as_bytes())
		);
		let signature: Signature = self.signing_key()?.sign(input.as_bytes());
		Ok(format!("{input}.{}", base64url(&signature.to_bytes())))
	}
}

fn read_dpop_key(credential: &OAuthCredential) -> OAuthResult<DpopKey> {
	let key = credential
		.extra
		.get("dpopKey")
		.and_then(Value::as_object)
		.ok_or_else(|| OAuthError::message("Stored Google AI Ultra credential is missing its DPoP key"))?;
	let field = |name: &str| key.get(name).and_then(Value::as_str).map(str::to_string);
	match (field("x"), field("y"), field("d")) {
		(Some(x), Some(y), Some(d)) => Ok(DpopKey { x, y, d }),
		_ => Err(OAuthError::message("Stored Google AI Ultra DPoP key is invalid")),
	}
}

fn client_credentials() -> OAuthResult<(String, String)> {
	let client_id = crate::utils::provider_env::get_provider_env_value("RUSTY_GOOGLE_AI_ULTRA_CLIENT_ID", None);
	let client_secret = crate::utils::provider_env::get_provider_env_value("RUSTY_GOOGLE_AI_ULTRA_CLIENT_SECRET", None);
	match (client_id, client_secret) {
		(Some(client_id), Some(client_secret)) if !client_id.is_empty() && !client_secret.is_empty() => {
			Ok((client_id, client_secret))
		}
		_ => Err(OAuthError::message(
			"Google AI Ultra login requires RUSTY_GOOGLE_AI_ULTRA_CLIENT_ID and RUSTY_GOOGLE_AI_ULTRA_CLIENT_SECRET",
		)),
	}
}

struct TokenPost {
	status: u16,
	body: Value,
	nonce: Option<String>,
}

async fn post_token(
	client_id: &str,
	client_secret: &str,
	params: &[(&str, &str)],
	dpop: &str,
	cancel: CancellationToken,
) -> OAuthResult<TokenPost> {
	let client = reqwest::Client::new();
	let mut form: Vec<(&str, &str)> = params.to_vec();
	form.push(("client_id", client_id));
	form.push(("client_secret", client_secret));
	let response = tokio::select! {
		_ = cancel.cancelled() => return Err(OAuthError::Cancelled),
		result = client.post(TOKEN_URL)
			.header("Accept", "application/json")
			.header("DPoP", dpop)
			.form(&form)
			.timeout(Duration::from_secs(30))
			.send() => result.map_err(|error| OAuthError::message(error.to_string()))?,
	};
	let status = response.status().as_u16();
	let nonce = response
		.headers()
		.get("dpop-nonce")
		.and_then(|value| value.to_str().ok())
		.map(str::to_string);
	let text = response.text().await.unwrap_or_default();
	let body = serde_json::from_str(&text)
		.unwrap_or_else(|_| json!({ "error": format!("HTTP {status}"), "error_description": text }));
	Ok(TokenPost { status, body, nonce })
}

fn describe_error(prefix: &str, status: u16, body: &Value) -> OAuthError {
	let error = body.get("error").and_then(Value::as_str).unwrap_or_default();
	let description = body
		.get("error_description")
		.and_then(Value::as_str)
		.unwrap_or_default();
	OAuthError::message(format!("{prefix}: {status} {error} {description}").trim().to_string())
}

fn access_expiry(body: &Value) -> f64 {
	let expires_in = body.get("expires_in").and_then(Value::as_f64).unwrap_or(3600.0);
	crate::utils::diagnostics::now_ms() as f64 + expires_in * 1000.0 - 60_000.0
}

fn check_id_token(id_token: Option<&str>, nonce: &str, client_id: &str) -> OAuthResult<()> {
	let id_token = id_token.ok_or_else(|| OAuthError::message("Google sign-in returned no ID token"))?;
	let mut parts = id_token.split('.');
	let _header = parts.next();
	let payload = parts
		.next()
		.ok_or_else(|| OAuthError::message("Google sign-in returned an invalid ID token"))?;
	let claims: Value = base64::engine::general_purpose::URL_SAFE_NO_PAD
		.decode(payload)
		.ok()
		.and_then(|bytes| serde_json::from_slice(&bytes).ok())
		.ok_or_else(|| OAuthError::message("Google sign-in returned an invalid ID token"))?;
	let issuer_ok = matches!(
		claims.get("iss").and_then(Value::as_str),
		Some("https://accounts.google.com") | Some("accounts.google.com")
	);
	let exp = claims.get("exp").and_then(Value::as_f64).unwrap_or(0.0);
	let not_expired = exp * 1000.0 > crate::utils::diagnostics::now_ms() as f64 - 60_000.0;
	if !issuer_ok
		|| claims.get("aud").and_then(Value::as_str) != Some(client_id)
		|| claims.get("nonce").and_then(Value::as_str) != Some(nonce)
		|| !not_expired
	{
		return Err(OAuthError::message(
			"Google sign-in returned an ID token that failed validation",
		));
	}
	Ok(())
}

async fn finish_sign_in(
	client_id: &str,
	client_secret: &str,
	code: &str,
	verifier: &str,
	nonce: &str,
	redirect_uri: &str,
	dpop_key: &DpopKey,
	interaction: &dyn AuthInteraction,
) -> OAuthResult<OAuthCredential> {
	interaction.notify(AuthEvent::Progress {
		message: String::from("Finishing sign-in..."),
	});
	use sha2::{Digest, Sha256};
	let jti = base64url(&Sha256::digest(code.as_bytes()));
	let proof = dpop_key.create_proof(&jti, None)?;
	let post = post_token(
		client_id,
		client_secret,
		&[
			("grant_type", "authorization_code"),
			("code", code),
			("code_verifier", verifier),
			("redirect_uri", redirect_uri),
		],
		&proof,
		interaction.signal(),
	)
	.await?;
	let access = post.body.get("access_token").and_then(Value::as_str);
	let refresh = post.body.get("refresh_token").and_then(Value::as_str);
	let (Some(access), Some(refresh)) = (access, refresh) else {
		return Err(describe_error("Google sign-in failed", post.status, &post.body));
	};
	if post.status != 200 {
		return Err(describe_error("Google sign-in failed", post.status, &post.body));
	}
	let scope = post.body.get("scope").and_then(Value::as_str).unwrap_or_default();
	if !scope.split(' ').any(|scope| scope == QUOTA_SCOPE) {
		return Err(OAuthError::message(
			"Google did not grant access to the Google AI Ultra plan. Try signing in again.",
		));
	}
	check_id_token(post.body.get("id_token").and_then(Value::as_str), nonce, client_id)?;
	let mut extra = serde_json::Map::new();
	extra.insert(
		String::from("dpopKey"),
		json!({ "kty": "EC", "crv": "P-256", "x": dpop_key.x, "y": dpop_key.y, "d": dpop_key.d }),
	);
	Ok(OAuthCredential {
		access: access.to_string(),
		refresh: refresh.to_string(),
		expires: access_expiry(&post.body),
		extra,
	})
}

pub async fn login(interaction: &dyn AuthInteraction) -> OAuthResult<OAuthCredential> {
	let (client_id, client_secret) = client_credentials()?;
	let (verifier, challenge) = crate::auth::oauth::pkce::generate_pkce();
	let state = random_token(32);
	let nonce = random_token(32);
	let dpop_key = DpopKey::generate();
	let callback = start_oauth_callback_server(OAuthCallbackServerOptions {
		provider_name: String::from("Google AI Ultra plan"),
		host: String::from("127.0.0.1"),
		port: 0,
		path: String::from(CALLBACK_PATH),
		redirect_host: None,
		state: Some(state.clone()),
		signal: Some(interaction.signal()),
		timeout_ms: Some(CALLBACK_TIMEOUT_MS),
	})
	.await
	.ok_or_else(|| OAuthError::message("Could not start the Google AI Ultra callback server"))?;
	let redirect_uri = callback.redirect_uri.clone();
	let query = [
		("client_id", client_id.as_str()),
		("redirect_uri", redirect_uri.as_str()),
		("response_type", "code"),
		("scope", SCOPES),
		("code_challenge", challenge.as_str()),
		("code_challenge_method", "S256"),
		("state", state.as_str()),
		("nonce", nonce.as_str()),
	]
	.iter()
	.map(|(key, value)| format!("{}={}", urlencoding::encode(key), urlencoding::encode(value)))
	.collect::<Vec<_>>()
	.join("&");
	interaction.notify(AuthEvent::AuthUrl {
        url: format!("{AUTHORIZE_URL}?{query}"),
        instructions: Some(String::from(
            "Requests on the Google AI Ultra plan follow Google's Unpaid Services terms: Google may log and review prompts and responses.",
        )),
    });
	let outcome = wait_for_callback_or_manual_input(
        interaction,
        Some(callback),
        "Continue with Google in your browser. If the browser is on another machine, paste the final URL from its address bar here:",
        &redirect_uri,
    )
    .await?;
	let code = match outcome {
		CallbackOutcome::Callback(code) => code,
		CallbackOutcome::Manual(input) => {
			let (code, parsed_state) = parse_authorization_input(&input);
			if let Some(parsed_state) = parsed_state {
				if parsed_state != state {
					return Err(OAuthError::message("OAuth state mismatch"));
				}
			}
			code.ok_or_else(|| OAuthError::message("Missing authorization code"))?
		}
	};
	finish_sign_in(
		&client_id,
		&client_secret,
		&code,
		&verifier,
		&nonce,
		&redirect_uri,
		&dpop_key,
		interaction,
	)
	.await
}

pub async fn refresh(credential: &OAuthCredential, cancel: CancellationToken) -> OAuthResult<OAuthCredential> {
	let (client_id, client_secret) = client_credentials()?;
	let dpop_key = read_dpop_key(credential)?;
	let mut nonce = credential
		.extra
		.get("dpopNonce")
		.and_then(Value::as_str)
		.map(str::to_string);
	for _ in 0..2 {
		let proof = dpop_key.create_proof(&random_token(32), nonce.as_deref())?;
		let post = post_token(
			&client_id,
			&client_secret,
			&[("grant_type", "refresh_token"), ("refresh_token", &credential.refresh)],
			&proof,
			cancel.clone(),
		)
		.await?;
		let error = post.body.get("error").and_then(Value::as_str).unwrap_or_default();
		if error == "use_dpop_nonce" {
			nonce = post.nonce;
			continue;
		}
		let access = post.body.get("access_token").and_then(Value::as_str);
		let refresh = post.body.get("refresh_token").and_then(Value::as_str);
		let (Some(access), Some(refresh)) = (access, refresh) else {
			return Err(describe_error("Google token refresh failed", post.status, &post.body));
		};
		let mut extra = credential.extra.clone();
		extra.insert(
			String::from("dpopKey"),
			json!({ "kty": "EC", "crv": "P-256", "x": dpop_key.x, "y": dpop_key.y, "d": dpop_key.d }),
		);
		if let Some(nonce) = post.nonce {
			extra.insert(String::from("dpopNonce"), json!(nonce));
		}
		return Ok(OAuthCredential {
			access: access.to_string(),
			refresh: refresh.to_string(),
			expires: access_expiry(&post.body),
			extra,
		});
	}
	Err(OAuthError::message(
		"Google token refresh failed: DPoP nonce was rejected twice",
	))
}

#[cfg(test)]
mod tests {
	use super::*;
	use p256::ecdsa::signature::Verifier;

	#[test]
	fn dpop_proof_is_es256_with_public_jwk() {
		let key = DpopKey::generate();
		let proof = key.create_proof("jti-1", Some("nonce-1")).unwrap();
		let parts: Vec<&str> = proof.split('.').collect();
		assert_eq!(parts.len(), 3);
		let header: Value = serde_json::from_slice(
			&base64::engine::general_purpose::URL_SAFE_NO_PAD
				.decode(parts[0])
				.unwrap(),
		)
		.unwrap();
		assert_eq!(header["typ"], "dpop+jwt");
		assert_eq!(header["alg"], "ES256");
		assert_eq!(header["jwk"]["crv"], "P-256");
		assert!(header["jwk"].get("d").is_none());
		let payload: Value = serde_json::from_slice(
			&base64::engine::general_purpose::URL_SAFE_NO_PAD
				.decode(parts[1])
				.unwrap(),
		)
		.unwrap();
		assert_eq!(payload["nonce"], "nonce-1");
		assert_eq!(payload["htm"], "POST");
		assert_eq!(payload["htu"], TOKEN_URL);
		assert_eq!(payload["jti"], "jti-1");
		let signature_bytes = base64::engine::general_purpose::URL_SAFE_NO_PAD
			.decode(parts[2])
			.unwrap();
		let signature = Signature::from_slice(&signature_bytes).unwrap();
		key.signing_key()
			.unwrap()
			.verifying_key()
			.verify(format!("{}.{}", parts[0], parts[1]).as_bytes(), &signature)
			.unwrap();
	}
}
