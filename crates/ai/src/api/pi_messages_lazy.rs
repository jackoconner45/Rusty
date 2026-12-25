//! Port of `packages/ai/src/api/pi-messages.lazy.ts` (directly linked implementation).

use crate::types::ProviderStreams;

pub fn pi_messages_api() -> ProviderStreams {
	crate::providers::builtin::api_streams("pi-messages").expect("built-in API streams")
}
