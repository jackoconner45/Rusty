// Archived reference crate kept as a workspace member; it is not wired into the Rusty product.
#![allow(warnings, clippy::all)]
use std::sync::{Arc, Mutex};

use rusty_mcp::config::{
	McpServerConfigOptions, McpServerConfigResult, is_mcp_server_override, validate_mcp_server_config,
};
use serde_json::{Map, Value, json};

fn error_of(result: McpServerConfigResult) -> String {
	match result {
		McpServerConfigResult::Invalid { error } => error,
		_ => String::new(),
	}
}

fn entry(value: Value) -> Map<String, Value> {
	value.as_object().cloned().expect("object entry")
}

#[test]
fn accepts_stdio_and_http_entries_and_keeps_them_as_given() {
	let stdio = json!({"command": "npx", "args": ["-y", "server"], "env": {"A": "1"}, "cwd": "sub", "enabled": false});
	let result = validate_mcp_server_config("files", &stdio, &McpServerConfigOptions::default());
	match &result {
		McpServerConfigResult::Stdio(config) => assert_eq!(Value::Object(config.clone()), stdio),
		other => panic!("expected stdio, got {other:?}"),
	}
	assert_eq!(
		validate_mcp_server_config(
			"files",
			&json!({"type": "stdio", "command": "x"}),
			&McpServerConfigOptions::default()
		)
		.kind(),
		"stdio"
	);

	let http = json!({
		"url": "https://example.com/mcp",
		"headers": {"Authorization": "Bearer token"},
		"oauth": {"clientId": "id", "callbackPort": 8080, "scope": "read"},
		"timeout": 30,
		"description": "Docs",
		"protocol": "2026-07-28"
	});
	let result = validate_mcp_server_config("docs", &http, &McpServerConfigOptions::default());
	assert!(matches!(result, McpServerConfigResult::Http(_)));
	for kind in ["http", "streamable-http"] {
		assert_eq!(
			validate_mcp_server_config(
				"docs",
				&json!({"type": kind, "url": "http://localhost:3000/mcp"}),
				&McpServerConfigOptions::default()
			)
			.kind(),
			"http"
		);
	}
}

#[test]
fn picks_the_transport_from_type_url_and_command() {
	let options = McpServerConfigOptions::default();
	assert_eq!(
		validate_mcp_server_config("s", &json!({"url": "https://a.example", "command": "x"}), &options).kind(),
		"http"
	);
	assert_eq!(
		validate_mcp_server_config(
			"s",
			&json!({"type": "stdio", "url": "https://a.example", "command": "x"}),
			&options
		)
		.kind(),
		"stdio"
	);
	assert_eq!(
		error_of(validate_mcp_server_config(
			"s",
			&json!({"type": "http", "command": "x"}),
			&options
		)),
		"server \"s\" needs either \"command\" (stdio) or \"url\" (streamable HTTP)"
	);
	assert_eq!(
		error_of(validate_mcp_server_config(
			"s",
			&json!({"type": "sse", "url": "https://a.example/sse"}),
			&options
		)),
		"server \"s\": legacy SSE transport is not supported; use the streamable HTTP URL"
	);
}

#[test]
fn reports_invalid_names_and_fields() {
	let cases: Vec<(&str, Value, &str)> = vec![
		(
			"bad name",
			json!({"command": "x"}),
			"invalid server name \"bad name\" (use letters, digits, \"_\" and \"-\")",
		),
		("s", json!("npx"), "server \"s\" must be an object"),
		("s", json!([]), "server \"s\" must be an object"),
		(
			"s",
			json!({"command": "x", "enabled": "yes"}),
			"server \"s\": enabled must be a boolean",
		),
		(
			"s",
			json!({"command": "x", "description": 1}),
			"server \"s\": description must be a string",
		),
		(
			"s",
			json!({"command": "x", "timeout": 0}),
			"server \"s\": timeout must be a positive number of seconds",
		),
		(
			"s",
			json!({"command": "x", "protocol": "legacy"}),
			"server \"s\": protocol must be \"auto\" or \"2026-07-28\"",
		),
		(
			"s",
			json!({"command": "x", "args": "a b"}),
			"server \"s\": args must be an array of strings",
		),
		(
			"s",
			json!({"command": "x", "env": {"A": 1}}),
			"server \"s\": env must map names to strings",
		),
		(
			"s",
			json!({"command": "x", "cwd": 1}),
			"server \"s\": cwd must be a string",
		),
		(
			"s",
			json!({"url": "file:///x"}),
			"server \"s\": url must be an http or https URL",
		),
		(
			"s",
			json!({"url": "not a url"}),
			"server \"s\": url must be an http or https URL",
		),
		(
			"s",
			json!({"url": "https://a.example", "headers": {"A": 1}}),
			"server \"s\": headers must map names to strings",
		),
		(
			"s",
			json!({}),
			"server \"s\" needs either \"command\" (stdio) or \"url\" (streamable HTTP)",
		),
	];
	for (name, raw, error) in cases {
		assert_eq!(
			error_of(validate_mcp_server_config(
				name,
				&raw,
				&McpServerConfigOptions::default()
			)),
			error
		);
	}
}

