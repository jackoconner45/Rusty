//! Host bridge, timer registry, and shared component wrappers for the interactive mode.

use std::cell::{Cell, RefCell};
use std::rc::{Rc, Weak};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use rusty_tui::program_status::ProgramStatus;
use rusty_tui::terminal_colors::TerminalColorScheme;
use rusty_tui::terminal_colors::TerminalColors;
use rusty_tui::tui::InputListenerResult;
use rusty_tui::tui::{Component, Container, TuiMouseEvent, TuiMouseEventResult};

use super::super::theme::theme::TerminalTheme;
use super::super::theme::theme_controller::{LocalBoxFuture, ThemeUi};
use super::super::tui_host::TuiHost;
use super::super::tui_renderer::{InteractiveTui, SharedTerminal};

/// Wrapper that exposes an `Rc<RefCell<T>>` component to the TUI component tree.
pub struct SharedComponent<T: Component + 'static> {
	pub inner: Rc<RefCell<T>>,
}

impl<T: Component + 'static> SharedComponent<T> {
	pub fn new(inner: Rc<RefCell<T>>) -> Self {
		Self { inner }
	}
}

impl<T: Component + 'static> Component for SharedComponent<T> {
	fn render(&mut self, width: usize) -> Vec<String> {
		self.inner.borrow_mut().render(width)
	}

	fn handle_input(&mut self, data: &str) {
		self.inner.borrow_mut().handle_input(data);
	}

	fn handle_mouse(&mut self, event: &TuiMouseEvent) -> Option<TuiMouseEventResult> {
		self.inner.borrow_mut().handle_mouse(event)
	}

	fn wants_key_release(&self) -> bool {
		self.inner.borrow().wants_key_release()
	}

	fn captures_viewport_input(&self) -> bool {
		self.inner.borrow().captures_viewport_input()
	}

	fn layout_node_kind(&self) -> Option<rusty_tui::layout_node::LayoutNodeKind> {
		self.inner.borrow().layout_node_kind()
	}

	fn is_focusable(&self) -> bool {
		self.inner.borrow().is_focusable()
	}

	fn set_focused(&mut self, focused: bool) {
		self.inner.borrow_mut().set_focused(focused);
	}

	fn focused(&self) -> bool {
		self.inner.borrow().focused()
	}

	fn invalidate(&mut self) {
		self.inner.borrow_mut().invalidate();
	}

	fn visit_children(&mut self, visitor: &mut dyn FnMut(&mut dyn Component)) {
		self.inner.borrow_mut().visit_children(visitor);
	}

	#[allow(unsafe_code)]
	fn find_child_by_id(&mut self, id: usize) -> Option<&mut dyn Component> {
		// SAFETY: single-threaded component tree; the shared cell is not borrowed elsewhere while the
		// TUI resolves a focused component by id.
		let inner = self.inner.as_ptr();
		unsafe { (&mut *inner).find_child_by_id(id) }
	}

	fn set_text_content(&mut self, text: &str) {
		self.inner.borrow_mut().set_text_content(text);
	}

	fn layout_override(
		&mut self,
		ctx: &mut rusty_tui::layout::LayoutContext,
		x: i64,
		y: i64,
		width: i64,
		height: Option<i64>,
		clip: rusty_tui::layout::LayoutRect,
	) -> Option<rusty_tui::layout::LayoutBox> {
		self.inner.borrow_mut().layout_override(ctx, x, y, width, height, clip)
	}
}

/// A `Container` shared between the TUI tree and the interactive mode.
pub struct SharedContainer {
	pub inner: Rc<RefCell<Container>>,
}

impl SharedContainer {
	pub fn new(inner: Rc<RefCell<Container>>) -> Self {
		Self { inner }
	}
}

impl Component for SharedContainer {
	fn render(&mut self, width: usize) -> Vec<String> {
		self.inner.borrow_mut().render(width)
	}

	fn handle_input(&mut self, data: &str) {
		Component::handle_input(&mut *self.inner.borrow_mut(), data);
	}

	fn handle_mouse(&mut self, event: &TuiMouseEvent) -> Option<TuiMouseEventResult> {
		Component::handle_mouse(&mut *self.inner.borrow_mut(), event)
	}

	fn captures_viewport_input(&self) -> bool {
		self.inner.borrow().captures_viewport_input()
	}

	fn layout_node_kind(&self) -> Option<rusty_tui::layout_node::LayoutNodeKind> {
		self.inner.borrow().layout_node_kind()
	}

	fn invalidate(&mut self) {
		Component::invalidate(&mut *self.inner.borrow_mut());
	}

