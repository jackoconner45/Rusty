//! Port of `packages/coding-agent/src/core/tools/edit.ts`.

use serde_json::{Value, json};

use crate::core::tools::edit_diff::{
	Edit, access_error_text, apply_edits_to_normalized_content, apply_replacements_to_original, edit_diff_json,
	generate_edit_diff, normalize_to_lf,
};
use crate::core::tools::file_mutation_queue::with_file_mutation_queues;
use crate::core::tools::path_utils::{PathLookup, find_existing, local_entry, read_candidates};
use crate::core::tools::tool::{AgentTool, ToolContext, ToolError, ToolFuture, ToolResult, ToolUpdateCallback};
use crate::utils::text::split_bom;

pub const EDIT_TOOL_SNIPPET: &str =
	"Make precise file edits with exact text replacement, including multiple disjoint edits in one call";
pub const EDIT_TOOL_GUIDELINES: &[&str] = &[
	"Use edit for targeted changes. Batch changes to one file in a single call.",
	"Each edits[].oldText must exactly and uniquely match the original file. Keep matches short and non-overlapping; merge nearby changes without including large unchanged regions.",
];
pub const EDIT_TOOL_DESCRIPTION: &str = "Edit a single file using exact text replacement. Every edits[].oldText must match a unique, non-overlapping region of the original file. If two changes affect the same block or nearby lines, merge them into one edit instead of emitting overlapping edits. Do not include large unchanged regions just to connect distant changes.";

pub fn edit_parameters() -> Value {
	json!({
		"type": "object",
		"properties": {
			"path": { "type": "string", "description": "Path to the file to edit (relative or absolute)" },
			"edits": {
				"type": "array",
				"description": "One or more targeted replacements. Each edit is matched against the original file, not incrementally. Do not include overlapping or nested edits. If two changes touch the same block or nearby lines, merge them into one edit instead.",
				"items": {
					"type": "object",
					"properties": {
						"oldText": { "type": "string", "description": "Exact text for one targeted replacement. It must be unique in the original file and must not overlap with any other edits[].oldText in the same call." },
						"newText": { "type": "string", "description": "Replacement text for this targeted edit." }
					},
					"required": ["oldText", "newText"]
				}
			}
		},
		"required": ["path", "edits"]
	})
}

/// Compatibility shim for models that send `edits` as a JSON string, a single
/// edit object, or legacy top-level `oldText`/`newText`.
pub fn prepare_edit_arguments(mut args: Value) -> Value {
	let Some(object) = args.as_object_mut() else {
		return args;
	};
	if let Some(edits) = object.get("edits").cloned() {
		let replacement = if let Some(text) = edits.as_str() {
			match serde_json::from_str::<Value>(text) {
				Ok(parsed) if parsed.is_array() => Some(parsed),
				Ok(parsed) if is_single_edit_input(&parsed) => Some(Value::Array(vec![parsed])),
				_ => None,
			}
		} else if is_single_edit_input(&edits) {
			Some(Value::Array(vec![edits]))
		} else {
			None
		};
		if let Some(replacement) = replacement {
			object.insert("edits".into(), replacement);
		}
	}
	let legacy_old = object.get("oldText").and_then(Value::as_str).map(str::to_string);
	let legacy_new = object.get("newText").and_then(Value::as_str).map(str::to_string);
	if let (Some(old_text), Some(new_text)) = (legacy_old, legacy_new) {
		let mut edits = object
			.get("edits")
			.and_then(Value::as_array)
			.cloned()
			.unwrap_or_default();
		edits.push(json!({ "oldText": old_text, "newText": new_text }));
		object.remove("oldText");
		object.remove("newText");
		object.insert("edits".into(), Value::Array(edits));
	}
	args
}

fn is_single_edit_input(value: &Value) -> bool {
	value
		.as_object()
		.map(|object| {
			object.get("oldText").map(Value::is_string).unwrap_or(false)
				&& object.get("newText").map(Value::is_string).unwrap_or(false)
		})
		.unwrap_or(false)
}

fn parse_edits(params: &Value) -> Result<(String, Vec<Edit>), ToolError> {
	let path = params
		.get("path")
		.and_then(Value::as_str)
		.ok_or_else(|| ToolError::message("path is required"))?
		.to_string();
	let edits = params.get("edits").and_then(Value::as_array).ok_or_else(|| {
		ToolError::Message("Edit tool input is invalid. edits must contain at least one replacement.".into())
	})?;
	if edits.is_empty() {
		return Err(ToolError::Message(
			"Edit tool input is invalid. edits must contain at least one replacement.".into(),
		));
	}
	let mut parsed = Vec::with_capacity(edits.len());
	for edit in edits {
		let old_text = edit
			.get("oldText")
			.and_then(Value::as_str)
			.ok_or_else(|| ToolError::message("edits[].oldText must be a string"))?
			.to_string();
		let new_text = edit
			.get("newText")
			.and_then(Value::as_str)
			.ok_or_else(|| ToolError::message("edits[].newText must be a string"))?
			.to_string();
		parsed.push(Edit { old_text, new_text });
	}
	Ok((path, parsed))
}

pub struct EditTool {
	pub cwd: String,
	description: String,
}

impl EditTool {
	pub fn new(cwd: impl Into<String>) -> Self {
		Self {
			cwd: cwd.into(),
			description: EDIT_TOOL_DESCRIPTION.to_string(),
		}
	}
}

