//! Ported reference tests for the shared utilities.

use rusty_ai::providers::faux::{FauxMessageOptions, faux_assistant_message, faux_text};
use rusty_ai::types::{AssistantMessage, Context, Message, StopReason, Tool, ToolReference, Usage};
use rusty_ai::utils::estimate::estimate_message_tokens;
use rusty_ai::utils::json_parse::{parse_streaming_json, parse_tool_call_arguments};
use rusty_ai::utils::overflow::{is_context_overflow, is_recoverable_length};
use rusty_ai::utils::retry::{is_retryable_assistant_error, retry_delay_ms};
use rusty_ai::utils::sse::SseDecoder;
use rusty_ai::utils::streaming_json::{StreamingJsonParser, ToolCallArgumentsStream};
use rusty_ai::utils::text::get_system_message_text;
use rusty_ai::utils::transcript::{
	collapse_system_messages, get_current_system_message, get_current_tools, normalize_context,
};

fn error_message(text: &str) -> AssistantMessage {
	faux_assistant_message(
		vec![faux_text("")],
		FauxMessageOptions {
			stop_reason: Some(StopReason::Error),
			error_message: Some(text.to_string()),
			..FauxMessageOptions::default()
		},
	)
}

#[test]
fn sse_same_events_for_every_chunking_and_line_ending() {
	for separator in ["\n", "\r\n", "\r"] {
		let lines = [
			": keepalive",
			"event: delta",
			"data: {\"a\":",
			"data:  \"é\"}",
			"",
			"data: tail",
		];
		let text = lines.join(separator);
		for chunk_size in 1..=text.len() {
			let mut decoder = SseDecoder::new();
			let mut events = Vec::new();
			for chunk in text.as_bytes().chunks(chunk_size) {
				events.extend(decoder.push(chunk));
			}
			events.extend(decoder.end());
			assert_eq!(events.len(), 2, "separator {separator:?} chunk {chunk_size}");
			assert_eq!(events[0].event.as_deref(), Some("delta"));
			assert_eq!(events[0].data, "{\"a\":\n \"é\"}");
			assert_eq!(
				events[0].raw,
				vec![": keepalive", "event: delta", "data: {\"a\":", "data:  \"é\"}"]
			);
			assert_eq!(events[1].event, None);
			assert_eq!(events[1].data, "tail");
		}
	}
}

#[test]
fn sse_does_not_end_event_at_split_crlf() {
	let mut decoder = SseDecoder::new();
	assert!(decoder.push(b"data: a\r").is_empty());
	let events = decoder.push(b"\ndata: b\r\n\r\n");
	assert_eq!(events.len(), 1);
	assert_eq!(events[0].data, "a\nb");
}

#[test]
fn sse_drops_empty_event_names_and_lone_comments() {
	let mut decoder = SseDecoder::new();
	let events = decoder.push(b"event:\n\ndata: x\n\n");
	assert_eq!(events.len(), 1);
	assert_eq!(events[0].event, None);

	let mut decoder = SseDecoder::new();
	let events = decoder.push(b": ping\n\ndata: x\n\n");
	assert_eq!(events.len(), 1);
	assert_eq!(events[0].raw, vec!["data: x"]);
}

#[test]
fn retry_classification_matches_reference_wording() {
	for text in [
		"An error occurred while processing your request. You can retry your request",
		"{\"message\":\"The system encountered an unexpected error during processing. Try your request again.\"}",
		"ResourceExhausted: Worker local total request limit reached (288/48)",
		"The socket connection was closed unexpectedly",
		"read ECONNRESET",
		"Codex error: Responses websocket connection limit reached (60 minutes).",
		"overloaded_error",
		"429 Too Many Requests",
	] {
		assert!(
			is_retryable_assistant_error(&error_message(text)),
			"expected retryable: {text}"
		);
	}
	for text in [
		"connection limit reached",
		"GoUsageLimitError",
		"insufficient_quota",
		"billing error",
		"invalid api key",
	] {
		assert!(
			!is_retryable_assistant_error(&error_message(text)),
			"expected terminal: {text}"
		);
	}
}

#[test]
fn retry_delay_is_exponential_and_capped() {
	assert_eq!(retry_delay_ms(500, None, 1), 500);
	assert_eq!(retry_delay_ms(500, None, 2), 1000);
	assert_eq!(retry_delay_ms(500, None, 3), 2000);
	assert_eq!(retry_delay_ms(500, Some(1500), 3), 1500);
	assert_eq!(retry_delay_ms(100, Some(60_000), 31), 60_000);
}

#[test]
fn overflow_detection() {
	let mut message = error_message("prompt is too long: 210000 tokens > 200000 maximum");
	assert!(is_context_overflow(&message, None));
	message = error_message("429 rate limit exceeded");
	assert!(!is_context_overflow(&message, None));

	let mut length = faux_assistant_message(
		vec![faux_text("partial")],
		FauxMessageOptions {
			stop_reason: Some(StopReason::Length),
			..FauxMessageOptions::default()
		},
	);
	length.usage = Usage {
		input: 199_000.0,
		..Usage::zero()
	};
	assert!(is_context_overflow(&length, Some(200_000.0)));
	assert!(!is_recoverable_length(&format_length(length.clone()), 1000.0));
}

