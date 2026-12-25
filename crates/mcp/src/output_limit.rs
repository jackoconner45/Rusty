//! Port of `packages/mcp/src/output-limit.ts`: the size limit of the model-facing text of MCP results.

use async_trait::async_trait;

use crate::protocol::content::LlmContent;
use crate::protocol::jsonrpc::McpError;

/// Model-facing text of an MCP result beyond this is cut in the middle.
pub const MCP_OUTPUT_MAX_BYTES: usize = 20 * 1024;

/// Data a saver receives: the text of a truncated result, or a binary resource.
#[derive(Clone, Debug, PartialEq)]
pub enum SaveData {
	Text(String),
	Bytes(Vec<u8>),
}

/// Saves data the model cannot get in full and returns where it was saved. `extension` includes the dot.
#[async_trait]
pub trait McpOutputSaver: Send + Sync {
	async fn save(&self, data: SaveData, extension: &str) -> Result<String, McpError>;
}

#[async_trait]
impl<F, Fut> McpOutputSaver for F
where
	F: Fn(SaveData, &str) -> Fut + Send + Sync,
	Fut: std::future::Future<Output = Result<String, McpError>> + Send,
{
	async fn save(&self, data: SaveData, extension: &str) -> Result<String, McpError> {
		self(data, extension).await
	}
}

/// Model-facing content within the limit, and where the full text went when it was saved.
#[derive(Clone, Debug, PartialEq)]
pub struct LimitedMcpContent {
	pub content: Vec<LlmContent>,
	pub full_output_path: Option<String>,
}

struct MiddleTruncation {
	content: String,
	total_bytes: usize,
	total_lines: usize,
}

/// Keep model-facing text within [`MCP_OUTPUT_MAX_BYTES`]. Longer text becomes one text block in
/// Codex's truncation format, followed by the path of the file with the full text when `save_output`
/// is given; images follow it.
pub async fn limit_mcp_content(
	content: Vec<LlmContent>,
	save_output: Option<&dyn McpOutputSaver>,
) -> LimitedMcpContent {
	let combined = content
		.iter()
		.filter_map(|block| match block {
			LlmContent::Text { text } => Some(text.as_str()),
			LlmContent::Image { .. } => None,
		})
		.collect::<Vec<_>>()
		.join("\n");
	let Some(truncation) = truncate_middle(&combined, MCP_OUTPUT_MAX_BYTES) else {
		return LimitedMcpContent {
			content,
			full_output_path: None,
		};
	};
	let mut full_output_path = None;
	let mut where_text = String::new();
	if let Some(saver) = save_output {
		match saver.save(SaveData::Text(combined.clone()), ".txt").await {
			Ok(path) => {
				where_text = format!("\n\n[Full output: {path} (read it with offset/limit)]");
				full_output_path = Some(path);
			}
			Err(error) => {
				where_text = format!("\n\n[Could not save the full output: {error}]");
			}
		}
	}
	let tokens = truncation.total_bytes.div_ceil(4);
	let text = format!(
		"Warning: truncated output (original token count: {tokens})\nTotal output lines: {}\n\n{}{}",
		truncation.total_lines, truncation.content, where_text
	);
	let mut limited = vec![LlmContent::Text { text }];
	limited.extend(
		content
			.into_iter()
			.filter(|block| matches!(block, LlmContent::Image { .. })),
	);
	LimitedMcpContent {
		content: limited,
		full_output_path,
	}
}

/// Keep the start and the end of `text`, half of `max_bytes` each, and replace the middle with a
/// `…N chars truncated…` marker. Cuts only at character boundaries.
fn truncate_middle(text: &str, max_bytes: usize) -> Option<MiddleTruncation> {
	let buffer = text.as_bytes();
	if buffer.len() <= max_bytes {
		return None;
	}
	let is_boundary = |index: usize| index >= buffer.len() || (buffer[index] & 0xc0) != 0x80;
	let mut head_end = max_bytes / 2;
	while head_end > 0 && !is_boundary(head_end) {
		head_end -= 1;
	}
	let mut tail_start = buffer.len() - (max_bytes - max_bytes / 2);
	while tail_start < buffer.len() && !is_boundary(tail_start) {
		tail_start += 1;
	}
	let head = std::str::from_utf8(&buffer[..head_end]).unwrap_or("");
	let tail = std::str::from_utf8(&buffer[tail_start..]).unwrap_or("");
	let removed_chars = std::str::from_utf8(&buffer[head_end..tail_start])
		.map(|middle| middle.chars().count())
		.unwrap_or(0);
	let lines = text.split('\n').count() - usize::from(text.ends_with('\n'));
	Some(MiddleTruncation {
		content: format!("{head}…{removed_chars} chars truncated…{tail}"),
		total_bytes: buffer.len(),
		total_lines: lines,
	})
}
