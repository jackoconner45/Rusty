//! Port of `packages/ai/src/providers/together.ts`.

use std::sync::Arc;

use crate::models::Provider;

/// The together provider.
pub fn together_provider() -> Arc<dyn Provider> {
	crate::providers::builtin::create_provider_from_spec("together")
}
