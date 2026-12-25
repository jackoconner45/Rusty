//! Local model of the coding agent's `AgentMessage` union.
//!
//! The reference builds this union by declaration-merging coding-agent message
//! types (`bashExecution`, `custom`, `branchSummary`, `compactionSummary`) into
//! `pi-agent-core`'s `AgentMessage`. `rusty-agent` does not expose a typed
//! message model yet, so compaction owns this representation. Wire tags match
//! the session file exactly (`role` discriminator, camelCase fields); when
//! `rusty-agent` lands a typed message this module should be replaced by it.

use std::fmt;

use rusty_ai::utils::text::content_text;
use rusty_ai::{
	AssistantMessage, ContentBlock, ImageContent, Message, MessageContent, StopReason, SystemMessage,
	ToolResultMessage, Usage, UserMessage,
};
use serde::{Deserialize, Serialize, Serializer};
use serde_json::{Map, Value};

pub const COMPACTION_SUMMARY_PREFIX: &str =
	"The conversation history before this point was compacted into the following summary:\n\n<summary>\n";
pub const COMPACTION_SUMMARY_SUFFIX: &str = "\n</summary>";
pub const BRANCH_SUMMARY_PREFIX: &str =
	"The following is a summary of a branch that this conversation came back from:\n\n<summary>\n";
pub const BRANCH_SUMMARY_SUFFIX: &str = "\n</summary>";

/// Message type for bash executions via the `!` command.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BashExecutionMessage {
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
	#[serde(default)]
	pub timestamp: i64,
	/// `!!` messages are excluded from LLM context.
	#[serde(default, skip_serializing_if = "Option::is_none")]
	pub exclude_from_context: Option<bool>,
}

impl BashExecutionMessage {
	pub fn is_excluded_from_context(&self) -> bool {
		self.exclude_from_context.unwrap_or(false)
	}
}

