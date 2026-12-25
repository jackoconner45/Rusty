//! Port of `packages/ai/src/providers/azure.ts`.

use std::sync::Arc;

use crate::models::Provider;

/// The azure provider.
pub fn azure_provider() -> Arc<dyn Provider> {
	crate::providers::builtin::create_provider_from_spec("azure")
}
