//! Port of `packages/coding-agent/src/core/tools/read.ts`.

use rusty_ai::model_schema::ModelInputModality;
use rusty_ai::types::{ContentBlock, ImageContent};
use serde_json::{Value, json};

use crate::core::tools::ReadToolOptions;
use crate::core::tools::path_utils::{PathLookup, find_existing, local_entry, lookup_failure, read_candidates};
use crate::core::tools::tool::{AgentTool, ToolContext, ToolError, ToolFuture, ToolResult, ToolUpdateCallback};
use crate::core::tools::truncate::{
	DEFAULT_MAX_BYTES, DEFAULT_MAX_LINES, TruncationOptions, TruncationResult, format_size, truncate_head,
};
use crate::utils::image_process::{ProcessImageOptions, ProcessImageResult, process_image};
use crate::utils::image_resize::ImageResizeOptions;
use crate::utils::mime::detect_supported_image_mime_type;

pub const READ_TOOL_SNIPPET: &str = "Read file contents";
pub const READ_TOOL_GUIDELINES: &[&str] = &["Use read to examine files instead of cat or sed."];

pub fn read_parameters() -> Value {
	json!({
		"type": "object",
		"properties": {
			"path": { "type": "string", "description": "Path to the file to read (relative or absolute)" },
			"offset": { "type": "number", "description": "Line number to start reading from (1-indexed)" },
			"limit": { "type": "number", "description": "Maximum number of lines to read" }
		},
		"required": ["path"]
	})
}

pub fn read_description() -> String {
	format!(
		"Read the contents of a file. Supports text files and images (jpg, png, gif, webp, bmp). Images are sent as attachments. For text files, output is truncated to {} lines or {}KB (whichever is hit first). Use offset/limit for large files. When you need the full file, continue with offset until complete.",
		DEFAULT_MAX_LINES,
		DEFAULT_MAX_BYTES / 1024
	)
}

pub fn read_output_schema() -> Value {
	json!({
		"anyOf": [
			{ "type": "string" },
			{
				"type": "object",
				"required": ["type", "data", "mimeType", "note"],
				"properties": {
					"type": { "type": "string", "const": "image" },
					"data": { "type": "string" },
					"mimeType": { "type": "string" },
					"note": { "type": "string" }
				}
			}
		]
	})
}

struct SelectedLines {
	total_file_lines: usize,
	truncation: TruncationResult,
	first_line_bytes: usize,
}

fn select_lines_from_buffer(buffer: &[u8], start_line: usize, limit: Option<f64>) -> SelectedLines {
	let text = String::from_utf8_lossy(buffer);
	let all_lines: Vec<&str> = text.split('\n').collect();
	let end_line = limit.map(|limit| ((start_line as f64 + limit) as usize).min(all_lines.len()));
	let selected = all_lines
		.get(start_line..end_line.unwrap_or(all_lines.len()))
		.unwrap_or(&[]);
	let truncation = truncate_head(
		&selected.join("\n"),
		TruncationOptions {
			max_lines: None,
			max_bytes: None,
		},
	);
	let first_line_bytes = if truncation.first_line_exceeds_limit {
		all_lines.get(start_line).map(|line| line.len()).unwrap_or(0)
	} else {
		0
	};
	SelectedLines {
		total_file_lines: all_lines.len(),
		truncation,
		first_line_bytes,
	}
}

pub struct ReadTool {
	pub cwd: String,
	description: String,
	auto_resize_images: bool,
	resize_options: Option<ImageResizeOptions>,
}

fn convert_resize_options(options: &rusty_ai::model_schema::ModelImageResizeOptions) -> ImageResizeOptions {
	ImageResizeOptions {
		max_width: options.max_width,
		max_height: options.max_height,
		max_bytes: options.max_bytes,
		jpeg_quality: options.jpeg_quality,
	}
}

impl ReadTool {
	pub fn new(cwd: impl Into<String>) -> Self {
		Self::with_options(cwd, None)
	}

