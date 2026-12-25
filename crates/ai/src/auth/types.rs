//! Port of `packages/ai/src/auth/types.ts` and the provider auth contracts.

use std::collections::BTreeMap;
use std::sync::Arc;

use async_trait::async_trait;
use futures::future::BoxFuture;
use serde::{Deserialize, Serialize};
use tokio_util::sync::CancellationToken;

use crate::auth::context::AuthContext;
use crate::auth::credential_store::AuthError;
use crate::types::{ProviderEnv, ProviderHeaders};

/// A prompt shown by a login flow.
#[derive(Clone, Debug, PartialEq)]
pub enum AuthPrompt {
	Text {
		message: String,
		placeholder: Option<String>,
		signal: Option<CancellationToken>,
	},
	Secret {
		message: String,
		placeholder: Option<String>,
		signal: Option<CancellationToken>,
	},
	Select {
		message: String,
		options: Vec<AuthSelectOption>,
		default: Option<String>,
		signal: Option<CancellationToken>,
	},
	ManualCode {
		message: String,
		placeholder: String,
		signal: Option<CancellationToken>,
	},
}

#[derive(Clone, Debug, PartialEq)]
pub struct AuthSelectOption {
	pub id: String,
	pub label: String,
	pub description: Option<String>,
}

impl AuthPrompt {
	pub fn message(&self) -> &str {
		match self {
			AuthPrompt::Text { message, .. }
			| AuthPrompt::Secret { message, .. }
			| AuthPrompt::Select { message, .. }
			| AuthPrompt::ManualCode { message, .. } => message,
		}
	}
}

#[derive(Clone, Debug, PartialEq)]
pub struct AuthInfoLink {
	pub url: String,
	pub label: Option<String>,
}

/// A notification emitted while a login flow runs.
#[derive(Clone, Debug, PartialEq)]
pub enum AuthEvent {
	Info {
		message: String,
		links: Vec<AuthInfoLink>,
	},
	AuthUrl {
		url: String,
		instructions: Option<String>,
	},
	Progress {
		message: String,
	},
	DeviceCode {
		user_code: String,
		verification_uri: String,
		/// Offer best-effort browser opening on user confirmation. Defaults to true; clients may ignore it.
		open_browser_on_confirm: Option<bool>,
		/// Offer copying of userCode on user confirmation, replacing the clipboard. Defaults to true.
		copy_code_on_confirm: Option<bool>,
		interval_seconds: Option<f64>,
		expires_in_seconds: f64,
	},
}

/// Addresses a login flow can send the browser back to, as its provider accepts them.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum AuthRedirectAccepts {
	Exact { uri: String },
	Loopback { path: Option<String> },
	Any,
}

/// A login flow's request that the app catch the browser redirect.
#[derive(Clone, Debug)]
pub struct AuthRedirectRequest {
	pub accepts: AuthRedirectAccepts,
	pub state: Option<String>,
	pub signal: CancellationToken,
}

/// A redirect caught by the app for a login flow.
pub trait AuthRedirect: Send + Sync {
	fn uri(&self) -> String;
	fn wait(&self) -> BoxFuture<'static, Result<String, String>>;
}

/// Login interaction callbacks (mirrors `AuthInteraction`).
#[async_trait]
pub trait AuthInteraction: Send + Sync {
	fn signal(&self) -> CancellationToken;
	async fn prompt(&self, prompt: AuthPrompt) -> Result<String, String>;
	fn notify(&self, event: AuthEvent);
	/// Optional app-owned redirect catcher; absent by default so flows listen locally.
	async fn catch_redirect(&self, _request: AuthRedirectRequest) -> Result<Option<Arc<dyn AuthRedirect>>, String> {
		Ok(None)
	}
}

/// Optional cancellation for public auth and credential operations.
#[derive(Clone, Debug, Default)]
pub struct AuthOperationOptions {
	pub cancel: Option<CancellationToken>,
}

/// App-supplied context for `Models.login`.
#[derive(Clone, Default)]
pub struct LoginOptions {
	pub device_id: Option<Arc<dyn Fn() -> String + Send + Sync>>,
	pub agent_name: Option<String>,
}

impl std::fmt::Debug for LoginOptions {
	fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
		formatter
			.debug_struct("LoginOptions")
			.field("device_id", &self.device_id.as_ref().map(|_| "<fn>"))
			.field("agent_name", &self.agent_name)
			.finish()
	}
}

/// Request auth for a single model request.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct ModelAuth {
	pub api_key: Option<String>,
	pub headers: Option<ProviderHeaders>,
	pub base_url: Option<String>,
}

