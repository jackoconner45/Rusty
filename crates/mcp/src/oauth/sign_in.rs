//! Port of `packages/mcp/src/oauth/sign-in.ts`: sign-in to an OAuth-protected MCP server in two
//! halves (`start_mcp_sign_in` refreshes or prepares the browser step; `complete_mcp_sign_in` exchanges
//! the code).

use std::sync::{Arc, Mutex};

use futures::FutureExt;
use tokio_util::sync::CancellationToken;
use url::Url;

use crate::auth_provider::FetchHandle;
use crate::protocol::jsonrpc::{McpError, OAuthError};

use super::auth_provider::{RefreshStoredOptions, refresh_stored_tokens};
use super::callback::OAuthCallback;
use super::client_settings::{
	McpOAuthClientOptions, McpOAuthSettings, create_oauth_client_provider, offers_client_metadata_document,
	registered_redirect_urls, timed_fetch,
};
use super::flow::OAuthClientProvider;
use super::flow::{OAuthFlowOptions, OAuthFlowResult, authorize_mcp, step_up_scope};
use super::provider::{McpOAuthState, McpOAuthStateStore};
use super::types::OAuthChallenge;

/// Options of both halves of a sign-in. Pass the same values to both.
#[derive(Clone)]
pub struct McpSignInOptions {
	pub client: McpOAuthClientOptions,
	/// Redirect URI chosen by the caller: a loopback one, or the application's https callback route.
	pub redirect_url: String,
	/// The server's challenge that asked for the sign-in; its resource metadata URL and scope apply.
	pub challenge: Option<OAuthChallenge>,
	pub signal: Option<CancellationToken>,
	pub fetch: Option<FetchHandle>,
}

/// The browser step of a sign-in. Plain data, so an application can persist it.
#[derive(Clone, Debug, PartialEq)]
pub struct McpSignInRedirect {
	/// Open in the user's browser.
	pub authorization_url: String,
	/// The redirect URI of the authorization request.
	pub redirect_url: String,
	/// The `state` parameter the authorization response must carry.
	pub state: String,
	/// The scope requested, if any.
	pub scope: Option<String>,
}

#[derive(Clone, Debug, PartialEq)]
pub enum McpSignInStart {
	Authorized,
	Redirect(McpSignInRedirect),
}

/// An authorization response: from a callback server, a callback route, or a pasted redirect URL.
pub type McpAuthorizationResponse = OAuthCallback;

/// First half of a sign-in.
pub async fn start_mcp_sign_in(options: McpSignInOptions) -> Result<McpSignInStart, McpError> {
	if options.signal.as_ref().is_some_and(CancellationToken::is_cancelled) {
		return Err(McpError::SignInCancelled);
	}
	// A refresh keeps the granted scope; a server asking for more needs the browser step.
	let step_up = options
		.challenge
		.as_ref()
		.and_then(|challenge| challenge.error.as_deref())
		== Some("insufficient_scope");
	if !step_up && refresh_before_sign_in(&options).await? == OAuthFlowResult::Authorized {
		return Ok(McpSignInStart::Authorized);
	}
	cancellable(options.signal.clone(), || async move {
		start_browser_step(options, step_up).await.map(McpSignInStart::Redirect)
	})
	.await
}