	fn visit_children(&mut self, visitor: &mut dyn FnMut(&mut dyn Component)) {
		Component::visit_children(&mut *self.inner.borrow_mut(), visitor);
	}

	#[allow(unsafe_code)]
	fn find_child_by_id(&mut self, id: usize) -> Option<&mut dyn Component> {
		// SAFETY: single-threaded component tree; the shared container is not borrowed elsewhere while
		// the TUI resolves a focused component by id.
		let inner = self.inner.as_ptr();
		unsafe { Component::find_child_by_id(&mut *inner, id) }
	}
}

struct Timer {
	id: u64,
	interval: Duration,
	next_fire: Instant,
	callback: Box<dyn FnMut()>,
}

#[derive(Default)]
pub struct TimerRegistry {
	next_id: u64,
	timers: Vec<Timer>,
}

impl TimerRegistry {
	pub fn set_interval(&mut self, interval_ms: u64, callback: Box<dyn FnMut()>) -> u64 {
		self.next_id += 1;
		let id = self.next_id;
		let interval = Duration::from_millis(interval_ms.max(1));
		self.timers.push(Timer {
			id,
			interval,
			next_fire: Instant::now() + interval,
			callback,
		});
		id
	}

	pub fn clear_interval(&mut self, id: u64) {
		self.timers.retain(|timer| timer.id != id);
	}

	fn due_ids(&self, now: Instant) -> Vec<u64> {
		self.timers
			.iter()
			.filter(|timer| timer.next_fire <= now)
			.map(|timer| timer.id)
			.collect()
	}

	fn take_due_callback(&mut self, id: u64, now: Instant) -> Option<Box<dyn FnMut()>> {
		let timer = self.timers.iter_mut().find(|timer| timer.id == id)?;
		while timer.next_fire <= now {
			timer.next_fire += timer.interval;
		}
		Some(std::mem::replace(&mut timer.callback, Box::new(|| {})))
	}

	fn restore_callback(&mut self, id: u64, callback: Box<dyn FnMut()>) {
		if let Some(timer) = self.timers.iter_mut().find(|timer| timer.id == id) {
			timer.callback = callback;
		}
	}
}

pub struct HostBridge {
	pub terminal: SharedTerminal,
	pub rows: Cell<usize>,
	pub cols: Cell<usize>,
	pub fullscreen: Cell<bool>,
	pub render_requested: Cell<bool>,
	pub invalidate_requested: Cell<bool>,
	pub timers: RefCell<TimerRegistry>,
	pub external_editor_request: RefCell<Option<(String, String)>>,
	pub stop_requested: Cell<bool>,
	pub start_requested: Cell<bool>,
	pub theme_changed: Arc<AtomicBool>,
	pub render_flag: Arc<AtomicBool>,
}

impl HostBridge {
	pub fn new(terminal: SharedTerminal) -> Self {
		let rows = terminal.rows();
		let cols = terminal.columns();
		Self {
			terminal,
			rows: Cell::new(rows),
			cols: Cell::new(cols),
			fullscreen: Cell::new(false),
			render_requested: Cell::new(false),
			invalidate_requested: Cell::new(false),
			timers: RefCell::new(TimerRegistry::default()),
			external_editor_request: RefCell::new(None),
			stop_requested: Cell::new(false),
			start_requested: Cell::new(false),
			theme_changed: Arc::new(AtomicBool::new(false)),
			render_flag: Arc::new(AtomicBool::new(false)),
		}
	}

	pub fn update_size(&self, rows: usize, cols: usize) {
		self.rows.set(rows);
		self.cols.set(cols);
	}

	pub fn poll_timers(&self) -> bool {
		let now = Instant::now();
		let due = self.timers.borrow().due_ids(now);
		if due.is_empty() {
			return false;
		}
		for id in due {
			let callback = {
				let mut timers = self.timers.borrow_mut();
				timers.take_due_callback(id, now)
			};
			let Some(mut callback) = callback else {
				continue;
			};
			callback();
			self.timers.borrow_mut().restore_callback(id, callback);
		}
		true
	}

	pub fn take_render_request(&self) -> bool {
		self.render_requested.replace(false) | self.render_flag.swap(false, Ordering::SeqCst)
	}

	pub fn take_invalidate_request(&self) -> bool {
		self.invalidate_requested.replace(false)
	}

	pub fn take_external_editor_request(&self) -> Option<(String, String)> {
		self.external_editor_request.borrow_mut().take()
	}
}

pub struct InteractiveHost {
	pub bridge: Rc<HostBridge>,
}

impl TuiHost for InteractiveHost {
	fn request_render(&self) {
		self.bridge.render_requested.set(true);
	}

	fn terminal_rows(&self) -> usize {
		self.bridge.rows.get()
	}

