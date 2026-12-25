//! Port of `packages/coding-agent/src/modes/interactive/components/custom-message.ts` (inert extension surface).

use std::panic::{AssertUnwindSafe, catch_unwind};
use std::rc::Rc;

use rusty_tui::components::Box as TuiBox;
use rusty_tui::components::markdown::{DefaultTextStyle, Markdown, MarkdownOptions, MarkdownTheme};
use rusty_tui::components::spacer::Spacer;
use rusty_tui::components::text::Text;
use rusty_tui::tui::{Component, Container, TuiMouseEvent, TuiMouseEventResult};
use serde_json::Value;

use super::keybinding_hints::{key_hint, key_text};
use super::markdown_transform::{MarkdownTransformer, create_markdown_transform};
use crate::core::messages::CustomMessage;
use crate::modes::interactive::theme::theme::{get_markdown_theme, theme};

#[derive(Clone, Copy)]
pub struct MessageRenderOptions {
	pub expanded: bool,
	pub output_pad: usize,
	pub key_text: fn(&str) -> String,
	pub key_hint: fn(&str, &str) -> String,
}

pub type MessageRenderer = Rc<dyn Fn(&CustomMessage, MessageRenderOptions) -> Option<Box<dyn Component>>>;

pub struct CustomMessageComponent {
	message: CustomMessage,
	custom_renderer: Option<MessageRenderer>,
	markdown_theme: Option<MarkdownTheme>,
	expanded: bool,
	output_pad: usize,
	markdown_transformers: Vec<MarkdownTransformer>,
	message_id: Option<String>,
	timestamp: Option<String>,
	inner: Container,
}

fn content_text(content: &Value) -> String {
	match content {
		Value::String(text) => text.clone(),
		Value::Array(blocks) => blocks
			.iter()
			.filter_map(|block| block.as_object())
			.filter(|object| object.get("type").and_then(Value::as_str) == Some("text"))
			.filter_map(|object| object.get("text").and_then(Value::as_str))
			.collect::<Vec<_>>()
			.join("\n"),
		_ => String::new(),
	}
}

impl CustomMessageComponent {
	pub fn new(
		message: CustomMessage,
		custom_renderer: Option<MessageRenderer>,
		markdown_theme: Option<MarkdownTheme>,
		output_pad: usize,
		markdown_transformers: Vec<MarkdownTransformer>,
		message_id: Option<String>,
		timestamp: Option<String>,
	) -> Self {
		let mut component = Self {
			message,
			custom_renderer,
			markdown_theme,
			expanded: false,
			output_pad,
			markdown_transformers,
			message_id,
			timestamp,
			inner: Container::new(),
		};
		component.rebuild();
		component
	}

	pub fn set_expanded(&mut self, expanded: bool) {
		if self.expanded != expanded {
			self.expanded = expanded;
			self.rebuild();
		}
	}

	pub fn set_output_pad(&mut self, output_pad: usize) {
		if self.output_pad != output_pad {
			self.output_pad = output_pad;
			self.rebuild();
		}
	}

	fn rebuild(&mut self) {
		self.inner.clear();
		self.inner.add_child(Box::new(Spacer::new(1.0)));
		if let Some(renderer) = &self.custom_renderer {
			let result = catch_unwind(AssertUnwindSafe(|| {
				renderer(
					&self.message,
					MessageRenderOptions {
						expanded: self.expanded,
						output_pad: self.output_pad,
						key_text,
						key_hint,
					},
				)
			}));
			if let Ok(Some(component)) = result {
				self.inner.add_child(component);
				return;
			}
		}
		let th = theme();
		let mut box_component =
			TuiBox::with_bg(self.output_pad, 1, Box::new(|text| theme().bg("customMessageBg", text)));
		let label = Text::with_padding(
			th.fg(
				"customMessageLabel",
				&format!("\x1b[1m[{}]\x1b[22m", self.message.custom_type),
			),
			0,
			0,
		);
		box_component.add_child(Box::new(label));
		box_component.add_child(Box::new(Spacer::new(1.0)));
		let text = content_text(&self.message.content);
		let markdown_theme = self.markdown_theme.take().unwrap_or_else(get_markdown_theme);
		let transformers: Vec<MarkdownTransformer> = self.markdown_transformers.clone();
		let transform = create_markdown_transform(
			"custom",
			Rc::new(|| false),
			transformers,
			self.message_id.clone(),
			self.timestamp.clone(),
		);
		let options = MarkdownOptions {
			transform: Some(transform),
			..MarkdownOptions::default()
		};
		let markdown = Markdown::with_style(
			text,
			0,
			0,
			markdown_theme,
			Some(DefaultTextStyle {
				color: Some(Box::new(|content| theme().fg("customMessageText", content))),
				..Default::default()
			}),
			Some(options),
		);
		box_component.add_child(Box::new(markdown));
		self.inner.add_child(Box::new(box_component));
	}
}

impl Component for CustomMessageComponent {
	fn render(&mut self, width: usize) -> Vec<String> {
		self.inner.render(width)
	}
	fn invalidate(&mut self) {
		self.inner.invalidate();
		self.rebuild();
	}
	fn handle_input(&mut self, data: &str) {
		self.inner.handle_input(data);
	}
	fn handle_mouse(&mut self, event: &TuiMouseEvent) -> Option<TuiMouseEventResult> {
		self.inner.handle_mouse(event)
	}
}
