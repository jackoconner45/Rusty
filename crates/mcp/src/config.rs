//! Port of `packages/mcp/src/config.ts`: validation of one `mcpServers` entry (a trust boundary).

use std::sync::Arc;

use regex::Regex;
use serde_json::{Map, Value};
use url::Url;

pub use crate::config_schema::{McpHttpServerConfig, McpOAuthConfig, McpServerConfig, McpStdioServerConfig};
use crate::protocol::types::STATELESS_PROTOCOL_VERSION;

/// A validated server entry, tagged with its transport, or why it is invalid. The config is the entry
/// as given: fields the validator does not know are kept, unchecked, for the caller to check.
#[derive(Clone, Debug, PartialEq)]
pub enum McpServerConfigResult {
	Stdio(McpStdioServerConfig),
	Http(McpHttpServerConfig),
	Invalid { error: String },
}

impl McpServerConfigResult {
	pub fn kind(&self) -> &'static str {
		match self {
			McpServerConfigResult::Stdio(_) => "stdio",
			McpServerConfigResult::Http(_) => "http",
			McpServerConfigResult::Invalid { .. } => "invalid",
		}
	}

	pub fn error(&self) -> &str {
		match self {
			McpServerConfigResult::Invalid { error } => error,
			_ => "",
		}
	}
}

/// What the application adds to the validation of server entries.
#[derive(Clone, Default)]
pub struct McpServerConfigOptions {
	/// Checks the `oauth.callbackUrl` (None: none configured) of an entry with
	/// `oauth.clientRegistration: "cimd"`. Returns an error message. Without this check, `"cimd"` is refused.
	pub check_metadata_document_callback: Option<Arc<dyn Fn(Option<&str>) -> Option<String> + Send + Sync>>,
}

impl std::fmt::Debug for McpServerConfigOptions {
	fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
		f.debug_struct("McpServerConfigOptions")
			.field(
				"check_metadata_document_callback",
				&self.check_metadata_document_callback.is_some(),
			)
			.finish()
	}
}

fn server_name() -> &'static Regex {
	static NAME: std::sync::OnceLock<Regex> = std::sync::OnceLock::new();
	NAME.get_or_init(|| Regex::new(r"^[A-Za-z0-9_-]+$").expect("valid regex"))
}

fn is_record(value: &Value) -> bool {
	value.is_object()
}

/// Validate one entry of the `mcpServers` shape (configuration files are a trust boundary).
pub fn validate_mcp_server_config(name: &str, raw: &Value, options: &McpServerConfigOptions) -> McpServerConfigResult {
	let invalid = |error: String| McpServerConfigResult::Invalid { error };
	if !server_name().is_match(name) {
		return invalid(format!(
			"invalid server name \"{name}\" (use letters, digits, \"_\" and \"-\")"
		));
	}
	if !is_record(raw) {
		return invalid(format!("server \"{name}\" must be an object"));
	}
	let entry = raw.as_object().expect("checked");
	if let Some(error) = validate_base_fields(entry) {
		return invalid(format!("server \"{name}\": {error}"));
	}
	let kind = entry.get("type").and_then(Value::as_str);
	let url = entry.get("url").and_then(Value::as_str);
	let command = entry.get("command").and_then(Value::as_str);
	if kind == Some("sse") {
		return invalid(format!(
			"server \"{name}\": legacy SSE transport is not supported; use the streamable HTTP URL"
		));
	}
	// The casts hold because the fields were checked one by one, which the types cannot express.
	if let Some(url) = url {
		if matches!(kind, None | Some("http") | Some("streamable-http")) {
			if let Some(error) = validate_http_fields(entry, url, options) {
				return invalid(format!("server \"{name}\": {error}"));
			}
			return McpServerConfigResult::Http(entry.clone());
		}
	}
	if let Some(_command) = command {
		if matches!(kind, None | Some("stdio")) {
			if let Some(error) = validate_stdio_fields(entry) {
				return invalid(format!("server \"{name}\": {error}"));
			}
			return McpServerConfigResult::Stdio(entry.clone());
		}
	}
	invalid(format!(
		"server \"{name}\" needs either \"command\" (stdio) or \"url\" (streamable HTTP)"
	))
}

fn validate_base_fields(entry: &Map<String, Value>) -> Option<String> {
	if let Some(enabled) = entry.get("enabled") {
		if !enabled.is_boolean() {
			return Some("enabled must be a boolean".into());
		}
	}
	if let Some(protocol) = entry.get("protocol") {
		let valid = protocol
			.as_str()
			.is_some_and(|protocol| protocol == "auto" || protocol == STATELESS_PROTOCOL_VERSION);
		if !valid {
			return Some(format!("protocol must be \"auto\" or \"{STATELESS_PROTOCOL_VERSION}\""));
		}
	}
	if let Some(description) = entry.get("description") {
		if !description.is_string() {
			return Some("description must be a string".into());
		}
	}
	if let Some(timeout) = entry.get("timeout") {
		let positive = timeout.as_f64().is_some_and(|timeout| timeout > 0.0);
		if !positive {
			return Some("timeout must be a positive number of seconds".into());
		}
	}
	None
}

