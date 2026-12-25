//! Chat Completions wire tests: request body shape and SSE mapping.

use std::sync::{Arc, Mutex};

use rusty_ai::api::openai_completions::{OpenAICompletionsOptions, build_params, get_compat, stream};
use rusty_ai::model_catalog::get_builtin_model;
use rusty_ai::model_schema::CacheRetention;
use rusty_ai::types::{AssistantMessageEvent, ContentBlock, Context, Message, StopReason, StreamOptions, UserMessage};
use rusty_ai::utils::event_stream::AssistantMessageEventStream;
use rusty_ai::utils::transcript::normalize_context;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;

fn model() -> rusty_ai::types::Model {
	get_builtin_model("deepseek", "deepseek-flash")
		.expect("catalog")
		.clone()
}

fn context() -> rusty_ai::types::TranscriptContext {
	normalize_context(&Context {
		system_prompt: Some(String::from("Be brief.")),
		messages: vec![Message::User(UserMessage {
			role: String::from("user"),
			content: "Hi".into(),
			timestamp: 1,
		})],
		tools: None,
	})
}

#[test]
fn build_params_uses_deepseek_compat() {
	let model = model();
	let compat = get_compat(&model);
	let options = OpenAICompletionsOptions {
		stream: StreamOptions {
			max_tokens: Some(1000.0),
			..Default::default()
		},
		..OpenAICompletionsOptions::default()
	};
	let params = build_params(
		&model,
		&context(),
		&options,
		&compat,
		CacheRetention::Short,
		&Default::default(),
	)
	.unwrap();
	assert_eq!(params["model"], "deepseek-flash");
	assert_eq!(params["stream"], true);
	assert_eq!(params["stream_options"]["include_usage"], true);
	assert_eq!(params["max_tokens"], 1000);
	assert!(params.get("max_completion_tokens").is_none());
	assert!(params.get("store").is_none());
	assert_eq!(params["messages"][0]["role"], "system");
	assert_eq!(params["messages"][0]["content"], "Be brief.");
	assert_eq!(params["messages"][1]["content"], "Hi");
	assert_eq!(params["thinking"], serde_json::json!({ "type": "disabled" }));
}

#[test]
fn build_params_maps_reasoning_effort() {
	let model = model();
	let compat = get_compat(&model);
	let options = OpenAICompletionsOptions {
		stream: StreamOptions {
			max_tokens: Some(1000.0),
			..Default::default()
		},
		reasoning_effort: Some(String::from("high")),
		..OpenAICompletionsOptions::default()
	};
	let params = build_params(
		&model,
		&context(),
		&options,
		&compat,
		CacheRetention::Short,
		&Default::default(),
	)
	.unwrap();
	assert_eq!(params["thinking"], serde_json::json!({ "type": "enabled" }));
	assert_eq!(params["reasoning_effort"], "high");
}

async fn mock_server(body: String) -> (String, Arc<Mutex<String>>) {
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
		let response = format!(
			"HTTP/1.1 200 OK\r\ncontent-type: text/event-stream\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{body}",
			body.len()
		);
		socket.write_all(response.as_bytes()).await.unwrap();
		socket.shutdown().await.ok();
	});
	(format!("http://{address}"), request_body)
}

