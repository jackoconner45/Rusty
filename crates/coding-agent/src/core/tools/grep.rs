//! Port of `packages/coding-agent/src/core/tools/grep.ts`.
//!
//! The reference shells out to `rg --json`. The port searches with the `regex`
//! crate through the `ignore` walker, reproducing the output format
//! (`path:line: text`, `path-line- context`), gitignore handling and notices.

use ignore::WalkBuilder;
use regex::Regex;
use serde_json::{Value, json};

use crate::core::tools::find::{compile_glob, matches_glob};
use crate::core::tools::ls::truncation_json;
use crate::core::tools::path_utils::{PathLookup, find_existing, local_entry, lookup_failure, read_candidates};
use crate::core::tools::tool::{AgentTool, ToolContext, ToolError, ToolFuture, ToolResult, ToolUpdateCallback};
use crate::core::tools::truncate::{
	DEFAULT_MAX_BYTES, GREP_MAX_LINE_LENGTH, TruncationOptions, format_size, truncate_head, truncate_line,
};

pub const GREP_TOOL_SNIPPET: &str = "Search file contents for patterns (respects .gitignore)";
pub const GREP_DEFAULT_LIMIT: usize = 100;

pub fn grep_parameters() -> Value {
	json!({
		"type": "object",
		"properties": {
			"pattern": { "type": "string", "description": "Search pattern (regex or literal string)" },
			"path": { "type": "string", "description": "Directory or file to search (default: current directory)" },
			"glob": { "type": "string", "description": "Filter files by glob pattern relative to path, e.g. 'src/**/*.ts'. Without '/', e.g. '*.ts', it matches file names at any depth" },
			"ignoreCase": { "type": "boolean", "description": "Case-insensitive search (default: false)" },
			"literal": { "type": "boolean", "description": "Treat pattern as literal string instead of regex (default: false)" },
			"context": { "type": "number", "description": "Number of lines to show before and after each match (default: 0)" },
			"limit": { "type": "number", "description": "Maximum number of matches to return (default: 100)" }
		},
		"required": ["pattern"]
	})
}

pub fn grep_description() -> String {
	format!(
		"Search file contents for a pattern. Returns matching lines with file paths and line numbers. Respects .gitignore. Output is truncated to {} matches or {}KB (whichever is hit first). Long lines are truncated to {} chars.",
		GREP_DEFAULT_LIMIT,
		DEFAULT_MAX_BYTES / 1024,
		GREP_MAX_LINE_LENGTH
	)
}

pub fn build_regex(pattern: &str, ignore_case: bool, literal: bool) -> Result<Regex, ToolError> {
	let body = if literal {
		regex::escape(pattern)
	} else {
		pattern.to_string()
	};
	let full = if ignore_case { format!("(?i){body}") } else { body };
	Regex::new(&full).map_err(|error| ToolError::Message(error.to_string()))
}

struct GrepLine {
	file: String,
	line: usize,
	text: String,
	is_match: bool,
}

pub struct GrepTool {
	pub cwd: String,
	description: String,
}

impl GrepTool {
	pub fn new(cwd: impl Into<String>) -> Self {
		Self {
			cwd: cwd.into(),
			description: grep_description(),
		}
	}
}

impl AgentTool for GrepTool {
	fn name(&self) -> &str {
		"grep"
	}

	fn label(&self) -> &str {
		"grep"
	}

	fn description(&self) -> &str {
		&self.description
	}

