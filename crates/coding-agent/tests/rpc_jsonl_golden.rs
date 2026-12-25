//! Golden frames for the strict JSONL RPC framing and command surface.

use rusty_coding_agent::modes::rpc::jsonl::{JsonlLineReader, serialize_json_line};
use rusty_coding_agent::modes::rpc::rpc_types::{RpcCommand, StreamingBehavior, error_response, success_response};

const COMMAND_FRAMES: &str = concat!(
	"{\"id\":\"1\",\"type\":\"prompt\",\"message\":\"hi\"}\n",
	"{\"id\":\"1b\",\"type\":\"prompt\",\"message\":\"hi\",\"streamingBehavior\":\"followUp\"}\n",
	"{\"type\":\"steer\",\"message\":\"change direction\"}\n",
	"{\"type\":\"follow_up\",\"message\":\"summarize\"}\n",
	"{\"type\":\"abort\"}\n",
	"{\"type\":\"clear_queue\"}\n",
	"{\"type\":\"new_session\",\"parentSession\":\"/tmp/prev.jsonl\"}\n",
	"{\"type\":\"get_state\"}\n",
	"{\"type\":\"set_model\",\"provider\":\"anthropic\",\"modelId\":\"claude\"}\n",
	"{\"type\":\"cycle_model\"}\n",
	"{\"type\":\"get_available_models\"}\n",
	"{\"type\":\"set_thinking_level\",\"level\":\"high\"}\n",
	"{\"type\":\"cycle_thinking_level\"}\n",
	"{\"type\":\"get_available_thinking_levels\"}\n",
	"{\"type\":\"set_steering_mode\",\"mode\":\"one-at-a-time\"}\n",
	"{\"type\":\"set_follow_up_mode\",\"mode\":\"all\"}\n",
	"{\"type\":\"compact\",\"customInstructions\":\"keep tests\"}\n",
	"{\"type\":\"set_auto_compaction\",\"enabled\":true}\n",
	"{\"type\":\"set_auto_retry\",\"enabled\":false}\n",
	"{\"type\":\"abort_retry\"}\n",
	"{\"type\":\"bash\",\"command\":\"echo hi\",\"excludeFromContext\":true}\n",
	"{\"type\":\"abort_bash\"}\n",
	"{\"type\":\"get_session_stats\"}\n",
	"{\"type\":\"export_html\",\"outputPath\":\"/tmp/out.html\"}\n",
	"{\"type\":\"switch_session\",\"sessionPath\":\"/tmp/session.jsonl\"}\n",
	"{\"type\":\"fork\",\"entryId\":\"entry-1\"}\n",
	"{\"type\":\"clone\"}\n",
	"{\"type\":\"get_fork_messages\"}\n",
	"{\"type\":\"get_entries\",\"since\":\"entry-1\"}\n",
	"{\"type\":\"get_tree\"}\n",
	"{\"type\":\"get_last_assistant_text\"}\n",
	"{\"type\":\"set_session_name\",\"name\":\"named\"}\n",
	"{\"type\":\"get_messages\"}\n",
	"{\"type\":\"get_commands\"}\n",
);

const EXPECTED_COMMAND_TYPES: &[&str] = &[
	"prompt",
	"prompt",
	"steer",
	"follow_up",
	"abort",
	"clear_queue",
	"new_session",
	"get_state",
	"set_model",
	"cycle_model",
	"get_available_models",
	"set_thinking_level",
	"cycle_thinking_level",
	"get_available_thinking_levels",
	"set_steering_mode",
	"set_follow_up_mode",
	"compact",
	"set_auto_compaction",
	"set_auto_retry",
	"abort_retry",
	"bash",
	"abort_bash",
	"get_session_stats",
	"export_html",
	"switch_session",
	"fork",
	"clone",
	"get_fork_messages",
	"get_entries",
	"get_tree",
	"get_last_assistant_text",
	"set_session_name",
	"get_messages",
	"get_commands",
];

#[test]
fn reads_golden_command_frames() {
	let mut reader = JsonlLineReader::new();
	let lines = reader.push(COMMAND_FRAMES);
	assert_eq!(lines.len(), EXPECTED_COMMAND_TYPES.len());
	let commands: Vec<RpcCommand> = lines.iter().map(|line| serde_json::from_str(line).unwrap()).collect();
	let types: Vec<&'static str> = commands.iter().map(RpcCommand::command_type).collect();
	assert_eq!(types, EXPECTED_COMMAND_TYPES);
	assert_eq!(commands[0].id(), Some("1"));
	assert!(matches!(
		&commands[1],
		RpcCommand::Prompt {
			streaming_behavior: Some(StreamingBehavior::FollowUp),
			..
		}
	));
	assert_eq!(commands[6].id(), None);
}

