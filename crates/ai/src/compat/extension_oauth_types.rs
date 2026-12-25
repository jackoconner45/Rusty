//! Port of `packages/ai/src/compat/extension-oauth-types.ts` (type surface only).

use async_trait::async_trait;
use tokio_util::sync::CancellationToken;

pub type OAuthCredentials = crate::auth::types::OAuthCredential;

#[derive(Clone, Debug, PartialEq)]
pub struct OAuthPrompt {
	pub message: String,
	pub placeholder: Option<String>,
	pub allow_empty: Option<bool>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct OAuthAuthInfo {
	pub url: String,
	pub instructions: Option<String>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct OAuthDeviceCodeInfo {
	pub user_code: String,
	pub verification_uri: String,
	pub open_browser_on_confirm: Option<bool>,
	pub copy_code_on_confirm: Option<bool>,
	pub interval_seconds: Option<f64>,
	pub expires_in_seconds: Option<f64>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct OAuthSelectOption {
	pub id: String,
	pub label: String,
}

#[derive(Clone, Debug, PartialEq)]
pub struct OAuthSelectPrompt {
	pub message: String,
	pub options: Vec<OAuthSelectOption>,
}

#[async_trait]
pub trait OAuthLoginCallbacks: Send + Sync {
	fn on_auth(&self, info: OAuthAuthInfo);
	fn on_device_code(&self, info: OAuthDeviceCodeInfo);
	async fn on_prompt(&self, prompt: OAuthPrompt) -> Result<String, String>;
	fn on_progress(&self, _message: &str) {}
	async fn on_manual_code_input(&self) -> Result<String, String> {
		Err(String::from("manual code input is not supported"))
	}
	async fn on_select(&self, prompt: OAuthSelectPrompt) -> Option<String>;
	fn signal(&self) -> Option<CancellationToken>;
}
