//! Port of `packages/ai/src/api/system-one-shared.ts`.

use std::collections::BTreeMap;

use serde_json::{Map, Value, json};

use crate::api::classifier_shared::{
	format_classifier_error, parse_classifier_usage, post_classifier_request, required_number,
};
use crate::model_schema::ModelInputModality;
use crate::types::{
	ClassifierAnswer, ClassifierContext, ClassifierOptions, ClassifierQuestion, ClassifierResult, ClassifierStopReason,
	ContentBlock, Model,
};
use crate::utils::diagnostics::now_ms;
use crate::utils::openrouter::{
	OpenRouterCostDetails, OpenRouterUsageAccounting, apply_open_router_reported_cost, is_openrouter_model,
};

/// TypeSafe's opt-in header for experimental image input.
pub const IMAGE_OPT_IN_HEADER: (&str, &str) = ("TypeSafe-Danger-Zone-Images", "true");

/// Differences between services serving System One models.
#[derive(Clone, Copy)]
pub struct SystemOneTransport {
	pub api: &'static str,
	pub label: &'static str,
	pub detect_compat: fn(&Model) -> (String, bool),
	pub url: fn(&Model) -> String,
	pub payload: fn(&Model, &SystemOneWireRequest) -> Value,
	pub output: fn(&Value) -> Result<Value, String>,
}

/// TypeSafe System One request body without the transport-specific envelope.
#[derive(Clone, Debug, Default)]
pub struct SystemOneWireRequest {
	pub state: Value,
	pub questions: Value,
	pub assets: Option<Value>,
	pub images: Option<Value>,
}

fn probabilities(label: &str, value: Option<&Value>, id: &str) -> Result<BTreeMap<String, f64>, String> {
	let Some(object) = value.filter(|value| value.is_object()) else {
		return Err(format!("{label} returned invalid probabilities for {id}"));
	};
	let mut result = BTreeMap::new();
	for (key, probability) in object.as_object().unwrap_or(&Map::new()) {
		result.insert(
			key.clone(),
			required_number(label, Some(probability), &format!("probability for {id}.{key}"))?,
		);
	}
	Ok(result)
}

fn parse_answers(
	label: &str,
	value: Option<&Value>,
	context: &ClassifierContext,
) -> Result<BTreeMap<String, ClassifierAnswer>, String> {
	let Some(object) = value.filter(|value| value.is_object()) else {
		return Err(format!("{label} returned an unexpected response"));
	};
	let empty = Map::new();
	let object = object.as_object().unwrap_or(&empty);
	let mut answers = BTreeMap::new();
	for (id, question) in &context.questions {
		let Some(answer) = object.get(id).filter(|value| value.is_object()) else {
			return Err(format!("{label} did not return an answer for {id}"));
		};
		let answer_type = answer.get("type").and_then(Value::as_str).unwrap_or_default();
		match question {
			ClassifierQuestion::Choice { .. } => {
				let choice = match (answer_type, answer.get("choice").and_then(Value::as_str)) {
					("choice", Some(choice)) => choice.to_string(),
					_ => return Err(format!("{label} did not return a choice answer for {id}")),
				};
				answers.insert(
					id.clone(),
					ClassifierAnswer::Choice {
						choice,
						probabilities: probabilities(label, answer.get("probabilities"), id)?,
						confidence: required_number(label, answer.get("confidence"), &format!("confidence for {id}"))?,
					},
				);
			}
			ClassifierQuestion::Score { .. } => {
				if answer_type != "score" {
					return Err(format!("{label} did not return a score answer for {id}"));
				}
				answers.insert(
					id.clone(),
					ClassifierAnswer::Score {
						score: required_number(label, answer.get("score"), &format!("score for {id}"))?,
						confidence: required_number(label, answer.get("confidence"), &format!("confidence for {id}"))?,
					},
				);
			}
			ClassifierQuestion::Bool { .. } => {
				if answer_type != "noul" {
					return Err(format!("{label} did not return a bool answer for {id}"));
				}
				answers.insert(
					id.clone(),
					ClassifierAnswer::Bool {
						probability: required_number(label, answer.get("noul"), &format!("probability for {id}"))?,
					},
				);
			}
		}
	}
	Ok(answers)
}

