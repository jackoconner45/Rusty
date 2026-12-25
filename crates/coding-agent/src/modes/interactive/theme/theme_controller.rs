//! Port of `packages/coding-agent/src/modes/interactive/theme/theme-controller.ts`.

use std::cell::RefCell;
use std::future::Future;
use std::pin::Pin;
use std::rc::Rc;
use std::sync::Arc;

use rusty_tui::terminal_colors::{RgbColor, TerminalColors};

use super::theme::{
	SYSTEM_THEME_NAME, TerminalTheme, Theme, ThemeResult, get_terminal_theme, init_theme, mark_terminal_colors_pending,
	parse_auto_theme_setting, resolve_theme_setting, set_terminal_color_scheme, set_terminal_colors, set_theme,
	set_theme_instance,
};

pub type LocalBoxFuture<T> = Pin<Box<dyn Future<Output = T>>>;

/// How long the system theme stays grayscale before falling back to palette indices.
const TERMINAL_QUERY_TIMEOUT_MS: u64 = 100;

/// The subset of the interactive UI the theme controller drives.
pub trait ThemeUi {
	fn invalidate(&self);
	fn request_render(&self);
	fn set_terminal_color_scheme_notifications(&self, enabled: bool);
	fn add_terminal_color_scheme_listener(&self, listener: Box<dyn FnMut(TerminalTheme)>) -> u64;
	fn remove_terminal_color_scheme_listener(&self, id: u64);
	fn query_terminal_colors(
		&self,
		timeout_ms: u64,
		on_late_reply: Option<Box<dyn FnMut(TerminalColors)>>,
	) -> LocalBoxFuture<Result<TerminalColors, ()>>;
}

/// Query the terminal's colors and pass them to `apply` when the query completes or times out, and
/// again if the terminal answers after the timeout. A failed query applies no colors.
pub fn request_terminal_colors(ui: Rc<dyn ThemeUi>, apply: Rc<dyn Fn(TerminalColors)>) -> LocalBoxFuture<()> {
	let late_apply = apply.clone();
	let query = ui.query_terminal_colors(
		TERMINAL_QUERY_TIMEOUT_MS,
		Some(Box::new(move |colors| late_apply(colors))),
	);
	Box::pin(async move {
		let colors: TerminalColors = query.await.unwrap_or_default();
		apply(colors);
	})
}

fn same_rgb(a: Option<RgbColor>, b: Option<RgbColor>) -> bool {
	match (a, b) {
		(None, None) => true,
		(Some(a), Some(b)) => a.r == b.r && a.g == b.g && a.b == b.b,
		_ => false,
	}
}

fn same_terminal_colors(a: &TerminalColors, b: &TerminalColors) -> bool {
	if !same_rgb(a.foreground, b.foreground) || !same_rgb(a.background, b.background) {
		return false;
	}
	match (&a.palette, &b.palette) {
		(None, None) => true,
		(Some(a), Some(b)) => {
			a.len() == b.len()
				&& a.iter()
					.zip(b.iter())
					.all(|(left, right)| same_rgb(Some(*left), Some(*right)))
		}
		_ => false,
	}
}

pub struct InteractiveThemeControllerOptions {
	/// Resolves the theme setting from the current settings manager, as `getSettingsManager().getThemeSetting()`.
	pub get_theme_setting: Box<dyn Fn() -> Option<String>>,
	pub show_error: Box<dyn FnMut(String)>,
	pub on_changed: Box<dyn FnMut()>,
	pub initial_theme_setting: Option<String>,
}

struct ControllerState {
	get_theme_setting: Box<dyn Fn() -> Option<String>>,
	show_error: Box<dyn FnMut(String)>,
	on_changed: Box<dyn FnMut()>,
	current_theme_setting: Option<String>,
	terminal_colors: Option<TerminalColors>,
	active_theme_name: Option<String>,
	auto_sync_enabled: bool,
	listener_id: Option<u64>,
	pending_query: Option<LocalBoxFuture<()>>,
}

/// Applies the theme setting and keeps it in sync with the terminal. The theme applies immediately,
/// and the terminal's colors update it when they arrive; the system theme renders in grayscale until then.
pub struct InteractiveThemeController {
	ui: Rc<dyn ThemeUi>,
	state: Rc<RefCell<ControllerState>>,
}

