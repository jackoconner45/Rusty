// Archived reference crate kept as a workspace member; it is not wired into the Rusty product.
#![allow(warnings, clippy::all)]
use rusty_mcp::config::McpServerConfigOptions;
use rusty_mcp::config::validate_mcp_server_config;
use rusty_mcp::config_schema::{mcp_http_server_schema, mcp_stdio_server_schema};
use rusty_schema::{Validator, compile};
use serde_json::{Value, json};

fn check_stdin() -> Validator {
	compile(mcp_stdio_server_schema().json()).expect("stdio schema compiles")
}

fn check_http() -> Validator {
	compile(mcp_http_server_schema().json()).expect("http schema compiles")
}

fn accepts(validator: &Validator, entry: &Value) -> bool {
	validator.check(&rusty_schema::Value::from(entry))
}

#[test]
fn agrees_with_the_validator_on_the_shared_fields() {
	let stdio = check_stdin();
	let http = check_http();
	let stdio_entries = [
		json!({"command": "npx", "args": ["-y", "server"], "env": {"KEY": "value"}, "cwd": "./tools"}),
		json!({"type": "stdio", "command": "server", "description": "Local tools", "enabled": false, "timeout": 30}),
	];
	for entry in stdio_entries {
		assert_eq!(
			validate_mcp_server_config("server", &entry, &McpServerConfigOptions::default()).kind(),
			"stdio"
		);
		assert!(accepts(&stdio, &entry), "{entry}");
	}
	let http_entries = [
		json!({"url": "https://example.com/mcp", "headers": {"Authorization": "Bearer x"}}),
		json!({"type": "streamable-http", "url": "https://example.com/mcp"}),
		json!({
			"url": "https://example.com/mcp",
			"oauth": {
				"clientId": "client",
				"clientSecret": "secret",
				"callbackUrl": "http://127.0.0.1:8080/cb",
				"callbackPort": 8080,
				"scope": "read write",
				"clientName": "app",
				"clientRegistration": "dcr",
				"authServerMetadataUrl": "https://example.okta.com/.well-known/openid-configuration"
			}
		}),
	];
	for entry in http_entries {
		assert_eq!(
			validate_mcp_server_config("server", &entry, &McpServerConfigOptions::default()).kind(),
			"http"
		);
		assert!(accepts(&http, &entry), "{entry}");
	}
	for entry in [
		json!({"command": "server", "timeout": 0}),
		json!({"command": "server", "args": "-y server"}),
		json!({"command": "server", "env": {"KEY": 42}}),
	] {
		assert_eq!(
			validate_mcp_server_config("server", &entry, &McpServerConfigOptions::default()).kind(),
			"invalid"
		);
		assert!(!accepts(&stdio, &entry), "{entry}");
	}
	for entry in [
		json!({"url": "ftp://example.com/mcp"}),
		json!({"url": "https://"}),
		json!({"url": "https://example.com/mcp", "oauth": {"callbackPort": 0}}),
		json!({"url": "https://example.com/mcp", "oauth": {"callbackUrl": "http://example.com/cb"}}),
		json!({"url": "https://example.com/mcp", "oauth": {"callbackUrl": "http://localhost/cb?x=1"}}),
		json!({"url": "https://example.com/mcp", "oauth": {"clientName": "  "}}),
		json!({"url": "https://example.com/mcp", "oauth": {"clientRegistration": "manual"}}),
		json!({"url": "https://example.com/mcp", "oauth": {"authServerMetadataUrl": "http://example.com/metadata"}}),
	] {
		assert_eq!(
			validate_mcp_server_config("server", &entry, &McpServerConfigOptions::default()).kind(),
			"invalid"
		);
		assert!(!accepts(&http, &entry), "{entry}");
	}
}

#[test]
fn rejects_unknown_fields_that_the_validator_keeps_for_the_application() {
	let entry = json!({"command": "server", "exposure": "direct"});
	assert_eq!(
		validate_mcp_server_config("server", &entry, &McpServerConfigOptions::default()).kind(),
		"stdio"
	);
	assert!(!accepts(&check_stdin(), &entry));
}
