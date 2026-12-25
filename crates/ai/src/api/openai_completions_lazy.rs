//! Port of `packages/ai/src/api/openai-completions.lazy.ts` (directly linked implementation).

use crate::types::ProviderStreams;

pub fn openai_completions_api() -> ProviderStreams {
	crate::providers::builtin::api_streams("openai-completions").expect("built-in API streams")
}
