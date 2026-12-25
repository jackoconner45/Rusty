// Public exports of `packages/agent/src/index.ts`.
pub mod agent;
#[path = "agent-loop.rs"]
pub mod agent_loop;
pub mod proxy;
#[path = "stream-fn.rs"]
pub mod stream_fn;
pub mod types;

pub use agent::{Agent, AgentInitialState, AgentOptions};
pub use agent_loop::{
	AgentEventSink, RunToolCallOptions, ToolCallHooks, agent_loop, agent_loop_continue, default_agent_identity,
	default_agent_identity_value, format_validation_path, run_agent_loop, run_agent_loop_continue, run_tool_call,
	to_declaration, validate_tool_arguments,
};
pub use proxy::{ProxyStreamOptions, stream_proxy};
pub use stream_fn::{get_default_stream_fn, set_default_stream_fn};
pub use types::*;
