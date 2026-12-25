//! Port of `packages/ai/src/auth/helpers.ts` plus reusable provider auth adapters.

use std::sync::Arc;

use async_trait::async_trait;
use tokio_util::sync::CancellationToken;

use crate::auth::context::AuthContext;
use crate::auth::credential_store::AuthError;
use crate::auth::oauth;
use crate::auth::types::{
	ApiKeyAuth, ApiKeyCredential, AuthInteraction, AuthPrompt, AuthResult, LoginOptions, ModelAuth, OAuthAuth,
	OAuthAuthInfo, OAuthCredential, ProviderAuth,
};

/// Standard api-key auth: stored credential key wins, otherwise the first set env var resolves.
pub struct EnvApiKeyAuth {
	pub name: String,
	pub env_vars: Vec<String>,
}

#[async_trait]
impl ApiKeyAuth for EnvApiKeyAuth {
	fn name(&self) -> &str {
		&self.name
	}

	fn env_vars(&self) -> Vec<String> {
		self.env_vars.clone()
	}

	fn has_login(&self) -> bool {
		true
	}

	async fn login(&self, interaction: &dyn AuthInteraction) -> Result<ApiKeyCredential, AuthError> {
		let cancel = interaction.signal();
		if cancel.is_cancelled() {
			return Err(AuthError::Aborted);
		}
		let key = interaction
			.prompt(AuthPrompt::Secret {
				signal: None,
				message: format!("Enter {}", self.name),
				placeholder: None,
			})
			.await
			.map_err(AuthError::Message)?;
		if cancel.is_cancelled() {
			return Err(AuthError::Aborted);
		}
		Ok(ApiKeyCredential {
			key: Some(key),
			env: None,
		})
	}

	async fn resolve(
		&self,
		ctx: &dyn AuthContext,
		credential: Option<&ApiKeyCredential>,
		cancel: &CancellationToken,
	) -> Result<Option<AuthResult>, AuthError> {
		if cancel.is_cancelled() {
			return Err(AuthError::Aborted);
		}
		if let Some(key) = credential
			.and_then(|credential| credential.key.as_ref())
			.filter(|key| !key.is_empty())
		{
			return Ok(Some(AuthResult {
				auth: ModelAuth {
					api_key: Some(key.clone()),
					..ModelAuth::default()
				},
				env: credential.and_then(|credential| credential.env.clone()),
				source: Some(String::from("stored credential")),
			}));
		}
		for env_var in &self.env_vars {
			let value = ctx.env(env_var).await;
			if cancel.is_cancelled() {
				return Err(AuthError::Aborted);
			}
			if let Some(value) = value.filter(|value| !value.is_empty()) {
				return Ok(Some(AuthResult {
					auth: ModelAuth {
						api_key: Some(value),
						..ModelAuth::default()
					},
					env: None,
					source: Some(env_var.clone()),
				}));
			}
		}
		Ok(None)
	}
}

/// Standard api-key auth helper.
pub fn env_api_key_auth(name: impl Into<String>, env_vars: &[&str]) -> Arc<dyn ApiKeyAuth> {
	Arc::new(EnvApiKeyAuth {
		name: name.into(),
		env_vars: env_vars.iter().map(|value| value.to_string()).collect(),
	})
}

/// Keyless/ambient auth that always reports configured with no request auth values.
pub struct AmbientApiKeyAuth {
	pub name: String,
}

#[async_trait]
impl ApiKeyAuth for AmbientApiKeyAuth {
	fn name(&self) -> &str {
		&self.name
	}

	async fn resolve(
		&self,
		_ctx: &dyn AuthContext,
		_credential: Option<&ApiKeyCredential>,
		_cancel: &CancellationToken,
	) -> Result<Option<AuthResult>, AuthError> {
		Ok(Some(AuthResult::default()))
	}
}

pub fn ambient_api_key_auth(name: impl Into<String>) -> Arc<dyn ApiKeyAuth> {
	Arc::new(AmbientApiKeyAuth { name: name.into() })
}

