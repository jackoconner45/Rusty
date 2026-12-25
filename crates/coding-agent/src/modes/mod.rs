//! Port of `packages/coding-agent/src/modes`.

pub mod diagnostics_stderr;
pub mod index;
pub mod interactive;
pub mod json_event;
pub mod print_mode;
pub use diagnostics_stderr::write_diagnostics_to_stderr;

pub mod rpc;
