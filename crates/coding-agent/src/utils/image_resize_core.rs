//! Port of `packages/coding-agent/src/utils/image-resize-core.ts`.

use base64::Engine as _;
use base64::engine::general_purpose::STANDARD;
use serde::{Deserialize, Serialize};

use crate::utils::exif_orientation::apply_exif_orientation;
use crate::utils::photon::{decode_rgba, encode_jpeg, encode_png, load_photon, resize};

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ImageResizeOptions {
	#[serde(default, skip_serializing_if = "Option::is_none")]
	pub max_width: Option<u64>,
	#[serde(default, skip_serializing_if = "Option::is_none")]
	pub max_height: Option<u64>,
	#[serde(default, skip_serializing_if = "Option::is_none")]
	pub max_bytes: Option<u64>,
	#[serde(default, skip_serializing_if = "Option::is_none")]
	pub jpeg_quality: Option<u64>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ResizedImage {
	pub data: String,
	pub mime_type: String,
	pub original_width: u32,
	pub original_height: u32,
	pub width: u32,
	pub height: u32,
	pub was_resized: bool,
}

/// Tag on image resize worker replies.
pub const IMAGE_RESIZE_WORKER_RESPONSE_TYPE: &str = "pi:image-resize-response";

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ResizeImageWorkerResponse {
	Result(Option<ResizedImage>),
	Error(String),
}

impl ResizeImageWorkerResponse {
	/// Encode the reply with the tagged JSON shape the reference worker posts.
	pub fn to_json(&self) -> serde_json::Value {
		match self {
			ResizeImageWorkerResponse::Result(result) => serde_json::json!({
				"type": IMAGE_RESIZE_WORKER_RESPONSE_TYPE,
				"result": result,
			}),
			ResizeImageWorkerResponse::Error(error) => serde_json::json!({
				"type": IMAGE_RESIZE_WORKER_RESPONSE_TYPE,
				"error": error,
			}),
		}
	}
}

// 4.5MB of base64 payload. Provides headroom below Anthropic's 5MB limit.
const DEFAULT_MAX_BYTES: u64 = 4_718_592;

#[derive(Clone, Copy)]
struct ResolvedOptions {
	max_width: u64,
	max_height: u64,
	max_bytes: u64,
	jpeg_quality: u64,
}

impl ResolvedOptions {
	fn from(options: Option<&ImageResizeOptions>) -> Self {
		Self {
			max_width: options.and_then(|o| o.max_width).unwrap_or(2000),
			max_height: options.and_then(|o| o.max_height).unwrap_or(2000),
			max_bytes: options.and_then(|o| o.max_bytes).unwrap_or(DEFAULT_MAX_BYTES),
			jpeg_quality: options.and_then(|o| o.jpeg_quality).unwrap_or(80),
		}
	}
}

struct EncodedCandidate {
	data: String,
	encoded_size: usize,
	mime_type: &'static str,
}

fn encode_candidate(buffer: &[u8], mime_type: &'static str) -> EncodedCandidate {
	let data = STANDARD.encode(buffer);
	EncodedCandidate {
		encoded_size: data.len(),
		data,
		mime_type,
	}
}

fn js_round_ratio(numerator: u128, denominator: u128) -> u64 {
	if denominator == 0 {
		return 0;
	}
	((numerator * 2 + denominator) / (2 * denominator)) as u64
}

fn quality_steps(jpeg_quality: u64) -> Vec<u8> {
	let mut steps = Vec::new();
	for quality in [jpeg_quality, 85, 70, 55, 40] {
		let quality = quality.clamp(1, 100) as u8;
		if !steps.contains(&quality) {
			steps.push(quality);
		}
	}
	steps
}

/// Resize an image to fit within the specified max dimensions and encoded file size.
/// Returns `None` if the image cannot be resized below `maxBytes`.
pub fn resize_image_in_process_sync(
	input_bytes: &[u8],
	mime_type: &str,
	options: Option<&ImageResizeOptions>,
) -> Option<ResizedImage> {
	let opts = ResolvedOptions::from(options);
	let input_base64_size = input_bytes.len().div_ceil(3) as u64 * 4;

	let photon = load_photon()?;
	let raw_image = decode_rgba(input_bytes).ok()?;
	let image = apply_exif_orientation(&photon, raw_image, input_bytes);
	let original_width = image.width();
	let original_height = image.height();
	let format = mime_type.split('/').nth(1).unwrap_or("png");
	let original_mime_type = if mime_type.is_empty() {
		format!("image/{format}")
	} else {
		mime_type.to_string()
	};

	// Check if already within all limits (dimensions AND encoded size).
	if original_width as u64 <= opts.max_width
		&& original_height as u64 <= opts.max_height
		&& input_base64_size < opts.max_bytes
	{
		return Some(ResizedImage {
			data: STANDARD.encode(input_bytes),
			mime_type: original_mime_type,
			original_width,
			original_height,
			width: original_width,
			height: original_height,
			was_resized: false,
		});
	}

	let mut target_width = original_width as u64;
	let mut target_height = original_height as u64;
	if target_width > opts.max_width {
		target_height = js_round_ratio(target_height as u128 * opts.max_width as u128, target_width as u128);
		target_width = opts.max_width;
	}
	if target_height > opts.max_height {
		target_width = js_round_ratio(target_width as u128 * opts.max_height as u128, target_height as u128);
		target_height = opts.max_height;
	}

	if target_width == 0 || target_height == 0 {
		return None;
	}

	let qualities = quality_steps(opts.jpeg_quality);
	let mut current_width = target_width;
	let mut current_height = target_height;

	loop {
		let resized = resize(&image, current_width as u32, current_height as u32);
		let png_bytes = encode_png(&resized).ok()?;
		let png = encode_candidate(&png_bytes, "image/png");
		let mut jpegs = Vec::with_capacity(qualities.len());
		for &quality in &qualities {
			let jpeg_bytes = encode_jpeg(&resized, quality).ok()?;
			jpegs.push(encode_candidate(&jpeg_bytes, "image/jpeg"));
		}

		// Prefer the smaller of PNG and JPEG at the configured quality; lower JPEG quality
		// only if neither fits.
		let first_jpeg = (!jpegs.is_empty()).then(|| jpegs.remove(0));
		let mut ordered = Vec::with_capacity(1 + qualities.len());
		match first_jpeg {
			Some(jpeg) if jpeg.encoded_size < png.encoded_size => {
				ordered.push(jpeg);
				ordered.push(png);
			}
			Some(jpeg) => {
				ordered.push(png);
				ordered.push(jpeg);
			}
			None => ordered.push(png),
		}
		ordered.extend(jpegs);

		for candidate in ordered {
			if (candidate.encoded_size as u64) < opts.max_bytes {
				return Some(ResizedImage {
					data: candidate.data,
					mime_type: candidate.mime_type.to_string(),
					original_width,
					original_height,
					width: current_width as u32,
					height: current_height as u32,
					was_resized: true,
				});
			}
		}

		if current_width == 1 && current_height == 1 {
			break;
		}

		let next_width = if current_width == 1 {
			1
		} else {
			(current_width as f64 * 0.75).floor().max(1.0) as u64
		};
		let next_height = if current_height == 1 {
			1
		} else {
			(current_height as f64 * 0.75).floor().max(1.0) as u64
		};
		if next_width == current_width && next_height == current_height {
			break;
		}
		current_width = next_width;
		current_height = next_height;
	}

	None
}

/// Async reference-shaped wrapper around the in-process resize.
pub async fn resize_image_in_process(
	input_bytes: &[u8],
	mime_type: &str,
	options: Option<&ImageResizeOptions>,
) -> Option<ResizedImage> {
	resize_image_in_process_sync(input_bytes, mime_type, options)
}

#[cfg(test)]
mod tests {
	use super::*;

	const TINY_PNG: &str = "iVBORw0KGgoAAAANSUhEUgAAAAIAAAACAQMAAABIeJ9nAAAAIGNIUk0AAHomAACAhAAA+gAAAIDoAAB1MAAA6mAAADqYAAAXcJy6UTwAAAAGUExURf8AAP///0EdNBEAAAABYktHRAH/Ai3eAAAAB3RJTUUH6gEOADM5Ddoh/wAAAAxJREFUCNdjYGBgAAAABAABJzQnCgAAACV0RVh0ZGF0ZTpjcmVhdGUAMjAyNi0wMS0xNFQwMDo1MTo1NyswMDowMOnKzHgAAAAldEVYdGRhdGU6bW9kaWZ5ADIwMjYtMDEtMTRUMDA6NTE6NTcrMDA6MDCYl3TEAAAAKHRFWHRkYXRlOnRpbWVzdGFtcAAyMDI2LTAxLTE0VDAwOjUxOjU3KzAwOjAwz4JVGwAAAABJRU5ErkJggg==";
	const TINY_JPEG: &str = "/9j/4AAQSkZJRgABAQAAAQABAAD/2wBDAAMCAgMCAgMDAwMEAwMEBQgFBQQEBQoHBwYIDAoMDAsKCwsNDhIQDQ4RDgsLEBYQERMUFRUVDA8XGBYUGBIUFRT/2wBDAQMEBAUEBQkFBQkUDQsNFBQUFBQUFBQUFBQUFBQUFBQUFBQUFBQUFBQUFBQUFBQUFBQUFBQUFBQUFBQUFBQUFBT/wAARCAACAAIDAREAAhEBAxEB/8QAFAABAAAAAAAAAAAAAAAAAAAACf/EABQQAQAAAAAAAAAAAAAAAAAAAAD/xAAVAQEBAAAAAAAAAAAAAAAAAAAGCf/EABQRAQAAAAAAAAAAAAAAAAAAAAD/2gAMAwEAAhEDEQA/AD3VTB3/2Q==";

	#[test]
	fn returns_original_when_within_limits() {
		let bytes = STANDARD.decode(TINY_PNG).unwrap();
		let result = resize_image_in_process_sync(
			&bytes,
			"image/png",
			Some(&ImageResizeOptions {
				max_width: Some(100),
				max_height: Some(100),
				max_bytes: Some(1024 * 1024),
				jpeg_quality: None,
			}),
		)
		.unwrap();
		assert!(!result.was_resized);
		assert_eq!(result.data, TINY_PNG);
		assert_eq!((result.original_width, result.original_height), (2, 2));
		assert_eq!((result.width, result.height), (2, 2));
	}

	#[test]
	fn resizes_exceeding_dimensions() {
		let bytes = STANDARD.decode(TINY_JPEG).unwrap();
		let result = resize_image_in_process_sync(
			&bytes,
			"image/jpeg",
			Some(&ImageResizeOptions {
				max_width: Some(1),
				max_height: Some(1),
				max_bytes: Some(1024 * 1024),
				jpeg_quality: None,
			}),
		)
		.unwrap();
		assert!(result.was_resized);
		assert_eq!((result.width, result.height), (1, 1));
		assert_eq!((result.original_width, result.original_height), (2, 2));
	}

	#[test]
	fn returns_none_when_nothing_fits_max_bytes() {
		let bytes = STANDARD.decode(TINY_PNG).unwrap();
		let result = resize_image_in_process_sync(
			&bytes,
			"image/png",
			Some(&ImageResizeOptions {
				max_width: None,
				max_height: None,
				max_bytes: Some(1),
				jpeg_quality: None,
			}),
		);
		assert_eq!(result, None);
	}

	#[test]
	fn worker_response_json_is_tagged() {
		let response = ResizeImageWorkerResponse::Result(None);
		assert_eq!(
			response.to_json(),
			serde_json::json!({"type": IMAGE_RESIZE_WORKER_RESPONSE_TYPE, "result": null})
		);
		let error = ResizeImageWorkerResponse::Error("bad".into());
		assert_eq!(
			error.to_json(),
			serde_json::json!({"type": IMAGE_RESIZE_WORKER_RESPONSE_TYPE, "error": "bad"})
		);
	}
}
