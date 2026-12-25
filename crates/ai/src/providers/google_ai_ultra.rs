//! Port of `packages/ai/src/providers/google-ai-ultra.ts`.

use std::sync::Arc;

use crate::models::Provider;
use crate::providers::builtin::create_provider_from_spec;

/// Google AI Ultra plan provider. Not part of `builtin_providers()`; an app registers it explicitly.
pub fn google_ai_ultra_provider() -> Arc<dyn Provider> {
	create_provider_from_spec("google-ai-ultra")
}
