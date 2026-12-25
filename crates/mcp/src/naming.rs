//! Port of `packages/mcp/src/naming.ts`: names of MCP tools, namespaces, and server summaries.

use regex::Regex;
use sha2::{Digest, Sha256};
use std::sync::OnceLock;

/// Provider tool names are limited to 64 characters of `[A-Za-z0-9_-]`.
const MAX_TOOL_NAME_LENGTH: usize = 64;

fn invalid_name_chars() -> &'static Regex {
	static INVALID: OnceLock<Regex> = OnceLock::new();
	INVALID.get_or_init(|| Regex::new(r"[^A-Za-z0-9_]").expect("valid regex"))
}

fn tool_hash(server: &str, tool: &str) -> String {
	let mut hasher = Sha256::new();
	hasher.update(server.as_bytes());
	hasher.update([0u8]);
	hasher.update(tool.as_bytes());
	let digest = hasher.finalize();
	let hex: String = digest.iter().map(|byte| format!("{byte:02x}")).collect();
	hex[..8].to_owned()
}

/// `mcp__<server>__<tool>`, sanitized and shortened with a hash suffix when too long.
pub fn create_mcp_tool_name(server: &str, tool: &str, is_taken: impl Fn(&str) -> bool) -> String {
	let joined = format!("mcp__{server}__{tool}");
	let name = invalid_name_chars().replace_all(&joined, "_");
	if name.chars().count() <= MAX_TOOL_NAME_LENGTH && !is_taken(&name) {
		return name.into_owned();
	}
	let hash = tool_hash(server, tool);
	let keep = MAX_TOOL_NAME_LENGTH - hash.chars().count() - 1;
	let prefix: String = name.chars().take(keep).collect();
	format!("{prefix}_{hash}")
}

/// Namespace of a server's tools: `mcp__<server>` with `-` replaced by `_`.
pub fn mcp_namespace(server: &str) -> String {
	format!("mcp__{}", server.replace('-', "_"))
}

/// A server's one-line summary for the system prompt: the first line of its configured `description`,
/// else of the instructions it sent in `initialize`; empty when it has neither.
pub fn mcp_server_summary(description: Option<&str>, instructions: Option<&str>) -> String {
	let source = description
		.map(str::trim)
		.filter(|text| !text.is_empty())
		.or_else(|| instructions.map(str::trim).filter(|text| !text.is_empty()))
		.unwrap_or("");
	let lines: Vec<&str> = source.split('\n').map(str::trim).collect();
	lines
		.iter()
		.find(|line| !line.is_empty() && !line.ends_with(':'))
		.or(lines.first())
		.map(|line| (*line).to_owned())
		.unwrap_or_default()
}
