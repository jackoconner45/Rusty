//! Anthropic Messages wire tests: request body parity and SSE event mapping.

use std::sync::{Arc, Mutex};

use rusty_ai::api::anthropic_messages::{AnthropicOptions, BuildParamsFlags, build_params};
use rusty_ai::model_catalog::get_builtin_model;
use rusty_ai::types::{
	AssistantMessageEvent, ContentBlock, Context, Message, StopReason, StreamOptions, Tool, UserMessage,
};
use rusty_ai::utils::event_stream::AssistantMessageEventStream;
use rusty_ai::utils::transcript::normalize_context;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;

fn model() -> rusty_ai::types::Model {
	get_builtin_model("anthropic", "claude-fable-5")
		.expect("catalog")
		.clone()
}

fn context() -> rusty_ai::types::TranscriptContext {
	normalize_context(&Context {
		system_prompt: Some(String::from("Be nice.")),
		messages: vec![Message::User(UserMessage {
			role: String::from("user"),
			content: "Hi".into(),
			timestamp: 1,
		})],
		tools: None,
	})
}

#[test]
fn build_params_matches_reference_shape() {
	let model = model();
	let built = build_params(
		&model,
		&context(),
		false,
		&AnthropicOptions::default(),
		BuildParamsFlags {
			disable_preferred_strict_tools: false,
			message_threads: false,
		},
	)
	.unwrap();
	let params = &built.params;
	assert_eq!(params["model"], "claude-fable-5");
	assert_eq!(params["max_tokens"], 128000);
	assert_eq!(params["stream"], true);
	assert_eq!(params["messages"][0]["role"], "user");
	assert_eq!(params["messages"][0]["content"][0]["text"], "Hi");
	assert_eq!(
		params["messages"][0]["content"][0]["cache_control"]["type"],
		"ephemeral"
	);
	assert_eq!(
		params["system"],
		serde_json::json!([{ "type": "text", "text": "Be nice.", "cache_control": { "type": "ephemeral" } }])
	);
	let betas = params["betas"].as_array().expect("betas");
	assert!(betas.iter().any(|beta| beta == "server-side-fallback-2026-07-01"));
	assert!(params.get("temperature").is_none());
	assert_eq!(params["fallbacks"][0]["model"], "claude-opus-4-8");
	assert_eq!(built.provider_thinking_level, None);
}

#[test]
fn build_params_maps_thinking_and_tools() {
	let mut model = model();
	model.id = String::from("claude-sonnet-4-5");
	model.max_tokens = 64000.0;
	model.compat.as_mut().unwrap().force_adaptive_thinking = Some(false);
	let context = normalize_context(&Context {
		system_prompt: Some(String::from("Sys")),
		messages: vec![Message::User(UserMessage {
			role: String::from("user"),
			content: "Hi".into(),
			timestamp: 1,
		})],
		tools: Some(vec![Tool {
			name: String::from("read"),
			description: String::from("Read"),
			parameters: serde_json::json!({ "type": "object", "properties": { "path": { "type": "string" } }, "required": ["path"] }),
			constrained_sampling: None,
		}]),
	});
	let built = build_params(
		&model,
		&context,
		false,
		&AnthropicOptions {
			thinking_enabled: Some(true),
			thinking_budget_tokens: Some(2048.0),
			..AnthropicOptions::default()
		},
		BuildParamsFlags {
			disable_preferred_strict_tools: false,
			message_threads: false,
		},
	)
	.unwrap();
	assert_eq!(built.params["thinking"]["type"], "enabled");
	assert_eq!(built.params["thinking"]["budget_tokens"], 2048);
	assert_eq!(built.params["thinking"]["display"], "summarized");
	assert_eq!(built.params["tools"][0]["name"], "read");
	assert_eq!(
		built.params["tools"][0]["input_schema"]["required"],
		serde_json::json!(["path"])
	);
	assert_eq!(built.params["tools"][0]["eager_input_streaming"], true);
}

