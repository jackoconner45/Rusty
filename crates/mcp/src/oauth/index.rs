//! Port of `packages/mcp/src/oauth/index.ts`: the public OAuth surface.

pub use super::auth_provider::{
	McpAuthProvider, McpAuthProviderOptions, RefreshStoredOptions, create_mcp_auth_provider, refresh_stored_tokens,
};
pub use super::callback::{OAuthCallback, OAuthCallbackPage, OAuthCallbackServer, OAuthCallbackServerOptions};
pub use super::client_settings::{
	DEFAULT_REDIRECT_URL, LoopbackSettings, McpClientMetadataDocuments, McpOAuthClientOptions, McpOAuthServerStore,
	McpOAuthSettings, RefreshLockWork, create_oauth_client_provider, loopback_settings,
	offers_client_metadata_document, registered_redirect_urls, server_specific_path, timed_fetch,
};
pub use super::discovery::{
	build_authorization_server_discovery_urls, discover_authorization_server_metadata, discover_oauth_server_info,
	discover_protected_resource_metadata, parse_www_authenticate, resource_url_from_server_url, select_resource,
};
pub use super::errors::OAuthError;
pub use super::flow::{
	AddClientAuthentication, OAuthClientMetadataDocument, OAuthClientProvider, OAuthFlowOptions, OAuthFlowResult,
	StartAuthorization, StartAuthorizationOptions, TokenRequestOptions, adapt_oauth_provider, authorize_mcp,
	exchange_authorization_code, refresh_authorization, register_client, start_authorization, step_up_scope,
};
pub use super::loopback::{
	LoopbackSignInOptions, McpLoopbackCallback, RedirectUrlPrompt, WaitForLoopbackOptions, listen_for_loopback_sign_in,
	response_from_redirect_url, wait_for_loopback_sign_in,
};
pub use super::provider::{
	ClientMetadataDocumentCallback, McpOAuthProvider, McpOAuthProviderOptions, McpOAuthState, McpOAuthStateStore,
	MemoryOAuthStateStore,
};
pub use super::sign_in::{
	McpAuthorizationResponse, McpSignInOptions, McpSignInRedirect, McpSignInStart, cancellable, complete_mcp_sign_in,
	start_mcp_sign_in,
};
pub use super::types::{
	AuthorizationServerMetadata, OAuthChallenge, OAuthClientInformation, OAuthClientInformationFull,
	OAuthClientInformationMixed, OAuthClientMetadata, OAuthDiscoveryState, OAuthProtectedResourceMetadata,
	OAuthServerInfo, OAuthTokens,
};
