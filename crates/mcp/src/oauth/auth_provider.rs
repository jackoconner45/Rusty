//! Port of `packages/mcp/src/oauth/auth-provider.ts`: the auth provider for connections to an
//! OAuth-protected MCP server. It sends the stored token and refreshes it, never starting a browser.

use std::sync::{Arc, Mutex};
use std::time::{SystemTime, UNIX_EPOCH};

use async_trait::async_trait;
use futures::FutureExt;
use futures::future::{BoxFuture, Shared};
use url::Url;

use crate::auth_provider::{AuthProvider, FetchHandle, UnauthorizedContext};
use crate::protocol::jsonrpc::{McpError, OAuthError};

use super::client_settings::{
	DEFAULT_REDIRECT_URL, McpOAuthClientOptions, McpOAuthSettings, RefreshLockWork, create_oauth_client_provider,
	loopback_settings, registered_redirect_urls, timed_fetch,
};
use super::discovery::parse_www_authenticate;
use super::flow::{OAuthFlowOptions, OAuthFlowResult, authorize_mcp};
use super::provider::McpOAuthState;
use super::types::OAuthChallenge;

/// An [`AuthProvider`] that can say when its refreshes have finished.
#[async_trait]
pub trait McpAuthProvider: AuthProvider {
	/// Resolves when no refresh is running, so shutdown does not drop rotated tokens before they are saved.
	async fn settled(&self);
}

/// Access tokens this close to expiry are refreshed before they are sent.
const REFRESH_SKEW_MS: u64 = 30_000;

fn now_ms() -> u64 {
	SystemTime::now()
		.duration_since(UNIX_EPOCH)
		.map(|duration| duration.as_millis() as u64)
		.unwrap_or(0)
}

type SharedUnit = Shared<BoxFuture<'static, Result<(), McpError>>>;

pub struct McpAuthProviderOptions {
	pub client: McpOAuthClientOptions,
	pub settings: Arc<dyn Fn() -> McpOAuthSettings + Send + Sync>,
	pub on_challenge: Arc<dyn Fn(OAuthChallenge) + Send + Sync>,
	/// A redirect URI the application signs in with, such as its https callback route.
	pub redirect_url: Option<String>,
	/// The fetch a refresh before the token expires goes through.
	pub fetch: Option<FetchHandle>,
}

/// Auth provider for MCP connections: sends the stored access token and refreshes it when it is about
/// to expire or after a 401. Reports `AuthorizationRequired` when the user has to sign in.
pub fn create_mcp_auth_provider(options: McpAuthProviderOptions) -> Arc<dyn McpAuthProvider> {
	Arc::new(McpAuthProviderImpl {
		options,
		refreshing: Mutex::new(None),
	})
}

struct McpAuthProviderImpl {
	options: McpAuthProviderOptions,
	refreshing: Mutex<Option<SharedUnit>>,
}

impl McpAuthProviderImpl {
	fn refresh(
		&self,
		stale_token: Option<String>,
		fetch: FetchHandle,
		challenge: Option<OAuthChallenge>,
	) -> SharedUnit {
		let mut refreshing = self.refreshing.lock().expect("oauth refresh");
		if let Some(refreshing) = refreshing.clone() {
			return refreshing;
		}
		let options = self.options.client.clone();
		let settings = Arc::clone(&self.options.settings);
		let redirect_url = self.options.redirect_url.clone();
		let future = async move {
			let cell: Arc<Mutex<Option<Result<OAuthFlowResult, McpError>>>> = Arc::new(Mutex::new(None));
			let work_cell = Arc::clone(&cell);
			let store = Arc::clone(&options.store);
			let stale = stale_token.clone();
			let work_options = options.clone();
			let challenge_for_work = challenge.clone();
			let work: RefreshLockWork = Box::new(move || {
				async move {
					let state = store.load().await?;
					let Some(state) = state else {
						return Ok(());
					};
					let current = state.tokens.as_ref().map(|tokens| tokens.access_token.clone());
					if current != stale {
						return Ok(());
					}
					if state
						.tokens
						.as_ref()
						.and_then(|tokens| tokens.refresh_token.clone())
						.is_none()
					{
						*work_cell.lock().expect("refresh cell") =
							Some(Err(McpError::OAuth(OAuthError::AuthorizationRequired)));
						return Ok(());
					}
					let mut client = work_options.clone();
					client.settings = settings();
					let result = refresh_stored_tokens(
						&client,
						state,
						RefreshStoredOptions {
							fetch: Some(fetch.clone()),
							challenge: challenge_for_work,
							redirect_url: redirect_url.clone(),
						},
					)
					.await;
					*work_cell.lock().expect("refresh cell") = Some(result);
					Ok(())
				}
				.boxed()
			});
			options.store.with_refresh_lock(work).await?;
			let result = cell
				.lock()
				.expect("refresh cell")
				.take()
				.unwrap_or(Ok(OAuthFlowResult::Redirect))?;
			if result == OAuthFlowResult::Redirect {
				return Err(McpError::OAuth(OAuthError::AuthorizationRequired));
			}
			Ok(())
		}
		.boxed()
		.shared();
		*refreshing = Some(future.clone());
		future
	}

