//! Port of `packages/ai/src/providers/nvidia.ts`.

use std::sync::Arc;

use crate::models::Provider;

/// The nvidia provider.
pub fn nvidia_provider() -> Arc<dyn Provider> {
	crate::providers::builtin::create_provider_from_spec("nvidia")
}
