//! Ports of the System One, Cloudflare, and pi-decision classifier tests (loopback HTTP only).

mod support;

use std::collections::BTreeMap;

use rusty_ai::api::typesafe_system_one::classify as classify_typesafe;
use rusty_ai::model_catalog::get_builtin_classifier_models;
use rusty_ai::model_schema::ModelCost;
use rusty_ai::models::Models;
use rusty_ai::providers::cloudflare_workers_ai::cloudflare_workers_ai_provider;
use rusty_ai::types::{
	ClassifierAnswer, ClassifierContext, ClassifierOptions, ClassifierQuestion, ClassifierStopReason, ImageContent,
	Model,
};
use support::{MockResponse, start_mock_server};

fn classifier_model(api: &str, provider: &str, id: &str, base_url: &str, input: Vec<&str>) -> Model {
	Model {
		id: id.to_string(),
		name: id.to_string(),
		api: api.to_string(),
		provider: provider.to_string(),
		base_url: base_url.to_string(),
		input: input
			.into_iter()
			.map(|value| match value {
				"image" => rusty_ai::model_schema::ModelInputModality::Image,
				_ => rusty_ai::model_schema::ModelInputModality::Text,
			})
			.collect(),
		cost: ModelCost::default(),
		model_type: Some(String::from("classifier")),
		context_window: 64000.0,
		max_tokens: 0.0,
		..Model::default()
	}
}

fn context() -> ClassifierContext {
	let mut criteria = BTreeMap::new();
	criteria.insert("success".to_string(), "Successful".to_string());
	criteria.insert("failure".to_string(), "Failed".to_string());
	let mut bool_criteria = BTreeMap::new();
	bool_criteria.insert("true".to_string(), "Approval".to_string());
	bool_criteria.insert("false".to_string(), "No approval".to_string());
	let mut questions = BTreeMap::new();
	questions.insert(
		"category".to_string(),
		ClassifierQuestion::Choice {
			instructions: String::from("Classify the message"),
			criteria,
		},
	);
	questions.insert(
		"satisfaction".to_string(),
		ClassifierQuestion::Score {
			instructions: String::from("Score satisfaction"),
			criteria: vec![String::from("low"), String::from("neutral"), String::from("high")],
		},
	);
	questions.insert(
		"approved".to_string(),
		ClassifierQuestion::Bool {
			instructions: String::from("Does the user approve?"),
			criteria: bool_criteria,
		},
	);
	let mut state = serde_json::Map::new();
	state.insert(
		"text".to_string(),
		serde_json::json!("The deployment succeeded, thank you."),
	);
	ClassifierContext {
		state,
		images: None,
		questions,
	}
}

fn wire_answers() -> serde_json::Value {
	serde_json::json!({
		"category": {
			"type": "choice",
			"choice": "success",
			"probabilities": { "success": 0.9, "failure": 0.1 },
			"confidence": 0.8
		},
		"satisfaction": { "type": "score", "score": 2, "confidence": 0.7 },
		"approved": { "type": "noul", "noul": 0.95 }
	})
}

#[tokio::test]
async fn typesafe_maps_bool_questions_and_answers_to_noul() {
	let (server, captured) = start_mock_server(vec![
		MockResponse::json(200, serde_json::json!({ "answers": wire_answers() })),
		MockResponse::json(
			200,
			serde_json::json!({
				"answers": wire_answers(),
				"usage": { "input_tokens": 308, "output_tokens": 23 }
			}),
		),
	])
	.await;
	let mut model = classifier_model(
		"typesafe-system-one",
		"typesafe",
		"jev-latest",
		&format!("{server}/v1/"),
		vec!["text"],
	);
	model.cost.input = 0.042;
	let context = context();
	let result = classify_typesafe(
		&model,
		&context,
		Some(&ClassifierOptions {
			api_key: Some(String::from("secret")),
			..ClassifierOptions::default()
		}),
	)
	.await;
	let request = captured.lock().unwrap()[0].clone();
	assert_eq!(request.path, "/v1/systemone");
	let body = request.json();
	assert_eq!(body["model"], "jev-latest");
	assert_eq!(body["questions"]["approved"]["type"], "noul");
	assert_eq!(body["questions"]["category"]["type"], "choice");
	assert!(body.get("temperature").is_none());
	assert_eq!(
		request.headers.get("authorization").map(String::as_str),
		Some("Bearer secret")
	);
	assert_eq!(result.stop_reason, ClassifierStopReason::Stop);
	assert_eq!(
		result.answers.get("approved"),
		Some(&ClassifierAnswer::Bool { probability: 0.95 })
	);
	assert_eq!(
		result.answers.get("satisfaction"),
		Some(&ClassifierAnswer::Score {
			score: 2.0,
			confidence: 0.7
		})
	);
	assert!(result.usage.is_none());

	let mut priced_model = model.clone();
	priced_model.cost.input = 0.042;
	let priced = classify_typesafe(
		&priced_model,
		&context,
		Some(&ClassifierOptions {
			api_key: Some(String::from("secret")),
			..ClassifierOptions::default()
		}),
	)
	.await;
	let usage = priced.usage.expect("usage");
	assert_eq!((usage.input, usage.output, usage.total_tokens), (308.0, 23.0, 331.0));
	assert!((usage.cost.total - 0.000012936).abs() < 1e-12);
}

