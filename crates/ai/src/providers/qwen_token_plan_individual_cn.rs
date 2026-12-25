//! Port of `packages/ai/src/providers/qwen-token-plan-individual-cn.ts`.

use std::sync::Arc;

use crate::models::Provider;

/// The qwen-token-plan-individual-cn provider.
pub fn qwen_token_plan_individual_cn_provider() -> Arc<dyn Provider> {
	crate::providers::builtin::create_provider_from_spec("qwen-token-plan-individual-cn")
}