impl AgentTool for EditTool {
	fn name(&self) -> &str {
		"edit"
	}

	fn label(&self) -> &str {
		"edit"
	}

	fn description(&self) -> &str {
		&self.description
	}

	fn parameters(&self) -> Value {
		edit_parameters()
	}

	fn prepare_arguments(&self, args: Value) -> Value {
		prepare_edit_arguments(args)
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
			let (path, edits) = parse_edits(&params)?;
			let candidates = read_candidates(&path, &cwd);
			let paths: Vec<String> = candidates
				.iter()
				.map(|candidate| candidate.absolute_path.clone())
				.collect();
			let signal = ctx.signal.clone();
			with_file_mutation_queues(paths, async {
				let throw_if_aborted = || match &signal {
					Some(token) if token.is_cancelled() => Err(ToolError::Aborted),
					_ => Ok(()),
				};
				throw_if_aborted()?;

				let lookup = find_existing(&candidates, local_entry, signal.as_ref())?;
				let candidate = match &lookup {
					PathLookup::Unchecked { candidate } | PathLookup::Found { candidate, .. } => candidate.clone(),
					PathLookup::Missing { candidate, .. } => {
						return Err(ToolError::Message(format!(
							"Could not edit file: {}. Error code: ENOENT.",
							candidate.spelling
						)));
					}
					PathLookup::Failed { candidate, error } => {
						return Err(ToolError::Message(format!(
							"Could not edit file: {}. {}.",
							candidate.spelling,
							access_error_text(&ToolError::Message(error.clone()))
						)));
					}
				};
				throw_if_aborted()?;
				let shown = candidate.spelling.clone();
				let absolute_path = candidate.absolute_path.clone();

				let raw_content = tokio::fs::read(&absolute_path)
					.await
					.map(|bytes| String::from_utf8_lossy(&bytes).into_owned())
					.map_err(|error| ToolError::Message(error.to_string()))?;
				throw_if_aborted()?;

				let (bom, content) = split_bom(&raw_content);
				let normalized_content = normalize_to_lf(content);
				let applied = apply_edits_to_normalized_content(&normalized_content, &edits, &shown)?;
				let diff = generate_edit_diff(&shown, &applied.base_content, &applied.new_content, 4);
				throw_if_aborted()?;

				let final_content = format!(
					"{bom}{}",
					if content == normalized_content {
						applied.new_content.clone()
					} else {
						apply_replacements_to_original(content, &applied.replacements)
					}
				);
				tokio::fs::write(&absolute_path, final_content).await?;
				throw_if_aborted()?;

				let mut result =
					ToolResult::text(format!("Successfully replaced {} block(s) in {}.", edits.len(), shown));
				result.details = edit_diff_json(&diff);
				Ok(result)
			})
			.await
		})
	}
}

#[cfg(test)]
mod tests {
	use super::*;

	fn setup(name: &str, content: &str) -> std::path::PathBuf {
		let dir = std::env::temp_dir().join(format!("rusty-edit-{name}-{}", std::process::id()));
		let _ = std::fs::remove_dir_all(&dir);
		std::fs::create_dir_all(&dir).unwrap();
		std::fs::write(dir.join("file.txt"), content).unwrap();
		dir
	}

	fn ctx(dir: &std::path::Path) -> ToolContext {
		ToolContext::new(dir.to_string_lossy().into_owned())
	}

	#[tokio::test]
	async fn replaces_unique_text() {
		let dir = setup("unique", "alpha\nbeta\ngamma\n");
		let tool = EditTool::new(dir.to_string_lossy().into_owned());
		let result = tool
			.execute(
				"1",
				json!({ "path": "file.txt", "edits": [{ "oldText": "beta", "newText": "BETA" }] }),
				ctx(&dir),
				None,
			)
			.await
			.unwrap();
		assert!(!result.is_error);
		assert_eq!(
			std::fs::read_to_string(dir.join("file.txt")).unwrap(),
			"alpha\nBETA\ngamma\n"
		);
		assert!(
			result
				.details
				.get("patch")
				.and_then(Value::as_str)
				.unwrap()
				.contains("+BETA")
		);
		let _ = std::fs::remove_dir_all(&dir);
	}

	#[tokio::test]
	async fn rejects_duplicate_text() {
		let dir = setup("dup", "x\nx\n");
		let tool = EditTool::new(dir.to_string_lossy().into_owned());
		let error = tool
			.execute(
				"1",
				json!({ "path": "file.txt", "edits": [{ "oldText": "x", "newText": "y" }] }),
				ctx(&dir),
				None,
			)
			.await
			.unwrap_err();
		assert!(error.to_string().contains("occurrences"));
		let _ = std::fs::remove_dir_all(&dir);
	}

	#[tokio::test]
	async fn prepares_string_and_single_object_edits() {
		let prepared = prepare_edit_arguments(json!({
			"path": "f",
			"edits": { "oldText": "a", "newText": "b" }
		}));
		assert!(prepared.get("edits").unwrap().is_array());
		let prepared = prepare_edit_arguments(json!({
			"path": "f",
			"oldText": "a",
			"newText": "b"
		}));
		assert_eq!(prepared.get("edits").unwrap().as_array().unwrap().len(), 1);
	}
}
