//! Port of `packages/ai/src/api/openai-decisions.ts`.

use serde_json::{Map, Value, json};

use crate::api::classifier_shared::{
	format_classifier_error, is_record, parse_classifier_usage, post_classifier_request, required_number, state_json,
};
use crate::types::{
	ClassifierAnswer, ClassifierContext, ClassifierOptions, ClassifierQuestion, ClassifierResult, ClassifierStopReason,
	Model,
};

const LABEL: &str = "OpenAI Decisions";
const MAX_IMAGES: usize = 128;
const NO_RETRY_STATUSES: [u16; 1] = [504];

fn predicate_instructions(instructions: &str, criteria: &std::collections::BTreeMap<String, String>) -> String {
	let mut meanings = Vec::new();
	if let Some(true_meaning) = criteria.get("true").filter(|value| !value.is_empty()) {
		meanings.push(format!("True means: {true_meaning}"));
	}
	if let Some(false_meaning) = criteria.get("false").filter(|value| !value.is_empty()) {
		meanings.push(format!("False means: {false_meaning}"));
	}
	if meanings.is_empty() {
		instructions.to_string()
	} else {
		format!("{instructions}\n\n{}", meanings.join("\n"))
	}
}

fn wire_question(name: &str, question: &ClassifierQuestion) -> Value {
	match question {
		ClassifierQuestion::Choice { instructions, criteria } => {
			let choices: Vec<Value> = criteria
				.iter()
				.map(|(value, description)| {
					if description.is_empty() {
						json!({ "value": value })
					} else {
						json!({ "value": value, "description": description })
					}
				})
				.collect();
			json!({
				"type": "choice",
				"name": name,
				"instructions": instructions,
				"choices": choices,
			})
		}
		ClassifierQuestion::Score { instructions, criteria } => json!({
			"type": "score",
			"name": name,
			"instructions": instructions,
			"levels": criteria.iter().map(|label| json!({ "label": label })).collect::<Vec<_>>(),
		}),
		ClassifierQuestion::Bool { instructions, criteria } => json!({
			"type": "predicate",
			"name": name,
			"instructions": predicate_instructions(instructions, criteria),
		}),
	}
}

fn wire_input(context: &ClassifierContext) -> Result<Value, String> {
	let state = state_json(&context.state);
	let images = context.images.as_deref().unwrap_or(&[]);
	if images.is_empty() {
		return Ok(Value::String(state));
	}
	if images.len() > MAX_IMAGES {
		return Err(format!(
			"{LABEL} accepts at most {MAX_IMAGES} images, got {}",
			images.len()
		));
	}
	let mut content = vec![json!({ "type": "input_text", "text": state })];
	for image in images {
		content.push(json!({
			"type": "input_image",
			"image_url": format!("data:{};base64,{}", image.mime_type, image.data),
		}));
	}
	Ok(json!([{ "role": "user", "content": content }]))
}

fn choice_probabilities(value: Option<&Value>, id: &str) -> Result<std::collections::BTreeMap<String, f64>, String> {
	let Some(Value::Array(entries)) = value else {
		return Err(format!("{LABEL} returned invalid probabilities for {id}"));
	};
	let mut probabilities = std::collections::BTreeMap::new();
	for entry in entries {
		let Some(value) = entry.get("value").and_then(Value::as_str) else {
			return Err(format!("{LABEL} returned invalid probabilities for {id}"));
		};
		let probability = required_number(
			LABEL,
			entry.get("probability"),
			&format!("probability for {id}.{value}"),
		)?;
		probabilities.insert(value.to_string(), probability);
	}
	Ok(probabilities)
}

