//! Ports of `google-interactions.test.ts`, `google-interactions-errors.test.ts`,
//! and `google-interactions-replay.test.ts` (loopback HTTP only).

mod support;

use std::collections::BTreeMap;

use rusty_ai::api::google_interactions::{GoogleInteractionsOptions, stream, stream_simple};
use rusty_ai::api::google_interactions_errors::classify_google_interactions_error;
use rusty_ai::model_catalog::get_builtin_model;
use rusty_ai::types::{
	AssistantMessage, ContentBlock, Context, Message, MessageContent, ProviderHeaders, SimpleStreamOptions, StopReason,
	StreamOptions, TextContent, ThinkingContent, ToolCall, ToolChoice, TranscriptContext, UserMessage,
};
use rusty_ai::utils::retry::is_retryable_assistant_error;
use rusty_ai::utils::transcript::normalize_context;
use support::{MockResponse, sse, start_mock_server};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;

const ALLOWANCE_MESSAGE: &str = "You've reached your monthly Google AI Ultra allowance in third-party apps. Switch to a Gemini API key (https://aistudio.google.com/apikey) or wait for it to reset.";
const ALLOWANCE_BODY: &str = "{\"error\":{\"code\":\"too_many_requests\",\"message\":\"You've reached your monthly Google AI Ultra allowance in third-party apps. Switch to a Gemini API key (https://aistudio.google.com/apikey) or wait for it to reset.\"}}";

fn model() -> rusty_ai::types::Model {
	get_builtin_model("google-ai-ultra", "gemini-4-hydrogen")
		.expect("model")
		.clone()
}

fn headers() -> ProviderHeaders {
	let mut headers = ProviderHeaders::new();
	headers.insert(String::from("Authorization"), Some(String::from("Bearer token")));
	headers
}

fn context() -> TranscriptContext {
	normalize_context(&Context {
		messages: vec![Message::User(UserMessage {
			role: String::from("user"),
			content: MessageContent::Text(String::from("Hi")),
			timestamp: 0,
		})],
		..Context::default()
	})
}

fn frame(value: serde_json::Value) -> String {
	let event_type = value["event_type"].as_str().unwrap_or_default();
	format!("event: {event_type}\ndata: {value}\n\n")
}

fn classify(status: u16, body: &str, headers: &[(&str, &str)]) -> (String, bool) {
	let header_map: BTreeMap<String, String> = headers
		.iter()
		.map(|(key, value)| (key.to_string(), value.to_string()))
		.collect();
	let error = classify_google_interactions_error(status, &header_map, body, "gemini-4-hydrogen");
	(error.message, error.is_final)
}

