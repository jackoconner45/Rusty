//! Port of `packages/coding-agent/src/modes/interactive/components/user-message-selector.ts`.

use rusty_tui::components::spacer::Spacer;
use rusty_tui::components::text::Text;
use rusty_tui::keybindings::get_select_page_index;
use rusty_tui::tui::{Component, Container, TuiMouseEvent, TuiMouseEventResult};
use rusty_tui::utils::truncate_to_width;

use super::dynamic_border::DynamicBorder;
use crate::modes::interactive::theme::theme::theme;

pub struct UserMessageItem {
	pub id: String,
	pub text: String,
	pub timestamp: Option<String>,
}

pub struct UserMessageList {
	messages: Vec<UserMessageItem>,
	selected_index: usize,
	max_visible: usize,
	pub on_select: Option<Box<dyn FnMut(String)>>,
	pub on_cancel: Option<Box<dyn FnMut()>>,
}

impl UserMessageList {
	pub fn new(messages: Vec<UserMessageItem>, initial_selected_id: Option<&str>) -> Self {
		let initial_index = initial_selected_id.and_then(|id| messages.iter().position(|message| message.id == id));
		let selected_index = initial_index.unwrap_or_else(|| messages.len().saturating_sub(1));
		Self {
			messages,
			selected_index,
			max_visible: 10,
			on_select: None,
			on_cancel: None,
		}
	}
}

impl Component for UserMessageList {
	fn render(&mut self, width: usize) -> Vec<String> {
		let mut lines = Vec::new();
		if self.messages.is_empty() {
			lines.push(theme().fg("muted", "  No user messages found"));
			return lines;
		}
		let start_index = self
			.selected_index
			.saturating_sub(self.max_visible / 2)
			.min(self.messages.len().saturating_sub(self.max_visible));
		let end_index = (start_index + self.max_visible).min(self.messages.len());
		for i in start_index..end_index {
			let message = &self.messages[i];
			let is_selected = i == self.selected_index;
			let normalized = message.text.replace('\n', " ");
			let normalized = normalized.trim();
			let cursor = if is_selected {
				theme().fg("accent", "› ")
			} else {
				"  ".to_owned()
			};
			let max_msg_width = width.saturating_sub(2);
			let truncated = truncate_to_width(normalized, max_msg_width, "", false);
			let styled = if is_selected {
				theme().bold(&truncated)
			} else {
				truncated
			};
			lines.push(format!("{cursor}{styled}"));
			lines.push(theme().fg("muted", &format!("  Message {} of {}", i + 1, self.messages.len())));
			lines.push(String::new());
		}
		if start_index > 0 || end_index < self.messages.len() {
			lines.push(theme().fg(
				"muted",
				&format!("  ({}/{})", self.selected_index + 1, self.messages.len()),
			));
		}
		lines
	}

	fn handle_input(&mut self, key_data: &str) {
		let keybindings = rusty_tui::keybindings::get_keybindings();
		let page_index = get_select_page_index(
			&keybindings,
			key_data,
			self.selected_index as i64,
			self.messages.len() as i64,
			self.max_visible as i64,
		);
		if keybindings.matches(key_data, "tui.select.up") {
			self.selected_index = if self.selected_index == 0 {
				self.messages.len().saturating_sub(1)
			} else {
				self.selected_index - 1
			};
		} else if keybindings.matches(key_data, "tui.select.down") {
			self.selected_index = if self.selected_index + 1 == self.messages.len() {
				0
			} else {
				self.selected_index + 1
			};
		} else if let Some(page_index) = page_index {
			if self.messages.is_empty() {
				return;
			}
			self.selected_index = page_index as usize;
		} else if keybindings.matches(key_data, "tui.select.confirm") {
			if let Some(selected) = self.messages.get(self.selected_index)
				&& let Some(on_select) = &mut self.on_select
			{
				on_select(selected.id.clone());
			}
		} else if keybindings.matches(key_data, "tui.select.cancel")
			&& let Some(on_cancel) = &mut self.on_cancel
		{
			on_cancel();
		}
	}

	fn captures_viewport_input(&self) -> bool {
		true
	}

	fn handle_mouse(&mut self, _event: &TuiMouseEvent) -> Option<TuiMouseEventResult> {
		None
	}
}

pub struct UserMessageSelectorComponent {
	inner: Container,
	message_list: UserMessageList,
}

impl UserMessageSelectorComponent {
	pub fn new(
		messages: Vec<UserMessageItem>,
		on_select: Box<dyn FnMut(String)>,
		on_cancel: Box<dyn FnMut()>,
		initial_selected_id: Option<&str>,
	) -> Self {
		let mut inner = Container::new();
		inner.add_child(Box::new(Spacer::new(1.0)));
		inner.add_child(Box::new(Text::with_padding(theme().bold("Fork from Message"), 1, 0)));
		inner.add_child(Box::new(Text::with_padding(
			theme().fg(
				"muted",
				"Select a user message to copy the active path up to that point into a new session",
			),
			1,
			0,
		)));
		inner.add_child(Box::new(Spacer::new(1.0)));
		inner.add_child(Box::new(DynamicBorder::default()));
		inner.add_child(Box::new(Spacer::new(1.0)));
		let mut message_list = UserMessageList::new(messages, initial_selected_id);
		message_list.on_select = Some(Box::new(on_select));
		message_list.on_cancel = Some(Box::new(on_cancel));
		Self { inner, message_list }
	}

	pub fn get_message_list(&self) -> &UserMessageList {
		&self.message_list
	}
}

impl Component for UserMessageSelectorComponent {
	fn render(&mut self, width: usize) -> Vec<String> {
		let mut lines = self.inner.render(width);
		lines.extend(self.message_list.render(width));
		lines.push(String::new());
		lines.extend(DynamicBorder::default().render(width));
		lines
	}

	fn invalidate(&mut self) {
		self.inner.invalidate();
		self.message_list.invalidate();
	}

	fn handle_input(&mut self, data: &str) {
		self.message_list.handle_input(data);
	}

	fn captures_viewport_input(&self) -> bool {
		self.message_list.captures_viewport_input()
	}

	fn handle_mouse(&mut self, event: &TuiMouseEvent) -> Option<TuiMouseEventResult> {
		self.inner.handle_mouse(event)
	}
}
