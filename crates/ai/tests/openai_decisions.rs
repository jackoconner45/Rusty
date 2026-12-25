//! Port of \`openai-decisions.test.ts\` (loopback HTTP only).

mod support;

use std::collections::BTreeMap;

use rusty_ai::api::openai_decisions::classify;
use rusty_ai::model_catalog::get_builtin_classifier_model;
use rusty_ai::model_schema::ModelCostTier;
use rusty_ai::types::{
	ClassifierAnswer, ClassifierContext, ClassifierOptions, ClassifierQuestion, ClassifierStopReason, ImageContent,
	Model,
};
use support::{MockResponse, start_mock_server};

fn decision_model(base_url: &str) -> Model {
	Model {
		id: String::from("gpt-6-luna"),
		name: String::from("GPT-6 Luna"),
		api: String::from("openai-decisions"),
		provider: String::from("openai"),
		base_url: base_url.to_string(),
		input: vec![
			rusty_ai::model_schema::ModelInputModality::Text,
			rusty_ai::model_schema::ModelInputModality::Image,
		],
		cost: rusty_ai::model_schema::ModelCost {
			input: 0.1,
			output: 0.0,
			cache_read: 0.1,
			cache_write: 0.1,
			tiers: Some(vec![ModelCostTier {
				input_tokens_above: 272000.0,
				input: 0.2,
				output: 0.0,
				cache_read: 0.2,
				cache_write: 0.2,
			}]),
			..Default::default()
		},
		context_window: 922000.0,
		model_type: Some(String::from("classifier")),
		..Model::default()
	}
}

fn context() -> ClassifierContext {
	let mut category = BTreeMap::new();
	category.insert(String::from("success"), String::from("Successful"));
	category.insert(String::from("failure"), String::from(""));
	let mut approved = BTreeMap::new();
	approved.insert(String::from("true"), String::from("Approval"));
	approved.insert(String::from("false"), String::from("No approval"));
	let mut questions = BTreeMap::new();
	questions.insert(
		String::from("category"),
		ClassifierQuestion::Choice {
			instructions: String::from("Classify the message"),
			criteria: category,
		},
	);
	questions.insert(
		String::from("satisfaction"),
		ClassifierQuestion::Score {
			instructions: String::from("Score satisfaction"),
			criteria: vec![String::from("low"), String::from("neutral"), String::from("high")],
		},
	);
	questions.insert(
		String::from("approved"),
		ClassifierQuestion::Bool {
			instructions: String::from("Does the user approve?"),
			criteria: approved,
		},
	);
	let mut state = serde_json::Map::new();
	state.insert(
		String::from("text"),
		serde_json::json!("The deployment succeeded, thank you."),
	);
	ClassifierContext {
		state,
		images: None,
		questions,
	}
}

fn wire_answers() -> serde_json::Value {
	serde_json::json!([
		{
			"type": "choice", "name": "category", "choice": "success",
			"probabilities": [
				{ "value": "success", "probability": 0.9 },
				{ "value": "failure", "probability": 0.1 }
			],
			"confidence": 0.8
		},
		{
			"type": "score", "name": "satisfaction", "score": 1.8,
			"probabilities": [
				{ "value": 0, "label": "low", "probability": 0.05 },
				{ "value": 1, "label": "neutral", "probability": 0.1 },
				{ "value": 2, "label": "high", "probability": 0.85 }
			],
			"confidence": 0.7
		},
		{ "type": "predicate", "name": "approved", "probability": 0.95 }
	])
}

fn wire_usage() -> serde_json::Value {
	serde_json::json!({
		"input_tokens": 164,
		"input_tokens_details": { "cached_tokens": 0, "cache_write_tokens": 0 },
		"output_tokens": 0,
		"output_tokens_details": { "reasoning_tokens": 0 },
		"total_tokens": 164
	})
}

