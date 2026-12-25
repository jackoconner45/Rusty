//! Port of `packages/coding-agent/src/modes/interactive/components/settings-submenu.ts`.
#![allow(clippy::type_complexity)]

use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;

use rusty_tui::components::input::Input;
use rusty_tui::components::select_list::{SelectItem, SelectList, SelectListLayoutOptions};
use rusty_tui::components::text::Text;
use rusty_tui::fuzzy::fuzzy_filter;
use rusty_tui::tui::{Component, Container, TuiMouseEvent, TuiMouseEventResult};

use super::keybinding_hints::{get_keybindings, key_text};
use crate::modes::interactive::theme::theme::{get_select_list_theme, theme};

const SUBMENU_MIN_PRIMARY_WIDTH: usize = 12;
const SUBMENU_MAX_PRIMARY_WIDTH: usize = 32;

type SelectCallback = Rc<RefCell<Box<dyn FnMut(String)>>>;
type CancelCallback = Rc<RefCell<Box<dyn FnMut()>>>;

#[derive(Default)]
pub struct SelectSubmenuOptions {
	pub searchable: bool,
	pub layout: Option<SelectListLayoutOptions>,
}

struct SimpleLayout {
	min_primary: Option<usize>,
	max_primary: Option<usize>,
}

impl SimpleLayout {
	fn from_options(layout: Option<SelectListLayoutOptions>, default: SimpleLayout) -> Self {
		match layout {
			Some(layout) => Self {
				min_primary: layout.min_primary_column_width.or(default.min_primary),
				max_primary: layout.max_primary_column_width.or(default.max_primary),
			},
			None => default,
		}
	}

	fn to_options(&self) -> SelectListLayoutOptions {
		SelectListLayoutOptions {
			min_primary_column_width: self.min_primary,
			max_primary_column_width: self.max_primary,
			truncate_primary: None,
		}
	}
}

impl SimpleLayout {
	fn default_submenu() -> Self {
		Self {
			min_primary: Some(SUBMENU_MIN_PRIMARY_WIDTH),
			max_primary: Some(SUBMENU_MAX_PRIMARY_WIDTH),
		}
	}
}

/// Single-step submenu that shows a titled select list.
pub struct SelectSubmenu {
	title_text: Text,
	description_text: Option<Text>,
	search_input: Option<Input>,
	select_list: SelectList,
	hint_text: Text,
	all_options: Vec<SelectItem>,
	layout: SimpleLayout,
	on_select_cb: SelectCallback,
	on_cancel_cb: CancelCallback,
	on_selection_change_cb: Option<SelectCallback>,
}

impl SelectSubmenu {
	#[allow(clippy::too_many_arguments)]
	pub fn new(
		title: &str,
		description: &str,
		options: Vec<SelectItem>,
		current_value: &str,
		on_select: Box<dyn FnMut(String)>,
		on_cancel: Box<dyn FnMut()>,
		on_selection_change: Option<Box<dyn FnMut(String)>>,
		submenu_options: Option<SelectSubmenuOptions>,
	) -> Self {
		let submenu_options = submenu_options.unwrap_or_default();
		let layout = SimpleLayout::from_options(submenu_options.layout, SimpleLayout::default_submenu());
		let searchable = submenu_options.searchable;
		let on_select_cb: SelectCallback = Rc::new(RefCell::new(on_select));
		let on_cancel_cb: CancelCallback = Rc::new(RefCell::new(on_cancel));
		let on_selection_change_cb = on_selection_change.map(|callback| Rc::new(RefCell::new(callback)));
		let select_list = Self::build_select_list(
			&options,
			current_value,
			&layout,
			&on_select_cb,
			&on_cancel_cb,
			&on_selection_change_cb,
		);
		let theme = theme();
		let title_text = Text::with_padding(theme.bold(&theme.fg("accent", title)), 0, 0);
		let description_text = if description.is_empty() {
			None
		} else {
			Some(Text::with_padding(theme.fg("muted", description), 0, 0))
		};
		let search_input = searchable.then(Input::default);
		let keys_hint = format!(
			"{} to select · {} to go back",
			key_text("tui.select.confirm"),
			key_text("tui.select.cancel")
		);
		let hint = if searchable {
			format!("  Type to filter · {keys_hint}")
		} else {
			format!("  {keys_hint}")
		};
		let hint_text = Text::with_padding(theme.fg("dim", &hint), 0, 0);
		Self {
			title_text,
			description_text,
			search_input,
			select_list,
			hint_text,
			all_options: options,
			layout,
			on_select_cb,
			on_cancel_cb,
			on_selection_change_cb,
		}
	}

