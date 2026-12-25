//! Parity tests for the OpenAI Codex WebSocket session cache and continuation state.

mod support;

use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use base64::Engine;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use futures::{SinkExt, StreamExt};
use rusty_ai::api::openai_codex_responses::{
	OpenAICodexResponsesOptions, close_open_ai_codex_websocket_sessions, get_open_ai_codex_websocket_debug_stats,
	reset_open_ai_codex_websocket_debug_stats, stream as codex_stream,
};
use rusty_ai::model_schema::ModelInputModality;
use rusty_ai::types::{Context, Model, StopReason, StreamOptions, Transport, UserMessage};
use rusty_ai::utils::transcript::normalize_context;
use serde_json::{Value, json};
use tokio::net::TcpListener;
use tokio::task::JoinHandle;
use tokio_tungstenite::accept_async;
use tokio_tungstenite::tungstenite::Message as WsMessage;

fn mock_token(account: &str) -> String {
	let payload = json!({"https://api.openai.com/auth": {"chatgpt_account_id": account}});
	format!("aaa.{}.bbb", URL_SAFE_NO_PAD.encode(payload.to_string()))
}

fn codex_model(base_url: &str) -> Model {
	Model {
		id: String::from("gpt-5.1-codex"),
		name: String::from("GPT-5.1 Codex"),
		api: String::from("openai-codex-responses"),
		provider: String::from("openai-codex"),
		base_url: base_url.to_string(),
		reasoning: true,
		input: vec![ModelInputModality::Text],
		context_window: 400_000.0,
		max_tokens: 128_000.0,
		..Model::default()
	}
}

fn user(text: &str, timestamp: i64) -> rusty_ai::types::Message {
	rusty_ai::types::Message::User(UserMessage {
		role: String::from("user"),
		content: text.to_string().into(),
		timestamp,
	})
}

async fn start_codex_server() -> (String, Arc<Mutex<Vec<Value>>>, Arc<AtomicUsize>, JoinHandle<()>) {
	let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
	let address = listener.local_addr().unwrap();
	let base = format!("http://{address}");
	let requests = Arc::new(Mutex::new(Vec::new()));
	let connections = Arc::new(AtomicUsize::new(0));
	let requests_task = Arc::clone(&requests);
	let connections_task = Arc::clone(&connections);
	let handle = tokio::spawn(async move {
		while let Ok((stream, _)) = listener.accept().await {
			connections_task.fetch_add(1, Ordering::SeqCst);
			let requests = Arc::clone(&requests_task);
			tokio::spawn(async move {
				let Ok(ws) = accept_async(stream).await else {
					return;
				};
				let (mut write, mut read) = ws.split();
				let mut response_number = 0usize;
				while let Some(message) = read.next().await {
					let Ok(message) = message else { break };
					match message {
						WsMessage::Text(text) => {
							let body: Value = serde_json::from_str(&text).unwrap_or(Value::Null);
							requests.lock().unwrap().push(body.clone());
							response_number += 1;
							let response_id = format!("resp_{response_number}");
							let item = json!({
								"type": "message",
								"id": format!("msg_{response_number}"),
								"role": "assistant",
								"status": "completed",
								"content": [{"type": "output_text", "text": "OK"}],
							});
							let events = vec![
								json!({"type": "response.created", "response": {"id": response_id}}),
								json!({"type": "response.output_item.added", "output_index": 0, "item": {"type": "message", "id": format!("msg_{response_number}"), "role": "assistant", "status": "in_progress", "content": []}}),
								json!({"type": "response.content_part.added", "output_index": 0, "part": {"type": "output_text", "text": ""}}),
								json!({"type": "response.output_text.delta", "output_index": 0, "delta": "OK"}),
								json!({"type": "response.output_item.done", "output_index": 0, "item": item}),
								json!({"type": "response.completed", "response": {"id": response_id, "status": "completed", "usage": {"input_tokens": 5, "output_tokens": 1, "total_tokens": 6}}}),
							];
							for event in events {
								if write.send(WsMessage::Text(event.to_string().into())).await.is_err() {
									return;
								}
							}
						}
						WsMessage::Close(_) => break,
						_ => {}
					}
				}
			});
		}
	});
	(base, requests, connections, handle)
}

#[tokio::test]
async fn websocket_cached_reuses_connection_and_sends_input_delta() {
	let session_id = "rusty-websocket-cached-test";
	close_open_ai_codex_websocket_sessions(None);
	reset_open_ai_codex_websocket_debug_stats(None);
	let (base, requests, connections, server) = start_codex_server().await;
	let model = codex_model(&base);
	let options = |session: &str| OpenAICodexResponsesOptions {
		stream: StreamOptions {
			api_key: Some(mock_token("account-a")),
			session_id: Some(session.to_string()),
			transport: Some(Transport::WebsocketCached),
			..StreamOptions::default()
		},
		..OpenAICodexResponsesOptions::default()
	};
	let first_context = normalize_context(&Context {
		system_prompt: Some(String::from("You are helpful.")),
		messages: vec![user("Say hello", 1)],
		..Context::default()
	});
	let mut first_stream = codex_stream(&model, &first_context, Some(options(session_id)));
	while first_stream.next().await.is_some() {}
	let first = first_stream.result().await;
	assert_eq!(first.stop_reason, StopReason::Stop);
	assert_eq!(first.response_id.as_deref(), Some("resp_1"));
	let first_text = first
		.content
		.iter()
		.find_map(|block| block.as_text().map(|text| text.text.clone()))
		.unwrap_or_default();
	assert_eq!(first_text, "OK");

	let second_messages = vec![
		user("Say hello", 1),
		rusty_ai::types::Message::Assistant(first.clone()),
		user("Now finish", 2),
	];
	let second_context = normalize_context(&Context {
		system_prompt: Some(String::from("You are helpful.")),
		messages: second_messages,
		..Context::default()
	});
	let mut second_stream = codex_stream(&model, &second_context, Some(options(session_id)));
	while second_stream.next().await.is_some() {}
	let second = second_stream.result().await;
	assert_eq!(second.stop_reason, StopReason::Stop);
	assert_eq!(second.response_id.as_deref(), Some("resp_2"));

	let captured = requests.lock().unwrap();
	assert_eq!(captured.len(), 2);
	assert!(captured[0].get("previous_response_id").is_none());
	assert_eq!(
		captured[1].get("previous_response_id").and_then(Value::as_str),
		Some("resp_1")
	);
	let delta = captured[1]
		.get("input")
		.and_then(Value::as_array)
		.expect("delta input array");
	assert_eq!(delta.len(), 1);
	assert_eq!(delta[0]["role"], "user");
	assert_eq!(delta[0]["content"][0]["text"], "Now finish");
	assert_eq!(connections.load(Ordering::SeqCst), 1);
	let stats = get_open_ai_codex_websocket_debug_stats(session_id).expect("stats");
	assert_eq!(stats.requests, 2);
	assert_eq!(stats.connections_created, 1);
	assert_eq!(stats.connections_reused, 1);
	assert_eq!(stats.cached_context_requests, 2);
	assert_eq!(stats.full_context_requests, 1);
	assert_eq!(stats.delta_requests, 1);
	assert_eq!(stats.last_delta_input_items, Some(1));
	assert_eq!(stats.last_previous_response_id.as_deref(), Some("resp_1"));
	drop(captured);
	close_open_ai_codex_websocket_sessions(Some(session_id));
	reset_open_ai_codex_websocket_debug_stats(Some(session_id));
	server.abort();
}
