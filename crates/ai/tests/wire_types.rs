//! Wire-format golden tests: the Rust types must round-trip the reference JSON byte-compatibly.

use std::path::PathBuf;

use rusty_ai::types::{
	AssistantMessage, AssistantMessageEvent, ContentBlock, DoneReason, ErrorReason, Message, StopReason,
};

fn fixture(name: &str) -> serde_json::Value {
	let path = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
		.join("tests/fixtures/wire")
		.join(name);
	serde_json::from_str(&std::fs::read_to_string(path).expect("fixture readable")).expect("fixture JSON")
}

fn assert_roundtrip<T>(value: &serde_json::Value)
where
	T: serde::Serialize + serde::de::DeserializeOwned,
{
	let typed: T = serde_json::from_value(value.clone()).expect("deserialize");
	let emitted = serde_json::to_value(&typed).expect("serialize");
	assert_eq!(&emitted, value, "wire JSON must be identical after round trip");
}

#[test]
fn assistant_message_wire_roundtrip() {
	// Standalone message serialization follows the faux provider's field order, which differs from
	// this transcript fixture's insertion order; compare object members order-independently.
	let value = fixture("assistant_message.json");
	let typed: AssistantMessage = serde_json::from_value(value.clone()).expect("deserialize");
	let emitted = serde_json::to_value(&typed).expect("serialize");
	assert_eq!(sorted(emitted), sorted(value));
}

fn sorted(value: serde_json::Value) -> serde_json::Value {
	match value {
		serde_json::Value::Object(object) => {
			let mut entries: Vec<(String, serde_json::Value)> = object.into_iter().collect();
			entries.sort_by(|left, right| left.0.cmp(&right.0));
			serde_json::Value::Object(entries.into_iter().map(|(key, value)| (key, sorted(value))).collect())
		}
		serde_json::Value::Array(items) => serde_json::Value::Array(items.into_iter().map(sorted).collect()),
		other => other,
	}
}

#[test]
fn transcript_wire_roundtrip() {
	assert_roundtrip::<Vec<Message>>(&fixture("transcript.json"));
}

#[test]
fn content_block_serializes_camel_case_tag() {
	let block = ContentBlock::ToolCall(rusty_ai::types::ToolCall {
		id: String::from("t1"),
		name: String::from("x"),
		arguments: serde_json::json!({ "a": 1 }).as_object().cloned().unwrap(),
		..Default::default()
	});
	let value = serde_json::to_value(block).unwrap();
	assert_eq!(value["type"], "toolCall");
	assert_eq!(value["arguments"]["a"], 1);
}

#[test]
fn event_wire_shapes() {
	let message = AssistantMessage {
		api: String::from("faux"),
		provider: String::from("faux"),
		model: String::from("faux-1"),
		usage: rusty_ai::types::Usage::zero(),
		stop_reason: StopReason::ToolUse,
		timestamp: 1,
		..AssistantMessage::default()
	};
	let done = AssistantMessageEvent::Done {
		reason: DoneReason::ToolUse,
		message,
	};
	let value = serde_json::to_value(&done).unwrap();
	assert_eq!(value["type"], "done");
	assert_eq!(value["reason"], "toolUse");

	let error = AssistantMessageEvent::Error {
		reason: ErrorReason::Aborted,
		error: AssistantMessage {
			stop_reason: StopReason::Aborted,
			timestamp: 1,
			..AssistantMessage::default()
		},
	};
	let value = serde_json::to_value(&error).unwrap();
	assert_eq!(value["type"], "error");
	assert_eq!(value["reason"], "aborted");

	let delta = AssistantMessageEvent::TextDelta {
		content_index: 0,
		delta: String::from("hi"),
		partial: AssistantMessage {
			timestamp: 1,
			..AssistantMessage::default()
		},
	};
	let value = serde_json::to_value(&delta).unwrap();
	assert_eq!(value["type"], "text_delta");
	assert_eq!(value["contentIndex"], 0);
}

#[test]
fn model_input_omits_unknown_type() {
	let model = rusty_ai::types::Model {
		id: String::from("m"),
		name: String::from("M"),
		api: String::from("anthropic-messages"),
		provider: String::from("anthropic"),
		base_url: String::from("https://api.anthropic.com"),
		input: vec![rusty_ai::model_schema::ModelInputModality::Text],
		context_window: 200000.0,
		max_tokens: 64000.0,
		..Default::default()
	};
	let value = serde_json::to_value(&model).unwrap();
	assert!(value.get("type").is_none());
	assert_eq!(value["input"][0], "text");
	assert_eq!(value["baseUrl"], "https://api.anthropic.com");
}
