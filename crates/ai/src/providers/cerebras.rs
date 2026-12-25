//! Port of `packages/ai/src/providers/cerebras.ts`.

use std::sync::Arc;

use crate::models::Provider;

/// The cerebras provider.
pub fn cerebras_provider() -> Arc<dyn Provider> {
	crate::providers::builtin::create_provider_from_spec("cerebras")
}
