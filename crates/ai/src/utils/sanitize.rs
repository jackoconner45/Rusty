//! Port of `packages/ai/src/utils/sanitize-unicode.ts`.

/// Remove unpaired UTF-16 surrogate characters.
///
/// A Rust `String` is valid UTF-8 and therefore cannot hold an unpaired surrogate, so every
/// value that reached this point is already sanitized; the identity keeps call sites recognizable
/// and documents where the reference performs its repair.
pub fn sanitize_surrogates(text: &str) -> String {
	text.to_string()
}
