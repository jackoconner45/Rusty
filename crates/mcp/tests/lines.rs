// Archived reference crate kept as a workspace member; it is not wired into the Rusty product.
#![allow(warnings, clippy::all)]
use std::sync::{Arc, Mutex};

use rusty_mcp::protocol::jsonrpc::{JsonRpcMessage, McpError};
use rusty_mcp::transports::lines::{JsonRpcLineReader, JsonRpcLineReaderOptions};
use serde_json::{Value, json};

#[derive(Clone, Default)]
struct Recorder {
	messages: Arc<Mutex<Vec<JsonRpcMessage>>>,
	errors: Arc<Mutex<Vec<String>>>,
}

fn start_reader(max_message_bytes: Option<usize>) -> (JsonRpcLineReader, Recorder) {
	let recorder = Recorder::default();
	let messages = Arc::clone(&recorder.messages);
	let errors = Arc::clone(&recorder.errors);
	let reader = JsonRpcLineReader::new(JsonRpcLineReaderOptions {
		max_message_bytes,
		max_stderr_bytes: None,
		on_stderr: None,
		on_message: Arc::new(move |message| messages.lock().expect("messages").push(message)),
		on_error: Arc::new(move |error: McpError| errors.lock().expect("errors").push(error.to_string())),
	});
	(reader, recorder)
}

fn feed(reader: &mut JsonRpcLineReader, bytes: &[u8], chunk_size: usize) {
	for chunk in bytes.chunks(chunk_size) {
		reader.read_stdout(chunk);
	}
}

fn values(messages: &[JsonRpcMessage]) -> Vec<Value> {
	messages.iter().map(JsonRpcMessage::to_json).collect()
}

#[test]
fn joins_a_message_split_across_chunks_once_when_its_newline_arrives() {
	let (mut reader, recorder) = start_reader(None);
	let text = "x".repeat(1024 * 1024);
	let bytes = format!("{}\n", json!({"jsonrpc": "2.0", "id": 1, "result": {"text": text}}));
	feed(&mut reader, bytes.as_bytes(), 4096);
	assert!(recorder.errors.lock().expect("errors").is_empty());
	assert_eq!(
		values(&recorder.messages.lock().expect("messages")),
		vec![json!({"jsonrpc": "2.0", "id": 1, "result": {"text": text}})]
	);
}

#[test]
fn handles_multi_byte_characters_crlf_blank_lines_and_several_messages_per_chunk() {
	let input = [
		json!({"jsonrpc": "2.0", "id": 1, "result": {"text": "héllo 🌍"}}).to_string(),
		String::new(),
		format!("{}\r", json!({"jsonrpc": "2.0", "method": "notifications/x"})),
		"not json".to_owned(),
		json!({"jsonrpc": "2.0", "id": 2, "result": {}}).to_string(),
		String::new(),
	]
	.join("\n");
	let bytes = input.as_bytes();
	for chunk_size in 1..=bytes.len() {
		let (mut reader, recorder) = start_reader(None);
		feed(&mut reader, bytes, chunk_size);
		reader.end();
		assert_eq!(
			values(&recorder.messages.lock().expect("messages")),
			vec![
				json!({"jsonrpc": "2.0", "id": 1, "result": {"text": "héllo 🌍"}}),
				json!({"jsonrpc": "2.0", "method": "notifications/x"}),
				json!({"jsonrpc": "2.0", "id": 2, "result": {}}),
			],
			"chunk size {chunk_size}"
		);
		assert_eq!(recorder.errors.lock().expect("errors").len(), 1);
	}
}

#[test]
fn drops_an_oversized_message_and_keeps_reading_the_next_one() {
	let (mut reader, recorder) = start_reader(Some(64));
	let next = json!({"jsonrpc": "2.0", "id": 2, "result": {}}).to_string();
	feed(&mut reader, "a".repeat(50).as_bytes(), 10);
	feed(&mut reader, format!("{}\n{next}\n", "a".repeat(50)).as_bytes(), 10);
	assert_eq!(
		recorder.errors.lock().expect("errors").first().cloned(),
		Some("MCP stdio message exceeds 64 bytes".to_owned())
	);
	assert_eq!(
		values(&recorder.messages.lock().expect("messages")),
		vec![json!({"jsonrpc": "2.0", "id": 2, "result": {}})]
	);
}

#[test]
fn reports_a_message_without_its_newline_at_the_end() {
	let (mut reader, recorder) = start_reader(None);
	feed(&mut reader, b"{\"jsonrpc\":\"2.0\",", 4);
	reader.end();
	assert_eq!(
		recorder.errors.lock().expect("errors").clone(),
		vec!["MCP stdio server closed with an incomplete JSON-RPC message".to_owned()]
	);
}
