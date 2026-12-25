//! Port of `packages/ai/src/providers/xiaomi.ts`.

use std::sync::Arc;

use crate::models::Provider;

/// The xiaomi provider.
pub fn xiaomi_provider() -> Arc<dyn Provider> {
	crate::providers::builtin::create_provider_from_spec("xiaomi")
}
