//! Port of `packages/coding-agent/src/modes/interactive/components/thinking-selector.ts`.

use std::cell::RefCell;
use std::rc::Rc;

use rusty_ai::model_schema::ModelThinkingLevel;
use rusty_tui::components::input::Input;
use rusty_tui::components::select_list::{SelectItem, SelectList, SelectListLayoutOptions};
use rusty_tui::components::text::Text;
use rusty_tui::fuzzy::fuzzy_filter;
use rusty_tui::tui::{Component, TuiMouseEvent, TuiMouseEventResult};

use super::dynamic_border::DynamicBorder;
use super::keybinding_hints::{get_keybindings, key_display_text};
use crate::modes::interactive::theme::theme::{get_select_list_theme, theme};

const THINKING_MIN_PRIMARY_WIDTH: usize = 12;
const THINKING_MAX_PRIMARY_WIDTH: usize = 32;

fn thinking_level_name(level: ModelThinkingLevel) -> &'static str {
	match level {
		ModelThinkingLevel::Off => "off",
		ModelThinkingLevel::Minimal => "minimal",
		ModelThinkingLevel::Low => "low",
		ModelThinkingLevel::Medium => "medium",
		ModelThinkingLevel::High => "high",
		ModelThinkingLevel::Xhigh => "xhigh",
		ModelThinkingLevel::Max => "max",
	}
}

fn parse_thinking_level(value: &str) -> Option<ModelThinkingLevel> {
	match value {
		"off" => Some(ModelThinkingLevel::Off),
		"minimal" => Some(ModelThinkingLevel::Minimal),
		"low" => Some(ModelThinkingLevel::Low),
		"medium" => Some(ModelThinkingLevel::Medium),
		"high" => Some(ModelThinkingLevel::High),
		"xhigh" => Some(ModelThinkingLevel::Xhigh),
		"max" => Some(ModelThinkingLevel::Max),
		_ => None,
	}
}

fn thinking_level_description(level: ModelThinkingLevel) -> &'static str {
	match level {
		ModelThinkingLevel::Off => "No reasoning",
		ModelThinkingLevel::Minimal => "Very brief reasoning",
		ModelThinkingLevel::Low => "Light reasoning",
		ModelThinkingLevel::Medium => "Moderate reasoning",
		ModelThinkingLevel::High => "Deep reasoning",
		ModelThinkingLevel::Xhigh => "Extra-high reasoning",
		ModelThinkingLevel::Max => "Maximum reasoning",
	}
}

type SelectCallback = Rc<RefCell<Box<dyn FnMut(ModelThinkingLevel)>>>;
type CancelCallback = Rc<RefCell<Box<dyn FnMut()>>>;
type DefaultCallback = Rc<RefCell<Box<dyn FnMut(ModelThinkingLevel)>>>;

/// Component that renders a thinking level selector with borders.
pub struct ThinkingSelectorComponent {
	top_border: DynamicBorder,
	bottom_border: DynamicBorder,
	search_input: Input,
	select_list: SelectList,
	all_items: Vec<SelectItem>,
	on_select: SelectCallback,
	on_cancel: CancelCallback,
	on_select_as_default: Option<DefaultCallback>,
	focused: bool,
}

impl ThinkingSelectorComponent {
	pub fn new(
		current_level: ModelThinkingLevel,
		available_levels: Vec<ModelThinkingLevel>,
		on_select: Box<dyn FnMut(ModelThinkingLevel)>,
		on_cancel: Box<dyn FnMut()>,
		on_select_as_default: Option<Box<dyn FnMut(ModelThinkingLevel)>>,
		default_thinking_level: Option<ModelThinkingLevel>,
	) -> Self {
		let all_items: Vec<SelectItem> = available_levels
			.into_iter()
			.map(|level| {
				let name = thinking_level_name(level);
				let label = format!("{}{name}", if level == current_level { "✓ " } else { "  " });
				let description = if Some(level) == default_thinking_level {
					format!("{} · default", thinking_level_description(level))
				} else {
					thinking_level_description(level).to_owned()
				};
				SelectItem {
					value: name.to_owned(),
					label,
					description: Some(description),
				}
			})
			.collect();
		let on_select: SelectCallback = Rc::new(RefCell::new(on_select));
		let on_cancel: CancelCallback = Rc::new(RefCell::new(on_cancel));
		let on_select_as_default = on_select_as_default.map(|callback| Rc::new(RefCell::new(callback)));
		let select_list = Self::build_select_list(&all_items, Some(current_level), &on_select, &on_cancel);
		let search_input = Input::default();
		Self {
			top_border: DynamicBorder::default(),
			bottom_border: DynamicBorder::default(),
			search_input,
			select_list,
			all_items,
			on_select,
			on_cancel,
			on_select_as_default,
			focused: false,
		}
	}

