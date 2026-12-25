//! Port of the observer contract of `packages/ai/src/auth/oauth/load.ts`.
//!
//! Rust links every flow directly, so the loaders return the flow adapter immediately.

use std::sync::Arc;

use crate::auth::helpers::OAuthFlowAuth;
use crate::auth::types::OAuthAuth;

fn flow(provider_id: &str) -> Arc<dyn OAuthAuth> {
	Arc::new(OAuthFlowAuth::from_provider(provider_id).expect("known OAuth provider"))
}

pub fn load_anthropic_oauth() -> Arc<dyn OAuthAuth> {
	flow("anthropic")
}

pub fn load_openai_codex_oauth() -> Arc<dyn OAuthAuth> {
	flow("openai-codex")
}

pub fn load_openai_chatgpt_oauth() -> Arc<dyn OAuthAuth> {
	flow("openai")
}

pub fn load_github_copilot_oauth() -> Arc<dyn OAuthAuth> {
	flow("github-copilot")
}

pub fn load_google_ai_ultra_oauth() -> Arc<dyn OAuthAuth> {
	flow("google-ai-ultra")
}

pub fn load_openrouter_oauth() -> Arc<dyn OAuthAuth> {
	flow("openrouter")
}

pub fn load_kimi_coding_oauth() -> Arc<dyn OAuthAuth> {
	flow("kimi-coding")
}

pub fn load_meta_oauth() -> Arc<dyn OAuthAuth> {
	flow("meta")
}

pub fn load_xai_oauth() -> Arc<dyn OAuthAuth> {
	flow("xai")
}

pub fn load_radius_oauth() -> Arc<dyn OAuthAuth> {
	flow("radius")
}
