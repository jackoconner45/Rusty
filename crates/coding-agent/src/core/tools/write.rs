//! Port of `packages/coding-agent/src/core/tools/write.ts`.

use std::path::Path;

use serde_json::{Value, json};

use crate::core::tools::file_mutation_queue::with_file_mutation_queue;
use crate::core::tools::path_utils::resolve_to_cwd;
use crate::core::tools::tool::{AgentTool, ToolContext, ToolError, ToolFuture, ToolResult, ToolUpdateCallback};

pub const WRITE_TOOL_SNIPPET: &str = "Create or overwrite files";
pub const WRITE_TOOL_GUIDELINES: &[&str] = &["Use write only for new files or complete rewrites."];

pub fn write_parameters() -> Value {
	json!({
		"type": "object",
		"properties": {
			"path": { "type": "string", "description": "Path to the file to write (relative or absolute)" },
			"content": { "type": "string", "description": "Content to write to the file" }
		},
		"required": ["path", "content"]
	})
}

pub const WRITE_TOOL_DESCRIPTION: &str = "Write content to a file. Creates the file if it doesn't exist, overwrites if it does. Automatically creates parent directories.";

/// Write tool with default local filesystem operations.
pub struct WriteTool {
	pub cwd: String,
	description: String,
}

impl WriteTool {
	pub fn new(cwd: impl Into<String>) -> Self {
		Self {
			cwd: cwd.into(),
			description: WRITE_TOOL_DESCRIPTION.to_string(),
		}
	}
}

impl AgentTool for WriteTool {
	fn name(&self) -> &str {
		"write"
	}

	fn label(&self) -> &str {
		"write"
	}

	fn description(&self) -> &str {
		&self.description
	}

	fn parameters(&self) -> Value {
		write_parameters()
	}

	fn execute(
		&self,
		_tool_call_id: &str,
		params: Value,
		ctx: ToolContext,
		_on_update: Option<ToolUpdateCallback>,
	) -> ToolFuture<'_, Result<ToolResult, ToolError>> {
		let cwd = if ctx.cwd.is_empty() {
			self.cwd.clone()
		} else {
			ctx.cwd.clone()
		};
		Box::pin(async move {
			let path = params
				.get("path")
				.and_then(Value::as_str)
				.ok_or_else(|| ToolError::message("path is required"))?;
			let content = params
				.get("content")
				.and_then(Value::as_str)
				.ok_or_else(|| ToolError::message("content is required"))?;
			let absolute_path = resolve_to_cwd(path, &cwd);
			let dir = Path::new(&absolute_path)
				.parent()
				.map(|parent| parent.to_string_lossy().into_owned())
				.unwrap_or_default();
			let signal = ctx.signal.clone();
			with_file_mutation_queue(&absolute_path, async {
				let throw_if_aborted = || match &signal {
					Some(token) if token.is_cancelled() => Err(ToolError::Aborted),
					_ => Ok(()),
				};
				throw_if_aborted()?;
				tokio::fs::create_dir_all(&dir).await?;
				throw_if_aborted()?;
				tokio::fs::write(&absolute_path, content).await?;
				throw_if_aborted()?;
				Ok(ToolResult::text(format!("Successfully wrote to {path}")))
			})
			.await
		})
	}
}

#[cfg(test)]
mod tests {
	use super::*;
	use tokio_util::sync::CancellationToken;

	#[tokio::test]
	async fn writes_and_creates_parent_directories() {
		let dir = std::env::temp_dir().join(format!("rusty-write-{}", std::process::id()));
		let _ = std::fs::remove_dir_all(&dir);
		let target = dir.join("nested/file.txt");
		let tool = WriteTool::new(dir.to_string_lossy().into_owned());
		let result = tool
			.execute(
				"1",
				json!({ "path": "nested/file.txt", "content": "hello" }),
				ToolContext::new(dir.to_string_lossy().into_owned()),
				None,
			)
			.await
			.unwrap();
		assert!(!result.is_error);
		assert_eq!(std::fs::read_to_string(&target).unwrap(), "hello");
		assert!(format!("{:?}", result.content[0]).contains("Successfully wrote to nested/file.txt"));
		let _ = std::fs::remove_dir_all(&dir);
	}

	#[tokio::test]
	async fn aborted_before_write() {
		let dir = std::env::temp_dir().join(format!("rusty-write-abort-{}", std::process::id()));
		let tool = WriteTool::new(dir.to_string_lossy().into_owned());
		let token = CancellationToken::new();
		token.cancel();
		let mut ctx = ToolContext::new(dir.to_string_lossy().into_owned());
		ctx.signal = Some(token);
		let error = tool
			.execute("1", json!({ "path": "x", "content": "y" }), ctx, None)
			.await
			.unwrap_err();
		assert_eq!(error, ToolError::Aborted);
		let _ = std::fs::remove_dir_all(&dir);
	}
}