#[tokio::test]
async fn typesafe_posts_openrouter_requests_to_its_endpoint_and_applies_reported_cost() {
	let (server, captured) = start_mock_server(vec![MockResponse::json(
		200,
		serde_json::json!({
			"model": "typesafe/jev-1.14-20261014",
			"answers": wire_answers(),
			"usage": {
				"input_tokens": 304,
				"output_tokens": 20,
				"cost": 0.000012768,
				"is_byok": false,
				"cost_details": {
					"upstream_inference_cost": 0.000012768,
					"upstream_inference_prompt_cost": 0.000012768,
					"upstream_inference_completions_cost": 0
				}
			},
			"id": "gen-dec-1"
		}),
	)])
	.await;
	let mut model = classifier_model(
		"typesafe-system-one",
		"openrouter",
		"typesafe/jev-1.13",
		&format!("{server}/api/v1"),
		vec!["text"],
	);
	model.cost.input = 0.042;
	let result = classify_typesafe(
		&model,
		&context(),
		Some(&ClassifierOptions {
			api_key: Some(String::from("secret")),
			..ClassifierOptions::default()
		}),
	)
	.await;
	assert_eq!(captured.lock().unwrap()[0].path, "/api/v1/systemone");
	assert_eq!(result.stop_reason, ClassifierStopReason::Stop);
	assert_eq!(result.response_id.as_deref(), Some("gen-dec-1"));
	let usage = result.usage.expect("usage");
	assert!((usage.cost.total - 0.000012768).abs() < 1e-12);
	assert_eq!(usage.cost.total_from_provider, Some(true));
}

#[tokio::test]
async fn typesafe_cost_rules_and_validation() {
	let openrouter = |server: &str| {
		let mut model = classifier_model(
			"typesafe-system-one",
			"openrouter",
			"typesafe/jev-1.13",
			&format!("{server}/api/v1"),
			vec!["text"],
		);
		model.cost.input = 0.042;
		model
	};
	let (server, _) = start_mock_server(vec![
		MockResponse::json(
			200,
			serde_json::json!({
				"id": "gen-2", "answers": wire_answers(),
				"usage": { "input_tokens": 308, "output_tokens": 23, "cost": 0.00002, "is_byok": false }
			}),
		),
		MockResponse::json(
			200,
			serde_json::json!({
				"id": "gen-3", "answers": wire_answers(),
				"usage": { "input_tokens": 308, "output_tokens": 23, "cost": 0.00002 }
			}),
		),
		MockResponse::json(
			200,
			serde_json::json!({
				"id": "gen-4", "answers": wire_answers(),
				"usage": { "input_tokens": 308, "output_tokens": 23, "cost": 0.000001,
					"is_byok": true, "cost_details": { "upstream_inference_cost": 0.00002,
					"upstream_inference_prompt_cost": 0.00002, "upstream_inference_completions_cost": 0 } }
			}),
		),
		MockResponse::json(
			200,
			serde_json::json!({
				"id": "gen-5", "answers": wire_answers(),
				"usage": { "input_tokens": 308, "output_tokens": 23, "cost": 0.00002, "is_byok": false }
			}),
		),
	])
	.await;
	let options = Some(ClassifierOptions {
		api_key: Some(String::from("secret")),
		..ClassifierOptions::default()
	});
	let openrouter_model = openrouter(&server);
	let billed = classify_typesafe(&openrouter_model, &context(), options.as_ref()).await;
	let bare = classify_typesafe(&openrouter_model, &context(), options.as_ref()).await;
	let byok = classify_typesafe(&openrouter_model, &context(), options.as_ref()).await;
	let native_model = classifier_model(
		"typesafe-system-one",
		"typesafe",
		"jev-latest",
		&format!("{server}/v1"),
		vec!["text"],
	);
	let native = classify_typesafe(&native_model, &context(), options.as_ref()).await;
	let billed_usage = billed.usage.unwrap();
	assert_eq!(billed_usage.cost.total_from_provider, Some(true));
	assert!((billed_usage.cost.total - 0.00002).abs() < 1e-12);
	let bare_usage = bare.usage.unwrap();
	assert!((bare_usage.cost.total - 0.000012936).abs() < 1e-12);
	assert_eq!(bare_usage.cost.total_from_provider, Some(false));
	assert!((byok.usage.unwrap().cost.total - 0.000021).abs() < 1e-12);
	assert_eq!(native.usage.unwrap().cost.total_from_provider, Some(false));

	let (server, captured) = start_mock_server(vec![]).await;
	let mut other = classifier_model(
		"typesafe-system-one",
		"typesafe",
		"jev",
		&format!("{server}/v1"),
		vec!["text"],
	);
	other.api = String::from("cloudflare-workers-ai-system-one");
	let result = classify_typesafe(
		&other,
		&context(),
		Some(&ClassifierOptions {
			api_key: Some(String::from("secret")),
			..ClassifierOptions::default()
		}),
	)
	.await;
	assert!(captured.lock().unwrap().is_empty());
	assert!(result.error_message.unwrap().contains("Unsupported classifier API"));
}

