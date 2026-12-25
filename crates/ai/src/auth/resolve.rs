//! Port of `packages/ai/src/auth/resolve.ts`.

use std::collections::HashMap;
use std::sync::{Arc, Mutex, OnceLock};
use std::time::Duration;

use tokio::sync::Mutex as AsyncMutex;
use tokio_util::sync::CancellationToken;

use crate::auth::context::{AuthContext, OverlayAuthContext};
use crate::auth::credential_store::{AuthError, CredentialStore};
use crate::auth::types::{ApiKeyCredential, AuthResult, Credential, OAuthAuth, ProviderAuth};
use crate::types::ProviderEnv;

const DEFAULT_OAUTH_MINIMUM_VALIDITY_MS: f64 = 5.0 * 60.0 * 1000.0;
const DEFAULT_OAUTH_REFRESH_TIMEOUT_MS: u64 = 15_000;

/// Overrides for one resolution.
#[derive(Clone, Debug, Default)]
pub struct AuthResolutionOverrides {
	pub api_key: Option<String>,
	pub env: Option<ProviderEnv>,
	pub min_oauth_validity_ms: Option<f64>,
	pub cancel: Option<CancellationToken>,
}

fn provider_locks() -> &'static Mutex<HashMap<String, Arc<AsyncMutex<()>>>> {
	static LOCKS: OnceLock<Mutex<HashMap<String, Arc<AsyncMutex<()>>>>> = OnceLock::new();
	LOCKS.get_or_init(|| Mutex::new(HashMap::new()))
}

fn provider_lock(provider_id: &str) -> Arc<AsyncMutex<()>> {
	let mut locks = provider_locks().lock().unwrap_or_else(|poisoned| poisoned.into_inner());
	locks
		.entry(provider_id.to_string())
		.or_insert_with(|| Arc::new(AsyncMutex::new(())))
		.clone()
}

/// Resolve provider auth for one request.
pub async fn resolve_provider_auth(
	provider_id: &str,
	auth: &ProviderAuth,
	credentials: &dyn CredentialStore,
	auth_context: &dyn AuthContext,
	overrides: Option<&AuthResolutionOverrides>,
) -> Result<Option<AuthResult>, AuthError> {
	let cancel = overrides
		.and_then(|overrides| overrides.cancel.clone())
		.unwrap_or_default();
	if cancel.is_cancelled() {
		return Err(AuthError::Aborted);
	}
	let overlay = overrides.and_then(|overrides| overrides.env.as_ref());
	let request_context: &dyn AuthContext = match overlay {
		Some(env) => &OverlayAuthContext::new(auth_context, env),
		None => auth_context,
	};
	if let (Some(api_key), Some(api_key_auth)) = (overrides.and_then(|o| o.api_key.as_ref()), auth.api_key.as_ref()) {
		let credential = ApiKeyCredential {
			key: Some(api_key.clone()),
			env: overrides.and_then(|overrides| overrides.env.clone()),
		};
		return resolve_api_key(request_context, api_key_auth.as_ref(), Some(&credential), &cancel).await;
	}
	let stored = credentials.read(provider_id)?;
	if let Some(stored) = stored {
		match stored {
			Credential::OAuth(stored) => {
				let Some(oauth) = auth.oauth.as_ref() else {
					return Ok(None);
				};
				return resolve_stored_oauth(
					credentials,
					provider_id,
					oauth.as_ref(),
					stored,
					&cancel,
					overrides.and_then(|overrides| overrides.min_oauth_validity_ms),
				)
				.await;
			}
			Credential::ApiKey(stored) => {
				let Some(api_key_auth) = auth.api_key.as_ref() else {
					return Ok(None);
				};
				let credential = match overlay {
					Some(env) => {
						let mut merged = stored.env.clone().unwrap_or_default();
						merged.extend(env.iter().map(|(key, value)| (key.clone(), value.clone())));
						ApiKeyCredential {
							key: stored.key,
							env: Some(merged),
						}
					}
					None => stored,
				};
				return resolve_api_key(request_context, api_key_auth.as_ref(), Some(&credential), &cancel).await;
			}
		}
	}
	match auth.api_key.as_ref() {
		Some(api_key_auth) => resolve_api_key(request_context, api_key_auth.as_ref(), None, &cancel).await,
		None => Ok(None),
	}
}

