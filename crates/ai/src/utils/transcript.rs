//! Port of `packages/ai/src/utils/transcript.ts`.

#![allow(
	clippy::while_let_loop,
	clippy::explicit_counter_loop,
	clippy::never_loop,
	clippy::needless_return
)]

use indexmap::IndexMap;

use crate::types::{Context, Message, MessageContent, SystemMessage, Tool, ToolReference, TranscriptContext};
use crate::utils::text::{content_text, get_system_message_text};

/// Build the leading system message for a prompt and tool set.
pub fn create_initial_system_message(system_prompt: Option<&str>, tools: Option<&[Tool]>) -> Option<SystemMessage> {
	let has_system_prompt = system_prompt.is_some_and(|text| !text.is_empty());
	let has_tools = tools.is_some_and(|tools| !tools.is_empty());
	if !has_system_prompt && !has_tools {
		return None;
	}
	Some(SystemMessage {
		role: String::from("system"),
		content: MessageContent::Text(system_prompt.unwrap_or("").to_string()),
		sections: None,
		tools_added: if has_tools { Some(tools.unwrap().to_vec()) } else { None },
		tools_removed: None,
		timestamp: 0,
	})
}

/// Fold `Context.systemPrompt` and `Context.tools` into a leading system message.
pub fn normalize_context(context: &Context) -> TranscriptContext {
	let initial = create_initial_system_message(context.system_prompt.as_deref(), context.tools.as_deref());
	let messages = match initial {
		Some(message) => {
			let mut messages = Vec::with_capacity(context.messages.len() + 1);
			messages.push(Message::System(message));
			messages.extend(context.messages.iter().cloned());
			messages
		}
		None => context.messages.clone(),
	};
	TranscriptContext { messages }
}

/// Return the leading system message, if the transcript starts with one.
pub fn get_initial_system_message(messages: &[Message]) -> Option<&SystemMessage> {
	match messages.first() {
		Some(Message::System(message)) => Some(message),
		_ => None,
	}
}

/// Drop the leading system message for APIs that carry the prompt outside the message list.
pub fn without_initial_system_message(messages: &[Message]) -> Vec<Message> {
	if get_initial_system_message(messages).is_some() {
		messages[1..].to_vec()
	} else {
		messages.to_vec()
	}
}

/// Resolve the tools available after applying every transcript delta in order.
pub fn get_current_tools(messages: &[Message]) -> Vec<Tool> {
	let mut tools: IndexMap<String, Tool> = IndexMap::new();
	for message in messages {
		let Message::System(system) = message else { continue };
		if let Some(removed) = &system.tools_removed {
			for tool in removed {
				tools.shift_remove(&tool.name);
			}
		}
		if let Some(added) = &system.tools_added {
			for tool in added {
				tools.insert(tool.name.clone(), tool.clone());
			}
		}
	}
	tools.into_values().collect()
}

/// Replay every system message into one leading system message holding the current prompt and tools.
pub fn get_current_system_message(messages: &[Message]) -> Option<SystemMessage> {
	let mut content: Vec<String> = Vec::new();
	let mut sections: IndexMap<String, String> = IndexMap::new();
	let mut timestamp: Option<i64> = None;
	for message in messages {
		let Message::System(system) = message else { continue };
		timestamp.get_or_insert(system.timestamp);
		let text = content_text(&system.content, "\n");
		if !text.is_empty() {
			content.push(text);
		}
		if let Some(values) = &system.sections {
			for (name, value) in values {
				match value {
					None => {
						sections.shift_remove(name);
					}
					Some(value) => {
						sections.insert(name.clone(), value.clone());
					}
				}
			}
		}
	}
	let tools = get_current_tools(messages);
	if timestamp.is_none() && tools.is_empty() {
		return None;
	}
	Some(SystemMessage {
		role: String::from("system"),
		content: MessageContent::Text(content.join("\n\n")),
		sections: if sections.is_empty() {
			None
		} else {
			Some(sections.into_iter().map(|(name, value)| (name, Some(value))).collect())
		},
		tools_added: if tools.is_empty() { None } else { Some(tools) },
		tools_removed: None,
		timestamp: timestamp.unwrap_or(0),
	})
}

/// Render the current system prompt text after replaying every system message.
pub fn get_current_system_prompt(messages: &[Message]) -> String {
	get_current_system_message(messages)
		.map(|message| get_system_message_text(&message))
		.unwrap_or_default()
}

/// Rebuild the transcript for APIs without mid-conversation system messages.
pub fn collapse_system_messages(context: &TranscriptContext) -> TranscriptContext {
	let head = get_current_system_message(&context.messages);
	let mut messages: Vec<Message> = Vec::with_capacity(context.messages.len());
	if let Some(head) = head {
		messages.push(Message::System(head));
	}
	messages.extend(
		context
			.messages
			.iter()
			.filter(|message| !matches!(message, Message::System(_)))
			.cloned(),
	);
	TranscriptContext { messages }
}

/// Keep later system messages in place when the model accepts them; otherwise collapse them.
pub fn resolve_transcript(context: &TranscriptContext, supports_mid_convo_system_messages: bool) -> TranscriptContext {
	if supports_mid_convo_system_messages {
		context.clone()
	} else {
		collapse_system_messages(context)
	}
}