#[test]
fn classifies_google_interactions_errors() {
	let learned = "Learn more: https://ai.dev/connect";
	let allowance_hint = format!("Use a Gemini API key until then. {learned}");
	let (message, final_) = classify(429, ALLOWANCE_BODY, &[("retry-after", "1050000")]);
	assert_eq!(message, format!("429 {ALLOWANCE_MESSAGE} Resets in 12d 3h. {learned}"));
	assert!(final_);
	let (message, final_) = classify(429, ALLOWANCE_BODY, &[("retry-after", "30")]);
	assert_eq!(message, format!("429 {ALLOWANCE_MESSAGE} {learned}"));
	assert!(final_);

	let quota = |quota_id: &str, quota_value: &str| {
		format!(
			"{{\"error\":{{\"message\":\"Resource exhausted.\",\"details\":[{{\"@type\":\"type.googleapis.com/google.rpc.QuotaFailure\",\"violations\":[{{\"quotaId\":\"{quota_id}\",\"quotaValue\":\"{quota_value}\"}}]}}]}}}}"
		)
	};
	let reached = "Monthly Google AI Ultra allowance reached";
	let (message, final_) = classify(429, &quota("GenerateTokensPer30DaysPerUser", "1000000"), &[]);
	assert_eq!(message, format!("429 Resource exhausted. {reached}. {allowance_hint}"));
	assert!(final_);
	let sanitized = "{\"error\":{\"message\":\"Rate limit exceeded (usage per month)\"}}";
	let (message, final_) = classify(429, sanitized, &[]);
	assert!(message.contains(reached));
	assert!(final_);
	let plain = "{\"error\":{\"message\":\"Too many requests.\"}}";
	let (message, final_) = classify(429, plain, &[("retry-after", "19104")]);
	assert_eq!(
		message,
		format!("429 Too many requests. {reached} (resets in 5h 19m). {allowance_hint}")
	);
	assert!(final_);

	let hint = "gemini-4-hydrogen is not available on the Google AI Ultra plan. Choose another model.";
	let (message, final_) = classify(429, &quota("GenerateRequestsPerMinutePerUserPerModel", "0"), &[]);
	assert_eq!(message, format!("429 Resource exhausted. {hint}"));
	assert!(final_);
	let zero_limit =
		"{\"error\":{\"message\":\"Rate limit exceeded for model gemini-4-argon (limit: 0 tokens per day)\"}}";
	let (message, final_) = classify(429, zero_limit, &[]);
	assert_eq!(
		message,
		format!("429 Rate limit exceeded for model gemini-4-argon (limit: 0 tokens per day) {hint}")
	);
	assert!(final_);
	let upgrade = "{\"error\":{\"message\":\"Quota exceeded. Please upgrade your tier.\"}}";
	let (message, final_) = classify(429, upgrade, &[]);
	assert_eq!(message, format!("429 Quota exceeded. Please upgrade your tier. {hint}"));
	assert!(final_);

	assert_eq!(
		classify(429, plain, &[]),
		(String::from("429 Too many requests."), false)
	);
	assert!(!classify(429, plain, &[("retry-after", "30")]).1);

	let classify400 = |message: &str| {
		let body = serde_json::json!({ "error": { "message": message, "code": "invalid_request" } }).to_string();
		let headers = BTreeMap::new();
		classify_google_interactions_error(400, &headers, &body, "gemini-4-argon").message
	};
	let hint = "gemini-4-argon is not available on the Google AI Ultra plan. Choose another model.";
	assert_eq!(
		classify400("Model gemini-4-argon is not supported for per-user quota requests."),
		format!("400 Model gemini-4-argon is not supported for per-user quota requests. {hint}")
	);
	assert_eq!(
		classify400("Model gemini-4-argon isn't supported for this request."),
		format!("400 Model gemini-4-argon isn't supported for this request. {hint}")
	);

	let body = serde_json::json!([{ "error": { "code": 401, "message": "Request had invalid authentication credentials.", "status": "UNAUTHENTICATED" } }]).to_string();
	let (message, _) = classify(401, &body, &[]);
	assert_eq!(
		message,
		"401 Request had invalid authentication credentials. Please sign in again."
	);

	let error_info = |reason: &str| {
		serde_json::json!([{ "error": { "code": 403, "message": "Permission denied.", "details": [{ "@type": "type.googleapis.com/google.rpc.ErrorInfo", "reason": reason }] } }]).to_string()
	};
	assert_eq!(
		classify(403, &error_info("ACCESS_TOKEN_SCOPE_INSUFFICIENT"), &[]).0,
		"403 Permission denied. Please sign in again."
	);
	assert_eq!(
		classify(
			403,
			"{\"error\":{\"message\":\"Request had insufficient authentication scopes.\"}}",
			&[]
		)
		.0,
		"403 Request had insufficient authentication scopes. Please sign in again."
	);
	assert_eq!(
		classify(403, &error_info("SERVICE_DISABLED"), &[]).0,
		"403 Permission denied. The Google AI Ultra plan is currently unavailable in Pi."
	);
	assert_eq!(
		classify(403, "{\"error\":{\"message\":\"Permission denied.\"}}", &[]).0,
		"403 Permission denied. Your Google account does not have an eligible Google AI Ultra plan. Upgrade at https://ai.dev/ultra, or use a Gemini API key."
	);

	let sse_body = "event: error\ndata: {\"error\":{\"message\":\"Function call is missing a thought_signature.\",\"code\":\"invalid_request\"},\"event_type\":\"error\"}\n\n";
	assert_eq!(
		classify(400, sse_body, &[]),
		(String::from("400 Function call is missing a thought_signature."), false)
	);
}

