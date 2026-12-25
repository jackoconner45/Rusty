//! Port of `packages/ai/src/env-api-keys.ts`.

#![allow(
	clippy::while_let_loop,
	clippy::explicit_counter_loop,
	clippy::never_loop,
	clippy::needless_return
)]

use std::path::PathBuf;

use crate::types::ProviderEnv;
use crate::utils::provider_env::get_provider_env_value;

pub const ANTHROPIC_AUTH_TOKEN_ENV: &str = "ANTHROPIC_AUTH_TOKEN";
pub const ANTHROPIC_OAUTH_TOKEN_ENV: &str = "ANTHROPIC_OAUTH_TOKEN";
pub const ANTHROPIC_API_KEY_ENV: &str = "ANTHROPIC_API_KEY";
pub const ANTHROPIC_FEDERATION_RULE_ID_ENV: &str = "ANTHROPIC_FEDERATION_RULE_ID";
pub const ANTHROPIC_ORGANIZATION_ID_ENV: &str = "ANTHROPIC_ORGANIZATION_ID";
pub const ANTHROPIC_SERVICE_ACCOUNT_ID_ENV: &str = "ANTHROPIC_SERVICE_ACCOUNT_ID";
pub const ANTHROPIC_IDENTITY_TOKEN_FILE_ENV: &str = "ANTHROPIC_IDENTITY_TOKEN_FILE";
pub const ANTHROPIC_WORKSPACE_ID_ENV: &str = "ANTHROPIC_WORKSPACE_ID";

fn has_vertex_adc_credentials(env: Option<&ProviderEnv>) -> bool {
	if let Some(path) = get_provider_env_value("GOOGLE_APPLICATION_CREDENTIALS", env) {
		return PathBuf::from(path).is_file();
	}
	let Some(home) = std::env::var("HOME").ok() else {
		return false;
	};
	PathBuf::from(home)
		.join(".config/gcloud/application_default_credentials.json")
		.is_file()
}

/// Environment variables that provide an API key for a provider, in priority order.
pub fn get_api_key_env_vars(provider: &str) -> Option<Vec<&'static str>> {
	if provider == "github-copilot" {
		return Some(vec!["COPILOT_GITHUB_TOKEN"]);
	}
	// ANTHROPIC_AUTH_TOKEN participates in env discovery/status, but `get_env_api_key()`
	// skips it because requests must pass it as `Authorization: Bearer`.
	if provider == "anthropic" {
		return Some(vec![
			ANTHROPIC_AUTH_TOKEN_ENV,
			ANTHROPIC_OAUTH_TOKEN_ENV,
			ANTHROPIC_API_KEY_ENV,
		]);
	}
	let env_vars: &[&str] = match provider {
		"ant-ling" => &["ANT_LING_API_KEY"],
		"qwen-token-plan" => &["QWEN_TOKEN_PLAN_TEAM_API_KEY", "QWEN_TOKEN_PLAN_API_KEY"],
		"qwen-token-plan-cn" => &["QWEN_TOKEN_PLAN_TEAM_CN_API_KEY", "QWEN_TOKEN_PLAN_CN_API_KEY"],
		"qwen-token-plan-individual" => &["QWEN_TOKEN_PLAN_INDIVIDUAL_API_KEY", "QWEN_TOKEN_PLAN_API_KEY"],
		"qwen-token-plan-individual-cn" => &["QWEN_TOKEN_PLAN_INDIVIDUAL_CN_API_KEY", "QWEN_TOKEN_PLAN_CN_API_KEY"],
		"openai" => &["OPENAI_API_KEY"],
		"azure" => &["AZURE_OPENAI_API_KEY"],
		"nvidia" => &["NVIDIA_API_KEY"],
		"deepseek" => &["DEEPSEEK_API_KEY"],
		"google" => &["GEMINI_API_KEY"],
		"google-vertex" => &["GOOGLE_CLOUD_API_KEY"],
		"groq" => &["GROQ_API_KEY"],
		"cerebras" => &["CEREBRAS_API_KEY"],
		"xai" => &["XAI_API_KEY"],
		"typesafe" => &["TYPESAFE_API_KEY"],
		"radius" => &["RADIUS_API_KEY"],
		"openrouter" => &["OPENROUTER_API_KEY"],
		"vercel-ai-gateway" => &["AI_GATEWAY_API_KEY"],
		"zai" => &["ZAI_API_KEY"],
		"zai-coding-cn" => &["ZAI_CODING_CN_API_KEY"],
		"mistral" => &["MISTRAL_API_KEY"],
		"minimax" => &["MINIMAX_API_KEY"],
		"minimax-cn" => &["MINIMAX_CN_API_KEY"],
		"moonshotai" | "moonshotai-cn" => &["MOONSHOT_API_KEY"],
		"huggingface" => &["HF_TOKEN"],
		"fireworks" => &["FIREWORKS_API_KEY"],
		"together" => &["TOGETHER_API_KEY"],
		"baseten" => &["BASETEN_API_KEY"],
		"opencode" | "opencode-go" => &["OPENCODE_API_KEY"],
		"kimi-coding" => &["KIMI_API_KEY"],
		"meta" => &["META_API_KEY"],
		"cloudflare-workers-ai" | "cloudflare-ai-gateway" => &["CLOUDFLARE_API_KEY"],
		"xiaomi" => &["XIAOMI_API_KEY"],
		"xiaomi-token-plan-cn" => &["XIAOMI_TOKEN_PLAN_CN_API_KEY"],
		"xiaomi-token-plan-ams" => &["XIAOMI_TOKEN_PLAN_AMS_API_KEY"],
		"xiaomi-token-plan-sgp" => &["XIAOMI_TOKEN_PLAN_SGP_API_KEY"],
		_ => return None,
	};
	Some(env_vars.to_vec())
}