fn sse(chunks: &[&str]) -> String {
	let mut body = String::new();
	for chunk in chunks {
		body.push_str(&format!("data: {chunk}\n\n"));
	}
	body.push_str("data: [DONE]\n\n");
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
async fn streams_text_tool_calls_and_usage() {
	let body = sse(&[
		r#"{"id":"chatcmpl-1","model":"deepseek-flash","choices":[{"index":0,"delta":{"role":"assistant","content":""},"finish_reason":null}]}"#,
		r#"{"id":"chatcmpl-1","choices":[{"index":0,"delta":{"content":"Hello "},"finish_reason":null}]}"#,
		r#"{"id":"chatcmpl-1","choices":[{"index":0,"delta":{"content":"there"},"finish_reason":null}]}"#,
		r#"{"id":"chatcmpl-1","choices":[{"index":0,"delta":{"tool_calls":[{"index":0,"id":"call_1","type":"function","function":{"name":"read","arguments":"{\"path\":"}}]},"finish_reason":null}]}"#,
		r#"{"id":"chatcmpl-1","choices":[{"index":0,"delta":{"tool_calls":[{"index":0,"function":{"arguments":"\"a.txt\"}"}}]},"finish_reason":null}]}"#,
		r#"{"id":"chatcmpl-1","choices":[{"index":0,"delta":{},"finish_reason":"tool_calls"}]}"#,
		r#"{"id":"chatcmpl-1","choices":[],"usage":{"prompt_tokens":10,"completion_tokens":5,"total_tokens":15,"prompt_tokens_details":{"cached_tokens":2},"completion_tokens_details":{"reasoning_tokens":1}}}"#,
	]);
	let (url, request_body) = mock_server(body).await;
	let mut model = model();
	model.base_url = url;
	let options = OpenAICompletionsOptions {
		stream: StreamOptions {
			api_key: Some(String::from("sk-test")),
			..Default::default()
		},
		..OpenAICompletionsOptions::default()
	};
	let (events, message) = collect(stream(&model, &context(), Some(options))).await;
	let text: String = events
		.iter()
		.filter_map(|event| match event {
			AssistantMessageEvent::TextDelta { delta, .. } => Some(delta.clone()),
			_ => None,
		})
		.collect();
	assert_eq!(text, "Hello there");
	assert_eq!(message.stop_reason, StopReason::ToolUse);
	assert_eq!(message.response_id.as_deref(), Some("chatcmpl-1"));
	assert_eq!(message.usage.input, 8.0);
	assert_eq!(message.usage.cache_read, 2.0);
	assert_eq!(message.usage.output, 5.0);
	assert_eq!(message.usage.reasoning, Some(1.0));
	assert!(message.usage.cost.total > 0.0);
	match &message.content[1] {
		ContentBlock::ToolCall(call) => {
			assert_eq!(call.id, "call_1");
			assert_eq!(call.arguments["path"], "a.txt");
		}
		other => panic!("expected tool call, got {other:?}"),
	}
	let request: serde_json::Value = serde_json::from_str(&request_body.lock().unwrap()).unwrap();
	assert_eq!(request["stream"], true);
	assert_eq!(request["messages"][1]["content"], "Hi");
}

#[tokio::test]
async fn maps_content_filter_to_error() {
	let body = sse(&[r#"{"id":"x","choices":[{"index":0,"delta":{},"finish_reason":"content_filter"}]}"#]);
	let (url, _) = mock_server(body).await;
	let mut model = model();
	model.base_url = url;
	let options = OpenAICompletionsOptions {
		stream: StreamOptions {
			api_key: Some(String::from("sk-test")),
			..Default::default()
		},
		..OpenAICompletionsOptions::default()
	};
	let (events, message) = collect(stream(&model, &context(), Some(options))).await;
	assert!(
		events
			.iter()
			.any(|event| matches!(event, AssistantMessageEvent::Error { .. }))
	);
	assert_eq!(message.stop_reason, StopReason::Error);
	assert!(message.error_message.unwrap().contains("content_filter"));
}

fn openai_model() -> rusty_ai::types::Model {
	rusty_ai::types::Model {
		id: String::from("gpt-4o-mini"),
		name: String::from("GPT-4o mini"),
		api: String::from("openai-completions"),
		provider: String::from("openai"),
		base_url: String::from("https://api.openai.com/v1"),
		context_window: 128000.0,
		max_tokens: 16384.0,
		..rusty_ai::types::Model::default()
	}
}

#[test]
fn prompt_cache_key_and_retention() {
	let model = openai_model();
	let compat = get_compat(&model);
	let options = OpenAICompletionsOptions {
		stream: StreamOptions {
			session_id: Some(String::from("session-123")),
			..Default::default()
		},
		..Default::default()
	};
	let params = build_params(
		&model,
		&context(),
		&options,
		&compat,
		CacheRetention::Short,
		&Default::default(),
	)
	.unwrap();
	assert_eq!(params["prompt_cache_key"], "session-123");
	assert!(params.get("prompt_cache_retention").is_none());

	let params = build_params(
		&model,
		&context(),
		&options,
		&compat,
		CacheRetention::Long,
		&Default::default(),
	)
	.unwrap();
	assert_eq!(params["prompt_cache_key"], "session-123");
	assert_eq!(params["prompt_cache_retention"], "24h");

	let params = build_params(
		&model,
		&context(),
		&options,
		&compat,
		CacheRetention::None,
		&Default::default(),
	)
	.unwrap();
	assert!(params.get("prompt_cache_key").is_none());
}

#[test]
fn openrouter_anthropic_cache_control_wraps_last_text_and_tools() {
	let mut model = rusty_ai::model_catalog::get_builtin_model("openrouter", "anthropic/claude-opus-4.1")
		.expect("catalog")
		.clone();
	model.base_url = String::from("https://openrouter.ai/api/v1");
	let ctx = normalize_context(&Context {
		system_prompt: Some(String::from("Be brief.")),
		messages: vec![Message::User(UserMessage {
			role: String::from("user"),
			content: "Hi".into(),
			timestamp: 1,
		})],
		tools: Some(vec![rusty_ai::types::Tool {
			name: String::from("read"),
			description: String::from("Read a file"),
			parameters: serde_json::json!({ "type": "object", "properties": { "path": { "type": "string" } } }),
			constrained_sampling: None,
		}]),
	});
	let compat = get_compat(&model);
	let params = build_params(
		&model,
		&ctx,
		&OpenAICompletionsOptions::default(),
		&compat,
		CacheRetention::Short,
		&Default::default(),
	)
	.unwrap();
	let messages = params["messages"].as_array().unwrap();
	let last = messages.last().unwrap();
	assert_eq!(last["role"], "user");
	assert_eq!(last["content"][0]["type"], "text");
	assert_eq!(last["content"][0]["cache_control"]["type"], "ephemeral");
	let tools = params["tools"].as_array().unwrap();
	assert_eq!(tools[0]["cache_control"]["type"], "ephemeral");
}

#[test]
fn cache_marker_moves_to_tool_result_message() {
	let mut model = rusty_ai::model_catalog::get_builtin_model("openrouter", "anthropic/claude-opus-4.1")
		.expect("catalog")
		.clone();
	model.base_url = String::from("https://example.com/v1");
	model.compat = Some(rusty_ai::model_schema::ModelCompat {
		cache_control_format: Some(String::from("anthropic")),
		..rusty_ai::model_schema::ModelCompat::default()
	});
	let assistant = rusty_ai::types::AssistantMessage {
		role: String::from("assistant"),
		content: vec![ContentBlock::ToolCall(rusty_ai::types::ToolCall {
			id: String::from("call_1"),
			name: String::from("read"),
			arguments: serde_json::json!({ "path": "README.md" }).as_object().cloned().unwrap(),
			..rusty_ai::types::ToolCall::default()
		})],
		api: String::from("openai-completions"),
		provider: String::from("openrouter"),
		model: model.id.clone(),
		stop_reason: StopReason::ToolUse,
		timestamp: 2,
		..rusty_ai::types::AssistantMessage::default()
	};
	let ctx = normalize_context(&Context {
		system_prompt: Some(String::from("System prompt")),
		messages: vec![
			Message::User(UserMessage {
				role: String::from("user"),
				content: "Read the file".into(),
				timestamp: 1,
			}),
			Message::Assistant(assistant),
			Message::ToolResult(rusty_ai::types::ToolResultMessage {
				role: String::from("toolResult"),
				tool_call_id: String::from("call_1"),
				tool_name: String::from("read"),
				content: vec![ContentBlock::Text(rusty_ai::types::TextContent {
					text: String::from("file contents"),
					text_signature: None,
				})],
				is_error: false,
				timestamp: 3,
				..rusty_ai::types::ToolResultMessage::default()
			}),
		],
		tools: None,
	});
	let params = build_params(
		&model,
		&ctx,
		&OpenAICompletionsOptions::default(),
		&get_compat(&model),
		CacheRetention::Short,
		&Default::default(),
	)
	.unwrap();
	let messages = params["messages"].as_array().unwrap();
	let user = messages.iter().find(|message| message["role"] == "user").unwrap();
	assert_eq!(user["content"], "Read the file");
	let tool = messages.last().unwrap();
	assert_eq!(tool["role"], "tool");
	assert_eq!(tool["content"][0]["cache_control"]["type"], "ephemeral");
}
