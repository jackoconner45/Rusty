//! Port of `packages/ai/src/api/google-interactions.lazy.ts` (directly linked implementation).

use crate::types::ProviderStreams;

pub fn google_interactions_api() -> ProviderStreams {
	crate::providers::builtin::api_streams("google-interactions").expect("built-in API streams")
}
