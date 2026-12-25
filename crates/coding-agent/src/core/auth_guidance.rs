//! Port of `packages/coding-agent/src/core/auth-guidance.ts`.

use crate::config::get_docs_path;
use crate::utils::paths::PathInputOptions;
use crate::utils::paths::resolve_path;

const UNKNOWN_PROVIDER: &str = "unknown";

pub fn get_provider_login_help() -> String {
	let docs = get_docs_path();
	let providers = resolve_path("providers.md", &docs, &PathInputOptions::default());
	let models = resolve_path("models.md", &docs, &PathInputOptions::default());
	format!("Use /login to log into a provider via OAuth or API key. See:\n  {providers}\n  {models}")
}

pub fn format_no_models_available_message() -> String {
	format!("No models available. {}", get_provider_login_help())
}

pub fn format_no_model_selected_message() -> String {
	format!(
		"No model selected.\n\n{}\n\nThen use /model to select a model.",
		get_provider_login_help()
	)
}

pub fn format_no_api_key_found_message(provider: &str) -> String {
	let provider_display = if provider == UNKNOWN_PROVIDER {
		"the selected model"
	} else {
		provider
	};
	format!(
		"No API key found for {provider_display}.\n\n{}",
		get_provider_login_help()
	)
}

#[cfg(test)]
mod tests {
	use super::*;

	#[test]
	fn names_unknown_provider_as_selected_model() {
		assert!(format_no_api_key_found_message("unknown").contains("the selected model"));
		assert!(format_no_api_key_found_message("anthropic").contains("anthropic"));
	}
}
