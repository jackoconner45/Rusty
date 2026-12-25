//! Port of `packages/coding-agent/src/modes/json-event.ts`.

use rusty_ai::types::{AssistantMessageEvent, ContentBlock, Usage};
use serde_json::{Map, Value, json};

use crate::core::agent_session::AgentSessionEvent;
use crate::core::compaction::AgentMessage;
use crate::core::compaction::CompactionResult;
use crate::core::tools::ToolResult;

fn js_number(value: f64) -> Value {
	if value.is_finite() && value.fract() == 0.0 && value.abs() <= i64::MAX as f64 {
		Value::from(value as i64)
	} else {
		Value::from(value)
	}
}

fn tool_result_json(result: &ToolResult) -> Value {
	let mut map = Map::new();
	map.insert(
		"content".to_string(),
		serde_json::to_value(&result.content).unwrap_or(Value::Null),
	);
	if !result.details.is_null() {
		map.insert("details".to_string(), result.details.clone());
	}
	if let Some(structured) = &result.structured_content {
		map.insert("structuredContent".to_string(), structured.clone());
	}
	if let Some(usage) = &result.usage {
		map.insert("usage".to_string(), serde_json::to_value(usage).unwrap_or(Value::Null));
	}
	if result.is_error {
		map.insert("isError".to_string(), Value::Bool(true));
	}
	if result.terminate {
		map.insert("terminate".to_string(), Value::Bool(true));
	}
	Value::Object(map)
}

fn compaction_result_json(result: &CompactionResult) -> Value {
	let mut map = Map::new();
	map.insert("summary".to_string(), Value::String(result.summary.clone()));
	map.insert(
		"firstKeptEntryId".to_string(),
		Value::String(result.first_kept_entry_id.clone()),
	);
	map.insert("tokensBefore".to_string(), js_number(result.tokens_before));
	if let Some(estimated) = result.estimated_tokens_after {
		map.insert("estimatedTokensAfter".to_string(), js_number(estimated));
	}
	if let Some(usage) = &result.usage {
		map.insert("usage".to_string(), serde_json::to_value(usage).unwrap_or(Value::Null));
	}
	if let Some(details) = &result.details {
		map.insert("details".to_string(), details.clone());
	}
	Value::Object(map)
}

fn without_partial(event: &AssistantMessageEvent) -> Result<Value, String> {
	let mut value = serde_json::to_value(event).map_err(|error| error.to_string())?;
	let Value::Object(map) = &mut value else {
		return Ok(value);
	};
	map.remove("partial");
	if let AssistantMessageEvent::ToolcallStart { content_index, partial } = event {
		let tool_call = match partial.content.get(*content_index) {
			Some(ContentBlock::ToolCall(tool_call)) => tool_call,
			_ => {
				return Err(format!(
					"toolcall_start content at index {content_index} is not a tool call"
				));
			}
		};
		map.insert("id".to_string(), Value::String(tool_call.id.clone()));
		map.insert("toolName".to_string(), Value::String(tool_call.name.clone()));
	}
	Ok(value)
}

fn maybe_insert(map: &mut Map<String, Value>, key: &str, value: Option<Value>) {
	if let Some(value) = value {
		map.insert(key.to_string(), value);
	}
}

fn thinking_level_json(level: rusty_ai::model_schema::ModelThinkingLevel) -> Value {
	serde_json::to_value(level).unwrap_or(Value::Null)
}

fn message_json(message: &AgentMessage) -> Value {
	serde_json::to_value(message).unwrap_or(Value::Null)
}

fn messages_json(messages: &[AgentMessage]) -> Value {
	Value::Array(messages.iter().map(message_json).collect())
}

fn usage_json(usage: &Usage) -> Value {
	serde_json::to_value(usage).unwrap_or(Value::Null)
}