/// Extension-injected conversation message (`sendMessage()`).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CustomMessage {
	pub custom_type: String,
	#[serde(default)]
	pub content: MessageContent,
	#[serde(default)]
	pub display: bool,
	#[serde(default, skip_serializing_if = "Option::is_none")]
	pub details: Option<Value>,
	#[serde(default)]
	pub timestamp: i64,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BranchSummaryMessage {
	pub summary: String,
	#[serde(default)]
	pub from_id: Option<String>,
	#[serde(default)]
	pub timestamp: i64,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CompactionSummaryMessage {
	pub summary: String,
	#[serde(default)]
	pub tokens_before: f64,
	#[serde(default)]
	pub timestamp: i64,
}

/// Agent conversation message: LLM messages plus coding-agent custom roles.
#[derive(Clone, Debug, PartialEq, Deserialize)]
#[serde(tag = "role", rename_all = "camelCase")]
#[allow(clippy::large_enum_variant)]
pub enum AgentMessage {
	System(SystemMessage),
	User(UserMessage),
	Assistant(AssistantMessage),
	ToolResult(ToolResultMessage),
	Custom(CustomMessage),
	BashExecution(BashExecutionMessage),
	BranchSummary(BranchSummaryMessage),
	CompactionSummary(CompactionSummaryMessage),
}

impl Serialize for AgentMessage {
	fn serialize<S>(&self, serializer: S) -> Result<S::Ok, S::Error>
	where
		S: Serializer,
	{
		// The inner message structs now carry their own `role`; overwrite it with
		// the discriminant so the wire object has exactly one `role` key.
		let inner = match self {
			AgentMessage::System(value) => serde_json::to_value(value),
			AgentMessage::User(value) => serde_json::to_value(value),
			AgentMessage::Assistant(value) => serde_json::to_value(value),
			AgentMessage::ToolResult(value) => serde_json::to_value(value),
			AgentMessage::Custom(value) => serde_json::to_value(value),
			AgentMessage::BashExecution(value) => serde_json::to_value(value),
			AgentMessage::BranchSummary(value) => serde_json::to_value(value),
			AgentMessage::CompactionSummary(value) => serde_json::to_value(value),
		};
		let mut value = inner.map_err(serde::ser::Error::custom)?;
		if let serde_json::Value::Object(object) = &mut value {
			object.insert("role".to_string(), serde_json::Value::String(self.role().to_string()));
		}
		value.serialize(serializer)
	}
}

impl AgentMessage {
	pub fn role(&self) -> &'static str {
		match self {
			AgentMessage::System(_) => "system",
			AgentMessage::User(_) => "user",
			AgentMessage::Assistant(_) => "assistant",
			AgentMessage::ToolResult(_) => "toolResult",
			AgentMessage::Custom(_) => "custom",
			AgentMessage::BashExecution(_) => "bashExecution",
			AgentMessage::BranchSummary(_) => "branchSummary",
			AgentMessage::CompactionSummary(_) => "compactionSummary",
		}
	}

	pub fn timestamp(&self) -> i64 {
		match self {
			AgentMessage::System(value) => value.timestamp,
			AgentMessage::User(value) => value.timestamp,
			AgentMessage::Assistant(value) => value.timestamp,
			AgentMessage::ToolResult(value) => value.timestamp,
			AgentMessage::Custom(value) => value.timestamp,
			AgentMessage::BashExecution(value) => value.timestamp,
			AgentMessage::BranchSummary(value) => value.timestamp,
			AgentMessage::CompactionSummary(value) => value.timestamp,
		}
	}

	pub fn as_assistant(&self) -> Option<&AssistantMessage> {
		match self {
			AgentMessage::Assistant(value) => Some(value),
			_ => None,
		}
	}

	/// Parse a session `message` payload. Session files are a trust boundary, so
	/// missing optional fields are filled with the same defaults the reference's
	/// `sessionEntryToContextMessages` applies instead of failing the entry.
	pub fn from_json(value: &Value) -> Option<Self> {
		let object = value.as_object()?;
		let role = object.get("role").and_then(Value::as_str)?;
		match role {
			"system" => Some(AgentMessage::System(SystemMessage {
				role: "system".to_string(),
				content: parse_content(object.get("content"), MessageContent::Text(String::new())),
				sections: object
					.get("sections")
					.and_then(|value| serde_json::from_value(value.clone()).ok()),
				tools_added: object
					.get("toolsAdded")
					.and_then(|value| serde_json::from_value(value.clone()).ok()),
				tools_removed: object
					.get("toolsRemoved")
					.and_then(|value| serde_json::from_value(value.clone()).ok()),
				timestamp: timestamp_field(object.get("timestamp")),
			})),
			"user" => Some(AgentMessage::User(UserMessage {
				role: "user".to_string(),
				content: parse_content(object.get("content"), MessageContent::Blocks(Vec::new())),
				timestamp: timestamp_field(object.get("timestamp")),
			})),
			"assistant" => {
				let mut message: AssistantMessage = serde_json::from_value(value.clone()).unwrap_or_default();
				message.timestamp = timestamp_field(object.get("timestamp"));
				Some(AgentMessage::Assistant(message))
			}
			"toolResult" => Some(AgentMessage::ToolResult(ToolResultMessage {
				role: "toolResult".to_string(),
				tool_call_id: string_field(object.get("toolCallId")),
				tool_name: string_field(object.get("toolName")),
				content: parse_blocks(object.get("content")),
				details: object.get("details").cloned().filter(|value| !value.is_null()),
				usage: object
					.get("usage")
					.and_then(|value| serde_json::from_value(value.clone()).ok()),
				nested_calls: object
					.get("nestedCalls")
					.and_then(|value| serde_json::from_value(value.clone()).ok()),
				is_error: object.get("isError").and_then(Value::as_bool).unwrap_or(false),
				timestamp: timestamp_field(object.get("timestamp")),
				duration_ms: object.get("durationMs").and_then(Value::as_i64),
			})),
			"custom" => Some(AgentMessage::Custom(CustomMessage {
				custom_type: string_field(object.get("customType")),
				content: parse_content(object.get("content"), MessageContent::Blocks(Vec::new())),
				display: object.get("display").and_then(Value::as_bool).unwrap_or(false),
				details: object.get("details").cloned().filter(|value| !value.is_null()),
				timestamp: timestamp_field(object.get("timestamp")),
			})),
			"bashExecution" => Some(AgentMessage::BashExecution(BashExecutionMessage {
				command: string_field(object.get("command")),
				output: string_field(object.get("output")),
				exit_code: object.get("exitCode").and_then(Value::as_i64),
				cancelled: object.get("cancelled").and_then(Value::as_bool).unwrap_or(false),
				truncated: object.get("truncated").and_then(Value::as_bool).unwrap_or(false),
				full_output_path: object.get("fullOutputPath").and_then(Value::as_str).map(str::to_owned),
				full_output_error: object.get("fullOutputError").and_then(Value::as_str).map(str::to_owned),
				timestamp: timestamp_field(object.get("timestamp")),
				exclude_from_context: object.get("excludeFromContext").and_then(Value::as_bool),
			})),
			"branchSummary" => Some(AgentMessage::BranchSummary(BranchSummaryMessage {
				summary: string_field(object.get("summary")),
				from_id: object.get("fromId").and_then(Value::as_str).map(str::to_owned),
				timestamp: timestamp_field(object.get("timestamp")),
			})),
			"compactionSummary" => Some(AgentMessage::CompactionSummary(CompactionSummaryMessage {
				summary: string_field(object.get("summary")),
				tokens_before: object.get("tokensBefore").and_then(Value::as_f64).unwrap_or(0.0),
				timestamp: timestamp_field(object.get("timestamp")),
			})),
			_ => None,
		}
	}

	pub fn to_json(&self) -> Value {
		serde_json::to_value(self).unwrap_or(Value::Null)
	}
}

