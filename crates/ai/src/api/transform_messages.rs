//! Port of `packages/ai/src/api/transform-messages.ts`.

#![allow(
	clippy::collapsible_if,
	clippy::type_complexity,
	clippy::extend_with_drain,
	clippy::large_enum_variant,
	clippy::manual_map,
	clippy::unnecessary_filter_map
)]

use std::collections::{HashMap, HashSet};

use crate::model_schema::ModelInputModality;
use crate::types::{
	AssistantMessage, ContentBlock, ImageContent, Message, MessageContent, Model, TextContent, ToolCall,
	ToolResultMessage,
};

const NON_VISION_USER_IMAGE_PLACEHOLDER: &str = "(image omitted: model does not support images)";
const NON_VISION_TOOL_IMAGE_PLACEHOLDER: &str = "(tool image omitted: model does not support images)";
const ERROR_TOOL_IMAGE_PLACEHOLDER: &str = "(image attached after the tool results)";

#[derive(Clone, Debug, PartialEq)]
pub struct SplitErrorToolResult {
	pub content: Vec<TextContent>,
	pub caption: String,
	pub images: Vec<ImageContent>,
}

/// Split the images out of an error tool result for APIs that reject them.
pub fn split_error_tool_result_images(message: &ToolResultMessage) -> Option<SplitErrorToolResult> {
	if !message.is_error {
		return None;
	}
	let images: Vec<ImageContent> = message
		.content
		.iter()
		.filter_map(|block| match block {
			ContentBlock::Image(image) => Some(image.clone()),
			_ => None,
		})
		.collect();
	if images.is_empty() {
		return None;
	}
	Some(SplitErrorToolResult {
		content: replace_images_with_placeholder(&message.content, ERROR_TOOL_IMAGE_PLACEHOLDER),
		caption: format!(
			"Images from the error result of tool call {} ({}):",
			message.tool_call_id, message.tool_name
		),
		images,
	})
}

fn replace_images_with_placeholder(content: &[ContentBlock], placeholder: &str) -> Vec<TextContent> {
	let mut result = Vec::new();
	let mut previous_was_placeholder = false;
	for block in content {
		match block {
			ContentBlock::Image(_) => {
				if !previous_was_placeholder {
					result.push(TextContent {
						text: placeholder.to_string(),
						text_signature: None,
					});
				}
				previous_was_placeholder = true;
			}
			ContentBlock::Text(text) => {
				result.push(text.clone());
				previous_was_placeholder = text.text == placeholder;
			}
			_ => previous_was_placeholder = false,
		}
	}
	result
}

fn downgrade_unsupported_images(messages: Vec<Message>, model: &Model) -> Vec<Message> {
	if model.input.contains(&ModelInputModality::Image) {
		return messages;
	}
	messages
		.into_iter()
		.map(|message| match message {
			Message::User(mut user) => {
				if let MessageContent::Blocks(blocks) = &user.content {
					user.content = MessageContent::Blocks(
						replace_images_with_placeholder(blocks, NON_VISION_USER_IMAGE_PLACEHOLDER)
							.into_iter()
							.map(ContentBlock::Text)
							.collect(),
					);
				}
				Message::User(user)
			}
			Message::ToolResult(mut result) => {
				result.content = replace_images_with_placeholder(&result.content, NON_VISION_TOOL_IMAGE_PLACEHOLDER)
					.into_iter()
					.map(ContentBlock::Text)
					.collect();
				Message::ToolResult(result)
			}
			other => other,
		})
		.collect()
}