/// Convert a session event to the JSON/RPC stdout wire shape.
pub fn to_json_event(event: &AgentSessionEvent) -> Result<Value, String> {
	if let AgentSessionEvent::MessageUpdate {
		message,
		assistant_message_event,
	} = event
	{
		let AgentMessage::Assistant(assistant) = message else {
			return Err("message_update message is not an assistant message".to_string());
		};
		return Ok(json!({
			"type": "message_update",
			"usage": usage_json(&assistant.usage),
			"assistantMessageEvent": without_partial(assistant_message_event)?,
		}));
	}
	let value = match event {
		AgentSessionEvent::AgentStart => json!({"type": "agent_start"}),
		AgentSessionEvent::AgentEnd { messages, will_retry } => json!({
			"type": "agent_end",
			"messages": messages_json(messages),
			"willRetry": will_retry,
		}),
		AgentSessionEvent::TurnStart => json!({"type": "turn_start"}),
		AgentSessionEvent::TurnEnd { message, tool_results } => json!({
			"type": "turn_end",
			"message": message_json(message),
			"toolResults": serde_json::to_value(tool_results).unwrap_or(Value::Null),
		}),
		AgentSessionEvent::MessageStart { message } => {
			json!({"type": "message_start", "message": message_json(message)})
		}
		AgentSessionEvent::MessageEnd { message } => {
			json!({"type": "message_end", "message": message_json(message)})
		}
		AgentSessionEvent::ToolExecutionStart {
			tool_call_id,
			tool_name,
			args,
			parent_tool_call_id,
		} => {
			let mut map = Map::new();
			map.insert("type".to_string(), Value::String("tool_execution_start".to_string()));
			map.insert("toolCallId".to_string(), Value::String(tool_call_id.clone()));
			map.insert("toolName".to_string(), Value::String(tool_name.clone()));
			map.insert("args".to_string(), args.clone());
			maybe_insert(
				&mut map,
				"parentToolCallId",
				parent_tool_call_id.clone().map(Value::String),
			);
			Value::Object(map)
		}
		AgentSessionEvent::ToolExecutionUpdate {
			tool_call_id,
			tool_name,
			args,
			partial_result,
			parent_tool_call_id,
		} => {
			let mut map = Map::new();
			map.insert("type".to_string(), Value::String("tool_execution_update".to_string()));
			map.insert("toolCallId".to_string(), Value::String(tool_call_id.clone()));
			map.insert("toolName".to_string(), Value::String(tool_name.clone()));
			map.insert("args".to_string(), args.clone());
			map.insert("partialResult".to_string(), tool_result_json(partial_result));
			maybe_insert(
				&mut map,
				"parentToolCallId",
				parent_tool_call_id.clone().map(Value::String),
			);
			Value::Object(map)
		}
		AgentSessionEvent::ToolExecutionEnd {
			tool_call_id,
			tool_name,
			result,
			is_error,
			duration_ms,
			parent_tool_call_id,
		} => {
			let mut map = Map::new();
			map.insert("type".to_string(), Value::String("tool_execution_end".to_string()));
			map.insert("toolCallId".to_string(), Value::String(tool_call_id.clone()));
			map.insert("toolName".to_string(), Value::String(tool_name.clone()));
			map.insert("result".to_string(), tool_result_json(result));
			map.insert("isError".to_string(), Value::Bool(*is_error));
			maybe_insert(&mut map, "durationMs", duration_ms.map(Value::from));
			maybe_insert(
				&mut map,
				"parentToolCallId",
				parent_tool_call_id.clone().map(Value::String),
			);
			Value::Object(map)
		}
		AgentSessionEvent::AgentSettled { aborted } => json!({
			"type": "agent_settled",
			"aborted": aborted,
		}),
		AgentSessionEvent::QueueUpdate { steering, follow_up } => json!({
			"type": "queue_update",
			"steering": steering,
			"followUp": follow_up,
		}),
		AgentSessionEvent::CompactionStart { reason } => json!({
			"type": "compaction_start",
			"reason": reason.as_str(),
		}),
		AgentSessionEvent::EntryAppended { entry } => json!({
			"type": "entry_appended",
			"entry": Value::Object(entry.clone()),
		}),
		AgentSessionEvent::SessionInfoChanged { name } => {
			let mut map = Map::new();
			map.insert("type".to_string(), Value::String("session_info_changed".to_string()));
			maybe_insert(&mut map, "name", name.clone().map(Value::String));
			Value::Object(map)
		}
		AgentSessionEvent::ThinkingLevelChanged { level } => json!({
			"type": "thinking_level_changed",
			"level": thinking_level_json(*level),
		}),
		AgentSessionEvent::CompactionEnd {
			reason,
			result,
			aborted,
			will_retry,
			error_message,
		} => {
			let mut map = Map::new();
			map.insert("type".to_string(), Value::String("compaction_end".to_string()));
			map.insert("reason".to_string(), Value::String(reason.as_str().to_string()));
			if let Some(result) = result {
				map.insert("result".to_string(), compaction_result_json(result));
			}
			map.insert("aborted".to_string(), Value::Bool(*aborted));
			map.insert("willRetry".to_string(), Value::Bool(*will_retry));
			maybe_insert(&mut map, "errorMessage", error_message.clone().map(Value::String));
			Value::Object(map)
		}
		AgentSessionEvent::AutoRetryStart {
			attempt,
			max_attempts,
			delay_ms,
			error_message,
		} => json!({
			"type": "auto_retry_start",
			"attempt": attempt,
			"maxAttempts": max_attempts,
			"delayMs": delay_ms,
			"errorMessage": error_message,
		}),
		AgentSessionEvent::AutoRetryEnd {
			success,
			attempt,
			final_error,
		} => {
			let mut map = Map::new();
			map.insert("type".to_string(), Value::String("auto_retry_end".to_string()));
			map.insert("success".to_string(), Value::Bool(*success));
			map.insert("attempt".to_string(), Value::from(*attempt));
			maybe_insert(&mut map, "finalError", final_error.clone().map(Value::String));
			Value::Object(map)
		}
		AgentSessionEvent::SummarizationRetryScheduled {
			attempt,
			max_attempts,
			delay_ms,
			error_message,
		} => json!({
			"type": "summarization_retry_scheduled",
			"attempt": attempt,
			"maxAttempts": max_attempts,
			"delayMs": delay_ms,
			"errorMessage": error_message,
		}),
		AgentSessionEvent::SummarizationRetryAttemptStart { source, reason } => {
			let mut map = Map::new();
			map.insert(
				"type".to_string(),
				Value::String("summarization_retry_attempt_start".to_string()),
			);
			map.insert("source".to_string(), Value::String(source.clone()));
			if let Some(reason) = reason {
				map.insert("reason".to_string(), Value::String(reason.as_str().to_string()));
			}
			Value::Object(map)
		}
		AgentSessionEvent::SummarizationRetryFinished => {
			json!({"type": "summarization_retry_finished"})
		}
		AgentSessionEvent::BashExecutionUpdate { id, delta } => {
			let mut map = Map::new();
			map.insert("type".to_string(), Value::String("bash_execution_update".to_string()));
			maybe_insert(&mut map, "id", id.clone().map(Value::String));
			map.insert("delta".to_string(), Value::String(delta.clone()));
			Value::Object(map)
		}
		AgentSessionEvent::MessageUpdate { .. } => unreachable!("handled above"),
	};
	Ok(value)
}