fn options(server_timeout: Option<u64>, max_retries: u32) -> GoogleInteractionsOptions {
	GoogleInteractionsOptions {
		stream: StreamOptions {
			headers: Some(headers()),
			timeout_ms: server_timeout,
			max_retries: Some(max_retries),
			..StreamOptions::default()
		},
		..GoogleInteractionsOptions::default()
	}
}

#[tokio::test]
async fn turns_thought_text_and_function_call_steps_into_one_message() {
	let frames = vec![
		frame(serde_json::json!({ "event_type": "step.start", "index": 0, "step": { "type": "thought" } })),
		frame(
			serde_json::json!({ "event_type": "step.delta", "index": 0, "delta": { "type": "thought_summary", "content": { "type": "text", "text": "Need the file." } } }),
		),
		frame(
			serde_json::json!({ "event_type": "step.delta", "index": 0, "delta": { "type": "thought_signature", "signature": "c2ln" } }),
		),
		frame(serde_json::json!({ "event_type": "step.stop", "index": 0 })),
		frame(serde_json::json!({ "event_type": "step.start", "index": 1, "step": { "type": "model_output" } })),
		frame(
			serde_json::json!({ "event_type": "step.delta", "index": 1, "delta": { "type": "text", "text": "Reading it." } }),
		),
		frame(serde_json::json!({ "event_type": "step.stop", "index": 1 })),
		frame(
			serde_json::json!({ "event_type": "step.start", "index": 2, "step": { "type": "function_call", "id": "call_1", "name": "read_file", "arguments": {} } }),
		),
		frame(
			serde_json::json!({ "event_type": "step.delta", "index": 2, "delta": { "type": "arguments_delta", "arguments": "{\"path\":" } }),
		),
		frame(
			serde_json::json!({ "event_type": "step.delta", "index": 2, "delta": { "type": "arguments_delta", "arguments": "\"a.py\"}" } }),
		),
		frame(serde_json::json!({ "event_type": "step.stop", "index": 2 })),
		frame(
			serde_json::json!({ "event_type": "interaction.completed", "interaction": { "status": "requires_action", "usage": { "total_tokens": 184, "total_input_tokens": 114, "total_cached_tokens": 10, "total_output_tokens": 26, "total_thought_tokens": 44 } } }),
		),
		String::from("event: done\ndata: [DONE]\n\n"),
	];
	let (server, captured) = start_mock_server(vec![MockResponse::text(200, "text/event-stream", sse(&frames))]).await;
	let mut model = model();
	model.base_url = server;
	let result_stream = stream(&model, &context(), Some(options(None, 0)));
	let message = result_stream.result().await;
	assert_eq!(captured.lock().unwrap()[0].path, "/interactions:createPerUserQuota");
	assert_eq!(message.content.len(), 3);
	assert!(
		matches!(&message.content[0], ContentBlock::Thinking(ThinkingContent { thinking, thinking_signature, .. }) if thinking == "Need the file." && thinking_signature.as_deref() == Some("c2ln"))
	);
	assert!(matches!(&message.content[1], ContentBlock::Text(TextContent { text, .. }) if text == "Reading it."));
	assert!(
		matches!(&message.content[2], ContentBlock::ToolCall(ToolCall { id, name, arguments, .. }) if id == "call_1" && name == "read_file" && arguments.get("path").and_then(|v| v.as_str()) == Some("a.py"))
	);
	assert_eq!(message.stop_reason, StopReason::ToolUse);
	assert_eq!(message.usage.input, 104.0);
	assert_eq!(message.usage.cache_read, 10.0);
	assert_eq!(message.usage.output, 70.0);
	assert_eq!(message.usage.reasoning, Some(44.0));
	assert_eq!(message.usage.total_tokens, 184.0);
}

