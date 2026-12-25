//! Port of `packages/ai/src/utils/sanitize-unicode.ts`.
//!
//! Rust strings are valid UTF-8 and cannot hold unpaired surrogates, so the JS
//! removal step has no Rust equivalent; the function is the identity here.

pub fn sanitize_surrogates(text: &str) -> String {
	text.to_string()
}
