//! Port of `packages/ai/src/auth/**`.

pub mod context;
pub mod credential_store;
pub mod env_api_keys;
pub mod helpers;
pub mod oauth;
pub mod resolve;
pub mod types;

pub use context::{AuthContext, DefaultAuthContext};
pub use credential_store::{AuthError, CredentialStore, FileCredentialStore, InMemoryCredentialStore};
pub use resolve::{AuthResolutionOverrides, resolve_provider_auth};
pub use types::{
	ApiKeyAuth, ApiKeyCredential, AuthCheck, AuthEvent, AuthInteraction, AuthPrompt, AuthType, Credential,
	CredentialInfo, LoginOptions, ModelAuth, OAuthAuth, ProviderAuth,
};