fn format_length(message: AssistantMessage) -> AssistantMessage {
	let mut message = message;
	message.usage.output = 2000.0;
	message
}

#[test]
fn streaming_json_parser_snapshots_prefixes() {
	let mut parser = StreamingJsonParser::default();
	assert_eq!(parser.snapshot(), None);
	parser.append("{\"a\": [1, ");
	assert_eq!(parser.snapshot(), Some(serde_json::json!({ "a": [1] })));
	parser.append("2, \"x");
	assert_eq!(parser.snapshot(), Some(serde_json::json!({ "a": [1, 2, "x"] })));
	parser.append("y\"]}");
	assert_eq!(parser.snapshot(), Some(serde_json::json!({ "a": [1, 2, "xy"] })));
}

#[test]
fn streaming_json_reads_strings_with_escapes_and_unicode() {
	let mut parser = StreamingJsonParser::default();
	parser.append("{\"text\": \"a\\n\\u00e9\\\"b");
	let snapshot = parser.snapshot().expect("partial value");
	assert_eq!(snapshot["text"], serde_json::json!("a\né\"b"));
}

#[test]
fn tool_arguments_stream_uses_snapshot_and_finishes_with_full_parse() {
	let mut stream = ToolCallArgumentsStream::default();
	let page1 = stream.append("{\"path\": \"src/");
	assert_eq!(page1["path"], "src/");
	let (delta, page2) = stream.replace("{\"path\": \"src/main.rs\"}");
	assert_eq!(delta.as_deref(), Some("main.rs\"}"));
	assert_eq!(page2["path"], "src/main.rs");
	let (arguments, error) = stream.finish();
	assert!(error.is_none());
	assert_eq!(arguments["path"], "src/main.rs");
}

#[test]
fn parse_tool_call_arguments_reports_non_object() {
	let (arguments, error) = parse_tool_call_arguments(Some("[1,2]"));
	assert!(arguments.is_empty());
	assert!(error.unwrap().contains("must be a JSON object"));
	let (arguments, error) = parse_tool_call_arguments(Some("{\"a\": 1, \"b\": \"x\"}"));
	assert!(error.is_none());
	assert_eq!(arguments["b"], "x");
	assert_eq!(parse_streaming_json(Some("{\"a\":")), serde_json::Map::new());
}

fn tool(name: &str, description: &str) -> Tool {
	Tool {
		name: name.to_string(),
		description: description.to_string(),
		parameters: serde_json::json!({ "type": "object" }),
		constrained_sampling: None,
	}
}

#[test]
fn transcript_folds_prompt_and_tools() {
	let context = Context {
		system_prompt: Some(String::from("Be brief.")),
		messages: Vec::new(),
		tools: Some(vec![tool("a", "A")]),
	};
	let transcript = normalize_context(&context);
	let system = transcript.messages[0].as_system().expect("leading system");
	assert_eq!(system.content.as_str(), Some("Be brief."));
	assert_eq!(get_current_tools(&transcript.messages)[0].name, "a");
	assert_eq!(get_system_message_text(system), "Be brief.");
}

#[test]
fn transcript_collapse_merges_mid_conversation_system_messages() {
	let messages = vec![
		Message::System(rusty_ai::types::SystemMessage {
			content: "one".into(),
			timestamp: 1,
			tools_added: Some(vec![tool("a", "A")]),
			..Default::default()
		}),
		Message::User(rusty_ai::types::UserMessage {
			role: String::from("user"),
			content: "hi".into(),
			timestamp: 2,
		}),
		Message::System(rusty_ai::types::SystemMessage {
			content: "two".into(),
			timestamp: 3,
			tools_removed: Some(vec![ToolReference {
				name: String::from("a"),
			}]),
			tools_added: Some(vec![tool("b", "B")]),
			..Default::default()
		}),
	];
	let collapsed = collapse_system_messages(&rusty_ai::types::TranscriptContext { messages });
	assert_eq!(
		collapsed
			.messages
			.iter()
			.filter(|m| matches!(m, Message::System(_)))
			.count(),
		1
	);
	let current = get_current_system_message(&collapsed.messages).expect("system");
	assert_eq!(current.content.as_str(), Some("one\n\ntwo"));
	assert_eq!(get_current_tools(&collapsed.messages)[0].name, "b");
}

#[test]
fn estimate_counts_usage_before_estimating() {
	let mut assistant = faux_assistant_message(
		vec![faux_text("abcd")],
		FauxMessageOptions {
			timestamp: Some(1),
			..FauxMessageOptions::default()
		},
	);
	assistant.usage = Usage {
		input: 100.0,
		output: 5.0,
		total_tokens: 105.0,
		..Usage::zero()
	};
	let tokens = estimate_message_tokens(&Message::Assistant(assistant));
	assert!((tokens - 2.0).abs() < f64::EPSILON, "4 chars -> 2 tokens, got {tokens}");
}