async fn mock_server(status: u16, body: String) -> (String, Arc<Mutex<String>>) {
	let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
	let address = listener.local_addr().unwrap();
	let request_body = Arc::new(Mutex::new(String::new()));
	let captured = request_body.clone();
	tokio::spawn(async move {
		let (mut socket, _) = listener.accept().await.unwrap();
		let mut buffer = Vec::new();
		let mut chunk = [0u8; 4096];
		loop {
			let read = socket.read(&mut chunk).await.unwrap();
			if read == 0 {
				break;
			}
			buffer.extend_from_slice(&chunk[..read]);
			let text = String::from_utf8_lossy(&buffer);
			if let Some(end) = text.find("\r\n\r\n") {
				let content_length = text[..end]
					.lines()
					.find_map(|line| {
						line.to_ascii_lowercase()
							.strip_prefix("content-length:")
							.and_then(|value| value.trim().parse::<usize>().ok())
					})
					.unwrap_or(0);
				if buffer.len() >= end + 4 + content_length {
					*captured.lock().unwrap() = text[end + 4..end + 4 + content_length].to_string();
					break;
				}
			}
		}
		let reason = if status == 200 { "OK" } else { "Bad Request" };
		let response = format!(
			"HTTP/1.1 {status} {reason}\r\ncontent-type: text/event-stream\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{body}",
			body.len()
		);
		socket.write_all(response.as_bytes()).await.unwrap();
		socket.shutdown().await.ok();
	});
	(format!("http://{address}"), request_body)
}

fn sse(events: &[(Option<&str>, &str)]) -> String {
	let mut body = String::new();
	for (event, data) in events {
		if let Some(event) = event {
			body.push_str(&format!("event: {event}\n"));
		}
		body.push_str(&format!("data: {data}\n\n"));
	}
	body
}

async fn collect(
	mut stream: AssistantMessageEventStream,
) -> (Vec<AssistantMessageEvent>, rusty_ai::types::AssistantMessage) {
	let mut events = Vec::new();
	while let Some(event) = stream.next().await {
		events.push(event);
	}
	(events, stream.result().await)
}

