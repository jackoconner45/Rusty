//! Port of `packages/ai/src/api/github-copilot-headers.ts`.

#![allow(
	clippy::collapsible_if,
	clippy::type_complexity,
	clippy::extend_with_drain,
	clippy::large_enum_variant,
	clippy::manual_map,
	clippy::unnecessary_filter_map
)]

use std::collections::BTreeMap;

use crate::types::{ContentBlock, Message, MessageContent};

pub fn infer_copilot_initiator(messages: &[Message]) -> &'static str {
	match messages.last() {
		Some(message) if !matches!(message, Message::User(_)) => "agent",
		_ => "user",
	}
}

pub fn has_copilot_vision_input(messages: &[Message]) -> bool {
	messages.iter().any(|message| match message {
		Message::User(user) => has_image(&user.content),
		Message::ToolResult(result) => result
			.content
			.iter()
			.any(|block| matches!(block, ContentBlock::Image(_))),
		_ => false,
	})
}

fn has_image(content: &MessageContent) -> bool {
	match content {
		MessageContent::Text(_) => false,
		MessageContent::Blocks(blocks) => blocks.iter().any(|block| matches!(block, ContentBlock::Image(_))),
	}
}

pub fn build_copilot_dynamic_headers(messages: &[Message], has_images: bool) -> BTreeMap<String, String> {
	let mut headers = BTreeMap::new();
	headers.insert(
		String::from("X-Initiator"),
		infer_copilot_initiator(messages).to_string(),
	);
	headers.insert(String::from("Openai-Intent"), String::from("conversation-edits"));
	if has_images {
		headers.insert(String::from("Copilot-Vision-Request"), String::from("true"));
	}
	headers
}
