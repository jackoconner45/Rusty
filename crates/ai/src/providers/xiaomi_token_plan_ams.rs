//! Port of `packages/ai/src/providers/xiaomi-token-plan-ams.ts`.

use std::sync::Arc;

use crate::models::Provider;

/// The xiaomi-token-plan-ams provider.
pub fn xiaomi_token_plan_ams_provider() -> Arc<dyn Provider> {
	crate::providers::builtin::create_provider_from_spec("xiaomi-token-plan-ams")
}
