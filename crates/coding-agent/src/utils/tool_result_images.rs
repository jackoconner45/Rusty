//! Port of `packages/coding-agent/src/utils/tool-result-images.ts`.

use base64::Engine as _;
use base64::engine::general_purpose::{STANDARD, STANDARD_NO_PAD};
use rusty_ai::model_schema::ModelImageResizeOptions;
use rusty_ai::types::{ImageContent, TextContent};
use serde::{Deserialize, Serialize};

use crate::utils::image_process::{ProcessImageOptions, ProcessImageResult, process_image};
use crate::utils::image_resize::ImageResizeOptions;

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "lowercase")]
pub enum ToolResultContent {
	Text {
		text: String,
		#[serde(default, skip_serializing_if = "Option::is_none", rename = "textSignature")]
		text_signature: Option<String>,
	},
	Image {
		data: String,
		#[serde(rename = "mimeType")]
		mime_type: String,
	},
}

impl From<TextContent> for ToolResultContent {
	fn from(content: TextContent) -> Self {
		ToolResultContent::Text {
			text: content.text,
			text_signature: content.text_signature,
		}
	}
}

impl From<ImageContent> for ToolResultContent {
	fn from(content: ImageContent) -> Self {
		ToolResultContent::Image {
			data: content.data,
			mime_type: content.mime_type,
		}
	}
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct NormalizeToolResultImagesOptions {
	/// Whether oversized images are resized to inline provider limits. Default: true
	pub auto_resize_images: Option<bool>,
	/// Model-specific resize profile. Uses the conservative built-in defaults when omitted.
	pub resize_options: Option<ModelImageResizeOptions>,
}

fn to_resize_options(options: &ModelImageResizeOptions) -> ImageResizeOptions {
	ImageResizeOptions {
		max_width: options.max_width,
		max_height: options.max_height,
		max_bytes: options.max_bytes,
		jpeg_quality: options.jpeg_quality,
	}
}

fn decode_bytes(data: &str) -> Vec<u8> {
	let trimmed = data.trim();
	STANDARD
		.decode(trimmed)
		.or_else(|_| STANDARD_NO_PAD.decode(trimmed))
		.unwrap_or_default()
}

/// Normalize image blocks returned by tool results.
///
/// Returns the original array unchanged when nothing changed; in Rust the input
/// is moved through instead of relying on JS array identity.
pub async fn normalize_tool_result_images(
	content: Vec<ToolResultContent>,
	options: Option<&NormalizeToolResultImagesOptions>,
) -> Vec<ToolResultContent> {
	if !content
		.iter()
		.any(|block| matches!(block, ToolResultContent::Image { .. }))
	{
		return content;
	}

	let auto_resize_images = options.and_then(|options| options.auto_resize_images).unwrap_or(true);
	let resize_options = options
		.and_then(|options| options.resize_options.as_ref())
		.map(to_resize_options);
	let process_options = ProcessImageOptions {
		auto_resize_images: Some(auto_resize_images),
		resize_options,
	};

	let mut normalized = Vec::new();
	let mut changed = false;

	for block in &content {
		let ToolResultContent::Image { data, mime_type } = block else {
			normalized.push(block.clone());
			continue;
		};

		let processed = process_image(&decode_bytes(data), mime_type, Some(&process_options)).await;
		let ProcessImageResult::Ok {
			data: processed_data,
			mime_type: processed_mime_type,
			hints,
		} = processed
		else {
			// Unlike `read`, keep the original block. The tool already produced this image and
			// failure may just be an unavailable image backend.
			normalized.push(block.clone());
			continue;
		};

		if &processed_data == data && &processed_mime_type == mime_type && hints.is_empty() {
			normalized.push(block.clone());
			continue;
		}

		normalized.push(ToolResultContent::Image {
			data: processed_data,
			mime_type: processed_mime_type,
		});
		if !hints.is_empty() {
			normalized.push(ToolResultContent::Text {
				text: hints.join("\n"),
				text_signature: None,
			});
		}
		changed = true;
	}

	if changed { normalized } else { content }
}

#[cfg(test)]
mod tests {
	use super::*;

	const TINY_PNG_BASE64: &str =
		"iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR42mP8z8DwHwAFBQIAX8jx0gAAAABJRU5ErkJggg==";

	fn create_png(width: u32, height: u32) -> Vec<u8> {
		let raw = image::GrayImage::from_fn(width, height, |x, _y| image::Luma([(x % 256) as u8]));
		let mut out = Vec::new();
		image::DynamicImage::ImageLuma8(raw)
			.write_to(&mut std::io::Cursor::new(&mut out), image::ImageFormat::Png)
			.unwrap();
		out
	}

	fn read_png_dimensions(base64_data: &str) -> (u32, u32) {
		let buffer = STANDARD.decode(base64_data).unwrap();
		(
			u32::from_be_bytes(buffer[16..20].try_into().unwrap()),
			u32::from_be_bytes(buffer[20..24].try_into().unwrap()),
		)
	}

