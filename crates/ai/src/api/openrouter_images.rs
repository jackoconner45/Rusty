//! Port of `packages/ai/src/api/openrouter-images.ts`.

use serde_json::{Map, Value, json};

use crate::api::json_request::{is_record, post_json_request};
use crate::api::openrouter_images_shared::{
	fail_image_result, parse_data_url, parse_open_router_error, parse_open_router_image_usage,
};
use crate::types::{AssistantImages, ContentBlock, ImagesContext, ImagesOptions, ImagesStopReason, Model};
use crate::utils::error_body::{format_provider_error, normalize_provider_error};
use crate::utils::sanitize::sanitize_surrogates;

fn build_params(model: &Model, context: &ImagesContext, options: Option<&ImagesOptions>) -> Result<Value, String> {
	let mut prompt_parts = Vec::new();
	let mut input_references = Vec::new();
	for item in &context.input {
		match item {
			ContentBlock::Text(text) => prompt_parts.push(sanitize_surrogates(&text.text)),
			ContentBlock::Image(image) => input_references.push(json!({
				"type": "image_url",
				"image_url": { "url": format!("data:{};base64,{}", image.mime_type, image.data) },
			})),
			_ => {}
		}
	}
	let prompt = prompt_parts.join("\n\n").trim().to_string();
	if prompt.is_empty() {
		return Err(String::from("Image generation request requires a text prompt"));
	}
	let mut params = Map::new();
	params.insert(String::from("model"), json!(model.id));
	params.insert(String::from("prompt"), json!(prompt));
	params.insert(String::from("response_format"), json!("b64_json"));
	if let Some(aspect_ratio) = options
		.and_then(|options| options.aspect_ratio.clone())
		.filter(|value| !value.is_empty())
	{
		params.insert(String::from("aspect_ratio"), json!(aspect_ratio));
	}
	if let Some(size) = options
		.and_then(|options| options.size.clone())
		.filter(|value| !value.is_empty())
	{
		params.insert(String::from("resolution"), json!(size));
	}
	if !input_references.is_empty() {
		params.insert(String::from("input_references"), Value::Array(input_references));
	}
	Ok(Value::Object(params))
}

fn parse_response(body: &Value, model: &Model, mut output: AssistantImages) -> AssistantImages {
	if !is_record(body) {
		return fail_image_result(output, "Provider returned an unexpected response");
	}
	if let Some(usage) = parse_open_router_image_usage(body.get("usage"), model, true) {
		output.usage = Some(usage);
	}
	if let Some(error) = parse_open_router_error(body.get("error")) {
		return fail_image_result(output, error);
	}
	let Some(data) = body
		.get("data")
		.and_then(Value::as_array)
		.filter(|data| !data.is_empty())
	else {
		return fail_image_result(output, "Provider returned no images");
	};
	let mut images = Vec::new();
	for item in data {
		let Some(b64) = item
			.get("b64_json")
			.and_then(Value::as_str)
			.filter(|value| !value.is_empty())
		else {
			continue;
		};
		if let Some(image) = parse_data_url(b64) {
			images.push(ContentBlock::Image(image));
			continue;
		}
		let mime_type = item
			.get("media_type")
			.and_then(Value::as_str)
			.map(str::trim)
			.unwrap_or_default();
		if mime_type.is_empty() {
			return fail_image_result(output, "Provider returned an image without a media type");
		}
		images.push(ContentBlock::Image(crate::types::ImageContent {
			data: b64.to_string(),
			mime_type: mime_type.to_string(),
		}));
	}
	if images.is_empty() {
		return fail_image_result(output, "Provider returned no inline image data");
	}
	output.output = images;
	output
}

/// Image generation over OpenRouter's `POST /api/v1/images` endpoint.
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
	let url = format!("{}/images", model.base_url.trim_end_matches('/'));
	let params = match build_params(model, context, options) {
		Ok(params) => params,
		Err(error) => return fail_image_result(output, error),
	};
	let mut request_options = options.cloned().unwrap_or_default();
	request_options.max_retries = Some(options.and_then(|options| options.max_retries).unwrap_or(0));
	let body = match post_json_request("OpenRouter Images", &url, model, &params, Some(&request_options), &[]).await {
		Ok(body) => body,
		Err(error) => {
			output.stop_reason = ImagesStopReason::Error;
			output.error_message = Some(format_provider_error(
				&normalize_provider_error(error.status, Some(&error.body), ""),
				None,
			));
			return output;
		}
	};
	parse_response(&body, model, output)
}
