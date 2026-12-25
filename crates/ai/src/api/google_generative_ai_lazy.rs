//! Port of `packages/ai/src/api/google-generative-ai.lazy.ts` (directly linked implementation).

use crate::types::ProviderStreams;

pub fn google_generative_ai_api() -> ProviderStreams {
	crate::providers::builtin::api_streams("google-generative-ai").expect("built-in API streams")
}
