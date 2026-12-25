//! Port of `packages/coding-agent/src/core/compaction/utils.ts`.

use std::collections::BTreeSet;

use rusty_ai::{ContentBlock, Message, MessageContent};

use super::agent_message::{AgentMessage, message_content_text};
use crate::core::tools::truncate::slice_head;

// ============================================================================
// File Operation Tracking
// ============================================================================

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct FileOperations {
	pub read: BTreeSet<String>,
	pub written: BTreeSet<String>,
	pub edited: BTreeSet<String>,
}

pub fn create_file_ops() -> FileOperations {
	FileOperations::default()
}

/// Extract file operations from tool calls in an assistant message, or from the
/// nested calls recorded on a tool result.
pub fn extract_file_ops_from_message(message: &AgentMessage, file_ops: &mut FileOperations) {
	match message {
		AgentMessage::ToolResult(result) => {
			if let Some(nested) = &result.nested_calls {
				for call in &nested.calls {
					add_file_op(&call.name, call.arguments.as_ref(), file_ops);
				}
			}
		}
		AgentMessage::Assistant(assistant) => {
			for block in &assistant.content {
				if let ContentBlock::ToolCall(call) = block {
					add_file_op(&call.name, Some(&call.arguments), file_ops);
				}
			}
		}
		_ => {}
	}
}

fn add_file_op(
	tool_name: &str,
	args: Option<&serde_json::Map<String, serde_json::Value>>,
	file_ops: &mut FileOperations,
) {
	let Some(path) = args.and_then(|args| args.get("path")).and_then(|value| value.as_str()) else {
		return;
	};
	match tool_name {
		"read" => {
			file_ops.read.insert(path.to_owned());
		}
		"write" => {
			file_ops.written.insert(path.to_owned());
		}
		"edit" => {
			file_ops.edited.insert(path.to_owned());
		}
		_ => {}
	}
}

/// Compute final file lists from file operations.
/// Returns files only read and files modified, both sorted.
pub fn compute_file_lists(file_ops: &FileOperations) -> (Vec<String>, Vec<String>) {
	let modified: BTreeSet<&String> = file_ops.edited.iter().chain(file_ops.written.iter()).collect();
	let read_files: Vec<String> = file_ops
		.read
		.iter()
		.filter(|file| !modified.contains(file))
		.cloned()
		.collect();
	let modified_files: Vec<String> = modified.into_iter().cloned().collect();
	(read_files, modified_files)
}

/// Format file operations as XML tags for the summary.
pub fn format_file_operations(read_files: &[String], modified_files: &[String]) -> String {
	let mut sections: Vec<String> = Vec::new();
	if !read_files.is_empty() {
		sections.push(format!("<read-files>\n{}\n</read-files>", read_files.join("\n")));
	}
	if !modified_files.is_empty() {
		sections.push(format!(
			"<modified-files>\n{}\n</modified-files>",
			modified_files.join("\n")
		));
	}
	if sections.is_empty() {
		return String::new();
	}
	format!("\n\n{}", sections.join("\n\n"))
}

// ============================================================================
// Message Serialization
// ============================================================================

/// Maximum characters for a tool result in serialized summaries.
const TOOL_RESULT_MAX_CHARS: usize = 2000;

/// Length in UTF-16 code units, matching JavaScript's `String.length`.
pub fn utf16_len(text: &str) -> usize {
	text.encode_utf16().count()
}

fn truncate_for_summary(text: &str, max_chars: usize) -> String {
	let length = utf16_len(text);
	if length <= max_chars {
		return text.to_owned();
	}
	let truncated_chars = length - max_chars;
	format!(
		"{}\n\n[... {} more characters truncated]",
		slice_head(text, max_chars),
		truncated_chars
	)
}

