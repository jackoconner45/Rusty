// Archived reference crate kept as a workspace member; it is not wired into the Rusty product.
#![allow(warnings, clippy::all)]
use std::sync::{Arc, Mutex};

use async_trait::async_trait;
use rusty_mcp::McpError;
use rusty_mcp::output_limit::{MCP_OUTPUT_MAX_BYTES, McpOutputSaver, SaveData, limit_mcp_content};
use rusty_mcp::protocol::content::LlmContent;

#[derive(Default)]
struct Saves {
	entries: Mutex<Vec<(SaveData, String)>>,
	fail: Option<String>,
}

#[async_trait]
impl McpOutputSaver for Saves {
	async fn save(&self, data: SaveData, extension: &str) -> Result<String, McpError> {
		self.entries.lock().expect("saves").push((data, extension.to_owned()));
		if let Some(error) = &self.fail {
			return Err(McpError::other(error.clone()));
		}
		Ok(format!("/tmp/full{extension}"))
	}
}

fn image() -> LlmContent {
	LlmContent::Image {
		data: "AAAA".into(),
		mime_type: "image/png".into(),
	}
}

fn text_of(content: &[LlmContent]) -> String {
	match content.first() {
		Some(LlmContent::Text { text }) => text.clone(),
		_ => panic!("expected a text block first"),
	}
}

#[tokio::test]
async fn returns_content_within_the_limit_as_it_is_without_saving() {
	let content = vec![
		LlmContent::Text {
			text: "x".repeat(MCP_OUTPUT_MAX_BYTES),
		},
		image(),
	];
	let saver = Saves::default();
	let limited = limit_mcp_content(content.clone(), Some(&saver)).await;
	assert_eq!(limited.content, content);
	assert!(limited.full_output_path.is_none());
	assert!(saver.entries.lock().expect("saves").is_empty());
}

#[tokio::test]
async fn cuts_the_middle_of_longer_text_saves_the_full_text_and_keeps_images() {
	let full = (1..=3000)
		.map(|index| format!("line {index}"))
		.collect::<Vec<_>>()
		.join("\n");
	let split = full[100..].find('\n').map(|index| index + 100).expect("newline");
	let saver = Saves::default();
	let limited = limit_mcp_content(
		vec![
			LlmContent::Text {
				text: full[..split].to_owned(),
			},
			image(),
			LlmContent::Text {
				text: full[split + 1..].to_owned(),
			},
		],
		Some(&saver),
	)
	.await;
	// Text blocks are joined with newlines before the limit applies.
	assert_eq!(
		saver.entries.lock().expect("saves").clone(),
		vec![(SaveData::Text(full.clone()), ".txt".to_owned())]
	);
	assert_eq!(limited.full_output_path.as_deref(), Some("/tmp/full.txt"));
	assert_eq!(limited.content.len(), 2);
	assert_eq!(limited.content[1], image());
	let text = text_of(&limited.content);
	assert!(
		text.starts_with(&format!(
			"Warning: truncated output (original token count: {})\nTotal output lines: 3000\n\nline 1\nline 2\n",
			full.len().div_ceil(4)
		)),
		"{text}"
	);
	assert!(text.contains(" chars truncated…"));
	assert!(text.ends_with("line 3000\n\n[Full output: /tmp/full.txt (read it with offset/limit)]"));
	assert!(text.len() < MCP_OUTPUT_MAX_BYTES + 1024);
}

#[tokio::test]
async fn reports_a_failed_save_and_names_no_file_without_a_saver() {
	let content = vec![LlmContent::Text {
		text: "y".repeat(MCP_OUTPUT_MAX_BYTES + 1),
	}];
	let failing = Saves {
		fail: Some("disk full".into()),
		..Default::default()
	};
	let failed = limit_mcp_content(content.clone(), Some(&failing)).await;
	assert!(failed.full_output_path.is_none());
	assert!(text_of(&failed.content).ends_with("\n\n[Could not save the full output: disk full]"));

	let unsaved = limit_mcp_content(content, None).await;
	assert!(unsaved.full_output_path.is_none());
	let text = text_of(&unsaved.content);
	assert!(text.starts_with("Warning: truncated output"));
	assert!(text.contains(" chars truncated…"));
	assert!(!text.contains("[Full output"));
}

#[tokio::test]
async fn cuts_multi_byte_text_only_at_character_boundaries() {
	let text = format!("a{}end", "é".repeat(20_000));
	let available = {
		let content = vec![LlmContent::Text { text: text.clone() }];
		let limited = limit_mcp_content(content, None).await;
		text_of(&limited.content)
	};
	assert!(!available.contains('\u{FFFD}'));
	assert!(available.ends_with("end"));
	let marker_start = available.find('…').expect("marker");
	let rest = &available[marker_start + '…'.len_utf8()..];
	let removed_end = rest.find(" chars truncated…").expect("marker end");
	let removed: usize = rest[..removed_end].parse().expect("removed count");
	let head = &available[available.find("\n\n").expect("header end") + 2..marker_start];
	let tail = &rest[removed_end + " chars truncated…".len()..];
	assert!(head.len() <= MCP_OUTPUT_MAX_BYTES / 2);
	assert!(tail.len() <= MCP_OUTPUT_MAX_BYTES / 2);
	assert_eq!(
		head.chars().count() + tail.chars().count() + removed,
		text.chars().count()
	);
}
