// Archived reference crate kept as a workspace member; it is not wired into the Rusty product.
#![allow(warnings, clippy::all)]
use std::sync::{Arc, Mutex};

use async_trait::async_trait;
use rusty_mcp::McpError;
use rusty_mcp::model_content::{McpModelContentOptions, to_mcp_model_content};
use rusty_mcp::output_limit::{McpOutputSaver, SaveData};
use rusty_mcp::protocol::content::{CallToolResult, ContentBlock, LlmContent};
use serde_json::json;

#[derive(Default)]
struct Saves {
	entries: Mutex<Vec<(SaveData, String)>>,
	fail: bool,
}

#[async_trait]
impl McpOutputSaver for Saves {
	async fn save(&self, data: SaveData, extension: &str) -> Result<String, McpError> {
		self.entries.lock().expect("saves").push((data, extension.to_owned()));
		if self.fail {
			return Err(McpError::other("disk full"));
		}
		Ok(format!("/tmp/saved{extension}"))
	}
}

fn result(content: Vec<serde_json::Value>) -> CallToolResult {
	CallToolResult {
		content: content.into_iter().map(ContentBlock).collect(),
		structured_content: None,
		is_error: None,
		meta: None,
		extra: Default::default(),
	}
}

fn link() -> serde_json::Value {
	json!({
		"type": "resource_link",
		"uri": "docs://guide",
		"name": "guide",
		"title": "The Guide",
		"mimeType": "text/markdown",
		"size": 2048,
		"description": "How to use it"
	})
}

fn pdf() -> serde_json::Value {
	json!({"type": "resource", "resource": {"uri": "file:///r/report.pdf", "mimeType": "application/pdf", "blob": "JVBERg=="}})
}

#[tokio::test]
async fn names_the_read_tool_in_resource_links_when_there_is_one() {
	let options = McpModelContentOptions {
		read_resource_tool: Some("read_mcp_resource".into()),
		..Default::default()
	};
	assert_eq!(
		to_mcp_model_content("docs", &result(vec![link()]), &options).await,
		vec![LlmContent::Text {
			text: "[Resource docs://guide \"The Guide\" (text/markdown, 2.0KB): How to use it. Read it with read_mcp_resource (server \"docs\")]".into()
		}]
	);
	assert_eq!(
		to_mcp_model_content(
			"docs",
			&result(vec![json!({"type": "resource_link", "uri": "file:///a", "name": "a"})]),
			&McpModelContentOptions::default()
		)
		.await,
		vec![LlmContent::Text {
			text: "[Resource file:///a \"a\"]".into()
		}]
	);
}

#[tokio::test]
async fn saves_binary_resources_shows_text_blobs_as_text_and_keeps_images() {
	let saver = Saves::default();
	let options: McpModelContentOptions = McpModelContentOptions {
		save_output: Some(&saver),
		..Default::default()
	};
	let json_blob = base64::Engine::encode(&base64::engine::general_purpose::STANDARD, b"{\"a\":1}");
	let content = vec![
		pdf(),
		json!({"type": "resource", "resource": {"uri": "docs://data", "mimeType": "application/json; charset=utf-8", "blob": json_blob}}),
		json!({"type": "resource", "resource": {"uri": "docs://logo", "mimeType": "image/png", "blob": "AAAA"}}),
		json!({"type": "resource", "resource": {"uri": "docs://raw", "blob": "AAAA"}}),
	];
	assert_eq!(
		to_mcp_model_content("docs", &result(content), &options).await,
		vec![
			LlmContent::Text {
				text: "[Binary resource file:///r/report.pdf (application/pdf, 4B) saved to /tmp/saved.pdf]".into()
			},
			LlmContent::Text {
				text: "{\"a\":1}".into()
			},
			LlmContent::Image {
				data: "AAAA".into(),
				mime_type: "image/png".into()
			},
			LlmContent::Text {
				text: "[Binary resource docs://raw (unknown type, 3B) saved to /tmp/saved.bin]".into()
			},
		]
	);
	assert_eq!(
		saver.entries.lock().expect("saves").clone(),
		vec![
			(SaveData::Bytes(b"%PDF".to_vec()), ".pdf".to_owned()),
			(
				SaveData::Bytes(
					base64::Engine::decode(&base64::engine::general_purpose::STANDARD, "AAAA").expect("base64")
				),
				".bin".to_owned()
			),
		]
	);
}

#[tokio::test]
async fn leaves_binary_resources_out_without_a_saver_and_says_why_when_saving_fails() {
	assert_eq!(
		to_mcp_model_content("docs", &result(vec![pdf()]), &McpModelContentOptions::default()).await,
		vec![LlmContent::Text {
			text: "[binary resource file:///r/report.pdf (application/pdf) omitted]".into()
		}]
	);
	let failing = Saves {
		fail: true,
		..Default::default()
	};
	let options = McpModelContentOptions {
		save_output: Some(&failing),
		..Default::default()
	};
	assert_eq!(
		to_mcp_model_content("docs", &result(vec![pdf()]), &options).await,
		vec![LlmContent::Text {
			text: "[Binary resource file:///r/report.pdf (application/pdf, 4B) could not be saved: disk full]".into()
		}]
	);
}

#[tokio::test]
async fn shows_structured_content_as_json_when_there_are_no_content_blocks() {
	let mut empty = result(Vec::new());
	empty.structured_content = Some(json!([{"id": 1}]));
	assert_eq!(
		to_mcp_model_content("docs", &empty, &McpModelContentOptions::default()).await,
		vec![LlmContent::Text {
			text: "[\n  {\n    \"id\": 1\n  }\n]".into()
		}]
	);
}

#[allow(dead_code)]
fn unused(_: Arc<Saves>) {}
