//! Port of `packages/ai/src/providers/openai-codex.ts`.

use std::sync::Arc;

use crate::models::Provider;

/// The openai-codex provider.
pub fn openai_codex_provider() -> Arc<dyn Provider> {
	crate::providers::builtin::create_provider_from_spec("openai-codex")
}
