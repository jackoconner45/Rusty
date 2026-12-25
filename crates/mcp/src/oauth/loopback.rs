//! Port of `packages/mcp/src/oauth/loopback.ts`: how the authorization response of a sign-in reaches a
//! local application.

use std::sync::Arc;

use futures::FutureExt;
use futures::future::BoxFuture;
use tokio_util::sync::CancellationToken;
use url::Url;

use crate::protocol::jsonrpc::McpError;

use super::callback::{OAuthCallbackPage, OAuthCallbackServer, OAuthCallbackServerOptions};
use super::client_settings::{
	McpClientMetadataDocuments, McpOAuthSettings, loopback_settings, offers_client_metadata_document,
	registered_redirect_urls, server_specific_path,
};
use super::provider::McpOAuthStateStore;
use super::sign_in::{McpAuthorizationResponse, McpSignInRedirect, cancellable};

/// A loopback callback server and the redirect URI it serves.
pub struct McpLoopbackCallback {
	pub callback: Arc<OAuthCallbackServer>,
	/// Pass to `start_mcp_sign_in` and `complete_mcp_sign_in`.
	pub redirect_url: String,
}

pub struct LoopbackSignInOptions {
	pub server_url: String,
	pub store: Arc<dyn McpOAuthStateStore>,
	pub settings: McpOAuthSettings,
	pub client_metadata_documents: Option<McpClientMetadataDocuments>,
	/// Renders the browser page after the redirect. Default: plain text.
	pub render_page: Option<Arc<dyn Fn(&OAuthCallbackPage) -> String + Send + Sync>>,
}

/// Listen for the authorization response of a sign-in on loopback, where `settings` say.
pub async fn listen_for_loopback_sign_in(options: LoopbackSignInOptions) -> Result<McpLoopbackCallback, McpError> {
	let loopback = loopback_settings(&options.settings);
	let registered = registered_redirect_urls(
		options
			.store
			.load()
			.await?
			.as_ref()
			.and_then(|state| state.client_information.as_ref()),
	)
	.first()
	.cloned();
	let port = loopback.port.or_else(|| {
		registered
			.as_ref()
			.and_then(|url| Url::parse(url).ok())
			.and_then(|url| url.port())
	});
	let offers_document = offers_client_metadata_document(
		&options.settings,
		options.client_metadata_documents.as_ref(),
		&loopback.url,
	);
	let listen_options = OAuthCallbackServerOptions {
		host: Some(loopback.host.clone()),
		redirect_host: Some(loopback.redirect_host.clone()),
		port: None,
		path: Some(loopback.path.clone()),
		extra_paths: if offers_document {
			vec![server_specific_path(&loopback.path, &options.server_url)]
		} else {
			Vec::new()
		},
		timeout_ms: None,
		render_page: options.render_page.clone(),
	};
	let callback = match (loopback.port, port) {
		(Some(configured), _) => {
			OAuthCallbackServer::listen(OAuthCallbackServerOptions {
				port: Some(configured),
				..listen_options
			})
			.await
		}
		(None, Some(stored)) => {
			match OAuthCallbackServer::listen(OAuthCallbackServerOptions {
				port: Some(stored),
				..listen_options.clone()
			})
			.await
			{
				Ok(callback) => Ok(callback),
				// A configured port is required; the stored client's port is only preferred.
				Err(_) => OAuthCallbackServer::listen(listen_options).await,
			}
		}
		(None, None) => OAuthCallbackServer::listen(listen_options).await,
	}?;
	let redirect_url = loopback
		.fixed_redirect_url
		.clone()
		.unwrap_or_else(|| callback.redirect_url.clone());
	Ok(McpLoopbackCallback { callback, redirect_url })
}

pub type RedirectUrlPrompt =
	Arc<dyn Fn(CancellationToken) -> BoxFuture<'static, Result<Option<String>, McpError>> + Send + Sync>;

pub struct WaitForLoopbackOptions {
	pub callback: Arc<OAuthCallbackServer>,
	/// The `redirect` result of `start_mcp_sign_in`.
	pub authorization: McpSignInRedirect,
	/// Ask for the redirect URL, for when the browser cannot reach the loopback callback.
	pub prompt_for_redirect_url: Option<RedirectUrlPrompt>,
	pub signal: Option<CancellationToken>,
}

/// Wait for the authorization response on a loopback callback server, or for a pasted redirect URL.
pub async fn wait_for_loopback_sign_in(options: WaitForLoopbackOptions) -> Result<McpAuthorizationResponse, McpError> {
	let controller = CancellationToken::new();
	let signal = match &options.signal {
		Some(signal) => {
			let child = controller.child_token();
			let child_clone = child.clone();
			let signal = signal.clone();
			tokio::spawn(async move {
				signal.cancelled().await;
				child_clone.cancel();
			});
			child
		}
		None => controller.clone(),
	};
	let path = Url::parse(&options.authorization.redirect_url)
		.map(|url| url.path().to_owned())
		.ok();
	let from_browser = options.callback.wait_for_callback(&options.authorization.state, path);
	let authorization = options.authorization.clone();
	let from_user = match &options.prompt_for_redirect_url {
		Some(prompt) => {
			let prompt = Arc::clone(prompt);
			let prompt_signal = signal.clone();
			async move {
				match prompt(prompt_signal).await? {
					Some(input) if !input.trim().is_empty() => response_from_redirect_url(&input, &authorization),
					_ => Err(McpError::SignInCancelled),
				}
			}
			.boxed()
		}
		None => {
			let signal = signal.clone();
			async move {
				signal.cancelled().await;
				Err(McpError::SignInCancelled)
			}
			.boxed()
		}
	};
	let from_browser = async move {
		match from_browser.await {
			Ok(result) => result,
			Err(_) => Err(McpError::SignInCancelled),
		}
	};
	let result = cancellable(options.signal.clone(), || async {
		tokio::select! {
			result = from_browser => result,
			result = from_user => result,
		}
	})
	.await;
	controller.cancel();
	result
}

/// The authorization response in a redirect URL the user pasted from the browser address bar.
pub fn response_from_redirect_url(
	input: &str,
	authorization: &McpSignInRedirect,
) -> Result<McpAuthorizationResponse, McpError> {
	let url = Url::parse(input.trim())
		.map_err(|_| McpError::other("Expected the full redirect URL from the browser address bar"))?;
	let redirect_url = Url::parse(&authorization.redirect_url)?;
	// A server-specific redirect URI tells authorization servers apart, so it must match exactly.
	if url.origin() != redirect_url.origin() || url.path() != redirect_url.path() {
		return Err(McpError::other(
			"The redirect URL does not match this sign-in's redirect URI",
		));
	}
	let query: std::collections::HashMap<String, String> = url.query_pairs().into_owned().collect();
	if let Some(error) = query.get("error") {
		return Err(McpError::other(
			query.get("error_description").cloned().unwrap_or_else(|| error.clone()),
		));
	}
	if query.get("state").map(String::as_str) != Some(authorization.state.as_str()) {
		return Err(McpError::other("The redirect URL belongs to a different sign-in"));
	}
	let Some(code) = query.get("code").cloned() else {
		return Err(McpError::other(
			"The redirect URL does not contain an authorization code",
		));
	};
	Ok(McpAuthorizationResponse {
		code,
		state: authorization.state.clone(),
		iss: query.get("iss").cloned().filter(|iss| !iss.is_empty()),
	})
}