/// Normalize messages for cross-provider replay: downgrade unsupported images, drop foreign thinking,
/// normalize tool-call IDs, and synthesize results for orphaned tool calls.
pub fn transform_messages(
	messages: &[Message],
	model: &Model,
	normalize_tool_call_id: Option<&dyn Fn(&str, &Model, &AssistantMessage) -> String>,
) -> Vec<Message> {
	let mut tool_call_id_map: HashMap<String, String> = HashMap::new();
	let normalized: Vec<Message> = messages
		.iter()
		.cloned()
		.map(|message| match message {
			Message::Assistant(mut assistant)
				if assistant.content.is_empty() && assistant.stop_reason == crate::types::StopReason::Error =>
			{
				assistant.content.clear();
				Message::Assistant(assistant)
			}
			other => other,
		})
		.collect();
	let image_aware = downgrade_unsupported_images(normalized, model);

	let transformed: Vec<Message> = image_aware
		.into_iter()
		.map(|message| match message {
			Message::System(_) | Message::User(_) => message,
			Message::ToolResult(mut result) => {
				if let Some(normalized) = tool_call_id_map.get(&result.tool_call_id) {
					result.tool_call_id = normalized.clone();
				}
				Message::ToolResult(result)
			}
			Message::Assistant(mut assistant) => {
				let is_same_model =
					assistant.provider == model.provider && assistant.api == model.api && assistant.model == model.id;
				let mut content = Vec::new();
				let blocks = std::mem::take(&mut assistant.content);
				for block in blocks {
					match block {
						ContentBlock::Thinking(thinking) => {
							if !is_same_model {
								continue;
							}
							if thinking.redacted == Some(true)
								|| thinking
									.thinking_signature
									.as_deref()
									.is_some_and(|signature| !signature.is_empty())
							{
								content.push(ContentBlock::Thinking(thinking));
								continue;
							}
							if thinking.thinking.trim().is_empty() {
								continue;
							}
							content.push(ContentBlock::Thinking(thinking));
						}
						ContentBlock::Text(text) => content.push(ContentBlock::Text(text)),
						ContentBlock::ToolCall(mut call) => {
							if !is_same_model && call.thought_signature.is_some() {
								call.thought_signature = None;
							}
							if !is_same_model {
								if let Some(normalize) = normalize_tool_call_id {
									let normalized = normalize(&call.id, model, &assistant);
									if normalized != call.id {
										tool_call_id_map.insert(call.id.clone(), normalized.clone());
										call.id = normalized;
									}
								}
							}
							content.push(ContentBlock::ToolCall(call));
						}
						other => content.push(other),
					}
				}
				assistant.content = content;
				Message::Assistant(assistant)
			}
		})
		.collect();

	let mut result: Vec<Message> = Vec::new();
	let mut pending_tool_calls: Vec<ToolCall> = Vec::new();
	let mut existing_tool_result_ids: HashSet<String> = HashSet::new();
	let mut held_system_messages: Vec<Message> = Vec::new();

	let close_pending = |result: &mut Vec<Message>,
	                     pending: &mut Vec<ToolCall>,
	                     existing: &mut HashSet<String>,
	                     held: &mut Vec<Message>| {
		if !pending.is_empty() {
			for call in pending.iter() {
				if !existing.contains(&call.id) {
					result.push(Message::ToolResult(ToolResultMessage {
						tool_call_id: call.id.clone(),
						tool_name: call.name.clone(),
						content: vec![ContentBlock::Text(TextContent {
							text: String::from("No result provided"),
							text_signature: None,
						})],
						is_error: true,
						timestamp: crate::utils::diagnostics::now_ms(),
						..ToolResultMessage::default()
					}));
				}
			}
			pending.clear();
			existing.clear();
		}
		result.append(held);
	};

	for message in transformed {
		match message {
			Message::Assistant(assistant) => {
				close_pending(
					&mut result,
					&mut pending_tool_calls,
					&mut existing_tool_result_ids,
					&mut held_system_messages,
				);
				if matches!(
					assistant.stop_reason,
					crate::types::StopReason::Error | crate::types::StopReason::Aborted
				) {
					continue;
				}
				let calls: Vec<ToolCall> = assistant
					.content
					.iter()
					.filter_map(|block| match block {
						ContentBlock::ToolCall(call) => Some(call.clone()),
						_ => None,
					})
					.collect();
				if !calls.is_empty() {
					pending_tool_calls = calls;
					existing_tool_result_ids = HashSet::new();
				}
				result.push(Message::Assistant(assistant));
			}
			Message::ToolResult(result_message) => {
				existing_tool_result_ids.insert(result_message.tool_call_id.clone());
				result.push(Message::ToolResult(result_message));
			}
			Message::System(system) => {
				if pending_tool_calls.is_empty() {
					result.push(Message::System(system));
				} else {
					held_system_messages.push(Message::System(system));
				}
			}
			Message::User(user) => {
				close_pending(
					&mut result,
					&mut pending_tool_calls,
					&mut existing_tool_result_ids,
					&mut held_system_messages,
				);
				result.push(Message::User(user));
			}
		}
	}
	close_pending(
		&mut result,
		&mut pending_tool_calls,
		&mut existing_tool_result_ids,
		&mut held_system_messages,
	);
	result
}
