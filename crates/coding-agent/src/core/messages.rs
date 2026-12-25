//! Port of `packages/coding-agent/src/core/messages.ts`.

use rusty_ai::types::{ContentBlock, Message, MessageContent, UserMessage};
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::utils::time::parse_iso_ms;

pub const COMPACTION_SUMMARY_PREFIX: &str =
	"The conversation history before this point was compacted into the following summary:

<summary>
";
pub const COMPACTION_SUMMARY_SUFFIX: &str = "
</summary>";
pub const BRANCH_SUMMARY_PREFIX: &str = "The following is a summary of a branch that this conversation came back from:

<summary>
";
pub const BRANCH_SUMMARY_SUFFIX: &str = "</summary>";

/// Message for bash executions via the `!` command.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BashExecutionMessage {
	pub role: String,
	pub command: String,
	pub output: String,
	#[serde(default, skip_serializing_if = "Option::is_none")]
	pub exit_code: Option<i64>,
	#[serde(default)]
	pub cancelled: bool,
	#[serde(default)]
	pub truncated: bool,
	#[serde(default, skip_serializing_if = "Option::is_none")]
	pub full_output_path: Option<String>,
	#[serde(default, skip_serializing_if = "Option::is_none")]
	pub full_output_error: Option<String>,
	pub timestamp: i64,
	#[serde(default, skip_serializing_if = "Option::is_none")]
	pub exclude_from_context: Option<bool>,
}

