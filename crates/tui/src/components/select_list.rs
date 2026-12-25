#![allow(dead_code, clippy::all)]
//! Port of `packages/tui/src/components/select-list.ts`.

use std::rc::Rc;

use crate::keybindings;
use crate::tui::{Component, TuiMouseButton, TuiMouseEvent, TuiMouseEventResult, TuiMouseEventType};
use crate::utils::{truncate_to_width, visible_width};

const DEFAULT_PRIMARY_COLUMN_WIDTH: usize = 32;
const PRIMARY_COLUMN_GAP: usize = 2;
const MIN_DESCRIPTION_WIDTH: usize = 10;

fn normalize_to_single_line(text: &str) -> String {
	let mut result = String::with_capacity(text.len());
	let mut in_break = false;
	for character in text.chars() {
		if character == '\r' || character == '\n' {
			if !in_break {
				result.push(' ');
				in_break = true;
			}
		} else {
			result.push(character);
			in_break = false;
		}
	}
	result.trim().to_string()
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SelectItem {
	pub value: String,
	pub label: String,
	pub description: Option<String>,
}

impl SelectItem {
	pub fn new(value: impl Into<String>, label: impl Into<String>) -> Self {
		Self {
			value: value.into(),
			label: label.into(),
			description: None,
		}
	}

	pub fn with_description(
		value: impl Into<String>,
		label: impl Into<String>,
		description: impl Into<String>,
	) -> Self {
		Self {
			value: value.into(),
			label: label.into(),
			description: Some(description.into()),
		}
	}
}

type StyleFn = Rc<dyn Fn(&str) -> String>;

#[derive(Clone)]
pub struct SelectListTheme {
	pub selected_prefix: StyleFn,
	pub selected_text: StyleFn,
	pub description: StyleFn,
	pub scroll_info: StyleFn,
	pub no_match: StyleFn,
}

impl SelectListTheme {
	/// A theme that applies no styling, matching pi's identity functions.
	pub fn plain() -> Self {
		let identity: StyleFn = Rc::new(|text: &str| text.to_string());
		Self {
			selected_prefix: Rc::clone(&identity),
			selected_text: Rc::clone(&identity),
			description: Rc::clone(&identity),
			scroll_info: Rc::clone(&identity),
			no_match: identity,
		}
	}
}

/// Arguments for a custom primary-column truncation.
pub struct SelectListTruncatePrimaryContext<'a> {
	pub text: &'a str,
	pub max_width: usize,
	pub column_width: usize,
	pub item: &'a SelectItem,
	pub is_selected: bool,
}

