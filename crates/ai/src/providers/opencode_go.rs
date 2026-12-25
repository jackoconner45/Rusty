//! Port of `packages/ai/src/providers/opencode-go.ts`.

use std::sync::Arc;

use crate::models::Provider;

/// The opencode-go provider.
pub fn opencode_go_provider() -> Arc<dyn Provider> {
	crate::providers::builtin::create_provider_from_spec("opencode-go")
}