#[tokio::test]
async fn maps_questions_and_answers_by_name() {
	let (server, captured) = start_mock_server(vec![MockResponse::json(
		200,
		serde_json::json!({
			"model": "gpt-6-luna",
			"answers": [wire_answers().as_array().unwrap()[2].clone(), wire_answers().as_array().unwrap()[1].clone(), wire_answers().as_array().unwrap()[0].clone()],
			"usage": wire_usage()
		}),
	)])
	.await;
	let model = decision_model(&format!("{server}/v1"));
	let result = classify(
		&model,
		&context(),
		Some(&ClassifierOptions {
			api_key: Some(String::from("secret")),
			temperature: Some(1.5),
			..ClassifierOptions::default()
		}),
	)
	.await;
	let request = captured.lock().unwrap()[0].clone();
	assert_eq!(request.path, "/v1/decisions");
	assert_eq!(
		request.headers.get("authorization").map(String::as_str),
		Some("Bearer secret")
	);
	let body = request.json();
	assert_eq!(body["model"], "gpt-6-luna");
	assert_eq!(
		body["input"],
		serde_json::json!(serde_json::to_string(&context().state).unwrap())
	);
	let questions = body["questions"].as_array().unwrap();
	assert_eq!(questions.len(), 3);
	let by_name = |name: &str| questions.iter().find(|q| q["name"] == name).unwrap();
	assert_eq!(
		by_name("category"),
		&serde_json::json!({
			"type": "choice",
			"name": "category",
			"instructions": "Classify the message",
			"choices": [
				{ "value": "failure" },
				{ "value": "success", "description": "Successful" }
			]
		})
	);
	assert_eq!(
		by_name("satisfaction"),
		&serde_json::json!({
			"type": "score",
			"name": "satisfaction",
			"instructions": "Score satisfaction",
			"levels": [{ "label": "low" }, { "label": "neutral" }, { "label": "high" }]
		})
	);
	assert_eq!(
		by_name("approved"),
		&serde_json::json!({
			"type": "predicate",
			"name": "approved",
			"instructions": "Does the user approve?\n\nTrue means: Approval\nFalse means: No approval"
		})
	);
	assert_eq!(result.stop_reason, ClassifierStopReason::Stop);
	assert_eq!(
		result.answers.get("category"),
		Some(&ClassifierAnswer::Choice {
			choice: String::from("success"),
			probabilities: BTreeMap::from([(String::from("failure"), 0.1), (String::from("success"), 0.9)]),
			confidence: 0.8,
		})
	);
	assert_eq!(
		result.answers.get("satisfaction"),
		Some(&ClassifierAnswer::Score {
			score: 1.8,
			confidence: 0.7,
		})
	);
	assert_eq!(
		result.answers.get("approved"),
		Some(&ClassifierAnswer::Bool { probability: 0.95 })
	);
	let usage = result.usage.expect("usage");
	assert_eq!(
		(usage.input, usage.output, usage.cache_read, usage.total_tokens),
		(164.0, 0.0, 0.0, 164.0)
	);
	assert!((usage.cost.total - 0.0000164).abs() < 1e-12);
}

#[tokio::test]
async fn prices_context_and_cached_tokens() {
	let (server, _) = start_mock_server(vec![MockResponse::json(
		200,
		serde_json::json!({
			"answers": wire_answers(),
			"usage": { "input_tokens": 300000, "output_tokens": 0 }
		}),
	)])
	.await;
	let mut model = decision_model(&format!("{server}/v1"));
	model.cost.tiers = Some(vec![ModelCostTier {
		input_tokens_above: 272000.0,
		input: 0.2,
		output: 0.0,
		cache_read: 0.1,
		cache_write: 0.1,
	}]);
	let result = classify(
		&model,
		&context(),
		Some(&ClassifierOptions {
			api_key: Some(String::from("secret")),
			..ClassifierOptions::default()
		}),
	)
	.await;
	assert!((result.usage.unwrap().cost.total - 0.06).abs() < 1e-12);

	let luna = get_builtin_classifier_model("openai", "gpt-6-luna").unwrap().clone();
	let (server, _) = start_mock_server(vec![MockResponse::json(
		200,
		serde_json::json!({
			"answers": wire_answers(),
			"usage": {
				"input_tokens": 2000,
				"input_tokens_details": { "cached_tokens": 1600, "cache_write_tokens": 100 },
				"output_tokens": 0, "total_tokens": 2000
			}
		}),
	)])
	.await;
	let mut luna = luna;
	luna.base_url = format!("{server}/v1");
	let result = classify(
		&luna,
		&context(),
		Some(&ClassifierOptions {
			api_key: Some(String::from("secret")),
			..ClassifierOptions::default()
		}),
	)
	.await;
	let usage = result.usage.unwrap();
	assert_eq!(
		(
			usage.input,
			usage.output,
			usage.cache_read,
			usage.cache_write,
			usage.total_tokens
		),
		(300.0, 0.0, 1600.0, 100.0, 2000.0)
	);
	assert!((usage.cost.total - 0.0002).abs() < 1e-12);
}

