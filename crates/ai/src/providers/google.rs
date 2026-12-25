//! Port of `packages/ai/src/providers/google.ts`.

use std::sync::Arc;

use crate::models::Provider;

/// The google provider.
pub fn google_provider() -> Arc<dyn Provider> {
	crate::providers::builtin::create_provider_from_spec("google")
}
