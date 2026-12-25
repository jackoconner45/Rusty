//! Port of `packages/coding-agent/src/modes/interactive/components/skill-invocation-message.ts`.

use std::rc::Rc;

use rusty_tui::components::Box as TuiBox;
use rusty_tui::components::markdown::{DefaultTextStyle, Markdown, MarkdownOptions, MarkdownTheme};
use rusty_tui::components::text::Text;
use rusty_tui::tui::{Component, TuiMouseButton, TuiMouseEvent, TuiMouseEventResult, TuiMouseEventType};

use super::keybinding_hints::key_text;
use super::markdown_transform::{MarkdownTransformer, create_markdown_transform};
use crate::core::agent_session::ParsedSkillBlock;
use crate::modes::interactive::theme::theme::{get_markdown_theme, theme};

pub struct SkillInvocationMessageComponent {
	expanded: bool,
	skill_block: ParsedSkillBlock,
	markdown_theme: Option<MarkdownTheme>,
	markdown_transformers: Vec<MarkdownTransformer>,
	message_id: Option<String>,
	timestamp: Option<String>,
	content_box: TuiBox,
	output_pad: usize,
}

impl SkillInvocationMessageComponent {
	pub fn new(
		skill_block: ParsedSkillBlock,
		markdown_theme: Option<MarkdownTheme>,
		output_pad: usize,
		markdown_transformers: Vec<MarkdownTransformer>,
		message_id: Option<String>,
		timestamp: Option<String>,
	) -> Self {
		let content_box = TuiBox::with_bg(output_pad, 1, Box::new(|text| theme().bg("customMessageBg", text)));
		let mut component = Self {
			expanded: false,
			skill_block,
			markdown_theme: markdown_theme.or_else(|| Some(get_markdown_theme())),
			markdown_transformers,
			message_id,
			timestamp,
			content_box,
			output_pad,
		};
		component.update_display();
		component
	}

	pub fn set_expanded(&mut self, expanded: bool) {
		self.expanded = expanded;
		self.update_display();
	}

	pub fn set_output_pad(&mut self, output_pad: usize) {
		self.output_pad = output_pad;
		self.content_box.set_padding_x(output_pad);
	}

	fn update_display(&mut self) {
		self.content_box.clear();
		self.content_box.set_padding_x(self.output_pad);
		if self.expanded {
			let label = Text::with_padding(theme().fg("customMessageLabel", "\x1b[1m[skill]\x1b[22m"), 0, 0);
			self.content_box.add_child(Box::new(label));
			let header = format!("**{}**\n\n", self.skill_block.name);
			let transform = create_markdown_transform(
				"custom",
				Rc::new(|| false),
				self.markdown_transformers.clone(),
				self.message_id.clone(),
				self.timestamp.clone(),
			);
			let options = MarkdownOptions {
				transform: Some(Rc::new(move |markdown, width| {
					format!("{header}{}", transform(markdown, width))
				})),
				..MarkdownOptions::default()
			};
			let markdown_theme = self.markdown_theme.take().unwrap_or_else(get_markdown_theme);
			let markdown = Markdown::with_style(
				self.skill_block.content.clone(),
				0,
				0,
				markdown_theme,
				Some(DefaultTextStyle {
					color: Some(Box::new(|text| theme().fg("customMessageText", text))),
					..Default::default()
				}),
				Some(options),
			);
			self.content_box.add_child(Box::new(markdown));
		} else {
			let line = format!(
				"{} {} {}",
				theme().fg("customMessageLabel", "\x1b[1m[skill]\x1b[22m "),
				theme().fg("customMessageText", &self.skill_block.name),
				theme().fg("dim", &format!(" ({} to expand)", key_text("app.tools.expand")))
			);
			self.content_box.add_child(Box::new(Text::with_padding(line, 0, 0)));
		}
	}
}

impl Component for SkillInvocationMessageComponent {
	fn render(&mut self, width: usize) -> Vec<String> {
		self.content_box.render(width)
	}

	fn invalidate(&mut self) {
		self.content_box.invalidate();
		self.update_display();
	}

	fn handle_mouse(&mut self, event: &TuiMouseEvent) -> Option<TuiMouseEventResult> {
		if event.event_type == TuiMouseEventType::Click && event.button == TuiMouseButton::Left {
			let expanded = !self.expanded;
			self.set_expanded(expanded);
			return Some(TuiMouseEventResult::handled());
		}
		None
	}
}
