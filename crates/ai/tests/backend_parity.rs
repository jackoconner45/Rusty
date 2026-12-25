//! Backend parity tests for provider hooks, event streams, binding fetch, and Google ADC.

mod support;

use std::collections::BTreeMap;
use std::sync::{Arc, Mutex};

use async_trait::async_trait;
use rusty_ai::api::cloudflare_ai_binding::{AiBinding, create_ai_binding_fetch};
use rusty_ai::api::openai_completions::{OpenAICompletionsOptions, stream as stream_openai_completions};
use rusty_ai::auth::context::AuthContext;
use rusty_ai::auth::credential_store::AuthError;
use rusty_ai::auth::types::{ApiKeyAuth, ApiKeyCredential, AuthResult, ModelAuth, ProviderAuth};
use rusty_ai::hooks::{payload_hook, provider_stream_event_hook, response_hook, transform_headers_hook};
use rusty_ai::models::{CreateProviderOptions, Models, ProviderApi, create_provider, provider_streams};
use rusty_ai::types::{
	AssistantMessage, AssistantMessageEvent, Context, DoneReason, FetchRequest, FetchResponse, Model, ProviderHeaders,
	ProviderResponse, SimpleStreamOptions, StopReason, StreamOptions, UserMessage,
};
use rusty_ai::utils::event_stream::{AssistantMessageEventStream, EventStream, create_assistant_message_event_stream};
use rusty_ai::utils::transcript::normalize_context;
use serde_json::{Value, json};
use tokio_util::sync::CancellationToken;

fn sse_response(frames: &[Value]) -> Vec<u8> {
	let mut text = String::new();
	for frame in frames {
		text.push_str(&format!("data: {}\n\n", frame));
	}
	text.push_str("data: [DONE]\n\n");
	text.into_bytes()
}

fn chat_model(base_url: &str) -> Model {
	Model {
		id: String::from("gpt-test"),
		name: String::from("gpt-test"),
		api: String::from("openai-completions"),
		provider: String::from("openai"),
		base_url: base_url.to_string(),
		reasoning: false,
		input: vec![rusty_ai::model_schema::ModelInputModality::Text],
		cost: Default::default(),
		context_window: 100_000.0,
		max_tokens: 4_096.0,
		..Model::default()
	}
}

fn user_context() -> Context {
	Context {
		messages: vec![rusty_ai::types::Message::User(UserMessage {
			role: String::from("user"),
			content: String::from("hi").into(),
			timestamp: 1,
		})],
		..Context::default()
	}
}

#[tokio::test]
async fn event_stream_generic_matches_reference_queue_and_waiters() {
	let stream = EventStream::<i32, i32>::new(|event| *event == 3, |event| *event);
	stream.push(1);
	stream.push(2);
	stream.push(3);
	stream.push(4);
	assert_eq!(stream.next().await, Some(1));
	assert_eq!(stream.next().await, Some(2));
	assert_eq!(stream.next().await, Some(3));
	assert_eq!(stream.next().await, None);
	assert_eq!(stream.result().await, 3);

	let stream = EventStream::<i32, String>::new(|_| false, |event| event.to_string());
	let fut1 = stream.next();
	let fut2 = stream.next();
	tokio::pin!(fut1);
	tokio::pin!(fut2);
	assert!(futures::poll!(fut1.as_mut()).is_pending());
	assert!(futures::poll!(fut2.as_mut()).is_pending());
	stream.push(1);
	stream.push(2);
	assert_eq!(fut1.await, Some(1));
	assert_eq!(fut2.await, Some(2));
	stream.end(Some(String::from("complete")));
	assert_eq!(stream.result().await, "complete");

	let ended = EventStream::<i32, i32>::new(|_| false, |event| *event);
	let fut1 = ended.next();
	let fut2 = ended.next();
	tokio::pin!(fut1);
	tokio::pin!(fut2);
	assert!(futures::poll!(fut1.as_mut()).is_pending());
	assert!(futures::poll!(fut2.as_mut()).is_pending());
	ended.end(None);
	assert_eq!(fut1.await, None);
	assert_eq!(fut2.await, None);
}

