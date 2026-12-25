//! Port of `packages/coding-agent/src/modes/interactive/tui-renderer.ts`.
//!
//! The Rust TUI screens have distinct concrete types rather than a shared public TUI trait, so this
//! composition helper returns an `InteractiveTui` enum. A Proxy-based `createInteractiveTuiReference`
//! cannot be represented safely without that trait; interactive assembly holds the renderer and the
//! host proxy in a shared cell instead.
//!
//! The terminal is wrapped in a `SharedTerminal` so the interactive host can write terminal escape
//! sequences and set the title/progress without borrowing the TUI screens.

use std::cell::RefCell;
use std::rc::Rc;

use rusty_tui::program_status::ProgramStatus;
use rusty_tui::terminal::{ProcessTerminal, Terminal, TerminalEvent};
use rusty_tui::terminal_colors::TerminalColors;
use rusty_tui::tui::{
	Component, InputListenerCallback, OverlayHandle, OverlayOptions, TerminalColorLateReply,
	TerminalColorSchemeListener, Tui as TuiTrait, TuiStopOptions,
};
use rusty_tui::tui_alt_screen::{TuiAltScreen, TuiAltScreenOptions};
use rusty_tui::tui_main_screen::{MainRenderState, TuiMainScreen};
use rusty_tui::wheel_scroll::WheelScrollLines;

use super::components::keybinding_hints::key_display_text;
use super::theme::theme::theme;
use crate::core::settings_schema::TuiMode;
use crate::utils::clipboard::copy_to_clipboard;
use crate::utils::open_browser::open_browser;

pub struct InteractiveTuiOptions {
	pub tui_mode: TuiMode,
	pub show_hardware_cursor: bool,
	pub log_directory: String,
	pub terminal: Option<Box<dyn Terminal>>,
	pub on_right_click_paste: Option<Box<dyn Fn()>>,
	pub fullscreen_copy_on_select: Option<bool>,
	pub fullscreen_wheel_scroll_lines: Option<WheelScrollLines>,
}

/// A terminal proxy shared between the TUI screens and the interactive host. Each screen receives a
/// `Box<dyn Terminal>` clone of this handle, so the host keeps writing to the same terminal.
#[derive(Clone)]
pub struct SharedTerminal {
	inner: Rc<RefCell<Box<dyn Terminal>>>,
}

impl SharedTerminal {
	pub fn new(terminal: Box<dyn Terminal>) -> Self {
		Self {
			inner: Rc::new(RefCell::new(terminal)),
		}
	}

	pub fn boxed(&self) -> Box<dyn Terminal> {
		Box::new(self.clone())
	}

	pub fn write(&self, data: &str) {
		if let Ok(mut terminal) = self.inner.try_borrow_mut() {
			terminal.write(data);
		}
	}

	pub fn set_title(&self, title: &str) {
		if let Ok(mut terminal) = self.inner.try_borrow_mut() {
			terminal.set_title(title);
		}
	}

	pub fn set_progress(&self, active: bool) {
		if let Ok(mut terminal) = self.inner.try_borrow_mut() {
			terminal.set_progress(active);
		}
	}

	pub fn set_program_status(&self, status: ProgramStatus) {
		if let Ok(mut terminal) = self.inner.try_borrow_mut() {
			terminal.set_program_status(status);
		}
	}

	pub fn drain_input(&self) {
		if let Ok(mut terminal) = self.inner.try_borrow_mut() {
			terminal.drain_input();
		}
	}

	pub fn rows(&self) -> usize {
		self.inner.try_borrow().map(|terminal| terminal.rows()).unwrap_or(24)
	}

	pub fn columns(&self) -> usize {
		self.inner.try_borrow().map(|terminal| terminal.columns()).unwrap_or(80)
	}
}

impl Terminal for SharedTerminal {
	fn start(&mut self, on_input: Box<dyn FnMut(String)>, on_resize: Box<dyn Fn()>) {
		if let Ok(mut terminal) = self.inner.try_borrow_mut() {
			terminal.start(on_input, on_resize);
		}
	}

