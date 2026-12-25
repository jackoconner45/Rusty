//! Port of `packages/ai/src/api/pi-decision.ts`.

use std::collections::BTreeMap;

use serde_json::{Map, Value, json};

use crate::api::classifier_shared::{format_classifier_error, is_record, post_classifier_request, required_number};
use crate::api::json_request::{JsonHttpError, parse_pi_usage};
use crate::model_schema::ModelInputModality;
use crate::types::{
	ClassifierAnswer, ClassifierContext, ClassifierOptions, ClassifierQuestion, ClassifierResult, ClassifierStopReason,
	Model,
};
use crate::utils::diagnostics::now_ms;

const LABEL: &str = "Pi Decision";

pub type PiDecisionOptions = ClassifierOptions;

fn required_unit_interval(value: Option<&Value>, field: &str) -> Result<f64, ClassifyFailure> {
	let number = required_number(LABEL, value, field).map_err(ClassifyFailure::Local)?;
	if !(0.0..=1.0).contains(&number) {
		return Err(ClassifyFailure::Local(format!(
			"{LABEL} returned out-of-range {field}: {number}"
		)));
	}
	Ok(number)
}

fn parse_probabilities(
	value: Option<&Value>,
	id: &str,
	criteria: &BTreeMap<String, String>,
) -> Result<BTreeMap<String, f64>, ClassifyFailure> {
	let Some(object) = value.and_then(Value::as_object) else {
		return Err(ClassifyFailure::Local(format!(
			"{LABEL} returned invalid probabilities for {id}"
		)));
	};
	let mut result = BTreeMap::new();
	for (choice, probability) in object {
		if !criteria.contains_key(choice) {
			return Err(ClassifyFailure::Local(format!(
				"{LABEL} returned unknown choice \"{choice}\" in probabilities for {id}"
			)));
		}
		let number = required_unit_interval(Some(probability), &format!("probability for {id}.{choice}"))?;
		result.insert(choice.clone(), number);
	}
	Ok(result)
}

fn parse_answer(
	id: &str,
	question: &ClassifierQuestion,
	answer: Option<&Value>,
) -> Result<ClassifierAnswer, ClassifyFailure> {
	let Some(answer) = answer.filter(|value| value.is_object()) else {
		return Err(ClassifyFailure::Local(format!(
			"{LABEL} returned an invalid answer for {id}"
		)));
	};
	let answer_type = answer.get("type").and_then(Value::as_str).unwrap_or_default();
	match question {
		ClassifierQuestion::Choice { criteria, .. } => {
			let choice = match (answer_type, answer.get("choice").and_then(Value::as_str)) {
				("choice", Some(choice)) => choice,
				_ => {
					return Err(ClassifyFailure::Local(format!(
						"{LABEL} did not return a choice answer for {id}"
					)));
				}
			};
			if !criteria.contains_key(choice) {
				return Err(ClassifyFailure::Local(format!(
					"{LABEL} returned unknown choice \"{choice}\" for {id}"
				)));
			}
			let probabilities = parse_probabilities(answer.get("probabilities"), id, criteria)?;
			let confidence = required_unit_interval(answer.get("confidence"), &format!("confidence for {id}"))?;
			Ok(ClassifierAnswer::Choice {
				choice: choice.to_string(),
				probabilities,
				confidence,
			})
		}
		ClassifierQuestion::Score { criteria, .. } => {
			if answer_type != "score" {
				return Err(ClassifyFailure::Local(format!(
					"{LABEL} did not return a score answer for {id}"
				)));
			}
			let score = required_number(LABEL, answer.get("score"), &format!("score for {id}"))
				.map_err(ClassifyFailure::Local)?;
			let max_score = criteria.len().saturating_sub(1) as f64;
			if score < 0.0 || score > max_score {
				return Err(ClassifyFailure::Local(format!(
					"{LABEL} returned out-of-range score for {id}: {score}"
				)));
			}
			let confidence = required_unit_interval(answer.get("confidence"), &format!("confidence for {id}"))?;
			Ok(ClassifierAnswer::Score { score, confidence })
		}
		ClassifierQuestion::Bool { .. } => {
			if answer_type != "bool" {
				return Err(ClassifyFailure::Local(format!(
					"{LABEL} did not return a bool answer for {id}"
				)));
			}
			let probability = required_unit_interval(answer.get("probability"), &format!("probability for {id}"))?;
			Ok(ClassifierAnswer::Bool { probability })
		}
	}
}

fn parse_answers(
	value: Option<&Value>,
	context: &ClassifierContext,
) -> Result<BTreeMap<String, ClassifierAnswer>, ClassifyFailure> {
	let Some(object) = value.and_then(Value::as_object) else {
		return Err(ClassifyFailure::Local(format!(
			"{LABEL} returned an unexpected response"
		)));
	};
	let mut answers = BTreeMap::new();
	for (id, question) in &context.questions {
		let Some(answer) = object.get(id) else {
			return Err(ClassifyFailure::Local(format!(
				"{LABEL} did not return an answer for {id}"
			)));
		};
		answers.insert(id.clone(), parse_answer(id, question, Some(answer))?);
	}
	Ok(answers)
}

enum ClassifyFailure {
	Local(String),
	Http(JsonHttpError),
}

/// Classification through pi's canonical `POST <baseUrl>/decision` protocol.
pub async fn classify(
	model: &Model,
	context: &ClassifierContext,
	options: Option<&ClassifierOptions>,
) -> ClassifierResult {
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
	let run = async {
		if model.api != "pi-decision" {
			return Err(ClassifyFailure::Local(format!(
				"Unsupported classifier API: {}",
				model.api
			)));
		}
		let images = context.images.as_deref().unwrap_or(&[]);
		if !images.is_empty() && !model.input.contains(&ModelInputModality::Image) {
			return Err(ClassifyFailure::Local(format!(
				"{LABEL} model {} does not support image input",
				model.id
			)));
		}
		let url = format!("{}/decision", model.base_url.trim_end_matches('/'));
		let mut wire_context = Map::new();
		wire_context.insert(String::from("state"), Value::Object(context.state.clone()));
		if !images.is_empty() {
			wire_context.insert(
				String::from("images"),
				serde_json::to_value(images).map_err(|error| ClassifyFailure::Local(error.to_string()))?,
			);
		}
		wire_context.insert(
			String::from("questions"),
			serde_json::to_value(&context.questions).map_err(|error| ClassifyFailure::Local(error.to_string()))?,
		);
		let mut request = Map::new();
		request.insert(String::from("model"), json!(model.id));
		request.insert(String::from("context"), Value::Object(wire_context));
		if let Some(session_id) = options.and_then(|options| options.session_id.as_ref()) {
			request.insert(String::from("options"), json!({ "sessionId": session_id }));
		}
		let body = post_classifier_request(LABEL, &url, model, &Value::Object(request), options, &[])
			.await
			.map_err(ClassifyFailure::Http)?;
		if !is_record(&body) {
			return Err(ClassifyFailure::Local(format!(
				"{LABEL} returned an unexpected response"
			)));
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
		output.answers = parse_answers(body.get("answers"), context)?;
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
				ClassifyFailure::Http(error) => format_classifier_error(LABEL, &error),
			});
			output
		}
	}
}