#[tokio::test]
async fn typesafe_images_assets_opt_in_header_and_errors() {
	let (server, captured) = start_mock_server(vec![
		MockResponse::json(200, serde_json::json!({ "answers": wire_answers() })),
		MockResponse::json(200, serde_json::json!({ "answers": wire_answers() })),
	])
	.await;
	let model = classifier_model(
		"typesafe-system-one",
		"typesafe",
		"jev-latest",
		&format!("{server}/v1"),
		vec!["text", "image"],
	);
	let mut context_images = context();
	context_images.images = Some(vec![
		ImageContent {
			data: String::from("cG5n"),
			mime_type: String::from("image/png"),
		},
		ImageContent {
			data: String::from("anBlZw=="),
			mime_type: String::from("image/jpeg"),
		},
	]);
	let options = Some(ClassifierOptions {
		api_key: Some(String::from("secret")),
		..ClassifierOptions::default()
	});
	let result = classify_typesafe(&model, &context_images, options.as_ref()).await;
	let without_images = classify_typesafe(&model, &context(), options.as_ref()).await;
	assert_eq!(result.stop_reason, ClassifierStopReason::Stop);
	assert_eq!(without_images.stop_reason, ClassifierStopReason::Stop);
	{
		let requests = captured.lock().unwrap();
		let body = requests[0].json();
		assert_eq!(
			body["state"],
			serde_json::json!(["<image-1>", "<image-2>", context().state])
		);
		assert_eq!(body["assets"]["<image-1>"]["format"], "png");
		assert_eq!(body["assets"]["<image-2>"]["format"], "jpeg");
		assert_eq!(
			requests[0]
				.headers
				.get("typesafe-danger-zone-images")
				.map(String::as_str),
			Some("true")
		);
		assert_eq!(requests[1].json()["state"], serde_json::json!(context().state));
		assert!(!requests[1].headers.contains_key("typesafe-danger-zone-images"));
	}

	let error = classify_typesafe(
		&model,
		&ClassifierContext {
			images: Some(vec![ImageContent {
				data: String::from("d2VicA=="),
				mime_type: String::from("image/webp"),
			}]),
			..context_images.clone()
		},
		None,
	)
	.await;
	assert!(error.error_message.unwrap().contains("accepts PNG and JPEG images"));

	let mut text_only = model.clone();
	text_only.input = vec![rusty_ai::model_schema::ModelInputModality::Text];
	let error = classify_typesafe(
		&text_only,
		&context_images,
		Some(&ClassifierOptions {
			api_key: Some(String::from("secret")),
			..ClassifierOptions::default()
		}),
	)
	.await;
	assert_eq!(
		error.error_message.as_deref(),
		Some("System One API does not support image input for jev-latest")
	);
}