/// Strip executable and display-only fields from a tool before comparison or persistence.
pub fn to_tool_declaration(tool: &Tool) -> Tool {
	Tool {
		name: tool.name.clone(),
		description: tool.description.clone(),
		parameters: tool.parameters.clone(),
		constrained_sampling: tool.constrained_sampling.clone(),
	}
}

fn serialized(tool: &Tool) -> String {
	serde_json::to_string(&to_tool_declaration(tool)).unwrap_or_default()
}

/// Whether two tools declare the same interface to the model.
pub fn declarations_equal(left: &Tool, right: &Tool) -> bool {
	serialized(left) == serialized(right)
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct ToolStateChanges {
	pub tools_added: Vec<Tool>,
	pub tools_removed: Vec<ToolReference>,
}

/// Compare two complete tool states. A changed definition is a removal followed by an addition.
pub fn get_tool_state_changes(previous: &[Tool], current: &[Tool]) -> ToolStateChanges {
	let previous_tools: IndexMap<&str, &Tool> = previous.iter().map(|tool| (tool.name.as_str(), tool)).collect();
	let current_tools: IndexMap<&str, &Tool> = current.iter().map(|tool| (tool.name.as_str(), tool)).collect();
	ToolStateChanges {
		tools_added: current
			.iter()
			.filter(|tool| match previous_tools.get(tool.name.as_str()) {
				None => true,
				Some(previous_tool) => !declarations_equal(previous_tool, tool),
			})
			.map(to_tool_declaration)
			.collect(),
		tools_removed: previous
			.iter()
			.filter(|tool| match current_tools.get(tool.name.as_str()) {
				None => true,
				Some(current_tool) => !declarations_equal(tool, current_tool),
			})
			.map(|tool| ToolReference {
				name: tool.name.clone(),
			})
			.collect(),
	}
}

/// Every definition referenced by transcript tool state, in first-declaration order.
pub fn get_declared_tools(messages: &[Message]) -> Vec<Tool> {
	let mut definitions: IndexMap<String, Tool> = IndexMap::new();
	for message in messages {
		let Message::System(system) = message else { continue };
		if let Some(added) = &system.tools_added {
			for tool in added {
				definitions.insert(tool.name.clone(), tool.clone());
			}
		}
	}
	definitions.into_values().collect()
}

/// Whether a tool name was declared twice with different definitions.
pub fn has_tool_redefinitions(messages: &[Message]) -> bool {
	let mut declared: IndexMap<String, Tool> = IndexMap::new();
	for message in messages {
		let Message::System(system) = message else { continue };
		if let Some(added) = &system.tools_added {
			for tool in added {
				if let Some(previous) = declared.get(&tool.name) {
					if !declarations_equal(previous, tool) {
						return true;
					}
				}
				declared.insert(tool.name.clone(), tool.clone());
			}
		}
	}
	false
}

/// Whether tool history contains a removal or same-name redeclaration an addition-only transport cannot replay.
pub fn has_non_additive_tool_changes(messages: &[Message]) -> bool {
	find_last_non_additive_tool_change(messages) >= 0
}

fn find_last_non_additive_tool_change(messages: &[Message]) -> i64 {
	let mut declared: std::collections::HashSet<String> = std::collections::HashSet::new();
	let mut last: i64 = -1;
	for (index, message) in messages.iter().enumerate() {
		let Message::System(system) = message else { continue };
		if system.tools_removed.as_ref().is_some_and(|removed| !removed.is_empty()) {
			last = index as i64;
		}
		if let Some(added) = &system.tools_added {
			for tool in added {
				if declared.contains(&tool.name) {
					last = index as i64;
				}
				declared.insert(tool.name.clone());
			}
		}
	}
	last
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TranscriptToolSupport {
	/// Only the top-level tool list exists; it always holds the current tools.
	None,
	/// Tools can be added at a later message, but not removed or redefined.
	Additions,
	/// Every tool is declared in place; a later declaration replaces the earlier one.
	Changes,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct TranscriptTools {
	pub request_tools: Vec<Tool>,
	pub folded_system_messages: usize,
}

/// Split tool declarations between the top-level request field and in-place changes.
pub fn resolve_transcript_tools(messages: &[Message], support: TranscriptToolSupport) -> TranscriptTools {
	match support {
		TranscriptToolSupport::None => TranscriptTools {
			request_tools: get_current_tools(messages),
			folded_system_messages: messages.iter().filter(|m| matches!(m, Message::System(_))).count(),
		},
		TranscriptToolSupport::Changes => TranscriptTools {
			request_tools: Vec::new(),
			folded_system_messages: 0,
		},
		TranscriptToolSupport::Additions => {
			let folded = std::cmp::max(
				if get_initial_system_message(messages).is_some() {
					1
				} else {
					0
				},
				(find_last_non_additive_tool_change(messages) + 1).max(0) as usize,
			);
			let system_messages: Vec<&Message> = messages.iter().filter(|m| matches!(m, Message::System(_))).collect();
			let prefix: Vec<Message> = system_messages
				.iter()
				.take(folded)
				.map(|message| (*message).clone())
				.collect();
			TranscriptTools {
				request_tools: get_current_tools(&prefix),
				folded_system_messages: folded,
			}
		}
	}
}