#[test]
fn rejects_unknown_commands_and_invalid_queue_modes() {
	assert!(serde_json::from_str::<RpcCommand>(r#"{"type":"nope"}"#).is_err());
	assert!(serde_json::from_str::<RpcCommand>(r#"{"type":"prompt"}"#).is_err());
	assert!(serde_json::from_str::<RpcCommand>(r#"{"type":"set_steering_mode","mode":"sometimes"}"#).is_err());
}

#[test]
fn serializes_golden_error_frame() {
	let frame =
		serialize_json_line(&serde_json::to_value(error_response("get_state", Some("1".into()), "boom")).unwrap());
	assert_eq!(
		frame,
		"{\"id\":\"1\",\"type\":\"response\",\"command\":\"get_state\",\"success\":false,\"error\":\"boom\"}\n"
	);
	let without_id = serialize_json_line(&serde_json::to_value(error_response("parse", None, "failed")).unwrap());
	assert_eq!(
		without_id,
		"{\"type\":\"response\",\"command\":\"parse\",\"success\":false,\"error\":\"failed\"}\n"
	);
}

#[test]
fn serializes_golden_success_frames_with_optional_data() {
	let without_data = serialize_json_line(&serde_json::to_value(success_response(None, "abort", None)).unwrap());
	assert_eq!(
		without_data,
		"{\"type\":\"response\",\"command\":\"abort\",\"success\":true}\n"
	);
	let with_null = serialize_json_line(
		&serde_json::to_value(success_response(
			Some("1".into()),
			"cycle_model",
			Some(serde_json::Value::Null),
		))
		.unwrap(),
	);
	assert_eq!(
		with_null,
		"{\"id\":\"1\",\"type\":\"response\",\"command\":\"cycle_model\",\"success\":true,\"data\":null}\n"
	);
	let with_data = serialize_json_line(
		&serde_json::to_value(success_response(
			Some("2".into()),
			"set_steering_mode",
			Some(serde_json::json!({"ok": true})),
		))
		.unwrap(),
	);
	assert_eq!(
		with_data,
		"{\"id\":\"2\",\"type\":\"response\",\"command\":\"set_steering_mode\",\"success\":true,\"data\":{\"ok\":true}}\n"
	);
}

#[test]
fn preserves_unicode_line_separators_inside_payloads() {
	let payload = serde_json::json!({"text": "a\u{2028}b\u{2029}c"});
	let frame = serialize_json_line(&payload);
	assert!(frame.ends_with('\n'));
	assert_eq!(frame.matches('\n').count(), 1);
	let mut reader = JsonlLineReader::new();
	let lines = reader.push(&frame);
	assert_eq!(lines.len(), 1);
	let parsed: serde_json::Value = serde_json::from_str(&lines[0]).unwrap();
	assert_eq!(parsed["text"], "a\u{2028}b\u{2029}c");
}

#[test]
fn handles_crlf_and_final_line_without_trailing_lf() {
	let mut reader = JsonlLineReader::new();
	let lines = reader.push("{\"a\":1}\r\n{\"b\":2}\r\n{\"c\":3");
	assert_eq!(lines, vec!["{\"a\":1}", "{\"b\":2}"]);
	assert_eq!(reader.finish().as_deref(), Some("{\"c\":3"));
	assert_eq!(reader.finish(), None);
}

#[test]
fn reassembles_a_line_arriving_in_arbitrary_chunks() {
	let full = serialize_json_line(&serde_json::json!({"text": "a\u{2028}b\u{2029}c"}));
	let mut reader = JsonlLineReader::new();
	let mut lines = Vec::new();
	let boundaries: Vec<usize> = full
		.char_indices()
		.map(|(index, _)| index)
		.chain(std::iter::once(full.len()))
		.collect();
	let mut start = 0usize;
	for fraction in [1usize, 2, 3] {
		let index = (boundaries.len() - 1) * fraction / 4;
		let end = boundaries[index];
		lines.extend(reader.push(&full[start..end]));
		start = end;
	}
	lines.extend(reader.push(&full[start..]));
	lines.extend(reader.finish());
	assert_eq!(lines.len(), 1);
	let parsed: serde_json::Value = serde_json::from_str(&lines[0]).unwrap();
	assert_eq!(parsed["text"], "a\u{2028}b\u{2029}c");
}
