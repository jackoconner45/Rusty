//! Port of `packages/ai/src/providers/opencode.ts`.

use std::sync::Arc;

use crate::models::Provider;

/// The opencode provider.
pub fn opencode_provider() -> Arc<dyn Provider> {
	crate::providers::builtin::create_provider_from_spec("opencode")
}
