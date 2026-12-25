//! Port of `packages/ai/src/providers/cloudflare-ai-gateway.ts`.

use std::sync::Arc;

use crate::models::Provider;

/// The cloudflare-ai-gateway provider.
pub fn cloudflare_ai_gateway_provider() -> Arc<dyn Provider> {
	crate::providers::builtin::create_provider_from_spec("cloudflare-ai-gateway")
}