	fn terminal_columns(&self) -> usize {
		self.bridge.cols.get()
	}

	fn invalidate(&self) {
		self.bridge.invalidate_requested.set(true);
	}

	fn set_interval(&self, interval_ms: u64, callback: Box<dyn FnMut()>) -> Option<u64> {
		Some(self.bridge.timers.borrow_mut().set_interval(interval_ms, callback))
	}

	fn clear_interval(&self, id: u64) {
		self.bridge.timers.borrow_mut().clear_interval(id);
	}

	fn terminal_write(&self, data: &str) {
		self.bridge.terminal.write(data);
	}

	fn set_program_status(&self, status: ProgramStatus) {
		self.bridge.terminal.set_program_status(status);
	}

	fn set_title(&self, title: &str) {
		self.bridge.terminal.set_title(title);
	}

	fn set_progress(&self, active: bool) {
		self.bridge.terminal.set_progress(active);
	}

	fn drain_input(&self, _timeout_ms: u64) {
		self.bridge.terminal.drain_input();
	}

	fn is_fullscreen(&self) -> bool {
		self.bridge.fullscreen.get()
	}

	fn mode(&self) -> &'static str {
		if self.bridge.fullscreen.get() {
			"fullscreen"
		} else {
			"regular"
		}
	}

	fn take_external_editor_request(&self) -> Option<(String, String)> {
		self.bridge.external_editor_request.borrow_mut().take()
	}

	fn prepare_external_editor(&self) {
		self.bridge.stop_requested.set(true);
	}

	fn resume_after_external_editor(&self) {
		self.bridge.start_requested.set(true);
		self.bridge.render_requested.set(true);
	}
}

/// The theme controller's UI surface over the TUI renderer and host bridge.
pub struct ThemeUiBridge {
	pub renderer: Weak<RefCell<InteractiveTui>>,
	pub bridge: Rc<HostBridge>,
}

impl ThemeUi for ThemeUiBridge {
	fn invalidate(&self) {
		match self.renderer.upgrade() {
			Some(renderer) => {
				if let Ok(mut renderer) = renderer.try_borrow_mut() {
					renderer.invalidate();
				} else {
					self.bridge.invalidate_requested.set(true);
				}
			}
			None => self.bridge.invalidate_requested.set(true),
		}
	}

	fn request_render(&self) {
		match self.renderer.upgrade() {
			Some(renderer) => {
				if let Ok(mut renderer) = renderer.try_borrow_mut() {
					renderer.request_render();
				} else {
					self.bridge.render_requested.set(true);
				}
			}
			None => self.bridge.render_requested.set(true),
		}
	}

	fn set_terminal_color_scheme_notifications(&self, enabled: bool) {
		if let Some(renderer) = self.renderer.upgrade()
			&& let Ok(mut renderer) = renderer.try_borrow_mut()
		{
			renderer.set_terminal_color_scheme_notifications(enabled);
		}
	}

	fn add_terminal_color_scheme_listener(&self, mut listener: Box<dyn FnMut(TerminalTheme)>) -> u64 {
		if let Some(renderer) = self.renderer.upgrade()
			&& let Ok(mut renderer) = renderer.try_borrow_mut()
		{
			return renderer.add_terminal_color_scheme_listener(Box::new(move |scheme: TerminalColorScheme| {
				let theme = match scheme {
					TerminalColorScheme::Dark => TerminalTheme::Dark,
					TerminalColorScheme::Light => TerminalTheme::Light,
				};
				listener(theme);
			}));
		}
		0
	}

	fn remove_terminal_color_scheme_listener(&self, id: u64) {
		if let Some(renderer) = self.renderer.upgrade()
			&& let Ok(mut renderer) = renderer.try_borrow_mut()
		{
			renderer.remove_terminal_color_scheme_listener(id);
		}
	}

	fn query_terminal_colors(
		&self,
		timeout_ms: u64,
		on_late_reply: Option<Box<dyn FnMut(TerminalColors)>>,
	) -> LocalBoxFuture<Result<TerminalColors, ()>> {
		let future = match self.renderer.upgrade() {
			Some(renderer) => match renderer.try_borrow_mut() {
				Ok(mut renderer) => Some(renderer.query_terminal_colors(timeout_ms, on_late_reply)),
				Err(_) => None,
			},
			None => None,
		};
		match future {
			Some(future) => Box::pin(async move { Ok(future.await) }),
			None => Box::pin(async { Err(()) }),
		}
	}
}

// Quiet unused-import lint when the build has no input listener usage in this module.
#[allow(dead_code)]
fn _input_listener_marker(_result: InputListenerResult) {}
