//! Port of `packages/coding-agent`: CLI, sessions, tools, and the interactive TUI application.

#![deny(unsafe_code)]

pub mod api;
pub mod cli;
pub mod config;
pub mod core;
pub mod docs_assets;
pub mod index;
pub mod main_entry;
pub mod migrations;
pub mod modes;
pub mod rpc_entry;
pub mod utils;