pub type TruncatePrimaryFn = Box<dyn Fn(&SelectListTruncatePrimaryContext<'_>) -> String>;

#[derive(Default)]
pub struct SelectListLayoutOptions {
	pub min_primary_column_width: Option<usize>,
	pub max_primary_column_width: Option<usize>,
	pub truncate_primary: Option<TruncatePrimaryFn>,
}

pub struct SelectList {
	items: Vec<SelectItem>,
	filtered_items: Vec<SelectItem>,
	selected_index: usize,
	mouse_pressed_index: Option<usize>,
	max_visible: usize,
	theme: SelectListTheme,
	layout: SelectListLayoutOptions,
	pub on_select: Option<Box<dyn FnMut(&SelectItem)>>,
	pub on_cancel: Option<Box<dyn FnMut()>>,
	pub on_selection_change: Option<Box<dyn FnMut(&SelectItem)>>,
}

impl SelectList {
	pub fn new(
		items: Vec<SelectItem>,
		max_visible: usize,
		theme: SelectListTheme,
		layout: SelectListLayoutOptions,
	) -> Self {
		Self {
			filtered_items: items.clone(),
			items,
			selected_index: 0,
			mouse_pressed_index: None,
			max_visible,
			theme,
			layout,
			on_select: None,
			on_cancel: None,
			on_selection_change: None,
		}
	}

	pub fn set_filter(&mut self, filter: &str) {
		let lowered = filter.to_lowercase();
		self.filtered_items = self
			.items
			.iter()
			.filter(|item| item.value.to_lowercase().starts_with(&lowered))
			.cloned()
			.collect();
		self.selected_index = 0;
	}

	pub fn set_selected_index(&mut self, index: usize) {
		let last = self.filtered_items.len().saturating_sub(1);
		self.selected_index = index.min(last);
	}

	pub fn get_selected_item(&self) -> Option<&SelectItem> {
		self.filtered_items.get(self.selected_index)
	}

	pub fn selected_index(&self) -> usize {
		self.selected_index
	}

	pub fn items(&self) -> &[SelectItem] {
		&self.items
	}

	fn get_visible_range(&self) -> (usize, usize) {
		let start_index = self
			.selected_index
			.saturating_sub(self.max_visible / 2)
			.min(self.filtered_items.len().saturating_sub(self.max_visible));
		let end_index = (start_index + self.max_visible).min(self.filtered_items.len());
		(start_index, end_index)
	}

	fn get_display_value<'a>(item: &'a SelectItem) -> &'a str {
		if item.label.is_empty() {
			&item.value
		} else {
			&item.label
		}
	}

	fn get_primary_column_bounds(&self) -> (usize, usize) {
		let raw_min = self
			.layout
			.min_primary_column_width
			.or(self.layout.max_primary_column_width)
			.unwrap_or(DEFAULT_PRIMARY_COLUMN_WIDTH);
		let raw_max = self
			.layout
			.max_primary_column_width
			.or(self.layout.min_primary_column_width)
			.unwrap_or(DEFAULT_PRIMARY_COLUMN_WIDTH);
		(1.max(raw_min.min(raw_max)), 1.max(raw_min.max(raw_max)))
	}

	fn get_primary_column_width(&self) -> usize {
		let (min, max) = self.get_primary_column_bounds();
		let widest = self
			.filtered_items
			.iter()
			.map(|item| visible_width(Self::get_display_value(item)) + PRIMARY_COLUMN_GAP)
			.max()
			.unwrap_or(0);
		widest.clamp(min, max)
	}

	fn truncate_primary(&self, item: &SelectItem, is_selected: bool, max_width: usize, column_width: usize) -> String {
		let display_value = Self::get_display_value(item).to_string();
		let truncated_value = match &self.layout.truncate_primary {
			Some(truncate) => truncate(&SelectListTruncatePrimaryContext {
				text: &display_value,
				max_width,
				column_width,
				item,
				is_selected,
			}),
			None => truncate_to_width(&display_value, max_width, "", false),
		};
		truncate_to_width(&truncated_value, max_width, "", false)
	}

	fn render_item(
		&self,
		item: &SelectItem,
		is_selected: bool,
		width: usize,
		description_single_line: Option<&str>,
		primary_column_width: usize,
	) -> String {
		let prefix = if is_selected { "→ " } else { "  " };
		let prefix_width = visible_width(prefix);

		if let Some(description) = description_single_line
			&& width > 40
		{
			let effective_primary_column_width =
				1.max(primary_column_width.min(width.saturating_sub(prefix_width + 4)));
			let max_primary_width = 1.max(effective_primary_column_width.saturating_sub(PRIMARY_COLUMN_GAP));
			let truncated_value =
				self.truncate_primary(item, is_selected, max_primary_width, effective_primary_column_width);
			let truncated_value_width = visible_width(&truncated_value);
			let spacing = " ".repeat(1.max(effective_primary_column_width.saturating_sub(truncated_value_width)));
			let description_start = prefix_width + truncated_value_width + spacing.len();
			let remaining_width = width.saturating_sub(description_start + 2);

			if remaining_width > MIN_DESCRIPTION_WIDTH {
				let truncated_desc = truncate_to_width(description, remaining_width, "", false);
				if is_selected {
					return (self.theme.selected_text)(&format!(
						"{}{}{}{}",
						prefix, truncated_value, spacing, truncated_desc
					));
				}
				let desc_text = (self.theme.description)(&format!("{}{}", spacing, truncated_desc));
				return format!("{}{}{}", prefix, truncated_value, desc_text);
			}
		}

		let max_width = width.saturating_sub(prefix_width + 2);
		let truncated_value = self.truncate_primary(item, is_selected, max_width, max_width);
		if is_selected {
			return (self.theme.selected_text)(&format!("{}{}", prefix, truncated_value));
		}
		format!("{}{}", prefix, truncated_value)
	}

	fn notify_selection_change(&mut self) {
		let Some(item) = self.filtered_items.get(self.selected_index).cloned() else {
			return;
		};
		if let Some(callback) = &mut self.on_selection_change {
			callback(&item);
		}
	}

	fn select(&mut self) {
		let Some(item) = self.filtered_items.get(self.selected_index).cloned() else {
			return;
		};
		if let Some(callback) = &mut self.on_select {
			callback(&item);
		}
	}
}