	fn build_select_list(
		options: &[SelectItem],
		preselect: &str,
		layout: &SimpleLayout,
		on_select: &SelectCallback,
		on_cancel: &CancelCallback,
		on_selection_change: &Option<SelectCallback>,
	) -> SelectList {
		let mut list = SelectList::new(
			options.to_vec(),
			options.len().min(10),
			get_select_list_theme(),
			layout.to_options(),
		);
		if let Some(index) = options.iter().position(|item| item.value == preselect) {
			list.set_selected_index(index);
		}
		let on_select = Rc::clone(on_select);
		list.on_select = Some(Box::new(move |item: &SelectItem| {
			(on_select.borrow_mut())(item.value.clone());
		}));
		let on_cancel = Rc::clone(on_cancel);
		list.on_cancel = Some(Box::new(move || (on_cancel.borrow_mut())()));
		if let Some(callback) = on_selection_change {
			let callback = Rc::clone(callback);
			list.on_selection_change = Some(Box::new(move |item: &SelectItem| {
				(callback.borrow_mut())(item.value.clone());
			}));
		}
		list
	}

	fn apply_filter(&mut self, query: &str) {
		let filtered = if query.is_empty() {
			self.all_options.clone()
		} else {
			fuzzy_filter(
				&self.all_options,
				query,
				|item: &SelectItem| format!("{} {}", item.label, item.description.clone().unwrap_or_default()),
				None::<fn(&SelectItem) -> f64>,
			)
		};
		self.select_list = Self::build_select_list(
			&filtered,
			"",
			&self.layout,
			&self.on_select_cb,
			&self.on_cancel_cb,
			&self.on_selection_change_cb,
		);
	}

	pub fn get_select_list(&self) -> &SelectList {
		&self.select_list
	}

	pub fn get_select_list_mut(&mut self) -> &mut SelectList {
		&mut self.select_list
	}
}

impl Component for SelectSubmenu {
	fn render(&mut self, width: usize) -> Vec<String> {
		let mut lines = self.title_text.render(width);
		if let Some(description) = &mut self.description_text {
			lines.push(String::new());
			lines.extend(description.render(width));
		}
		if let Some(search_input) = &mut self.search_input {
			lines.push(String::new());
			lines.extend(search_input.render(width));
		}
		lines.push(String::new());
		lines.extend(self.select_list.render(width));
		lines.push(String::new());
		lines.extend(self.hint_text.render(width));
		lines
	}

	fn invalidate(&mut self) {
		self.title_text.invalidate();
		if let Some(description) = &mut self.description_text {
			description.invalidate();
		}
		if let Some(search_input) = &mut self.search_input {
			search_input.invalidate();
		}
		self.select_list.invalidate();
		self.hint_text.invalidate();
	}

	fn handle_input(&mut self, data: &str) {
		if self.search_input.is_some() {
			let keybindings = get_keybindings();
			let is_nav = keybindings.matches(data, "tui.select.up")
				|| keybindings.matches(data, "tui.select.down")
				|| keybindings.matches(data, "tui.select.pageUp")
				|| keybindings.matches(data, "tui.select.pageDown")
				|| keybindings.matches(data, "tui.select.confirm")
				|| keybindings.matches(data, "tui.select.cancel");
			if is_nav {
				self.select_list.handle_input(data);
			} else if let Some(search_input) = &mut self.search_input {
				let previous_query = search_input.get_value().to_owned();
				search_input.handle_input(data);
				let query = search_input.get_value().to_owned();
				if query != previous_query {
					self.apply_filter(&query);
				}
			}
		} else {
			self.select_list.handle_input(data);
		}
	}