#[tokio::test]
async fn sends_images_and_rejects_too_many_before_sending() {
	let (server, captured) = start_mock_server(vec![MockResponse::json(
		200,
		serde_json::json!({ "answers": wire_answers() }),
	)])
	.await;
	let model = decision_model(&format!("{server}/v1"));
	let image = ImageContent {
		data: String::from("aW1hZ2U="),
		mime_type: String::from("image/png"),
	};
	let mut ctx = context();
	ctx.images = Some(vec![
		image.clone(),
		ImageContent {
			data: String::from("aW1hZ2U="),
			mime_type: String::from("image/jpeg"),
		},
	]);
	let result = classify(
		&model,
		&ctx,
		Some(&ClassifierOptions {
			api_key: Some(String::from("secret")),
			..ClassifierOptions::default()
		}),
	)
	.await;
	assert_eq!(result.stop_reason, ClassifierStopReason::Stop);
	let body = captured.lock().unwrap()[0].json();
	assert_eq!(
		body["input"],
		serde_json::json!([{
			"role": "user",
			"content": [
				{ "type": "input_text", "text": serde_json::to_string(&ctx.state).unwrap() },
				{ "type": "input_image", "image_url": "data:image/png;base64,aW1hZ2U=" },
				{ "type": "input_image", "image_url": "data:image/jpeg;base64,aW1hZ2U=" }
			]
		}])
	);

	let (server, captured) = start_mock_server(vec![]).await;
	let model = decision_model(&format!("{server}/v1"));
	let mut ctx = context();
	ctx.images = Some(vec![image; 129]);
	let result = classify(
		&model,
		&ctx,
		Some(&ClassifierOptions {
			api_key: Some(String::from("secret")),
			..ClassifierOptions::default()
		}),
	)
	.await;
	assert_eq!(result.stop_reason, ClassifierStopReason::Error);
	assert!(result.error_message.unwrap().contains("at most 128 images, got 129"));
	assert!(captured.lock().unwrap().is_empty());
}

#[tokio::test]
async fn refusal_missing_and_mistyped_answers() {
	let (server, _) = start_mock_server(vec![MockResponse::json(
		200,
		serde_json::json!({
			"answers": [
				wire_answers().as_array().unwrap()[0].clone(),
				wire_answers().as_array().unwrap()[1].clone(),
				{ "type": "refusal", "name": "approved" }
			],
			"usage": wire_usage()
		}),
	)])
	.await;
	let model = decision_model(&format!("{server}/v1"));
	let refused = classify(
		&model,
		&context(),
		Some(&ClassifierOptions {
			api_key: Some(String::from("secret")),
			..ClassifierOptions::default()
		}),
	)
	.await;
	assert_eq!(refused.stop_reason, ClassifierStopReason::Error);
	assert!(refused.answers.is_empty());
	assert_eq!(
		refused.error_message.as_deref(),
		Some("OpenAI Decisions refused to answer approved")
	);
	assert_eq!(refused.usage.unwrap().input, 164.0);

	let (server, _) = start_mock_server(vec![
		MockResponse::json(
			200,
			serde_json::json!({ "answers": [wire_answers().as_array().unwrap()[0].clone(), wire_answers().as_array().unwrap()[1].clone()] }),
		),
		MockResponse::json(
			200,
			serde_json::json!({ "answers": [
				wire_answers().as_array().unwrap()[0].clone(),
				wire_answers().as_array().unwrap()[1].clone(),
				{ "type": "score", "name": "approved" }
			] }),
		),
	])
	.await;
	let model = decision_model(&format!("{server}/v1"));
	let missing = classify(
		&model,
		&context(),
		Some(&ClassifierOptions {
			api_key: Some(String::from("secret")),
			..ClassifierOptions::default()
		}),
	)
	.await;
	assert!(
		missing
			.error_message
			.unwrap()
			.contains("did not return an answer for approved")
	);
	let mistyped = classify(
		&model,
		&context(),
		Some(&ClassifierOptions {
			api_key: Some(String::from("secret")),
			..ClassifierOptions::default()
		}),
	)
	.await;
	assert!(
		mistyped
			.error_message
			.unwrap()
			.contains("did not return a predicate answer for approved")
	);
}

