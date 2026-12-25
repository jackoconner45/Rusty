//! Port of `packages/ai/src/providers/vercel-ai-gateway.ts`.

use std::sync::Arc;

use crate::models::Provider;

/// The vercel-ai-gateway provider.
pub fn vercel_ai_gateway_provider() -> Arc<dyn Provider> {
	crate::providers::builtin::create_provider_from_spec("vercel-ai-gateway")
}
