//! Port of `packages/mcp/src/oauth/client-settings.ts`: the OAuth client of one MCP server.

use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use base64::Engine;
use futures::future::BoxFuture;
use sha2::{Digest, Sha256};
use url::Url;

use crate::auth_provider::{FetchHandle, FetchRequest, FetchResponse};
use crate::protocol::jsonrpc::McpError;

use super::flow::OAuthClientMetadataDocument;
use super::provider::{ClientMetadataDocumentCallback, McpOAuthProvider, McpOAuthProviderOptions, McpOAuthStateStore};
use super::types::{AuthorizationServerMetadata, OAuthClientInformationMixed};

/// Client settings of one MCP server, usually from the application's configuration.
#[derive(Clone, Debug, Default)]
pub struct McpOAuthSettings {
	pub client_id: Option<String>,
	/// Already resolved.
	pub client_secret: Option<String>,
	pub callback_port: Option<u16>,
	pub callback_url: Option<String>,
	pub scope: Option<String>,
	pub client_name: Option<String>,
	pub client_registration: Option<String>,
	/// Authorization server metadata document to use instead of discovery.
	pub auth_server_metadata_url: Option<Url>,
}

/// The Client ID Metadata Documents an application publishes.
#[derive(Clone)]
pub struct McpClientMetadataDocuments {
	pub base_url: String,
	/// Whether the documents list `redirect_url`. Loopback redirect URIs match on any port (RFC 8252).
	pub lists_redirect_url: Arc<dyn Fn(&str) -> bool + Send + Sync>,
}

impl std::fmt::Debug for McpClientMetadataDocuments {
	fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
		f.debug_struct("McpClientMetadataDocuments")
			.field("base_url", &self.base_url)
			.finish()
	}
}

pub type RefreshLockWork = Box<dyn FnOnce() -> BoxFuture<'static, Result<(), McpError>> + Send>;

/// State store of one MCP server, with a lock that keeps other processes from refreshing at once.
#[async_trait]
pub trait McpOAuthServerStore: McpOAuthStateStore {
	/// Run `work` while no other process refreshes the server's tokens.
	async fn with_refresh_lock(&self, work: RefreshLockWork) -> Result<(), McpError>;
}

/// The OAuth client of one MCP server: where its state lives, its settings, and the application's identity.
#[derive(Clone)]
pub struct McpOAuthClientOptions {
	pub server_url: String,
	pub store: Arc<dyn McpOAuthServerStore>,
	pub settings: McpOAuthSettings,
	/// `client_name` for dynamic client registration unless `settings.clientName` names another.
	pub client_name: String,
	/// Omitted: dynamic client registration only.
	pub client_metadata_documents: Option<McpClientMetadataDocuments>,
}

/// An [`McpOAuthProvider`] for the client, redirecting to `redirect_url` or the document's variant.
pub fn create_oauth_client_provider(
	options: &McpOAuthClientOptions,
	redirect_url: String,
	on_redirect: Arc<dyn Fn(Url) + Send + Sync>,
) -> McpOAuthProvider {
	let settings = options.settings.clone();
	let documents = options.client_metadata_documents.clone();
	let server_url = options.server_url.clone();
	let client_name = options
		.settings
		.client_name
		.clone()
		.unwrap_or_else(|| options.client_name.clone());
	let document_redirect = redirect_url.clone();
	let document_server_url = server_url.clone();
	let document_callback: Option<ClientMetadataDocumentCallback> = if offers_client_metadata_document(
		&settings,
		documents.as_ref(),
		&redirect_url,
	) {
		let settings = settings.clone();
		let documents = documents.clone();
		Some(Arc::new(move |metadata| {
			let Some(documents) = &documents else {
				return Err(McpError::other(format!(
					"oauth.clientRegistration \"cimd\" needs Client ID Metadata Documents that list the redirect URI {document_redirect}"
				)));
			};
			if !(documents.lists_redirect_url)(&document_redirect) {
				return Err(McpError::other(format!(
					"oauth.clientRegistration \"cimd\" needs Client ID Metadata Documents that list the redirect URI {document_redirect}"
				)));
			}
			let document =
				client_metadata_document(&document_server_url, &document_redirect, metadata, &documents.base_url);
			if document.is_none() && settings.client_registration.as_deref() == Some("cimd") {
				return Err(McpError::other(
					"The authorization server does not support Client ID Metadata Documents for public clients; remove oauth.clientRegistration \"cimd\"",
				));
			}
			Ok(document)
		}))
	} else {
		None
	};
	let mut client_metadata = super::types::OAuthClientMetadata {
		client_name: Some(client_name),
		..Default::default()
	};
	client_metadata.redirect_uris = vec![redirect_url.clone()];
	McpOAuthProvider::new(McpOAuthProviderOptions {
		server_url,
		redirect_url,
		client_metadata,
		client_metadata_document: document_callback,
		client_id: settings.client_id.clone(),
		client_secret: settings.client_secret.clone(),
		store: Some(options.store.clone() as Arc<dyn McpOAuthStateStore>),
		on_redirect,
	})
}

/// Whether the client may identify with a Client ID Metadata Document instead of registering.
pub fn offers_client_metadata_document(
	settings: &McpOAuthSettings,
	documents: Option<&McpClientMetadataDocuments>,
	redirect_url: &str,
) -> bool {
	let registration = settings.client_registration.as_deref().unwrap_or("auto");
	if registration != "auto" {
		return registration == "cimd";
	}
	settings.client_id.is_none()
		&& settings.client_name.is_none()
		&& documents.is_some_and(|documents| (documents.lists_redirect_url)(redirect_url))
}