/// Serialize LLM messages to text for summarization.
///
/// Thinking is omitted: replayed thinking is often not part of the model's
/// live context, and including it can make the request larger than the context
/// it summarizes.
pub fn serialize_conversation(messages: &[Message]) -> String {
	let mut parts: Vec<String> = Vec::new();

	for message in messages {
		match message {
			Message::User(user) => {
				let content = message_content_text(&user.content);
				if !content.is_empty() {
					parts.push(format!("[User]: {content}"));
				}
			}
			Message::Assistant(assistant) => {
				let mut tool_calls: Vec<String> = Vec::new();
				for block in &assistant.content {
					if let ContentBlock::ToolCall(call) = block {
						let args = call
							.arguments
							.iter()
							.map(|(key, value)| {
								format!(
									"{key}={}",
									serde_json::to_string(value).unwrap_or_else(|_| "null".to_string())
								)
							})
							.collect::<Vec<_>>()
							.join(", ");
						tool_calls.push(format!("{}({args})", call.name));
					}
				}

				if assistant
					.content
					.iter()
					.any(|block| matches!(block, ContentBlock::Text(_)))
				{
					parts.push(format!(
						"[Assistant]: {}",
						super::agent_message::message_content_text_default(&MessageContent::Blocks(
							assistant.content.clone()
						))
					));
				}
				if !tool_calls.is_empty() {
					parts.push(format!("[Assistant tool calls]: {}", tool_calls.join("; ")));
				}
			}
			Message::ToolResult(result) => {
				let content = message_content_text(&MessageContent::Blocks(result.content.clone()));
				if !content.is_empty() {
					parts.push(format!(
						"[Tool result]: {}",
						truncate_for_summary(&content, TOOL_RESULT_MAX_CHARS)
					));
				}
			}
			Message::System(_) => {}
		}
	}

	parts.join("\n\n")
}

// ============================================================================
// Summarization System Prompt
// ============================================================================

pub const SUMMARIZATION_SYSTEM_PROMPT: &str = "You are a context summarization assistant. Your task is to read a conversation between a user and an AI assistant, then produce a structured summary following the exact format specified.\n\nDo NOT continue the conversation. Do NOT respond to any questions in the conversation. ONLY output the structured summary.";

// ============================================================================
// Timestamps
// ============================================================================

/// Parse an ISO-8601 UTC timestamp (`new Date(x).getTime()` equivalent) into
/// epoch milliseconds. Unparseable values return `None`.
pub fn parse_iso_timestamp_ms(text: &str) -> Option<i64> {
	let bytes = text.as_bytes();
	if bytes.len() < 19 || bytes[4] != b'-' || bytes[7] != b'-' || (bytes[10] != b'T' && bytes[10] != b't') {
		return None;
	}
	let year: i64 = text.get(0..4)?.parse().ok()?;
	let month: i64 = text.get(5..7)?.parse().ok()?;
	let day: i64 = text.get(8..10)?.parse().ok()?;
	let hour: i64 = text.get(11..13)?.parse().ok()?;
	let minute: i64 = text.get(14..16)?.parse().ok()?;
	let second: i64 = text.get(17..19)?.parse().ok()?;
	if !(1..=12).contains(&month) || !(1..=31).contains(&day) {
		return None;
	}
	let mut index = 19;
	let mut millis: i64 = 0;
	if bytes.get(index) == Some(&b'.') {
		index += 1;
		let start = index;
		while bytes.get(index).is_some_and(u8::is_ascii_digit) {
			index += 1;
		}
		let fraction = &text[start..index];
		if fraction.is_empty() {
			return None;
		}
		let mut digits = fraction.to_owned();
		digits.truncate(3);
		while digits.len() < 3 {
			digits.push('0');
		}
		millis = digits.parse().ok()?;
	}
	let mut offset_minutes: i64 = 0;
	match bytes.get(index) {
		Some(b'Z') | Some(b'z') => {}
		Some(sign @ (b'+' | b'-')) => {
			let sign = if *sign == b'-' { -1 } else { 1 };
			let offset_hour: i64 = text.get(index + 1..index + 3)?.parse().ok()?;
			let offset_minute: i64 = text.get(index + 4..index + 6)?.parse().ok()?;
			offset_minutes = sign * (offset_hour * 60 + offset_minute);
		}
		_ => return None,
	}

	let days = days_from_civil(year, month, day);
	let seconds = days * 86_400 + hour * 3_600 + minute * 60 + second - offset_minutes * 60;
	Some(seconds * 1000 + millis)
}

fn days_from_civil(year: i64, month: i64, day: i64) -> i64 {
	let year = if month <= 2 { year - 1 } else { year };
	let era = if year >= 0 { year } else { year - 399 } / 400;
	let year_of_era = year - era * 400;
	let month_index = (month + 9) % 12;
	let day_of_year = (153 * month_index + 2) / 5 + day - 1;
	let day_of_era = year_of_era * 365 + year_of_era / 4 - year_of_era / 100 + day_of_year;
	era * 146_097 + day_of_era - 719_468
}
