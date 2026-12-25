//! Port of `packages/ai/src/providers/meta.ts`.

use std::sync::Arc;

use crate::models::Provider;

/// The meta provider.
pub fn meta_provider() -> Arc<dyn Provider> {
	crate::providers::builtin::create_provider_from_spec("meta")
}