impl Component for SelectList {
	fn render(&mut self, width: usize) -> Vec<String> {
		let mut lines = Vec::new();
		if self.filtered_items.is_empty() {
			lines.push((self.theme.no_match)("  No matching commands"));
			return lines;
		}

		let primary_column_width = self.get_primary_column_width();
		let (start_index, end_index) = self.get_visible_range();
		for index in start_index..end_index {
			let Some(item) = self.filtered_items.get(index) else {
				continue;
			};
			let is_selected = index == self.selected_index;
			let description_single_line = item.description.as_deref().map(normalize_to_single_line);
			lines.push(self.render_item(
				item,
				is_selected,
				width,
				description_single_line.as_deref(),
				primary_column_width,
			));
		}

		if start_index > 0 || end_index < self.filtered_items.len() {
			let scroll_text = format!("  ({}/{})", self.selected_index + 1, self.filtered_items.len());
			lines.push((self.theme.scroll_info)(&truncate_to_width(
				&scroll_text,
				width.saturating_sub(2),
				"",
				false,
			)));
		}

		lines
	}

	fn handle_mouse(&mut self, event: &TuiMouseEvent) -> Option<TuiMouseEventResult> {
		if self.filtered_items.is_empty() {
			return None;
		}
		if event.event_type == TuiMouseEventType::Wheel
			&& let Some(wheel_delta) = event.wheel_delta
		{
			let delta: isize = if wheel_delta < 0 { -1 } else { 1 };
			let previous_index = self.selected_index;
			let next = (self.selected_index as isize + delta).clamp(0, self.filtered_items.len() as isize - 1);
			self.selected_index = next as usize;
			if self.selected_index != previous_index {
				self.notify_selection_change();
			}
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
		let (start_index, end_index) = self.get_visible_range();
		if event.y < 0 {
			return None;
		}
		let item_index = start_index + event.y as usize;
		if item_index < start_index || item_index >= end_index {
			return None;
		}

		if event.event_type == TuiMouseEventType::Press {
			self.mouse_pressed_index = Some(item_index);
			if self.selected_index != item_index {
				self.selected_index = item_index;
				self.notify_selection_change();
			}
			return Some(TuiMouseEventResult {
				handled: true,
				focus: true,
				..Default::default()
			});
		}
		let clicked_index = self.mouse_pressed_index.unwrap_or(item_index);
		self.mouse_pressed_index = None;
		let changed = self.selected_index != clicked_index;
		self.selected_index = clicked_index.min(self.filtered_items.len().saturating_sub(1));
		if changed {
			self.notify_selection_change();
		}
		self.select();
		Some(TuiMouseEventResult::handled())
	}

	fn handle_input(&mut self, data: &str) {
		let keybindings = keybindings::get_keybindings();
		let page_index = keybindings::get_select_page_index(
			&keybindings,
			data,
			self.selected_index as i64,
			self.filtered_items.len() as i64,
			self.max_visible as i64,
		);
		if keybindings.matches(data, "tui.select.up") {
			self.selected_index = if self.selected_index == 0 {
				self.filtered_items.len().saturating_sub(1)
			} else {
				self.selected_index - 1
			};
			self.notify_selection_change();
		} else if keybindings.matches(data, "tui.select.down") {
			self.selected_index = if self.selected_index + 1 >= self.filtered_items.len() {
				0
			} else {
				self.selected_index + 1
			};
			self.notify_selection_change();
		} else if let Some(page_index) = page_index {
			if self.filtered_items.is_empty() || page_index < 0 || page_index as usize == self.selected_index {
				return;
			}
			self.selected_index = page_index as usize;
			self.notify_selection_change();
		} else if keybindings.matches(data, "tui.select.confirm") {
			self.select();
		} else if keybindings.matches(data, "tui.select.cancel")
			&& let Some(callback) = &mut self.on_cancel
		{
			callback();
		}
	}

	fn captures_viewport_input(&self) -> bool {
		true
	}
}

#[cfg(test)]
mod tests {
	use super::*;