/// OAuth adapter dispatching to the built-in flow for `provider_id`.
pub struct OAuthFlowAuth {
	pub provider_id: String,
	pub name: String,
	pub is_subscription: bool,
	pub login_label: Option<String>,
	pub signed_in_label: Option<String>,
}

impl OAuthFlowAuth {
	pub fn new(provider_id: &str, info: OAuthAuthInfo) -> Self {
		Self {
			provider_id: provider_id.to_string(),
			name: info.name,
			is_subscription: info.is_subscription,
			login_label: info.login_label,
			signed_in_label: info.signed_in_label,
		}
	}

	pub fn from_provider(provider_id: &str) -> Option<Self> {
		let (name, is_subscription, login_label) = match provider_id {
			"anthropic" => ("Anthropic (Claude Pro/Max)", true, None),
			"openai" => ("OpenAI (ChatGPT subscription)", true, Some("Sign in with ChatGPT")),
			"openai-codex" => ("OpenAI (ChatGPT Plus/Pro)", true, None),
			"github-copilot" => ("GitHub Copilot", true, None),
			"openrouter" => ("OpenRouter OAuth", false, Some("Sign in with OpenRouter")),
			"xai" => (
				"xAI (Grok/X subscription)",
				true,
				Some("Sign in with SuperGrok or X Premium"),
			),
			"kimi-coding" => ("Kimi Code (subscription)", true, Some("Sign in with Kimi Code")),
			"meta" => ("Meta (Muse subscription)", true, Some("Sign in with Meta")),
			"google-ai-ultra" => ("Google AI Ultra plan", true, Some("Sign in with Google (AI Ultra)")),
			"radius" => ("Radius", false, None),
			_ => return None,
		};
		Some(Self {
			provider_id: provider_id.to_string(),
			name: name.to_string(),
			is_subscription,
			login_label: login_label.map(str::to_string),
			signed_in_label: if provider_id == "google-ai-ultra" {
				Some(String::from("Google AI Ultra plan connected"))
			} else {
				None
			},
		})
	}
}

#[async_trait]
impl OAuthAuth for OAuthFlowAuth {
	fn name(&self) -> &str {
		&self.name
	}

	fn is_subscription(&self) -> bool {
		self.is_subscription
	}

	fn login_label(&self) -> Option<&str> {
		self.login_label.as_deref()
	}

	fn signed_in_label(&self) -> Option<&str> {
		self.signed_in_label.as_deref()
	}

	async fn login(
		&self,
		interaction: &dyn AuthInteraction,
		options: &LoginOptions,
	) -> Result<OAuthCredential, AuthError> {
		let credential = oauth::login_with_options(&self.provider_id, interaction, options)
			.await
			.map_err(|error| AuthError::Message(error.to_string()))?;
		match credential {
			crate::auth::types::Credential::OAuth(credential) => Ok(credential),
			crate::auth::types::Credential::ApiKey(_) => Err(AuthError::Message(format!(
				"{} returned an api key credential from OAuth login",
				self.name
			))),
		}
	}

	async fn refresh(
		&self,
		credential: &OAuthCredential,
		cancel: &CancellationToken,
	) -> Result<OAuthCredential, AuthError> {
		oauth::refresh_oauth_credential(&self.provider_id, credential, cancel.clone())
			.await
			.map_err(|error| AuthError::Message(error.to_string()))
	}

	async fn to_auth(&self, credential: &OAuthCredential) -> Result<ModelAuth, AuthError> {
		oauth::to_auth(&self.provider_id, credential)
			.await
			.map_err(|error| AuthError::Message(error.to_string()))
	}
}

/// Build provider auth from an api-key method and/or OAuth flow id.
pub fn provider_auth(api_key: Option<Arc<dyn ApiKeyAuth>>, oauth_provider: Option<&str>) -> ProviderAuth {
	ProviderAuth {
		api_key,
		oauth: oauth_provider
			.and_then(OAuthFlowAuth::from_provider)
			.map(|auth| Arc::new(auth) as Arc<dyn OAuthAuth>),
	}
}