/// Find configured environment variables that can provide an API key for a provider.
pub fn find_env_keys(provider: &str, env: Option<&ProviderEnv>) -> Option<Vec<String>> {
	let env_vars = get_api_key_env_vars(provider)?;
	let found: Vec<String> = env_vars
		.into_iter()
		.filter(|name| get_provider_env_value(name, env).is_some())
		.map(String::from)
		.collect();
	if found.is_empty() { None } else { Some(found) }
}

/// Get an API key for a provider from known environment variables.
pub fn get_env_api_key(provider: &str, env: Option<&ProviderEnv>) -> Option<String> {
	if let Some(env_keys) = find_env_keys(provider, env) {
		if !env_keys.is_empty() {
			let api_key_env = if provider == "anthropic" {
				env_keys.iter().find(|key| key.as_str() != ANTHROPIC_AUTH_TOKEN_ENV)
			} else {
				env_keys.first()
			};
			if let Some(api_key_env) = api_key_env {
				return get_provider_env_value(api_key_env, env);
			}
		}
	}

	if provider == "google-vertex" {
		let has_credentials = has_vertex_adc_credentials(env);
		let has_project = get_provider_env_value("GOOGLE_CLOUD_PROJECT", env).is_some()
			|| get_provider_env_value("GCLOUD_PROJECT", env).is_some();
		let has_location = get_provider_env_value("GOOGLE_CLOUD_LOCATION", env).is_some();
		if has_credentials && has_project && has_location {
			return Some(String::from("<authenticated>"));
		}
	}

	if provider == "amazon-bedrock" {
		let authenticated = get_provider_env_value("AWS_PROFILE", env).is_some()
			|| (get_provider_env_value("AWS_ACCESS_KEY_ID", env).is_some()
				&& get_provider_env_value("AWS_SECRET_ACCESS_KEY", env).is_some())
			|| get_provider_env_value("AWS_BEARER_TOKEN_BEDROCK", env).is_some()
			|| get_provider_env_value("AWS_CONTAINER_CREDENTIALS_RELATIVE_URI", env).is_some()
			|| get_provider_env_value("AWS_CONTAINER_CREDENTIALS_FULL_URI", env).is_some()
			|| get_provider_env_value("AWS_WEB_IDENTITY_TOKEN_FILE", env).is_some();
		if authenticated {
			return Some(String::from("<authenticated>"));
		}
	}

	None
}