#[tokio::test]
async fn typesafe_openrouter_images_use_state_image_urls() {
	let (server, captured) = start_mock_server(vec![MockResponse::json(
		200,
		serde_json::json!({ "answers": wire_answers() }),
	)])
	.await;
	let model = classifier_model(
		"typesafe-system-one",
		"openrouter",
		"typesafe/jev-1.13",
		&format!("{server}/api/v1"),
		vec!["text", "image"],
	);
	let mut ctx = context();
	ctx.images = Some(vec![ImageContent {
		data: String::from("cG5n"),
		mime_type: String::from("image/png"),
	}]);
	let result = classify_typesafe(
		&model,
		&ctx,
		Some(&ClassifierOptions {
			api_key: Some(String::from("secret")),
			..ClassifierOptions::default()
		}),
	)
	.await;
	assert_eq!(result.stop_reason, ClassifierStopReason::Stop);
	let requests = captured.lock().unwrap();
	let body = requests[0].json();
	assert_eq!(
		body["state"],
		serde_json::json!([
			{ "type": "image_url", "image_url": { "url": "data:image/png;base64,cG5n" } },
			context().state
		])
	);
	assert!(body.get("assets").is_none());
	assert!(body.get("images").is_none());
}

fn cloudflare_model(id: &str, _base_url: &str) -> Model {
	get_builtin_classifier_models("cloudflare-workers-ai")
		.into_iter()
		.find(|model| model.id == id)
		.expect("catalog model")
		.clone()
}

#[tokio::test]
async fn cloudflare_workers_ai_runs_jev_through_ai_run() {
	let (server, captured) = start_mock_server(vec![MockResponse::json(
		200,
		serde_json::json!({
			"result": {
				"state": "Completed",
				"result": {
					"model": "jev-1.13.0",
					"answers": {
						"category": { "type": "choice", "choice": "success",
							"confidence": 0.8, "probabilities": { "success": 0.9, "failure": 0.1 } },
						"satisfaction": { "type": "score", "score": 2, "confidence": 0.7 },
						"approved": { "type": "noul", "noul": 0.95 }
					},
					"usage": { "input_tokens": 426, "output_tokens": 73 }
				}
			},
			"success": true,
			"errors": []
		}),
	)])
	.await;
	let mut jev = cloudflare_model("typesafe/jev", "");
	jev.base_url = format!("{server}/accounts/{{CLOUDFLARE_ACCOUNT_ID}}/ai");
	let mut models = Models::new();
	models.set_provider(cloudflare_workers_ai_provider());
	let mut env = BTreeMap::new();
	env.insert(String::from("CLOUDFLARE_ACCOUNT_ID"), String::from("account-id"));
	let result = models
		.classify(
			&jev,
			&context(),
			Some(rusty_ai::types::ClassifierOptions {
				api_key: Some(String::from("cf-key")),
				env: Some(env),
				..rusty_ai::types::ClassifierOptions::default()
			}),
		)
		.await;
	assert_eq!(result.stop_reason, ClassifierStopReason::Stop);
	assert_eq!(captured.lock().unwrap()[0].path, "/accounts/account-id/ai/run");
	let request = captured.lock().unwrap()[0].clone();
	assert_eq!(
		request.headers.get("authorization").map(String::as_str),
		Some("Bearer cf-key")
	);
	let body = request.json();
	assert_eq!(body["model"], "typesafe/jev");
	assert_eq!(body["input"]["questions"]["approved"]["type"], "noul");
	assert_eq!(
		result.answers.get("approved"),
		Some(&ClassifierAnswer::Bool { probability: 0.95 })
	);
	let usage = result.usage.expect("usage");
	assert_eq!((usage.input, usage.output, usage.total_tokens), (426.0, 73.0, 499.0));
}

