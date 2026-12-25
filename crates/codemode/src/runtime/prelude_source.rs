//! The JavaScript evaluated inside the VM before the script runs, ported verbatim from
//! `packages/codemode/src/runtime/prelude-source.ts`.

/// Output one script may produce with `text()`, `image()`, and `console.*`.
pub const MAX_OUTPUT_CHARS: usize = 16 * 1024 * 1024;
pub const MAX_OUTPUT_ITEMS: usize = 100_000;
pub const MAX_STORE_VALUE_CHARS: usize = 256 * 1024;
pub const MAX_STORE_TOTAL_CHARS: usize = 1024 * 1024;

pub const PRELUDE_SOURCE: &str = include_str!("prelude.js");
