//! Port of `packages/coding-agent/src/modes/interactive/components/assistant-message.ts`.

use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::rc::Rc;

use rusty_ai::types::{AssistantMessage, ContentBlock, StopReason};
use rusty_tui::components::markdown::{DefaultTextStyle, Markdown, MarkdownOptions, MarkdownTheme};
use rusty_tui::components::mouse_region::MouseRegion;
use rusty_tui::components::spacer::Spacer;
use rusty_tui::components::text::Text;
use rusty_tui::tui::{Component, Container, TuiMouseButton, TuiMouseEvent, TuiMouseEventResult, TuiMouseEventType};

use super::markdown_transform::{MarkdownTransformer, create_markdown_transform};
use crate::modes::interactive::theme::theme::{get_markdown_theme, theme};

const OSC133_ZONE_START: &str = "\x1b]133;A\x07";
const OSC133_ZONE_END: &str = "\x1b]133;B\x07";
const OSC133_ZONE_FINAL: &str = "\x1b]133;C\x07";

pub struct AssistantMessageComponent {
	content_container: Container,
	hide_thinking_block: bool,
	markdown_theme: Option<MarkdownTheme>,
	hidden_thinking_label: String,
	output_pad: usize,
	markdown_transformers: Vec<MarkdownTransformer>,
	last_message: Option<AssistantMessage>,
	has_tool_calls: bool,
	is_streaming: Cell<bool>,
	message_id: Option<String>,
	timestamp: Option<String>,
	thinking_visibility_overrides: HashMap<usize, bool>,
	pending_thinking_toggle: Rc<RefCell<Option<(usize, bool)>>>,
}

impl AssistantMessageComponent {
	pub fn new(message: Option<AssistantMessage>) -> Self {
		Self::with_options(
			message,
			false,
			None,
			"Thinking...".to_string(),
			1,
			Vec::new(),
			None,
			None,
		)
	}

	#[allow(clippy::too_many_arguments)]
	pub fn with_options(
		message: Option<AssistantMessage>,
		hide_thinking_block: bool,
		markdown_theme: Option<MarkdownTheme>,
		hidden_thinking_label: String,
		output_pad: usize,
		markdown_transformers: Vec<MarkdownTransformer>,
		message_id: Option<String>,
		timestamp: Option<String>,
	) -> Self {
		let mut component = Self {
			content_container: Container::new(),
			hide_thinking_block,
			markdown_theme,
			hidden_thinking_label,
			output_pad,
			markdown_transformers,
			last_message: None,
			has_tool_calls: false,
			is_streaming: Cell::new(false),
			message_id,
			timestamp,
			thinking_visibility_overrides: HashMap::new(),
			pending_thinking_toggle: Rc::new(RefCell::new(None)),
		};
		if let Some(message) = message {
			component.update_content(message, false);
		}
		component
	}

	pub fn set_hide_thinking_block(&mut self, hide: bool) {
		self.hide_thinking_block = hide;
		self.thinking_visibility_overrides.clear();
		if let Some(message) = self.last_message.clone() {
			let streaming = self.is_streaming.get();
			self.update_content(message, streaming);
		}
	}

	pub fn set_hidden_thinking_label(&mut self, label: impl Into<String>) {
		self.hidden_thinking_label = label.into();
		if let Some(message) = self.last_message.clone() {
			let streaming = self.is_streaming.get();
			self.update_content(message, streaming);
		}
	}

	pub fn set_output_pad(&mut self, padding: usize) {
		self.output_pad = padding;
		if let Some(message) = self.last_message.clone() {
			let streaming = self.is_streaming.get();
			self.update_content(message, streaming);
		}
	}