#[tokio::test]
async fn cloudflare_workers_ai_clef_direct_output_and_images() {
	let (server, captured) = start_mock_server(vec![
		MockResponse::json(
			200,
			serde_json::json!({
				"result": {
					"model": "clef",
					"answers": {
						"category": { "type": "choice", "choice": "success",
							"confidence": 0.8, "probabilities": { "success": 0.9, "failure": 0.1 } },
						"satisfaction": { "type": "score", "score": 2, "confidence": 0.7 },
						"approved": { "type": "noul", "noul": 0.99 }
					},
					"usage": { "input_tokens": 222, "output_tokens": 0 }
				},
				"success": true,
				"errors": []
			}),
		),
		MockResponse::json(
			200,
			serde_json::json!({
				"result": {
					"model": "clef",
					"answers": {
						"category": { "type": "choice", "choice": "success",
							"confidence": 0.8, "probabilities": { "success": 0.9, "failure": 0.1 } },
						"satisfaction": { "type": "score", "score": 2, "confidence": 0.7 },
						"approved": { "type": "noul", "noul": 0.99 }
					}
				},
				"success": true,
				"errors": []
			}),
		),
	])
	.await;
	let mut clef = cloudflare_model("@cf/cloudflare/clef", "");
	clef.base_url = format!("{server}/accounts/{{CLOUDFLARE_ACCOUNT_ID}}/ai");
	let mut models = Models::new();
	models.set_provider(cloudflare_workers_ai_provider());
	let mut env = BTreeMap::new();
	env.insert(String::from("CLOUDFLARE_ACCOUNT_ID"), String::from("account-id"));
	let options = Some(rusty_ai::types::ClassifierOptions {
		api_key: Some(String::from("cf-key")),
		env: Some(env),
		..rusty_ai::types::ClassifierOptions::default()
	});
	let result = models.classify(&clef, &context(), options.clone()).await;
	assert_eq!(result.stop_reason, ClassifierStopReason::Stop);
	let mut with_images = context();
	with_images.images = Some(vec![ImageContent {
		data: String::from("cG5n"),
		mime_type: String::from("image/png"),
	}]);
	let image_result = models.classify(&clef, &with_images, options.clone()).await;
	assert_eq!(image_result.stop_reason, ClassifierStopReason::Stop);
	{
		let requests = captured.lock().unwrap();
		let image_body = requests[1].json();
		assert_eq!(
			image_body["input"]["images"],
			serde_json::json!(["data:image/png;base64,cG5n"])
		);
		assert!(!requests[1].headers.contains_key("typesafe-danger-zone-images"));
	}

	let mut custom = cloudflare_model("typesafe/jev", "");
	custom.base_url = format!("{server}/accounts/{{CLOUDFLARE_ACCOUNT_ID}}/ai");
	custom.compat = Some(rusty_ai::model_schema::ModelCompat {
		image_input: Some(String::from("images")),
		..Default::default()
	});
	let (server2, captured2) = start_mock_server(vec![MockResponse::json(
		200,
		serde_json::json!({ "result": { "answers": wire_answers() }, "success": true, "errors": [] }),
	)])
	.await;
	custom.base_url = format!("{server2}/accounts/{{CLOUDFLARE_ACCOUNT_ID}}/ai");
	let mut env = BTreeMap::new();
	env.insert(String::from("CLOUDFLARE_ACCOUNT_ID"), String::from("account-id"));
	let result = models
		.classify(
			&custom,
			&with_images,
			Some(rusty_ai::types::ClassifierOptions {
				api_key: Some(String::from("cf-key")),
				env: Some(env),
				..rusty_ai::types::ClassifierOptions::default()
			}),
		)
		.await;
	assert_eq!(result.stop_reason, ClassifierStopReason::Stop);
	let body = captured2.lock().unwrap()[0].json();
	assert!(body["input"].get("images").is_some());
	assert!(body["input"].get("assets").is_none());
}

#[tokio::test]
async fn cloudflare_reports_envelope_errors_and_incomplete_runs() {
	let (server, _) = start_mock_server(vec![
		MockResponse::json(
			200,
			serde_json::json!({ "success": false, "errors": [{ "code": 5007, "message": "No such model" }], "result": null }),
		),
		MockResponse::json(
			200,
			serde_json::json!({ "result": { "state": "Queued", "result": null }, "success": true, "errors": [] }),
		),
	])
	.await;
	let mut jev = cloudflare_model("typesafe/jev", "");
	jev.base_url = format!("{server}/accounts/{{CLOUDFLARE_ACCOUNT_ID}}/ai");
	let mut models = Models::new();
	models.set_provider(cloudflare_workers_ai_provider());
	let mut env = BTreeMap::new();
	env.insert(String::from("CLOUDFLARE_ACCOUNT_ID"), String::from("account-id"));
	let options = Some(rusty_ai::types::ClassifierOptions {
		api_key: Some(String::from("cf-key")),
		env: Some(env),
		..rusty_ai::types::ClassifierOptions::default()
	});
	let error = models.classify(&jev, &context(), options.clone()).await;
	assert!(
		error
			.error_message
			.unwrap()
			.contains("Cloudflare Workers AI error: No such model")
	);
	let pending = models.classify(&jev, &context(), options.clone()).await;
	assert!(
		pending
			.error_message
			.unwrap()
			.contains("run did not complete (state: Queued)")
	);
}

