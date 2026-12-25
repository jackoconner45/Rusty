//! Faux provider streaming and catalog loader tests.

use std::sync::Arc;

use rusty_ai::model_schema::ModelThinkingLevel;
use rusty_ai::models::{Models, calculate_cost, clamp_thinking_level, get_supported_thinking_levels};
use rusty_ai::providers::faux::{
	FauxMessageOptions, FauxProviderOptions, FauxResponseStep, faux_assistant_message, faux_provider, faux_text,
	faux_thinking, faux_tool_call,
};
use rusty_ai::types::{
	AssistantMessageEvent, ContentBlock, Context, Message, SimpleStreamOptions, StopReason, Usage, UserMessage,
};
use rusty_ai::utils::event_stream::AssistantMessageEventStream;

async fn collect(
	mut stream: AssistantMessageEventStream,
) -> (Vec<AssistantMessageEvent>, rusty_ai::types::AssistantMessage) {
	let mut events = Vec::new();
	while let Some(event) = stream.next().await {
		events.push(event);
	}
	(events, stream.result().await)
}

fn user(text: &str) -> Context {
	Context {
		messages: vec![Message::User(UserMessage {
			role: String::from("user"),
			content: text.into(),
			timestamp: 1,
		})],
		..Context::default()
	}
}

#[test]
fn catalog_loads_reference_json() {
	let catalog = rusty_ai::model_catalog::builtin_catalog();
	assert!(catalog.chat.len() > 20);
	let model = rusty_ai::model_catalog::get_builtin_model("anthropic", "claude-fable-5").expect("catalog model");
	assert_eq!(model.name, "Claude Fable 5");
	assert_eq!(model.cost.input, 10.0);
	assert_eq!(model.context_window, 1_000_000.0);
	assert_eq!(model.max_tokens, 128_000.0);
	assert!(model.reasoning);
	assert_eq!(model.prompt_cache.as_ref().and_then(|cache| cache.short), Some(300.0));
	let compat = model.compat.as_ref().expect("compat");
	assert_eq!(compat.force_adaptive_thinking, Some(true));
	assert_eq!(compat.allowed_fallback_models.as_ref().map(Vec::len), Some(2));
	assert!(rusty_ai::model_catalog::get_builtin_model("anthropic", "nope").is_none());
	let levels = get_supported_thinking_levels(model);
	assert!(levels.contains(&ModelThinkingLevel::Xhigh));
	assert_eq!(
		clamp_thinking_level(model, ModelThinkingLevel::Medium),
		ModelThinkingLevel::Medium
	);
}

#[test]
fn cost_calculation_uses_tiers_and_long_cache_writes() {
	let mut model = rusty_ai::model_catalog::get_builtin_model("anthropic", "claude-fable-5")
		.unwrap()
		.clone();
	let mut usage = Usage {
		input: 1_000_000.0,
		output: 0.0,
		cache_read: 2_000_000.0,
		cache_write: 200_000.0,
		cache_write1h: Some(100_000.0),
		total_tokens: 3_200_000.0,
		..Usage::zero()
	};
	calculate_cost(&model, &mut usage);
	assert!((usage.cost.input - 10.0).abs() < 1e-9);
	assert!((usage.cost.cache_read - 2.0).abs() < 1e-9);
	// 100k short writes at 12.5/M + 100k long writes at 2x input (10/M).
	assert!((usage.cost.cache_write - 3.25).abs() < 1e-9);
	assert_eq!(usage.cost.total_from_provider, Some(false));

	model.cost.tiers = Some(vec![rusty_ai::model_schema::ModelCostTier {
		input_tokens_above: 500_000.0,
		input: 20.0,
		output: 100.0,
		cache_read: 2.0,
		cache_write: 25.0,
	}]);
	let mut usage = Usage {
		input: 1_000_000.0,
		total_tokens: 1_000_000.0,
		..Usage::zero()
	};
	calculate_cost(&model, &mut usage);
	assert!((usage.cost.input - 20.0).abs() < 1e-9);
}

#[tokio::test]
async fn faux_streams_text_deltas_and_estimates_usage() {
	let faux = faux_provider(FauxProviderOptions::default());
	let model = faux.get_model();
	faux.set_responses(vec![FauxResponseStep::Message(faux_assistant_message(
		vec![faux_text("Hello faux")],
		FauxMessageOptions::default(),
	))]);
	let mut stream = faux.stream(
		&model,
		rusty_ai::utils::transcript::normalize_context(&user("hi")),
		None,
	);
	let mut text = String::new();
	let mut saw_start = false;
	let mut saw_end = false;
	while let Some(event) = stream.next().await {
		match event {
			AssistantMessageEvent::Start { .. } => saw_start = true,
			AssistantMessageEvent::TextDelta { delta, .. } => text.push_str(&delta),
			AssistantMessageEvent::TextEnd { content, .. } => {
				assert_eq!(content, "Hello faux");
				saw_end = true;
			}
			_ => {}
		}
	}
	let message = stream.result().await;
	assert!(saw_start && saw_end);
	assert_eq!(text, "Hello faux");
	assert_eq!(message.stop_reason, StopReason::Stop);
	assert_eq!(message.content.len(), 1);
	assert!(message.usage.input > 0.0);
	assert!(message.usage.output > 0.0);
	assert_eq!(faux.state().call_count, 1);
}

