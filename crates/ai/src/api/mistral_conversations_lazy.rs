//! Port of `packages/ai/src/api/mistral-conversations.lazy.ts` (directly linked implementation).

use crate::types::ProviderStreams;

pub fn mistral_conversations_api() -> ProviderStreams {
	crate::providers::builtin::api_streams("mistral-conversations").expect("built-in API streams")
}