fn string_field(value: Option<&Value>) -> String {
	value.and_then(Value::as_str).unwrap_or_default().to_owned()
}

fn timestamp_field(value: Option<&Value>) -> i64 {
	match value {
		Some(Value::Number(number)) => number.as_i64().unwrap_or(0),
		Some(Value::String(text)) => crate::core::compaction::utils::parse_iso_timestamp_ms(text).unwrap_or(0),
		_ => 0,
	}
}

fn parse_content(value: Option<&Value>, empty: MessageContent) -> MessageContent {
	match value {
		None | Some(Value::Null) => empty,
		Some(value) => serde_json::from_value(value.clone()).unwrap_or(empty),
	}
}

fn parse_blocks(value: Option<&Value>) -> Vec<ContentBlock> {
	match value {
		None | Some(Value::Null) => Vec::new(),
		Some(value) => serde_json::from_value(value.clone()).unwrap_or_default(),
	}
}

impl fmt::Display for AgentMessage {
	fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
		write!(formatter, "{}", self.role())
	}
}

pub fn create_custom_message(
	custom_type: &str,
	content: MessageContent,
	display: bool,
	details: Option<Value>,
	timestamp: i64,
) -> CustomMessage {
	CustomMessage {
		custom_type: custom_type.to_owned(),
		content,
		display,
		details,
		timestamp,
	}
}

pub fn create_branch_summary_message(summary: &str, from_id: Option<String>, timestamp: i64) -> BranchSummaryMessage {
	BranchSummaryMessage {
		summary: summary.to_owned(),
		from_id,
		timestamp,
	}
}

pub fn create_compaction_summary_message(
	summary: &str,
	tokens_before: f64,
	timestamp: i64,
) -> CompactionSummaryMessage {
	CompactionSummaryMessage {
		summary: summary.to_owned(),
		tokens_before,
		timestamp,
	}
}

