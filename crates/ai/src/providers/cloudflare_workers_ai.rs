//! Port of `packages/ai/src/providers/cloudflare-workers-ai.ts`.

use std::sync::Arc;

use crate::models::Provider;

/// The cloudflare-workers-ai provider.
pub fn cloudflare_workers_ai_provider() -> Arc<dyn Provider> {
	crate::providers::builtin::create_provider_from_spec("cloudflare-workers-ai")
}