/// The Client ID Metadata Document to use, or None when the server does not support them.
fn client_metadata_document(
	server_url: &str,
	redirect_url: &str,
	metadata: Option<&AuthorizationServerMetadata>,
	base_url: &str,
) -> Option<OAuthClientMetadataDocument> {
	let metadata = metadata?;
	if metadata.client_id_metadata_document_supported != Some(true)
		|| !metadata
			.token_endpoint_auth_methods_supported
			.as_ref()
			.is_some_and(|methods| methods.iter().any(|method| method == "none"))
	{
		return None;
	}
	if metadata.authorization_response_iss_parameter_supported == Some(true) {
		return Some(OAuthClientMetadataDocument {
			url: format!("{base_url}/client.json"),
			redirect_url: redirect_url.to_owned(),
		});
	}
	let mut redirect = Url::parse(redirect_url).ok()?;
	let path = server_specific_path(redirect.path(), server_url);
	redirect.set_path(&path);
	Some(OAuthClientMetadataDocument {
		url: format!("{base_url}/{}/client.json", callback_id(server_url)),
		redirect_url: redirect.to_string(),
	})
}

/// The path of the redirect URI of a server-specific document: `<path>/<callback ID>`.
pub fn server_specific_path(path: &str, server_url: &str) -> String {
	format!("{}/{}", path.strip_suffix('/').unwrap_or(path), callback_id(server_url))
}

/// 12 characters identifying an MCP server URL in callback paths, computed like Codex does.
fn callback_id(server_url: &str) -> String {
	let mut url = Url::parse(server_url).unwrap_or_else(|_| Url::parse("http://invalid").expect("valid"));
	url.set_fragment(None);
	let digest = Sha256::digest(url.to_string().as_bytes());
	base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(&digest[..9])
}

/// Redirect URIs a stored client was registered with.
pub fn registered_redirect_urls(client: Option<&OAuthClientInformationMixed>) -> Vec<String> {
	client
		.and_then(|client| client.redirect_uris.clone())
		.unwrap_or_default()
}

/// Bounds each request to the authorization server.
const OAUTH_REQUEST_TIMEOUT_MS: u64 = 15_000;

/// `fetch` with a per-request timeout, on top of the request's own signal.
pub fn timed_fetch(fetch: FetchHandle) -> FetchHandle {
	struct TimedFetch {
		inner: FetchHandle,
	}

	#[async_trait]
	impl crate::auth_provider::McpFetch for TimedFetch {
		async fn fetch(&self, mut request: FetchRequest) -> Result<FetchResponse, McpError> {
			let timeout = tokio_util::sync::CancellationToken::new();
			let timeout_task = timeout.clone();
			tokio::spawn(async move {
				tokio::time::sleep(Duration::from_millis(OAUTH_REQUEST_TIMEOUT_MS)).await;
				timeout_task.cancel();
			});
			request.signal = Some(match request.signal.take() {
				Some(signal) => {
					let child = timeout.child_token();
					let child_clone = child.clone();
					tokio::spawn(async move {
						signal.cancelled().await;
						child_clone.cancel();
					});
					child
				}
				None => timeout,
			});
			self.inner.fetch(request).await
		}
	}

	Arc::new(TimedFetch { inner: fetch })
}

const CALLBACK_HOST: &str = "127.0.0.1";
const CALLBACK_PATH: &str = "/callback";

/// Redirect URI when the settings name none and no client is stored.
pub const DEFAULT_REDIRECT_URL: &str = "http://127.0.0.1/callback";

/// Where the loopback callback server listens and the redirect URI it serves.
#[derive(Clone, Debug, PartialEq)]
pub struct LoopbackSettings {
	/// The redirect URI, without the port unless one is configured.
	pub url: String,
	/// Address to listen on.
	pub host: String,
	/// Host name in the redirect URI.
	pub redirect_host: String,
	pub port: Option<u16>,
	pub path: String,
	/// The exact redirect URI, when the port is fixed.
	pub fixed_redirect_url: Option<String>,
}

/// The loopback callback settings of `settings`.
pub fn loopback_settings(settings: &McpOAuthSettings) -> LoopbackSettings {
	let configured = settings
		.callback_url
		.clone()
		.unwrap_or_else(|| DEFAULT_REDIRECT_URL.to_owned());
	let mut url = Url::parse(&configured)
		.unwrap_or_else(|_| Url::parse(DEFAULT_REDIRECT_URL).expect("valid default redirect URL"));
	let host = url.host_str().unwrap_or(CALLBACK_HOST).to_owned();
	let port = url.port().or(settings.callback_port);
	let mut fixed_redirect_url = None;
	// A configured URI with a port is sent exactly as written, since servers compare it as a string.
	if url.port().is_some() {
		fixed_redirect_url = settings.callback_url.clone();
	} else if let Some(port) = port {
		let _ = url.set_port(Some(port));
		fixed_redirect_url = Some(url.to_string());
	}
	let address = host.trim_start_matches('[').trim_end_matches(']').to_owned();
	LoopbackSettings {
		url: configured,
		// `localhost` is served on 127.0.0.1; browsers fall back to it when ::1 refuses.
		host: if address == "localhost" {
			CALLBACK_HOST.to_owned()
		} else {
			address.clone()
		},
		redirect_host: address,
		port,
		path: url.path().to_owned(),
		fixed_redirect_url,
	}
}
