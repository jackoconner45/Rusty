#![allow(dead_code, clippy::all)]
//! Port of `packages/tui/src/components/settings-list.ts`.
//!
//! `settings-list.ts` embeds pi's `Input` component for its optional search field. `input.ts` is
//! ported separately; until `crate::components::input` exists, `SettingsList` carries a private
//! single-line editor that mirrors the subset of `Input` the search field uses (text entry,
//! bracketed paste, cursor keys, backspace/delete, click-to-place-cursor and rendering). Swapping
//! it for `Input` later is a mechanical change.

use std::cell::RefCell;
use std::rc::Rc;

use crate::fuzzy;
use crate::keybindings;
use crate::tui::{Component, TuiMouseButton, TuiMouseEvent, TuiMouseEventResult, TuiMouseEventType};
use crate::utils::{truncate_to_width, visible_width, wrap_text_with_ansi};

use super::input::Input;

type StyleFn = Rc<dyn Fn(&str) -> String>;
type ItemStyleFn = Rc<dyn Fn(&str, bool) -> String>;

/// Options passed to a submenu's `done` callback.
#[derive(Debug, Clone, Default)]
pub struct NavigateOptions {
	pub navigate_to: Option<String>,
}

/// `done(selectedValue?, options?)` of a submenu.
pub type SubmenuDone = Rc<dyn Fn(Option<&str>, Option<NavigateOptions>)>;

/// Builds a submenu component from the current value and its `done` callback.
pub type SubmenuFactory = Rc<dyn Fn(&str, SubmenuDone) -> Box<dyn Component>>;

pub struct SettingItem {
	pub id: String,
	pub label: String,
	pub description: Option<String>,
	pub current_value: String,
	pub values: Option<Vec<String>>,
	pub submenu: Option<SubmenuFactory>,
}

impl SettingItem {
	pub fn new(id: impl Into<String>, label: impl Into<String>, current_value: impl Into<String>) -> Self {
		Self {
			id: id.into(),
			label: label.into(),
			description: None,
			current_value: current_value.into(),
			values: None,
			submenu: None,
		}
	}
}

#[derive(Clone)]
pub struct SettingsListTheme {
	pub label: ItemStyleFn,
	pub value: ItemStyleFn,
	pub description: StyleFn,
	pub cursor: String,
	pub hint: StyleFn,
}

impl SettingsListTheme {
	/// A theme that applies no styling, matching pi's identity functions.
	pub fn plain() -> Self {
		Self {
			label: Rc::new(|text: &str, _selected: bool| text.to_string()),
			value: Rc::new(|text: &str, _selected: bool| text.to_string()),
			description: Rc::new(|text: &str| text.to_string()),
			cursor: "> ".to_string(),
			hint: Rc::new(|text: &str| text.to_string()),
		}
	}
}

#[derive(Debug, Clone, Default)]
pub struct SettingsListOptions {
	pub enable_search: Option<bool>,
}

#[derive(Debug)]
enum PendingSubmenuAction {
	None,
	Done {
		value: Option<String>,
		navigate_to: Option<String>,
	},
}

pub struct SettingsList {
	items: Vec<SettingItem>,
	filtered_indices: Vec<usize>,
	theme: SettingsListTheme,
	selected_index: usize,
	mouse_pressed_index: Option<usize>,
	max_visible: usize,
	on_change: Box<dyn FnMut(&str, &str)>,
	on_cancel: Box<dyn FnMut()>,
	search_input: Option<Input>,
	search_enabled: bool,
	submenu_component: Option<Box<dyn Component>>,
	submenu_item_index: Option<usize>,
	navigate_after_close: Option<String>,
	pending_action: Rc<RefCell<PendingSubmenuAction>>,
}