	pub fn with_options(cwd: impl Into<String>, options: Option<&ReadToolOptions>) -> Self {
		Self {
			cwd: cwd.into(),
			description: read_description(),
			auto_resize_images: options.and_then(|options| options.auto_resize_images).unwrap_or(true),
			resize_options: options
				.and_then(|options| options.resize_options.as_ref())
				.map(convert_resize_options),
		}
	}

	fn resize_options_for(&self, model: Option<&rusty_ai::types::Model>) -> Option<ImageResizeOptions> {
		if let Some(model) = model
			&& let Some(limits) = &model.input_limits
			&& let Some(images) = &limits.images
			&& let Some(resize) = &images.resize
		{
			return Some(convert_resize_options(resize));
		}
		self.resize_options.clone()
	}
}

impl AgentTool for ReadTool {
	fn name(&self) -> &str {
		"read"
	}

	fn label(&self) -> &str {
		"read"
	}

	fn description(&self) -> &str {
		&self.description
	}

	fn parameters(&self) -> Value {
		read_parameters()
	}

	fn output_schema(&self) -> Option<Value> {
		Some(read_output_schema())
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
			let path = params
				.get("path")
				.and_then(Value::as_str)
				.ok_or_else(|| ToolError::message("path is required"))?;
			let offset = params.get("offset").and_then(Value::as_f64);
			let limit = params.get("limit").and_then(Value::as_f64);

			let candidates = read_candidates(path, &cwd);
			let lookup = find_existing(&candidates, local_entry, ctx.signal.as_ref())?;
			let candidate = match &lookup {
				PathLookup::Unchecked { candidate }
				| PathLookup::Found { candidate, .. }
				| PathLookup::Missing { candidate, .. }
				| PathLookup::Failed { candidate, .. } => candidate.clone(),
			};
			match &lookup {
				PathLookup::Failed { error, .. } => return Err(lookup_failure(&candidate, error)),
				PathLookup::Missing { .. } => {
					return Err(ToolError::Message(format!(
						"ENOENT: no such file or directory, open '{}'",
						candidate.absolute_path
					)));
				}
				_ => {}
			}
			if matches!(lookup, PathLookup::Unchecked { .. })
				&& !std::path::Path::new(&candidate.absolute_path).exists()
			{
				return Err(ToolError::Message(format!(
					"ENOENT: no such file or directory, open '{}'",
					candidate.absolute_path
				)));
			}

			let buffer = tokio::fs::read(&candidate.absolute_path)
				.await
				.map_err(|error| ToolError::Message(format!("{}: {}", error.kind(), error)))?;
			ctx.throw_if_aborted()?;

			if let Some(mime_type) = detect_supported_image_mime_type(&buffer) {
				let processed = process_image(
					&buffer,
					mime_type,
					Some(&ProcessImageOptions {
						auto_resize_images: Some(self.auto_resize_images),
						resize_options: self.resize_options_for(ctx.model.as_ref()),
					}),
				)
				.await;
				let shown = &candidate.spelling;
				match processed {
					ProcessImageResult::Err { message } => {
						let text_note = format!("Read image file {shown} [{mime_type}]\n{message}");
						let mut result = ToolResult::text(text_note.clone());
						result.structured_content = Some(Value::String(text_note));
						return Ok(result);
					}
					ProcessImageResult::Ok { data, mime_type, hints } => {
						let mut text_note = format!("Read image file {shown} [{mime_type}]");
						if !hints.is_empty() {
							text_note.push('\n');
							text_note.push_str(&hints.join("\n"));
						}
						let details = match &ctx.model {
							Some(model) if !model.input.contains(&ModelInputModality::Image) => {
								json!({ "imageUnsupportedByModel": model.id })
							}
							_ => Value::Null,
						};
						let result = ToolResult {
							content: vec![
								ContentBlock::text(&text_note),
								ContentBlock::Image(ImageContent {
									data: data.clone(),
									mime_type: mime_type.clone(),
								}),
							],
							details,
							structured_content: Some(json!({
								"type": "image",
								"data": data,
								"mimeType": mime_type,
								"note": text_note
							})),
							..ToolResult::default()
						};
						return Ok(result);
					}
				}
			}

			let start_line = offset
				.map(|value| (value.max(0.0) as usize).saturating_sub(1))
				.unwrap_or(0);
			let start_line_display = start_line + 1;
			let selected = select_lines_from_buffer(&buffer, start_line, limit);
			ctx.throw_if_aborted()?;

			if start_line >= selected.total_file_lines {
				return Err(ToolError::Message(format!(
					"Offset {} is beyond end of file ({} lines total)",
					offset.map(format_js_number).unwrap_or_default(),
					selected.total_file_lines
				)));
			}

			let truncation = selected.truncation;
			let total_file_lines = selected.total_file_lines;
			let user_limited_lines = limit.map(|limit| {
				let end = ((start_line as f64 + limit) as usize).min(total_file_lines);
				end.saturating_sub(start_line)
			});

			let mut details: Option<Value> = None;
			let output_text = if truncation.first_line_exceeds_limit {
				let first_line_size = format_size(selected.first_line_bytes);
				details = Some(json!({ "truncation": truncation_json(&truncation) }));
				format!(
					"[Line {} is {}, exceeds {} limit. Use bash: sed -n '{}p' {} | head -c {}]",
					start_line_display,
					first_line_size,
					format_size(DEFAULT_MAX_BYTES),
					start_line_display,
					candidate.spelling,
					DEFAULT_MAX_BYTES
				)
			} else if truncation.truncated {
				let end_line_display = start_line_display + truncation.output_lines.saturating_sub(1);
				let next_offset = end_line_display + 1;
				let mut text = truncation.content.clone();
				if truncation.truncated_by == Some(crate::core::tools::truncate::TruncatedBy::Lines) {
					text.push_str(&format!(
						"\n\n[Showing lines {}-{} of {}. Use offset={} to continue.]",
						start_line_display, end_line_display, total_file_lines, next_offset
					));
				} else {
					text.push_str(&format!(
						"\n\n[Showing lines {}-{} of {} ({} limit). Use offset={} to continue.]",
						start_line_display,
						end_line_display,
						total_file_lines,
						format_size(DEFAULT_MAX_BYTES),
						next_offset
					));
				}
				details = Some(json!({ "truncation": truncation_json(&truncation) }));
				text
			} else if let Some(user_limited) = user_limited_lines {
				if start_line + user_limited < total_file_lines {
					let remaining = total_file_lines - (start_line + user_limited);
					let next_offset = start_line + user_limited + 1;
					format!(
						"{}\n\n[{} more lines in file. Use offset={} to continue.]",
						truncation.content, remaining, next_offset
					)
				} else {
					truncation.content.clone()
				}
			} else {
				truncation.content.clone()
			};

			let mut result = ToolResult::text(output_text.clone());
			result.structured_content = Some(Value::String(output_text));
			if let Some(details) = details {
				result.details = details;
			}
			Ok(result)
		})
	}
}

