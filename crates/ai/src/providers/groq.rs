//! Port of `packages/ai/src/providers/groq.ts`.

use std::sync::Arc;

use crate::models::Provider;

/// The groq provider.
pub fn groq_provider() -> Arc<dyn Provider> {
	crate::providers::builtin::create_provider_from_spec("groq")
}
