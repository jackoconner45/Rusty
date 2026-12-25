//! Port of `packages/ai/src/providers/qwen-token-plan-cn.ts`.

use std::sync::Arc;

use crate::models::Provider;

/// The qwen-token-plan-cn provider.
pub fn qwen_token_plan_cn_provider() -> Arc<dyn Provider> {
	crate::providers::builtin::create_provider_from_spec("qwen-token-plan-cn")
}
