//! Port of `packages/coding-agent/src/utils/image-resize.ts`.

pub use crate::utils::image_resize_core::{ImageResizeOptions, ResizedImage};

use crate::utils::image_resize_core::{ResizeImageWorkerResponse, resize_image_in_process};
use crate::utils::image_resize_worker::{ResizeImageWorkerRequest, handle_request};

/// Resize an image to fit within the specified max dimensions and encoded file size.
///
/// The work runs on a dedicated worker thread and is joined before returning so a
/// serial resize never overlaps a still-terminating worker; if the worker fails,
/// falling back to in-process resizing keeps image reads working.
pub async fn resize_image(
	input_bytes: &[u8],
	mime_type: &str,
	options: Option<&ImageResizeOptions>,
) -> Option<ResizedImage> {
	let request = ResizeImageWorkerRequest {
		input_bytes: input_bytes.to_vec(),
		mime_type: mime_type.to_string(),
		options: options.cloned(),
	};

	let worker_result =
		tokio::task::spawn_blocking(move || std::thread::spawn(move || handle_request(request)).join()).await;

	if let Ok(Ok(ResizeImageWorkerResponse::Result(result))) = worker_result {
		return result;
	}

	resize_image_in_process(input_bytes, mime_type, options).await
}

/// Format a dimension note for resized images.
/// This helps the model understand the coordinate mapping.
pub fn format_dimension_note(result: &ResizedImage) -> Option<String> {
	if !result.was_resized {
		return None;
	}

	let scale = result.original_width as f64 / result.width as f64;
	Some(format!(
		"[Image: original {}x{}, displayed at {}x{}. Multiply coordinates by {scale:.2} to map to original image.]",
		result.original_width, result.original_height, result.width, result.height
	))
}

#[cfg(test)]
mod tests {
	use super::*;
	use base64::Engine as _;
	use base64::engine::general_purpose::STANDARD;

	const TINY_PNG: &str = "iVBORw0KGgoAAAANSUhEUgAAAAIAAAACAQMAAABIeJ9nAAAAIGNIUk0AAHomAACAhAAA+gAAAIDoAAB1MAAA6mAAADqYAAAXcJy6UTwAAAAGUExURf8AAP///0EdNBEAAAABYktHRAH/Ai3eAAAAB3RJTUUH6gEOADM5Ddoh/wAAAAxJREFUCNdjYGBgAAAABAABJzQnCgAAACV0RVh0ZGF0ZTpjcmVhdGUAMjAyNi0wMS0xNFQwMDo1MTo1NyswMDowMOnKzHgAAAAldEVYdGRhdGU6bW9kaWZ5ADIwMjYtMDEtMTRUMDA6NTE6NTcrMDA6MDCYl3TEAAAAKHRFWHRkYXRlOnRpbWVzdGFtcAAyMDI2LTAxLTE0VDAwOjUxOjU3KzAwOjAwz4JVGwAAAABJRU5ErkJggg==";

	#[tokio::test]
	async fn keeps_caller_bytes_and_returns_original_within_limits() {
		let input = STANDARD.decode(TINY_PNG).unwrap();
		let original_len = input.len();
		let original_first = input[0];

		let result = resize_image(
			&input,
			"image/png",
			Some(&ImageResizeOptions {
				max_width: Some(100),
				max_height: Some(100),
				max_bytes: Some(1024 * 1024),
				jpeg_quality: None,
			}),
		)
		.await
		.unwrap();

		assert_eq!(input.len(), original_len);
		assert_eq!(input[0], original_first);
		assert!(!result.was_resized);
		assert_eq!(result.data, TINY_PNG);
		assert_eq!((result.original_width, result.original_height), (2, 2));
		assert_eq!((result.width, result.height), (2, 2));
	}

	#[tokio::test]
	async fn serial_calls_complete_after_worker_join() {
		let input = STANDARD.decode(TINY_PNG).unwrap();
		for _ in 0..2 {
			let result = resize_image(&input, "image/png", None).await.unwrap();
			assert_eq!(result.mime_type, "image/png");
		}
	}

	#[test]
	fn formats_dimension_note_only_when_resized() {
		let not_resized = ResizedImage {
			data: String::new(),
			mime_type: "image/png".into(),
			original_width: 100,
			original_height: 100,
			width: 100,
			height: 100,
			was_resized: false,
		};
		assert_eq!(format_dimension_note(&not_resized), None);

		let resized = ResizedImage {
			data: String::new(),
			mime_type: "image/png".into(),
			original_width: 2000,
			original_height: 1000,
			width: 1000,
			height: 500,
			was_resized: true,
		};
		let note = format_dimension_note(&resized).unwrap();
		assert!(note.contains("original 2000x1000"));
		assert!(note.contains("displayed at 1000x500"));
		assert!(note.contains("2.00"));
	}
}
