//! Port of `packages/ai/src/providers/moonshotai-cn.ts`.

use std::sync::Arc;

use crate::models::Provider;

/// The moonshotai-cn provider.
pub fn moonshotai_cn_provider() -> Arc<dyn Provider> {
	crate::providers::builtin::create_provider_from_spec("moonshotai-cn")
}
