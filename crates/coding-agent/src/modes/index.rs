//! Port of `packages/coding-agent/src/modes/index.ts` for programmatic run-mode exports.

pub use crate::modes::interactive::interactive_mode::{InteractiveMode, InteractiveModeOptions};
pub use crate::modes::json_event::*;

/// Wire shape of a JSON mode event (mirrors the reference event union).
pub type JsonAgentSessionEvent = serde_json::Value;

pub use crate::modes::print_mode::*;
pub use crate::modes::rpc::rpc_client::*;
pub use crate::modes::rpc::rpc_mode::*;
pub use crate::modes::rpc::rpc_types::*;
