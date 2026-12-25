//! Port of `packages/ai/src/providers/xiaomi-token-plan-cn.ts`.

use std::sync::Arc;

use crate::models::Provider;

/// The xiaomi-token-plan-cn provider.
pub fn xiaomi_token_plan_cn_provider() -> Arc<dyn Provider> {
	crate::providers::builtin::create_provider_from_spec("xiaomi-token-plan-cn")
}
