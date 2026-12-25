//! Port of `packages/mcp/src/oauth/provider.ts`: persisted OAuth state and the default provider.

use std::sync::Arc;
use std::time::{SystemTime, UNIX_EPOCH};

use async_trait::async_trait;
use base64::Engine;
use rand::RngCore;
use serde::{Deserialize, Serialize};
use url::Url;

use crate::protocol::jsonrpc::McpError;

use super::flow::{OAuthClientMetadataDocument, OAuthClientProvider};
use super::types::{
	AuthorizationServerMetadata, OAuthClientInformationMixed, OAuthClientMetadata, OAuthDiscoveryState, OAuthTokens,
};

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct McpOAuthState {
	pub server_url: String,
	#[serde(default, skip_serializing_if = "Option::is_none")]
	pub client_information: Option<OAuthClientInformationMixed>,
	#[serde(default, skip_serializing_if = "Option::is_none")]
	pub tokens: Option<OAuthTokens>,
	/// When the access token expires, in milliseconds since the epoch.
	#[serde(default, skip_serializing_if = "Option::is_none")]
	pub tokens_expire_at: Option<u64>,
	#[serde(default, skip_serializing_if = "Option::is_none")]
	pub code_verifier: Option<String>,
	#[serde(default, skip_serializing_if = "Option::is_none")]
	pub oauth_state: Option<String>,
	#[serde(default, skip_serializing_if = "Option::is_none")]
	pub discovery: Option<OAuthDiscoveryState>,
}

impl McpOAuthState {
	pub fn new(server_url: impl Into<String>) -> Self {
		McpOAuthState {
			server_url: server_url.into(),
			client_information: None,
			tokens: None,
			tokens_expire_at: None,
			code_verifier: None,
			oauth_state: None,
			discovery: None,
		}
	}
}

#[async_trait]
pub trait McpOAuthStateStore: Send + Sync {
	async fn load(&self) -> Result<Option<McpOAuthState>, McpError>;
	async fn save(&self, state: McpOAuthState) -> Result<(), McpError>;
}

#[derive(Default)]
pub struct MemoryOAuthStateStore {
	value: std::sync::Mutex<Option<McpOAuthState>>,
}

impl MemoryOAuthStateStore {
	pub fn new() -> Arc<Self> {
		Arc::new(MemoryOAuthStateStore::default())
	}
}

#[async_trait]
impl McpOAuthStateStore for MemoryOAuthStateStore {
	async fn load(&self) -> Result<Option<McpOAuthState>, McpError> {
		Ok(self.value.lock().expect("oauth state").clone())
	}

	async fn save(&self, state: McpOAuthState) -> Result<(), McpError> {
		*self.value.lock().expect("oauth state") = Some(state);
		Ok(())
	}
}

pub type ClientMetadataDocumentCallback = Arc<
	dyn Fn(Option<&AuthorizationServerMetadata>) -> Result<Option<OAuthClientMetadataDocument>, McpError> + Send + Sync,
>;

pub struct McpOAuthProviderOptions {
	pub server_url: String,
	pub redirect_url: String,
	/// Client metadata without `redirect_uris`; defaults are filled in as the reference does.
	pub client_metadata: OAuthClientMetadata,
	pub client_metadata_document: Option<ClientMetadataDocumentCallback>,
	pub client_id: Option<String>,
	pub client_secret: Option<String>,
	pub store: Option<Arc<dyn McpOAuthStateStore>>,
	pub on_redirect: Arc<dyn Fn(Url) + Send + Sync>,
}

/// Default stateful provider for one exact MCP server URL.
pub struct McpOAuthProvider {
	pub redirect_url: String,
	pub client_metadata: OAuthClientMetadata,
	client_metadata_document: Option<ClientMetadataDocumentCallback>,
	pub server_url: String,
	configured_client: Option<OAuthClientInformationMixed>,
	store: Arc<dyn McpOAuthStateStore>,
	on_redirect: Arc<dyn Fn(Url) + Send + Sync>,
	writes: tokio::sync::Mutex<()>,
}

fn now_ms() -> u64 {
	SystemTime::now()
		.duration_since(UNIX_EPOCH)
		.map(|duration| duration.as_millis() as u64)
		.unwrap_or(0)
}

impl McpOAuthProvider {
	pub fn new(options: McpOAuthProviderOptions) -> Self {
		let redirect_url = options.redirect_url;
		let mut client_metadata = options.client_metadata;
		if client_metadata.redirect_uris.is_empty() {
			client_metadata.redirect_uris = vec![redirect_url.clone()];
		}
		if client_metadata.grant_types.is_none() {
			client_metadata.grant_types = Some(vec!["authorization_code".into(), "refresh_token".into()]);
		}
		if client_metadata.response_types.is_none() {
			client_metadata.response_types = Some(vec!["code".into()]);
		}
		if client_metadata.token_endpoint_auth_method.is_none() {
			client_metadata.token_endpoint_auth_method = Some(if options.client_secret.is_some() {
				"client_secret_post".into()
			} else {
				"none".into()
			});
		}
		let server_url = Url::parse(&options.server_url)
			.map(|url| url.to_string())
			.unwrap_or(options.server_url);
		let configured_client = options.client_id.map(|client_id| OAuthClientInformationMixed {
			client_id,
			client_secret: options.client_secret,
			..OAuthClientInformationMixed::default()
		});
		McpOAuthProvider {
			redirect_url,
			client_metadata,
			client_metadata_document: options.client_metadata_document,
			server_url,
			configured_client,
			store: options
				.store
				.unwrap_or_else(|| MemoryOAuthStateStore::new() as Arc<dyn McpOAuthStateStore>),
			on_redirect: options.on_redirect,
			writes: tokio::sync::Mutex::new(()),
		}
	}