pub fn bash_execution_to_text(message: &BashExecutionMessage) -> String {
	let mut text = format!("Ran `{}`\n", message.command);
	if !message.output.is_empty() {
		text.push_str(&format!("```\n{}\n```", message.output));
	} else {
		text.push_str("(no output)");
	}
	if message.cancelled {
		text.push_str("\n\n(command cancelled)");
	} else if let Some(exit_code) = message.exit_code
		&& exit_code != 0
	{
		text.push_str(&format!("\n\nCommand exited with code {exit_code}"));
	}
	if message.truncated {
		text.push_str(&format!("\n\n[{}]", bash_truncation_note(message)));
	}
	text
}

pub fn bash_truncation_note(message: &BashExecutionMessage) -> String {
	if let Some(path) = &message.full_output_path {
		return format!("Output truncated. Full output: {path}");
	}
	if let Some(error) = &message.full_output_error {
		return format!("Output truncated. Could not save the full output: {error}");
	}
	"Output truncated".to_string()
}

/// Convert agent messages (including custom roles) to LLM-compatible messages.
pub fn convert_to_llm(messages: &[AgentMessage]) -> Vec<Message> {
	messages
		.iter()
		.filter_map(|message| match message {
			AgentMessage::BashExecution(value) => {
				if value.is_excluded_from_context() {
					return None;
				}
				Some(Message::User(UserMessage {
					role: "user".to_string(),
					content: MessageContent::Blocks(vec![ContentBlock::text(bash_execution_to_text(value))]),
					timestamp: value.timestamp,
				}))
			}
			AgentMessage::Custom(value) => Some(Message::User(UserMessage {
				role: "user".to_string(),
				content: value.content.clone(),
				timestamp: value.timestamp,
			})),
			AgentMessage::BranchSummary(value) => Some(Message::User(UserMessage {
				role: "user".to_string(),
				content: MessageContent::Blocks(vec![ContentBlock::text(format!(
					"{BRANCH_SUMMARY_PREFIX}{}{BRANCH_SUMMARY_SUFFIX}",
					value.summary
				))]),
				timestamp: value.timestamp,
			})),
			AgentMessage::CompactionSummary(value) => Some(Message::User(UserMessage {
				role: "user".to_string(),
				content: MessageContent::Blocks(vec![ContentBlock::text(format!(
					"{COMPACTION_SUMMARY_PREFIX}{}{COMPACTION_SUMMARY_SUFFIX}",
					value.summary
				))]),
				timestamp: value.timestamp,
			})),
			AgentMessage::System(value) => Some(Message::System(value.clone())),
			AgentMessage::User(value) => Some(Message::User(value.clone())),
			AgentMessage::Assistant(value) => Some(Message::Assistant(value.clone())),
			AgentMessage::ToolResult(value) => Some(Message::ToolResult(value.clone())),
		})
		.collect()
}

/// Text content of a message, matching `contentText(content, "")`.
pub fn message_content_text(content: &MessageContent) -> String {
	content_text(content, "")
}

/// Text content of a message with the reference's default separator.
pub fn message_content_text_default(content: &MessageContent) -> String {
	content_text(content, "\n")
}

/// Build an image content block from a base64 payload.
pub fn image_content(data: &str, mime_type: &str) -> ContentBlock {
	ContentBlock::Image(ImageContent {
		data: data.to_owned(),
		mime_type: mime_type.to_owned(),
	})
}

/// Usage of an assistant message when it is not aborted/errored/zero.
pub fn assistant_usage(message: &AssistantMessage) -> Option<&Usage> {
	if message.stop_reason == StopReason::Aborted
		|| message.stop_reason == StopReason::Error
		|| message.usage.total_tokens <= 0.0
			&& message.usage.input + message.usage.output + message.usage.cache_read + message.usage.cache_write <= 0.0
	{
		return None;
	}
	Some(&message.usage)
}

/// Convert a `Map` payload into the typed arguments used by tool calls.
pub fn json_object_to_arguments(value: &Value) -> Option<&Map<String, Value>> {
	value.as_object()
}