#[tokio::test]
async fn streams_text_thinking_and_tool_calls_over_sse() {
	let events = sse(&[
		(
			Some("message_start"),
			r#"{"type":"message_start","message":{"id":"msg_1","model":"claude-sonnet-4-5","usage":{"input_tokens":10,"output_tokens":1,"cache_read_input_tokens":2,"cache_creation_input_tokens":3,"cache_creation":{"ephemeral_1h_input_tokens":1}},"input_transformations":[{"type":"cache"}]}}"#,
		),
		(
			Some("content_block_start"),
			r#"{"type":"content_block_start","index":0,"content_block":{"type":"thinking","thinking":"","signature":""}}"#,
		),
		(
			Some("content_block_delta"),
			r#"{"type":"content_block_delta","index":0,"delta":{"type":"thinking_delta","thinking":"Hmm"}}"#,
		),
		(
			Some("content_block_delta"),
			r#"{"type":"content_block_delta","index":0,"delta":{"type":"signature_delta","signature":"sig"}}"#,
		),
		(Some("content_block_stop"), r#"{"type":"content_block_stop","index":0}"#),
		(
			Some("content_block_start"),
			r#"{"type":"content_block_start","index":1,"content_block":{"type":"text","text":""}}"#,
		),
		(
			Some("content_block_delta"),
			r#"{"type":"content_block_delta","index":1,"delta":{"type":"text_delta","text":"Hi "}}"#,
		),
		(
			Some("content_block_delta"),
			r#"{"type":"content_block_delta","index":1,"delta":{"type":"text_delta","text":"there"}}"#,
		),
		(Some("content_block_stop"), r#"{"type":"content_block_stop","index":1}"#),
		(
			Some("content_block_start"),
			r#"{"type":"content_block_start","index":2,"content_block":{"type":"tool_use","id":"toolu_1","name":"read","input":{}}}"#,
		),
		(
			Some("content_block_delta"),
			r#"{"type":"content_block_delta","index":2,"delta":{"type":"input_json_delta","partial_json":"{\"path\":\"a.txt\""}}"#,
		),
		(
			Some("content_block_delta"),
			r#"{"type":"content_block_delta","index":2,"delta":{"type":"input_json_delta","partial_json":"}"}}"#,
		),
		(Some("content_block_stop"), r#"{"type":"content_block_stop","index":2}"#),
		(
			Some("message_delta"),
			r#"{"type":"message_delta","delta":{"stop_reason":"tool_use"},"usage":{"output_tokens":5,"output_tokens_details":{"thinking_tokens":2}}}"#,
		),
		(Some("message_stop"), r#"{"type":"message_stop"}"#),
	]);
	let (url, request_body) = mock_server(200, events).await;
	let mut model = model();
	model.base_url = url;
	model.id = String::from("claude-sonnet-4-5");
	let options = AnthropicOptions {
		stream: StreamOptions {
			api_key: Some(String::from("sk-test")),
			..Default::default()
		},
		..AnthropicOptions::default()
	};
	let (events, message) = collect(rusty_ai::api::anthropic_messages::stream(
		&model,
		&context(),
		Some(options),
	))
	.await;
	assert!(
		events
			.iter()
			.any(|event| matches!(event, AssistantMessageEvent::Start { .. }))
	);
	let text: String = events
		.iter()
		.filter_map(|event| match event {
			AssistantMessageEvent::TextDelta { delta, .. } => Some(delta.clone()),
			_ => None,
		})
		.collect();
	assert_eq!(text, "Hi there");
	assert_eq!(message.response_id.as_deref(), Some("msg_1"));
	assert_eq!(message.stop_reason, StopReason::ToolUse);
	assert_eq!(message.usage.input, 10.0);
	assert_eq!(message.usage.output, 5.0);
	assert_eq!(message.usage.cache_read, 2.0);
	assert_eq!(message.usage.cache_write, 3.0);
	assert_eq!(message.usage.cache_write1h, Some(1.0));
	assert_eq!(message.usage.reasoning, Some(2.0));
	assert_eq!(message.usage.total_tokens, 20.0);
	assert!(message.usage.cost.total > 0.0);
	match &message.content[0] {
		ContentBlock::Thinking(thinking) => {
			assert_eq!(thinking.thinking, "Hmm");
			assert_eq!(thinking.thinking_signature.as_deref(), Some("sig"));
		}
		other => panic!("expected thinking, got {other:?}"),
	}
	match &message.content[2] {
		ContentBlock::ToolCall(call) => {
			assert_eq!(call.id, "toolu_1");
			assert_eq!(call.arguments["path"], "a.txt");
		}
		other => panic!("expected tool call, got {other:?}"),
	}
	assert!(message.diagnostics.as_ref().is_some_and(|diagnostics| {
		diagnostics
			.iter()
			.any(|diagnostic| diagnostic.diagnostic_type == "anthropic_input_transformations")
	}));
	let request: serde_json::Value = serde_json::from_str(&request_body.lock().unwrap()).expect("request body JSON");
	assert_eq!(request["stream"], true);
	assert_eq!(request["messages"][0]["content"][0]["text"], "Hi");
	assert_eq!(request["system"][0]["text"], "Be nice.");
}

#[tokio::test]
async fn maps_http_error_to_error_event() {
	let (url, _) = mock_server(
		400,
		String::from(r#"{"error":{"type":"invalid_request_error","message":"bad"}}"#),
	)
	.await;
	let mut model = model();
	model.base_url = url;
	let options = AnthropicOptions {
		stream: StreamOptions {
			api_key: Some(String::from("sk-test")),
			..Default::default()
		},
		..AnthropicOptions::default()
	};
	let (events, message) = collect(rusty_ai::api::anthropic_messages::stream(
		&model,
		&context(),
		Some(options),
	))
	.await;
	assert!(
		events
			.iter()
			.any(|event| matches!(event, AssistantMessageEvent::Error { .. }))
	);
	assert_eq!(message.stop_reason, StopReason::Error);
	assert!(message.error_message.unwrap().contains("bad"));
}

#[tokio::test]
async fn missing_auth_fails_loudly() {
	let model = model();
	let (events, message) = collect(rusty_ai::api::anthropic_messages::stream(&model, &context(), None)).await;
	assert!(
		events
			.iter()
			.any(|event| matches!(event, AssistantMessageEvent::Error { .. }))
	);
	assert!(message.error_message.unwrap().contains("No API key"));
}

#[test]
fn temperature_follows_model_compat() {
	let mut options = AnthropicOptions::default();
	options.stream.temperature = Some(0.0);
	let mut opus_47 = get_builtin_model("anthropic", "claude-opus-4-7")
		.expect("model")
		.clone();
	opus_47.base_url = String::from("http://127.0.0.1:9");
	let built = build_params(
		&opus_47,
		&context(),
		false,
		&options,
		BuildParamsFlags {
			disable_preferred_strict_tools: false,
			message_threads: false,
		},
	)
	.unwrap();
	assert!(built.params.get("temperature").is_none());

	let mut opus_46 = get_builtin_model("anthropic", "claude-opus-4-6")
		.expect("model")
		.clone();
	opus_46.base_url = String::from("http://127.0.0.1:9");
	let built = build_params(
		&opus_46,
		&context(),
		false,
		&options,
		BuildParamsFlags {
			disable_preferred_strict_tools: false,
			message_threads: false,
		},
	)
	.unwrap();
	assert_eq!(built.params["temperature"], 0);
}

fn thinking_context(signature: &str, thinking: &str) -> rusty_ai::types::TranscriptContext {
	let assistant = rusty_ai::types::AssistantMessage {
		role: String::from("assistant"),
		content: vec![ContentBlock::Thinking(rusty_ai::types::ThinkingContent {
			thinking: thinking.to_string(),
			thinking_signature: Some(signature.to_string()),
			redacted: None,
		})],
		provider: String::from("xiaomi-token-plan-ams"),
		api: String::from("anthropic-messages"),
		model: String::from("mimo-v2.6-pro"),
		stop_reason: StopReason::Stop,
		timestamp: 2,
		..rusty_ai::types::AssistantMessage::default()
	};
	normalize_context(&Context {
		system_prompt: None,
		messages: vec![
			Message::User(UserMessage {
				role: String::from("user"),
				content: "first".into(),
				timestamp: 1,
			}),
			Message::Assistant(assistant),
			Message::User(UserMessage {
				role: String::from("user"),
				content: "second".into(),
				timestamp: 3,
			}),
		],
		tools: None,
	})
}

fn empty_signature_model(allow: Option<bool>) -> rusty_ai::types::Model {
	let mut model = rusty_ai::types::Model {
		id: String::from("mimo-v2.6-pro"),
		name: String::from("MiMo"),
		api: String::from("anthropic-messages"),
		provider: String::from("xiaomi-token-plan-ams"),
		base_url: String::from("http://127.0.0.1:9/anthropic"),
		reasoning: true,
		input: vec![rusty_ai::model_schema::ModelInputModality::Text],
		context_window: 1048576.0,
		max_tokens: 1024.0,
		..rusty_ai::types::Model::default()
	};
	model.compat = allow.map(|allow| rusty_ai::model_schema::ModelCompat {
		allow_empty_signature: Some(allow),
		..rusty_ai::model_schema::ModelCompat::default()
	});
	model
}

#[test]
fn empty_thinking_signature_becomes_text_by_default() {
	let built = build_params(
		&empty_signature_model(None),
		&thinking_context("", "internal reasoning"),
		false,
		&AnthropicOptions::default(),
		BuildParamsFlags {
			disable_preferred_strict_tools: false,
			message_threads: false,
		},
	)
	.unwrap();
	let assistant = built.params["messages"]
		.as_array()
		.unwrap()
		.iter()
		.find(|message| message["role"] == "assistant")
		.expect("assistant");
	assert_eq!(
		assistant["content"],
		serde_json::json!([{ "type": "text", "text": "internal reasoning" }])
	);
}

#[test]
fn empty_thinking_signature_is_preserved_with_compat() {
	let built = build_params(
		&empty_signature_model(Some(true)),
		&thinking_context("", "internal reasoning"),
		false,
		&AnthropicOptions::default(),
		BuildParamsFlags {
			disable_preferred_strict_tools: false,
			message_threads: false,
		},
	)
	.unwrap();
	let assistant = built.params["messages"]
		.as_array()
		.unwrap()
		.iter()
		.find(|message| message["role"] == "assistant")
		.expect("assistant");
	assert_eq!(assistant["content"][0]["type"], "thinking");
	assert_eq!(assistant["content"][0]["signature"], "");
}
