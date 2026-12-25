//! OpenAI Responses wire tests.

use std::sync::{Arc, Mutex};

use rusty_ai::api::openai_responses::{OpenAIResponsesOptions, build_params, get_compat, stream};
use rusty_ai::model_catalog::get_builtin_model;
use rusty_ai::types::{AssistantMessageEvent, ContentBlock, Context, Message, StopReason, StreamOptions, UserMessage};
use rusty_ai::utils::event_stream::AssistantMessageEventStream;
use rusty_ai::utils::transcript::normalize_context;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;

fn model() -> rusty_ai::types::Model {
	get_builtin_model("openai", "chat-latest").expect("catalog").clone()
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
fn build_params_uses_responses_shape() {
	let model = model();
	let compat = get_compat(&model);
	let options = OpenAIResponsesOptions {
		stream: StreamOptions {
			max_tokens: Some(100.0),
			..Default::default()
		},
		..OpenAIResponsesOptions::default()
	};
	let params = build_params(&model, &context(), &options, &compat, &Default::default(), None);
	assert_eq!(params["model"], "chat-latest");
	assert_eq!(params["stream"], true);
	assert_eq!(params["store"], false);
	assert_eq!(params["max_output_tokens"], 100);
	assert_eq!(params["input"][0]["content"], "Be brief.");
	assert_eq!(params["input"][1]["content"][0]["type"], "input_text");
	assert_eq!(params["input"][1]["content"][0]["text"], "Hi");
	assert_eq!(params["reasoning"]["effort"], "none");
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

fn sse(events: &[&str]) -> String {
	events
		.iter()
		.map(|event| format!("data: {event}\n\n"))
		.collect::<String>()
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
async fn streams_text_and_usage() {
	let body = sse(&[
		r#"{"type":"response.created","response":{"id":"resp_1"}}"#,
		r#"{"type":"response.output_item.added","output_index":0,"item":{"type":"message","id":"msg_1","role":"assistant","content":[],"status":"in_progress"}}"#,
		r#"{"type":"response.output_text.delta","output_index":0,"delta":"Hello "}"#,
		r#"{"type":"response.output_text.delta","output_index":0,"delta":"there"}"#,
		r#"{"type":"response.output_item.done","output_index":0,"item":{"type":"message","id":"msg_1","role":"assistant","status":"completed","content":[{"type":"output_text","text":"Hello there","annotations":[]}]}}"#,
		r#"{"type":"response.completed","response":{"id":"resp_1","status":"completed","usage":{"input_tokens":10,"output_tokens":4,"total_tokens":14,"input_tokens_details":{"cached_tokens":2},"output_tokens_details":{"reasoning_tokens":1}}}}"#,
	]);
	let (url, request_body) = mock_server(body).await;
	let mut model = model();
	model.base_url = url;
	let options = OpenAIResponsesOptions {
		stream: StreamOptions {
			api_key: Some(String::from("sk-test")),
			..Default::default()
		},
		..OpenAIResponsesOptions::default()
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
	assert_eq!(message.response_id.as_deref(), Some("resp_1"));
	assert_eq!(message.stop_reason, StopReason::Stop);
	assert_eq!(message.usage.input, 8.0);
	assert_eq!(message.usage.cache_read, 2.0);
	assert_eq!(message.usage.output, 4.0);
	assert_eq!(message.usage.reasoning, Some(1.0));
	assert_eq!(message.usage.total_tokens, 14.0);
	match &message.content[0] {
		ContentBlock::Text(text) => {
			assert_eq!(text.text, "Hello there");
			assert!(text.text_signature.as_deref().unwrap_or_default().contains("msg_1"));
		}
		other => panic!("expected text, got {other:?}"),
	}
	let request: serde_json::Value = serde_json::from_str(&request_body.lock().unwrap()).unwrap();
	assert_eq!(request["input"][1]["content"][0]["text"], "Hi");
}

#[tokio::test]
async fn streams_function_call() {
	let body = sse(&[
		r#"{"type":"response.created","response":{"id":"resp_2"}}"#,
		r#"{"type":"response.output_item.added","output_index":0,"item":{"type":"function_call","id":"fc_1","call_id":"call_1","name":"read","arguments":""}}"#,
		r#"{"type":"response.function_call_arguments.delta","output_index":0,"delta":"{\"path\":"}"#,
		r#"{"type":"response.function_call_arguments.delta","output_index":0,"delta":"\"a.txt\"}"}"#,
		r#"{"type":"response.output_item.done","output_index":0,"item":{"type":"function_call","id":"fc_1","call_id":"call_1","name":"read","arguments":"{\"path\":\"a.txt\"}","status":"completed"}}"#,
		r#"{"type":"response.completed","response":{"id":"resp_2","status":"completed","usage":{"input_tokens":5,"output_tokens":2,"total_tokens":7}}}"#,
	]);
	let (url, _) = mock_server(body).await;
	let mut model = model();
	model.base_url = url;
	let options = OpenAIResponsesOptions {
		stream: StreamOptions {
			api_key: Some(String::from("sk-test")),
			..Default::default()
		},
		..OpenAIResponsesOptions::default()
	};
	let (_events, message) = collect(stream(&model, &context(), Some(options))).await;
	assert_eq!(message.stop_reason, StopReason::ToolUse);
	match &message.content[0] {
		ContentBlock::ToolCall(call) => {
			assert_eq!(call.id, "call_1|fc_1");
			assert_eq!(call.arguments["path"], "a.txt");
		}
		other => panic!("expected tool call, got {other:?}"),
	}
}

#[tokio::test]
async fn maps_incomplete_max_output_tokens_to_length() {
	let body = sse(&[
		r#"{"type":"response.incomplete","response":{"id":"r","status":"incomplete","incomplete_details":{"reason":"max_output_tokens"},"usage":{"input_tokens":1,"output_tokens":2,"total_tokens":3}}}"#,
	]);
	let (url, _) = mock_server(body).await;
	let mut model = model();
	model.base_url = url;
	let options = OpenAIResponsesOptions {
		stream: StreamOptions {
			api_key: Some(String::from("sk-test")),
			..Default::default()
		},
		..OpenAIResponsesOptions::default()
	};
	let (_events, message) = collect(stream(&model, &context(), Some(options))).await;
	assert_eq!(message.stop_reason, StopReason::Length);
	assert_eq!(message.raw_stop_reason.as_deref(), Some("incomplete.max_output_tokens"));
}
