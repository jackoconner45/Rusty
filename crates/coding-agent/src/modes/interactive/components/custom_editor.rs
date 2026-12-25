//! Port of `packages/coding-agent/src/modes/interactive/components/custom-editor.ts`.

use std::cell::RefCell;
pub type ExtensionShortcutHandler = Box<dyn FnMut(&str) -> bool>;

use std::collections::HashMap;
use std::rc::Rc;

use rusty_tui::autocomplete::AutocompleteProvider;
use rusty_tui::components::editor::{
	Editor, EditorTheme as TuiEditorTheme, StyleFn, TopBorderContext, TopBorderRenderer,
};
use rusty_tui::tui::{Component, TuiMouseEvent, TuiMouseEventResult};
use rusty_tui::utils::visible_width;

use super::status_indicator::StatusIndicator;
use crate::core::keybindings::KeybindingsManager;
use crate::modes::interactive::theme::theme::get_editor_theme;

#[derive(Default)]
pub struct CustomEditorOptions {
	pub padding_x: Option<usize>,
	pub autocomplete_max_visible: Option<usize>,
	pub embed_working_status: bool,
}

pub struct CustomEditor {
	editor: Editor,
	keybindings: KeybindingsManager,
	working_status_indicator: Rc<RefCell<Option<StatusIndicator>>>,
	pub embed_working_status: bool,
	pub action_handlers: HashMap<String, Box<dyn FnMut()>>,
	pub on_escape: Option<Box<dyn FnMut()>>,
	pub on_ctrl_d: Option<Box<dyn FnMut()>>,
	pub on_paste_image: Option<Box<dyn FnMut()>>,
	pub on_extension_shortcut: Option<ExtensionShortcutHandler>,
	focused: bool,
}

fn render_status_top_border(
	embed: bool,
	indicator: &Rc<RefCell<Option<StatusIndicator>>>,
	ctx: &TopBorderContext,
) -> String {
	if !embed || ctx.width == 0 {
		return ctx.default_border.clone();
	}
	let mut guard = indicator.borrow_mut();
	let Some(indicator) = guard.as_mut() else {
		return ctx.default_border.clone();
	};
	let width = ctx.width;
	let hidden_line_count = ctx.hidden_line_count;
	let mut status = indicator.render_in_border(width.saturating_sub(5).max(1));
	let mut status_width = visible_width(&status);
	if status_width == 0 {
		drop(guard);
		return ctx.default_border.clone();
	}
	let border_color = &ctx.border_color;
	let overflow_label = if hidden_line_count > 0 {
		Some(format!(" ↑ {hidden_line_count} more "))
	} else {
		None
	};
	let overflow_label_width = overflow_label.as_ref().map(|label| visible_width(label)).unwrap_or(0);
	let overflow_start = (width as i64 - overflow_label_width as i64).div_euclid(2).max(0) as usize;
	let left_block_width = 3 + status_width + 1;
	let can_fit_overflow = || {
		overflow_label.is_some()
			&& overflow_label_width + 2 <= width
			&& overflow_start as i64 - left_block_width as i64 >= 1
	};
	if overflow_label.is_some() && !can_fit_overflow() {
		status = indicator.render_spinner_in_border(width);
		status_width = visible_width(&status);
	}
	if can_fit_overflow() {
		let label = overflow_label.unwrap_or_default();
		let dash_before = overflow_start.saturating_sub(left_block_width);
		let dash_after = width.saturating_sub(overflow_start + overflow_label_width);
		return format!(
			"{}{}{}",
			border_color("── "),
			status,
			border_color(&format!(
				" {}{}{}",
				"─".repeat(dash_before),
				label,
				"─".repeat(dash_after)
			))
		);
	}
	if width >= status_width + 5 {
		return format!(
			"{}{}{}",
			border_color("── "),
			status,
			border_color(&format!(" {}", "─".repeat(width - status_width - 4)))
		);
	}
	status = indicator.render_spinner_in_border(width);
	status_width = visible_width(&status);
	let prefix_width = 3.min(width.saturating_sub(status_width));
	format!(
		"{}{}{}",
		border_color(&"─".repeat(prefix_width)),
		status,
		border_color(&"─".repeat(width.saturating_sub(prefix_width + status_width)))
	)
}

impl CustomEditor {
	pub fn new(keybindings: KeybindingsManager, options: Option<CustomEditorOptions>) -> Self {
		let options = options.unwrap_or_default();
		let theme = get_editor_theme();
		let mut editor = Editor::with_theme(TuiEditorTheme {
			border_color: theme.border_color,
			select_list: theme.select_list,
		});
		if let Some(padding_x) = options.padding_x {
			editor.set_padding_x(padding_x);
		}
		if let Some(max_visible) = options.autocomplete_max_visible {
			editor.set_autocomplete_max_visible(max_visible);
		}
		let working_status_indicator = Rc::new(RefCell::new(None));
		if options.embed_working_status {
			let indicator = Rc::clone(&working_status_indicator);
			let embed = options.embed_working_status;
			let renderer: TopBorderRenderer =
				Rc::new(move |ctx: &TopBorderContext| render_status_top_border(embed, &indicator, ctx));
			editor.set_top_border_renderer(Some(renderer));
		}
		Self {
			editor,
			keybindings,
			working_status_indicator,
			embed_working_status: options.embed_working_status,
			action_handlers: HashMap::new(),
			on_escape: None,
			on_ctrl_d: None,
			on_paste_image: None,
			on_extension_shortcut: None,
			focused: false,
		}
	}

