//! Port of `packages/ai/src/utils/estimate.ts`.

use crate::types::TranscriptContext;
use crate::types::{AssistantMessage, ContentBlock, Message, MessageContent, Usage};
use crate::utils::text::get_system_message_text;

#[derive(Clone, Debug, Default, PartialEq)]
pub struct ContextUsageEstimate {
	pub tokens: f64,
	pub usage_tokens: f64,
	pub trailing_tokens: f64,
	pub last_usage_index: Option<usize>,
}

const CHARS_PER_TOKEN: f64 = 3.5;
const ESTIMATED_IMAGE_CHARS: f64 = 4800.0;

pub fn calculate_context_tokens(usage: &Usage) -> f64 {
	if usage.total_tokens > 0.0 {
		usage.total_tokens
	} else {
		usage.input + usage.output + usage.cache_read + usage.cache_write
	}
}

fn estimate_text_and_image_chars(content: &MessageContent) -> f64 {
	match content {
		MessageContent::Text(text) => text.chars().count() as f64,
		MessageContent::Blocks(blocks) => blocks
			.iter()
			.map(|block| match block {
				ContentBlock::Text(text) => text.text.chars().count() as f64,
				ContentBlock::Image(_) => ESTIMATED_IMAGE_CHARS,
				_ => 0.0,
			})
			.sum(),
	}
}

pub fn estimate_text_tokens(text: &str) -> f64 {
	(text.chars().count() as f64 / CHARS_PER_TOKEN).ceil()
}

pub fn estimate_text_and_image_content_tokens(content: &MessageContent) -> f64 {
	(estimate_text_and_image_chars(content) / CHARS_PER_TOKEN).ceil()
}

pub fn estimate_message_tokens(message: &Message) -> f64 {
	match message {
		Message::System(system) => {
			estimate_text_tokens(&get_system_message_text(system))
				+ estimate_tools_tokens(system.tools_added.as_deref())
				+ estimate_tools_tokens(system.tools_removed.as_deref())
		}
		Message::User(user) => estimate_text_and_image_content_tokens(&user.content),
		Message::ToolResult(result) => {
			estimate_text_and_image_content_tokens(&MessageContent::Blocks(result.content.clone()))
		}
		Message::Assistant(assistant) => {
			let chars: f64 = assistant
				.content
				.iter()
				.map(|block| match block {
					ContentBlock::Text(text) => text.text.chars().count() as f64,
					ContentBlock::Thinking(thinking) => thinking.thinking.chars().count() as f64,
					ContentBlock::ToolCall(call) => {
						call.name.chars().count() as f64
							+ serde_json::to_string(&call.arguments)
								.unwrap_or_default()
								.chars()
								.count() as f64
					}
					ContentBlock::Image(_) => 0.0,
				})
				.sum();
			(chars / CHARS_PER_TOKEN).ceil()
		}
	}
}

fn get_last_assistant_usage_info(messages: &[Message]) -> Option<(Usage, usize)> {
	let mut latest_prefix_timestamp = f64::NEG_INFINITY;
	let mut info: Option<(Usage, usize)> = None;
	for (index, message) in messages.iter().enumerate() {
		if let Message::Assistant(assistant) = message {
			let usage_applies = assistant.timestamp as f64 >= latest_prefix_timestamp;
			if usage_applies
				&& assistant.stop_reason != crate::types::StopReason::Aborted
				&& assistant.stop_reason != crate::types::StopReason::Error
				&& calculate_context_tokens(&assistant.usage) > 0.0
			{
				info = Some((assistant.usage.clone(), index));
			}
		}
		latest_prefix_timestamp = latest_prefix_timestamp.max(message.timestamp() as f64);
	}
	info
}

pub fn estimate_context_tokens(context: &TranscriptContext) -> ContextUsageEstimate {
	let messages = &context.messages;
	if let Some((usage, index)) = get_last_assistant_usage_info(messages) {
		let usage_tokens = calculate_context_tokens(&usage);
		let trailing_tokens: f64 = messages[index + 1..].iter().map(estimate_message_tokens).sum();
		return ContextUsageEstimate {
			tokens: usage_tokens + trailing_tokens,
			usage_tokens,
			trailing_tokens,
			last_usage_index: Some(index),
		};
	}
	let tokens: f64 = messages.iter().map(estimate_message_tokens).sum();
	ContextUsageEstimate {
		tokens,
		usage_tokens: 0.0,
		trailing_tokens: tokens,
		last_usage_index: None,
	}
}

fn estimate_tools_tokens<T: serde::Serialize>(tools: Option<&[T]>) -> f64 {
	match tools {
		None | Some([]) => 0.0,
		Some(tools) => estimate_text_tokens(&serde_json::to_string(tools).unwrap_or_default()),
	}
}

/// Convenience for callers that hold a plain assistant message list.
pub fn estimate_messages_tokens(messages: &[Message]) -> f64 {
	estimate_context_tokens(&TranscriptContext {
		messages: messages.to_vec(),
	})
	.tokens
}

impl AssistantMessage {
	pub fn context_tokens(&self) -> f64 {
		calculate_context_tokens(&self.usage)
	}
}