impl InteractiveThemeController {
	pub fn new(ui: Rc<dyn ThemeUi>, options: InteractiveThemeControllerOptions) -> Self {
		let state = Rc::new(RefCell::new(ControllerState {
			get_theme_setting: options.get_theme_setting,
			show_error: options.show_error,
			on_changed: options.on_changed,
			current_theme_setting: options.initial_theme_setting,
			terminal_colors: None,
			active_theme_name: None,
			auto_sync_enabled: false,
			listener_id: None,
			pending_query: None,
		}));
		let active_name = resolve_theme_name(&state);
		state.borrow_mut().active_theme_name = Some(active_name.clone());
		mark_terminal_colors_pending();
		init_theme(Some(&active_name), true);
		let mut controller = Self { ui, state };
		controller.bind_listener();
		controller
	}

	fn bind_listener(&mut self) {
		if let Some(id) = self.state.borrow_mut().listener_id.take() {
			self.ui.remove_terminal_color_scheme_listener(id);
		}
		let weak_state = Rc::downgrade(&self.state);
		let weak_ui = Rc::downgrade(&self.ui);
		let listener_id = self
			.ui
			.add_terminal_color_scheme_listener(Box::new(move |terminal_theme| {
				if let (Some(state), Some(ui)) = (weak_state.upgrade(), weak_ui.upgrade()) {
					apply_terminal_color_scheme_change(&state, &ui, terminal_theme);
				}
			}));
		self.state.borrow_mut().listener_id = Some(listener_id);
	}

	pub fn rebind_tui(&mut self) {
		self.bind_listener();
		let auto_sync = self.state.borrow().auto_sync_enabled;
		self.ui.set_terminal_color_scheme_notifications(auto_sync);
	}

	pub fn apply_from_settings(&mut self) {
		let theme_setting = get_theme_setting(&self.state);
		let theme_name = resolve_theme_name(&self.state);
		let auto_sync = parse_auto_theme_setting(theme_setting.as_deref()).is_some() || theme_name == SYSTEM_THEME_NAME;
		set_auto_sync(&self.state, &self.ui, auto_sync);
		apply_theme_name(&self.state, &self.ui, &theme_name, theme_setting.is_some());
		start_terminal_color_query(&self.state, &self.ui);
	}

	/// Wait until the latest color query completed or timed out.
	pub fn wait_for_terminal_colors(&mut self) -> LocalBoxFuture<()> {
		self.state
			.borrow_mut()
			.pending_query
			.take()
			.unwrap_or_else(|| Box::pin(async {}))
	}

	pub fn get_theme_selection(&self) -> Option<String> {
		let state = self.state.borrow();
		state
			.current_theme_setting
			.clone()
			.or_else(|| (state.get_theme_setting)())
			.or_else(|| state.active_theme_name.clone())
	}

	pub fn set_theme_name(&mut self, theme_name: &str, show_error: bool) -> ThemeResult {
		set_auto_sync(&self.state, &self.ui, theme_name == SYSTEM_THEME_NAME);
		let result = apply_theme_name(&self.state, &self.ui, theme_name, show_error);
		if result.success {
			self.state.borrow_mut().current_theme_setting = Some(theme_name.to_owned());
		}
		result
	}

	pub fn set_theme_setting(&mut self, theme_setting: &str) {
		self.state.borrow_mut().current_theme_setting = Some(theme_setting.to_owned());
		self.apply_from_settings();
	}

	pub fn set_theme_instance(&mut self, theme_instance: Arc<Theme>) -> ThemeResult {
		set_auto_sync(&self.state, &self.ui, false);
		set_theme_instance(theme_instance);
		self.state.borrow_mut().active_theme_name = Some("<in-memory>".to_owned());
		notify_changed(&self.state, &self.ui);
		ThemeResult {
			success: true,
			error: None,
		}
	}

	pub fn preview(&mut self, theme_setting_or_name: &str) {
		let theme_name = resolve_theme_setting(Some(theme_setting_or_name), get_terminal_theme())
			.or_else(|| self.state.borrow().active_theme_name.clone());
		let Some(theme_name) = theme_name else {
			return;
		};
		let _ = set_theme(&theme_name, true);
		self.ui.invalidate();
		self.ui.request_render();
	}

	pub fn disable_auto_sync(&self) {
		set_auto_sync(&self.state, &self.ui, false);
	}

	pub fn dispose(&mut self) {
		set_auto_sync(&self.state, &self.ui, false);
		if let Some(id) = self.state.borrow_mut().listener_id.take() {
			self.ui.remove_terminal_color_scheme_listener(id);
		}
	}