	/// Stored state for another server URL is ignored so credentials never leak across servers.
	fn own(&self, state: Option<McpOAuthState>) -> McpOAuthState {
		match state {
			Some(state) if state.server_url == self.server_url => state,
			_ => McpOAuthState::new(self.server_url.clone()),
		}
	}

	async fn load(&self) -> Result<McpOAuthState, McpError> {
		let _guard = self.writes.lock().await;
		Ok(self.own(self.store.load().await?))
	}

	async fn update<F>(&self, update: F) -> Result<(), McpError>
	where
		F: FnOnce(McpOAuthState) -> McpOAuthState,
	{
		let _guard = self.writes.lock().await;
		let state = self.own(self.store.load().await?);
		self.store.save(update(state)).await
	}
}

#[async_trait]
impl OAuthClientProvider for McpOAuthProvider {
	fn redirect_url(&self) -> String {
		self.redirect_url.clone()
	}

	fn client_metadata(&self) -> OAuthClientMetadata {
		self.client_metadata.clone()
	}

	fn client_metadata_document(
		&self,
		metadata: Option<&AuthorizationServerMetadata>,
	) -> Result<Option<OAuthClientMetadataDocument>, McpError> {
		match &self.client_metadata_document {
			Some(callback) => callback(metadata),
			None => Ok(None),
		}
	}

	async fn state(&self) -> Result<String, McpError> {
		let existing = self.load().await?.oauth_state;
		if let Some(existing) = existing {
			return Ok(existing);
		}
		let mut bytes = [0u8; 32];
		rand::rng().fill_bytes(&mut bytes);
		let state = base64::engine::general_purpose::STANDARD
			.encode(bytes)
			.replace(['+', '/', '='], "");
		let state_hex: String = bytes.iter().map(|byte| format!("{byte:02x}")).collect();
		let state = if state.is_empty() { state_hex } else { state_hex };
		self.update(|mut value| {
			value.oauth_state = Some(state.clone());
			value
		})
		.await?;
		Ok(state)
	}

	async fn client_information(&self) -> Result<Option<OAuthClientInformationMixed>, McpError> {
		if let Some(client) = &self.configured_client {
			return Ok(Some(client.clone()));
		}
		Ok(self.load().await?.client_information)
	}

	async fn save_client_information(&self, information: OAuthClientInformationMixed) -> Result<(), McpError> {
		if self.configured_client.is_some() {
			return Ok(());
		}
		self.update(|mut value| {
			value.client_information = Some(information);
			value
		})
		.await
	}

	async fn tokens(&self) -> Result<Option<OAuthTokens>, McpError> {
		Ok(self.load().await?.tokens)
	}

	async fn save_tokens(&self, tokens: OAuthTokens) -> Result<(), McpError> {
		let expires_at = tokens.expires_in.map(|expires| now_ms() + (expires * 1000.0) as u64);
		self.update(|mut value| {
			value.tokens = Some(tokens);
			value.tokens_expire_at = expires_at;
			value
		})
		.await
	}

	async fn redirect_to_authorization(&self, url: Url) -> Result<(), McpError> {
		(self.on_redirect)(url);
		Ok(())
	}

	async fn save_code_verifier(&self, verifier: String) -> Result<(), McpError> {
		self.update(|mut value| {
			value.code_verifier = Some(verifier);
			value
		})
		.await
	}

	async fn code_verifier(&self) -> Result<String, McpError> {
		self.load()
			.await?
			.code_verifier
			.ok_or_else(|| McpError::other("No OAuth PKCE code verifier is stored"))
	}

	async fn invalidate_credentials(&self, kind: &str) -> Result<(), McpError> {
		self.update(|mut value| {
			if matches!(kind, "all" | "client") {
				value.client_information = None;
			}
			if matches!(kind, "all" | "tokens") {
				value.tokens = None;
				value.tokens_expire_at = None;
			}
			if matches!(kind, "all" | "verifier") {
				value.code_verifier = None;
			}
			if matches!(kind, "all" | "discovery") {
				value.discovery = None;
			}
			if kind == "all" {
				value.oauth_state = None;
			}
			value
		})
		.await
	}

	async fn save_discovery_state(&self, discovery: OAuthDiscoveryState) -> Result<(), McpError> {
		self.update(|mut value| {
			value.discovery = Some(discovery);
			value
		})
		.await
	}

	async fn discovery_state(&self) -> Result<Option<OAuthDiscoveryState>, McpError> {
		Ok(self.load().await?.discovery)
	}
}
