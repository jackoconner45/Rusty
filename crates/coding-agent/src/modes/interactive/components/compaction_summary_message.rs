//! Port of `packages/coding-agent/src/modes/interactive/components/compaction-summary-message.ts`.

use std::rc::Rc;

use rusty_tui::components::markdown::{DefaultTextStyle, Markdown, MarkdownOptions, MarkdownTheme};
use rusty_tui::components::spacer::Spacer;
use rusty_tui::components::text::Text;
use rusty_tui::tui::{Component, TuiMouseButton, TuiMouseEvent, TuiMouseEventResult, TuiMouseEventType};
use rusty_tui::utils::visible_width;

use super::keybinding_hints::key_text;
use super::markdown_transform::{MarkdownTransformer, create_markdown_transform};
use crate::core::messages::CompactionSummaryMessage;
use crate::modes::interactive::theme::theme::{get_markdown_theme, theme};

fn boxed_line(text: &str, width: usize) -> String {
	let pad = width.saturating_sub(visible_width(text));
	theme().bg("customMessageBg", &format!("{text}{}", " ".repeat(pad)))
}

fn format_tokens(value: f64) -> String {
	let digits = value.round().abs() as u64;
	let text = digits.to_string();
	let mut out = String::new();
	for (index, ch) in text.chars().enumerate() {
		if index > 0 && (text.len() - index).is_multiple_of(3) {
			out.push(',');
		}
		out.push(ch);
	}
	if value < 0.0 { format!("-{out}") } else { out }
}

pub struct CompactionSummaryMessageComponent {
	expanded: bool,
	label: Text,
	spacer: Spacer,
	expanded_content: Markdown,
	collapsed_content: Text,
	padding_x: usize,
	message: CompactionSummaryMessage,
}

impl CompactionSummaryMessageComponent {
	pub fn new(
		message: CompactionSummaryMessage,
		markdown_theme: Option<MarkdownTheme>,
		output_pad: usize,
		markdown_transformers: Vec<MarkdownTransformer>,
		message_id: Option<String>,
		timestamp: Option<String>,
	) -> Self {
		let markdown_theme = markdown_theme.unwrap_or_else(get_markdown_theme);
		let token_str = format_tokens(message.tokens_before);
		let label = Text::with_padding(theme().fg("customMessageLabel", "\x1b[1m[compaction]\x1b[22m"), 0, 0);
		let spacer = Spacer::new(1.0);
		let transformers: Vec<MarkdownTransformer> = markdown_transformers.iter().map(Rc::clone).collect();
		let transform = create_markdown_transform("summary", Rc::new(|| false), transformers, message_id, timestamp);
		let header = format!("**Compacted from {token_str} tokens**\n\n");
		let options = MarkdownOptions {
			transform: Some(Rc::new(move |markdown, width| {
				format!("{header}{}", transform(markdown, width))
			})),
			..MarkdownOptions::default()
		};
		let expanded_content = Markdown::with_style(
			message.summary.clone(),
			0,
			0,
			markdown_theme,
			Some(DefaultTextStyle {
				color: Some(Box::new(|text| theme().fg("customMessageText", text))),
				..Default::default()
			}),
			Some(options),
		);
		let collapsed_content = Text::with_padding(
			format!(
				"{} {} {}",
				theme().fg("customMessageText", &format!("Compacted from {token_str} tokens (")),
				theme().fg("dim", &key_text("app.tools.expand")),
				theme().fg("customMessageText", " to expand)")
			),
			0,
			0,
		);
		Self {
			expanded: false,
			label,
			spacer,
			expanded_content,
			collapsed_content,
			padding_x: output_pad,
			message,
		}
	}

	pub fn set_expanded(&mut self, expanded: bool) {
		self.expanded = expanded;
	}

	pub fn set_output_pad(&mut self, output_pad: usize) {
		self.padding_x = output_pad;
	}
}

impl Component for CompactionSummaryMessageComponent {
	fn render(&mut self, width: usize) -> Vec<String> {
		let content_width = 1.max(width.saturating_sub(self.padding_x * 2));
		let mut lines = Vec::new();
		lines.extend(self.label.render(content_width));
		lines.extend(self.spacer.render(content_width));
		if self.expanded {
			lines.extend(self.expanded_content.render(content_width));
		} else {
			lines.extend(self.collapsed_content.render(content_width));
		}
		let left = " ".repeat(self.padding_x);
		let mut out = vec![boxed_line("", width)];
		for line in lines {
			out.push(boxed_line(&format!("{left}{line}"), width));
		}
		out.push(boxed_line("", width));
		out
	}

	fn invalidate(&mut self) {
		self.label.invalidate();
		self.spacer.invalidate();
		self.expanded_content.invalidate();
		self.collapsed_content.invalidate();
	}

	fn handle_mouse(&mut self, event: &TuiMouseEvent) -> Option<TuiMouseEventResult> {
		if event.event_type == TuiMouseEventType::Click && event.button == TuiMouseButton::Left {
			self.set_expanded(!self.expanded);
			Some(TuiMouseEventResult::handled())
		} else {
			None
		}
	}

	fn handle_input(&mut self, data: &str) {
		let _ = data;
		let _ = &self.message;
	}
}
