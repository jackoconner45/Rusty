// Archived reference crate kept as a workspace member; it is not wired into the Rusty product.
#![allow(warnings, clippy::all)]
use rusty_mcp::naming::{create_mcp_tool_name, mcp_namespace, mcp_server_summary};

fn no_taken(_: &str) -> bool {
	false
}

#[test]
fn joins_server_and_tool_and_replaces_characters_outside_the_allowed_set() {
	assert_eq!(create_mcp_tool_name("docs", "search", no_taken), "mcp__docs__search");
	assert_eq!(
		create_mcp_tool_name("my-server", "get.item/v2", no_taken),
		"mcp__my_server__get_item_v2"
	);
}

#[test]
fn shortens_names_over_64_characters_with_a_hash_of_server_and_tool() {
	let long = create_mcp_tool_name("server", &"x".repeat(100), no_taken);
	assert_eq!(long.len(), 64);
	let pattern = regex::Regex::new(r"^mcp__server__x+_[0-9a-f]{8}$").expect("regex");
	assert!(pattern.is_match(&long), "{long}");
	assert_ne!(
		create_mcp_tool_name("server", &format!("{}y", "x".repeat(100)), no_taken),
		long
	);
	assert_eq!(create_mcp_tool_name("server", &"x".repeat(100), no_taken), long);
	assert_ne!(
		create_mcp_tool_name("ser-ver", &"x".repeat(100), no_taken),
		create_mcp_tool_name("ser_ver", &"x".repeat(100), no_taken)
	);
}

#[test]
fn adds_the_hash_suffix_when_the_sanitized_name_is_taken() {
	let taken = create_mcp_tool_name("s", "a_b", no_taken);
	assert_eq!(taken, "mcp__s__a_b");
	let second = create_mcp_tool_name("s", "a-b", |name| name == taken);
	assert!(
		regex::Regex::new(r"^mcp__s__a_b_[0-9a-f]{8}$")
			.expect("regex")
			.is_match(&second)
	);
	assert_ne!(create_mcp_tool_name("s", "a_b", |name| name == taken), second);
}

#[test]
fn namespace_is_the_prefix_of_the_servers_tool_names() {
	assert_eq!(mcp_namespace("docs"), "mcp__docs");
	assert_eq!(mcp_namespace("my-server"), "mcp__my_server");
	assert_eq!(mcp_namespace("my-server"), mcp_namespace("my_server"));
	assert!(
		create_mcp_tool_name("my-server", "search", no_taken).starts_with(&format!("{}__", mcp_namespace("my-server")))
	);
}

#[test]
fn summary_takes_the_first_line_of_the_description_else_of_the_instructions() {
	assert_eq!(
		mcp_server_summary(Some(" Docs search.\nMore. "), Some("Ignored.")),
		"Docs search."
	);
	assert_eq!(
		mcp_server_summary(None, Some("\n  Web search for current information.\nDetails.")),
		"Web search for current information."
	);
	assert_eq!(
		mcp_server_summary(Some("  "), Some("From instructions.")),
		"From instructions."
	);
	assert_eq!(mcp_server_summary(None, None), "");
}

#[test]
fn summary_skips_heading_lines_that_end_in_a_colon() {
	assert_eq!(
		mcp_server_summary(None, Some("Azure MCP server usage rules:\n- Use azd for deployments.")),
		"- Use azd for deployments."
	);
	assert_eq!(mcp_server_summary(None, Some("Only a heading:")), "Only a heading:");
}