	fn handle_mouse(&mut self, event: &TuiMouseEvent) -> Option<TuiMouseEventResult> {
		self.select_list.handle_mouse(event)
	}
}

/// One step in a [`SteppedSubmenu`].
pub enum SteppedSubmenuText {
	Static(String),
	Dynamic(Box<dyn Fn(&HashMap<String, String>) -> String>),
}

impl SteppedSubmenuText {}

pub struct SteppedSubmenuStep {
	pub key: String,
	pub title: SteppedSubmenuText,
	pub description: SteppedSubmenuText,
	pub options: Box<dyn Fn(&HashMap<String, String>) -> Vec<SelectItem>>,
	pub preselect: Option<Box<dyn Fn(&HashMap<String, String>) -> Option<String>>>,
	pub searchable: bool,
	pub layout: Option<SelectListLayoutOptions>,
}

struct PreparedStep {
	key: String,
	title: Rc<dyn Fn(&HashMap<String, String>) -> String>,
	description: Rc<dyn Fn(&HashMap<String, String>) -> String>,
	options: Rc<dyn Fn(&HashMap<String, String>) -> Vec<SelectItem>>,
	preselect: Option<Rc<dyn Fn(&HashMap<String, String>) -> Option<String>>>,
	searchable: bool,
	layout: SimpleLayout,
}

#[derive(Default)]
pub struct SteppedSubmenuOptions {
	pub start_at_step: Option<usize>,
	pub initial_context: HashMap<String, String>,
	pub loop_steps: bool,
}

enum StepAction {
	Goto(usize),
}

/// Generic N-step submenu built on top of [`SelectSubmenu`].
pub struct SteppedSubmenu {
	steps: Vec<PreparedStep>,
	on_complete: Rc<RefCell<Box<dyn FnMut(HashMap<String, String>)>>>,
	on_cancel: Rc<RefCell<Box<dyn FnMut()>>>,
	context: Rc<RefCell<HashMap<String, String>>>,
	loop_steps: bool,
	action: Rc<RefCell<Option<StepAction>>>,
	active_component: Box<dyn Component>,
}

impl SteppedSubmenu {
	pub fn new(
		steps: Vec<SteppedSubmenuStep>,
		on_complete: Box<dyn FnMut(HashMap<String, String>)>,
		on_cancel: Box<dyn FnMut()>,
		opts: SteppedSubmenuOptions,
	) -> Self {
		let prepared: Vec<PreparedStep> = steps
			.into_iter()
			.map(|step| {
				let title = match step.title {
					SteppedSubmenuText::Static(text) => {
						let callback: Rc<dyn Fn(&HashMap<String, String>) -> String> = Rc::new(move |_| text.clone());
						callback
					}
					SteppedSubmenuText::Dynamic(callback) => Rc::from(callback),
				};
				let description = match step.description {
					SteppedSubmenuText::Static(text) => {
						let callback: Rc<dyn Fn(&HashMap<String, String>) -> String> = Rc::new(move |_| text.clone());
						callback
					}
					SteppedSubmenuText::Dynamic(callback) => Rc::from(callback),
				};
				let layout = SimpleLayout::from_options(step.layout, SimpleLayout::default_submenu());
				PreparedStep {
					key: step.key,
					title,
					description,
					options: Rc::from(step.options),
					preselect: step.preselect.map(Rc::from),
					searchable: step.searchable,
					layout,
				}
			})
			.collect();
		let start_at_step = opts.start_at_step.unwrap_or(0);
		let context = Rc::new(RefCell::new(opts.initial_context));
		let mut submenu = Self {
			steps: prepared,
			on_complete: Rc::new(RefCell::new(on_complete)),
			on_cancel: Rc::new(RefCell::new(on_cancel)),
			context,
			loop_steps: opts.loop_steps,
			action: Rc::new(RefCell::new(None)),
			active_component: Box::new(Container::new()),
		};
		let active = submenu.build_step(start_at_step);
		submenu.active_component = active;
		submenu
	}