impl SettingsList {
	pub fn new(
		items: Vec<SettingItem>,
		max_visible: usize,
		theme: SettingsListTheme,
		on_change: Box<dyn FnMut(&str, &str)>,
		on_cancel: Box<dyn FnMut()>,
		options: SettingsListOptions,
	) -> Self {
		let search_enabled = options.enable_search.unwrap_or(false);
		let filtered_indices = (0..items.len()).collect();
		Self {
			filtered_indices,
			items,
			theme,
			selected_index: 0,
			mouse_pressed_index: None,
			max_visible,
			on_change,
			on_cancel,
			search_input: if search_enabled { Some(Input::default()) } else { None },
			search_enabled,
			submenu_component: None,
			submenu_item_index: None,
			navigate_after_close: None,
			pending_action: Rc::new(RefCell::new(PendingSubmenuAction::None)),
		}
	}

	/// Update an item's current value.
	pub fn update_value(&mut self, id: &str, new_value: &str) {
		if let Some(item) = self.items.iter_mut().find(|item| item.id == id) {
			item.current_value = new_value.to_string();
		}
	}

	/// Move selection to the item with the given id (no-op if not found).
	pub fn select_item(&mut self, id: &str) {
		let position = if self.search_enabled {
			self.filtered_indices
				.iter()
				.position(|index| self.items[*index].id == id)
		} else {
			self.items.iter().position(|item| item.id == id)
		};
		if let Some(position) = position {
			self.selected_index = position;
		}
	}

	/// Item index shown at display position `position`.
	fn display_index(&self, position: usize) -> Option<usize> {
		if self.search_enabled {
			self.filtered_indices.get(position).copied()
		} else if position < self.items.len() {
			Some(position)
		} else {
			None
		}
	}

	fn display_len(&self) -> usize {
		if self.search_enabled {
			self.filtered_indices.len()
		} else {
			self.items.len()
		}
	}

	fn display_item(&self, position: usize) -> Option<&SettingItem> {
		self.display_index(position).and_then(|index| self.items.get(index))
	}

	fn get_visible_range(&self) -> (usize, usize) {
		let count = self.display_len();
		let start_index = self
			.selected_index
			.saturating_sub(self.max_visible / 2)
			.min(count.saturating_sub(self.max_visible));
		let end_index = (start_index + self.max_visible).min(count);
		(start_index, end_index)
	}

	fn render_main_list(&mut self, width: usize) -> Vec<String> {
		let mut lines: Vec<String> = Vec::new();

		if self.search_enabled
			&& let Some(search_input) = &mut self.search_input
		{
			lines.extend(search_input.render(width));
			lines.push(String::new());
		}

		if self.items.is_empty() {
			lines.push((self.theme.hint)("  No settings available"));
			if self.search_enabled {
				self.add_hint_line(&mut lines, width);
			}
			return lines;
		}

		if self.display_len() == 0 {
			lines.push(truncate_to_width(
				&(self.theme.hint)("  No matching settings"),
				width,
				"...",
				false,
			));
			self.add_hint_line(&mut lines, width);
			return lines;
		}

		let max_label_width = 36.min(
			self.items
				.iter()
				.map(|item| visible_width(&item.label))
				.max()
				.unwrap_or(0),
		);

		let (start_index, end_index) = self.get_visible_range();
		for index in start_index..end_index {
			let Some(item) = self.display_item(index) else {
				continue;
			};
			let is_selected = index == self.selected_index;
			let prefix = if is_selected {
				self.theme.cursor.clone()
			} else {
				"  ".to_string()
			};
			let prefix_width = visible_width(&prefix);

			let label_padded = format!(
				"{}{}",
				item.label,
				" ".repeat(max_label_width.saturating_sub(visible_width(&item.label)))
			);
			let label_text = (self.theme.label)(&label_padded, is_selected);

			let separator = "  ";
			let used_width = prefix_width + max_label_width + visible_width(separator);
			let value_max_width = width.saturating_sub(used_width + 2);
			let value_text = (self.theme.value)(
				&truncate_to_width(&item.current_value, value_max_width, "", false),
				is_selected,
			);

			lines.push(truncate_to_width(
				&format!("{}{}{}{}", prefix, label_text, separator, value_text),
				width,
				"...",
				false,
			));
		}

		if start_index > 0 || end_index < self.display_len() {
			let scroll_text = format!("  ({}/{})", self.selected_index + 1, self.display_len());
			lines.push((self.theme.hint)(&truncate_to_width(
				&scroll_text,
				width.saturating_sub(2),
				"",
				false,
			)));
		}

		if let Some(selected_item) = self.display_item(self.selected_index)
			&& let Some(description) = &selected_item.description
		{
			lines.push(String::new());
			let wrapped = wrap_text_with_ansi(description, width.saturating_sub(4));
			for line in wrapped {
				lines.push((self.theme.description)(&format!("  {}", line)));
			}
		}

		self.add_hint_line(&mut lines, width);
		lines
	}

