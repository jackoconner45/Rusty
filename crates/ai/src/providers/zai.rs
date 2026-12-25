//! Port of `packages/ai/src/providers/zai.ts`.

use std::sync::Arc;

use crate::models::Provider;

/// The zai provider.
pub fn zai_provider() -> Arc<dyn Provider> {
	crate::providers::builtin::create_provider_from_spec("zai")
}
