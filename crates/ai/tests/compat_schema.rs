//! Port of \`compat-schema.test.ts\` and small lazy wrapper checks.

use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use rusty_ai::api::lazy::{LazyApiCapabilities, lazy_api};
use rusty_ai::providers::cloudflare_stream::cloudflare_streams;
use rusty_ai::providers::compat_schema::{
	anthropic_messages_compat_schema, bedrock_compat_schema, open_ai_completions_compat_schema,
	open_ai_responses_compat_schema, provider_compat_schema,
};
use rusty_ai::types::{
	AssistantMessage, AssistantMessageEvent, DeferredFetchOptions, DeferredHandle, DoneReason, Model, ProviderStreams,
	SimpleStreamOptions, StopReason, StreamOptions, TranscriptContext,
};
use rusty_ai::utils::event_stream::create_assistant_message_event_stream;
use rusty_ai::utils::transcript::normalize_context;
use serde_json::{Map, Value};
use std::collections::BTreeMap;

fn defaults(schema: &Value) -> Map<String, Value> {
	schema["properties"]
		.as_object()
		.unwrap()
		.iter()
		.filter_map(|(name, property)| property.get("default").map(|default| (name.clone(), default.clone())))
		.collect()
}

fn message(model: &Model) -> AssistantMessage {
	AssistantMessage {
		role: String::from("assistant"),
		content: Vec::new(),
		api: model.api.clone(),
		provider: model.provider.clone(),
		model: model.id.clone(),
		usage: rusty_ai::types::Usage::zero(),
		stop_reason: StopReason::Stop,
		timestamp: 1,
		..AssistantMessage::default()
	}
}

fn done_stream(model: &Model) -> rusty_ai::utils::event_stream::AssistantMessageEventStream {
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

#[test]
fn compatibility_schemas_preserve_api_specific_defaults() {
	let completions = defaults(&open_ai_completions_compat_schema());
	assert!(!completions.contains_key("thinkingFormat"));
	assert!(!completions.contains_key("supportsLongCacheRetention"));
	let responses = defaults(&open_ai_responses_compat_schema());
	assert_eq!(responses.get("supportsDeveloperRole"), Some(&Value::Bool(true)));
	let anthropic = defaults(&anthropic_messages_compat_schema());
	assert!(!anthropic.contains_key("sendSessionAffinityHeaders"));
	assert_eq!(anthropic.get("supportsLongCacheRetention"), Some(&Value::Bool(true)));
	let bedrock = defaults(&bedrock_compat_schema());
	assert_eq!(bedrock.get("supportsStrictMode"), Some(&Value::Bool(false)));

	let provider = defaults(&provider_compat_schema());
	assert!(!provider.contains_key("supportsDeveloperRole"));
	assert!(!provider.contains_key("sendSessionAffinityHeaders"));
	assert!(!provider.contains_key("supportsLongCacheRetention"));
	assert!(!provider.contains_key("supportsStrictMode"));
	let schema = provider_compat_schema();
	assert_eq!(schema["properties"]["supportsStore"]["type"], "boolean");
	assert_eq!(
		schema["properties"]["sessionAffinityFormat"]["anyOf"]
			.as_array()
			.unwrap()
			.len(),
		3
	);
	assert_eq!(schema["additionalProperties"], true);
}

#[test]
fn cloudflare_streams_materialize_placeholders_from_env() {
	let captured = Arc::new(Mutex::new(Vec::new()));
	let captured_stream = captured.clone();
	let captured_simple = captured.clone();
	let streams = ProviderStreams {
		stream: Arc::new(move |model, _context, _options| {
			captured_stream.lock().unwrap().push(model.base_url.clone());
			done_stream(model)
		}),
		stream_simple: Arc::new(move |model, _context, _options| {
			captured_simple.lock().unwrap().push(model.base_url.clone());
			done_stream(model)
		}),
		fetch_deferred: None,
		cancel_deferred: None,
	};
	let model = Model {
		id: String::from("model"),
		name: String::from("model"),
		api: String::from("openai-completions"),
		provider: String::from("cloudflare-ai-gateway"),
		base_url: String::from(
			"https://gateway.ai.cloudflare.com/v1/{CLOUDFLARE_ACCOUNT_ID}/{CLOUDFLARE_GATEWAY_ID}/openai",
		),
		..Model::default()
	};
	let context = normalize_context(&rusty_ai::types::Context::default());
	let mut env = BTreeMap::new();
	env.insert(String::from("CLOUDFLARE_ACCOUNT_ID"), String::from("account"));
	env.insert(String::from("CLOUDFLARE_GATEWAY_ID"), String::from("gateway"));
	let wrapped = cloudflare_streams(streams.clone());
	(wrapped.stream)(
		&model,
		&context,
		StreamOptions {
			env: Some(env.clone()),
			..StreamOptions::default()
		},
	);
	(wrapped.stream_simple)(
		&model,
		&context,
		SimpleStreamOptions {
			stream: StreamOptions {
				env: Some(env),
				..StreamOptions::default()
			},
			..SimpleStreamOptions::default()
		},
	);
	(wrapped.stream_simple)(
		&model,
		&context,
		SimpleStreamOptions {
			stream: StreamOptions {
				env: Some(BTreeMap::new()),
				..StreamOptions::default()
			},
			..SimpleStreamOptions::default()
		},
	);
	assert_eq!(
		captured.lock().unwrap().as_slice(),
		[
			"https://gateway.ai.cloudflare.com/v1/account/gateway/openai",
			"https://gateway.ai.cloudflare.com/v1/account/gateway/openai",
			model.base_url.as_str()
		]
	);
}

#[tokio::test]
async fn lazy_api_declares_only_requested_deferred_capabilities() {
	let loads = Arc::new(AtomicUsize::new(0));
	let loads_for_load = loads.clone();
	let inner = ProviderStreams {
		stream: Arc::new(|model, _context, _options| done_stream(model)),
		stream_simple: Arc::new(|model, _context, _options| done_stream(model)),
		fetch_deferred: Some(Arc::new(|model, _handle, _options| done_stream(model))),
		cancel_deferred: None,
	};
	let api = lazy_api(
		move || {
			let loads = loads_for_load.clone();
			let inner = inner.clone();
			async move {
				loads.fetch_add(1, Ordering::SeqCst);
				Ok(inner)
			}
		},
		LazyApiCapabilities {
			fetch_deferred: true,
			cancel_deferred: false,
		},
	);
	let model = Model {
		id: String::from("model"),
		name: String::from("model"),
		api: String::from("api-a"),
		provider: String::from("mixed"),
		base_url: String::from("https://example.test/v1"),
		..Model::default()
	};
	assert_eq!(loads.load(Ordering::SeqCst), 0);
	assert!(api.cancel_deferred.is_none());
	let stream = (api.fetch_deferred.unwrap())(&model, &DeferredHandle::default(), DeferredFetchOptions::default());
	assert_eq!(stream.result().await.stop_reason, StopReason::Stop);
	assert_eq!(loads.load(Ordering::SeqCst), 1);
	let _ = TranscriptContext::default();
}
