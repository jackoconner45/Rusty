//! Port of `packages/coding-agent/src/core/tools/ls.ts`.

use std::path::Path;

use serde_json::{Value, json};

use crate::core::tools::path_utils::{PathLookup, find_existing, local_entry, lookup_failure, read_candidates};
use crate::core::tools::tool::{AgentTool, ToolContext, ToolError, ToolFuture, ToolResult, ToolUpdateCallback};
use crate::core::tools::truncate::{
	DEFAULT_MAX_BYTES, TruncationOptions, TruncationResult, format_size, truncate_head,
};

pub const LS_TOOL_SNIPPET: &str = "List directory contents";
pub const DEFAULT_LIMIT: usize = 500;

pub fn ls_parameters() -> Value {
	json!({
		"type": "object",
		"properties": {
			"path": { "type": "string", "description": "Directory to list (default: current directory)" },
			"limit": { "type": "number", "description": "Maximum number of entries to return (default: 500)" }
		}
	})
}

pub fn ls_description() -> String {
	format!(
		"List directory contents. Returns entries sorted alphabetically, with '/' suffix for directories. Includes dotfiles. Output is truncated to {} entries or {}KB (whichever is hit first).",
		DEFAULT_LIMIT,
		DEFAULT_MAX_BYTES / 1024
	)
}

/// Serialize a truncation result the way the reference `details.truncation` does.
pub fn truncation_json(result: &TruncationResult) -> Value {
	json!({
		"content": result.content,
		"truncated": result.truncated,
		"truncatedBy": match result.truncated_by {
			Some(crate::core::tools::truncate::TruncatedBy::Lines) => Value::String("lines".into()),
			Some(crate::core::tools::truncate::TruncatedBy::Bytes) => Value::String("bytes".into()),
			None => Value::Null,
		},
		"totalLines": result.total_lines,
		"totalBytes": result.total_bytes,
		"outputLines": result.output_lines,
		"outputBytes": result.output_bytes,
		"lastLinePartial": result.last_line_partial,
		"firstLineExceedsLimit": result.first_line_exceeds_limit,
		"maxLines": result.max_lines,
		"maxBytes": result.max_bytes,
	})
}

pub struct LsTool {
	pub cwd: String,
	description: String,
}

impl LsTool {
	pub fn new(cwd: impl Into<String>) -> Self {
		Self {
			cwd: cwd.into(),
			description: ls_description(),
		}
	}
}

impl AgentTool for LsTool {
	fn name(&self) -> &str {
		"ls"
	}

	fn label(&self) -> &str {
		"ls"
	}

	fn description(&self) -> &str {
		&self.description
	}

