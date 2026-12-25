//! Port of `packages/ai/src/api/pi-image.ts`.

use serde_json::{Map, Value, json};

use crate::api::classifier_shared::format_classifier_error;
use crate::api::json_request::{is_record, parse_pi_usage, post_json_request};
use crate::types::{
	AssistantImages, ContentBlock, ImageContent, ImagesContext, ImagesOptions, ImagesStopReason, Model, TextContent,
};

const LABEL: &str = "Pi Image";

fn parse_output(value: Option<&Value>) -> Result<Vec<ContentBlock>, String> {
	let Some(items) = value.and_then(Value::as_array) else {
		return Err(format!("{LABEL} returned an unexpected response"));
	};
	let mut output = Vec::new();
	for (index, item) in items.iter().enumerate() {
		if !is_record(item) {
			return Err(format!("{LABEL} returned an invalid output block at index {index}"));
		}
		match item.get("type").and_then(Value::as_str) {
			Some("text") => {
				let text = item
					.get("text")
					.and_then(Value::as_str)
					.ok_or_else(|| format!("{LABEL} returned an invalid text block at index {index}"))?;
				output.push(ContentBlock::Text(TextContent {
					text: text.to_string(),
					text_signature: None,
				}));
			}
			Some("image") => {
				let data = item.get("data").and_then(Value::as_str).filter(|data| !data.is_empty());
				let mime_type = item
					.get("mimeType")
					.and_then(Value::as_str)
					.filter(|mime| !mime.is_empty());
				let (Some(data), Some(mime_type)) = (data, mime_type) else {
					return Err(format!("{LABEL} returned an invalid image block at index {index}"));
				};
				output.push(ContentBlock::Image(ImageContent {
					data: data.to_string(),
					mime_type: mime_type.to_string(),
				}));
			}
			_ => {
				return Err(format!(
					"{LABEL} returned an unknown output block type at index {index}"
				));
			}
		}
	}
	Ok(output)
}

/// Image generation through pi's canonical `POST <baseUrl>/image` protocol.
pub async fn generate_images(
	model: &Model,
	context: &ImagesContext,
	options: Option<&ImagesOptions>,
) -> AssistantImages {
	let mut output = AssistantImages {
		api: model.api.clone(),
		provider: model.provider.clone(),
		model: model.id.clone(),
		output: Vec::new(),
		response_id: None,
		usage: None,
		stop_reason: ImagesStopReason::Stop,
		error_message: None,
		timestamp: crate::utils::diagnostics::now_ms(),
	};
	let run = async {
		if model.api != "pi-image" {
			return Err(format!("Unsupported image API: {}", model.api));
		}
		let has_input_images = context.input.iter().any(|item| matches!(item, ContentBlock::Image(_)));
		if has_input_images && !model.input.contains(&crate::model_schema::ModelInputModality::Image) {
			return Err(format!("{LABEL} model {} does not support image input", model.id));
		}
		let mut wire_options = Map::new();
		if let Some(options) = options {
			if let Some(aspect_ratio) = &options.aspect_ratio {
				wire_options.insert(String::from("aspectRatio"), json!(aspect_ratio));
			}
			if let Some(size) = &options.size {
				wire_options.insert(String::from("size"), json!(size));
			}
			if let Some(session_id) = &options.session_id {
				wire_options.insert(String::from("sessionId"), json!(session_id));
			}
			if let Some(metadata) = &options.metadata {
				wire_options.insert(String::from("metadata"), json!(metadata));
			}
		}
		let mut request = Map::new();
		request.insert(String::from("model"), json!(model.id));
		request.insert(
			String::from("context"),
			json!({ "input": context.input.iter().map(block_json).collect::<Vec<_>>() }),
		);
		if !wire_options.is_empty() {
			request.insert(String::from("options"), Value::Object(wire_options));
		}
		let url = format!("{}/image", model.base_url.trim_end_matches('/'));
		let body = post_json_request(LABEL, &url, model, &Value::Object(request), options, &[])
			.await
			.map_err(|error| format_classifier_error(LABEL, &error))?;
		if !is_record(&body) {
			return Err(format!("{LABEL} returned an unexpected response"));
		}
		if let Some(response_id) = body
			.get("responseId")
			.and_then(Value::as_str)
			.filter(|id| !id.is_empty())
		{
			output.response_id = Some(response_id.to_string());
		}
		if let Some(usage) = parse_pi_usage(body.get("usage").unwrap_or(&Value::Null), model) {
			output.usage = Some(usage);
		}
		output.output = parse_output(body.get("output"))?;
		Ok::<(), String>(())
	};
	match run.await {
		Ok(()) => output,
		Err(error) => {
			output.output = Vec::new();
			output.stop_reason = if options
				.and_then(|options| options.cancel.as_ref())
				.is_some_and(|cancel| cancel.is_cancelled())
			{
				ImagesStopReason::Aborted
			} else {
				ImagesStopReason::Error
			};
			output.error_message = Some(error);
			output
		}
	}
}

pub fn block_json(block: &ContentBlock) -> Value {
	match block {
		ContentBlock::Text(text) => json!({ "type": "text", "text": text.text }),
		ContentBlock::Image(image) => json!({ "type": "image", "data": image.data, "mimeType": image.mime_type }),
		other => json!(other),
	}
}
