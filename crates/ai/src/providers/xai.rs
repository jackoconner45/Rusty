//! Port of `packages/ai/src/providers/xai.ts`.

use std::sync::Arc;

use crate::models::Provider;

/// The xai provider.
pub fn xai_provider() -> Arc<dyn Provider> {
	crate::providers::builtin::create_provider_from_spec("xai")
}
