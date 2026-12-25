//! Port of `packages/ai/src/providers/github-copilot.ts`.

use std::sync::Arc;

use crate::models::Provider;

/// The github-copilot provider.
pub fn github_copilot_provider() -> Arc<dyn Provider> {
	crate::providers::builtin::create_provider_from_spec("github-copilot")
}