#[cfg(test)]
mod tests {
	use super::*;
	use crate::core::agent_session::{AgentSessionEvent, CompactionReason};
	use crate::core::compaction::AgentMessage;
	use crate::core::compaction::CompactionResult;
	use crate::core::tools::ToolResult;
	use rusty_ai::types::{
		AssistantMessage, AssistantMessageEvent, AssistantMessageEvent::*, ContentBlock, StopReason, TextContent,
		ToolCall, ToolResultMessage, Usage,
	};

	fn assistant_with(content: Vec<ContentBlock>) -> AgentMessage {
		AgentMessage::Assistant(AssistantMessage {
			api: "openai-completions".into(),
			provider: "test".into(),
			model: "m".into(),
			content,
			stop_reason: StopReason::Stop,
			usage: Usage::default(),
			..Default::default()
		})
	}

	fn assistant() -> AgentMessage {
		assistant_with(Vec::new())
	}

	fn text(value: &str) -> ContentBlock {
		ContentBlock::Text(TextContent {
			text: value.into(),
			text_signature: None,
		})
	}

	fn assistant_message(event: AssistantMessageEvent) -> AgentMessage {
		match event {
			AssistantMessageEvent::Done { message, .. } | AssistantMessageEvent::Error { error: message, .. } => {
				AgentMessage::Assistant(message)
			}
			_ => assistant(),
		}
	}