	fn take_events(&mut self) -> Vec<TerminalEvent> {
		self.inner
			.try_borrow_mut()
			.map(|mut terminal| terminal.take_events())
			.unwrap_or_default()
	}

	fn stop(&mut self) {
		if let Ok(mut terminal) = self.inner.try_borrow_mut() {
			terminal.stop();
		}
	}

	fn restore_on_exit(&mut self, before: &str, after: &str) {
		if let Ok(mut terminal) = self.inner.try_borrow_mut() {
			terminal.restore_on_exit(before, after);
		}
	}

	fn drain_input(&mut self) {
		if let Ok(mut terminal) = self.inner.try_borrow_mut() {
			terminal.drain_input();
		}
	}

	fn write(&mut self, data: &str) {
		if let Ok(mut terminal) = self.inner.try_borrow_mut() {
			terminal.write(data);
		}
	}

	fn columns(&self) -> usize {
		self.inner.try_borrow().map(|terminal| terminal.columns()).unwrap_or(80)
	}

	fn rows(&self) -> usize {
		self.inner.try_borrow().map(|terminal| terminal.rows()).unwrap_or(24)
	}

	fn kitty_protocol_active(&self) -> bool {
		self.inner
			.try_borrow()
			.map(|terminal| terminal.kitty_protocol_active())
			.unwrap_or(false)
	}

	fn move_by(&mut self, lines: i32) {
		if let Ok(mut terminal) = self.inner.try_borrow_mut() {
			terminal.move_by(lines);
		}
	}

	fn hide_cursor(&mut self) {
		if let Ok(mut terminal) = self.inner.try_borrow_mut() {
			terminal.hide_cursor();
		}
	}

	fn show_cursor(&mut self) {
		if let Ok(mut terminal) = self.inner.try_borrow_mut() {
			terminal.show_cursor();
		}
	}

	fn clear_line(&mut self) {
		if let Ok(mut terminal) = self.inner.try_borrow_mut() {
			terminal.clear_line();
		}
	}

	fn clear_from_cursor(&mut self) {
		if let Ok(mut terminal) = self.inner.try_borrow_mut() {
			terminal.clear_from_cursor();
		}
	}

	fn clear_screen(&mut self) {
		if let Ok(mut terminal) = self.inner.try_borrow_mut() {
			terminal.clear_screen();
		}
	}

	fn set_title(&mut self, title: &str) {
		if let Ok(mut terminal) = self.inner.try_borrow_mut() {
			terminal.set_title(title);
		}
	}

	fn set_progress(&mut self, active: bool) {
		if let Ok(mut terminal) = self.inner.try_borrow_mut() {
			terminal.set_progress(active);
		}
	}

	fn set_program_status(&mut self, status: ProgramStatus) {
		if let Ok(mut terminal) = self.inner.try_borrow_mut() {
			terminal.set_program_status(status);
		}
	}
}

pub enum InteractiveTui {
	Main(TuiMainScreen),
	Fullscreen(TuiAltScreen),
}

impl InteractiveTui {
	pub fn is_fullscreen(&self) -> bool {
		matches!(self, Self::Fullscreen(_))
	}

