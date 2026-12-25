//! Port of `packages/ai/src/providers/openrouter.ts`.

use std::sync::Arc;

use crate::models::Provider;

/// The openrouter provider.
pub fn openrouter_provider() -> Arc<dyn Provider> {
	crate::providers::builtin::create_provider_from_spec("openrouter")
}