	fn message_update(event: AssistantMessageEvent) -> Value {
		let message = assistant_message(event.clone());
		to_json_event(&AgentSessionEvent::MessageUpdate {
			message,
			assistant_message_event: event,
		})
		.unwrap()
	}

	#[test]
	fn strips_partial_and_maps_toolcall_start_identity() {
		let message = assistant();
		let AgentMessage::Assistant(assistant_message) = &message else {
			panic!();
		};
		let mut with_tool = assistant_message.clone();
		with_tool.content = vec![ContentBlock::ToolCall(ToolCall {
			id: "call1".into(),
			name: "read".into(),
			arguments: Default::default(),
			..Default::default()
		})];
		let event = AgentSessionEvent::MessageUpdate {
			message,
			assistant_message_event: ToolcallStart {
				content_index: 0,
				partial: with_tool,
			},
		};
		let json = to_json_event(&event).unwrap();
		assert_eq!(json["type"], "message_update");
		assert!(json["usage"].is_object());
		assert_eq!(json["assistantMessageEvent"]["type"], "toolcall_start");
		assert_eq!(json["assistantMessageEvent"]["contentIndex"], 0);
		assert_eq!(json["assistantMessageEvent"]["id"], "call1");
		assert_eq!(json["assistantMessageEvent"]["toolName"], "read");
		assert!(json["assistantMessageEvent"].get("partial").is_none());
	}

	#[test]
	fn rejects_toolcall_start_content_that_is_not_a_tool_call() {
		let event = AgentSessionEvent::MessageUpdate {
			message: assistant(),
			assistant_message_event: ToolcallStart {
				content_index: 0,
				partial: match assistant_with(vec![text("not a call")]) {
					AgentMessage::Assistant(value) => value,
					other => panic!("unexpected message {other:?}"),
				},
			},
		};
		assert_eq!(
			to_json_event(&event).unwrap_err(),
			"toolcall_start content at index 0 is not a tool call"
		);
	}

	#[test]
	fn serializes_text_and_thinking_deltas_without_partial_snapshots() {
		for (event, expected_type, expected_content_index) in [
			(
				TextStart {
					content_index: 1,
					partial: Default::default(),
				},
				"text_start",
				1,
			),
			(
				TextDelta {
					content_index: 0,
					delta: "hi".into(),
					partial: Default::default(),
				},
				"text_delta",
				0,
			),
			(
				TextEnd {
					content_index: 0,
					content: "hi".into(),
					partial: Default::default(),
				},
				"text_end",
				0,
			),
			(
				ThinkingDelta {
					content_index: 2,
					delta: "hmm".into(),
					partial: Default::default(),
				},
				"thinking_delta",
				2,
			),
			(
				ToolcallDelta {
					content_index: 3,
					delta: "{}".into(),
					partial: Default::default(),
				},
				"toolcall_delta",
				3,
			),
		] {
			let json = message_update(event);
			assert_eq!(json["type"], "message_update");
			assert_eq!(json["assistantMessageEvent"]["type"], expected_type);
			assert_eq!(json["assistantMessageEvent"]["contentIndex"], expected_content_index);
			assert!(json["assistantMessageEvent"].get("partial").is_none());
			assert!(json["usage"].get("input").is_some());
			assert!(json["usage"].get("totalTokens").is_some());
			assert!(json["usage"]["cost"].is_object());
		}
		let json = message_update(Done {
			reason: rusty_ai::types::DoneReason::Stop,
			message: Default::default(),
		});
		assert_eq!(json["assistantMessageEvent"]["type"], "done");
		assert_eq!(json["assistantMessageEvent"]["reason"], "stop");
		assert!(json["assistantMessageEvent"].get("message").is_some());
		let json = message_update(Error {
			reason: rusty_ai::types::ErrorReason::Aborted,
			error: Default::default(),
		});
		assert_eq!(json["assistantMessageEvent"]["type"], "error");
		assert_eq!(json["assistantMessageEvent"]["reason"], "aborted");
	}