	pub fn mode(&self) -> &'static str {
		match self {
			Self::Main(_) => "regular",
			Self::Fullscreen(_) => "fullscreen",
		}
	}

	pub fn request_render(&mut self) {
		match self {
			Self::Main(screen) => screen.request_render(true),
			Self::Fullscreen(screen) => screen.request_render(true),
		}
	}

	pub fn request_view_render(&mut self) {
		match self {
			Self::Main(screen) => screen.request_view_render(),
			Self::Fullscreen(screen) => screen.request_view_render(),
		}
	}

	pub fn add_child(&mut self, component: Box<dyn Component>) {
		match self {
			Self::Main(screen) => screen.add_child(component),
			Self::Fullscreen(screen) => screen.add_child(component),
		}
	}

	pub fn remove_child(&mut self, component: &dyn Component) {
		match self {
			Self::Main(screen) => screen.remove_child(component),
			Self::Fullscreen(screen) => screen.remove_child(component),
		}
	}

	pub fn take_children(&mut self) -> Vec<Box<dyn Component>> {
		match self {
			Self::Main(screen) => screen.take_children(),
			Self::Fullscreen(screen) => screen.take_children(),
		}
	}

	pub fn set_children(&mut self, children: Vec<Box<dyn Component>>) {
		match self {
			Self::Main(screen) => screen.set_children(children),
			Self::Fullscreen(screen) => screen.set_children(children),
		}
	}

	pub fn clear(&mut self) {
		match self {
			Self::Main(screen) => screen.clear(),
			Self::Fullscreen(screen) => screen.clear(),
		}
	}

	pub fn start(&mut self) {
		match self {
			Self::Main(screen) => screen.start(),
			Self::Fullscreen(screen) => screen.start(),
		}
	}

	pub fn stop(&mut self) {
		match self {
			Self::Main(screen) => TuiTrait::stop(screen),
			Self::Fullscreen(screen) => TuiTrait::stop(screen),
		}
	}

	pub fn stop_with_options(&mut self, options: TuiStopOptions) {
		match self {
			Self::Main(screen) => TuiTrait::stop_with_options(screen, options),
			Self::Fullscreen(screen) => TuiTrait::stop_with_options(screen, options),
		}
	}

	pub fn terminal_rows(&self) -> usize {
		match self {
			Self::Main(screen) => TuiTrait::terminal_rows(screen),
			Self::Fullscreen(screen) => TuiTrait::terminal_rows(screen),
		}
	}

	pub fn terminal_columns(&self) -> usize {
		match self {
			Self::Main(screen) => TuiTrait::terminal_columns(screen),
			Self::Fullscreen(screen) => TuiTrait::terminal_columns(screen),
		}
	}

	pub fn poll_terminal_events(&mut self) {
		match self {
			Self::Main(screen) => TuiTrait::poll_terminal_events(screen),
			Self::Fullscreen(screen) => TuiTrait::poll_terminal_events(screen),
		}
	}

	pub fn render_now(&mut self) {
		match self {
			Self::Main(screen) => screen.render_now(),
			Self::Fullscreen(screen) => screen.render_now(),
		}
	}

	pub fn invalidate(&mut self) {
		match self {
			Self::Main(screen) => screen.invalidate(),
			Self::Fullscreen(screen) => screen.invalidate(),
		}
	}

	pub fn set_focus_component_id(&mut self, id: Option<usize>) {
		match self {
			Self::Main(screen) => screen.set_focus_component_id(id),
			Self::Fullscreen(screen) => screen.set_focus_component_id(id),
		}
	}

	pub fn focused_component_id(&self) -> Option<usize> {
		match self {
			Self::Main(screen) => screen.focused_component_id(),
			Self::Fullscreen(screen) => screen.focused_component_id(),
		}
	}

	pub fn children_ids(&self) -> Vec<usize> {
		match self {
			Self::Main(screen) => TuiTrait::children_ids(screen),
			Self::Fullscreen(screen) => TuiTrait::children_ids(screen),
		}
	}

	pub fn add_input_listener(&mut self, listener: InputListenerCallback) -> u64 {
		match self {
			Self::Main(screen) => TuiTrait::add_input_listener(screen, listener),
			Self::Fullscreen(screen) => TuiTrait::add_input_listener(screen, listener),
		}
	}

	pub fn remove_input_listener(&mut self, id: u64) {
		match self {
			Self::Main(screen) => TuiTrait::remove_input_listener(screen, id),
			Self::Fullscreen(screen) => TuiTrait::remove_input_listener(screen, id),
		}
	}

	pub fn has_overlay(&self) -> bool {
		match self {
			Self::Main(screen) => screen.has_overlay(),
			Self::Fullscreen(screen) => screen.has_overlay(),
		}
	}

	pub fn hide_overlay(&mut self) {
		match self {
			Self::Main(screen) => screen.hide_overlay(),
			Self::Fullscreen(screen) => screen.hide_overlay(),
		}
	}

	pub fn show_overlay(&mut self, component: Box<dyn Component>, options: Option<OverlayOptions>) -> OverlayHandle {
		match self {
			Self::Main(screen) => screen.show_overlay(component, options),
			Self::Fullscreen(screen) => screen.show_overlay(component, options),
		}
	}

	pub fn get_screen_lines(&self) -> Vec<String> {
		match self {
			Self::Main(_) => Vec::new(),
			Self::Fullscreen(screen) => screen.get_screen_lines(),
		}
	}

	pub fn reset_text_selection(&mut self) {
		if let Self::Fullscreen(screen) = self {
			screen.reset_text_selection();
		}
	}

	pub fn flash(&mut self, message: &str, duration_ms: Option<u64>) {
		if let Self::Fullscreen(screen) = self {
			screen.flash(message, duration_ms);
		}
	}

	pub fn has_active_selection(&self) -> bool {
		match self {
			Self::Main(_) => false,
			Self::Fullscreen(screen) => screen.has_active_selection(),
		}
	}

	pub fn copy_active_selection_to_clipboard(&mut self) -> bool {
		match self {
			Self::Main(_) => false,
			Self::Fullscreen(screen) => screen.copy_active_selection_to_clipboard(),
		}
	}

	pub fn get_copy_on_select(&self) -> bool {
		match self {
			Self::Main(_) => false,
			Self::Fullscreen(screen) => screen.get_copy_on_select(),
		}
	}

	pub fn set_copy_on_select(&mut self, enabled: bool) {
		if let Self::Fullscreen(screen) = self {
			screen.set_copy_on_select(enabled);
		}
	}

	pub fn set_wheel_scroll_lines(&mut self, lines: WheelScrollLines) {
		if let Self::Fullscreen(screen) = self {
			screen.set_wheel_scroll_lines(lines);
		}
	}

	pub fn render(&mut self, width: usize) -> Vec<String> {
		match self {
			Self::Main(screen) => screen.render(width),
			Self::Fullscreen(screen) => screen.render(width),
		}
	}

	pub fn set_on_debug(&mut self, callback: Option<Box<dyn FnMut()>>) {
		match self {
			Self::Main(screen) => screen.set_on_debug(callback),
			Self::Fullscreen(screen) => screen.set_on_debug(callback),
		}
	}

	pub fn set_suspend_signal_handler(&mut self, handler: Option<Box<dyn FnMut()>>) {
		match self {
			Self::Main(screen) => screen.set_suspend_signal_handler(handler),
			Self::Fullscreen(screen) => screen.set_suspend_signal_handler(handler),
		}
	}

	pub fn notify_suspend_signal(&mut self) {
		match self {
			Self::Main(screen) => screen.notify_suspend_signal(),
			Self::Fullscreen(screen) => screen.notify_suspend_signal(),
		}
	}

	pub fn set_clear_on_shrink(&mut self, enabled: bool) {
		match self {
			Self::Main(screen) => screen.set_clear_on_shrink(enabled),
			Self::Fullscreen(screen) => screen.set_clear_on_shrink(enabled),
		}
	}

	pub fn get_clear_on_shrink(&self) -> bool {
		match self {
			Self::Main(screen) => screen.get_clear_on_shrink(),
			Self::Fullscreen(screen) => screen.get_clear_on_shrink(),
		}
	}

	pub fn set_show_hardware_cursor(&mut self, enabled: bool) {
		match self {
			Self::Main(screen) => screen.set_show_hardware_cursor(enabled),
			Self::Fullscreen(screen) => screen.set_show_hardware_cursor(enabled),
		}
	}

	pub fn get_show_hardware_cursor(&self) -> bool {
		match self {
			Self::Main(screen) => TuiTrait::get_show_hardware_cursor(screen),
			Self::Fullscreen(screen) => TuiTrait::get_show_hardware_cursor(screen),
		}
	}

	pub fn set_layout_root(&mut self, root: Option<Box<dyn Component>>) {
		if let Self::Fullscreen(screen) = self {
			screen.set_layout_root(root);
		}
	}

	pub fn layout_root_id(&self) -> Option<usize> {
		match self {
			Self::Main(_) => None,
			Self::Fullscreen(screen) => screen.layout_root_id(),
		}
	}

	pub fn take_layout_root(&mut self) -> Option<Box<dyn Component>> {
		match self {
			Self::Main(_) => None,
			Self::Fullscreen(screen) => screen.take_layout_root(),
		}
	}

	pub fn capture_render_state(&self) -> Option<MainRenderState> {
		match self {
			Self::Main(screen) => Some(screen.capture_render_state()),
			Self::Fullscreen(_) => None,
		}
	}

	pub fn restore_render_state(&mut self, state: MainRenderState) {
		if let Self::Main(screen) = self {
			screen.restore_render_state(state);
		}
	}

	pub fn query_terminal_colors(
		&mut self,
		timeout_ms: u64,
		on_late_reply: Option<TerminalColorLateReply>,
	) -> rusty_tui::tui::TerminalColorsFuture {
		match self {
			Self::Main(screen) => screen.query_terminal_colors(timeout_ms, on_late_reply),
			Self::Fullscreen(screen) => screen.query_terminal_colors(timeout_ms, on_late_reply),
		}
	}

	pub fn add_terminal_color_scheme_listener(&mut self, listener: TerminalColorSchemeListener) -> u64 {
		match self {
			Self::Main(screen) => screen.add_terminal_color_scheme_listener(listener),
			Self::Fullscreen(screen) => screen.add_terminal_color_scheme_listener(listener),
		}
	}

	pub fn remove_terminal_color_scheme_listener(&mut self, id: u64) {
		match self {
			Self::Main(screen) => screen.remove_terminal_color_scheme_listener(id),
			Self::Fullscreen(screen) => screen.remove_terminal_color_scheme_listener(id),
		}
	}

	pub fn set_terminal_color_scheme_notifications(&mut self, enabled: bool) {
		match self {
			Self::Main(screen) => screen.set_terminal_color_scheme_notifications(enabled),
			Self::Fullscreen(screen) => screen.set_terminal_color_scheme_notifications(enabled),
		}
	}

	pub fn terminal_colors_hint(&self) -> Option<TerminalColors> {
		None
	}
}