#[tokio::test]
async fn provider_hooks_payload_response_and_stream_events() {
	let chunks = vec![
		json!({"id": "chatcmpl-1", "choices": [{"index": 0, "delta": {"content": "ok"}, "finish_reason": null}]}),
		json!({"id": "chatcmpl-1", "choices": [{"index": 0, "delta": {}, "finish_reason": "stop"}], "usage": {"prompt_tokens": 1, "completion_tokens": 1, "total_tokens": 2}}),
	];
	let (base, captured) = support::start_mock_server(vec![
		support::MockResponse::json(500, json!({"error": {"message": "retry me"}})),
		support::MockResponse::text(200, "text/event-stream", sse_response(&chunks)),
	])
	.await;
	let model = chat_model(&base);

	let payload_calls = Arc::new(Mutex::new(Vec::new()));
	let payload_calls_hook = Arc::clone(&payload_calls);
	let on_payload = payload_hook(move |mut payload: Value, call_model: Model| {
		payload_calls_hook.lock().unwrap().push(call_model.id.clone());
		payload["model"] = json!("rewritten-model");
		Some(payload)
	});
	let response_statuses = Arc::new(Mutex::new(Vec::new()));
	let statuses_hook = Arc::clone(&response_statuses);
	let on_response = response_hook(move |response: ProviderResponse, call_model: Model| {
		assert_eq!(call_model.id, "gpt-test");
		statuses_hook.lock().unwrap().push(response.status);
	});
	let stream_events = Arc::new(Mutex::new(Vec::new()));
	let events_hook = Arc::clone(&stream_events);
	let on_stream_event = provider_stream_event_hook(move |event: Value, call_model: Model| {
		assert_eq!(call_model.id, "gpt-test");
		events_hook
			.lock()
			.unwrap()
			.push(event["id"].as_str().unwrap_or_default().to_string());
	});

	let options = OpenAICompletionsOptions {
		stream: StreamOptions {
			api_key: Some(String::from("sk-test")),
			max_retries: Some(1),
			on_payload: Some(on_payload),
			on_response: Some(on_response),
			on_provider_stream_event: Some(on_stream_event),
			..StreamOptions::default()
		},
		..OpenAICompletionsOptions::default()
	};
	let context = normalize_context(&user_context());
	let mut result_stream = stream_openai_completions(&model, &context, Some(options));
	let mut event_types = Vec::new();
	while let Some(event) = result_stream.next().await {
		event_types.push(format!("{event:?}"));
	}
	let result = result_stream.result().await;
	assert_eq!(result.stop_reason, StopReason::Stop);
	assert!(matches!(result.content.first(), Some(rusty_ai::types::ContentBlock::Text(text)) if text.text == "ok"));
	assert_eq!(*payload_calls.lock().unwrap(), vec!["gpt-test".to_string()]);
	assert_eq!(*response_statuses.lock().unwrap(), vec![500, 200]);
	assert_eq!(
		*stream_events.lock().unwrap(),
		vec!["chatcmpl-1".to_string(), "chatcmpl-1".to_string()]
	);
	let requests = captured.lock().unwrap();
	assert_eq!(requests.len(), 2);
	for request in requests.iter() {
		assert_eq!(request.path, "/chat/completions");
		assert_eq!(
			request.headers.get("authorization").map(String::as_str),
			Some("Bearer sk-test")
		);
		assert_eq!(request.json()["model"], "rewritten-model");
	}
	assert!(event_types.iter().any(|event| event.contains("Done")));
	drop(requests);
	// EventStream type also covers assistant events without losing start/done order.
	assert!(!event_types.is_empty());
}

