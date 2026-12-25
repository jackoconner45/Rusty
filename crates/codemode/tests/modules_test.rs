// Archived reference crate kept as a workspace member; it is not wired into the Rusty product.
#![allow(warnings, clippy::all)]
//! Ported behavior of the pure modules: names, source parsing, ranking, declarations and discovery.

use std::collections::HashSet;

use rusty_codemode::declarations::{CodemodeToolSpec, RenderDeclarationsOptions, render_declarations, schema_to_type};
use rusty_codemode::discovery::{
	DiscoveryCatalog, DiscoveryNamespace, DiscoveryTool, codemode_section, describe_namespace, describe_tool, discover,
	named_namespaces, search_catalog,
};
use rusty_codemode::names::{comparable_name, find_tool_named, pending_namespace_of, to_codemode_identifier};
use rusty_codemode::ranking::{SearchDocument, rank_documents, tokenize};
use rusty_codemode::source::{CODEMODE_OPTIONS_PREFIX, parse_codemode_source};
use serde_json::{Value as JsonValue, json};

#[test]
fn identifiers_replace_invalid_characters() {
	assert_eq!(to_codemode_identifier("my-tool"), "my_tool");
	assert_eq!(to_codemode_identifier("mcp__docs__search"), "mcp__docs__search");
	assert_eq!(to_codemode_identifier("2fast"), "_fast");
	assert_eq!(to_codemode_identifier(""), "_");
	assert_eq!(to_codemode_identifier("$ok"), "$ok");
}

#[test]
fn comparable_names_ignore_case_and_punctuation() {
	assert_eq!(comparable_name("Delete-File"), "deletefile");
	assert_eq!(comparable_name("delete_file"), "deletefile");
	assert_eq!(comparable_name("deleteFile"), "deletefile");
}

#[test]
fn finds_a_tool_by_exact_or_comparable_name() {
	let tools = vec![
		DiscoveryTool {
			name: "read-file".into(),
			..Default::default()
		},
		DiscoveryTool {
			name: "write".into(),
			..Default::default()
		},
	];
	assert_eq!(
		find_tool_named(&tools, "read-file").map(|tool| tool.name.as_str()),
		Some("read-file")
	);
	assert_eq!(
		find_tool_named(&tools, "read_file").map(|tool| tool.name.as_str()),
		Some("read-file")
	);
	assert!(find_tool_named(&tools, "missing").is_none());
}

#[test]
fn pending_namespace_is_the_longest_matching_namespace() {
	let namespaces = vec!["mcp".to_owned(), "mcp__docs".to_owned()];
	assert_eq!(
		pending_namespace_of("mcp__docs__search", &namespaces).as_deref(),
		Some("mcp__docs")
	);
	assert!(pending_namespace_of("other__thing", &namespaces).is_none());
}

#[test]
fn parses_plain_source_and_options() {
	let plain = parse_codemode_source("return 1;").expect("valid");
	assert_eq!(plain.code, "return 1;");
	assert_eq!(plain.options.max_output_tokens, None);

	let with_options =
		parse_codemode_source("// @options: {\"max_output_tokens\": 2000, \"timeout_ms\": 30000}\nreturn 1;")
			.expect("valid");
	assert_eq!(with_options.code, "\nreturn 1;");
	assert_eq!(with_options.options.max_output_tokens, Some(2000));
	assert_eq!(with_options.options.timeout_ms, Some(30000));
}

#[test]
fn rejects_misplaced_and_invalid_options() {
	assert!(parse_codemode_source("   ").is_err());
	let misplaced = format!("return 1;\n{CODEMODE_OPTIONS_PREFIX} {{}}");
	assert!(parse_codemode_source(&misplaced).is_err());
	assert!(parse_codemode_source("// @options: not json\nreturn 1").is_err());
	assert!(parse_codemode_source("// @options: {\"other\": 1}\nreturn 1").is_err());
	assert!(parse_codemode_source("// @options: {\"timeout_ms\": 0}\nreturn 1").is_err());
}

#[test]
fn tokenizes_camel_case_and_stems_plurals() {
	assert_eq!(tokenize("threadReadAll"), vec!["thread", "read", "all"]);
	assert_eq!(tokenize("issues and searches"), vec!["issue", "search"]);
	assert!(tokenize("the of and").is_empty());
}

#[test]
fn ranks_name_matches_above_text_matches() {
	let documents = vec![
		SearchDocument {
			name: "window".into(),
			text: "take a screenshot window".into(),
			namespace_text: None,
		},
		SearchDocument {
			name: "screenshot".into(),
			text: "capture the screen".into(),
			namespace_text: None,
		},
	];
	let ranked = rank_documents("screenshot window", &documents, 5);
	assert_eq!(ranked, vec!["window".to_owned(), "screenshot".to_owned()]);
	let exact = rank_documents("window", &documents, 5);
	assert_eq!(exact[0], "window");
}