	async fn clear_when_done(&self, _future: &SharedUnit) {
		*self.refreshing.lock().expect("oauth refresh") = None;
	}
}

#[async_trait]
impl AuthProvider for McpAuthProviderImpl {
	async fn token(&self) -> Option<String> {
		let pending = {
			let refreshing = self.refreshing.lock().expect("oauth refresh");
			refreshing.clone()
		};
		if let Some(pending) = pending {
			let _ = pending.await;
		}
		let state = self.options.client.store.load().await.ok().flatten();
		let token = state
			.as_ref()
			.and_then(|state| state.tokens.as_ref())
			.map(|tokens| tokens.access_token.clone());
		let expired = state.as_ref().is_some_and(|state| {
			state
				.tokens_expire_at
				.is_some_and(|expires| expires.saturating_sub(REFRESH_SKEW_MS) <= now_ms())
		});
		let has_refresh = state
			.as_ref()
			.and_then(|state| state.tokens.as_ref())
			.and_then(|tokens| tokens.refresh_token.clone())
			.is_some();
		if !expired || !has_refresh {
			return token;
		}
		// Failures fall through: the request goes out with the old token and a 401 decides what happens.
		let fetch = self
			.options
			.fetch
			.clone()
			.unwrap_or_else(crate::auth_provider::default_fetch);
		let future = self.refresh(token.clone(), fetch, None);
		let _ = future.clone().await;
		self.clear_when_done(&future).await;
		self.options
			.client
			.store
			.load()
			.await
			.ok()
			.flatten()
			.and_then(|state| state.tokens.map(|tokens| tokens.access_token))
	}

	async fn on_unauthorized(&self, context: UnauthorizedContext) -> Result<(), McpError> {
		let challenge = parse_www_authenticate(context.response.header("www-authenticate"));
		(self.options.on_challenge)(challenge.clone());
		// A refresh keeps the granted scope, so more scope needs a new sign-in.
		if challenge.error.as_deref() == Some("insufficient_scope") {
			return Err(McpError::OAuth(OAuthError::AuthorizationRequired));
		}
		let future = self.refresh(context.token.clone(), context.fetch, Some(challenge));
		let result = future.clone().await;
		self.clear_when_done(&future).await;
		result
	}
}

#[async_trait]
impl McpAuthProvider for McpAuthProviderImpl {
	async fn settled(&self) {
		let pending = {
			let refreshing = self.refreshing.lock().expect("oauth refresh");
			refreshing.clone()
		};
		if let Some(pending) = pending {
			let _ = pending.await;
		}
	}
}

pub struct RefreshStoredOptions {
	pub fetch: Option<FetchHandle>,
	pub challenge: Option<OAuthChallenge>,
	pub redirect_url: Option<String>,
}

/// Refresh the tokens of `state` with the stored client (or the document it signed in with), or
/// report `Redirect` when that is not possible. Call while holding the store's refresh lock.
pub async fn refresh_stored_tokens(
	client: &McpOAuthClientOptions,
	state: McpOAuthState,
	options: RefreshStoredOptions,
) -> Result<OAuthFlowResult, McpError> {
	// Refreshing never redirects the user; the redirect URI only decides whether tokens without a
	// stored client can be refreshed with a Client ID Metadata Document.
	let mut candidates: Vec<String> = Vec::new();
	if let Some(redirect_url) = options.redirect_url.clone() {
		candidates.push(redirect_url);
	}
	if let Some(fixed) = loopback_settings(&client.settings).fixed_redirect_url {
		candidates.push(fixed);
	}
	if let Some(first) = registered_redirect_urls(state.client_information.as_ref()).first() {
		candidates.push(first.clone());
	}
	let redirect_url = candidates
		.iter()
		.find(|url| {
			client
				.client_metadata_documents
				.as_ref()
				.is_some_and(|documents| (documents.lists_redirect_url)(url))
		})
		.cloned()
		.unwrap_or_else(|| DEFAULT_REDIRECT_URL.to_owned());
	let provider = create_oauth_client_provider(client, redirect_url, Arc::new(|_url: Url| {}));
	let fetch = options
		.fetch
		.map(timed_fetch)
		.unwrap_or_else(|| timed_fetch(crate::auth_provider::default_fetch()));
	let server_url = Url::parse(&client.server_url)?;
	let flow = OAuthFlowOptions {
		server_url,
		resource_metadata_url: options
			.challenge
			.as_ref()
			.and_then(|challenge| challenge.resource_metadata_url.clone()),
		authorization_server_metadata_url: client.settings.auth_server_metadata_url.clone(),
		fetch: Some(fetch),
		refresh_only: true,
		..OAuthFlowOptions::new(Url::parse(&client.server_url)?)
	};
	authorize_mcp(Arc::new(provider), flow).await
}
