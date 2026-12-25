//! Port of `packages/ai/src/utils/version.ts`.

/// The package version, kept in sync with `Cargo.toml`.
pub const RUSTY_AI_VERSION: &str = env!("CARGO_PKG_VERSION");