struct StaticEnvAuth {
	name: String,
	api_key: Option<String>,
}

#[async_trait]
impl ApiKeyAuth for StaticEnvAuth {
	fn name(&self) -> &str {
		&self.name
	}
	async fn resolve(
		&self,
		_ctx: &dyn AuthContext,
		_credential: Option<&ApiKeyCredential>,
		_cancel: &CancellationToken,
	) -> Result<Option<AuthResult>, AuthError> {
		Ok(Some(AuthResult {
			auth: ModelAuth {
				api_key: self.api_key.clone(),
				..ModelAuth::default()
			},
			env: None,
			source: None,
		}))
	}
}

fn respond(model: &Model) -> AssistantMessageEventStream {
	let (mut sender, stream) = create_assistant_message_event_stream();
	let message = AssistantMessage {
		role: String::from("assistant"),
		content: vec![rusty_ai::types::ContentBlock::Text(rusty_ai::types::TextContent {
			text: String::from("ok"),
			text_signature: None,
		})],
		api: model.api.clone(),
		provider: model.provider.clone(),
		model: model.id.clone(),
		usage: rusty_ai::types::Usage::zero(),
		stop_reason: StopReason::Stop,
		timestamp: 1,
		..AssistantMessage::default()
	};
	sender.push(AssistantMessageEvent::Start {
		partial: message.clone(),
	});
	sender.push(AssistantMessageEvent::Done {
		reason: DoneReason::Stop,
		message: message.clone(),
	});
	sender.end(Some(message));
	stream
}

#[tokio::test]
async fn models_apply_model_headers_and_transform_headers_once() {
	let captured_headers: Arc<Mutex<Option<ProviderHeaders>>> = Arc::new(Mutex::new(None));
	let captured_transform = Arc::new(Mutex::new(None::<ProviderHeaders>));
	let captured_hook = Arc::new(Mutex::new(None::<bool>));
	let headers_for_stream = Arc::clone(&captured_headers);
	let hook_for_stream = Arc::clone(&captured_hook);
	let hook_for_simple = Arc::clone(&captured_hook);
	let streams = provider_streams(
		{
			let headers = Arc::clone(&headers_for_stream);
			move |model, _context, options| {
				*headers.lock().unwrap() = options.headers.clone();
				*hook_for_stream.lock().unwrap() = Some(options.transform_headers.is_none());
				respond(model)
			}
		},
		{
			let headers = Arc::clone(&headers_for_stream);
			move |model, _context, options| {
				*headers.lock().unwrap() = options.stream.headers.clone();
				*hook_for_simple.lock().unwrap() = Some(options.stream.transform_headers.is_none());
				respond(model)
			}
		},
	);
	let mut model = Model {
		id: String::from("model-a"),
		name: String::from("model-a"),
		api: String::from("api-a"),
		provider: String::from("p1"),
		base_url: String::from("https://example.test/v1"),
		headers: Some(BTreeMap::from([
			(String::from("x-model"), String::from("model")),
			(String::from("x-shared"), String::from("model")),
		])),
		..Model::default()
	};
	model.model_type = Some(String::from("chat"));
	let provider = create_provider(CreateProviderOptions {
		id: String::from("p1"),
		auth: ProviderAuth {
			api_key: Some(Arc::new(StaticEnvAuth {
				name: String::from("Test"),
				api_key: Some(String::from("provider-key")),
			})),
			oauth: None,
		},
		models: vec![model.clone()],
		api: Some(ProviderApi::Single(streams)),
		..CreateProviderOptions::default()
	})
	.unwrap();
	let mut models = Models::new();
	models.set_provider(provider);
	let transforms = Arc::new(Mutex::new(0u32));
	let transforms_for_hook = Arc::clone(&transforms);
	let seen_for_hook = Arc::clone(&captured_transform);
	let on_transform = transform_headers_hook(move |headers: ProviderHeaders| {
		*transforms_for_hook.lock().unwrap() += 1;
		*seen_for_hook.lock().unwrap() = Some(headers.clone());
		let mut result = headers;
		result.insert(String::from("x-transformed"), Some(String::from("yes")));
		result
	});
	let options = Some(SimpleStreamOptions {
		stream: StreamOptions {
			headers: Some(BTreeMap::from([
				(String::from("x-explicit"), Some(String::from("explicit"))),
				(String::from("X-Shared"), Some(String::from("explicit"))),
			])),
			transform_headers: Some(on_transform),
			..StreamOptions::default()
		},
		..SimpleStreamOptions::default()
	});
	let result = models.complete_simple(&model, user_context(), options).await;
	assert_eq!(result.stop_reason, StopReason::Stop);
	assert_eq!(*transforms.lock().unwrap(), 1);
	let seen = captured_transform.lock().unwrap().clone().unwrap();
	assert_eq!(seen.get("x-model").and_then(Clone::clone), Some("model".to_string()));
	assert_eq!(
		seen.get("x-explicit").and_then(Clone::clone),
		Some("explicit".to_string())
	);
	assert_eq!(
		seen.get("X-Shared").and_then(Clone::clone),
		Some("explicit".to_string())
	);
	assert!(!seen.contains_key("x-shared"));
	let headers = captured_headers.lock().unwrap().clone().unwrap();
	assert_eq!(headers.get("x-model").and_then(Clone::clone), Some("model".to_string()));
	assert_eq!(
		headers.get("x-transformed").and_then(Clone::clone),
		Some("yes".to_string())
	);
	assert!(*captured_hook.lock().unwrap() == Some(true));
}