const ASSET_FORMATS: [(&str, &str); 2] = [("image/png", "png"), ("image/jpeg", "jpeg")];
const DATA_URL_TYPES: [&str; 3] = ["image/png", "image/jpeg", "image/webp"];

fn add_images(
	label: &str,
	model: &Model,
	input: &str,
	images: &[crate::types::ImageContent],
	request: &mut SystemOneWireRequest,
) -> Result<(), String> {
	if let Some(max_images) = model
		.input_limits
		.as_ref()
		.and_then(|limits| limits.images.as_ref())
		.and_then(|images| images.max_per_request)
	{
		if images.len() as u64 > max_images {
			return Err(format!(
				"{label} accepts at most {max_images} images for {}, got {}",
				model.id,
				images.len()
			));
		}
	}
	if input == "images" {
		let mut urls = Vec::new();
		for image in images {
			if !DATA_URL_TYPES.contains(&image.mime_type.as_str()) {
				return Err(format!(
					"{label} accepts PNG, JPEG, and WebP images for {}, got {}",
					model.id, image.mime_type
				));
			}
			urls.push(json!(format!("data:{};base64,{}", image.mime_type, image.data)));
		}
		request.images = Some(Value::Array(urls));
		return Ok(());
	}
	if input == "state-image-urls" {
		let mut parts = Vec::new();
		for image in images {
			parts.push(json!({
				"type": "image_url",
				"image_url": { "url": format!("data:{};base64,{}", image.mime_type, image.data) },
			}));
		}
		parts.push(request.state.clone());
		request.state = Value::Array(parts);
		return Ok(());
	}
	let mut assets = Map::new();
	for (index, image) in images.iter().enumerate() {
		let Some((_, format)) = ASSET_FORMATS.iter().find(|(mime, _)| *mime == image.mime_type) else {
			return Err(format!(
				"{label} accepts PNG and JPEG images for {}, got {}",
				model.id, image.mime_type
			));
		};
		assets.insert(
			format!("<image-{}>", index + 1),
			json!({ "type": "image", "format": format, "data_base64": image.data }),
		);
	}
	let names: Vec<Value> = assets.keys().map(|name| json!(name)).collect();
	request.assets = Some(Value::Object(assets));
	let mut state = names;
	state.push(request.state.clone());
	request.state = Value::Array(state);
	Ok(())
}

fn wire_request(context: &ClassifierContext) -> Result<SystemOneWireRequest, String> {
	let mut questions = Map::new();
	for (id, question) in &context.questions {
		let mut value = serde_json::to_value(question).map_err(|error| error.to_string())?;
		if matches!(question, ClassifierQuestion::Bool { .. }) {
			if let Some(object) = value.as_object_mut() {
				object.insert(String::from("type"), json!("noul"));
			}
		}
		questions.insert(id.clone(), value);
	}
	Ok(SystemOneWireRequest {
		state: Value::Object(context.state.clone()),
		questions: Value::Object(questions),
		assets: None,
		images: None,
	})
}

fn parse_openrouter_accounting(value: &Value) -> OpenRouterUsageAccounting {
	let cost = value.get("cost").and_then(Value::as_f64);
	let is_byok = value.get("is_byok").and_then(Value::as_bool);
	let cost_details = value.get("cost_details").and_then(Value::as_object).map(|details| {
		let number = |key: &str| details.get(key).and_then(Value::as_f64);
		OpenRouterCostDetails {
			upstream_inference_cost: number("upstream_inference_cost"),
			upstream_inference_prompt_cost: number("upstream_inference_prompt_cost"),
			upstream_inference_completions_cost: number("upstream_inference_completions_cost"),
			server_tool_cost: number("server_tool_cost"),
		}
	});
	OpenRouterUsageAccounting {
		cost,
		is_byok,
		cost_details,
	}
}