	fn item(value: &str, label: &str, description: Option<&str>) -> SelectItem {
		SelectItem {
			value: value.to_string(),
			label: label.to_string(),
			description: description.map(str::to_string),
		}
	}

	fn visible_index_of(line: &str, text: &str) -> usize {
		let index = line.find(text).expect("substring present");
		visible_width(&line[..index])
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
			let items: Vec<SelectItem> = (0..12)
				.map(|index| item(&format!("item-{index}"), &format!("Item {index}"), None))
				.collect();
			let mut list = SelectList::new(items, 5, SelectListTheme::plain(), SelectListLayoutOptions::default());
			let changes = std::rc::Rc::new(std::cell::RefCell::new(Vec::new()));
			let captured = changes.clone();
			list.on_selection_change = Some(Box::new(move |item| captured.borrow_mut().push(item.value.clone())));
			let selected = std::rc::Rc::new(std::cell::RefCell::new(None::<String>));
			let captured_selected = selected.clone();
			list.on_select = Some(Box::new(move |item| {
				*captured_selected.borrow_mut() = Some(item.value.clone());
			}));
			list.set_selected_index(5);
			list.handle_mouse(&mouse(TuiMouseEventType::Wheel, 1, row as i32, Some(1)));
			assert_eq!(list.get_selected_item().map(|item| item.value.as_str()), Some("item-6"));
			assert_eq!(*changes.borrow(), vec!["item-6".to_string()]);
			let before = list.render(80);
			assert!(before[row].trim_end().ends_with(&format!("Item {}", 4 + row)));

			for y in [0i32, 1, 2, 3, 4, row as i32] {
				assert!(list.handle_mouse(&mouse(TuiMouseEventType::Move, 1, y, None)).is_none());
				assert_eq!(list.render(80), before);
			}
			assert_eq!(list.get_selected_item().map(|item| item.value.as_str()), Some("item-6"));
			assert_eq!(*changes.borrow(), vec!["item-6".to_string()]);
			assert!(selected.borrow().is_none());

			list.handle_mouse(&mouse(TuiMouseEventType::Press, 1, row as i32, None));
			list.render(80);
			list.handle_mouse(&mouse(TuiMouseEventType::Click, 1, row as i32, None));
			assert_eq!(*selected.borrow(), Some(format!("item-{}", 4 + row)));
			assert_eq!(
				*changes.borrow(),
				vec!["item-6".to_string(), format!("item-{}", 4 + row)]
			);
		}
	}

	#[test]
	fn normalizes_multiline_descriptions() {
		let list = SelectList::new(
			vec![item("test", "test", Some("Line one\nLine two\nLine three"))],
			5,
			SelectListTheme::plain(),
			SelectListLayoutOptions::default(),
		);
		let mut list = list;
		let rendered = list.render(100);
		assert!(!rendered.is_empty());
		assert!(!rendered[0].contains('\n'));
		assert!(rendered[0].contains("Line one Line two Line three"));
	}

