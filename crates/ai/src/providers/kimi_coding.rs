//! Port of `packages/ai/src/providers/kimi-coding.ts`.

use std::sync::Arc;

use crate::models::Provider;

/// The kimi-coding provider.
pub fn kimi_coding_provider() -> Arc<dyn Provider> {
	crate::providers::builtin::create_provider_from_spec("kimi-coding")
}
