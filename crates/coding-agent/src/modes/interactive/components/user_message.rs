//! Port of `packages/coding-agent/src/modes/interactive/components/user-message.ts`.

use std::rc::Rc;

use rusty_tui::components::markdown::{DefaultTextStyle, Markdown, MarkdownOptions, MarkdownTheme};
use rusty_tui::tui::Component;
use rusty_tui::tui::{Container, TuiMouseEvent, TuiMouseEventResult};

use super::markdown_transform::{MarkdownTransformer, create_markdown_transform};
use crate::modes::interactive::theme::theme::{get_markdown_theme, theme};

const OSC133_ZONE_START: &str = "\x1b]133;A\x07";
const OSC133_ZONE_END: &str = "\x1b]133;B\x07";
const OSC133_ZONE_FINAL: &str = "\x1b]133;C\x07";

pub struct UserMessageComponent {
	inner: Container,
	text: String,
	markdown_theme: Option<MarkdownTheme>,
	output_pad: usize,
	markdown_transformers: Vec<MarkdownTransformer>,
	message_id: Option<String>,
	timestamp: Option<String>,
}

impl UserMessageComponent {
	pub fn new(text: impl Into<String>) -> Self {
		Self::with_options(text, None, 1, Vec::new(), None, None)
	}

	pub fn with_options(
		text: impl Into<String>,
		markdown_theme: Option<MarkdownTheme>,
		output_pad: usize,
		markdown_transformers: Vec<MarkdownTransformer>,
		message_id: Option<String>,
		timestamp: Option<String>,
	) -> Self {
		let mut component = Self {
			inner: Container::new(),
			text: text.into(),
			markdown_theme,
			output_pad,
			markdown_transformers,
			message_id,
			timestamp,
		};
		component.rebuild();
		component
	}

	pub fn set_output_pad(&mut self, padding: usize) {
		self.output_pad = padding;
		self.rebuild();
	}

	fn rebuild(&mut self) {
		self.inner.clear();
		let markdown_theme = self.markdown_theme.take().unwrap_or_else(get_markdown_theme);
		let transformers: Vec<MarkdownTransformer> = self.markdown_transformers.iter().map(Rc::clone).collect();
		let transform = create_markdown_transform(
			"user",
			Rc::new(|| false),
			transformers,
			self.message_id.clone(),
			self.timestamp.clone(),
		);
		let style = DefaultTextStyle {
			color: Some(Box::new(|content| theme().fg("userMessageText", content))),
			bg_color: Some(Box::new(|content| theme().bg("userMessageBg", content))),
			..Default::default()
		};
		let options = MarkdownOptions {
			preserve_ordered_list_markers: true,
			preserve_backslash_escapes: true,
			transform: Some(transform),
			..MarkdownOptions::default()
		};
		self.inner.add_child(Box::new(Markdown::with_style(
			self.text.clone(),
			self.output_pad,
			1,
			markdown_theme,
			Some(style),
			Some(options),
		)));
	}
}

impl Component for UserMessageComponent {
	fn render(&mut self, width: usize) -> Vec<String> {
		let lines = self.inner.render(width);
		if lines.is_empty() {
			return lines;
		}
		let mut zoned = lines.clone();
		zoned[0] = format!("{OSC133_ZONE_START}{}", zoned[0]);
		let last = zoned.len() - 1;
		zoned[last] = format!("{OSC133_ZONE_END}{OSC133_ZONE_FINAL}{}", zoned[last]);
		zoned
	}

	fn invalidate(&mut self) {
		self.inner.invalidate();
	}

	fn handle_input(&mut self, data: &str) {
		self.inner.handle_input(data);
	}

	fn handle_mouse(&mut self, event: &TuiMouseEvent) -> Option<TuiMouseEventResult> {
		self.inner.handle_mouse(event)
	}
}
