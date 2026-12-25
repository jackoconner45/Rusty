//! Port of `packages/ai/src/lazy-bedrock-provider.ts`.
//!
//! Rust links the Bedrock implementation directly; the JavaScript dynamic-import loader
//! registration has no equivalent split here.

pub fn register_lazy_bedrock_provider() {
	// Statically linked in this build.
}
