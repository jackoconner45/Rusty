//! Port of `packages/ai/src/providers/xiaomi-token-plan-sgp.ts`.

use std::sync::Arc;

use crate::models::Provider;

/// The xiaomi-token-plan-sgp provider.
pub fn xiaomi_token_plan_sgp_provider() -> Arc<dyn Provider> {
	crate::providers::builtin::create_provider_from_spec("xiaomi-token-plan-sgp")
}
