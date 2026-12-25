//! Port of `packages/coding-agent/src/utils/image-resize-worker.ts`.
//!
//! The reference runs in a Node worker thread and communicates with tagged messages.
//! This port carries the same request/response shapes and dispatch logic; the
//! worker entry is usable directly or from a thread spawned by `image_resize`.

use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::utils::image_resize_core::{ImageResizeOptions, ResizeImageWorkerResponse, resize_image_in_process_sync};

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ResizeImageWorkerRequest {
	pub input_bytes: Vec<u8>,
	pub mime_type: String,
	#[serde(default, skip_serializing_if = "Option::is_none")]
	pub options: Option<ImageResizeOptions>,
}

/// Handle a typed request, mirroring the reference worker's one-shot message handler.
pub fn handle_request(request: ResizeImageWorkerRequest) -> ResizeImageWorkerResponse {
	let result = resize_image_in_process_sync(&request.input_bytes, &request.mime_type, request.options.as_ref());
	ResizeImageWorkerResponse::Result(result)
}

fn is_resize_image_worker_request(value: &Value) -> bool {
	let Some(record) = value.as_object() else {
		return false;
	};
	record
		.get("inputBytes")
		.and_then(Value::as_array)
		.is_some_and(|bytes| bytes.iter().all(|byte| byte.as_u64().is_some_and(|n| n <= 255)))
		&& record.get("mimeType").and_then(Value::as_str).is_some()
}

/// Validate and dispatch a JSON worker message, returning the tagged JSON reply.
pub fn handle_message(value: Value) -> ResizeImageWorkerResponse {
	if !is_resize_image_worker_request(&value) {
		return ResizeImageWorkerResponse::Error(String::from("Invalid image resize worker request"));
	}
	match serde_json::from_value::<ResizeImageWorkerRequest>(value) {
		Ok(request) => handle_request(request),
		Err(error) => ResizeImageWorkerResponse::Error(error.to_string()),
	}
}

#[cfg(test)]
mod tests {
	use super::*;
	use serde_json::json;

	const TINY_PNG_BASE64: &str =
		"iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR42mP8z8DwHwAFBQIAX8jx0gAAAABJRU5ErkJggg==";

	#[test]
	fn handles_valid_and_invalid_messages() {
		use base64::Engine as _;
		let bytes = base64::engine::general_purpose::STANDARD
			.decode(TINY_PNG_BASE64)
			.unwrap();
		let message = json!({
			"inputBytes": bytes,
			"mimeType": "image/png",
		});
		let response = handle_message(message);
		match response {
			ResizeImageWorkerResponse::Result(Some(image)) => {
				assert_eq!(image.mime_type, "image/png");
				assert!(!image.was_resized);
			}
			other => panic!("unexpected response: {other:?}"),
		}

		let invalid = handle_message(json!({"mimeType": "image/png"}));
		assert_eq!(
			invalid.to_json(),
			json!({
				"type": crate::utils::image_resize_core::IMAGE_RESIZE_WORKER_RESPONSE_TYPE,
				"error": "Invalid image resize worker request",
			})
		);
	}
}
