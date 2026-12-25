//! Port of `packages/ai/src/api/openrouter-chat-images.ts`.

use serde_json::{Map, Value, json};

use crate::api::json_request::{is_record, post_json_request};
use crate::api::openrouter_images_shared::{
	fail_image_result, parse_data_url, parse_open_router_error, parse_open_router_image_usage,
};
use crate::types::{AssistantImages, ContentBlock, ImagesContext, ImagesOptions, ImagesStopReason, Model, TextContent};
use crate::utils::error_body::{format_provider_error, normalize_provider_error};
use crate::utils::openrouter::read_open_router_native_finish_reason;
use crate::utils::sanitize::sanitize_surrogates;

fn build_chat_params(model: &Model, context: &ImagesContext, options: Option<&ImagesOptions>) -> Value {
	let content: Vec<Value> = context
		.input
		.iter()
		.filter_map(|item| match item {
			ContentBlock::Text(text) => Some(json!({ "type": "text", "text": sanitize_surrogates(&text.text) })),
			ContentBlock::Image(image) => Some(json!({
				"type": "image_url",
				"image_url": { "url": format!("data:{};base64,{}", image.mime_type, image.data) },
			})),
			_ => None,
		})
		.collect();
	let mut image_config = Map::new();
	if let Some(aspect_ratio) = options
		.and_then(|options| options.aspect_ratio.clone())
		.filter(|value| !value.is_empty())
	{
		image_config.insert(String::from("aspect_ratio"), json!(aspect_ratio));
	}
	if let Some(size) = options
		.and_then(|options| options.size.clone())
		.filter(|value| !value.is_empty())
	{
		image_config.insert(String::from("image_size"), json!(size));
	}
	let modalities = if model
		.output
		.as_ref()
		.is_some_and(|output| output.iter().any(|value| value == "text"))
	{
		json!(["image", "text"])
	} else {
		json!(["image"])
	};
	let mut params = Map::new();
	params.insert(String::from("model"), json!(model.id));
	params.insert(
		String::from("messages"),
		json!([{ "role": "user", "content": content }]),
	);
	params.insert(String::from("stream"), json!(false));
	params.insert(String::from("modalities"), modalities);
	if !image_config.is_empty() {
		params.insert(String::from("image_config"), Value::Object(image_config));
	}
	Value::Object(params)
}

fn parse_chat_response(body: &Value, model: &Model, mut output: AssistantImages) -> AssistantImages {
	if !is_record(body) {
		return fail_image_result(output, "Provider returned an unexpected response");
	}
	if let Some(id) = body.get("id").and_then(Value::as_str).filter(|id| !id.is_empty()) {
		output.response_id = Some(id.to_string());
	}
	if let Some(usage) = parse_open_router_image_usage(body.get("usage"), model, false) {
		output.usage = Some(usage);
	}
	let Some(choice) = body
		.get("choices")
		.and_then(Value::as_array)
		.and_then(|choices| choices.first())
	else {
		return fail_image_result(
			output,
			parse_open_router_error(body.get("error")).unwrap_or_else(|| String::from("Provider returned no choices")),
		);
	};
	if let Some(error) =
		parse_open_router_error(choice.get("error")).or_else(|| parse_open_router_error(body.get("error")))
	{
		return fail_image_result(output, error);
	}
	if let Some(finish_reason) = choice.get("finish_reason").and_then(Value::as_str) {
		if finish_reason != "stop" && finish_reason != "end" {
			let native = read_open_router_native_finish_reason(choice);
			let message = match native {
				Some(native) if native != finish_reason => {
					format!("Provider finish_reason: {finish_reason} (native_finish_reason: {native})")
				}
				_ => format!("Provider finish_reason: {finish_reason}"),
			};
			return fail_image_result(output, message);
		}
	}
	let message = choice.get("message").filter(|message| message.is_object());
	if let Some(content) = message
		.and_then(|message| message.get("content"))
		.and_then(Value::as_str)
		.filter(|content| !content.is_empty())
	{
		output.output.push(ContentBlock::Text(TextContent {
			text: content.to_string(),
			text_signature: None,
		}));
	}
	if let Some(images) = message
		.and_then(|message| message.get("images"))
		.and_then(Value::as_array)
	{
		for image in images {
			let url = match image.get("image_url") {
				Some(Value::String(url)) => Some(url.as_str()),
				Some(Value::Object(object)) => object.get("url").and_then(Value::as_str),
				_ => None,
			};
			if let Some(url) = url {
				if let Some(parsed) = parse_data_url(url) {
					output.output.push(ContentBlock::Image(parsed));
				}
			}
		}
	}
	output
}

/// Image generation over OpenRouter's chat completions endpoint.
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
	let url = format!("{}/chat/completions", model.base_url.trim_end_matches('/'));
	let params = build_chat_params(model, context, options);
	let mut request_options = options.cloned().unwrap_or_default();
	request_options.max_retries = Some(options.and_then(|options| options.max_retries).unwrap_or(0));
	match post_json_request("OpenRouter Images", &url, model, &params, Some(&request_options), &[]).await {
		Ok(body) => parse_chat_response(&body, model, output),
		Err(error) => {
			output.stop_reason = ImagesStopReason::Error;
			output.error_message = Some(format_provider_error(
				&normalize_provider_error(error.status, Some(&error.body), ""),
				None,
			));
			output
		}
	}
}