	fn parameters(&self) -> Value {
		grep_parameters()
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
			let glob = params.get("glob").and_then(Value::as_str).map(str::to_string);
			let ignore_case = params.get("ignoreCase").and_then(Value::as_bool).unwrap_or(false);
			let literal = params.get("literal").and_then(Value::as_bool).unwrap_or(false);
			let context = params
				.get("context")
				.and_then(Value::as_f64)
				.filter(|v| *v > 0.0)
				.unwrap_or(0.0);
			let context = context.floor() as usize;
			let limit = params
				.get("limit")
				.and_then(Value::as_f64)
				.map(|value| value.floor() as i64);
			let effective_limit = limit.map(|value| value.max(1) as usize).unwrap_or(GREP_DEFAULT_LIMIT);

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
			let is_directory = std::fs::metadata(&search_path)
				.map(|metadata| metadata.is_dir())
				.map_err(|_| ToolError::Message(format!("Path not found: {search_path}")))?;
			ctx.throw_if_aborted()?;

			let regex = build_regex(pattern, ignore_case, literal)?;
			let glob_matcher = match &glob {
				Some(glob) => Some(compile_glob(glob.trim_start_matches("./"))?),
				None => None,
			};

			let root = search_path.clone();
			let signal = ctx.signal.clone();
			let regex_clone = regex.clone();
			let lines = tokio::task::spawn_blocking(move || -> Result<(Vec<GrepLine>, bool, bool), String> {
				let mut files: Vec<std::path::PathBuf> = Vec::new();
				if is_directory {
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
						if !entry.file_type().map(|t| t.is_file()).unwrap_or(false) {
							continue;
						}
						let path = entry.path().to_path_buf();
						if let Some((matcher, is_path_pattern)) = &glob_matcher {
							let relative =
								crate::core::tools::find::relativize_find_result_path(&path.to_string_lossy(), &root);
							let name = entry.file_name().to_string_lossy().into_owned();
							if !matches_glob(matcher, *is_path_pattern, relative.trim_end_matches('/'), &name) {
								continue;
							}
						}
						files.push(path);
					}
				} else {
					files.push(std::path::PathBuf::from(&root));
				}

				let mut output: Vec<GrepLine> = Vec::new();
				let mut match_count = 0usize;
				let mut match_limit_reached = false;
				let mut lines_truncated = false;

				for file in files {
					if signal.as_ref().map(|token| token.is_cancelled()).unwrap_or(false) {
						return Err("Operation aborted".to_string());
					}
					let bytes = match std::fs::read(&file) {
						Ok(bytes) => bytes,
						Err(_) => continue,
					};
					if bytes.iter().take(8000).any(|byte| *byte == 0) {
						continue;
					}
					let content = String::from_utf8_lossy(&bytes);
					let file_lines: Vec<&str> = content.split('\n').collect();
					let display = if is_directory {
						let relative =
							crate::core::tools::find::relativize_find_result_path(&file.to_string_lossy(), &root);
						if !relative.is_empty() && !relative.starts_with("..") {
							relative
						} else {
							file.file_name()
								.map(|n| n.to_string_lossy().into_owned())
								.unwrap_or_default()
						}
					} else {
						file.file_name()
							.map(|n| n.to_string_lossy().into_owned())
							.unwrap_or_default()
					};

					let mut emitted_until: usize = 0;
					for (index, line) in file_lines.iter().enumerate() {
						let line_number = index + 1;
						let matched = regex_clone.is_match(line);
						if !matched {
							continue;
						}
						if match_count >= effective_limit {
							match_limit_reached = true;
							break;
						}
						match_count += 1;
						let start = index.saturating_sub(context).max(emitted_until);
						for (context_index, context_line) in file_lines.iter().enumerate().take(index).skip(start) {
							let text = context_line.trim_end_matches('\r');
							let (text, truncated) = truncate_line(text, None);
							lines_truncated |= truncated;
							output.push(GrepLine {
								file: display.clone(),
								line: context_index + 1,
								text,
								is_match: false,
							});
						}
						let text = line.trim_end_matches('\r');
						let (text, truncated) = truncate_line(text, None);
						lines_truncated |= truncated;
						output.push(GrepLine {
							file: display.clone(),
							line: line_number,
							text,
							is_match: true,
						});
						let end = (index + context + 1).min(file_lines.len());
						for (context_index, context_line) in file_lines.iter().enumerate().take(end).skip(index + 1) {
							let text = context_line.trim_end_matches('\r');
							let (text, truncated) = truncate_line(text, None);
							lines_truncated |= truncated;
							output.push(GrepLine {
								file: display.clone(),
								line: context_index + 1,
								text,
								is_match: false,
							});
						}
						emitted_until = end;
						if match_limit_reached {
							break;
						}
					}
					if match_limit_reached {
						break;
					}
				}
				if match_count == 0 {
					return Ok((Vec::new(), false, false));
				}
				Ok((output, match_limit_reached, lines_truncated))
			})
			.await
			.map_err(|error| ToolError::message(error.to_string()))?
			.map_err(ToolError::Message)?;