	fn add_hint_line(&self, lines: &mut Vec<String>, width: usize) {
		let keybindings = keybindings::get_keybindings();
		let mut confirm: Vec<String> = keybindings.get_keys("tui.select.confirm");
		confirm.push("space".to_string());
		let cancel = keybindings.get_keys("tui.select.cancel").join("/");
		let keys_hint = format!("{} to change · {} to cancel", confirm.join("/"), cancel);
		lines.push(String::new());
		let hint = if self.search_enabled {
			format!("  Type to search · {}", keys_hint)
		} else {
			format!("  {}", keys_hint)
		};
		lines.push(truncate_to_width(&(self.theme.hint)(&hint), width, "...", false));
	}

	fn apply_filter(&mut self, query: &str) {
		let indices: Vec<usize> = (0..self.items.len()).collect();
		let filtered = fuzzy::fuzzy_filter(
			&indices,
			query,
			|index| self.items[*index].label.clone(),
			None::<fn(&usize) -> f64>,
		);
		self.filtered_indices = filtered;
		self.selected_index = 0;
	}

	fn activate_item(&mut self) {
		let Some(item_index) = self.display_index(self.selected_index) else {
			return;
		};
		let item_id = self.items[item_index].id.clone();
		let current_value = self.items[item_index].current_value.clone();
		let values = self.items[item_index].values.clone();
		let submenu = self.items[item_index].submenu.clone();

		if let Some(submenu) = submenu {
			self.submenu_item_index = Some(item_index);
			let pending = Rc::clone(&self.pending_action);
			let done: SubmenuDone = Rc::new(move |value: Option<&str>, options: Option<NavigateOptions>| {
				*pending.borrow_mut() = PendingSubmenuAction::Done {
					value: value.map(str::to_string),
					navigate_to: options.and_then(|options| options.navigate_to),
				};
			});
			self.submenu_component = Some(submenu(&current_value, done));
		} else if let Some(values) = values
			&& !values.is_empty()
		{
			let current_index = values.iter().position(|value| *value == current_value);
			let next_index = match current_index {
				Some(index) => (index + 1) % values.len(),
				None => 0,
			};
			let new_value = values[next_index].clone();
			self.items[item_index].current_value = new_value.clone();
			(self.on_change)(&item_id, &new_value);
		}
	}

	fn close_submenu(&mut self) {
		self.submenu_component = None;
		if let Some(navigate_to) = self.navigate_after_close.take() {
			self.submenu_item_index = None;
			self.select_item(&navigate_to);
			self.activate_item();
		} else if let Some(submenu_item_index) = self.submenu_item_index.take() {
			self.selected_index = submenu_item_index;
		}
	}

	fn consume_pending_action(&mut self) {
		let action = std::mem::replace(&mut *self.pending_action.borrow_mut(), PendingSubmenuAction::None);
		if let PendingSubmenuAction::Done { value, navigate_to } = action {
			if let Some(value) = value {
				let item_id = self
					.submenu_item_index
					.and_then(|index| self.items.get(index))
					.map(|item| item.id.clone());
				if let Some(item_id) = item_id {
					self.update_value(&item_id, &value);
					(self.on_change)(&item_id, &value);
				}
			}
			self.navigate_after_close = navigate_to;
			self.close_submenu();
		}
	}
}

