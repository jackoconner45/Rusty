//! Port of `packages/ai/src/providers/qwen-token-plan.ts`.

use std::sync::Arc;

use crate::models::Provider;

/// The qwen-token-plan provider.
pub fn qwen_token_plan_provider() -> Arc<dyn Provider> {
	crate::providers::builtin::create_provider_from_spec("qwen-token-plan")
}
