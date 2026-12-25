// Archived reference crate kept as a workspace member; it is not wired into the Rusty product.
#![allow(warnings, clippy::all)]
use rusty_mcp::protocol::content::{CallToolResult, ContentBlock, LlmContent, to_llm_content};
use serde_json::json;

fn result(content: Vec<ContentBlock>, structured: Option<serde_json::Value>) -> CallToolResult {
	CallToolResult {
		content,
		structured_content: structured,
		is_error: None,
		meta: None,
		extra: Default::default(),
	}
}

fn json_content(values: Vec<serde_json::Value>) -> Vec<LlmContent> {
	values
		.into_iter()
		.map(|value| serde_json::from_value(value).expect("model content"))
		.collect()
}

#[test]
fn passes_text_and_images_through_and_replaces_other_blocks_with_text() {
	let blocks: Vec<ContentBlock> = vec![
		json!({"type": "text", "text": "hello", "annotations": {"priority": 1}}),
		json!({"type": "image", "data": "aW1n", "mimeType": "image/png", "_meta": {"x": 1}}),
		json!({"type": "audio", "data": "YXVk", "mimeType": "audio/wav"}),
		json!({"type": "resource_link", "uri": "file:///a.txt", "name": "a.txt"}),
		json!({"type": "resource", "resource": {"uri": "file:///b.txt", "text": "inline"}}),
		json!({"type": "resource", "resource": {"uri": "file:///c.png", "mimeType": "image/png", "blob": "Yw=="}}),
		json!({"type": "resource", "resource": {"uri": "file:///d.bin", "blob": "ZA=="}}),
	]
	.into_iter()
	.map(ContentBlock)
	.collect();
	assert_eq!(
		to_llm_content(&result(blocks, None)),
		json_content(vec![
			json!({"type": "text", "text": "hello"}),
			json!({"type": "image", "data": "aW1n", "mimeType": "image/png"}),
			json!({"type": "text", "text": "[audio audio/wav omitted]"}),
			json!({"type": "text", "text": "a.txt: file:///a.txt"}),
			json!({"type": "text", "text": "inline"}),
			json!({"type": "image", "data": "Yw==", "mimeType": "image/png"}),
			json!({"type": "text", "text": "[binary resource file:///d.bin (unknown type) omitted]"}),
		])
	);
}

#[test]
fn falls_back_to_the_structured_content_as_json_when_there_are_no_blocks() {
	assert_eq!(
		to_llm_content(&result(Vec::new(), Some(json!([1, 2])))),
		json_content(vec![json!({"type": "text", "text": "[\n  1,\n  2\n]"})])
	);
	assert_eq!(
		to_llm_content(&result(Vec::new(), Some(serde_json::Value::Null))),
		json_content(vec![json!({"type": "text", "text": "null"})])
	);
	assert_eq!(
		to_llm_content(&result(Vec::new(), Some(json!({"n": 1})))),
		json_content(vec![json!({"type": "text", "text": "{\n  \"n\": 1\n}"})])
	);
	assert_eq!(
		to_llm_content(&result(vec![ContentBlock::text("n=1")], Some(json!({"n": 1})))),
		json_content(vec![json!({"type": "text", "text": "n=1"})])
	);
}

#[test]
fn reports_unsupported_blocks_as_text() {
	assert_eq!(
		to_llm_content(&result(vec![ContentBlock(json!({"type": "future"}))], None)),
		json_content(vec![
			json!({"type": "text", "text": "[unsupported MCP content future]"})
		])
	);
}
