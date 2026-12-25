//! Port of `packages/mcp/src/config-schema.ts`: the shared `mcpServers` shape as JSON Schema.
//!
//! `validate_mcp_server_config` in `config.rs` stays the trust boundary: it keeps unknown fields and
//! enforces the cross-field rules a schema cannot express. The assembled entry schemas are closed.

use rusty_schema::{
	Property, Schema, array, boolean, integer, literal, number, object, optional, record, string, union,
};
use serde_json::{Map, Value};

use crate::protocol::types::STATELESS_PROTOCOL_VERSION;

const LOOPBACK_URL: &str = "(localhost|127\\.0\\.0\\.1|\\[::1\\])";

/// Fields every server entry may have.
pub fn mcp_server_base_properties() -> Vec<(&'static str, Property)> {
	vec![
		(
			"description",
			optional(string().describe("What the server offers, in a sentence.")),
		),
		(
			"enabled",
			optional(
				boolean()
					.describe("Set to false to keep the entry without connecting.")
					.default(Value::Bool(true)),
			),
		),
		(
			"timeout",
			optional(
				number()
					.exclusive_minimum(0.0)
					.describe("Per-request timeout in seconds."),
			),
		),
		(
			"protocol",
			optional(
				union([
					literal(Value::String("auto".into()))
						.describe("initialize, and the stateless revision only for servers that reject it (default)."),
					literal(Value::String(STATELESS_PROTOCOL_VERSION.into()))
						.describe("Only the stateless revision, also for servers that speak both."),
				])
				.describe("MCP protocol revision to use.")
				.default(Value::String("auto".into())),
			),
		),
	]
}

/// OAuth client settings for servers that do not support dynamic client registration.
pub fn mcp_oauth_properties() -> Vec<(&'static str, Property)> {
	vec![
		(
			"clientId",
			optional(string().describe(
				"Pre-registered client id. Without it, the application registers a client with the authorization \
				 server.",
			)),
		),
		(
			"clientSecret",
			optional(string().describe("As configured; the application decides whether it may reference variables.")),
		),
		(
			"callbackPort",
			optional(integer().minimum(1.0).maximum(65535.0).describe(
				"Port of the loopback callback server, for clients registered with a fixed redirect URI. Without \
				 callbackUrl, the redirect URI is http://127.0.0.1:<port>/callback.",
			)),
		),
		(
			"callbackUrl",
			optional(
				string()
					.pattern(format!("^http://{LOOPBACK_URL}(:[0-9]+)?(/[^?#]*)?$"))
					.describe(
						"Redirect URI registered for clientId: an http URI on localhost, 127.0.0.1, or [::1] without \
						 query or fragment. Without a port, the callback server listens on callbackPort or a free port, \
						 which is added to the URI; when both name a port, they must match.",
					),
			),
		),
		(
			"scope",
			optional(
				string().describe("Scopes to request, separated by spaces. Default: the scopes the server advertises."),
			),
		),
		(
			"clientName",
			optional(
				string()
					.pattern("\\S")
					.describe("client_name sent with dynamic client registration. Default: the application's name."),
			),
		),
		(
			"clientRegistration",
			optional(
				union([
					literal(Value::String("auto".into())).describe(
						"The application's Client ID Metadata Document when the authorization server supports them \
						 for public clients, otherwise dynamic client registration (default).",
					),
					literal(Value::String("dcr".into())).describe("Always dynamic client registration."),
					literal(Value::String("cimd".into())).describe(
						"Always the Client ID Metadata Document; sign-in fails without support. Cannot be combined \
						 with clientId or clientName.",
					),
				])
				.describe("How the application identifies itself without clientId."),
			),
		),
		(
			"authServerMetadataUrl",
			optional(
				string()
					.pattern(format!("^(https://\\S|http://{LOOPBACK_URL}([:/]|$))"))
					.describe(
						"Authorization server metadata document (RFC 8414 or OpenID Connect discovery) to use instead \
						 of discovery through the server, for servers that advertise a wrong authorization server or \
						 none. The document is trusted as configured. Must use https, except on loopback hosts.",
					),
			),
		),
	]
}

pub fn mcp_oauth_schema() -> Schema {
	object(mcp_oauth_properties())
		.describe("OAuth client settings for servers that do not support dynamic client registration.")
}

/// Fields of a server started as a local program that speaks MCP over stdin and stdout.
pub fn mcp_stdio_server_properties() -> Vec<(&'static str, Property)> {
	vec![
		("type", optional(literal(Value::String("stdio".into())))),
		(
			"command",
			string()
				.describe("One executable, not a shell command string; its arguments go in args.")
				.into(),
		),
		(
			"args",
			optional(array(string()).describe("Arguments passed to command.")),
		),
		(
			"env",
			optional(record(string()).describe(
				"Added to the environment. The application decides whether values may reference variables (${NAME}).",
			)),
		),
		(
			"cwd",
			optional(string().describe("The application decides what relative paths resolve against.")),
		),
	]
}

/// Fields of a server reached over Streamable HTTP.
pub fn mcp_http_server_properties() -> Vec<(&'static str, Property)> {
	vec![
		(
			"type",
			optional(union([
				literal(Value::String("http".into())),
				literal(Value::String("streamable-http".into())),
			])),
		),
		(
			"url",
			string()
				.pattern("^https?://\\S")
				.describe("Streamable HTTP endpoint. The legacy SSE transport is not supported.")
				.into(),
		),
		(
			"headers",
			optional(
				record(string()).describe(
					"Sent with every request. The application decides whether values may reference variables.",
				),
			),
		),
		("oauth", optional(mcp_oauth_schema())),
	]
}

fn merge_properties(
	mut specific: Vec<(&'static str, Property)>,
	base: Vec<(&'static str, Property)>,
) -> Vec<(&'static str, Property)> {
	specific.extend(base);
	specific
}

pub fn mcp_stdio_server_schema() -> Schema {
	object(merge_properties(
		mcp_stdio_server_properties(),
		mcp_server_base_properties(),
	))
	.describe("A server started as a local program that speaks MCP over stdin and stdout.")
}

pub fn mcp_http_server_schema() -> Schema {
	object(merge_properties(
		mcp_http_server_properties(),
		mcp_server_base_properties(),
	))
	.describe("A server reached over Streamable HTTP.")
}

/// OAuth client settings for servers that do not support dynamic client registration.
pub type McpOAuthConfig = Map<String, Value>;

/// A server started as a local program that speaks MCP over stdin and stdout.
pub type McpStdioServerConfig = Map<String, Value>;

/// A server reached over Streamable HTTP.
pub type McpHttpServerConfig = Map<String, Value>;

/// One entry of the `mcpServers` shape: a stdio or a Streamable HTTP server.
pub type McpServerConfig = Map<String, Value>;
