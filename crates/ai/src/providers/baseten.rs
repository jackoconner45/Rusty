//! Port of `packages/ai/src/providers/baseten.ts`.

use std::sync::Arc;

use crate::models::Provider;

/// The baseten provider.
pub fn baseten_provider() -> Arc<dyn Provider> {
	crate::providers::builtin::create_provider_from_spec("baseten")
}
