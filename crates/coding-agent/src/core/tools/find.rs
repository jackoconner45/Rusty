//! Port of `packages/coding-agent/src/core/tools/find.ts`.
//!
//! The reference shells out to `fd` (downloaded on demand). The port walks with
//! the `ignore` crate and matches with `globset`, giving the same results
//! (gitignore respected, hidden entries included, relative posix paths) without
//! a runtime download.

use std::path::Path;

use globset::{GlobBuilder, GlobMatcher};
use ignore::WalkBuilder;
use serde_json::{Value, json};

use crate::core::tools::ls::truncation_json;
use crate::core::tools::path_utils::{PathLookup, find_existing, local_entry, lookup_failure, read_candidates};
use crate::core::tools::tool::{AgentTool, ToolContext, ToolError, ToolFuture, ToolResult, ToolUpdateCallback};
use crate::core::tools::truncate::{DEFAULT_MAX_BYTES, TruncationOptions, format_size, truncate_head};

pub const FIND_TOOL_SNIPPET: &str = "Find files by glob pattern (respects .gitignore)";
pub const FIND_DEFAULT_LIMIT: usize = 1000;

pub fn find_parameters() -> Value {
	json!({
		"type": "object",
		"properties": {
			"pattern": { "type": "string", "description": "Glob pattern relative to the search directory, e.g. 'src/**/*.ts'. Without '/', e.g. '*.ts', it matches file names at any depth" },
			"path": { "type": "string", "description": "Directory to search in (default: current directory)" },
			"limit": { "type": "number", "description": "Maximum number of results (default: 1000)" }
		},
		"required": ["pattern"]
	})
}

pub fn find_description() -> String {
	format!(
		"Search for files by glob pattern. Returns matching file paths relative to the search directory. Respects .gitignore. Output is truncated to {} results or {}KB (whichever is hit first).",
		FIND_DEFAULT_LIMIT,
		DEFAULT_MAX_BYTES / 1024
	)
}

/// Relativize a find result against the search root, using posix separators.
pub fn relativize_find_result_path(result_path: &str, search_path: &str) -> String {
	let had_trailing_separator = result_path.ends_with('/') || result_path.ends_with('\\');
	let relative = Path::new(result_path)
		.strip_prefix(search_path)
		.map(|path| path.to_string_lossy().into_owned())
		.unwrap_or_else(|_| result_path.to_string());
	let posix = relative.replace('\\', "/");
	if had_trailing_separator && !posix.ends_with('/') {
		format!("{posix}/")
	} else {
		posix
	}
}

/// Compile a user glob. With a `/`, the pattern is anchored at the search root;
/// without one it matches a file name at any depth.
pub fn compile_glob(pattern: &str) -> Result<(GlobMatcher, bool), ToolError> {
	let is_path_pattern = pattern.contains('/');
	let ignore_case = pattern == pattern.to_lowercase();
	let mut builder = GlobBuilder::new(pattern);
	builder
		.literal_separator(is_path_pattern)
		.case_insensitive(ignore_case)
		.backslash_escape(true);
	let matcher = builder
		.build()
		.map_err(|error| ToolError::Message(error.to_string()))?
		.compile_matcher();
	Ok((matcher, is_path_pattern))
}

pub fn matches_glob(matcher: &GlobMatcher, is_path_pattern: bool, relative: &str, entry_name: &str) -> bool {
	if is_path_pattern {
		matcher.is_match(relative)
	} else {
		matcher.is_match(entry_name)
	}
}

pub struct FindTool {
	pub cwd: String,
	description: String,
}

impl FindTool {
	pub fn new(cwd: impl Into<String>) -> Self {
		Self {
			cwd: cwd.into(),
			description: find_description(),
		}
	}
}

impl AgentTool for FindTool {
	fn name(&self) -> &str {
		"find"
	}

	fn label(&self) -> &str {
		"find"
	}

	fn description(&self) -> &str {
		&self.description
	}