pub fn create_interactive_tui(options: InteractiveTuiOptions) -> InteractiveTui {
	let terminal = options
		.terminal
		.unwrap_or_else(|| Box::new(ProcessTerminal::new()) as Box<dyn Terminal>);
	if options.tui_mode == TuiMode::Fullscreen {
		let alt_options = TuiAltScreenOptions {
			wheel_scroll_lines: options.fullscreen_wheel_scroll_lines.or(Some(WheelScrollLines::Auto)),
			search_match_style: Some(Box::new(|text| {
				let th = theme();
				th.underline(&th.bg("searchMatchBg", &th.fg("searchMatchText", text)))
			})),
			search_current_match_style: Some(Box::new(|text| {
				let th = theme();
				th.bold(&th.inverse(&th.bg("searchMatchBg", &th.fg("searchMatchText", text))))
			})),
			search_navigation_button_style: Some(Box::new(|text, hovered| {
				if hovered {
					theme().underline(text)
				} else {
					text.to_string()
				}
			})),
			scroll_to_end_indicator: Some(Box::new(|| {
				let shortcut = key_display_text("tui.altScreen.bottom");
				let label = if shortcut.is_empty() {
					" ↓ Jump to latest message ".to_string()
				} else {
					format!(" ↓ Jump to latest message · {shortcut} ")
				};
				theme().bg("selectedBg", &theme().fg("text", &label))
			})),
			open_url: Some(Box::new(open_browser)),
			on_right_click_paste: options.on_right_click_paste,
			copy_on_select: options.fullscreen_copy_on_select,
			copy_selection: Some(Box::new(|text| {
				match futures::executor::block_on(copy_to_clipboard(text)) {
					Ok(()) => Ok(true),
					Err(error) => Err(error),
				}
			})),
			..Default::default()
		};
		return InteractiveTui::Fullscreen(TuiAltScreen::with_options(
			terminal,
			Some(options.show_hardware_cursor),
			Some(options.log_directory),
			alt_options,
		));
	}
	InteractiveTui::Main(TuiMainScreen::with_options(
		terminal,
		Some(options.show_hardware_cursor),
		Some(options.log_directory),
	))
}