	pub fn editor(&self) -> &Editor {
		&self.editor
	}

	pub fn editor_mut(&mut self) -> &mut Editor {
		&mut self.editor
	}

	pub fn set_working_status_indicator(&mut self, indicator: Option<StatusIndicator>) {
		*self.working_status_indicator.borrow_mut() = indicator;
	}

	pub fn has_working_status_indicator(&self) -> bool {
		self.working_status_indicator.borrow().is_some()
	}

	pub fn take_working_status_indicator(&mut self) -> Option<StatusIndicator> {
		self.working_status_indicator.borrow_mut().take()
	}

	pub fn on_action(&mut self, action: &str, handler: Box<dyn FnMut()>) {
		self.action_handlers.insert(action.to_string(), handler);
	}

	pub fn set_on_submit(&mut self, callback: Box<dyn FnMut(&str)>) {
		self.editor.set_on_submit(callback);
	}

	pub fn set_on_change(&mut self, callback: Box<dyn FnMut(&str)>) {
		self.editor.set_on_change(callback);
	}

	pub fn get_text(&self) -> String {
		self.editor.get_text()
	}

	pub fn get_expanded_text(&self) -> String {
		self.editor.get_expanded_text()
	}

	pub fn set_text(&mut self, text: &str) {
		self.editor.set_text(text);
	}

	pub fn insert_text_at_cursor(&mut self, text: &str) {
		self.editor.insert_text_at_cursor(text);
	}

	pub fn add_to_history(&mut self, text: &str) {
		self.editor.add_to_history(text);
	}

	pub fn get_cursor(&self) -> (usize, usize) {
		self.editor.get_cursor()
	}

	pub fn set_padding_x(&mut self, padding: usize) {
		self.editor.set_padding_x(padding);
	}

	pub fn get_padding_x(&self) -> usize {
		self.editor.get_padding_x()
	}

	pub fn set_autocomplete_max_visible(&mut self, max_visible: usize) {
		self.editor.set_autocomplete_max_visible(max_visible);
	}

	pub fn get_autocomplete_max_visible(&self) -> usize {
		self.editor.get_autocomplete_max_visible()
	}

	pub fn set_autocomplete_provider(&mut self, provider: Box<dyn AutocompleteProvider>) {
		self.editor.set_autocomplete_provider(provider);
	}

	pub fn set_border_color(&mut self, color: StyleFn) {
		self.editor.set_border_color(color);
	}

	pub fn is_showing_autocomplete(&self) -> bool {
		self.editor.is_showing_autocomplete()
	}

	pub fn advance_autocomplete_time(&mut self, ms: f64) {
		self.editor.advance_autocomplete_time(ms);
	}
}

impl Component for CustomEditor {
	fn render(&mut self, width: usize) -> Vec<String> {
		self.editor.render(width)
	}

	fn handle_input(&mut self, data: &str) {
		if let Some(handler) = &mut self.on_extension_shortcut
			&& handler(data)
		{
			return;
		}
		if self.editor.is_showing_autocomplete()
			&& (self.keybindings.matches(data, "tui.select.pageUp")
				|| self.keybindings.matches(data, "tui.select.pageDown"))
		{
			self.editor.handle_input(data);
			return;
		}
		if self.keybindings.matches(data, "app.clipboard.pasteImage")
			&& let Some(handler) = &mut self.on_paste_image
		{
			handler();
			return;
		}
		if self.keybindings.matches(data, "app.interrupt") {
			if !self.editor.is_showing_autocomplete() {
				if let Some(handler) = &mut self.on_escape {
					handler();
					return;
				}
				if let Some(handler) = self.action_handlers.get_mut("app.interrupt") {
					handler();
					return;
				}
			}
			self.editor.handle_input(data);
			return;
		}
		if self.keybindings.matches(data, "app.exit") && self.editor.get_text().is_empty() {
			if let Some(handler) = &mut self.on_ctrl_d {
				handler();
				return;
			}
			if let Some(handler) = self.action_handlers.get_mut("app.exit") {
				handler();
				return;
			}
		}
		if self.keybindings.matches(data, "tui.editor.historyPrevious")
			|| self.keybindings.matches(data, "tui.editor.historyNext")
		{
			self.editor.handle_input(data);
			return;
		}
		if self.keybindings.matches(data, "app.message.followUp")
			&& let Some(handler) = self.action_handlers.get_mut("app.message.followUp")
		{
			handler();
			return;
		}
		let actions: Vec<String> = self.action_handlers.keys().cloned().collect();
		for action in actions {
			if action != "app.interrupt"
				&& action != "app.exit"
				&& action != "app.message.followUp"
				&& self.keybindings.matches(data, &action)
				&& let Some(handler) = self.action_handlers.get_mut(&action)
			{
				handler();
				return;
			}
		}
		self.editor.handle_input(data);
	}

	fn invalidate(&mut self) {
		self.editor.invalidate();
	}

	fn handle_mouse(&mut self, event: &TuiMouseEvent) -> Option<TuiMouseEventResult> {
		self.editor.handle_mouse(event)
	}

	fn is_focusable(&self) -> bool {
		true
	}

	fn set_focused(&mut self, focused: bool) {
		self.focused = focused;
		self.editor.focused = focused;
	}

	fn focused(&self) -> bool {
		self.focused
	}

	fn captures_viewport_input(&self) -> bool {
		true
	}
}