#[test]
fn renders_schema_types() {
	assert_eq!(schema_to_type(&json!({ "type": "string" }), None), "string");
	assert_eq!(schema_to_type(&json!({ "type": "integer" }), None), "number");
	assert_eq!(
		schema_to_type(
			&json!({ "type": "object", "properties": { "b": { "type": "number" }, "a": { "type": "string" } }, "required": ["a"] }),
			None
		),
		"{ a: string; b?: number; }"
	);
	assert_eq!(
		schema_to_type(&json!({ "type": "array", "items": { "type": "string" } }), None),
		"Array<string>"
	);
	assert_eq!(
		schema_to_type(
			&json!({ "$defs": { "s": { "type": "string" } }, "$ref": "#/$defs/s" }),
			None
		),
		"string"
	);
	assert_eq!(
		schema_to_type(&json!({ "anyOf": [{ "type": "string" }, { "type": "null" }] }), None),
		"null | string"
	);
}

#[test]
fn renders_declarations() {
	let options = RenderDeclarationsOptions {
		tools: vec![CodemodeToolSpec {
			name: "read-file".into(),
			description: Some("Read a file".into()),
			input_schema: Some(
				json!({ "type": "object", "properties": { "path": { "type": "string" } }, "required": ["path"] }),
			),
			output_schema: Some(json!({ "type": "string" })),
			signature: None,
		}],
		globals: vec![CodemodeToolSpec {
			name: "models.list".into(),
			description: None,
			input_schema: Some(json!({ "type": "string" })),
			output_schema: Some(json!({ "type": "array", "items": { "type": "string" } })),
			signature: None,
		}],
	};
	let rendered = render_declarations(&options);
	assert!(rendered.contains("declare const tools: {"), "{rendered}");
	assert!(
		rendered.contains("read_file(args: { path: string; }): Promise<string>;"),
		"{rendered}"
	);
	assert!(rendered.contains("declare const models: {"), "{rendered}");
	assert!(
		rendered.contains("list(args: string): Promise<Array<string>>;"),
		"{rendered}"
	);
}

#[test]
fn describes_output_fields() {
	let description = rusty_codemode::describe_tool_output(
		"bash",
		Some(&json!({
			"type": "object",
			"properties": { "output": { "type": "string" }, "exit_code": { "type": "integer" } },
			"required": ["output", "exit_code"]
		})),
	);
	assert_eq!(description.as_deref(), Some("`{ output, exit_code }`"));
	assert!(rusty_codemode::describe_tool_output("echo", Some(&json!({ "type": "string" }))).is_none());
}

fn catalog() -> DiscoveryCatalog {
	DiscoveryCatalog {
		tools: vec![
			DiscoveryTool {
				name: "mcp__docs__search".into(),
				description: Some("Search the documentation".into()),
				input_schema: Some(json!({
					"type": "object",
					"properties": { "query": { "type": "string" } },
					"required": ["query"]
				})),
				output_schema: Some(json!({
					"type": "object",
					"properties": { "results": { "type": "array", "items": { "type": "string" } } },
					"required": ["results"]
				})),
				namespace: Some("docs".into()),
			},
			DiscoveryTool {
				name: "bash".into(),
				description: Some("Run a shell command".into()),
				input_schema: Some(json!({ "type": "object", "properties": { "command": { "type": "string" } } })),
				output_schema: None,
				namespace: None,
			},
		],
		namespaces: vec![DiscoveryNamespace {
			name: "docs".into(),
			description: Some("Documentation tools".into()),
			instructions: Some("Use docs.search first.".into()),
			aliases: vec!["documentation".into()],
			pending: false,
		}],
	}
}

#[test]
fn searches_the_catalog() {
	let found = search_catalog(&catalog(), "documentation search", 5, None);
	assert_eq!(found[0].name, "mcp__docs__search");
}

#[test]
fn answers_discovery_globals() {
	let catalog = catalog();
	let api = discover(&catalog, "api", &[json!("bash")]).expect("api answers");
	let api = api.as_str().expect("string");
	assert!(api.contains("tools.bash(args:"), "{api}");

	let described = describe_tool(&catalog, Some(&json!("bash"))).expect("describe");
	assert!(described.as_str().unwrap_or("").contains("Run a shell command"));

	let namespace = describe_namespace(&catalog, Some(&json!("documentation"))).expect("namespace");
	assert_eq!(namespace["name"], json!("docs"));
	assert_eq!(namespace["tools"], json!(["mcp__docs__search"]));

	let searched = discover(&catalog, "searchTools", &[json!("search"), json!({ "limit": 1 })]).expect("search");
	assert_eq!(searched[0]["name"], json!("mcp__docs__search"));
}

#[test]
fn names_the_namespaces_a_call_mentions() {
	let catalog = catalog();
	assert_eq!(named_namespaces(&catalog, "api", &[json!("docs.search")]).len(), 1);
	assert_eq!(
		named_namespaces(&catalog, "describeTool", &[json!("mcp__docs__search")]).len(),
		1
	);
}

#[test]
fn builds_the_codemode_section() {
	let section = codemode_section(&catalog(), 10_000, &HashSet::new()).expect("section");
	assert!(section.contains("### `bash`"), "{section}");
	assert!(section.contains("Namespaces of tools scripts can call"), "{section}");
	assert!(section.contains("- docs: Documentation tools"), "{section}");
}

#[test]
fn json_schema_type_max_chars_falls_back_to_unknown() {
	let schema = json!({ "type": "object", "properties": { "a": { "type": "string" } } });
	assert_eq!(schema_to_type(&schema, Some(3)), "unknown");
	let _: JsonValue = schema;
}
