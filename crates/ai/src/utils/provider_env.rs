//! Port of `packages/ai/src/utils/provider-env.ts`.

use crate::types::ProviderEnv;

/// Resolve a provider env value from scoped overrides, then the process environment.
pub fn get_provider_env_value(name: &str, env: Option<&ProviderEnv>) -> Option<String> {
	if let Some(value) = env.and_then(|env| env.get(name)).filter(|value| !value.is_empty()) {
		return Some(value.clone());
	}
	std::env::var(name).ok().filter(|value| !value.is_empty())
}
