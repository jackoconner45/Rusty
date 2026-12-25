//! Port of `packages/ai/src/providers/google-vertex.ts`.

use std::sync::Arc;

use crate::models::Provider;

/// The google-vertex provider.
pub fn google_vertex_provider() -> Arc<dyn Provider> {
	crate::providers::builtin::create_provider_from_spec("google-vertex")
}