impl Component for SettingsList {
	fn render(&mut self, width: usize) -> Vec<String> {
		if let Some(submenu) = &mut self.submenu_component {
			return submenu.render(width);
		}
		self.render_main_list(width)
	}

	fn invalidate(&mut self) {
		if let Some(submenu) = &mut self.submenu_component {
			submenu.invalidate();
		}
	}

	fn handle_mouse(&mut self, event: &TuiMouseEvent) -> Option<TuiMouseEventResult> {
		if let Some(submenu) = &mut self.submenu_component {
			return submenu
				.handle_mouse(event)
				.map(|result| TuiMouseEventResult { focus: true, ..result });
		}

		if self.search_enabled
			&& let Some(search_input) = &mut self.search_input
		{
			if event.y == 0 {
				return search_input
					.handle_mouse(event)
					.map(|result| TuiMouseEventResult { focus: true, ..result });
			}
			if event.y == 1 {
				return None;
			}
		}

		if self.display_len() == 0 {
			return None;
		}
		if event.event_type == TuiMouseEventType::Wheel
			&& let Some(wheel_delta) = event.wheel_delta
		{
			let delta: isize = if wheel_delta < 0 { -1 } else { 1 };
			let previous_index = self.selected_index;
			let item_count = self.display_len();
			let next = (self.selected_index as isize + delta).clamp(0, item_count as isize - 1);
			self.selected_index = next as usize;
			return Some(TuiMouseEventResult {
				handled: true,
				render: Some(self.selected_index != previous_index),
				..Default::default()
			});
		}
		if event.button != TuiMouseButton::Left
			|| !matches!(event.event_type, TuiMouseEventType::Press | TuiMouseEventType::Click)
		{
			return None;
		}

		let row_offset: i64 = if self.search_enabled { 2 } else { 0 };
		let (start_index, end_index) = self.get_visible_range();
		let item_index = start_index as i64 + event.y as i64 - row_offset;
		if item_index < start_index as i64 || item_index >= end_index as i64 {
			return None;
		}
		let item_index = item_index as usize;
		if event.event_type == TuiMouseEventType::Press {
			self.mouse_pressed_index = Some(item_index);
			self.selected_index = item_index;
			return Some(TuiMouseEventResult {
				handled: true,
				focus: true,
				..Default::default()
			});
		}
		self.selected_index = self.mouse_pressed_index.take().unwrap_or(item_index);
		self.activate_item();
		Some(TuiMouseEventResult::handled())
	}

	fn handle_input(&mut self, data: &str) {
		if let Some(submenu) = &mut self.submenu_component {
			submenu.handle_input(data);
			self.consume_pending_action();
			return;
		}

		let keybindings = keybindings::get_keybindings();
		let display_len = self.display_len();
		let page_index = keybindings::get_select_page_index(
			&keybindings,
			data,
			self.selected_index as i64,
			display_len as i64,
			self.max_visible as i64,
		);
		if keybindings.matches(data, "tui.select.up") {
			if display_len == 0 {
				return;
			}
			self.selected_index = if self.selected_index == 0 {
				display_len - 1
			} else {
				self.selected_index - 1
			};
		} else if keybindings.matches(data, "tui.select.down") {
			if display_len == 0 {
				return;
			}
			self.selected_index = if self.selected_index + 1 >= display_len {
				0
			} else {
				self.selected_index + 1
			};
		} else if let Some(page_index) = page_index {
			if display_len == 0 {
				return;
			}
			self.selected_index = page_index.max(0) as usize;
		} else if keybindings.matches(data, "tui.select.confirm")
			|| (data == " "
				&& (!self.search_enabled
					|| self
						.search_input
						.as_ref()
						.map(|input| input.get_value().is_empty())
						.unwrap_or(true)))
		{
			self.activate_item();
		} else if keybindings.matches(data, "tui.select.cancel") {
			(self.on_cancel)();
		} else if self.search_enabled {
			let (previous_query, query) = match &mut self.search_input {
				Some(search_input) => {
					let previous_query = search_input.get_value().to_string();
					search_input.handle_input(data);
					(previous_query, search_input.get_value().to_string())
				}
				None => (String::new(), String::new()),
			};
			if query != previous_query {
				self.apply_filter(&query);
			}
		}
	}