fn truncation_json(result: &TruncationResult) -> Value {
	crate::core::tools::ls::truncation_json(result)
}

fn format_js_number(value: f64) -> String {
	if value.fract() == 0.0 {
		format!("{}", value as i64)
	} else {
		format!("{value}")
	}
}

#[cfg(test)]
mod tests {
	use super::*;

	fn setup(name: &str, content: &str) -> std::path::PathBuf {
		let dir = std::env::temp_dir().join(format!("rusty-read-{name}-{}", std::process::id()));
		let _ = std::fs::remove_dir_all(&dir);
		std::fs::create_dir_all(&dir).unwrap();
		std::fs::write(dir.join("file.txt"), content).unwrap();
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

	fn ctx(dir: &std::path::Path) -> ToolContext {
		ToolContext::new(dir.to_string_lossy().into_owned())
	}

	#[tokio::test]
	async fn reads_whole_file() {
		let dir = setup("whole", "a\nb\nc");
		let tool = ReadTool::new(dir.to_string_lossy().into_owned());
		let result = tool
			.execute("1", json!({ "path": "file.txt" }), ctx(&dir), None)
			.await
			.unwrap();
		assert_eq!(text_of(&result), "a\nb\nc");
		let _ = std::fs::remove_dir_all(&dir);
	}

	#[tokio::test]
	async fn offset_and_limit_report_remaining() {
		let dir = setup("offset", "1\n2\n3\n4\n5");
		let tool = ReadTool::new(dir.to_string_lossy().into_owned());
		let result = tool
			.execute(
				"1",
				json!({ "path": "file.txt", "offset": 2, "limit": 2 }),
				ctx(&dir),
				None,
			)
			.await
			.unwrap();
		assert_eq!(
			text_of(&result),
			"2\n3\n\n[2 more lines in file. Use offset=4 to continue.]"
		);
		let _ = std::fs::remove_dir_all(&dir);
	}

	fn tiny_bmp() -> Vec<u8> {
		let mut buffer = vec![0u8; 58];
		buffer[0] = b'B';
		buffer[1] = b'M';
		let len = buffer.len() as u32;
		buffer[2..6].copy_from_slice(&len.to_le_bytes());
		buffer[10..14].copy_from_slice(&54u32.to_le_bytes());
		buffer[14..18].copy_from_slice(&40u32.to_le_bytes());
		buffer[18..22].copy_from_slice(&1i32.to_le_bytes());
		buffer[22..26].copy_from_slice(&1i32.to_le_bytes());
		buffer[26..28].copy_from_slice(&1u16.to_le_bytes());
		buffer[28..30].copy_from_slice(&24u16.to_le_bytes());
		buffer[56] = 0xff;
		buffer
	}

	#[tokio::test]
	async fn reads_image_with_conversion_hint_and_model_detail() {
		let dir = setup("image", "");
		std::fs::write(dir.join("image.bmp"), tiny_bmp()).unwrap();
		let tool = ReadTool::new(dir.to_string_lossy().into_owned());
		let mut context = ctx(&dir);
		context.model = Some(rusty_ai::types::Model {
			id: "text-only".into(),
			input: vec![ModelInputModality::Text],
			..Default::default()
		});
		let result = tool
			.execute("1", json!({ "path": "image.bmp" }), context, None)
			.await
			.unwrap();
		assert_eq!(result.content.len(), 2);
		assert_eq!(
			text_of(&result),
			"Read image file image.bmp [image/png]\n[Image converted from image/bmp to image/png.]"
		);
		assert!(matches!(
			result.content.get(1),
			Some(rusty_ai::types::ContentBlock::Image(_))
		));
		assert_eq!(result.details, json!({ "imageUnsupportedByModel": "text-only" }));
		let structured = result.structured_content.expect("image structured output");
		assert_eq!(structured["type"], "image");
		assert_eq!(structured["mimeType"], "image/png");
		assert_eq!(
			structured["note"],
			"Read image file image.bmp [image/png]\n[Image converted from image/bmp to image/png.]"
		);
		let _ = std::fs::remove_dir_all(&dir);
	}

	#[tokio::test]
	async fn offset_beyond_end_errors() {
		let dir = setup("beyond", "a\nb");
		let tool = ReadTool::new(dir.to_string_lossy().into_owned());
		let error = tool
			.execute("1", json!({ "path": "file.txt", "offset": 10 }), ctx(&dir), None)
			.await
			.unwrap_err();
		assert!(error.to_string().contains("beyond end of file"));
		let _ = std::fs::remove_dir_all(&dir);
	}
}
