//! Port of `packages/coding-agent/src/modes/rpc/rpc-types.ts`.

use std::collections::BTreeMap;

use rusty_ai::model_schema::ModelThinkingLevel;
use rusty_ai::types::{ImageContent, Model};
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum StreamingBehavior {
	Steer,
	FollowUp,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum QueueModeName {
	All,
	OneAtATime,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case", rename_all_fields = "camelCase")]
pub enum RpcCommand {
	Prompt {
		#[serde(default, skip_serializing_if = "Option::is_none")]
		id: Option<String>,
		message: String,
		#[serde(default, skip_serializing_if = "Option::is_none")]
		images: Option<Vec<ImageContent>>,
		#[serde(default, skip_serializing_if = "Option::is_none")]
		streaming_behavior: Option<StreamingBehavior>,
	},
	Steer {
		#[serde(default, skip_serializing_if = "Option::is_none")]
		id: Option<String>,
		message: String,
		#[serde(default, skip_serializing_if = "Option::is_none")]
		images: Option<Vec<ImageContent>>,
	},
	FollowUp {
		#[serde(default, skip_serializing_if = "Option::is_none")]
		id: Option<String>,
		message: String,
		#[serde(default, skip_serializing_if = "Option::is_none")]
		images: Option<Vec<ImageContent>>,
	},
	Abort {
		#[serde(default, skip_serializing_if = "Option::is_none")]
		id: Option<String>,
	},
	ClearQueue {
		#[serde(default, skip_serializing_if = "Option::is_none")]
		id: Option<String>,
	},
	NewSession {
		#[serde(default, skip_serializing_if = "Option::is_none")]
		id: Option<String>,
		#[serde(default, skip_serializing_if = "Option::is_none")]
		parent_session: Option<String>,
	},
	GetState {
		#[serde(default, skip_serializing_if = "Option::is_none")]
		id: Option<String>,
	},
	SetModel {
		#[serde(default, skip_serializing_if = "Option::is_none")]
		id: Option<String>,
		provider: String,
		model_id: String,
	},
	CycleModel {
		#[serde(default, skip_serializing_if = "Option::is_none")]
		id: Option<String>,
	},
	GetAvailableModels {
		#[serde(default, skip_serializing_if = "Option::is_none")]
		id: Option<String>,
	},
	SetThinkingLevel {
		#[serde(default, skip_serializing_if = "Option::is_none")]
		id: Option<String>,
		level: ModelThinkingLevel,
	},
	CycleThinkingLevel {
		#[serde(default, skip_serializing_if = "Option::is_none")]
		id: Option<String>,
	},
	GetAvailableThinkingLevels {
		#[serde(default, skip_serializing_if = "Option::is_none")]
		id: Option<String>,
	},
	SetSteeringMode {
		#[serde(default, skip_serializing_if = "Option::is_none")]
		id: Option<String>,
		mode: QueueModeName,
	},
	SetFollowUpMode {
		#[serde(default, skip_serializing_if = "Option::is_none")]
		id: Option<String>,
		mode: QueueModeName,
	},
	Compact {
		#[serde(default, skip_serializing_if = "Option::is_none")]
		id: Option<String>,
		#[serde(default, skip_serializing_if = "Option::is_none")]
		custom_instructions: Option<String>,
	},
	SetAutoCompaction {
		#[serde(default, skip_serializing_if = "Option::is_none")]
		id: Option<String>,
		enabled: bool,
	},
	SetAutoRetry {
		#[serde(default, skip_serializing_if = "Option::is_none")]
		id: Option<String>,
		enabled: bool,
	},
	AbortRetry {
		#[serde(default, skip_serializing_if = "Option::is_none")]
		id: Option<String>,
	},
	Bash {
		#[serde(default, skip_serializing_if = "Option::is_none")]
		id: Option<String>,
		command: String,
		#[serde(default, skip_serializing_if = "Option::is_none")]
		exclude_from_context: Option<bool>,
	},
	AbortBash {
		#[serde(default, skip_serializing_if = "Option::is_none")]
		id: Option<String>,
	},
	GetSessionStats {
		#[serde(default, skip_serializing_if = "Option::is_none")]
		id: Option<String>,
	},
	ExportHtml {
		#[serde(default, skip_serializing_if = "Option::is_none")]
		id: Option<String>,
		#[serde(default, skip_serializing_if = "Option::is_none")]
		output_path: Option<String>,
	},
	SwitchSession {
		#[serde(default, skip_serializing_if = "Option::is_none")]
		id: Option<String>,
		session_path: String,
	},
	Fork {
		#[serde(default, skip_serializing_if = "Option::is_none")]
		id: Option<String>,
		entry_id: String,
	},
	Clone {
		#[serde(default, skip_serializing_if = "Option::is_none")]
		id: Option<String>,
	},
	GetForkMessages {
		#[serde(default, skip_serializing_if = "Option::is_none")]
		id: Option<String>,
	},
	GetEntries {
		#[serde(default, skip_serializing_if = "Option::is_none")]
		id: Option<String>,
		#[serde(default, skip_serializing_if = "Option::is_none")]
		since: Option<String>,
	},
	GetTree {
		#[serde(default, skip_serializing_if = "Option::is_none")]
		id: Option<String>,
	},
	GetLastAssistantText {
		#[serde(default, skip_serializing_if = "Option::is_none")]
		id: Option<String>,
	},
	SetSessionName {
		#[serde(default, skip_serializing_if = "Option::is_none")]
		id: Option<String>,
		name: String,
	},
	GetMessages {
		#[serde(default, skip_serializing_if = "Option::is_none")]
		id: Option<String>,
	},
	GetCommands {
		#[serde(default, skip_serializing_if = "Option::is_none")]
		id: Option<String>,
	},
}

impl RpcCommand {
	pub fn id(&self) -> Option<&str> {
		macro_rules! id_of {
			($($variant:ident),* $(,)?) => {
				match self {
					$(RpcCommand::$variant { id, .. } => id.as_deref(),)*
				}
			};
		}
		id_of!(
			Prompt,
			Steer,
			FollowUp,
			Abort,
			ClearQueue,
			NewSession,
			GetState,
			SetModel,
			CycleModel,
			GetAvailableModels,
			SetThinkingLevel,
			CycleThinkingLevel,
			GetAvailableThinkingLevels,
			SetSteeringMode,
			SetFollowUpMode,
			Compact,
			SetAutoCompaction,
			SetAutoRetry,
			AbortRetry,
			Bash,
			AbortBash,
			GetSessionStats,
			ExportHtml,
			SwitchSession,
			Fork,
			Clone,
			GetForkMessages,
			GetEntries,
			GetTree,
			GetLastAssistantText,
			SetSessionName,
			GetMessages,
			GetCommands
		)
	}

	pub fn command_type(&self) -> &'static str {
		macro_rules! type_of {
			($($variant:ident => $name:literal),* $(,)?) => {
				match self {
					$(RpcCommand::$variant { .. } => $name,)*
				}
			};
		}
		type_of!(
			Prompt => "prompt",
			Steer => "steer",
			FollowUp => "follow_up",
			Abort => "abort",
			ClearQueue => "clear_queue",
			NewSession => "new_session",
			GetState => "get_state",
			SetModel => "set_model",
			CycleModel => "cycle_model",
			GetAvailableModels => "get_available_models",
			SetThinkingLevel => "set_thinking_level",
			CycleThinkingLevel => "cycle_thinking_level",
			GetAvailableThinkingLevels => "get_available_thinking_levels",
			SetSteeringMode => "set_steering_mode",
			SetFollowUpMode => "set_follow_up_mode",
			Compact => "compact",
			SetAutoCompaction => "set_auto_compaction",
			SetAutoRetry => "set_auto_retry",
			AbortRetry => "abort_retry",
			Bash => "bash",
			AbortBash => "abort_bash",
			GetSessionStats => "get_session_stats",
			ExportHtml => "export_html",
			SwitchSession => "switch_session",
			Fork => "fork",
			Clone => "clone",
			GetForkMessages => "get_fork_messages",
			GetEntries => "get_entries",
			GetTree => "get_tree",
			GetLastAssistantText => "get_last_assistant_text",
			SetSessionName => "set_session_name",
			GetMessages => "get_messages",
			GetCommands => "get_commands"
		)
	}
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RpcSlashCommand {
	pub name: String,
	#[serde(default, skip_serializing_if = "Option::is_none")]
	pub description: Option<String>,
	pub source: String,
	pub source_info: serde_json::Value,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RpcSessionState {
	#[serde(default, skip_serializing_if = "Option::is_none")]
	pub model: Option<Model>,
	pub thinking_level: ModelThinkingLevel,
	pub is_streaming: bool,
	pub is_compacting: bool,
	pub steering_mode: QueueModeName,
	pub follow_up_mode: QueueModeName,
	#[serde(default, skip_serializing_if = "Option::is_none")]
	pub session_file: Option<String>,
	pub session_id: String,
	#[serde(default, skip_serializing_if = "Option::is_none")]
	pub session_name: Option<String>,
	pub auto_compaction_enabled: bool,
	pub message_count: usize,
	pub pending_message_count: usize,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct RpcResponse {
	#[serde(default, skip_serializing_if = "Option::is_none")]
	pub id: Option<String>,
	#[serde(rename = "type")]
	pub response_type: String,
	pub command: String,
	pub success: bool,
	#[serde(default, skip_serializing_if = "Option::is_none")]
	pub data: Option<serde_json::Value>,
	#[serde(default, skip_serializing_if = "Option::is_none")]
	pub error: Option<String>,
}

pub fn success_response(
	id: Option<String>,
	command: impl Into<String>,
	data: Option<serde_json::Value>,
) -> RpcResponse {
	RpcResponse {
		id,
		response_type: "response".to_string(),
		command: command.into(),
		success: true,
		data,
		error: None,
	}
}

pub fn error_response(command: impl Into<String>, id: Option<String>, error: impl Into<String>) -> RpcResponse {
	RpcResponse {
		id,
		response_type: "response".to_string(),
		command: command.into(),
		success: false,
		data: None,
		error: Some(error.into()),
	}
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RpcExtensionUIRequest {
	#[serde(rename = "type")]
	pub request_type: String,
	pub id: String,
	pub method: String,
	#[serde(flatten)]
	pub extra: BTreeMap<String, serde_json::Value>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct RpcExtensionUIResponse {
	#[serde(rename = "type")]
	pub response_type: String,
	pub id: String,
	#[serde(default, skip_serializing_if = "Option::is_none")]
	pub value: Option<String>,
	#[serde(default, skip_serializing_if = "Option::is_none")]
	pub confirmed: Option<bool>,
	#[serde(default, skip_serializing_if = "Option::is_none")]
	pub cancelled: Option<bool>,
}

#[cfg(test)]
mod tests {
	use super::*;

	#[test]
	fn parses_prompt_command_with_camel_streaming_behavior() {
		let command: RpcCommand =
			serde_json::from_str(r#"{"id":"c1","type":"prompt","message":"hi","streamingBehavior":"followUp"}"#)
				.unwrap();
		assert_eq!(command.command_type(), "prompt");
		assert_eq!(command.id(), Some("c1"));
		assert!(matches!(
			command,
			RpcCommand::Prompt {
				streaming_behavior: Some(StreamingBehavior::FollowUp),
				..
			}
		));
	}

	#[test]
	fn parses_queue_modes_and_ignores_unknown_fields() {
		let command: RpcCommand =
			serde_json::from_str(r#"{"type":"set_steering_mode","mode":"one-at-a-time","extra":1}"#).unwrap();
		assert!(matches!(
			command,
			RpcCommand::SetSteeringMode {
				mode: QueueModeName::OneAtATime,
				..
			}
		));
	}

	#[test]
	fn rejects_unknown_commands() {
		assert!(serde_json::from_str::<RpcCommand>(r#"{"type":"nope"}"#).is_err());
	}

	#[test]
	fn responses_use_reference_envelope() {
		let success = success_response(Some("1".into()), "abort", None);
		let value = serde_json::to_value(&success).unwrap();
		assert_eq!(value["type"], "response");
		assert_eq!(value["command"], "abort");
		assert_eq!(value["success"], true);
		assert!(value.get("data").is_none());
		let error = error_response("get_state", Some("2".into()), "boom");
		let value = serde_json::to_value(&error).unwrap();
		assert_eq!(value["type"], "response");
		assert_eq!(value["success"], false);
		assert_eq!(value["error"], "boom");
	}
}