	fn captures_viewport_input(&self) -> bool {
		true
	}
}

#[cfg(test)]
mod tests {
	use super::*;

	fn items() -> Vec<SettingItem> {
		vec![SettingItem {
			values: Some(vec!["regular".to_string(), "fullscreen".to_string()]),
			..SettingItem::new("tui-mode", "TUI mode", "regular")
		}]
	}

	fn mouse(event_type: TuiMouseEventType, x: i32, y: i32, wheel_delta: Option<i32>) -> TuiMouseEvent {
		TuiMouseEvent {
			event_type,
			button: if wheel_delta.is_some() {
				TuiMouseButton::None
			} else {
				TuiMouseButton::Left
			},
			x,
			y,
			screen_x: x,
			screen_y: y,
			width: 80,
			height: 10,
			shift: false,
			alt: false,
			ctrl: false,
			wheel_delta,
			click_count: None,
		}
	}

	#[test]
	fn ignores_hover_and_clicks_visible_rows_after_scrolling() {
		for row in [0usize, 4] {
			let changes = Rc::new(RefCell::new(Vec::new()));
			let captured = Rc::clone(&changes);
			let items: Vec<SettingItem> = (0..12)
				.map(|index| SettingItem {
					description: Some(format!("Description {index}")),
					values: Some(vec!["off".to_string(), "on".to_string()]),
					..SettingItem::new(format!("item-{index}"), format!("Item {index}"), "off")
				})
				.collect();
			let mut list = SettingsList::new(
				items,
				5,
				SettingsListTheme::plain(),
				Box::new(move |id, value| captured.borrow_mut().push((id.to_string(), value.to_string()))),
				Box::new(|| {}),
				SettingsListOptions {
					enable_search: Some(true),
				},
			);
			list.select_item("item-5");
			list.handle_mouse(&mouse(TuiMouseEventType::Wheel, 1, (row + 2) as i32, Some(1)));
			let before = list.render(80);
			assert!(before[4].starts_with("> Item 6"));
			assert!(before[row + 2].contains(&format!("Item {} ", 4 + row)));

			for y in [0i32, 1, 2, 3, 4, row as i32] {
				assert!(
					list.handle_mouse(&mouse(TuiMouseEventType::Move, 1, y + 2, None))
						.is_none()
				);
				let after = list.render(80);
				assert_eq!(after[..after.len() - 1], before[..before.len() - 1]);
			}
			assert!(changes.borrow().is_empty());

			list.handle_mouse(&mouse(TuiMouseEventType::Press, 1, (row + 2) as i32, None));
			list.render(80);
			list.handle_mouse(&mouse(TuiMouseEventType::Click, 1, (row + 2) as i32, None));
			assert_eq!(*changes.borrow(), vec![(format!("item-{}", 4 + row), "on".to_string())]);
		}
	}

	#[test]
	fn includes_spaces_in_an_active_search() {
		let changes = Rc::new(RefCell::new(Vec::new()));
		let captured = Rc::clone(&changes);
		let mut list = SettingsList::new(
			items(),
			10,
			SettingsListTheme::plain(),
			Box::new(move |id, value| captured.borrow_mut().push((id.to_string(), value.to_string()))),
			Box::new(|| {}),
			SettingsListOptions {
				enable_search: Some(true),
			},
		);

		for character in "TUI mode".chars() {
			list.handle_input(&character.to_string());
		}
		assert!(changes.borrow().is_empty());
		assert!(list.render(80)[0].contains("TUI mode"));

		list.handle_input("\r");
		assert_eq!(
			*changes.borrow(),
			vec![("tui-mode".to_string(), "fullscreen".to_string())]
		);
	}

