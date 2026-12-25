//! Port of `packages/ai/src/api/azure-openai-responses.lazy.ts` (directly linked implementation).

use crate::types::ProviderStreams;

pub fn azure_openai_responses_api() -> ProviderStreams {
	crate::providers::builtin::api_streams("azure-openai-responses").expect("built-in API streams")
}
