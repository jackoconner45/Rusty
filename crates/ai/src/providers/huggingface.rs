//! Port of `packages/ai/src/providers/huggingface.ts`.

use std::sync::Arc;

use crate::models::Provider;

/// The huggingface provider.
pub fn huggingface_provider() -> Arc<dyn Provider> {
	crate::providers::builtin::create_provider_from_spec("huggingface")
}