#[tokio::test]
async fn faux_streams_thinking_and_tool_calls() {
	let faux = faux_provider(FauxProviderOptions::default());
	let model = faux.get_model();
	let tool_call = faux_tool_call(
		"read_file",
		serde_json::json!({ "path": "a.txt" }).as_object().cloned().unwrap(),
		Some("t1".into()),
	);
	faux.set_responses(vec![FauxResponseStep::Message(faux_assistant_message(
		vec![faux_thinking("Considering."), faux_text("Reading."), tool_call.clone()],
		FauxMessageOptions {
			stop_reason: Some(StopReason::ToolUse),
			..FauxMessageOptions::default()
		},
	))]);
	let (events, message) = collect(faux.stream(
		&model,
		rusty_ai::utils::transcript::normalize_context(&user("go")),
		None,
	))
	.await;
	let mut tool_delta = String::new();
	for event in &events {
		if let AssistantMessageEvent::ToolcallDelta { delta, .. } = event {
			tool_delta.push_str(delta);
		}
	}
	assert_eq!(
		serde_json::from_str::<serde_json::Value>(&tool_delta).unwrap()["path"],
		"a.txt"
	);
	assert_eq!(message.stop_reason, StopReason::ToolUse);
	match &message.content[2] {
		ContentBlock::ToolCall(call) => {
			assert_eq!(call.id, "t1");
			assert_eq!(call.arguments["path"], "a.txt");
		}
		other => panic!("expected tool call, got {other:?}"),
	}
}

#[tokio::test]
async fn faux_reports_missing_script_as_error_but_resolves_result() {
	let faux = faux_provider(FauxProviderOptions::default());
	let model = faux.get_model();
	let (events, message) = collect(faux.stream(
		&model,
		rusty_ai::utils::transcript::normalize_context(&user("hi")),
		None,
	))
	.await;
	assert!(
		events
			.iter()
			.any(|event| matches!(event, AssistantMessageEvent::Error { .. }))
	);
	assert_eq!(message.stop_reason, StopReason::Error);
	assert!(message.error_message.unwrap().contains("No more faux responses queued"));
}

#[tokio::test]
async fn faux_abort_mid_stream() {
	let faux = faux_provider(FauxProviderOptions {
		tokens_per_second: Some(5.0),
		..FauxProviderOptions::default()
	});
	let model = faux.get_model();
	faux.set_responses(vec![FauxResponseStep::Message(faux_assistant_message(
		vec![faux_text("a long message that will not finish")],
		FauxMessageOptions::default(),
	))]);
	let cancel = tokio_util::sync::CancellationToken::new();
	let options = SimpleStreamOptions {
		stream: rusty_ai::types::StreamOptions {
			cancel: Some(cancel.clone()),
			..Default::default()
		},
		..SimpleStreamOptions::default()
	};
	let mut stream = faux.stream(
		&model,
		rusty_ai::utils::transcript::normalize_context(&user("hi")),
		Some(options),
	);
	// Cancel after the first delta.
	let mut events = Vec::new();
	while let Some(event) = stream.next().await {
		let is_delta = matches!(event, AssistantMessageEvent::TextDelta { .. });
		events.push(event);
		if is_delta {
			cancel.cancel();
		}
	}
	let message = stream.result().await;
	assert_eq!(message.stop_reason, StopReason::Aborted);
	assert!(
		events
			.iter()
			.any(|event| matches!(event, AssistantMessageEvent::Error { .. }))
	);
}

#[tokio::test]
async fn faux_session_cache_reads_common_prefix() {
	let faux = faux_provider(FauxProviderOptions::default());
	let model = faux.get_model();
	faux.set_responses(vec![
		FauxResponseStep::Message(faux_assistant_message(
			vec![faux_text("first")],
			FauxMessageOptions::default(),
		)),
		FauxResponseStep::Message(faux_assistant_message(
			vec![faux_text("second")],
			FauxMessageOptions::default(),
		)),
	]);
	let context = user("hi");
	let options = SimpleStreamOptions {
		stream: rusty_ai::types::StreamOptions {
			session_id: Some(String::from("s1")),
			cache_retention: Some(rusty_ai::model_schema::CacheRetention::Short),
			..Default::default()
		},
		..SimpleStreamOptions::default()
	};
	let transcript = rusty_ai::utils::transcript::normalize_context(&context);
	let (_, first) = collect(faux.stream(&model, transcript.clone(), Some(options.clone()))).await;
	let (_, second) = collect(faux.stream(&model, transcript, Some(options))).await;
	assert_eq!(first.usage.input, 0.0);
	assert!(first.usage.cache_write > 0.0);
	assert!(second.usage.cache_read > 0.0);
	assert_eq!(second.usage.input, 0.0);
}

#[tokio::test]
async fn models_registry_dispatches_to_faux() {
	let faux = faux_provider(FauxProviderOptions::default());
	let model = faux.get_model();
	faux.set_responses(vec![FauxResponseStep::Message(faux_assistant_message(
		vec![faux_text("via registry")],
		FauxMessageOptions::default(),
	))]);
	let mut models = Models::new();
	models.set_provider(Arc::new(faux.provider()));
	let message = models.complete(&model, user("hi"), None).await;
	assert_eq!(message.content, vec![faux_text("via registry")]);
	assert_eq!(models.get_models(Some("faux")).len(), 1);
}
