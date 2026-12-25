//! Port of `packages/ai/src/providers/minimax.ts`.

use std::sync::Arc;

use crate::models::Provider;

/// The minimax provider.
pub fn minimax_provider() -> Arc<dyn Provider> {
	crate::providers::builtin::create_provider_from_spec("minimax")
}
