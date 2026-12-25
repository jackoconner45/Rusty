//! Port of `packages/ai/src/providers/deepseek.ts`.

use std::sync::Arc;

use crate::models::Provider;

/// The deepseek provider.
pub fn deepseek_provider() -> Arc<dyn Provider> {
	crate::providers::builtin::create_provider_from_spec("deepseek")
}