	fn build_select_list(
		items: &[SelectItem],
		preselect: Option<ModelThinkingLevel>,
		on_select: &SelectCallback,
		on_cancel: &CancelCallback,
	) -> SelectList {
		let mut list = SelectList::new(
			items.to_vec(),
			items.len().max(1),
			get_select_list_theme(),
			SelectListLayoutOptions {
				min_primary_column_width: Some(THINKING_MIN_PRIMARY_WIDTH),
				max_primary_column_width: Some(THINKING_MAX_PRIMARY_WIDTH),
				truncate_primary: None,
			},
		);
		if let Some(level) = preselect {
			let level_name = thinking_level_name(level);
			if let Some(index) = items.iter().position(|item| item.value == level_name) {
				list.set_selected_index(index);
			}
		}
		let on_select = Rc::clone(on_select);
		list.on_select = Some(Box::new(move |item: &SelectItem| {
			if let Some(level) = parse_thinking_level(&item.value) {
				(on_select.borrow_mut())(level);
			}
		}));
		let on_cancel = Rc::clone(on_cancel);
		list.on_cancel = Some(Box::new(move || (on_cancel.borrow_mut())()));
		list
	}

	fn apply_filter(&mut self, query: &str) {
		let filtered = if query.is_empty() {
			self.all_items.clone()
		} else {
			fuzzy_filter(
				&self.all_items,
				query,
				|item: &SelectItem| format!("{} {}", item.value, item.description.clone().unwrap_or_default()),
				None::<fn(&SelectItem) -> f64>,
			)
		};
		let selected = self
			.select_list
			.get_selected_item()
			.and_then(|item| parse_thinking_level(&item.value));
		self.select_list = Self::build_select_list(&filtered, selected, &self.on_select, &self.on_cancel);
	}

	pub fn focused(&self) -> bool {
		self.focused
	}

	pub fn set_focused(&mut self, value: bool) {
		self.focused = value;
		self.search_input.focused = value;
	}

	pub fn get_select_list(&self) -> &SelectList {
		&self.select_list
	}

	pub fn get_select_list_mut(&mut self) -> &mut SelectList {
		&mut self.select_list
	}
}

impl Component for ThinkingSelectorComponent {
	fn render(&mut self, width: usize) -> Vec<String> {
		// Reference child order: top border, spacer, title, spacer, help, spacer, search input, spacer,
		// select list, spacer, hint, bottom border. Reuse the stored border components for parity.
		let mut lines = self.top_border.render(width);
		lines.push(String::new());
		lines.extend(Text::with_padding("Thinking Level", 0, 0).render(width));
		lines.push(String::new());
		lines.extend(
			Text::with_padding(
				format!(
					"{} cycles thinking levels in-session",
					key_display_text("app.thinking.cycle")
				),
				0,
				0,
			)
			.render(width),
		);
		lines.push(String::new());
		lines.extend(self.search_input.render(width));
		lines.push(String::new());
		lines.extend(self.select_list.render(width));
		lines.push(String::new());
		let hint = theme().fg(
			"dim",
			&format!(
				"  {} to select · {} to set as default · {} to cancel",
				key_display_text("tui.select.confirm"),
				key_display_text("app.thinking.save"),
				key_display_text("tui.select.cancel")
			),
		);
		lines.extend(Text::with_padding(hint, 0, 0).render(width));
		lines.extend(self.bottom_border.render(width));
		lines
	}

	fn invalidate(&mut self) {
		self.top_border.invalidate();
		self.search_input.invalidate();
		self.select_list.invalidate();
		self.bottom_border.invalidate();
	}

	fn handle_input(&mut self, data: &str) {
		let keybindings = get_keybindings();
		if keybindings.matches(data, "app.thinking.save")
			&& let Some(callback) = &self.on_select_as_default
			&& let Some(item) = self.select_list.get_selected_item()
			&& let Some(level) = parse_thinking_level(&item.value)
		{
			(callback.borrow_mut())(level);
			return;
		}
		let is_nav = keybindings.matches(data, "tui.select.up")
			|| keybindings.matches(data, "tui.select.down")
			|| keybindings.matches(data, "tui.select.confirm")
			|| keybindings.matches(data, "tui.select.cancel");
		if is_nav {
			self.select_list.handle_input(data);
			return;
		}
		let previous_query = self.search_input.get_value().to_owned();
		self.search_input.handle_input(data);
		let query = self.search_input.get_value().to_owned();
		if query != previous_query {
			self.apply_filter(&query);
		}
	}

	fn handle_mouse(&mut self, event: &TuiMouseEvent) -> Option<TuiMouseEventResult> {
		self.select_list.handle_mouse(event)
	}
}

#[cfg(test)]
mod tests {
	use super::*;
	use crate::modes::interactive::theme::theme::init_theme;
	use crate::utils::ansi::strip_ansi;
	use rusty_ai::model_schema::ModelThinkingLevel;

	#[test]
	fn renders_levels_and_marks_default() {
		init_theme(Some("dark"), false);
		let mut selector = ThinkingSelectorComponent::new(
			ModelThinkingLevel::Off,
			vec![ModelThinkingLevel::Off, ModelThinkingLevel::High],
			Box::new(|_| {}),
			Box::new(|| {}),
			None,
			Some(ModelThinkingLevel::Off),
		);
		let rendered = selector
			.render(100)
			.into_iter()
			.map(|line| strip_ansi(&line))
			.collect::<Vec<_>>()
			.join("\n");
		assert!(rendered.contains("Thinking Level"));
		assert!(rendered.contains("No reasoning · default"));
		assert_eq!(
			selector
				.get_select_list()
				.get_selected_item()
				.map(|item| item.value.as_str()),
			Some("off")
		);
	}
}
