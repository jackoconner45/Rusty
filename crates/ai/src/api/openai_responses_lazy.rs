//! Port of `packages/ai/src/api/openai-responses.lazy.ts` (directly linked implementation).

use crate::types::ProviderStreams;

pub fn openai_responses_api() -> ProviderStreams {
	crate::providers::builtin::api_streams("openai-responses").expect("built-in API streams")
}
