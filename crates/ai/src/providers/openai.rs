//! Port of `packages/ai/src/providers/openai.ts`.

use std::sync::Arc;

use crate::models::Provider;

/// The openai provider.
pub fn openai_provider() -> Arc<dyn Provider> {
	crate::providers::builtin::create_provider_from_spec("openai")
}
