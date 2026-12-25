//! Port of `packages/ai/src/utils/text.ts`.

use crate::types::{ContentBlock, MessageContent, SystemMessage};

/// Extract and join text from message content.
pub fn content_text(content: &MessageContent, separator: &str) -> String {
	match content {
		MessageContent::Text(text) => text.clone(),
		MessageContent::Blocks(blocks) => blocks
			.iter()
			.filter_map(|block| match block {
				ContentBlock::Text(value) => Some(value.text.as_str()),
				_ => None,
			})
			.collect::<Vec<_>>()
			.join(separator),
	}
}

/// Render a system message as a complete prompt: its content followed by its sections.
pub fn get_system_message_text(message: &SystemMessage) -> String {
	let mut parts = vec![content_text(&message.content, "\n")];
	if let Some(sections) = &message.sections {
		for text in sections.values().flatten() {
			parts.push(text.clone());
		}
	}
	parts
		.into_iter()
		.filter(|part| !part.is_empty())
		.collect::<Vec<_>>()
		.join("\n\n")
}

/// Render a later system message for APIs that accept system messages mid-conversation.
pub fn render_system_message_update(message: &SystemMessage) -> String {
	let mut parts: Vec<String> = Vec::new();
	let text = content_text(&message.content, "\n");
	if !text.is_empty() {
		parts.push(text);
	}
	if let Some(sections) = &message.sections {
		for (name, value) in sections {
			parts.push(match value {
				None => format!("Removed system prompt section \"{name}\"."),
				Some(value) => format!("Updated system prompt section \"{name}\":\n\n{value}"),
			});
		}
	}
	parts.join("\n\n")
}

/// `text[start..end]` as an owned string, sliced on character boundaries like JS `slice`.
pub fn owned_slice(text: &str, start: usize, end: usize) -> String {
	let chars: Vec<char> = text.chars().collect();
	let end = end.min(chars.len());
	if start >= end {
		return String::new();
	}
	chars[start..end].iter().collect()
}