	#[test]
	fn rejects_message_update_that_is_not_an_assistant_message() {
		let user = AgentMessage::User(rusty_ai::types::UserMessage {
			role: "user".into(),
			content: rusty_ai::types::MessageContent::Text("hi".into()),
			timestamp: 0,
		});
		let event = AgentSessionEvent::MessageUpdate {
			message: user,
			assistant_message_event: TextDelta {
				content_index: 0,
				delta: "hi".into(),
				partial: Default::default(),
			},
		};
		assert_eq!(
			to_json_event(&event).unwrap_err(),
			"message_update message is not an assistant message"
		);
	}

	#[test]
	fn serializes_lifecycle_and_queue_events() {
		let messages = vec![assistant_with(vec![text("hi")])];
		let json = to_json_event(&AgentSessionEvent::AgentStart).unwrap();
		assert_eq!(json, json!({"type": "agent_start"}));
		let json = to_json_event(&AgentSessionEvent::AgentEnd {
			messages,
			will_retry: true,
		})
		.unwrap();
		assert_eq!(json["type"], "agent_end");
		assert_eq!(json["willRetry"], true);
		assert_eq!(json["messages"][0]["role"], "assistant");
		assert_eq!(json["messages"][0]["content"][0]["text"], "hi");
		assert_eq!(
			to_json_event(&AgentSessionEvent::TurnStart).unwrap(),
			json!({"type": "turn_start"})
		);
		assert_eq!(
			to_json_event(&AgentSessionEvent::AgentSettled { aborted: true }).unwrap(),
			json!({"type": "agent_settled", "aborted": true})
		);
		assert_eq!(
			to_json_event(&AgentSessionEvent::QueueUpdate {
				steering: vec!["a".into()],
				follow_up: vec!["b".into()],
			})
			.unwrap(),
			json!({"type": "queue_update", "steering": ["a"], "followUp": ["b"]})
		);
		let entry = serde_json::Map::from_iter([("type".to_string(), Value::String("message".into()))]);
		assert_eq!(
			to_json_event(&AgentSessionEvent::EntryAppended { entry }).unwrap(),
			json!({"type": "entry_appended", "entry": {"type": "message"}})
		);
		assert_eq!(
			to_json_event(&AgentSessionEvent::SessionInfoChanged { name: Some("n".into()) }).unwrap(),
			json!({"type": "session_info_changed", "name": "n"})
		);
		assert_eq!(
			to_json_event(&AgentSessionEvent::SessionInfoChanged { name: None }).unwrap(),
			json!({"type": "session_info_changed"})
		);
		assert_eq!(
			to_json_event(&AgentSessionEvent::ThinkingLevelChanged {
				level: rusty_ai::model_schema::ModelThinkingLevel::High
			})
			.unwrap(),
			json!({"type": "thinking_level_changed", "level": "high"})
		);
		assert_eq!(
			to_json_event(&AgentSessionEvent::BashExecutionUpdate {
				id: Some("b".into()),
				delta: "out".into()
			})
			.unwrap(),
			json!({"type": "bash_execution_update", "id": "b", "delta": "out"})
		);
		assert_eq!(
			to_json_event(&AgentSessionEvent::BashExecutionUpdate {
				id: None,
				delta: "x".into()
			})
			.unwrap(),
			json!({"type": "bash_execution_update", "delta": "x"})
		);
	}

