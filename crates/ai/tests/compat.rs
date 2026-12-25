//! Port of \`compat-env.test.ts\` and compat registry smoke tests.

use std::sync::{Arc, Mutex};

use rusty_ai::compat::{
	ApiProvider, complete, get_api_provider, register_api_provider, register_faux_provider, reset_api_providers,
	stream_simple,
};
use rusty_ai::providers::faux::{
	FauxMessageOptions, FauxProviderOptions, FauxResponseStep, faux_assistant_message, faux_text,
};
use rusty_ai::types::{
	AssistantMessage, AssistantMessageEvent, Context, DoneReason, Message, Model, SimpleStreamOptions, StopReason,
	StreamOptions, UserMessage,
};
use rusty_ai::utils::event_stream::create_assistant_message_event_stream;

fn context() -> Context {
	Context {
		messages: vec![Message::User(UserMessage {
			role: String::from("user"),
			content: String::from("hi").into(),
			timestamp: 1,
		})],
		..Context::default()
	}
}

fn model() -> Model {
	Model {
		id: String::from("test-model"),
		name: String::from("Test Model"),
		api: String::from("openai-responses"),
		provider: String::from("custom-openai"),
		base_url: String::from("https://example.test/v1"),
		context_window: 128000.0,
		max_tokens: 4096.0,
		..Model::default()
	}
}

fn message(model: &Model) -> AssistantMessage {
	AssistantMessage {
		role: String::from("assistant"),
		content: vec![faux_text("ok")],
		api: model.api.clone(),
		provider: model.provider.clone(),
		model: model.id.clone(),
		usage: rusty_ai::types::Usage::zero(),
		stop_reason: StopReason::Stop,
		timestamp: 1,
		..AssistantMessage::default()
	}
}

fn respond(model: &Model) -> rusty_ai::utils::event_stream::AssistantMessageEventStream {
	let (mut sender, stream) = create_assistant_message_event_stream();
	let output = message(model);
	sender.push(AssistantMessageEvent::Start {
		partial: output.clone(),
	});
	sender.push(AssistantMessageEvent::Done {
		reason: DoneReason::Stop,
		message: output.clone(),
	});
	sender.end(Some(output));
	stream
}

#[tokio::test]
async fn compat_dispatches_unknown_providers_through_api_registry_and_resets() {
	let captured_api_key: Arc<Mutex<Option<String>>> = Arc::new(Mutex::new(None));
	let captured_stream = captured_api_key.clone();
	let captured_simple = captured_api_key.clone();
	register_api_provider(ApiProvider {
		api: String::from("openai-responses"),
		stream: Arc::new(move |model, _context, options| {
			*captured_stream.lock().unwrap() = options.api_key.clone();
			respond(model)
		}),
		stream_simple: Arc::new(move |model, _context, options| {
			*captured_simple.lock().unwrap() = options.stream.api_key.clone();
			respond(model)
		}),
	});
	let result = complete(
		&model(),
		context(),
		Some(StreamOptions {
			api_key: Some(String::from("request-key")),
			..StreamOptions::default()
		}),
	)
	.await;
	assert_eq!(result.stop_reason, StopReason::Stop);
	assert_eq!(captured_api_key.lock().unwrap().as_deref(), Some("request-key"));

	reset_api_providers();
	let builtin = get_api_provider("openai-responses").expect("builtin provider");
	assert_eq!(builtin.api, "openai-responses");
	assert!(get_api_provider("anthropic-messages").is_some());
}

#[test]
fn compat_catalog_aliases() {
	assert_eq!(
		rusty_ai::compat::get_model("anthropic", "claude-haiku-4-5").map(|model| model.id.clone()),
		Some(String::from("claude-haiku-4-5"))
	);
	assert!(!rusty_ai::compat::get_models("anthropic").is_empty());
	assert!(rusty_ai::compat::get_providers().contains(&"anthropic"));
}

#[tokio::test]
async fn compat_register_faux_provider_streams_and_unregisters() {
	let registration = register_faux_provider(FauxProviderOptions::default());
	assert!(get_api_provider(&registration.api).is_some());
	registration.set_responses(vec![FauxResponseStep::Message(faux_assistant_message(
		vec![faux_text("from compat")],
		FauxMessageOptions::default(),
	))]);
	let model = registration.get_model();
	let message = rusty_ai::compat::complete_simple(&model, context(), Some(SimpleStreamOptions::default())).await;
	assert_eq!(message.stop_reason, StopReason::Stop);
	assert_eq!(message.content, vec![faux_text("from compat")]);
	assert_eq!(registration.state().call_count, 1);
	registration.unregister();
	assert!(get_api_provider(&registration.api).is_none());
	let _ = stream_simple;
}