fn parse_answer(id: &str, question: &ClassifierQuestion, answer: &Value) -> Result<ClassifierAnswer, String> {
	let answer_type = answer.get("type").and_then(Value::as_str).unwrap_or_default();
	if answer_type == "refusal" {
		return Err(format!("{LABEL} refused to answer {id}"));
	}
	match question {
		ClassifierQuestion::Choice { .. } => {
			let choice = match (answer_type, answer.get("choice").and_then(Value::as_str)) {
				("choice", Some(choice)) => choice.to_string(),
				_ => return Err(format!("{LABEL} did not return a choice answer for {id}")),
			};
			Ok(ClassifierAnswer::Choice {
				choice,
				probabilities: choice_probabilities(answer.get("probabilities"), id)?,
				confidence: required_number(LABEL, answer.get("confidence"), &format!("confidence for {id}"))?,
			})
		}
		ClassifierQuestion::Score { .. } => {
			if answer_type != "score" {
				return Err(format!("{LABEL} did not return a score answer for {id}"));
			}
			Ok(ClassifierAnswer::Score {
				score: required_number(LABEL, answer.get("score"), &format!("score for {id}"))?,
				confidence: required_number(LABEL, answer.get("confidence"), &format!("confidence for {id}"))?,
			})
		}
		ClassifierQuestion::Bool { .. } => {
			if answer_type != "predicate" {
				return Err(format!("{LABEL} did not return a predicate answer for {id}"));
			}
			Ok(ClassifierAnswer::Bool {
				probability: required_number(LABEL, answer.get("probability"), &format!("probability for {id}"))?,
			})
		}
	}
}

fn parse_answers(
	value: Option<&Value>,
	context: &ClassifierContext,
) -> Result<std::collections::BTreeMap<String, ClassifierAnswer>, String> {
	let Some(Value::Array(answers)) = value else {
		return Err(format!("{LABEL} returned an unexpected response"));
	};
	let mut by_name: Map<String, Value> = Map::new();
	for answer in answers {
		if is_record(answer) {
			if let Some(name) = answer.get("name").and_then(Value::as_str) {
				by_name.insert(name.to_string(), answer.clone());
			}
		}
	}
	let mut parsed = std::collections::BTreeMap::new();
	for (id, question) in &context.questions {
		let Some(answer) = by_name.get(id) else {
			return Err(format!("{LABEL} did not return an answer for {id}"));
		};
		parsed.insert(id.clone(), parse_answer(id, question, answer)?);
	}
	Ok(parsed)
}

fn error_message(error: &str) -> String {
	error.to_string()
}

/// Classification through OpenAI's Decisions API.
pub async fn classify(
	model: &Model,
	context: &ClassifierContext,
	options: Option<&ClassifierOptions>,
) -> ClassifierResult {
	let mut output = ClassifierResult {
		api: model.api.clone(),
		provider: model.provider.clone(),
		model: model.id.clone(),
		answers: Default::default(),
		usage: None,
		response_id: None,
		stop_reason: ClassifierStopReason::Stop,
		error_message: None,
		timestamp: crate::utils::diagnostics::now_ms(),
	};
	let run = async {
		if model.api != "openai-decisions" {
			return Err(format!("Unsupported classifier API: {}", model.api));
		}
		let body = json!({
			"model": model.id,
			"input": wire_input(context)?,
			"questions": context.questions.iter().map(|(id, question)| wire_question(id, question)).collect::<Vec<_>>(),
		});
		let url = format!("{}/decisions", model.base_url.trim_end_matches('/'));
		let body = post_classifier_request(LABEL, &url, model, &body, options, &NO_RETRY_STATUSES)
			.await
			.map_err(|error| format_classifier_error(LABEL, &error))?;
		if !is_record(&body) {
			return Err(format!("{LABEL} returned an unexpected response"));
		}
		if let Some(usage) = parse_classifier_usage(body.get("usage"), model) {
			output.usage = Some(usage);
		}
		output.answers = parse_answers(body.get("answers"), context)?;
		Ok::<(), String>(())
	};
	match run.await {
		Ok(()) => output,
		Err(error) => {
			output.answers.clear();
			output.stop_reason = ClassifierStopReason::Error;
			let message = if error.contains("504") {
				format!(
					"{LABEL} error (504): the request timed out at the gateway. Very large inputs (above roughly 600K tokens) currently exceed its time limit."
				)
			} else {
				error_message(&error)
			};
			output.error_message = Some(message);
			output
		}
	}
}