fn validate_http_fields(entry: &Map<String, Value>, url: &str, options: &McpServerConfigOptions) -> Option<String> {
	match Url::parse(url) {
		Ok(parsed) if parsed.scheme() == "http" || parsed.scheme() == "https" => {}
		_ => return Some("url must be an http or https URL".into()),
	}
	if entry.get("headers").is_some_and(|headers| !is_string_record(headers)) {
		return Some("headers must map names to strings".into());
	}
	validate_oauth(entry.get("oauth"), options)
}

fn validate_stdio_fields(entry: &Map<String, Value>) -> Option<String> {
	if let Some(args) = entry.get("args") {
		let valid = args.as_array().is_some_and(|args| args.iter().all(Value::is_string));
		if !valid {
			return Some("args must be an array of strings".into());
		}
	}
	if entry.get("env").is_some_and(|env| !is_string_record(env)) {
		return Some("env must map names to strings".into());
	}
	if entry.get("cwd").is_some_and(|cwd| !cwd.is_string()) {
		return Some("cwd must be a string".into());
	}
	None
}

fn is_string_record(value: &Value) -> bool {
	value
		.as_object()
		.is_some_and(|object| object.values().all(Value::is_string))
}

fn is_loopback_host(host: &str) -> bool {
	matches!(host, "localhost" | "127.0.0.1" | "[::1]" | "::1")
}

fn validate_oauth(value: Option<&Value>, options: &McpServerConfigOptions) -> Option<String> {
	let Some(value) = value else {
		return None;
	};
	let Some(oauth) = value.as_object() else {
		return Some("oauth must be an object".into());
	};
	if oauth.get("clientId").is_some_and(|value| !value.is_string()) {
		return Some("oauth.clientId must be a string".into());
	}
	if oauth.get("clientSecret").is_some_and(|value| !value.is_string()) {
		return Some("oauth.clientSecret must be a string".into());
	}
	let port = oauth.get("callbackPort");
	let port_value = match port {
		None => None,
		Some(value) => match value.as_u64() {
			Some(port) if (1..=65535).contains(&port) => Some(port as u16),
			_ => return Some("oauth.callbackPort must be a port number".into()),
		},
	};
	let callback_url = oauth.get("callbackUrl");
	if let Some(value) = callback_url {
		let url = value.as_str().and_then(|text| Url::parse(text).ok());
		let Some(url) = url.filter(is_loopback_redirect_uri) else {
			return Some(
				"oauth.callbackUrl must be an http URI on localhost, 127.0.0.1, or [::1] without query or fragment"
					.into(),
			);
		};
		if let (Some(url_port), Some(port)) = (url.port(), port_value) {
			if url_port != port {
				return Some("oauth.callbackUrl and oauth.callbackPort name different ports".into());
			}
		}
	}
	if oauth.get("scope").is_some_and(|value| !value.is_string()) {
		return Some("oauth.scope must be a string".into());
	}
	if let Some(client_name) = oauth.get("clientName") {
		let valid = client_name
			.as_str()
			.is_some_and(|client_name| !client_name.trim().is_empty());
		if !valid {
			return Some("oauth.clientName must be a non-empty string".into());
		}
	}
	let registration = oauth.get("clientRegistration");
	if let Some(registration) = registration {
		let registration = registration.as_str().unwrap_or("");
		if registration != "auto" && registration != "dcr" && registration != "cimd" {
			return Some("oauth.clientRegistration must be \"auto\", \"dcr\", or \"cimd\"".into());
		}
		if registration == "cimd" {
			if oauth.contains_key("clientId") || oauth.contains_key("clientName") {
				return Some(
					"oauth.clientRegistration \"cimd\" cannot be combined with oauth.clientId or oauth.clientName"
						.into(),
				);
			}
			let Some(check) = &options.check_metadata_document_callback else {
				return Some(
					"oauth.clientRegistration \"cimd\" is not supported: there are no Client ID Metadata Documents"
						.into(),
				);
			};
			if let Some(error) = check(callback_url.and_then(Value::as_str)) {
				return Some(error);
			}
		}
	}
	if let Some(metadata_url) = oauth.get("authServerMetadataUrl") {
		let parsed = metadata_url.as_str().and_then(|text| Url::parse(text).ok());
		let valid = parsed.is_some_and(|url| {
			url.scheme() == "https" || (url.scheme() == "http" && url.host_str().is_some_and(is_loopback_host))
		});
		if !valid {
			return Some(
				"oauth.authServerMetadataUrl must be an https URL, or http on localhost, 127.0.0.1, or [::1]".into(),
			);
		}
	}
	None
}

/// Whether a redirect URI can be served by a loopback callback server.
fn is_loopback_redirect_uri(url: &Url) -> bool {
	url.scheme() == "http"
		&& url.host_str().is_some_and(is_loopback_host)
		&& url.query().is_none()
		&& url.fragment().is_none()
}

/// Whether an entry overrides a server defined elsewhere instead of defining one.
pub fn is_mcp_server_override(entry: &Map<String, Value>) -> bool {
	!entry.contains_key("command") && !entry.contains_key("url") && !entry.contains_key("type")
}