#[tokio::test]
async fn preserves_prototype_sensitive_question_ids() {
	let (server, _) = start_mock_server(vec![MockResponse::json(
		200,
		serde_json::json!({ "answers": [{ "type": "predicate", "name": "__proto__", "probability": 0.75 }] }),
	)])
	.await;
	let model = decision_model(&format!("{server}/v1"));
	let context: ClassifierContext = serde_json::from_value(serde_json::json!({
		"state": {},
		"questions": {
			"__proto__": { "type": "bool", "instructions": "Is this true?", "criteria": { "true": "Yes", "false": "No" } }
		}
	}))
	.unwrap();
	let result = classify(
		&model,
		&context,
		Some(&ClassifierOptions {
			api_key: Some(String::from("secret")),
			..ClassifierOptions::default()
		}),
	)
	.await;
	assert_eq!(result.stop_reason, ClassifierStopReason::Stop);
	assert_eq!(
		result.answers.get("__proto__"),
		Some(&ClassifierAnswer::Bool { probability: 0.75 })
	);
}

#[tokio::test]
async fn gateway_timeout_fails_once_and_other_failures_follow_retry_rules() {
	let (server, captured) = start_mock_server(vec![
		MockResponse::text(504, "text/html", "<!DOCTYPE html><html>Gateway time-out</html>")
			.header("retry-after-ms", "0"),
	])
	.await;
	let model = decision_model(&format!("{server}/v1"));
	let result = classify(
		&model,
		&context(),
		Some(&ClassifierOptions {
			api_key: Some(String::from("secret")),
			..ClassifierOptions::default()
		}),
	)
	.await;
	assert_eq!(captured.lock().unwrap().len(), 1);
	assert_eq!(result.stop_reason, ClassifierStopReason::Error);
	let message = result.error_message.unwrap();
	assert!(message.contains("OpenAI Decisions error (504): the request timed out at the gateway"));
	assert!(!message.contains("<html>"));

	let (server, captured) = start_mock_server(vec![
		MockResponse::text(503, "text/plain", "busy").header("retry-after-ms", "0"),
		MockResponse::json(200, serde_json::json!({ "answers": wire_answers() })),
	])
	.await;
	let model = decision_model(&format!("{server}/v1"));
	let result = classify(
		&model,
		&context(),
		Some(&ClassifierOptions {
			api_key: Some(String::from("secret")),
			..ClassifierOptions::default()
		}),
	)
	.await;
	assert_eq!(captured.lock().unwrap().len(), 2);
	assert_eq!(result.stop_reason, ClassifierStopReason::Stop);

	let (server, _) = start_mock_server(vec![MockResponse::json(
		400,
		serde_json::json!({ "error": { "message": "Decision input exceeds the token limit.", "type": "invalid_request_error" } }),
	)])
	.await;
	let model = decision_model(&format!("{server}/v1"));
	let result = classify(
		&model,
		&context(),
		Some(&ClassifierOptions {
			api_key: Some(String::from("secret")),
			max_retries: Some(0),
			..ClassifierOptions::default()
		}),
	)
	.await;
	let message = result.error_message.unwrap();
	assert!(message.contains("OpenAI Decisions error (400)"));
	assert!(message.contains("Decision input exceeds the token limit."));
}

#[tokio::test]
async fn rejects_other_apis_and_missing_keys() {
	let (server, captured) = start_mock_server(vec![]).await;
	let mut other = decision_model(&format!("{server}/v1"));
	other.api = String::from("typesafe-system-one");
	let result = classify(
		&other,
		&context(),
		Some(&ClassifierOptions {
			api_key: Some(String::from("secret")),
			..ClassifierOptions::default()
		}),
	)
	.await;
	assert!(
		result
			.error_message
			.unwrap()
			.contains("Unsupported classifier API: typesafe-system-one")
	);
	let no_key = classify(&decision_model(&format!("{server}/v1")), &context(), None).await;
	assert!(
		no_key
			.error_message
			.unwrap()
			.contains("No API key for provider: openai")
	);
	assert!(captured.lock().unwrap().is_empty());
}