	fn create_tiny_bmp_1x1_red_24bpp() -> Vec<u8> {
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
		buffer[30..34].copy_from_slice(&0u32.to_le_bytes());
		buffer[34..38].copy_from_slice(&4u32.to_le_bytes());
		buffer[56] = 0xff;
		buffer
	}

	fn image_block(bytes: &[u8], mime_type: &str) -> ToolResultContent {
		ToolResultContent::Image {
			data: STANDARD.encode(bytes),
			mime_type: mime_type.to_string(),
		}
	}

	#[tokio::test]
	async fn returns_original_when_no_images_or_within_limits() {
		let content = vec![ToolResultContent::Text {
			text: "no images here".into(),
			text_signature: None,
		}];
		let result = normalize_tool_result_images(content, None).await;
		assert_eq!(
			result,
			vec![ToolResultContent::Text {
				text: "no images here".into(),
				text_signature: None,
			}]
		);

		let content = vec![
			ToolResultContent::Text {
				text: "screenshot".into(),
				text_signature: None,
			},
			ToolResultContent::Image {
				data: TINY_PNG_BASE64.into(),
				mime_type: "image/png".into(),
			},
		];
		let result = normalize_tool_result_images(content.clone(), None).await;
		assert_eq!(result, content);
	}

	#[tokio::test]
	async fn resizes_oversized_images_and_reports_original_dimensions() {
		let content = vec![image_block(&create_png(2400, 4800), "image/png")];
		let normalized = normalize_tool_result_images(content.clone(), None).await;
		assert_ne!(normalized, content);
		assert_eq!(normalized.len(), 2);
		let ToolResultContent::Image { data, mime_type } = &normalized[0] else {
			panic!("expected image");
		};
		assert_eq!(mime_type, "image/png");
		let (width, height) = read_png_dimensions(data);
		assert!(width <= 2000 && height <= 2000);
		let ToolResultContent::Text { text, .. } = &normalized[1] else {
			panic!("expected text note");
		};
		assert!(text.contains("original 2400x4800"));
	}

	#[tokio::test]
	async fn leaves_oversized_images_alone_when_auto_resize_is_disabled() {
		let content = vec![image_block(&create_png(2400, 4800), "image/png")];
		let result = normalize_tool_result_images(
			content.clone(),
			Some(&NormalizeToolResultImagesOptions {
				auto_resize_images: Some(false),
				resize_options: None,
			}),
		)
		.await;
		assert_eq!(result, content);
	}

	#[tokio::test]
	async fn converts_unsupported_formats_when_auto_resize_is_disabled() {
		let content = vec![image_block(&create_tiny_bmp_1x1_red_24bpp(), "image/bmp")];
		let normalized = normalize_tool_result_images(
			content.clone(),
			Some(&NormalizeToolResultImagesOptions {
				auto_resize_images: Some(false),
				resize_options: None,
			}),
		)
		.await;
		assert_ne!(normalized, content);
		assert!(matches!(
			&normalized[0],
			ToolResultContent::Image { mime_type, .. } if mime_type == "image/png"
		));
		assert!(matches!(
			&normalized[1],
			ToolResultContent::Text { text, .. } if text == "[Image converted from image/bmp to image/png.]"
		));
	}

	#[tokio::test]
	async fn keeps_undecodable_images_instead_of_dropping_tool_output() {
		let content = vec![ToolResultContent::Image {
			data: "bm90LWFuLWltYWdl".into(),
			mime_type: "image/png".into(),
		}];
		let result = normalize_tool_result_images(content.clone(), None).await;
		assert_eq!(result, content);
	}

	#[tokio::test]
	async fn preserves_surrounding_text_blocks_and_order() {
		let content = vec![
			ToolResultContent::Text {
				text: "before".into(),
				text_signature: None,
			},
			image_block(&create_png(2400, 100), "image/png"),
			ToolResultContent::Text {
				text: "after".into(),
				text_signature: None,
			},
		];
		let normalized = normalize_tool_result_images(content, None).await;
		assert_eq!(
			normalized
				.iter()
				.map(|block| match block {
					ToolResultContent::Text { .. } => "text",
					ToolResultContent::Image { .. } => "image",
				})
				.collect::<Vec<_>>(),
			vec!["text", "image", "text", "text"]
		);
		assert_eq!(
			normalized[0],
			ToolResultContent::Text {
				text: "before".into(),
				text_signature: None
			}
		);
		assert_eq!(
			normalized[3],
			ToolResultContent::Text {
				text: "after".into(),
				text_signature: None
			}
		);
	}

	#[test]
	fn tool_result_content_serializes_with_type_tag() {
		let text: ToolResultContent = TextContent {
			text: "hi".into(),
			text_signature: None,
		}
		.into();
		assert_eq!(
			serde_json::to_value(&text).unwrap(),
			serde_json::json!({"type": "text", "text": "hi"})
		);
		let image: ToolResultContent = ImageContent {
			data: "abc".into(),
			mime_type: "image/png".into(),
		}
		.into();
		assert_eq!(
			serde_json::to_value(&image).unwrap(),
			serde_json::json!({"type": "image", "data": "abc", "mimeType": "image/png"})
		);
	}
}