#[tokio::test]
async fn stream_ending_before_interaction_completed_is_an_error() {
	let frames = vec![
		frame(serde_json::json!({ "event_type": "step.start", "index": 0, "step": { "type": "model_output" } })),
		frame(
			serde_json::json!({ "event_type": "step.delta", "index": 0, "delta": { "type": "text", "text": "Partial" } }),
		),
	];
	let (server, _) = start_mock_server(vec![MockResponse::text(200, "text/event-stream", sse(&frames))]).await;
	let mut model = model();
	model.base_url = server;
	let message = stream(&model, &context(), Some(options(None, 0))).result().await;
	assert_eq!(message.stop_reason, StopReason::Error);
	assert!(
		message
			.error_message
			.as_ref()
			.unwrap()
			.contains("Google stream ended before interaction.completed")
	);
}

#[tokio::test]
async fn sends_stateless_request_with_thinking_level_and_no_temperature() {
	let (server, captured) = start_mock_server(vec![MockResponse::text(500, "application/json", "{}")]).await;
	let mut model = model();
	model.base_url = server;
	let tool = rusty_ai::types::Tool {
		name: String::from("read_file"),
		description: String::from("Read a file"),
		parameters: serde_json::json!({ "type": "object", "properties": { "path": { "type": "string" } }, "required": ["path"] }),
		constrained_sampling: None,
	};
	let transcript = normalize_context(&Context {
		system_prompt: Some(String::from("Be brief.")),
		tools: Some(vec![tool]),
		messages: vec![Message::User(UserMessage {
			role: String::from("user"),
			content: MessageContent::Text(String::from("Hi")),
			timestamp: 0,
		})],
	});
	let options = SimpleStreamOptions {
		stream: StreamOptions {
			headers: Some(headers()),
			max_retries: Some(0),
			..StreamOptions::default()
		},
		reasoning: Some(rusty_ai::model_schema::ThinkingLevel::Minimal),
		tool_choice: Some(ToolChoice::Auto),
		..SimpleStreamOptions::default()
	};
	let _ = stream_simple(&model, &transcript, Some(options)).result().await;
	let body = captured.lock().unwrap()[0].json();
	assert_eq!(body["model"], "gemini-4-hydrogen");
	assert_eq!(body["store"], false);
	assert_eq!(body["stream"], true);
	assert_eq!(body["system_instruction"], "Be brief.");
	assert_eq!(body["tools"][0]["type"], "function");
	assert_eq!(body["tools"][0]["name"], "read_file");
	assert_eq!(body["generation_config"]["thinking_level"], "low");
	assert_eq!(body["generation_config"]["thinking_summaries"], "auto");
	assert!(body["generation_config"].get("temperature").is_none());
}

fn assistant_message(source: (&str, &str, &str)) -> AssistantMessage {
	AssistantMessage {
		role: String::from("assistant"),
		content: vec![
			ContentBlock::Thinking(ThinkingContent {
				thinking: String::from("Read the file first."),
				thinking_signature: Some(String::from("c2lnbmF0dXJl")),
				redacted: None,
			}),
			ContentBlock::ToolCall(ToolCall {
				id: String::from("call_1"),
				name: String::from("read_file"),
				arguments: serde_json::json!({ "path": "a.py" }).as_object().cloned().unwrap(),
				..ToolCall::default()
			}),
		],
		api: source.0.to_string(),
		provider: source.1.to_string(),
		model: source.2.to_string(),
		usage: rusty_ai::types::Usage::zero(),
		stop_reason: StopReason::ToolUse,
		timestamp: 0,
		..AssistantMessage::default()
	}
}