async fn refresh_before_sign_in(options: &McpSignInOptions) -> Result<OAuthFlowResult, McpError> {
	let store = Arc::clone(&options.client.store);
	let store_for_work = Arc::clone(&store);
	let options_for_work = options.clone();
	let signal = options.signal.clone();
	let cell: Arc<Mutex<Option<Result<OAuthFlowResult, McpError>>>> = Arc::new(Mutex::new(None));
	let work_cell = Arc::clone(&cell);
	let work = Box::new(move || {
		async move {
			// The lock may arrive after the sign-in was cancelled: return at once, so it is released.
			if signal.as_ref().is_some_and(CancellationToken::is_cancelled) {
				return Ok(());
			}
			let state = store_for_work.load().await?;
			let Some(state) = state else {
				return Ok(());
			};
			if state
				.tokens
				.as_ref()
				.and_then(|tokens| tokens.refresh_token.clone())
				.is_none()
			{
				return Ok(());
			}
			if options_for_work.client.settings.client_registration.as_deref() == Some("cimd")
				&& state.client_information.is_some()
				&& options_for_work.client.settings.client_id.is_none()
			{
				return Ok(());
			}
			let result = refresh_stored_tokens(
				&options_for_work.client,
				state.clone(),
				RefreshStoredOptions {
					fetch: options_for_work.fetch.clone(),
					challenge: options_for_work.challenge.clone(),
					redirect_url: Some(options_for_work.redirect_url.clone()),
				},
			)
			.await;
			*work_cell.lock().expect("sign-in cell") = Some(result);
			Ok(())
		}
		.boxed()
	});
	let refreshed = async {
		match store.with_refresh_lock(work).await {
			Ok(()) => Ok(cell
				.lock()
				.expect("sign-in cell")
				.take()
				.unwrap_or(Ok(OAuthFlowResult::Redirect))?),
			Err(error) => Err(error),
		}
	};
	match until_aborted(options.signal.as_ref(), refreshed.boxed()).await {
		Ok(result) => Ok(result),
		Err(error) => {
			// Another process is refreshing and took too long. The user signs in instead.
			if matches!(error, McpError::OAuth(OAuthError::RefreshLockBusy)) {
				return Ok(OAuthFlowResult::Redirect);
			}
			Err(error)
		}
	}
}

/// A promise, or a cancellation as soon as `signal` aborts. The promise keeps running.
async fn until_aborted<T, F>(signal: Option<&CancellationToken>, promise: F) -> Result<T, McpError>
where
	F: std::future::Future<Output = Result<T, McpError>>,
{
	let Some(signal) = signal else {
		return promise.await;
	};
	tokio::select! {
		result = promise => result,
		_ = signal.cancelled() => Err(McpError::SignInCancelled),
	}
}

async fn start_browser_step(options: McpSignInOptions, step_up: bool) -> Result<McpSignInRedirect, McpError> {
	let stored = options.client.store.load().await?;
	if let Some(stored) = &stored {
		options.client.store.save(state_for_sign_in(stored, &options)).await?;
	}
	let authorization_url: Arc<Mutex<Option<Url>>> = Arc::new(Mutex::new(None));
	let url_cell = Arc::clone(&authorization_url);
	let provider = Arc::new(create_oauth_client_provider(
		&options.client,
		options.redirect_url.clone(),
		Arc::new(move |url: Url| {
			*url_cell.lock().expect("authorization url") = Some(url);
		}),
	));
	let challenged = if step_up {
		step_up_scope(
			stored
				.as_ref()
				.and_then(|stored| stored.tokens.as_ref())
				.and_then(|tokens| tokens.scope.as_deref()),
			options
				.challenge
				.as_ref()
				.and_then(|challenge| challenge.scope.as_deref()),
		)
	} else {
		options.challenge.as_ref().and_then(|challenge| challenge.scope.clone())
	};
	let scope = merge_scopes([options.client.settings.scope.as_deref(), challenged.as_deref()]);
	let flow = OAuthFlowOptions {
		scope,
		skip_refresh: true,
		..flow_options(&options)
	};
	authorize_mcp(provider.clone(), flow).await?;
	let Some(url) = authorization_url.lock().expect("authorization url").clone() else {
		return Err(McpError::other("OAuth flow did not produce an authorization URL"));
	};
	let query: std::collections::HashMap<String, String> = url.query_pairs().into_owned().collect();
	let requested_scope = query.get("scope").cloned().filter(|scope| !scope.is_empty());
	let redirect_url = query
		.get("redirect_uri")
		.cloned()
		.unwrap_or_else(|| options.redirect_url.clone());
	Ok(McpSignInRedirect {
		authorization_url: url.to_string(),
		redirect_url,
		state: provider.state().await.unwrap_or_default(),
		scope: requested_scope,
	})
}

