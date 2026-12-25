//! Port of `packages/ai/src/providers/fireworks.ts`.

use std::sync::Arc;

use crate::models::Provider;

/// The fireworks provider.
pub fn fireworks_provider() -> Arc<dyn Provider> {
	crate::providers::builtin::create_provider_from_spec("fireworks")
}
