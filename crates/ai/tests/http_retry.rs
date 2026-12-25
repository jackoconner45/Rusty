//! Provider retry policy exercised through the Chat Completions stream.

use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

use rusty_ai::api::openai_completions::{OpenAICompletionsOptions, stream};
use rusty_ai::types::{AssistantMessageEvent, Context, Message, StopReason, StreamOptions, UserMessage};
use rusty_ai::utils::transcript::normalize_context;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;

const OK_BODY: &str = "data: {\"id\":\"x\",\"choices\":[{\"index\":0,\"delta\":{\"content\":\"ok\"},\"finish_reason\":null}]}\n\ndata: {\"id\":\"x\",\"choices\":[{\"index\":0,\"delta\":{},\"finish_reason\":\"stop\"}]}\n\ndata: [DONE]\n\n";

async fn server(responses: Vec<(u16, String)>, attempts: Arc<AtomicUsize>) -> String {
	let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
	let address = listener.local_addr().unwrap();
	tokio::spawn(async move {
		for (status, body) in responses {
			let Ok((mut socket, _)) = listener.accept().await else {
				break;
			};
			attempts.fetch_add(1, Ordering::SeqCst);
			let mut buffer = Vec::new();
			let mut chunk = [0u8; 4096];
			loop {
				let read = socket.read(&mut chunk).await.unwrap();
				if read == 0 {
					break;
				}
				buffer.extend_from_slice(&chunk[..read]);
				if buffer.windows(4).any(|window| window == b"\r\n\r\n") {
					break;
				}
			}
			let reason = if status == 200 { "OK" } else { "Internal Server Error" };
			let response = format!(
				"HTTP/1.1 {status} {reason}\r\ncontent-type: text/event-stream\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{body}",
				body.len()
			);
			socket.write_all(response.as_bytes()).await.unwrap();
			socket.shutdown().await.ok();
		}
	});
	format!("http://{address}")
}

fn model(url: String) -> rusty_ai::types::Model {
	rusty_ai::types::Model {
		id: String::from("deepseek-flash"),
		name: String::from("DeepSeek"),
		api: String::from("openai-completions"),
		provider: String::from("deepseek"),
		base_url: url,
		context_window: 1000.0,
		max_tokens: 100.0,
		..rusty_ai::types::Model::default()
	}
}

fn context() -> rusty_ai::types::TranscriptContext {
	normalize_context(&Context {
		system_prompt: None,
		messages: vec![Message::User(UserMessage {
			role: String::from("user"),
			content: "Hi".into(),
			timestamp: 1,
		})],
		tools: None,
	})
}

async fn run(url: String, max_retries: u32) -> (rusty_ai::types::AssistantMessage, Vec<AssistantMessageEvent>) {
	let options = OpenAICompletionsOptions {
		stream: StreamOptions {
			api_key: Some(String::from("k")),
			max_retries: Some(max_retries),
			max_retry_delay_ms: Some(0),
			..StreamOptions::default()
		},
		..OpenAICompletionsOptions::default()
	};
	let mut stream = stream(&model(url), &context(), Some(options));
	let mut events = Vec::new();
	while let Some(event) = stream.next().await {
		events.push(event);
	}
	(stream.result().await, events)
}

#[tokio::test]
async fn retries_transient_5xx() {
	let attempts = Arc::new(AtomicUsize::new(0));
	let url = server(
		vec![
			(500, String::from("{\"error\":{\"message\":\"boom\"}}")),
			(200, OK_BODY.to_string()),
		],
		attempts.clone(),
	)
	.await;
	let (message, events) = run(url, 1).await;
	assert_eq!(attempts.load(Ordering::SeqCst), 2);
	assert_eq!(message.stop_reason, StopReason::Stop);
	assert!(
		events
			.iter()
			.any(|event| matches!(event, AssistantMessageEvent::Done { .. }))
	);
}

#[tokio::test]
async fn does_not_retry_client_errors() {
	let attempts = Arc::new(AtomicUsize::new(0));
	let url = server(
		vec![(400, String::from("{\"error\":{\"message\":\"bad key\"}}"))],
		attempts.clone(),
	)
	.await;
	let (message, events) = run(url, 3).await;
	assert_eq!(attempts.load(Ordering::SeqCst), 1);
	assert_eq!(message.stop_reason, StopReason::Error);
	assert!(message.error_message.unwrap().contains("bad key"));
	assert!(
		events
			.iter()
			.any(|event| matches!(event, AssistantMessageEvent::Error { .. }))
	);
}