async fn resolve_api_key(
	ctx: &dyn AuthContext,
	api_key_auth: &dyn crate::auth::types::ApiKeyAuth,
	credential: Option<&ApiKeyCredential>,
	cancel: &CancellationToken,
) -> Result<Option<AuthResult>, AuthError> {
	api_key_auth
		.resolve(ctx, credential, cancel)
		.await
		.map_err(|error| AuthError::Message(format!("API key auth failed: {}", error)))
}

async fn resolve_stored_oauth(
	credentials: &dyn CredentialStore,
	provider_id: &str,
	oauth: &dyn OAuthAuth,
	stored: crate::auth::types::OAuthCredential,
	cancel: &CancellationToken,
	min_validity_ms: Option<f64>,
) -> Result<Option<AuthResult>, AuthError> {
	let minimum_validity_ms = DEFAULT_OAUTH_MINIMUM_VALIDITY_MS.max(min_validity_ms.unwrap_or(0.0));
	let expires_soon = |credential: &crate::auth::types::OAuthCredential| {
		crate::utils::diagnostics::now_ms() as f64 + minimum_validity_ms >= credential.expires
	};
	let mut credential = stored;
	if expires_soon(&credential) {
		let post = refresh_stored_oauth_credential(credentials, provider_id, oauth, expires_soon, cancel).await?;
		let Some(post) = post else {
			return Ok(None);
		};
		credential = post;
		if min_validity_ms.is_some() && expires_soon(&credential) {
			return Err(AuthError::Message(format!(
				"OAuth refresh returned a token that expires too soon for {provider_id}"
			)));
		}
	}
	if cancel.is_cancelled() {
		return Err(AuthError::Aborted);
	}
	let auth = oauth
		.to_auth(&credential)
		.await
		.map_err(|error| AuthError::Message(format!("OAuth auth derivation failed for {provider_id}: {error}")))?;
	Ok(Some(AuthResult {
		auth,
		env: None,
		source: Some(String::from("OAuth")),
	}))
}

/// Refresh a stored OAuth credential under a per-provider lock and persist it.
pub async fn refresh_stored_oauth_credential(
	credentials: &dyn CredentialStore,
	provider_id: &str,
	oauth: &dyn OAuthAuth,
	needs_refresh: impl Fn(&crate::auth::types::OAuthCredential) -> bool + Send + Sync,
	cancel: &CancellationToken,
) -> Result<Option<crate::auth::types::OAuthCredential>, AuthError> {
	let lock = provider_lock(provider_id);
	let guard = tokio::select! {
		_ = cancel.cancelled() => return Err(AuthError::Aborted),
		guard = lock.lock() => guard,
	};
	let current = credentials.read(provider_id)?;
	let Some(Credential::OAuth(current_credential)) = current else {
		drop(guard);
		return Ok(None);
	};
	if !needs_refresh(&current_credential) {
		drop(guard);
		return Ok(Some(current_credential));
	}
	let refreshed = tokio::time::timeout(
		Duration::from_millis(DEFAULT_OAUTH_REFRESH_TIMEOUT_MS),
		oauth.refresh(&current_credential, &CancellationToken::new()),
	)
	.await
	.map_err(|_| AuthError::Message(format!("OAuth refresh failed for {provider_id}: timed out")))?
	.map_err(|error| AuthError::Message(format!("OAuth refresh failed for {provider_id}: {error}")))?;
	let stored = credentials.modify(provider_id, &mut |current| match current {
		Some(Credential::OAuth(_)) => Ok(Some(Credential::OAuth(refreshed.clone()))),
		other => Ok(other),
	})?;
	drop(guard);
	match stored {
		Some(Credential::OAuth(credential)) => Ok(Some(credential)),
		_ => Ok(None),
	}
}

// Compatibility helpers for callers that still inspect credential env.
pub fn credential_env(credential: &Credential) -> Option<ProviderEnv> {
	match credential {
		Credential::ApiKey(credential) => credential.env.clone(),
		Credential::OAuth(_) => None,
	}
}
