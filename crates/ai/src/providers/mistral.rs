//! Port of `packages/ai/src/providers/mistral.ts`.

use std::sync::Arc;

use crate::models::Provider;

/// The mistral provider.
pub fn mistral_provider() -> Arc<dyn Provider> {
	crate::providers::builtin::create_provider_from_spec("mistral")
}