#[tokio::test]
async fn cloudflare_rejects_images_over_clef_limit_before_sending() {
	let (server, captured) = start_mock_server(vec![]).await;
	let mut clef = cloudflare_model("@cf/cloudflare/clef", "");
	clef.base_url = format!("{server}/accounts/{{CLOUDFLARE_ACCOUNT_ID}}/ai");
	let mut models = Models::new();
	models.set_provider(cloudflare_workers_ai_provider());
	let mut env = BTreeMap::new();
	env.insert(String::from("CLOUDFLARE_ACCOUNT_ID"), String::from("account-id"));
	let mut ctx = context();
	ctx.images = Some(vec![
		ImageContent {
			data: String::from("cG5n"),
			mime_type: String::from("image/png"),
		};
		5
	]);
	let result = models
		.classify(
			&clef,
			&ctx,
			Some(rusty_ai::types::ClassifierOptions {
				api_key: Some(String::from("cf-key")),
				env: Some(env),
				..rusty_ai::types::ClassifierOptions::default()
			}),
		)
		.await;
	assert_eq!(
		result.error_message.as_deref(),
		Some("Cloudflare Workers AI accepts at most 4 images for @cf/cloudflare/clef, got 5")
	);
	assert!(captured.lock().unwrap().is_empty());
}

#[tokio::test]
async fn pi_decision_roundtrips_and_validates() {
	let (server, captured) = start_mock_server(vec![MockResponse::json(
		200,
		serde_json::json!({
			"answers": {
				"category": { "type": "choice", "choice": "success",
					"probabilities": { "success": 0.9, "failure": 0.1 }, "confidence": 0.8 },
				"satisfaction": { "type": "score", "score": 2, "confidence": 0.7 },
				"approved": { "type": "bool", "probability": 0.95 }
			},
			"responseId": "dec-1",
			"usage": { "input": 10, "output": 5, "totalTokens": 15, "cost": { "total": 0.25, "input": 0.1, "output": 0.1, "cacheRead": 0, "cacheWrite": 0 } }
		}),
	)])
	.await;
	let mut model = classifier_model(
		"pi-decision",
		"radius",
		"model-decision",
		&format!("{server}/v1"),
		vec!["text", "image"],
	);
	let result = rusty_ai::api::pi_decision::classify(
		&model,
		&context(),
		Some(&ClassifierOptions {
			api_key: Some(String::from("secret")),
			session_id: Some(String::from("session-1")),
			..ClassifierOptions::default()
		}),
	)
	.await;
	assert_eq!(result.stop_reason, ClassifierStopReason::Stop);
	assert_eq!(result.response_id.as_deref(), Some("dec-1"));
	assert_eq!(captured.lock().unwrap()[0].path, "/v1/decision");
	let body = captured.lock().unwrap()[0].json();
	assert_eq!(body["model"], "model-decision");
	assert_eq!(body["context"]["state"], serde_json::json!(context().state));
	assert_eq!(body["options"]["sessionId"], "session-1");
	assert_eq!(
		result.answers.get("approved"),
		Some(&ClassifierAnswer::Bool { probability: 0.95 })
	);
	let usage = result.usage.expect("usage");
	assert_eq!(usage.cost.total, 0.25);
	assert_eq!(usage.cost.total_from_provider, None);

	let (server2, _) = start_mock_server(vec![MockResponse::json(
		200,
		serde_json::json!({
			"answers": {
				"category": { "type": "choice", "choice": "success",
					"probabilities": { "success": 0.9, "unknown": 0.1 }, "confidence": 0.8 },
				"satisfaction": { "type": "score", "score": 2, "confidence": 0.7 },
				"approved": { "type": "bool", "probability": 0.95 }
			}
		}),
	)])
	.await;
	model.base_url = format!("{server2}/v1");
	let invalid = rusty_ai::api::pi_decision::classify(
		&model,
		&context(),
		Some(&ClassifierOptions {
			api_key: Some(String::from("secret")),
			..ClassifierOptions::default()
		}),
	)
	.await;
	assert!(
		invalid
			.error_message
			.unwrap()
			.contains("unknown choice \"unknown\" in probabilities for category")
	);

	let mut text_only = model.clone();
	text_only.input = vec![rusty_ai::model_schema::ModelInputModality::Text];
	let mut with_images = context();
	with_images.images = Some(vec![ImageContent {
		data: String::from("aW1hZ2U="),
		mime_type: String::from("image/png"),
	}]);
	let error = rusty_ai::api::pi_decision::classify(&text_only, &with_images, None).await;
	assert_eq!(
		error.error_message.as_deref(),
		Some("Pi Decision model model-decision does not support image input")
	);
}
