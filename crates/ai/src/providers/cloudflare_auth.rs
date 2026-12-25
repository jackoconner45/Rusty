//! Port of `packages/ai/src/providers/cloudflare-auth.ts` (env resolution core).

use crate::types::ProviderEnv;

pub const CLOUDFLARE_API_KEY: &str = "CLOUDFLARE_API_KEY";
pub const CLOUDFLARE_ACCOUNT_ID: &str = "CLOUDFLARE_ACCOUNT_ID";
pub const CLOUDFLARE_GATEWAY_ID: &str = "CLOUDFLARE_GATEWAY_ID";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CloudflareAuthKind {
	WorkersAi,
	AiGateway,
}

#[derive(Clone, Debug, PartialEq)]
pub struct ResolvedCloudflareEnv {
	pub api_key: String,
	pub env: ProviderEnv,
	pub source: String,
}

/// Resolve Cloudflare credentials field-by-field, preferring stored credential values.
pub fn resolve_cloudflare_env<F>(
	kind: CloudflareAuthKind,
	credential_key: Option<&str>,
	credential_env: Option<&ProviderEnv>,
	credential_present: bool,
	env: F,
) -> Option<ResolvedCloudflareEnv>
where
	F: Fn(&str) -> Option<String>,
{
	let resolve = |name: &str| -> Option<String> {
		let from_credential = if name == CLOUDFLARE_API_KEY {
			credential_key.map(str::to_string)
		} else {
			credential_env.and_then(|env| env.get(name).cloned())
		};
		from_credential.or_else(|| env(name))
	};
	let api_key = resolve(CLOUDFLARE_API_KEY)?;
	let account_id = resolve(CLOUDFLARE_ACCOUNT_ID)?;
	let gateway_id = if kind == CloudflareAuthKind::AiGateway {
		Some(resolve(CLOUDFLARE_GATEWAY_ID)?)
	} else {
		None
	};
	let mut resolved_env = ProviderEnv::new();
	resolved_env.insert(String::from(CLOUDFLARE_ACCOUNT_ID), account_id);
	if let Some(gateway_id) = gateway_id {
		resolved_env.insert(String::from(CLOUDFLARE_GATEWAY_ID), gateway_id);
	}
	Some(ResolvedCloudflareEnv {
		api_key,
		env: resolved_env,
		source: if credential_present {
			String::from("stored credential")
		} else {
			String::from(CLOUDFLARE_API_KEY)
		},
	})
}

use std::sync::Arc;

use crate::auth::types::ApiKeyAuth;

/// Workers AI api-key auth descriptor.
pub fn cloudflare_workers_ai_auth() -> Arc<dyn ApiKeyAuth> {
	crate::providers::auth::cloudflare_auth(CloudflareAuthKind::WorkersAi)
}

/// AI Gateway api-key auth descriptor.
pub fn cloudflare_ai_gateway_auth() -> Arc<dyn ApiKeyAuth> {
	crate::providers::auth::cloudflare_auth(CloudflareAuthKind::AiGateway)
}
