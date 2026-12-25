//! Port of `packages/coding-agent/src/utils/image-process.ts`.

use base64::Engine as _;
use base64::engine::general_purpose::STANDARD;

use crate::utils::clipboard_image::base_mime_type;
use crate::utils::image_convert::convert_image_bytes_to_png;
use crate::utils::image_resize::{ImageResizeOptions, format_dimension_note, resize_image};

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ProcessImageOptions {
	/// Whether to resize images to inline provider limits. Default: true
	pub auto_resize_images: Option<bool>,
	/// Optional resize overrides. Uses resize_image defaults when omitted.
	pub resize_options: Option<ImageResizeOptions>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ProcessImageResult {
	Ok {
		data: String,
		mime_type: String,
		hints: Vec<String>,
	},
	Err {
		message: String,
	},
}

struct NormalizedImage {
	bytes: Vec<u8>,
	mime_type: String,
	converted_from: Option<String>,
}

fn normalize_supported_image_mime_type(mime_type: &str) -> Option<&'static str> {
	match base_mime_type(mime_type).as_str() {
		"image/png" => Some("image/png"),
		"image/jpeg" | "image/jpg" => Some("image/jpeg"),
		"image/gif" => Some("image/gif"),
		"image/webp" => Some("image/webp"),
		_ => None,
	}
}

async fn normalize_image(bytes: Vec<u8>, mime_type: &str) -> Option<NormalizedImage> {
	if let Some(normalized_mime_type) = normalize_supported_image_mime_type(mime_type) {
		return Some(NormalizedImage {
			bytes,
			mime_type: normalized_mime_type.to_string(),
			converted_from: None,
		});
	}

	let png_bytes = convert_image_bytes_to_png(&bytes).await?;
	Some(NormalizedImage {
		bytes: png_bytes,
		mime_type: String::from("image/png"),
		converted_from: Some(base_mime_type(mime_type)),
	})
}

fn conversion_hint(from: Option<&str>, to: &str) -> Option<String> {
	let from = from.filter(|from| !from.is_empty())?;
	if from == to {
		return None;
	}
	Some(format!("[Image converted from {from} to {to}.]"))
}

pub async fn process_image(bytes: &[u8], mime_type: &str, options: Option<&ProcessImageOptions>) -> ProcessImageResult {
	let auto_resize_images = options.and_then(|options| options.auto_resize_images).unwrap_or(true);
	let Some(normalized) = normalize_image(bytes.to_vec(), mime_type).await else {
		return ProcessImageResult::Err {
			message: String::from("[Image omitted: could not be converted to a supported inline image format.]"),
		};
	};

	if auto_resize_images {
		let resized = resize_image(
			&normalized.bytes,
			&normalized.mime_type,
			options.and_then(|options| options.resize_options.as_ref()),
		)
		.await;
		let Some(resized) = resized else {
			return ProcessImageResult::Err {
				message: String::from("[Image omitted: could not be resized below the inline image size limit.]"),
			};
		};

		let mut hints = Vec::new();
		if let Some(converted_hint) = conversion_hint(normalized.converted_from.as_deref(), &resized.mime_type) {
			hints.push(converted_hint);
		}
		if let Some(dimension_note) = format_dimension_note(&resized) {
			hints.push(dimension_note);
		}

		return ProcessImageResult::Ok {
			data: resized.data,
			mime_type: resized.mime_type,
			hints,
		};
	}

	let mut hints = Vec::new();
	if let Some(converted_hint) = conversion_hint(normalized.converted_from.as_deref(), &normalized.mime_type) {
		hints.push(converted_hint);
	}

	ProcessImageResult::Ok {
		data: STANDARD.encode(&normalized.bytes),
		mime_type: normalized.mime_type,
		hints,
	}
}

#[cfg(test)]
mod tests {
	use super::*;
	use crate::utils::mime::detect_supported_image_mime_type;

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

	fn expect_png_magic(base64_data: &str) {
		let buffer = STANDARD.decode(base64_data).unwrap();
		assert_eq!(&buffer[..4], &[0x89, 0x50, 0x4e, 0x47]);
	}

	#[test]
	fn detects_complete_gif_signatures_and_bmp() {
		assert_eq!(detect_supported_image_mime_type(b"GIF87a"), Some("image/gif"));
		assert_eq!(detect_supported_image_mime_type(b"GIF89a"), Some("image/gif"));
		assert_eq!(
			detect_supported_image_mime_type(&create_tiny_bmp_1x1_red_24bpp()),
			Some("image/bmp")
		);
	}

	#[tokio::test]
	async fn converts_bmp_when_auto_resize_is_disabled() {
		let bmp = create_tiny_bmp_1x1_red_24bpp();
		let result = process_image(
			&bmp,
			"image/bmp",
			Some(&ProcessImageOptions {
				auto_resize_images: Some(false),
				resize_options: None,
			}),
		)
		.await;

		let ProcessImageResult::Ok { data, mime_type, hints } = result else {
			panic!("expected ok");
		};
		assert_eq!(mime_type, "image/png");
		assert!(hints.contains(&"[Image converted from image/bmp to image/png.]".to_string()));
		expect_png_magic(&data);
	}

	#[tokio::test]
	async fn converts_bmp_before_auto_resizing() {
		let bmp = create_tiny_bmp_1x1_red_24bpp();
		let result = process_image(&bmp, "image/bmp", None).await;

		let ProcessImageResult::Ok { data, mime_type, hints } = result else {
			panic!("expected ok");
		};
		assert_eq!(mime_type, "image/png");
		assert!(hints.contains(&"[Image converted from image/bmp to image/png.]".to_string()));
		expect_png_magic(&data);
	}

	#[tokio::test]
	async fn undecodable_unsupported_image_is_omitted() {
		let result = process_image(b"not an image", "image/tiff", None).await;
		assert_eq!(
			result,
			ProcessImageResult::Err {
				message: String::from("[Image omitted: could not be converted to a supported inline image format.]")
			}
		);
	}
}