fn history(previous: AssistantMessage) -> TranscriptContext {
	normalize_context(&Context {
		messages: vec![
			Message::User(UserMessage {
				role: String::from("user"),
				content: MessageContent::Text(String::from("Read a.py")),
				timestamp: 0,
			}),
			Message::Assistant(previous),
			Message::ToolResult(rusty_ai::types::ToolResultMessage {
				role: String::from("toolResult"),
				tool_call_id: String::from("call_1"),
				tool_name: String::from("read_file"),
				content: vec![ContentBlock::text("x = 1")],
				is_error: false,
				timestamp: 0,
				..rusty_ai::types::ToolResultMessage::default()
			}),
		],
		..Context::default()
	})
}

async fn sent_steps(history: TranscriptContext) -> Vec<serde_json::Value> {
	let (server, captured) = start_mock_server(vec![MockResponse::text(500, "application/json", "{}")]).await;
	let mut model = model();
	model.base_url = server;
	let _ = stream(&model, &history, Some(options(None, 0))).result().await;
	let body = captured.lock().unwrap()[0].json();
	body["input"].as_array().unwrap().clone()
}

#[tokio::test]
async fn replays_signed_thoughts_and_foreign_function_calls() {
	let m = model();
	let steps = sent_steps(history(assistant_message(("google-interactions", &m.provider, &m.id)))).await;
	assert_eq!(
		steps[1],
		serde_json::json!({ "type": "thought", "signature": "c2lnbmF0dXJl", "summary": [{ "type": "text", "text": "Read the file first." }] })
	);
	assert_eq!(
		steps[2],
		serde_json::json!({ "type": "function_call", "id": "call_1", "name": "read_file", "arguments": { "path": "a.py" } })
	);
	let steps = sent_steps(history(assistant_message((
		"anthropic-messages",
		"anthropic",
		"claude-opus-5-5",
	))))
	.await;
	assert_eq!(
		steps[1],
		serde_json::json!({ "type": "thought", "signature": "skip_thought_signature_validator" })
	);
	assert_eq!(
		steps[2],
		serde_json::json!({ "type": "function_call", "id": "call_1", "name": "read_file", "arguments": { "path": "a.py" } })
	);
}

async fn start_slow_body_server(first: String, rest: String, delay_ms: u64) -> String {
	let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
	let address = listener.local_addr().unwrap();
	let total = first.len() + rest.len();
	tokio::spawn(async move {
		let (mut socket, _) = listener.accept().await.unwrap();
		let mut buffer = [0u8; 4096];
		let _ = socket.read(&mut buffer).await;
		let head = format!(
			"HTTP/1.1 200 OK\r\ncontent-type: text/event-stream\r\ncontent-length: {total}\r\nconnection: close\r\n\r\n"
		);
		socket.write_all(head.as_bytes()).await.unwrap();
		socket.write_all(first.as_bytes()).await.unwrap();
		socket.flush().await.unwrap();
		tokio::time::sleep(std::time::Duration::from_millis(delay_ms)).await;
		socket.write_all(rest.as_bytes()).await.unwrap();
		let _ = socket.shutdown().await;
	});
	format!("http://{address}")
}

