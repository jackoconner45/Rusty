//! Port of `packages/ai/src/providers/minimax-cn.ts`.

use std::sync::Arc;

use crate::models::Provider;

/// The minimax-cn provider.
pub fn minimax_cn_provider() -> Arc<dyn Provider> {
	crate::providers::builtin::create_provider_from_spec("minimax-cn")
}