#[test]
fn checks_oauth_settings() {
	let options = McpServerConfigOptions::default();
	let oauth = |settings: Value| {
		error_of(validate_mcp_server_config(
			"s",
			&json!({"url": "https://a.example", "oauth": settings}),
			&options,
		))
	};
	assert_eq!(oauth(json!("x")), "server \"s\": oauth must be an object");
	assert_eq!(
		oauth(json!({"clientId": 1})),
		"server \"s\": oauth.clientId must be a string"
	);
	assert_eq!(
		oauth(json!({"clientSecret": 1})),
		"server \"s\": oauth.clientSecret must be a string"
	);
	assert_eq!(
		oauth(json!({"callbackPort": 70000})),
		"server \"s\": oauth.callbackPort must be a port number"
	);
	assert!(
		oauth(json!({"callbackUrl": "https://localhost/callback"})).contains("oauth.callbackUrl must be an http URI")
	);
	assert!(
		oauth(json!({"callbackUrl": "http://example.com/callback"})).contains("oauth.callbackUrl must be an http URI")
	);
	assert!(
		oauth(json!({"callbackUrl": "http://localhost/callback?x=1"}))
			.contains("oauth.callbackUrl must be an http URI")
	);
	assert_eq!(
		oauth(json!({"callbackUrl": "http://[::1]:8080/cb", "callbackPort": 8080})),
		""
	);
	assert_eq!(
		oauth(json!({"callbackUrl": "http://localhost:8080/cb", "callbackPort": 9090})),
		"server \"s\": oauth.callbackUrl and oauth.callbackPort name different ports"
	);
	assert_eq!(oauth(json!({"scope": 1})), "server \"s\": oauth.scope must be a string");
	assert_eq!(
		oauth(json!({"clientName": " "})),
		"server \"s\": oauth.clientName must be a non-empty string"
	);
	assert_eq!(
		oauth(json!({"clientRegistration": "x"})),
		"server \"s\": oauth.clientRegistration must be \"auto\", \"dcr\", or \"cimd\""
	);
	assert_eq!(oauth(json!({"clientRegistration": "dcr", "clientName": "app"})), "");
	assert!(
		oauth(json!({"authServerMetadataUrl": "http://auth.example/.well-known/x"}))
			.contains("oauth.authServerMetadataUrl must be an https URL")
	);
	assert_eq!(
		oauth(json!({"authServerMetadataUrl": "http://127.0.0.1/.well-known/x"})),
		""
	);
}

#[test]
fn allows_cimd_only_with_the_applications_check_of_the_callback() {
	let entry = |oauth: Value| json!({"url": "https://a.example", "oauth": oauth});
	assert_eq!(
		error_of(validate_mcp_server_config(
			"s",
			&entry(json!({"clientRegistration": "cimd"})),
			&McpServerConfigOptions::default()
		)),
		"server \"s\": oauth.clientRegistration \"cimd\" is not supported: there are no Client ID Metadata Documents"
	);
	let checked: Arc<Mutex<Vec<Option<String>>>> = Arc::new(Mutex::new(Vec::new()));
	let seen = Arc::clone(&checked);
	let options = McpServerConfigOptions {
		check_metadata_document_callback: Some(Arc::new(move |callback_url: Option<&str>| {
			seen.lock().expect("checked").push(callback_url.map(str::to_owned));
			callback_url
				.filter(|url| url.ends_with("/other"))
				.map(|_| "the documents do not list it".to_owned())
		})),
	};
	assert_eq!(
		validate_mcp_server_config("s", &entry(json!({"clientRegistration": "cimd"})), &options).kind(),
		"http"
	);
	assert_eq!(
		error_of(validate_mcp_server_config(
			"s",
			&entry(json!({"clientRegistration": "cimd", "callbackUrl": "http://localhost/other"})),
			&options
		)),
		"server \"s\": the documents do not list it"
	);
	assert_eq!(
		checked.lock().expect("checked").clone(),
		vec![None, Some("http://localhost/other".to_owned())]
	);
	assert_eq!(
		error_of(validate_mcp_server_config(
			"s",
			&entry(json!({"clientRegistration": "cimd", "clientId": "id"})),
			&options
		)),
		"server \"s\": oauth.clientRegistration \"cimd\" cannot be combined with oauth.clientId or oauth.clientName"
	);
}

#[test]
fn keeps_unknown_fields_for_the_caller_after_the_shared_fields_are_valid() {
	fn validate_app_config(name: &str, raw: Value) -> String {
		let result = validate_mcp_server_config(name, &raw, &McpServerConfigOptions::default());
		match result {
			McpServerConfigResult::Invalid { error } => error,
			McpServerConfigResult::Stdio(config) => {
				let shared = config.get("shared").cloned();
				if let Some(shared) = shared.filter(|shared| !shared.is_boolean()) {
					let _ = shared;
					return format!("server \"{name}\": shared must be a boolean");
				}
				if let Some(shared) = config.get("shared") {
					format!("stdio shared={}", shared.as_bool().unwrap_or(false))
				} else {
					"stdio shared=false".to_owned()
				}
			}
			McpServerConfigResult::Http(config) => {
				if config.contains_key("runOn") {
					return format!("server \"{name}\": runOn is for stdio");
				}
				"http shared=false".to_owned()
			}
		}
	}
	assert_eq!(
		validate_app_config("s", json!({"command": "x", "shared": true, "runOn": "host"})),
		"stdio shared=true"
	);
	assert_eq!(
		validate_app_config("s", json!({"url": "https://a.example", "runOn": "host"})),
		"server \"s\": runOn is for stdio"
	);
	assert_eq!(
		validate_app_config("s", json!({"command": "x", "shared": 1})),
		"server \"s\": shared must be a boolean"
	);
}

#[test]
fn identifies_overrides() {
	assert!(is_mcp_server_override(&entry(json!({"enabled": false}))));
	assert!(is_mcp_server_override(&entry(json!({}))));
	assert!(!is_mcp_server_override(&entry(json!({"command": "x"}))));
	assert!(!is_mcp_server_override(&entry(json!({"url": "https://a.example"}))));
	assert!(!is_mcp_server_override(&entry(
		json!({"type": "stdio", "enabled": false})
	)));
}