	#[test]
	fn keeps_selection_when_cursor_keys_leave_query_unchanged() {
		let changes = Rc::new(RefCell::new(Vec::new()));
		let captured = Rc::clone(&changes);
		let mut list = SettingsList::new(
			["Alpha mode", "Beta mode", "Other"]
				.iter()
				.map(|label| SettingItem {
					values: Some(vec!["off".to_string(), "on".to_string()]),
					..SettingItem::new(*label, *label, "off")
				})
				.collect(),
			10,
			SettingsListTheme::plain(),
			Box::new(move |id, value| captured.borrow_mut().push((id.to_string(), value.to_string()))),
			Box::new(|| {}),
			SettingsListOptions {
				enable_search: Some(true),
			},
		);

		let selected_row =
			|list: &mut SettingsList| list.render(80).into_iter().skip(1).find(|line| line.starts_with("> "));

		for character in "mode".chars() {
			list.handle_input(&character.to_string());
		}
		list.handle_input("\x1b[B");
		let browsed = selected_row(&mut list);
		list.handle_input("\x1b[D");
		list.handle_input("\x1b[H");

		assert!(browsed.is_some());
		assert_eq!(selected_row(&mut list), browsed);
		list.handle_input("\r");
		assert_eq!(changes.borrow().len(), 1);
		assert!(browsed.unwrap().contains(&changes.borrow()[0].0));
	}

	#[test]
	fn keeps_space_as_change_shortcut_before_search() {
		let changes = Rc::new(RefCell::new(Vec::new()));
		let captured = Rc::clone(&changes);
		let mut list = SettingsList::new(
			items(),
			10,
			SettingsListTheme::plain(),
			Box::new(move |id, value| captured.borrow_mut().push((id.to_string(), value.to_string()))),
			Box::new(|| {}),
			SettingsListOptions {
				enable_search: Some(true),
			},
		);
		list.handle_input(" ");
		assert_eq!(
			*changes.borrow(),
			vec![("tui-mode".to_string(), "fullscreen".to_string())]
		);
	}

	#[test]
	fn moves_by_one_visible_page_with_selection_page_keys() {
		let mut list = SettingsList::new(
			(0..12)
				.map(|index| {
					SettingItem::new(
						format!("setting-{}", index),
						format!("Setting {}", index),
						index.to_string(),
					)
				})
				.collect(),
			5,
			SettingsListTheme::plain(),
			Box::new(|_, _| {}),
			Box::new(|| {}),
			SettingsListOptions::default(),
		);
		list.handle_input("\x1b[6~");
		assert!(list.render(80).join("\n").contains("> Setting 5"));
		list.handle_input("\x1b[6~");
		list.handle_input("\x1b[6~");
		assert!(list.render(80).join("\n").contains("> Setting 11"));
		list.handle_input("\x1b[5~");
		assert!(list.render(80).join("\n").contains("> Setting 6"));
	}

	#[test]
	fn names_the_configured_select_keys_in_the_hint() {
		let previous = keybindings::get_keybindings();
		keybindings::set_keybindings(keybindings::KeybindingsManager::new(
			keybindings::tui_keybindings()
				.into_iter()
				.map(|(key, definition)| (key.to_string(), definition))
				.collect(),
			vec![
				("tui.select.confirm".to_string(), vec!["ctrl+y".to_string()]),
				("tui.select.cancel".to_string(), vec!["ctrl+q".to_string()]),
			],
		));
		let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
			let mut list = SettingsList::new(
				items(),
				10,
				SettingsListTheme::plain(),
				Box::new(|_, _| {}),
				Box::new(|| {}),
				SettingsListOptions::default(),
			);
			list.render(80).join("\n")
		}));
		keybindings::set_keybindings(previous);
		let rendered = result.expect("render");
		assert!(
			rendered.contains("ctrl+y/space to change · ctrl+q to cancel"),
			"{rendered}"
		);
	}
}