/// Runs one System One classification over the given transport.
pub async fn classify_system_one(
	transport: SystemOneTransport,
	model: &Model,
	context: &ClassifierContext,
	options: Option<&ClassifierOptions>,
) -> ClassifierResult {
	let label = transport.label;
	let mut output = ClassifierResult {
		api: model.api.clone(),
		provider: model.provider.clone(),
		model: model.id.clone(),
		answers: BTreeMap::new(),
		usage: None,
		response_id: None,
		stop_reason: ClassifierStopReason::Stop,
		error_message: None,
		timestamp: now_ms(),
	};
	if model.api != transport.api {
		output.stop_reason = ClassifierStopReason::Error;
		output.error_message = Some(format!("Unsupported classifier API: {}", model.api));
		return output;
	}
	let run = async {
		let mut request = wire_request(context).map_err(ClassifyFailure::Local)?;
		let mut request_options = options.cloned();
		let images = context.images.as_deref().unwrap_or(&[]);
		if !images.is_empty() {
			if !model.input.contains(&ModelInputModality::Image) {
				return Err(ClassifyFailure::Local(format!(
					"{label} does not support image input for {}",
					model.id
				)));
			}
			let (detected_input, detected_header) = (transport.detect_compat)(model);
			let image_input = model
				.compat
				.as_ref()
				.and_then(|compat| compat.image_input.clone())
				.unwrap_or(detected_input);
			add_images(label, model, &image_input, images, &mut request).map_err(ClassifyFailure::Local)?;
			let opt_in_header = model
				.compat
				.as_ref()
				.and_then(|compat| compat.send_image_opt_in_header)
				.unwrap_or(detected_header);
			if opt_in_header {
				let mut options = request_options.take().unwrap_or_default();
				let mut headers = options.headers.take().unwrap_or_default();
				headers.insert(
					IMAGE_OPT_IN_HEADER.0.to_string(),
					Some(IMAGE_OPT_IN_HEADER.1.to_string()),
				);
				options.headers = Some(headers);
				request_options = Some(options);
			}
		}
		let url = (transport.url)(model);
		let body = (transport.payload)(model, &request);
		let response = post_classifier_request(label, &url, model, &body, request_options.as_ref(), &[])
			.await
			.map_err(ClassifyFailure::Http)?;
		let result = (transport.output)(&response).map_err(ClassifyFailure::Local)?;
		if let Some(id) = result.get("id").and_then(Value::as_str).filter(|id| !id.is_empty()) {
			output.response_id = Some(id.to_string());
		}
		if let Some(usage) = parse_classifier_usage(result.get("usage"), model) {
			output.usage = Some(usage);
			if is_openrouter_model(&model.provider, &model.base_url) {
				if let Some(usage) = output.usage.as_mut() {
					if let Some(reported) = result.get("usage") {
						apply_open_router_reported_cost(usage, &parse_openrouter_accounting(reported));
					}
				}
			}
		}
		output.answers = parse_answers(label, result.get("answers"), context).map_err(ClassifyFailure::Local)?;
		Ok::<(), ClassifyFailure>(())
	};
	match run.await {
		Ok(()) => output,
		Err(failure) => {
			output.answers.clear();
			output.stop_reason = if options
				.and_then(|options| options.cancel.as_ref())
				.is_some_and(|cancel| cancel.is_cancelled())
			{
				ClassifierStopReason::Aborted
			} else {
				ClassifierStopReason::Error
			};
			output.error_message = Some(match failure {
				ClassifyFailure::Local(message) => message,
				ClassifyFailure::Http(error) => format_classifier_error(label, &error),
			});
			output
		}
	}
}

enum ClassifyFailure {
	Local(String),
	Http(crate::api::json_request::JsonHttpError),
}

// Keep ContentBlock in the import surface for callers building image inputs.
#[allow(dead_code)]
fn _content_block_marker(_: &ContentBlock) {}
