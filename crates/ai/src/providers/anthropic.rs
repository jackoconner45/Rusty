//! Port of `packages/ai/src/providers/anthropic.ts`.

use std::sync::Arc;

use crate::models::Provider;

/// The anthropic provider.
pub fn anthropic_provider() -> Arc<dyn Provider> {
	crate::providers::builtin::create_provider_from_spec("anthropic")
}