	fn parameters(&self) -> Value {
		find_parameters()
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
			let pattern = params
				.get("pattern")
				.and_then(Value::as_str)
				.ok_or_else(|| ToolError::message("pattern is required"))?;
			let search_dir = params.get("path").and_then(Value::as_str).unwrap_or(".");
			let limit = params
				.get("limit")
				.and_then(Value::as_f64)
				.map(|value| value.floor() as i64);
			let effective_limit = limit.map(|value| value.max(1) as usize).unwrap_or(FIND_DEFAULT_LIMIT);

			let candidates = read_candidates(search_dir, &cwd);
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
			let search_path = candidate.absolute_path.clone();
			if matches!(lookup, PathLookup::Missing { .. }) {
				return Err(ToolError::Message(format!("Path not found: {search_path}")));
			}
			ctx.throw_if_aborted()?;

			let (matcher, is_path_pattern) = compile_glob(pattern)?;
			let root = search_path.clone();
			let signal = ctx.signal.clone();
			let entries = tokio::task::spawn_blocking(move || {
				let mut results: Vec<String> = Vec::new();
				let walker = WalkBuilder::new(&root)
					.hidden(false)
					.standard_filters(true)
					.require_git(false)
					.build();
				for entry in walker {
					if signal.as_ref().map(|token| token.is_cancelled()).unwrap_or(false) {
						return Err("Operation aborted".to_string());
					}
					let entry = match entry {
						Ok(entry) => entry,
						Err(_) => continue,
					};
					if entry.depth() == 0 {
						continue;
					}
					let path = entry.path();
					let relative = relativize_find_result_path(&path.to_string_lossy(), &root);
					let name = entry.file_name().to_string_lossy().into_owned();
					if !matches_glob(&matcher, is_path_pattern, relative.trim_end_matches('/'), &name) {
						continue;
					}
					results.push(relative);
				}
				Ok::<_, String>(results)
			})
			.await
			.map_err(|error| ToolError::message(error.to_string()))?
			.map_err(ToolError::Message)?;

			let result_limit_reached = entries.len() > effective_limit;
			let kept: Vec<String> = entries.into_iter().take(effective_limit).collect();
			if kept.is_empty() {
				return Ok(ToolResult::text("No files found matching pattern"));
			}
			let raw_output = kept.join("\n");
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
			if result_limit_reached {
				notices.push(format!("{effective_limit} results limit reached"));
				details.insert("resultLimitReached".into(), json!(effective_limit));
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

	fn setup(name: &str) -> std::path::PathBuf {
		let dir = std::env::temp_dir().join(format!("rusty-find-{name}-{}", std::process::id()));
		let _ = std::fs::remove_dir_all(&dir);
		std::fs::create_dir_all(dir.join("src")).unwrap();
		std::fs::write(dir.join("src/a.ts"), "").unwrap();
		std::fs::write(dir.join("src/b.rs"), "").unwrap();
		std::fs::write(dir.join("top.ts"), "").unwrap();
		dir
	}

	fn text_of(result: &ToolResult) -> String {
		result
			.content
			.first()
			.and_then(|b| b.as_text())
			.map(|t| t.text.clone())
			.unwrap_or_default()
	}

	#[tokio::test]
	async fn finds_by_path_pattern() {
		let dir = setup("path");
		let tool = FindTool::new(dir.to_string_lossy().into_owned());
		let result = tool
			.execute(
				"1",
				json!({ "pattern": "src/*.ts" }),
				ToolContext::new(dir.to_string_lossy().into_owned()),
				None,
			)
			.await
			.unwrap();
		assert_eq!(text_of(&result), "src/a.ts");
		let _ = std::fs::remove_dir_all(&dir);
	}

	#[tokio::test]
	async fn finds_by_name_at_any_depth() {
		let dir = setup("name");
		let tool = FindTool::new(dir.to_string_lossy().into_owned());
		let result = tool
			.execute(
				"1",
				json!({ "pattern": "*.ts" }),
				ToolContext::new(dir.to_string_lossy().into_owned()),
				None,
			)
			.await
			.unwrap();
		let text = text_of(&result);
		let mut lines: Vec<&str> = text.lines().collect();
		lines.sort();
		assert_eq!(lines, vec!["src/a.ts", "top.ts"]);
		let _ = std::fs::remove_dir_all(&dir);
	}

	#[test]
	fn relativizes_results() {
		assert_eq!(relativize_find_result_path("/root/src/a.ts", "/root"), "src/a.ts");
	}
}