/// Message injected by extensions via `sendMessage()`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CustomMessage {
	pub role: String,
	pub custom_type: String,
	pub content: Value,
	pub display: bool,
	#[serde(default, skip_serializing_if = "Option::is_none")]
	pub details: Option<Value>,
	pub timestamp: i64,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BranchSummaryMessage {
	pub role: String,
	pub summary: String,
	pub from_id: Option<String>,
	pub timestamp: i64,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CompactionSummaryMessage {
	pub role: String,
	pub summary: String,
	pub tokens_before: f64,
	pub timestamp: i64,
}

fn text_blocks(text: &str) -> MessageContent {
	MessageContent::Blocks(vec![ContentBlock::text(text)])
}

/// What a truncated bash execution says about its full output.
pub fn bash_truncation_note(full_output_path: Option<&str>, full_output_error: Option<&str>) -> String {
	if let Some(path) = full_output_path {
		return format!("Output truncated. Full output: {path}");
	}
	if let Some(error) = full_output_error {
		return format!("Output truncated. Could not save the full output: {error}");
	}
	"Output truncated".to_string()
}

/// Convert a [`BashExecutionMessage`] to user message text for LLM context.
pub fn bash_execution_to_text(message: &BashExecutionMessage) -> String {
	let mut text = format!("Ran `{}`\n", message.command);
	if message.output.is_empty() {
		text.push_str("(no output)");
	} else {
		text.push_str(&format!("```\n{}\n```", message.output));
	}
	if message.cancelled {
		text.push_str("\n\n(command cancelled)");
	} else if let Some(code) = message.exit_code
		&& code != 0
	{
		text.push_str(&format!("\n\nCommand exited with code {code}"));
	}
	if message.truncated {
		text.push_str(&format!(
			"\n\n[{}]",
			bash_truncation_note(
				message.full_output_path.as_deref(),
				message.full_output_error.as_deref()
			)
		));
	}
	text
}

pub fn create_branch_summary_message(summary: &str, from_id: &str, timestamp: &str) -> BranchSummaryMessage {
	BranchSummaryMessage {
		role: "branchSummary".into(),
		summary: summary.to_string(),
		from_id: Some(from_id.to_string()),
		timestamp: parse_iso_ms(timestamp).unwrap_or(0),
	}
}

pub fn create_compaction_summary_message(
	summary: &str,
	tokens_before: f64,
	timestamp: &str,
) -> CompactionSummaryMessage {
	CompactionSummaryMessage {
		role: "compactionSummary".into(),
		summary: summary.to_string(),
		tokens_before,
		timestamp: parse_iso_ms(timestamp).unwrap_or(0),
	}
}

pub fn create_custom_message(
	custom_type: &str,
	content: Value,
	display: bool,
	details: Option<Value>,
	timestamp: &str,
) -> CustomMessage {
	CustomMessage {
		role: "custom".into(),
		custom_type: custom_type.to_string(),
		content,
		display,
		details,
		timestamp: parse_iso_ms(timestamp).unwrap_or(0),
	}
}

fn user_text_message(text: String, timestamp: i64) -> Message {
	Message::User(UserMessage {
		role: "user".into(),
		content: text_blocks(&text),
		timestamp,
	})
}

/// Transform session messages (including custom types) to LLM-compatible
/// messages. Returns `None` for messages excluded from context.
pub fn convert_to_llm(message: &Value) -> Option<Message> {
	let role = message.get("role").and_then(Value::as_str)?;
	match role {
		"bashExecution" => {
			let message: BashExecutionMessage = serde_json::from_value(message.clone()).ok()?;
			if message.exclude_from_context == Some(true) {
				return None;
			}
			Some(user_text_message(bash_execution_to_text(&message), message.timestamp))
		}
		"custom" => {
			let message: CustomMessage = serde_json::from_value(message.clone()).ok()?;
			let content = match message.content {
				Value::String(text) => text_blocks(&text),
				other => serde_json::from_value(other).unwrap_or_else(|_| text_blocks("")),
			};
			Some(Message::User(UserMessage {
				role: "user".into(),
				content,
				timestamp: message.timestamp,
			}))
		}
		"branchSummary" => {
			let message: BranchSummaryMessage = serde_json::from_value(message.clone()).ok()?;
			Some(user_text_message(
				format!("{BRANCH_SUMMARY_PREFIX}{}{BRANCH_SUMMARY_SUFFIX}", message.summary),
				message.timestamp,
			))
		}
		"compactionSummary" => {
			let message: CompactionSummaryMessage = serde_json::from_value(message.clone()).ok()?;
			Some(user_text_message(
				format!(
					"{COMPACTION_SUMMARY_PREFIX}{}{COMPACTION_SUMMARY_SUFFIX}",
					message.summary
				),
				message.timestamp,
			))
		}
		"system" | "user" | "assistant" | "toolResult" => serde_json::from_value(message.clone()).ok(),
		_ => None,
	}
}

#[cfg(test)]
mod tests {
	use super::*;

	fn bash_message() -> BashExecutionMessage {
		BashExecutionMessage {
			role: "bashExecution".into(),
			command: "echo hi".into(),
			output: "hi".into(),
			exit_code: Some(0),
			cancelled: false,
			truncated: false,
			full_output_path: None,
			full_output_error: None,
			timestamp: 1000,
			exclude_from_context: None,
		}
	}

	#[test]
	fn formats_bash_execution_text() {
		let text = bash_execution_to_text(&bash_message());
		assert_eq!(text, "Ran `echo hi`\n```\nhi\n```");
		let mut failed = bash_message();
		failed.exit_code = Some(2);
		assert!(bash_execution_to_text(&failed).contains("exited with code 2"));
	}

	#[test]
	fn converts_custom_messages_to_user_messages() {
		let message = serde_json::to_value(create_custom_message(
			"note",
			serde_json::json!("remember"),
			true,
			None,
			"1970-01-01T00:00:01.000Z",
		))
		.unwrap();
		let converted = convert_to_llm(&message).unwrap();
		let Message::User(user) = converted else {
			panic!("expected user message");
		};
		assert_eq!(user.timestamp, 1000);
		assert_eq!(rusty_ai::utils::text::content_text(&user.content, "\n"), "remember");
	}

	#[test]
	fn skips_excluded_bash_messages() {
		let mut message = bash_message();
		message.exclude_from_context = Some(true);
		let value = serde_json::to_value(message).unwrap();
		assert!(convert_to_llm(&value).is_none());
	}
}