	#[test]
	fn serializes_tool_execution_events_and_tool_results() {
		let result = ToolResult {
			content: vec![text("ok")],
			details: json!({"k": 1}),
			structured_content: Some(json!({"s": 2})),
			usage: Some(Usage::default()),
			is_error: true,
			terminate: true,
		};
		let json = to_json_event(&AgentSessionEvent::ToolExecutionStart {
			tool_call_id: "c1".into(),
			tool_name: "read".into(),
			args: json!({"path": "a"}),
			parent_tool_call_id: Some("p1".into()),
		})
		.unwrap();
		assert_eq!(
			json,
			json!({"type": "tool_execution_start", "toolCallId": "c1", "toolName": "read", "args": {"path": "a"}, "parentToolCallId": "p1"})
		);
		let json = to_json_event(&AgentSessionEvent::ToolExecutionStart {
			tool_call_id: "c1".into(),
			tool_name: "read".into(),
			args: json!({}),
			parent_tool_call_id: None,
		})
		.unwrap();
		assert!(json.get("parentToolCallId").is_none());
		let json = to_json_event(&AgentSessionEvent::ToolExecutionUpdate {
			tool_call_id: "c1".into(),
			tool_name: "read".into(),
			args: json!({}),
			partial_result: result.clone(),
			parent_tool_call_id: None,
		})
		.unwrap();
		assert_eq!(json["type"], "tool_execution_update");
		assert_eq!(json["partialResult"]["content"][0]["text"], "ok");
		assert_eq!(json["partialResult"]["details"], json!({"k": 1}));
		assert_eq!(json["partialResult"]["structuredContent"], json!({"s": 2}));
		assert_eq!(json["partialResult"]["isError"], true);
		assert_eq!(json["partialResult"]["terminate"], true);
		assert!(json["partialResult"].get("usage").is_some());
		let json = to_json_event(&AgentSessionEvent::ToolExecutionEnd {
			tool_call_id: "c1".into(),
			tool_name: "read".into(),
			result: ToolResult {
				content: vec![text("ok")],
				..Default::default()
			},
			is_error: false,
			duration_ms: Some(42),
			parent_tool_call_id: None,
		})
		.unwrap();
		assert_eq!(json["type"], "tool_execution_end");
		assert_eq!(json["toolCallId"], "c1");
		assert_eq!(json["toolName"], "read");
		assert_eq!(json["isError"], false);
		assert_eq!(json["durationMs"], 42);
		assert_eq!(json["result"]["content"][0]["text"], "ok");
		assert!(json["result"].get("details").is_none());
		assert!(json.get("parentToolCallId").is_none());
		let tool_result = ToolResultMessage {
			tool_call_id: "c1".into(),
			tool_name: "read".into(),
			content: vec![text("ok")],
			details: Some(json!({"x": 1})),
			..Default::default()
		};
		let json = to_json_event(&AgentSessionEvent::TurnEnd {
			message: assistant(),
			tool_results: vec![tool_result],
		})
		.unwrap();
		assert_eq!(json["type"], "turn_end");
		assert_eq!(json["message"]["role"], "assistant");
		assert_eq!(json["toolResults"][0]["role"], "toolResult");
		assert_eq!(json["toolResults"][0]["toolCallId"], "c1");
		assert_eq!(json["toolResults"][0]["toolName"], "read");
		assert_eq!(json["toolResults"][0]["details"], json!({"x": 1}));
	}