	fn build_step(&self, step_index: usize) -> Box<dyn Component> {
		let step = &self.steps[step_index];
		let total = self.steps.len();
		let step_label = if total > 1 {
			format!("Step {}/{} · ", step_index + 1, total)
		} else {
			String::new()
		};
		let context_ref = self.context.borrow();
		let title = (step.title)(&context_ref);
		let description = (step.description)(&context_ref);
		let items = (step.options)(&context_ref);
		let preselect = step
			.preselect
			.as_ref()
			.and_then(|callback| callback(&context_ref))
			.unwrap_or_default();
		drop(context_ref);

		let context = Rc::clone(&self.context);
		let action = Rc::clone(&self.action);
		let on_complete = Rc::clone(&self.on_complete);
		let on_cancel = Rc::clone(&self.on_cancel);
		let key = step.key.clone();
		let loop_steps = self.loop_steps;
		let select_key = key.clone();
		let select_action = Rc::clone(&action);
		let select_complete = Rc::clone(&on_complete);
		let select_cancel = Rc::clone(&on_cancel);
		let select_context = Rc::clone(&context);
		let on_select = Box::new(move |value: String| {
			select_context.borrow_mut().insert(select_key.clone(), value);
			if step_index < total - 1 {
				*select_action.borrow_mut() = Some(StepAction::Goto(step_index + 1));
			} else {
				let snapshot = select_context.borrow().clone();
				(select_complete.borrow_mut())(snapshot);
				if loop_steps {
					select_context.borrow_mut().clear();
					*select_action.borrow_mut() = Some(StepAction::Goto(0));
				} else {
					(select_cancel.borrow_mut())();
				}
			}
		});
		let cancel_context = Rc::clone(&context);
		let cancel_action = Rc::clone(&action);
		let cancel_cancel = Rc::clone(&on_cancel);
		let cancel_key = key;
		let on_cancel_step = Box::new(move || {
			if step_index > 0 {
				cancel_context.borrow_mut().remove(&cancel_key);
				*cancel_action.borrow_mut() = Some(StepAction::Goto(step_index - 1));
			} else {
				(cancel_cancel.borrow_mut())();
			}
		});
		let mut submenu_options = None;
		if step.searchable || step.layout.min_primary.is_some() || step.layout.max_primary.is_some() {
			submenu_options = Some(SelectSubmenuOptions {
				searchable: step.searchable,
				layout: Some(step.layout.to_options()),
			});
		}
		Box::new(SelectSubmenu::new(
			&title,
			&format!("{step_label}{description}"),
			items,
			&preselect,
			on_select,
			on_cancel_step,
			None,
			submenu_options,
		))
	}
}

impl Component for SteppedSubmenu {
	fn render(&mut self, width: usize) -> Vec<String> {
		self.active_component.render(width)
	}

	fn invalidate(&mut self) {
		self.active_component.invalidate();
	}

	fn handle_input(&mut self, data: &str) {
		self.active_component.handle_input(data);
		let action = self.action.borrow_mut().take();
		if let Some(StepAction::Goto(index)) = action {
			self.active_component = self.build_step(index);
		}
	}

	fn handle_mouse(&mut self, event: &TuiMouseEvent) -> Option<TuiMouseEventResult> {
		self.active_component.handle_mouse(event)
	}
}

#[cfg(test)]
mod tests {
	use super::*;
	use crate::modes::interactive::theme::theme::init_theme;

	#[test]
	fn searchable_submenu_filters_and_selects() {
		init_theme(Some("dark"), false);
		let selected = Rc::new(RefCell::new(Vec::new()));
		let selected_cb = Rc::clone(&selected);
		let mut submenu = SelectSubmenu::new(
			"Pick",
			"Description",
			vec![SelectItem::new("alpha", "Alpha"), SelectItem::new("beta", "Beta")],
			"alpha",
			Box::new(move |value| selected_cb.borrow_mut().push(value)),
			Box::new(|| {}),
			None,
			Some(SelectSubmenuOptions {
				searchable: true,
				layout: None,
			}),
		);
		submenu.handle_input("b");
		submenu.handle_input("e");
		assert_eq!(
			submenu
				.get_select_list()
				.get_selected_item()
				.map(|item| item.value.as_str()),
			Some("beta")
		);
		submenu.handle_input("\r");
		assert_eq!(&*selected.borrow(), &["beta".to_string()]);
	}
}
