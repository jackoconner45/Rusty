//! Port of `packages/mcp`: MCP client, transports, and tool bridging.

#![deny(unsafe_code)]
// Archived reference crate kept as a workspace member; it is not wired into the Rusty product.
#![allow(warnings, clippy::all)]
pub mod auth_provider;
pub mod client;
pub mod config;
pub mod config_schema;
pub mod index;
pub mod input_schema;
pub mod model_content;
pub mod naming;
pub mod oauth;
pub mod output_limit;
pub mod protocol;
pub mod result_schema;
#[path = "testing/index.rs"]
pub mod testing;
pub mod transports;

pub use crate::client::{
	AbortSignal, ClientState, ExtensionAnswer, McpClient, McpClientOptions, McpExtensionResultHandler,
	McpRequestOptions, McpSubscription, NotificationListener, RequestContext, RequestHandler, RootsSource,
};
pub use crate::protocol::jsonrpc::{McpError, OAuthError};
