//! Port of `packages/ai/src/providers/moonshotai.ts`.

use std::sync::Arc;

use crate::models::Provider;

/// The moonshotai provider.
pub fn moonshotai_provider() -> Arc<dyn Provider> {
	crate::providers::builtin::create_provider_from_spec("moonshotai")
}
