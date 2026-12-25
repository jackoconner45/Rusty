//! Port of `packages/ai/src/api/openai-codex-responses.lazy.ts` (directly linked implementation).

use crate::types::ProviderStreams;

pub fn openai_codex_responses_api() -> ProviderStreams {
	crate::providers::builtin::api_streams("openai-codex-responses").expect("built-in API streams")
}
