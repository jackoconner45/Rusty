//! Port of `packages/mcp/src/index.ts`: the package's public surface.

pub use crate::auth_provider::{AuthProvider, FetchHandle, McpFetch, UnauthorizedContext, UnauthorizedResponse};
pub use crate::client::{
	AbortSignal, ClientState, ExtensionAnswer, McpClient, McpClientOptions, McpExtensionResultHandler,
	McpRequestOptions, McpSubscription, NotificationListener, RequestContext, RequestHandler, RootsSource,
};
pub use crate::config::{
	McpHttpServerConfig, McpOAuthConfig, McpServerConfig, McpServerConfigOptions, McpServerConfigResult,
	McpStdioServerConfig, is_mcp_server_override, validate_mcp_server_config,
};
pub use crate::input_schema::{is_mcp_input_schema_declarable, normalize_mcp_input_schema};
pub use crate::model_content::{McpModelContentOptions, to_mcp_model_content};
pub use crate::naming::{create_mcp_tool_name, mcp_namespace, mcp_server_summary};
pub use crate::output_limit::{LimitedMcpContent, MCP_OUTPUT_MAX_BYTES, McpOutputSaver, SaveData, limit_mcp_content};
pub use crate::protocol::content::{
	AudioContent, BlobResourceContents, CallToolResult, ContentAnnotations, ContentBlock, EmbeddedResourceContent,
	ImageContent, LlmContent, ResourceLinkContent, TextContent, TextResourceContents, to_llm_content,
};
pub use crate::protocol::jsonrpc::{
	JSON_RPC_ERROR_CODES, JsonRpcErrorObject, JsonRpcErrorResponse, JsonRpcId, JsonRpcMessage, JsonRpcNotification,
	JsonRpcRequest, JsonRpcResponse, JsonRpcSuccessResponse, McpError, is_json_rpc_notification, is_json_rpc_request,
	is_json_rpc_response, parse_json_rpc_message,
};
pub use crate::protocol::types::{
	CancelledNotification, ClientCapabilities, Implementation, InitializeParams, InitializeResult,
	LATEST_PROTOCOL_VERSION, LoggingLevel, McpProtocolMode, ProgressNotification, ReadResourceResult, Resource,
	ResourceTemplate, Root, STATELESS_PROTOCOL_VERSION, SUPPORTED_PROTOCOL_VERSIONS, ServerCapabilities,
	SubscriptionFilter, Tool, ToolAnnotations, ToolExecution,
};
pub use crate::result_schema::create_mcp_result_schema;
pub use crate::transports::pipe::{McpPipe, McpPipeHandlers, PipeTransport, PipeTransportOptions};
pub use crate::transports::stdio::{StdioTransport, StdioTransportOptions};
pub use crate::transports::streamable_http::{StreamableHttpTransport, StreamableHttpTransportOptions};
pub use crate::transports::transport::{
	McpTransport, McpTransportCloseListener, McpTransportErrorListener, McpTransportMessageListener,
	McpTransportSendOptions,
};

/// A 401, or a 403 whose challenge reports `insufficient_scope`.
#[derive(Clone, Debug)]
pub struct McpAuthRequiredError {
	pub status: u16,
	pub body: String,
	pub www_authenticate: Option<String>,
}

/// A 404 for an established session.
#[derive(Clone, Debug)]
pub struct McpSessionExpiredError {
	pub body: String,
}

/// An HTTP response with a non-success status.
#[derive(Clone, Debug)]
pub struct McpHttpError {
	pub status: u16,
	pub body: String,
}

/// `connect()` failed after the server rejected `initialize`, and `server/discover` failed too.
#[derive(Clone, Debug)]
pub struct McpInitializeRejectedError {
	pub rejection: Box<McpError>,
	pub discover_error: Box<McpError>,
}