	fn parameters(&self) -> Value {
		ls_parameters()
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
			ctx.throw_if_aborted()?;
			let requested = params.get("path").and_then(Value::as_str).unwrap_or(".");
			let limit = params
				.get("limit")
				.and_then(Value::as_f64)
				.map(|value| value.floor() as i64);
			let effective_limit = limit.map(|value| value.max(1) as usize).unwrap_or(DEFAULT_LIMIT);

			let candidates = read_candidates(requested, &cwd);
			let lookup = find_existing(&candidates, local_entry, ctx.signal.as_ref())?;
			let candidate = match &lookup {
				PathLookup::Unchecked { candidate }
				| PathLookup::Found { candidate, .. }
				| PathLookup::Missing { candidate, .. }
				| PathLookup::Failed { candidate, .. } => candidate.clone(),
			};
			if let PathLookup::Failed { error, .. } = &lookup {
				return Err(lookup_failure(&candidate, error));
			}
			let dir_path = candidate.absolute_path.clone();
			if matches!(lookup, PathLookup::Missing { .. }) {
				return Err(ToolError::Message(format!("Path not found: {dir_path}")));
			}
			if matches!(lookup, PathLookup::Unchecked { .. }) && !Path::new(&dir_path).exists() {
				return Err(ToolError::Message(format!("Path not found: {dir_path}")));
			}
			ctx.throw_if_aborted()?;

			let scan_path = dir_path.clone();
			let (is_dir, entries) = tokio::task::spawn_blocking(move || -> Result<(bool, Vec<String>), String> {
				let metadata = std::fs::metadata(&scan_path).map_err(|error| error.to_string())?;
				if !metadata.is_dir() {
					return Ok((false, Vec::new()));
				}
				let mut entries = Vec::new();
				let dir = std::fs::read_dir(&scan_path).map_err(|error| format!("Cannot read directory: {error}"))?;
				for entry in dir {
					let entry = entry.map_err(|error| format!("Cannot read directory: {error}"))?;
					entries.push(entry.file_name().to_string_lossy().into_owned());
				}
				Ok((true, entries))
			})
			.await
			.map_err(|error| ToolError::message(error.to_string()))?
			.map_err(ToolError::message)?;

			if !is_dir {
				return Err(ToolError::Message(format!("Not a directory: {dir_path}")));
			}
			ctx.throw_if_aborted()?;

			let mut entries = entries;
			entries.sort_by(|a, b| a.to_lowercase().cmp(&b.to_lowercase()).then_with(|| a.cmp(b)));

			let mut results: Vec<String> = Vec::new();
			let mut entry_limit_reached = false;
			for entry in entries {
				if results.len() >= effective_limit {
					entry_limit_reached = true;
					break;
				}
				let full_path = Path::new(&dir_path).join(&entry);
				match std::fs::symlink_metadata(&full_path) {
					Ok(metadata) => {
						let suffix = if metadata.is_dir() { "/" } else { "" };
						results.push(format!("{entry}{suffix}"));
					}
					Err(_) => continue,
				}
			}

			if results.is_empty() {
				return Ok(ToolResult::text("(empty directory)"));
			}

			let raw_output = results.join("\n");
			let truncation = truncate_head(
				&raw_output,
				TruncationOptions {
					max_lines: Some(usize::MAX),
					max_bytes: None,
				},
			);
			let mut output = truncation.content.clone();
			let mut notices: Vec<String> = Vec::new();
			let mut details = serde_json::Map::new();
			if entry_limit_reached {
				notices.push(format!(
					"{} entries limit reached. Use limit={} for more",
					effective_limit,
					effective_limit * 2
				));
				details.insert("entryLimitReached".into(), json!(effective_limit));
			}
			if truncation.truncated {
				notices.push(format!("{} limit reached", format_size(DEFAULT_MAX_BYTES)));
				details.insert("truncation".into(), truncation_json(&truncation));
			}
			if !notices.is_empty() {
				output.push_str(&format!("\n\n[{}]", notices.join(". ")));
			}

			let mut result = ToolResult::text(output);
			if !details.is_empty() {
				result.details = Value::Object(details);
			}
			Ok(result)
		})
	}
}

#[cfg(test)]
mod tests {
	use super::*;

	fn temp_dir(name: &str) -> std::path::PathBuf {
		let dir = std::env::temp_dir().join(format!("rusty-ls-{name}-{}", std::process::id()));
		let _ = std::fs::remove_dir_all(&dir);
		std::fs::create_dir_all(&dir).unwrap();
		dir
	}

	fn text_of(result: &ToolResult) -> String {
		result
			.content
			.first()
			.and_then(|block| block.as_text())
			.map(|text| text.text.clone())
			.unwrap_or_default()
	}

	#[tokio::test]
	async fn lists_sorted_with_directory_suffix() {
		let dir = temp_dir("sorted");
		std::fs::write(dir.join("b.txt"), "").unwrap();
		std::fs::write(dir.join("A.txt"), "").unwrap();
		std::fs::create_dir(dir.join("sub")).unwrap();
		let tool = LsTool::new(dir.to_string_lossy().into_owned());
		let result = tool
			.execute(
				"1",
				json!({}),
				ToolContext::new(dir.to_string_lossy().into_owned()),
				None,
			)
			.await
			.unwrap();
		assert_eq!(text_of(&result), "A.txt\nb.txt\nsub/");
		let _ = std::fs::remove_dir_all(&dir);
	}

	#[tokio::test]
	async fn reports_empty_directory() {
		let dir = temp_dir("empty");
		let tool = LsTool::new(dir.to_string_lossy().into_owned());
		let result = tool
			.execute(
				"1",
				json!({}),
				ToolContext::new(dir.to_string_lossy().into_owned()),
				None,
			)
			.await
			.unwrap();
		assert_eq!(text_of(&result), "(empty directory)");
		let _ = std::fs::remove_dir_all(&dir);
	}

	#[tokio::test]
	async fn reports_missing_directory() {
		let dir = temp_dir("missing");
		let tool = LsTool::new(dir.to_string_lossy().into_owned());
		let error = tool
			.execute(
				"1",
				json!({ "path": "nope" }),
				ToolContext::new(dir.to_string_lossy().into_owned()),
				None,
			)
			.await
			.unwrap_err();
		assert!(error.to_string().contains("Path not found"));
		let _ = std::fs::remove_dir_all(&dir);
	}
}
