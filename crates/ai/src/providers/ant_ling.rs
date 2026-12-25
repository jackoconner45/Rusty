//! Port of `packages/ai/src/providers/ant-ling.ts`.

use std::sync::Arc;

use crate::models::Provider;

/// The ant-ling provider.
pub fn ant_ling_provider() -> Arc<dyn Provider> {
	crate::providers::builtin::create_provider_from_spec("ant-ling")
}
