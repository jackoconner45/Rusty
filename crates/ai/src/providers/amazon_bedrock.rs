//! Port of `packages/ai/src/providers/amazon-bedrock.ts`.

use std::sync::Arc;

use crate::models::Provider;

/// The amazon-bedrock provider.
pub fn amazon_bedrock_provider() -> Arc<dyn Provider> {
	crate::providers::builtin::create_provider_from_spec("amazon-bedrock")
}
