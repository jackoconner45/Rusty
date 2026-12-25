//! Port of `packages/coding-agent/src/cli/file-processor.ts`.

use std::fs;
use std::path::Path;

use rusty_ai::types::ImageContent;

use crate::core::tools::path_utils::resolve_read_path;
use crate::utils::image_process::{ProcessImageOptions, ProcessImageResult, process_image};
use crate::utils::mime::detect_supported_image_mime_type_from_file;
use crate::utils::paths::{PathInputOptions, resolve_path};
use crate::utils::text::strip_bom;

#[derive(Debug, Clone, Default, PartialEq)]
pub struct ProcessedFiles {
	pub text: String,
	pub images: Vec<ImageContent>,
}

#[derive(Debug, Clone, Default)]
pub struct ProcessFileOptions {
	/// Whether to auto-resize images. Default: true.
	pub auto_resize_images: Option<bool>,
}

/// Process `@file` arguments into text content and image attachments.
pub async fn process_file_arguments(
	file_args: &[String],
	options: Option<&ProcessFileOptions>,
) -> Result<ProcessedFiles, String> {
	let auto_resize_images = options.and_then(|options| options.auto_resize_images).unwrap_or(true);
	let mut text = String::new();
	let mut images = Vec::new();
	let cwd = std::env::current_dir()
		.map(|dir| dir.to_string_lossy().into_owned())
		.unwrap_or_else(|_| ".".to_string());

	for file_arg in file_args {
		let resolved_path = resolve_read_path(file_arg, &cwd);
		let absolute_path = resolve_path(&resolved_path, &cwd, &PathInputOptions::default());
		let metadata = fs::metadata(&absolute_path).map_err(|_| format!("File not found: {absolute_path}"))?;
		if metadata.len() == 0 {
			continue;
		}
		let mime_type = detect_supported_image_mime_type_from_file(&absolute_path)
			.ok()
			.flatten();
		if let Some(mime_type) = mime_type {
			let bytes = fs::read(&absolute_path).map_err(|error| error.to_string())?;
			let processed = process_image(
				&bytes,
				mime_type,
				Some(&ProcessImageOptions {
					auto_resize_images: Some(auto_resize_images),
					resize_options: None,
				}),
			)
			.await;
			match processed {
				ProcessImageResult::Ok { data, mime_type, hints } => {
					images.push(ImageContent { data, mime_type });
					let hints_text = hints.join("\n");
					text.push_str(&format!("<file name=\"{absolute_path}\">{hints_text}</file>\n"));
				}
				ProcessImageResult::Err { message } => {
					text.push_str(&format!("<file name=\"{absolute_path}\">{message}</file>\n"));
				}
			}
		} else {
			let content = fs::read_to_string(Path::new(&absolute_path))
				.map_err(|error| format!("Could not read file {absolute_path}: {error}"))?;
			let content = strip_bom(&content);
			text.push_str(&format!("<file name=\"{absolute_path}\">\n{content}\n</file>\n"));
		}
	}
	Ok(ProcessedFiles { text, images })
}

#[cfg(test)]
mod tests {
	use super::*;
	use std::time::{SystemTime, UNIX_EPOCH};

	fn temp_dir(name: &str) -> std::path::PathBuf {
		let nanos = SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_nanos();
		let dir = std::env::temp_dir().join(format!("rusty-file-processor-{name}-{}-{nanos}", std::process::id()));
		let _ = fs::remove_dir_all(&dir);
		fs::create_dir_all(&dir).unwrap();
		dir
	}

	#[tokio::test]
	async fn reads_text_skips_empty_and_reports_missing() {
		let dir = temp_dir("text");
		let text_file = dir.join("a.txt");
		let empty = dir.join("empty.txt");
		fs::write(&text_file, "\u{feff}hello\n").unwrap();
		fs::write(&empty, "").unwrap();
		let result = process_file_arguments(
			&[
				text_file.to_string_lossy().into_owned(),
				empty.to_string_lossy().into_owned(),
			],
			None,
		)
		.await
		.unwrap();
		let path = text_file.to_string_lossy();
		assert_eq!(result.text, format!("<file name=\"{path}\">\nhello\n\n</file>\n"));
		assert!(result.images.is_empty());
		let missing = dir.join("missing.txt");
		let error = process_file_arguments(&[missing.to_string_lossy().into_owned()], None)
			.await
			.unwrap_err();
		assert_eq!(error, format!("File not found: {}", missing.to_string_lossy()));
		let _ = fs::remove_dir_all(&dir);
	}
}