	#[test]
	fn serializes_compaction_retry_and_message_events() {
		let json = to_json_event(&AgentSessionEvent::MessageStart { message: assistant() }).unwrap();
		assert_eq!(json["type"], "message_start");
		assert_eq!(json["message"]["role"], "assistant");
		let json = to_json_event(&AgentSessionEvent::MessageEnd { message: assistant() }).unwrap();
		assert_eq!(json["type"], "message_end");
		assert_eq!(json["message"]["role"], "assistant");
		assert_eq!(
			to_json_event(&AgentSessionEvent::CompactionStart {
				reason: CompactionReason::Overflow
			})
			.unwrap(),
			json!({"type": "compaction_start", "reason": "overflow"})
		);
		let result = CompactionResult {
			summary: "summary".into(),
			first_kept_entry_id: "e1".into(),
			tokens_before: 1000.0,
			estimated_tokens_after: Some(250.0),
			usage: None,
			details: Some(json!({"d": 1})),
		};
		let json = to_json_event(&AgentSessionEvent::CompactionEnd {
			reason: CompactionReason::Manual,
			result: Some(result),
			aborted: false,
			will_retry: true,
			error_message: Some("err".into()),
		})
		.unwrap();
		assert_eq!(json["type"], "compaction_end");
		assert_eq!(json["reason"], "manual");
		assert_eq!(json["result"]["summary"], "summary");
		assert_eq!(json["result"]["firstKeptEntryId"], "e1");
		assert_eq!(json["result"]["tokensBefore"], 1000);
		assert_eq!(json["result"]["estimatedTokensAfter"], 250);
		assert_eq!(json["result"]["details"], json!({"d": 1}));
		assert_eq!(json["aborted"], false);
		assert_eq!(json["willRetry"], true);
		assert_eq!(json["errorMessage"], "err");
		let json = to_json_event(&AgentSessionEvent::CompactionEnd {
			reason: CompactionReason::Threshold,
			result: None,
			aborted: true,
			will_retry: false,
			error_message: None,
		})
		.unwrap();
		assert!(json.get("result").is_none());
		assert!(json.get("errorMessage").is_none());
		assert_eq!(
			to_json_event(&AgentSessionEvent::AutoRetryStart {
				attempt: 1,
				max_attempts: 3,
				delay_ms: 500,
				error_message: "boom".into(),
			})
			.unwrap(),
			json!({"type": "auto_retry_start", "attempt": 1, "maxAttempts": 3, "delayMs": 500, "errorMessage": "boom"})
		);
		assert_eq!(
			to_json_event(&AgentSessionEvent::AutoRetryEnd {
				success: false,
				attempt: 2,
				final_error: Some("final".into()),
			})
			.unwrap(),
			json!({"type": "auto_retry_end", "success": false, "attempt": 2, "finalError": "final"})
		);
		let json = to_json_event(&AgentSessionEvent::AutoRetryEnd {
			success: true,
			attempt: 1,
			final_error: None,
		})
		.unwrap();
		assert!(json.get("finalError").is_none());
		assert_eq!(
			to_json_event(&AgentSessionEvent::SummarizationRetryScheduled {
				attempt: 1,
				max_attempts: 2,
				delay_ms: 100,
				error_message: "retry".into(),
			})
			.unwrap(),
			json!({"type": "summarization_retry_scheduled", "attempt": 1, "maxAttempts": 2, "delayMs": 100, "errorMessage": "retry"})
		);
		assert_eq!(
			to_json_event(&AgentSessionEvent::SummarizationRetryAttemptStart {
				source: "branchSummary".into(),
				reason: None,
			})
			.unwrap(),
			json!({"type": "summarization_retry_attempt_start", "source": "branchSummary"})
		);
		assert_eq!(
			to_json_event(&AgentSessionEvent::SummarizationRetryAttemptStart {
				source: "compaction".into(),
				reason: Some(CompactionReason::Manual),
			})
			.unwrap(),
			json!({"type": "summarization_retry_attempt_start", "source": "compaction", "reason": "manual"})
		);
		assert_eq!(
			to_json_event(&AgentSessionEvent::SummarizationRetryFinished).unwrap(),
			json!({"type": "summarization_retry_finished"})
		);
	}
}
