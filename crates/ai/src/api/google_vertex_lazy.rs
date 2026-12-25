//! Port of `packages/ai/src/api/google-vertex.lazy.ts` (directly linked implementation).

use crate::types::ProviderStreams;

pub fn google_vertex_api() -> ProviderStreams {
	crate::providers::builtin::api_streams("google-vertex").expect("built-in API streams")
}