/// Stored api-key credential.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ApiKeyCredential {
	#[serde(default, skip_serializing_if = "Option::is_none")]
	pub key: Option<String>,
	#[serde(default, skip_serializing_if = "Option::is_none")]
	pub env: Option<ProviderEnv>,
}

/// Stored canonical OAuth credential.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct OAuthCredential {
	pub refresh: String,
	pub access: String,
	pub expires: f64,
	#[serde(flatten)]
	pub extra: serde_json::Map<String, serde_json::Value>,
}

/// One type-tagged credential per provider.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type")]
pub enum Credential {
	#[serde(rename = "api_key")]
	ApiKey(ApiKeyCredential),
	#[serde(rename = "oauth")]
	OAuth(OAuthCredential),
}

impl Credential {
	pub fn api_key_type(&self) -> &'static str {
		match self {
			Credential::ApiKey(_) => "api_key",
			Credential::OAuth(_) => "oauth",
		}
	}
}

/// Non-secret credential metadata for account/status enumeration.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CredentialInfo {
	pub provider_id: String,
	#[serde(rename = "type")]
	pub credential_type: String,
}

/// Result of resolving auth for a model.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct AuthResult {
	pub auth: ModelAuth,
	pub env: Option<ProviderEnv>,
	pub source: Option<String>,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct AuthCheck {
	pub source: Option<String>,
	pub credential_type: AuthType,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AuthType {
	#[default]
	ApiKey,
	OAuth,
}

/// Api-key auth: stored key/provider env plus ambient sources.
#[async_trait]
pub trait ApiKeyAuth: Send + Sync {
	fn name(&self) -> &str;
	/// Environment variables that provide an API key, in priority order.
	fn env_vars(&self) -> Vec<String> {
		Vec::new()
	}
	/// Whether the provider offers interactive login for this method.
	fn has_login(&self) -> bool {
		false
	}
	async fn login(&self, _interaction: &dyn AuthInteraction) -> Result<ApiKeyCredential, AuthError> {
		Err(AuthError::Unsupported(format!(
			"{} does not support api key login",
			self.name()
		)))
	}
	fn has_check(&self) -> bool {
		false
	}
	async fn check(
		&self,
		_ctx: &dyn AuthContext,
		_credential: Option<&ApiKeyCredential>,
		_cancel: &CancellationToken,
	) -> Result<Option<AuthCheck>, AuthError> {
		Ok(None)
	}
	async fn resolve(
		&self,
		ctx: &dyn AuthContext,
		credential: Option<&ApiKeyCredential>,
		cancel: &CancellationToken,
	) -> Result<Option<AuthResult>, AuthError>;
}

/// OAuth auth: login, refresh, and side-effect-free request auth derivation.
#[async_trait]
pub trait OAuthAuth: Send + Sync {
	fn name(&self) -> &str;
	fn is_subscription(&self) -> bool {
		false
	}
	fn login_label(&self) -> Option<&str> {
		None
	}
	fn signed_in_label(&self) -> Option<&str> {
		None
	}
	async fn login(
		&self,
		interaction: &dyn AuthInteraction,
		options: &LoginOptions,
	) -> Result<OAuthCredential, AuthError>;
	async fn refresh(
		&self,
		credential: &OAuthCredential,
		cancel: &CancellationToken,
	) -> Result<OAuthCredential, AuthError>;
	async fn to_auth(&self, credential: &OAuthCredential) -> Result<ModelAuth, AuthError>;
}

/// Provider auth. At least one of `api_key`/`oauth` is present.
#[derive(Clone, Default)]
pub struct ProviderAuth {
	pub api_key: Option<Arc<dyn ApiKeyAuth>>,
	pub oauth: Option<Arc<dyn OAuthAuth>>,
}

impl std::fmt::Debug for ProviderAuth {
	fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
		formatter
			.debug_struct("ProviderAuth")
			.field("api_key", &self.api_key.as_ref().map(|auth| auth.name()))
			.field("oauth", &self.oauth.as_ref().map(|auth| auth.name()))
			.finish()
	}
}

/// Backwards-compatible descriptor struct retained for callers that inspect OAuth metadata.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct OAuthAuthInfo {
	pub name: String,
	pub is_subscription: bool,
	pub login_label: Option<String>,
	pub signed_in_label: Option<String>,
}

impl OAuthAuthInfo {
	pub fn from_auth(auth: &dyn OAuthAuth) -> Self {
		Self {
			name: auth.name().to_string(),
			is_subscription: auth.is_subscription(),
			login_label: auth.login_label().map(str::to_string),
			signed_in_label: auth.signed_in_label().map(str::to_string),
		}
	}
}

// Keep helper map type available to provider auth modules.
pub type HeaderMap = BTreeMap<String, String>;
