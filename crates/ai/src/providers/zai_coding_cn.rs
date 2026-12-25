//! Port of `packages/ai/src/providers/zai-coding-cn.ts`.

use std::sync::Arc;

use crate::models::Provider;

/// The zai-coding-cn provider.
pub fn zai_coding_cn_provider() -> Arc<dyn Provider> {
	crate::providers::builtin::create_provider_from_spec("zai-coding-cn")
}