/// The stored state for a browser step: without the last sign-in's `state`, and without a client that
/// cannot use `redirect_url`, along with its tokens.
fn state_for_sign_in(stored: &McpOAuthState, options: &McpSignInOptions) -> McpOAuthState {
	let settings = &options.client.settings;
	let mut next = stored.clone();
	next.oauth_state = None;
	let keep_client = settings.client_id.is_some()
		|| match &stored.client_information {
			Some(client) => {
				settings.client_registration.as_deref() != Some("cimd")
					&& registered_redirect_urls(Some(client)).contains(&options.redirect_url)
			}
			None => offers_client_metadata_document(
				settings,
				options.client.client_metadata_documents.as_ref(),
				&options.redirect_url,
			),
		};
	if !keep_client {
		next.client_information = None;
		next.tokens = None;
		next.tokens_expire_at = None;
	}
	next
}

/// Scopes of both lists, each once.
fn merge_scopes<const N: usize>(scopes: [Option<&str>; N]) -> Option<String> {
	let mut merged: Vec<String> = Vec::new();
	for scope in scopes.into_iter().flatten() {
		for part in scope.split_whitespace().filter(|part| !part.is_empty()) {
			if !merged.iter().any(|existing| existing == part) {
				merged.push(part.to_owned());
			}
		}
	}
	if merged.is_empty() {
		None
	} else {
		Some(merged.join(" "))
	}
}

/// Second half of a sign-in: exchanges the authorization code of `response` and saves the tokens.
pub async fn complete_mcp_sign_in(
	options: McpSignInOptions,
	authorization: McpSignInRedirect,
	response: McpAuthorizationResponse,
) -> Result<(), McpError> {
	cancellable(options.signal.clone(), || {
		let options = options.clone();
		let authorization = authorization.clone();
		let response = response.clone();
		async move {
			if response.state != authorization.state {
				return Err(McpError::other(
					"The authorization response belongs to a different sign-in",
				));
			}
			// The stored PKCE verifier belongs to the latest sign-in.
			let stored_state = options.client.store.load().await?.and_then(|state| state.oauth_state);
			if stored_state.as_deref() != Some(authorization.state.as_str()) {
				return Err(McpError::other(
					"Another sign-in to this MCP server started since; sign in again",
				));
			}
			let provider = Arc::new(create_oauth_client_provider(
				&options.client,
				options.redirect_url.clone(),
				Arc::new(|_| {}),
			));
			let flow = OAuthFlowOptions {
				scope: authorization.scope.clone(),
				authorization_redirect_url: Some(authorization.redirect_url.clone()),
				authorization_code: Some(response.code.clone()),
				iss: response.iss.clone(),
				..flow_options(&options)
			};
			authorize_mcp(provider.clone(), flow).await?;
			Ok(())
		}
	})
	.await
}

/// `authorize_mcp` options of a sign-in, without the scope.
fn flow_options(options: &McpSignInOptions) -> OAuthFlowOptions {
	let fetch = options
		.fetch
		.clone()
		.map(timed_fetch)
		.unwrap_or_else(|| timed_fetch(crate::auth_provider::default_fetch()));
	let mut flow = OAuthFlowOptions::new(
		Url::parse(&options.client.server_url).unwrap_or_else(|_| Url::parse("http://invalid").expect("valid")),
	);
	flow.fetch = Some(fetch);
	flow.signal = options.signal.clone();
	flow.resource_metadata_url = options
		.challenge
		.as_ref()
		.and_then(|challenge| challenge.resource_metadata_url.clone());
	flow.authorization_server_metadata_url = options.client.settings.auth_server_metadata_url.clone();
	flow
}

/// Run `fn`, reporting an abort of `signal` as `SignInCancelled`.
pub async fn cancellable<T, F, Fut>(signal: Option<CancellationToken>, f: F) -> Result<T, McpError>
where
	F: FnOnce() -> Fut,
	Fut: std::future::Future<Output = Result<T, McpError>>,
{
	if signal.as_ref().is_some_and(CancellationToken::is_cancelled) {
		return Err(McpError::SignInCancelled);
	}
	match signal {
		Some(signal) => {
			tokio::select! {
				result = f() => result,
				_ = signal.cancelled() => Err(McpError::SignInCancelled),
			}
		}
		None => f().await,
	}
}

/// The state store of a sign-in, for callers that need its type.
pub type SignInStateStore = Arc<dyn McpOAuthStateStore>;

#[allow(dead_code)]
fn settings_scope(settings: &McpOAuthSettings) -> Option<String> {
	settings.scope.clone()
}
