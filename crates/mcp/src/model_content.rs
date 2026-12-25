//! Port of `packages/mcp/src/model-content.ts`: model-facing content of an MCP result.

use base64::Engine;
use regex::Regex;
use serde_json::Value;
use std::sync::OnceLock;

use crate::output_limit::{McpOutputSaver, SaveData};
use crate::protocol::content::{CallToolResult, ContentBlock, LlmContent, to_llm_content};

/// How [`to_mcp_model_content`] handles what the model cannot read inline.
#[derive(Clone, Default)]
pub struct McpModelContentOptions<'a> {
	/// Saves binary resources other than images where the model can read them. Without it they are left out.
	pub save_output: Option<&'a dyn McpOutputSaver>,
	/// The tool that reads the server's resources, which resource links then name.
	pub read_resource_tool: Option<String>,
}

/// Model-facing content of `server`'s result, before the output limit. A result without content blocks
/// becomes its structured content as JSON.
pub async fn to_mcp_model_content(
	server: &str,
	result: &CallToolResult,
	options: &McpModelContentOptions<'_>,
) -> Vec<LlmContent> {
	if result.content.is_empty() {
		return to_llm_content(result);
	}
	let mut content = Vec::new();
	for block in &result.content {
		content.extend(block_to_content(server, block, options).await);
	}
	content
}

async fn block_to_content(server: &str, block: &ContentBlock, options: &McpModelContentOptions<'_>) -> Vec<LlmContent> {
	match block.type_name() {
		Some("resource_link") => {
			let mime_type = block.value().get("mimeType").and_then(Value::as_str);
			let size = block.value().get("size").and_then(Value::as_f64);
			let details: Vec<String> = [mime_type.map(str::to_owned), size.map(format_size)]
				.into_iter()
				.flatten()
				.collect();
			let read = match &options.read_resource_tool {
				Some(tool) => format!(". Read it with {tool} (server \"{server}\")"),
				None => String::new(),
			};
			let description = match block.value().get("description").and_then(Value::as_str) {
				Some(description) => format!(": {description}"),
				None => String::new(),
			};
			let title = block
				.value()
				.get("title")
				.and_then(Value::as_str)
				.or_else(|| block.value().get("name").and_then(Value::as_str))
				.unwrap_or("");
			let uri = block.value().get("uri").and_then(Value::as_str).unwrap_or("");
			let details = if details.is_empty() {
				String::new()
			} else {
				format!(" ({})", details.join(", "))
			};
			vec![LlmContent::Text {
				text: format!("[Resource {uri} \"{title}\"{details}{description}{read}]"),
			}]
		}
		Some("resource") => {
			let Some(resource) = block.value().get("resource").and_then(Value::as_object) else {
				return to_llm_content(&CallToolResult {
					content: vec![block.clone()],
					structured_content: None,
					is_error: None,
					meta: None,
					extra: Default::default(),
				});
			};
			let Some(blob) = resource.get("blob").and_then(Value::as_str) else {
				return to_llm_content(&single(block));
			};
			let mime_type = resource.get("mimeType").and_then(Value::as_str);
			if mime_type.is_some_and(|mime| mime.starts_with("image/")) {
				return to_llm_content(&single(block));
			}
			let uri = resource.get("uri").and_then(Value::as_str).unwrap_or("");
			let data = base64::engine::general_purpose::STANDARD
				.decode(blob)
				.unwrap_or_default();
			if is_text_mime_type(mime_type) {
				return vec![LlmContent::Text {
					text: String::from_utf8_lossy(&data).into_owned(),
				}];
			}
			let Some(saver) = options.save_output else {
				return to_llm_content(&single(block));
			};
			let kind = format!(
				"{}, {}",
				mime_type.unwrap_or("unknown type"),
				format_size(data.len() as f64)
			);
			match saver.save(SaveData::Bytes(data), &extension_of(uri)).await {
				Ok(path) => vec![LlmContent::Text {
					text: format!("[Binary resource {uri} ({kind}) saved to {path}]"),
				}],
				Err(error) => vec![LlmContent::Text {
					text: format!("[Binary resource {uri} ({kind}) could not be saved: {error}]"),
				}],
			}
		}
		_ => to_llm_content(&single(block)),
	}
}

fn single(block: &ContentBlock) -> CallToolResult {
	CallToolResult {
		content: vec![block.clone()],
		structured_content: None,
		is_error: None,
		meta: None,
		extra: Default::default(),
	}
}

/// A byte count as pi's coding agent shows sizes: `512B`, `2.0KB`, `1.5MB`.
fn format_size(bytes: f64) -> String {
	if bytes < 1024.0 {
		format!("{bytes}B")
	} else if bytes < 1024.0 * 1024.0 {
		format!("{:.1}KB", bytes / 1024.0)
	} else {
		format!("{:.1}MB", bytes / (1024.0 * 1024.0))
	}
}

/// Blobs of these types are shown as text.
fn is_text_mime_type(mime_type: Option<&str>) -> bool {
	let Some(mime_type) = mime_type else {
		return false;
	};
	let kind = mime_type.split(';').next().unwrap_or("").trim().to_lowercase();
	kind.starts_with("text/") || kind == "application/json" || kind.ends_with("+json") || kind.ends_with("+xml")
}

fn extension_regex() -> &'static Regex {
	static EXTENSION: OnceLock<Regex> = OnceLock::new();
	EXTENSION.get_or_init(|| Regex::new(r"\.[A-Za-z0-9]{1,8}$").expect("valid regex"))
}

/// File extension for a saved binary resource: the one its URI ends in, else `.bin`.
fn extension_of(uri: &str) -> String {
	let path = match url::Url::parse(uri) {
		Ok(url) => url.path().to_owned(),
		Err(_) => uri.to_owned(),
	};
	extension_regex()
		.find(&path)
		.map(|found| found.as_str().to_owned())
		.unwrap_or_else(|| ".bin".to_owned())
}
