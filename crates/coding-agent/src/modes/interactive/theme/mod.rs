//! Port of `packages/coding-agent/src/modes/interactive/theme`.
#![allow(clippy::module_inception)]

pub mod system_theme;
pub mod theme;
pub mod theme_controller;
pub mod theme_schema;
pub mod theme_tokens;

pub use theme_schema::validate_theme_json;
pub use theme_tokens::{THEME_TOKENS, ThemeSlot, ThemeTokenDescriptor, theme_token, validate_theme_tokens};

#[cfg(test)]
mod tests;