	#[test]
	fn keeps_descriptions_aligned_with_truncation() {
		let mut list = SelectList::new(
			vec![
				item("short", "short", Some("short description")),
				item(
					"very-long-command-name-that-needs-truncation",
					"very-long-command-name-that-needs-truncation",
					Some("long description"),
				),
			],
			5,
			SelectListTheme::plain(),
			SelectListLayoutOptions::default(),
		);
		let rendered = list.render(80);
		assert_eq!(
			visible_index_of(&rendered[0], "short description"),
			visible_index_of(&rendered[1], "long description")
		);
	}

	#[test]
	fn uses_configured_primary_column_bounds() {
		let mut list = SelectList::new(
			vec![item("a", "a", Some("first")), item("bb", "bb", Some("second"))],
			5,
			SelectListTheme::plain(),
			SelectListLayoutOptions {
				min_primary_column_width: Some(12),
				max_primary_column_width: Some(20),
				truncate_primary: None,
			},
		);
		let rendered = list.render(80);
		assert_eq!(visible_index_of(&rendered[0], "first"), 14);
		assert_eq!(visible_index_of(&rendered[1], "second"), 14);

		let mut list = SelectList::new(
			vec![
				item(
					"very-long-command-name-that-needs-truncation",
					"very-long-command-name-that-needs-truncation",
					Some("first"),
				),
				item("short", "short", Some("second")),
			],
			5,
			SelectListTheme::plain(),
			SelectListLayoutOptions {
				min_primary_column_width: Some(12),
				max_primary_column_width: Some(20),
				truncate_primary: None,
			},
		);
		let rendered = list.render(80);
		assert_eq!(visible_index_of(&rendered[0], "first"), 22);
		assert_eq!(visible_index_of(&rendered[1], "second"), 22);
	}

	#[test]
	fn allows_overriding_primary_truncation() {
		let mut list = SelectList::new(
			vec![
				item(
					"very-long-command-name-that-needs-truncation",
					"very-long-command-name-that-needs-truncation",
					Some("first"),
				),
				item("short", "short", Some("second")),
			],
			5,
			SelectListTheme::plain(),
			SelectListLayoutOptions {
				min_primary_column_width: Some(12),
				max_primary_column_width: Some(12),
				truncate_primary: Some(Box::new(|context| {
					if context.text.chars().count() <= context.max_width {
						return context.text.to_string();
					}
					let keep = context.max_width.saturating_sub(1);
					format!("{}…", context.text.chars().take(keep).collect::<String>())
				})),
			},
		);
		let rendered = list.render(80);
		assert!(rendered[0].contains('…'));
		assert_eq!(
			visible_index_of(&rendered[0], "first"),
			visible_index_of(&rendered[1], "second")
		);
	}

	#[test]
	fn moves_by_one_visible_page_with_selection_page_keys() {
		use std::cell::RefCell;

		let items: Vec<SelectItem> = (0..12)
			.map(|index| SelectItem::new(format!("item-{}", index), format!("Item {}", index)))
			.collect();
		let mut list = SelectList::new(items, 5, SelectListTheme::plain(), SelectListLayoutOptions::default());
		let selections = Rc::new(RefCell::new(Vec::new()));
		let captured = Rc::clone(&selections);
		list.on_selection_change = Some(Box::new(move |item| captured.borrow_mut().push(item.value.clone())));

		for key in ["\x1b[6~", "\x1b[6~", "\x1b[6~", "\x1b[6~", "\x1b[5~"] {
			list.handle_input(key);
		}
		assert_eq!(*selections.borrow(), vec!["item-5", "item-10", "item-11", "item-6"]);

		list.set_filter("no match");
		list.handle_input("\x1b[6~");
		assert_eq!(*selections.borrow(), vec!["item-5", "item-10", "item-11", "item-6"]);
	}
}