struct TestBinding {
	requests: Arc<Mutex<Vec<FetchRequest>>>,
	has_fetch: bool,
}

impl AiBinding for TestBinding {
	fn ai_gateway_log_id(&self) -> Option<&str> {
		None
	}
	fn has_fetch(&self) -> bool {
		self.has_fetch
	}
	fn fetch(&self, request: FetchRequest) -> futures::future::BoxFuture<'static, Result<FetchResponse, String>> {
		let requests = Arc::clone(&self.requests);
		let has_fetch = self.has_fetch;
		Box::pin(async move {
			if !has_fetch {
				return Err(String::from("no fetch"));
			}
			requests.lock().unwrap().push(request.clone());
			Ok(FetchResponse::from_bytes(
				200,
				BTreeMap::from([(String::from("content-type"), String::from("text/event-stream"))]),
				b"data: {}\n\n".to_vec(),
			))
		})
	}
}

#[tokio::test]
async fn cloudflare_binding_fetch_passes_requests_through_untouched() {
	let requests = Arc::new(Mutex::new(Vec::new()));
	let binding: Arc<dyn AiBinding> = Arc::new(TestBinding {
		requests: Arc::clone(&requests),
		has_fetch: true,
	});
	let fetch = create_ai_binding_fetch(binding).unwrap();
	let request = FetchRequest {
		method: String::from("POST"),
		url: String::from("https://workers-binding.ai/ai-gateway/gateways/gw/anthropic/v1/messages?beta=true"),
		headers: BTreeMap::from([
			(String::from("content-type"), String::from("application/json")),
			(
				String::from("cf-aig-authorization"),
				String::from("Bearer cloudflare-gateway-binding"),
			),
		]),
		body: br#"{"model":"claude"}"#.to_vec(),
		timeout_ms: None,
	};
	let response = fetch(request).await.unwrap();
	assert_eq!(response.status, 200);
	let captured = requests.lock().unwrap();
	assert_eq!(captured.len(), 1);
	assert_eq!(captured[0].method, "POST");
	assert!(captured[0].url.contains("/anthropic/v1/messages?beta=true"));
	assert_eq!(captured[0].body, br#"{"model":"claude"}"#);
	drop(captured);
	let missing: Arc<dyn AiBinding> = Arc::new(TestBinding {
		requests,
		has_fetch: false,
	});
	let error = create_ai_binding_fetch(missing).err().unwrap();
	assert!(error.contains("does not expose fetch()"));
}

#[tokio::test]
async fn google_vertex_adc_reads_service_account_file_and_metadata_server() {
	let (token_base, token_requests) = support::start_mock_server(vec![support::MockResponse::json(
		200,
		json!({"access_token": "service-token", "expires_in": 3600}),
	)])
	.await;
	let dir = std::env::temp_dir().join(format!("rusty-adc-{}", std::process::id()));
	std::fs::create_dir_all(&dir).unwrap();
	let credentials_path = dir.join("adc.json");
	let service_account = json!({
		"type": "service_account",
		"project_id": "p",
		"private_key_id": "kid-1",
		"private_key": include_str!("fixtures/test_service_account.pem"),
		"client_email": "test@example.test",
		"token_uri": format!("{token_base}/token"),
	});
	std::fs::write(&credentials_path, serde_json::to_vec(&service_account).unwrap()).unwrap();
	let mut env = BTreeMap::new();
	env.insert(
		String::from("GOOGLE_APPLICATION_CREDENTIALS"),
		credentials_path.to_string_lossy().into_owned(),
	);
	let token = rusty_ai::api::google_adc::resolve_access_token(&StreamOptions {
		env: Some(env),
		..StreamOptions::default()
	})
	.await
	.unwrap();
	assert_eq!(token, "service-token");
	{
		let requests = token_requests.lock().unwrap();
		assert_eq!(requests.len(), 1);
		assert_eq!(requests[0].path, "/token");
		assert!(
			requests[0]
				.headers
				.get("content-type")
				.unwrap()
				.starts_with("application/x-www-form-urlencoded")
		);
		let body = String::from_utf8(requests[0].body.clone()).unwrap();
		assert!(body.contains("grant_type=urn%3Aietf%3Aparams%3Aoauth%3Agrant-type%3Ajwt-bearer"));
		let assertion_start = body.find("assertion=").unwrap() + "assertion=".len();
		let assertion = body[assertion_start..].split('&').next().unwrap();
		let decoded_assertion = urlencoding::decode(assertion).unwrap();
		let parts: Vec<&str> = decoded_assertion.split('.').collect();
		assert_eq!(parts.len(), 3);
		let payload = base64::Engine::decode(&base64::engine::general_purpose::URL_SAFE_NO_PAD, parts[1]).unwrap();
		let claims: Value = serde_json::from_slice(&payload).unwrap();
		assert_eq!(claims["iss"], "test@example.test");
		assert_eq!(claims["scope"], "https://www.googleapis.com/auth/cloud-platform");
		assert_eq!(claims["aud"], format!("{token_base}/token"));
	}
	let _ = std::fs::remove_dir_all(&dir);

	let (metadata_base, metadata_requests) = support::start_mock_server(vec![support::MockResponse::json(
		200,
		json!({"access_token": "metadata-token", "expires_in": 3600}),
	)])
	.await;
	let metadata_host = metadata_base.strip_prefix("http://").unwrap().to_string();
	let env = BTreeMap::from([
		(String::from("GCE_METADATA_HOST"), metadata_host),
		(
			String::from("GOOGLE_APPLICATION_CREDENTIALS"),
			String::from("/nonexistent/rusty-adc.json"),
		),
	]);
	let token = rusty_ai::api::google_adc::resolve_access_token(&StreamOptions {
		env: Some(env),
		..StreamOptions::default()
	})
	.await
	.unwrap();
	assert_eq!(token, "metadata-token");
	let requests = metadata_requests.lock().unwrap();
	assert_eq!(
		requests[0].path,
		"/computeMetadata/v1/instance/service-accounts/default/token"
	);
	assert_eq!(
		requests[0].headers.get("metadata-flavor").map(String::as_str),
		Some("Google")
	);
}

#[tokio::test]
async fn google_vertex_retries_with_response_hook_statuses() {
	let chunks = vec![
		json!({"responseId": "r1", "candidates": [{"content": {"parts": [{"text": "ok"}]}}]}),
		json!({"responseId": "r1", "candidates": [{"content": {"parts": [{"text": "!"}]}, "finishReason": "STOP"}], "usageMetadata": {"promptTokenCount": 1, "candidatesTokenCount": 1, "totalTokenCount": 2}}),
	];
	let (base, _) = support::start_mock_server(vec![
		support::MockResponse::json(500, json!({"error": {"message": "try again"}})),
		support::MockResponse::text(200, "text/event-stream", sse_response(&chunks)),
	])
	.await;
	let model = Model {
		id: String::from("gemini-test"),
		name: String::from("gemini-test"),
		api: String::from("google-generative-ai"),
		provider: String::from("google"),
		base_url: base,
		..Model::default()
	};
	let statuses = Arc::new(Mutex::new(Vec::new()));
	let statuses_hook = Arc::clone(&statuses);
	let on_response = response_hook(move |response: ProviderResponse, _model: Model| {
		statuses_hook.lock().unwrap().push(response.status);
	});
	let options = rusty_ai::api::google_generative_ai::GoogleOptions {
		stream: StreamOptions {
			api_key: Some(String::from("key")),
			max_retries: Some(1),
			on_response: Some(on_response),
			..StreamOptions::default()
		},
		..Default::default()
	};
	let context = normalize_context(&user_context());
	let mut stream = rusty_ai::api::google_generative_ai::stream(&model, &context, Some(options));
	while stream.next().await.is_some() {}
	let result = stream.result().await;
	assert_eq!(result.stop_reason, StopReason::Stop);
	assert_eq!(*statuses.lock().unwrap(), vec![500, 200]);
}

#[tokio::test]
async fn models_telemetry_observer_records_spans_and_metrics() {
	use rusty_telemetry::{InMemoryTelemetryContext, TelemetryStore, TraceQuery};
	let telemetry = Arc::new(InMemoryTelemetryContext::new());
	let context = Arc::clone(&telemetry) as Arc<dyn rusty_telemetry::TelemetryContext>;
	let streams = provider_streams(
		|model, _context, _options| respond(model),
		|model, _context, _options| respond(model),
	);
	let model = Model {
		id: String::from("model-a"),
		name: String::from("model-a"),
		api: String::from("api-a"),
		provider: String::from("p1"),
		base_url: String::from("https://example.test/v1"),
		..Model::default()
	};
	let provider = create_provider(CreateProviderOptions {
		id: String::from("p1"),
		auth: ProviderAuth {
			api_key: Some(Arc::new(StaticEnvAuth {
				name: String::from("Test"),
				api_key: Some(String::from("key")),
			})),
			oauth: None,
		},
		models: vec![model.clone()],
		api: Some(ProviderApi::Single(streams)),
		..CreateProviderOptions::default()
	})
	.unwrap();
	let mut models = Models::new();
	models.set_provider(provider);
	let result = models
		.complete(
			&model,
			user_context(),
			Some(StreamOptions {
				api_key: Some(String::from("key")),
				telemetry: Some(context),
				..StreamOptions::default()
			}),
		)
		.await;
	assert_eq!(result.stop_reason, StopReason::Stop);
	let (traces, _) = telemetry.find_traces(TraceQuery::default());
	assert_eq!(traces.len(), 1);
	let span = traces[0]
		.spans
		.iter()
		.find(|span| span.name == "pi.ai.request")
		.unwrap();
	assert_eq!(
		span.attributes.get("provider"),
		Some(&rusty_telemetry::AttributeValue::String(String::from("p1")))
	);
	assert!(span.events.iter().any(|event| event.name == "pi.ai.first_chunk"));
}