	pub fn get_terminal_theme(&self) -> TerminalTheme {
		get_terminal_theme()
	}
}

fn get_theme_setting(state: &Rc<RefCell<ControllerState>>) -> Option<String> {
	let state = state.borrow();
	state
		.current_theme_setting
		.clone()
		.or_else(|| (state.get_theme_setting)())
}

fn resolve_theme_name(state: &Rc<RefCell<ControllerState>>) -> String {
	let setting = get_theme_setting(state);
	resolve_theme_setting(setting.as_deref(), get_terminal_theme()).unwrap_or_else(|| SYSTEM_THEME_NAME.to_owned())
}

fn apply_theme_name(
	state: &Rc<RefCell<ControllerState>>,
	ui: &Rc<dyn ThemeUi>,
	theme_name: &str,
	show_error: bool,
) -> ThemeResult {
	let result = set_theme(theme_name, true);
	state.borrow_mut().active_theme_name = Some(if result.success {
		theme_name.to_owned()
	} else {
		SYSTEM_THEME_NAME.to_owned()
	});
	notify_changed(state, ui);
	if !result.success
		&& show_error
		&& let Some(error) = &result.error
	{
		let message = format!("Failed to load theme \"{theme_name}\": {error}\nFell back to the system theme.");
		(state.borrow_mut().show_error)(message);
	}
	result
}

fn apply_terminal_colors(state: &Rc<RefCell<ControllerState>>, ui: &Rc<dyn ThemeUi>, reported: TerminalColors) {
	let previous = state.borrow().terminal_colors.clone();
	let next = TerminalColors {
		foreground: reported
			.foreground
			.or(previous.as_ref().and_then(|colors| colors.foreground)),
		background: reported
			.background
			.or(previous.as_ref().and_then(|colors| colors.background)),
		palette: reported
			.palette
			.or_else(|| previous.as_ref().and_then(|colors| colors.palette.clone())),
	};
	if let Some(previous) = &previous
		&& same_terminal_colors(previous, &next)
	{
		return;
	}
	state.borrow_mut().terminal_colors = Some(next.clone());
	set_terminal_colors(next);
	reapply_for_terminal(state, ui);
	ui.invalidate();
	ui.request_render();
}

fn reapply_for_terminal(state: &Rc<RefCell<ControllerState>>, ui: &Rc<dyn ThemeUi>) {
	if state.borrow().active_theme_name.as_deref() == Some("<in-memory>") {
		return;
	}
	let theme_name = resolve_theme_name(state);
	let active = state.borrow().active_theme_name.clone();
	if theme_name == SYSTEM_THEME_NAME || active.as_deref() != Some(theme_name.as_str()) {
		apply_theme_name(state, ui, &theme_name, false);
	}
}

fn set_auto_sync(state: &Rc<RefCell<ControllerState>>, ui: &Rc<dyn ThemeUi>, enabled: bool) {
	let changed = {
		let mut state = state.borrow_mut();
		if state.auto_sync_enabled == enabled {
			false
		} else {
			state.auto_sync_enabled = enabled;
			true
		}
	};
	if changed {
		ui.set_terminal_color_scheme_notifications(enabled);
	}
}

fn start_terminal_color_query(state: &Rc<RefCell<ControllerState>>, ui: &Rc<dyn ThemeUi>) {
	let state_for_apply = state.clone();
	let ui_for_apply = ui.clone();
	let apply = Rc::new(move |colors: TerminalColors| {
		apply_terminal_colors(&state_for_apply, &ui_for_apply, colors);
	});
	let query = request_terminal_colors(ui.clone(), apply);
	state.borrow_mut().pending_query = Some(query);
}

fn apply_terminal_color_scheme_change(
	state: &Rc<RefCell<ControllerState>>,
	ui: &Rc<dyn ThemeUi>,
	terminal_theme: TerminalTheme,
) {
	if !state.borrow().auto_sync_enabled {
		return;
	}
	let previous = get_terminal_theme();
	set_terminal_color_scheme(Some(terminal_theme));
	if get_terminal_theme() != previous {
		reapply_for_terminal(state, ui);
	}
	start_terminal_color_query(state, ui);
}

fn notify_changed(state: &Rc<RefCell<ControllerState>>, ui: &Rc<dyn ThemeUi>) {
	ui.invalidate();
	(state.borrow_mut().on_changed)();
}