			let (output_lines, match_limit_reached, lines_truncated) = lines;
			if output_lines.is_empty() {
				return Ok(ToolResult::text("No matches found"));
			}

			let rendered: Vec<String> = output_lines
				.iter()
				.map(|line| {
					let separator = if line.is_match { ':' } else { '-' };
					format!("{}{separator}{}{separator} {}", line.file, line.line, line.text)
				})
				.collect();
			let raw_output = rendered.join("\n");
			let mut truncation = truncate_head(
				&raw_output,
				TruncationOptions {
					max_lines: Some(usize::MAX),
					max_bytes: None,
				},
			);
			truncation.total_lines = rendered.len();
			truncation.total_bytes = raw_output.len();

			let mut output = truncation.content.clone();
			let mut notices: Vec<String> = Vec::new();
			let mut details = serde_json::Map::new();
			if match_limit_reached {
				notices.push(format!(
					"{} matches limit reached. Use limit={} for more, or refine pattern",
					effective_limit,
					effective_limit * 2
				));
				details.insert("matchLimitReached".into(), json!(effective_limit));
			}
			if truncation.truncated {
				notices.push(format!("{} limit reached", format_size(DEFAULT_MAX_BYTES)));
				details.insert("truncation".into(), truncation_json(&truncation));
			}
			if lines_truncated {
				notices.push(format!(
					"Some lines truncated to {} chars. Use read tool to see full lines",
					GREP_MAX_LINE_LENGTH
				));
				details.insert("linesTruncated".into(), json!(true));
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
		let dir = std::env::temp_dir().join(format!("rusty-grep-{name}-{}", std::process::id()));
		let _ = std::fs::remove_dir_all(&dir);
		std::fs::create_dir_all(dir.join("src")).unwrap();
		std::fs::write(dir.join("src/a.ts"), "alpha\nbeta\ngamma\n").unwrap();
		std::fs::write(dir.join("src/b.rs"), "fn beta() {}\n").unwrap();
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
	async fn finds_matches_with_paths_and_lines() {
		let dir = setup("basic");
		let tool = GrepTool::new(dir.to_string_lossy().into_owned());
		let result = tool
			.execute(
				"1",
				json!({ "pattern": "beta" }),
				ToolContext::new(dir.to_string_lossy().into_owned()),
				None,
			)
			.await
			.unwrap();
		let text = text_of(&result);
		let mut lines: Vec<&str> = text.lines().collect();
		lines.sort();
		assert_eq!(lines, vec!["src/a.ts:2: beta", "src/b.rs:1: fn beta() {}"]);
		let _ = std::fs::remove_dir_all(&dir);
	}

	#[tokio::test]
	async fn supports_literal_and_ignore_case() {
		let dir = setup("literal");
		let tool = GrepTool::new(dir.to_string_lossy().into_owned());
		let result = tool
			.execute(
				"1",
				json!({ "pattern": "ALPHA", "literal": true, "ignoreCase": true }),
				ToolContext::new(dir.to_string_lossy().into_owned()),
				None,
			)
			.await
			.unwrap();
		assert_eq!(text_of(&result), "src/a.ts:1: alpha");
		let _ = std::fs::remove_dir_all(&dir);
	}

	#[tokio::test]
	async fn reports_no_matches() {
		let dir = setup("none");
		let tool = GrepTool::new(dir.to_string_lossy().into_owned());
		let result = tool
			.execute(
				"1",
				json!({ "pattern": "zzz" }),
				ToolContext::new(dir.to_string_lossy().into_owned()),
				None,
			)
			.await
			.unwrap();
		assert_eq!(text_of(&result), "No matches found");
		let _ = std::fs::remove_dir_all(&dir);
	}
}