#[tokio::test]
async fn header_timeout_covers_only_response_headers() {
	let before =
		frame(serde_json::json!({ "event_type": "step.start", "index": 0, "step": { "type": "model_output" } }));
	let rest = [
		frame(
			serde_json::json!({ "event_type": "step.delta", "index": 0, "delta": { "type": "text", "text": "Hello" } }),
		),
		frame(serde_json::json!({ "event_type": "step.stop", "index": 0 })),
		frame(serde_json::json!({ "event_type": "interaction.completed", "interaction": { "status": "completed" } })),
	]
	.join("");
	let server = start_slow_body_server(before, rest, 100).await;
	let mut model = model();
	model.base_url = server;
	let message = stream(&model, &context(), Some(options(Some(20), 0))).result().await;
	assert_eq!(message.stop_reason, StopReason::Stop);
	assert_eq!(message.content, vec![ContentBlock::text("Hello")]);

	let (server, _) = start_mock_server(vec![MockResponse::text(200, "text/event-stream", "").delay_ms(200)]).await;
	model.base_url = server;
	let message = stream(&model, &context(), Some(options(Some(20), 0))).result().await;
	assert_eq!(message.stop_reason, StopReason::Error);
	assert!(
		message
			.error_message
			.as_ref()
			.unwrap()
			.contains("Google response headers timed out after 20ms")
	);
}

#[tokio::test]
async fn retries_per_minute_429_but_not_allowance_or_not_on_plan() {
	let events = [
		serde_json::json!({ "event_type": "step.start", "index": 0, "step": { "type": "model_output" } }),
		serde_json::json!({ "event_type": "step.delta", "index": 0, "delta": { "type": "text", "text": "hello" } }),
		serde_json::json!({ "event_type": "step.stop", "index": 0 }),
		serde_json::json!({ "event_type": "interaction.completed", "interaction": { "id": "i1", "status": "completed" } }),
	];
	let sse_body = events.iter().map(|event| frame(event.clone())).collect::<String>();
	let (server, captured) = start_mock_server(vec![
		MockResponse::json(429, serde_json::json!({ "error": { "message": "Too many requests." } }))
			.header("retry-after", "0"),
		MockResponse::text(200, "text/event-stream", sse_body.clone()),
	])
	.await;
	let mut model = model();
	model.base_url = server;
	let message = stream(&model, &context(), Some(options(None, 2))).result().await;
	assert_eq!(captured.lock().unwrap().len(), 2);
	assert_eq!(message.stop_reason, StopReason::Stop);
	assert_eq!(message.content, vec![ContentBlock::text("hello")]);

	let zero_limit = serde_json::json!({ "error": { "message": "Rate limit exceeded for model gemini-4-argon (limit: 0 tokens per day)" } });
	let (server, captured) = start_mock_server(vec![
		MockResponse::json(429, serde_json::json!({ "error": { "message": ALLOWANCE_MESSAGE } })),
		MockResponse::json(429, serde_json::json!({ "error": { "message": ALLOWANCE_MESSAGE } })),
	])
	.await;
	model.base_url = server;
	let message = stream(&model, &context(), Some(options(None, 2))).result().await;
	assert_eq!(captured.lock().unwrap().len(), 1);
	assert_eq!(message.stop_reason, StopReason::Error);
	assert!(message.error_message.as_ref().unwrap().contains(ALLOWANCE_MESSAGE));
	assert!(!is_retryable_assistant_error(&message));

	let (server, captured) = start_mock_server(vec![
		MockResponse::json(429, zero_limit.clone()),
		MockResponse::json(429, zero_limit),
	])
	.await;
	model.base_url = server;
	let message = stream(&model, &context(), Some(options(None, 2))).result().await;
	assert_eq!(captured.lock().unwrap().len(), 1);
	assert!(
		message
			.error_message
			.as_ref()
			.unwrap()
			.contains("is not available on the Google AI Ultra plan")
	);
	assert!(!is_retryable_assistant_error(&message));
}

#[tokio::test]
async fn missing_authorization_fails_loudly() {
	let mut model = model();
	model.base_url = String::from("http://127.0.0.1:1");
	let options = GoogleInteractionsOptions::default();
	let message = stream(&model, &context(), Some(options)).result().await;
	assert_eq!(message.stop_reason, StopReason::Error);
	assert_eq!(
		message.error_message.as_deref(),
		Some("No credentials for provider: google-ai-ultra")
	);
}
