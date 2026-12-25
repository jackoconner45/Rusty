//! Port of `packages/coding-agent/src/cli/initial-message.ts`.

use rusty_ai::ImageContent;

use crate::cli::args::Args;

pub struct InitialMessageInput {
	pub parsed: Args,
	pub file_text: Option<String>,
	pub file_images: Option<Vec<ImageContent>>,
	pub stdin_content: Option<String>,
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct InitialMessageResult {
	pub initial_message: Option<String>,
	pub initial_images: Option<Vec<ImageContent>>,
}

/// Combine stdin content, `@file` text, and the first CLI message into one prompt.
pub fn build_initial_message(input: InitialMessageInput) -> InitialMessageResult {
	let InitialMessageInput {
		mut parsed,
		file_text,
		file_images,
		stdin_content,
	} = input;
	build_initial_message_in_place(&mut parsed, file_text, file_images, stdin_content)
}

/// Like [`build_initial_message`], but shifts the first CLI message out of `parsed.messages`
/// so callers can pass the remaining messages to subsequent prompts.
pub fn build_initial_message_in_place(
	parsed: &mut Args,
	file_text: Option<String>,
	file_images: Option<Vec<ImageContent>>,
	stdin_content: Option<String>,
) -> InitialMessageResult {
	let mut parts: Vec<String> = Vec::new();
	if let Some(stdin) = stdin_content {
		parts.push(stdin);
	}
	if let Some(file_text) = file_text.filter(|text| !text.is_empty()) {
		parts.push(file_text);
	}
	if !parsed.messages.is_empty() {
		let first = parsed.messages.remove(0);
		parts.push(first);
	}
	let initial_images = file_images.filter(|images| !images.is_empty());
	InitialMessageResult {
		initial_message: (!parts.is_empty()).then(|| parts.concat()),
		initial_images,
	}
}

#[cfg(test)]
mod tests {
	use super::*;

	#[test]
	fn merges_piped_stdin_with_the_first_cli_message_into_one_prompt() {
		let mut parsed = Args {
			messages: vec!["Summarize the text given".into()],
			..Args::default()
		};
		let result = build_initial_message_in_place(&mut parsed, None, None, Some("README contents\n".into()));

		assert_eq!(
			result.initial_message.as_deref(),
			Some("README contents\nSummarize the text given")
		);
		assert!(parsed.messages.is_empty());
	}

	#[test]
	fn uses_stdin_as_the_initial_prompt_when_no_cli_message_is_present() {
		let mut parsed = Args::default();
		let result = build_initial_message_in_place(&mut parsed, None, None, Some("README contents".into()));

		assert_eq!(result.initial_message.as_deref(), Some("README contents"));
		assert!(parsed.messages.is_empty());
	}

	#[test]
	fn combines_stdin_file_text_and_first_cli_message_in_one_prompt() {
		let mut parsed = Args {
			messages: vec!["Explain it".into(), "Second message".into()],
			..Args::default()
		};
		let result = build_initial_message_in_place(&mut parsed, Some("file\n".into()), None, Some("stdin\n".into()));

		assert_eq!(result.initial_message.as_deref(), Some("stdin\nfile\nExplain it"));
		assert_eq!(parsed.messages, vec!["Second message"]);
	}

	#[test]
	fn combines_stdin_file_and_first_message() {
		let parsed = Args {
			messages: vec!["first".into(), "second".into()],
			..Args::default()
		};
		let result = build_initial_message(InitialMessageInput {
			parsed,
			file_text: Some("file".into()),
			file_images: None,
			stdin_content: Some("stdin".into()),
		});
		assert_eq!(result.initial_message.as_deref(), Some("stdinfilefirst"));
	}

	#[test]
	fn empty_when_nothing_supplied() {
		let result = build_initial_message(InitialMessageInput {
			parsed: Args::default(),
			file_text: None,
			file_images: None,
			stdin_content: None,
		});
		assert_eq!(result.initial_message, None);
		assert_eq!(result.initial_images, None);
	}
}