	pub fn update_content(&mut self, message: AssistantMessage, is_streaming: bool) {
		self.last_message = Some(message.clone());
		self.is_streaming.set(is_streaming);
		self.content_container.clear();
		let mut needs_spacer = true;

		fn add_visible(content: &mut Container, needs_spacer: &mut bool, child: Box<dyn Component>) {
			if *needs_spacer {
				content.add_child(Box::new(Spacer::new(1.0)));
				*needs_spacer = false;
			}
			content.add_child(child);
		}

		let mut thinking_run_index = 0usize;
		let mut i = 0usize;
		while i < message.content.len() {
			match &message.content[i] {
				ContentBlock::Text(text_block) => {
					let trimmed = text_block.text.trim();
					if !trimmed.is_empty() {
						let theme_value = self.markdown_theme.take().unwrap_or_else(get_markdown_theme);
						let flag = Rc::new(Cell::new(is_streaming));
						let transform = create_markdown_transform(
							"assistant",
							Rc::new(move || flag.get()),
							self.markdown_transformers.clone(),
							self.message_id.clone(),
							self.timestamp.clone(),
						);
						let options = MarkdownOptions {
							transform: Some(transform),
							..MarkdownOptions::default()
						};
						let markdown = Markdown::with_style(
							trimmed.to_string(),
							self.output_pad,
							0,
							theme_value,
							None,
							Some(options),
						);
						add_visible(&mut self.content_container, &mut needs_spacer, Box::new(markdown));
					}
					i += 1;
				}
				ContentBlock::Thinking(_) => {
					let mut blocks = Vec::new();
					while i < message.content.len() {
						if let ContentBlock::Thinking(thinking) = &message.content[i] {
							let trimmed = thinking.thinking.trim();
							if !trimmed.is_empty() {
								blocks.push(trimmed.to_string());
							}
							i += 1;
						} else {
							break;
						}
					}
					if blocks.is_empty() {
						continue;
					}
					let run_index = thinking_run_index;
					thinking_run_index += 1;
					let hidden = self
						.thinking_visibility_overrides
						.get(&run_index)
						.copied()
						.unwrap_or(self.hide_thinking_block);
					if hidden && self.hidden_thinking_label.trim().is_empty() {
						continue;
					}
					let thinking_text = blocks.join("\n\n");
					let child: Box<dyn Component> = if hidden {
						Box::new(Text::with_padding(
							theme().italic(&theme().fg("thinkingText", &self.hidden_thinking_label)),
							self.output_pad,
							0,
						))
					} else {
						let theme_value = self.markdown_theme.take().unwrap_or_else(get_markdown_theme);
						let flag = Rc::new(Cell::new(is_streaming));
						let transform = create_markdown_transform(
							"assistant-thinking",
							Rc::new(move || flag.get()),
							self.markdown_transformers.clone(),
							self.message_id.clone(),
							self.timestamp.clone(),
						);
						let options = MarkdownOptions {
							transform: Some(transform),
							..MarkdownOptions::default()
						};
						let style = DefaultTextStyle {
							color: Some(Box::new(|text| theme().fg("thinkingText", text))),
							italic: true,
							..Default::default()
						};
						Box::new(Markdown::with_style(
							thinking_text,
							self.output_pad,
							0,
							theme_value,
							Some(style),
							Some(options),
						))
					};
					let pending = Rc::clone(&self.pending_thinking_toggle);
					let region = MouseRegion::new(
						child,
						Box::new(move |event| {
							if event.event_type == TuiMouseEventType::Click && event.button == TuiMouseButton::Left {
								*pending.borrow_mut() = Some((run_index, !hidden));
								return Some(TuiMouseEventResult::handled());
							}
							None
						}),
					);
					add_visible(&mut self.content_container, &mut needs_spacer, Box::new(region));
					needs_spacer = true;
				}
				_ => i += 1,
			}
		}

		let has_tool_calls = message
			.content
			.iter()
			.any(|block| matches!(block, ContentBlock::ToolCall(_)));
		self.has_tool_calls = has_tool_calls;
		match message.stop_reason {
			StopReason::Length => {
				self.content_container.add_child(Box::new(Spacer::new(1.0)));
				self.content_container.add_child(Box::new(Text::with_padding(
					theme().fg("error", "Response was truncated before completion."),
					self.output_pad,
					0,
				)));
			}
			StopReason::Aborted if !has_tool_calls => {
				let abort_message = message
					.error_message
					.as_deref()
					.filter(|text| *text != "Request was aborted")
					.unwrap_or("Operation aborted");
				self.content_container.add_child(Box::new(Spacer::new(1.0)));
				self.content_container.add_child(Box::new(Text::with_padding(
					theme().fg("error", abort_message),
					self.output_pad,
					0,
				)));
			}
			StopReason::Error if !has_tool_calls => {
				let error_message = message.error_message.as_deref().unwrap_or("Unknown error");
				self.content_container.add_child(Box::new(Spacer::new(1.0)));
				self.content_container.add_child(Box::new(Text::with_padding(
					theme().fg("error", &format!("Error: {error_message}")),
					self.output_pad,
					0,
				)));
			}
			_ => {}
		}
	}
}

impl Component for AssistantMessageComponent {
	fn render(&mut self, width: usize) -> Vec<String> {
		let pending_toggle = self.pending_thinking_toggle.borrow_mut().take();
		if let Some((run_index, visible)) = pending_toggle {
			self.thinking_visibility_overrides.insert(run_index, visible);
			if let Some(message) = self.last_message.clone() {
				let streaming = self.is_streaming.get();
				self.update_content(message, streaming);
			}
		}
		let lines = self.content_container.render(width);
		if self.has_tool_calls || lines.is_empty() {
			return lines;
		}
		let mut zoned = lines;
		zoned[0] = format!("{OSC133_ZONE_START}{}", zoned[0]);
		let last = zoned.len() - 1;
		zoned[last] = format!("{OSC133_ZONE_END}{OSC133_ZONE_FINAL}{}", zoned[last]);
		zoned
	}

	fn invalidate(&mut self) {
		self.content_container.invalidate();
		if let Some(message) = self.last_message.clone() {
			let streaming = self.is_streaming.get();
			self.update_content(message, streaming);
		}
	}

	fn handle_input(&mut self, data: &str) {
		self.content_container.handle_input(data);
	}

	fn handle_mouse(&mut self, event: &TuiMouseEvent) -> Option<TuiMouseEventResult> {
		self.content_container.handle_mouse(event)
	}
}
