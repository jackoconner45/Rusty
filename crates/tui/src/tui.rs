//! Port of `packages/tui/src/tui.ts`: `Component` trait, mouse types, cursor markers, compositing
//! helpers, `Container`, and the `TuiBase` shared state used by the main- and alt-screen renderers.

use std::future::Future;
use std::pin::Pin;
use std::sync::{Arc, Mutex};
use std::task::{Context, Poll, Waker};
use std::time::Duration;

use crate::terminal::Terminal;
use crate::terminal_colors::{OscColorTarget, RgbColor, TerminalColors};
use crate::utils::{extract_segments, slice_by_column, slice_with_width};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TuiMouseEventType {
	Press,
	Release,
	Move,
	Drag,
	Click,
	Wheel,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TuiMouseButton {
	Left,
	Middle,
	Right,
	None,
}

/// Normalized cell-based mouse event. Coordinates are zero-based.
#[derive(Debug, Clone, PartialEq)]
pub struct TuiMouseEvent {
	pub event_type: TuiMouseEventType,
	pub button: TuiMouseButton,
	pub x: i32,
	pub y: i32,
	pub screen_x: i32,
	pub screen_y: i32,
	pub width: i32,
	pub height: i32,
	pub shift: bool,
	pub alt: bool,
	pub ctrl: bool,
	pub wheel_delta: Option<i32>,
	pub click_count: Option<u32>,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct TuiMouseEventResult {
	pub handled: bool,
	pub capture: bool,
	pub focus: bool,
	pub render: Option<bool>,
}

impl TuiMouseEventResult {
	pub fn handled() -> Self {
		Self {
			handled: true,
			..Default::default()
		}
	}
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TuiMouseTarget {
	pub component_id: usize,
	pub origin_x: i32,
	pub origin_y: i32,
	pub width: i32,
	pub height: i32,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TuiMouseDispatchResult {
	pub handled: bool,
	pub capture: bool,
	pub focus: bool,
	pub render: Option<bool>,
	pub target: TuiMouseTarget,
	pub focus_target: Option<usize>,
}

fn component_id(component: &dyn Component) -> usize {
	let ptr: *const dyn Component = component;
	ptr as *const () as usize
}

/// Dispatch an event to a component and retain the target and coordinate transform.
pub fn dispatch_mouse_event(component: &mut dyn Component, event: &TuiMouseEvent) -> Option<TuiMouseDispatchResult> {
	let result = component.handle_mouse(event)?;
	if !result.handled && !result.capture && !result.focus {
		return None;
	}
	Some(TuiMouseDispatchResult {
		handled: true,
		capture: result.capture,
		focus: result.focus,
		render: result.render,
		target: TuiMouseTarget {
			component_id: component_id(component),
			origin_x: event.screen_x - event.x,
			origin_y: event.screen_y - event.y,
			width: event.width,
			height: event.height,
		},
		focus_target: result.focus.then(|| component_id(component)),
	})
}

/// Recreate local coordinates for a previously dispatched mouse target.
pub fn retarget_mouse_event(event: &TuiMouseEvent, target: TuiMouseTarget) -> TuiMouseEvent {
	let mut local = event.clone();
	local.x = event.screen_x - target.origin_x;
	local.y = event.screen_y - target.origin_y;
	local.width = target.width;
	local.height = target.height;
	local
}

/// Component interface - all components render lines for a viewport width.
pub trait Component {
	/// Render the component to lines for the given viewport width.
	fn render(&mut self, width: usize) -> Vec<String>;
	/// Optional handler for keyboard input when the component has focus.
	fn handle_input(&mut self, _data: &str) {}
	/// Optional normalized mouse handler.
	fn handle_mouse(&mut self, _event: &TuiMouseEvent) -> Option<TuiMouseEventResult> {
		None
	}
	/// If true, component receives key release events (Kitty protocol).
	fn wants_key_release(&self) -> bool {
		false
	}
	/// If true while focused, viewport keys go to this component instead of scrolling.
	fn captures_viewport_input(&self) -> bool {
		false
	}
	/// The layout-node kind exposed to the viewport layout engine, if any.
	fn layout_node_kind(&self) -> Option<crate::layout_node::LayoutNodeKind> {
		None
	}
	/// Whether the component carries focus state (mirrors `Focusable`).
	fn is_focusable(&self) -> bool {
		false
	}
	/// Set the focus state on a Focusable component.
	fn set_focused(&mut self, _focused: bool) {}
	/// Whether this component currently has focus.
	fn focused(&self) -> bool {
		false
	}
	/// Invalidate any cached rendering state.
	fn invalidate(&mut self) {}
	/// Visit direct children (containers, stacks, wrappers) for tree operations.
	fn visit_children(&mut self, _visitor: &mut dyn FnMut(&mut dyn Component)) {}
	/// Find a descendant component by pointer identity.
	fn find_child_by_id(&mut self, _id: usize) -> Option<&mut dyn Component> {
		None
	}
	/// Update text content if the component supports it (mirrors optional setText).
	fn set_text_content(&mut self, _text: &str) {}
	/// Optional layout-node implementation (Stack/ScrollView).
	fn layout_override(
		&mut self,
		_ctx: &mut crate::layout::LayoutContext,
		_x: i64,
		_y: i64,
		_width: i64,
		_height: Option<i64>,
		_clip: crate::layout::LayoutRect,
	) -> Option<crate::layout::LayoutBox> {
		None
	}
}

pub fn find_component_mut(root: &mut dyn Component, id: usize) -> Option<&mut dyn Component> {
	if component_id(root) == id {
		return Some(root);
	}
	root.find_child_by_id(id)
}

/// Cursor position marker - APC sequence emitted at the cursor position when focused.
pub const CURSOR_MARKER: &str = "\x1b_pi:c\x07";
/// Fake cursor start marker.
pub const FAKE_CURSOR_START: &str = "\x1b_pi:fc\x07";
/// Fake cursor end marker.
pub const FAKE_CURSOR_END: &str = "\x1b_pi:/fc\x07";
/// Ends every text line written to the terminal, so styles and hyperlinks never leak.
pub const SEGMENT_RESET: &str = "\x1b[0m\x1b]8;;\x07";

pub use crate::utils::visible_width;

pub const TERMINAL_COLOR_QUERY: &str = "\x1b]10;?\x07\x1b]11;?\x07\x1b]4;0;?\x07\x1b]4;1;?\x07\x1b]4;2;?\x07\x1b]4;3;?\x07\x1b]4;4;?\x07\x1b]4;5;?\x07\x1b]4;6;?\x07\x1b]4;7;?\x07\x1b]4;8;?\x07\x1b]4;9;?\x07\x1b]4;10;?\x07\x1b]4;11;?\x07\x1b]4;12;?\x07\x1b]4;13;?\x07\x1b]4;14;?\x07\x1b]4;15;?\x07\x1b[c";

pub const KITTY_PREFIX: &str = "\x1b_G";
pub const ITERM2_PREFIX: &str = "\x1b]1337;File=";

/// Whether a line contains a Kitty or iTerm2 inline image sequence.
pub fn is_image_line(line: &str) -> bool {
	line.starts_with(KITTY_PREFIX)
		|| line.starts_with(ITERM2_PREFIX)
		|| line.contains(KITTY_PREFIX)
		|| line.contains(ITERM2_PREFIX)
}

/// Wrap text in fake cursor markers.
pub fn render_fake_cursor(text: &str) -> String {
	format!("{}{}{}", FAKE_CURSOR_START, text, FAKE_CURSOR_END)
}

/// Composite overlay content into a terminal line at a fixed column.
pub fn composite_tui_line(
	base_line: &str,
	overlay_line: &str,
	start_col: i32,
	overlay_width: i32,
	total_width: i32,
) -> String {
	if is_image_line(base_line) {
		return base_line.to_string();
	}
	let start_col = start_col.max(0) as usize;
	let overlay_width = overlay_width.max(0) as usize;
	let total_width = total_width.max(0) as usize;
	let after_start = start_col + overlay_width;
	let after_len = total_width.saturating_sub(after_start);
	let base = extract_segments(base_line, start_col, after_start, after_len, true);
	let overlay = slice_with_width(overlay_line, 0, overlay_width, true);
	let before_pad = start_col.saturating_sub(base.before_width);
	let overlay_pad = overlay_width.saturating_sub(overlay.width);
	let actual_before_width = start_col.max(base.before_width);
	let actual_overlay_width = overlay_width.max(overlay.width);
	let after_target = total_width.saturating_sub(actual_before_width + actual_overlay_width);
	let after_pad = after_target.saturating_sub(base.after_width);
	let result = format!(
		"{}{}{}{}{}{}{}{}",
		base.before,
		" ".repeat(before_pad),
		SEGMENT_RESET,
		overlay.text,
		" ".repeat(overlay_pad),
		SEGMENT_RESET,
		base.after,
		" ".repeat(after_pad),
	);
	if visible_width(&result) <= total_width {
		result
	} else {
		slice_by_column(&result, 0, total_width, true)
	}
}

/// Container - a component that contains other components. Renders as the concatenation of children.
#[derive(Default)]
pub struct Container {
	pub children: Vec<Box<dyn Component>>,
}

impl Container {
	pub fn new() -> Self {
		Self { children: Vec::new() }
	}

	pub fn add_child(&mut self, component: Box<dyn Component>) {
		self.children.push(component);
	}

	pub fn remove_child(&mut self, component: &dyn Component) {
		let ptr = component as *const dyn Component;
		if let Some(index) = self.children.iter().position(|child| {
			let child_ptr = child.as_ref() as *const dyn Component;
			std::ptr::eq(child_ptr, ptr)
		}) {
			self.children.remove(index);
		}
	}

	pub fn clear(&mut self) {
		self.children.clear();
	}

	pub fn render_children(&mut self, width: usize) -> Vec<String> {
		let mut lines = Vec::new();
		for child in &mut self.children {
			lines.extend(child.render(width));
		}
		lines
	}
}

impl Component for Container {
	fn render(&mut self, width: usize) -> Vec<String> {
		self.render_children(width)
	}

	fn invalidate(&mut self) {
		for child in &mut self.children {
			child.invalidate();
		}
	}

	fn handle_mouse(&mut self, event: &TuiMouseEvent) -> Option<TuiMouseEventResult> {
		if event.y < 0 || event.y >= event.height {
			return None;
		}
		let mut child_y = 0i32;
		for child in &mut self.children {
			let height = child.render(event.width.max(1) as usize).len() as i32;
			if event.y >= child_y && event.y < child_y + height {
				let mut local = event.clone();
				local.y = event.y - child_y;
				local.height = height;
				return child.handle_mouse(&local);
			}
			child_y += height;
		}
		None
	}

	fn visit_children(&mut self, visitor: &mut dyn FnMut(&mut dyn Component)) {
		for child in &mut self.children {
			visitor(child.as_mut());
		}
	}

	fn find_child_by_id(&mut self, id: usize) -> Option<&mut dyn Component> {
		for child in &mut self.children {
			if let Some(found) = find_component_mut(child.as_mut(), id) {
				return Some(found);
			}
		}
		None
	}
}

// ---------------------------------------------------------------------------------------------
// Overlay types
// ---------------------------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum OverlayAnchor {
	#[default]
	Center,
	TopLeft,
	TopRight,
	BottomLeft,
	BottomRight,
	TopCenter,
	BottomCenter,
	LeftCenter,
	RightCenter,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct OverlayMargin {
	pub top: i64,
	pub right: i64,
	pub bottom: i64,
	pub left: i64,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum SizeValue {
	Number(i64),
	Percent(f64),
}

#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub enum OverlayMarginSpec {
	#[default]
	None,
	Number(i64),
	Edges(OverlayMargin),
}

pub type OverlayVisibleFn = Box<dyn Fn(usize, usize) -> bool>;

#[derive(Default)]
pub struct OverlayOptions {
	pub width: Option<SizeValue>,
	pub min_width: Option<usize>,
	pub max_height: Option<SizeValue>,
	pub anchor: Option<OverlayAnchor>,
	pub offset_x: Option<i64>,
	pub offset_y: Option<i64>,
	pub row: Option<SizeValue>,
	pub col: Option<SizeValue>,
	pub margin: Option<OverlayMarginSpec>,
	pub visible: Option<OverlayVisibleFn>,
	pub non_capturing: Option<bool>,
}

impl OverlayOptions {
	pub fn non_capturing(&self) -> bool {
		self.non_capturing.unwrap_or(false)
	}
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct OverlayBounds {
	pub row: i64,
	pub col: i64,
	pub width: usize,
	pub height: usize,
}

#[derive(Default)]
pub struct OverlayUnfocusOptions {
	pub target: Option<usize>,
}

/// Handle returned by show_overlay for controlling the overlay.
pub trait OverlayHost {
	fn hide(&self, id: u64);
	fn set_hidden(&self, id: u64, hidden: bool);
	fn is_hidden(&self, id: u64) -> bool;
	fn focus(&self, id: u64);
	fn unfocus(&self, id: u64, target: Option<Option<usize>>);
	fn is_focused(&self, id: u64) -> bool;
	fn get_bounds(&self, id: u64) -> Option<OverlayBounds>;
}

pub struct OverlayHandle {
	host: std::rc::Rc<dyn OverlayHost>,
	id: u64,
}

impl OverlayHandle {
	pub fn new(host: std::rc::Rc<dyn OverlayHost>, id: u64) -> Self {
		Self { host, id }
	}
	pub fn hide(&self) {
		self.host.hide(self.id);
	}
	pub fn set_hidden(&self, hidden: bool) {
		self.host.set_hidden(self.id, hidden);
	}
	pub fn is_hidden(&self) -> bool {
		self.host.is_hidden(self.id)
	}
	pub fn focus(&self) {
		self.host.focus(self.id);
	}
	pub fn unfocus(&self) {
		self.host.unfocus(self.id, None);
	}
	pub fn unfocus_with_options(&self, options: OverlayUnfocusOptions) {
		self.host.unfocus(self.id, Some(options.target));
	}
	pub fn is_focused(&self) -> bool {
		self.host.is_focused(self.id)
	}
	pub fn get_bounds(&self) -> Option<OverlayBounds> {
		self.host.get_bounds(self.id)
	}
}

pub struct OverlayEntry {
	pub id: u64,
	pub component: Box<dyn Component>,
	pub component_id: usize,
	pub options: Option<OverlayOptions>,
	pub pre_focus: Option<usize>,
	pub hidden: bool,
	pub focus_order: u64,
	pub bounds: Option<OverlayBounds>,
}

#[derive(Debug, Clone, Copy)]
pub struct RenderedOverlayLayout {
	pub entry_id: u64,
	pub component_id: usize,
	pub row: i64,
	pub col: i64,
	pub width: usize,
	pub height: usize,
}

#[derive(Clone)]
enum OverlayBlockedResume {
	RestoreOverlay,
	FocusTarget(Option<usize>),
}

#[derive(Clone)]
enum OverlayFocusRestore {
	Inactive,
	Eligible {
		overlay_id: u64,
	},
	Blocked {
		overlay_id: u64,
		blocked_by: Option<usize>,
		resume: OverlayBlockedResume,
	},
}

#[derive(Default)]
pub enum OverlayFocusRestorePolicy {
	#[default]
	Clear,
	Preserve,
}

#[derive(Debug, Clone, Copy, Default)]
pub struct TuiStopOptions {
	pub preserve_screen: bool,
}

pub struct InputListenerResult {
	pub consume: bool,
	pub data: Option<String>,
}

pub type InputListenerCallback = Box<dyn FnMut(&str) -> Option<InputListenerResult>>;
pub type TerminalColorSchemeListener = Box<dyn FnMut(crate::terminal_colors::TerminalColorScheme)>;

pub struct InputListenerEntry {
	pub id: u64,
	pub callback: InputListenerCallback,
	pub order: u64,
}

pub type TerminalColorLateReply = Box<dyn FnMut(TerminalColors)>;

pub struct TerminalColorQueryState {
	pub foreground: Option<RgbColor>,
	pub background: Option<RgbColor>,
	pub palette: Vec<Option<RgbColor>>,
	pub replied: std::collections::HashSet<String>,
	/// Terminal signalled completion (DA1 or all 18 color replies).
	pub delivered: bool,
	/// The timeout elapsed before `delivered`.
	pub timed_out: bool,
	pub waker: Option<Waker>,
}

impl TerminalColorQueryState {
	pub fn result(&self) -> TerminalColors {
		let palette = if self.palette.len() == 16 && self.palette.iter().all(|color| color.is_some()) {
			Some(self.palette.iter().map(|color| color.unwrap()).collect())
		} else {
			None
		};
		TerminalColors {
			foreground: self.foreground,
			background: self.background,
			palette,
		}
	}
}

pub struct PendingTerminalColorQuery {
	pub shared: Arc<Mutex<TerminalColorQueryState>>,
	pub on_late_reply: Option<TerminalColorLateReply>,
}

/// Future resolved by the terminal's OSC 10/11/4 replies, DA1 reply, or the timeout.
pub struct TerminalColorsFuture {
	shared: Arc<Mutex<TerminalColorQueryState>>,
}

impl Future for TerminalColorsFuture {
	type Output = TerminalColors;

	fn poll(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Self::Output> {
		let mut state = self.shared.lock().unwrap_or_else(|e| e.into_inner());
		state.waker = Some(cx.waker().clone());
		if state.delivered || state.timed_out {
			return Poll::Ready(state.result());
		}
		Poll::Pending
	}
}

pub struct TuiBase {
	pub terminal: Box<dyn Terminal>,
	pub children: Vec<Box<dyn Component>>,
	pub overlays: Vec<OverlayEntry>,
	pub rendered_overlay_layouts: Vec<RenderedOverlayLayout>,
	pub next_overlay_id: u64,
	pub focus_order_counter: u64,
	pub focused_component: Option<usize>,
	overlay_focus_restore: OverlayFocusRestore,
	pub input_listeners: Vec<InputListenerEntry>,
	pub next_listener_id: u64,
	pub listener_order: u64,
	pub show_hardware_cursor: bool,
	pub clear_on_shrink: bool,
	pub full_redraw_count: usize,
	pub stopped: bool,
	pub owns_terminal: bool,
	pub started: bool,
	pub content_changed: bool,
	pub render_requested: bool,
	pub terminal_color_scheme_notifications_enabled: bool,
	pub log_directory: Option<String>,
	pub on_debug: Option<Box<dyn FnMut()>>,
	pub suspend_signal_handler: Option<Box<dyn FnMut()>>,
	pub pending_terminal_color_queries: Vec<PendingTerminalColorQuery>,
	pub terminal_color_scheme_listeners: Vec<(u64, TerminalColorSchemeListener)>,
	pub next_scheme_listener_id: u64,
}

impl TuiBase {
	pub fn new(terminal: Box<dyn Terminal>, show_hardware_cursor: Option<bool>, log_directory: Option<String>) -> Self {
		Self {
			terminal,
			children: Vec::new(),
			overlays: Vec::new(),
			rendered_overlay_layouts: Vec::new(),
			next_overlay_id: 1,
			focus_order_counter: 0,
			focused_component: None,
			overlay_focus_restore: OverlayFocusRestore::Inactive,
			input_listeners: Vec::new(),
			next_listener_id: 1,
			listener_order: 0,
			show_hardware_cursor: show_hardware_cursor.unwrap_or(false),
			clear_on_shrink: false,
			full_redraw_count: 0,
			stopped: false,
			owns_terminal: false,
			started: false,
			content_changed: true,
			render_requested: false,
			terminal_color_scheme_notifications_enabled: false,
			log_directory,
			on_debug: None,
			suspend_signal_handler: None,
			pending_terminal_color_queries: Vec::new(),
			terminal_color_scheme_listeners: Vec::new(),
			next_scheme_listener_id: 1,
		}
	}

	pub fn has_overlay_entries(&self) -> bool {
		!self.overlays.is_empty()
	}

	pub fn add_child(&mut self, component: Box<dyn Component>) {
		self.children.push(component);
	}

	pub fn remove_child(&mut self, component: &dyn Component) {
		let ptr = component as *const dyn Component;
		if let Some(index) = self.children.iter().position(|child| {
			let child_ptr = child.as_ref() as *const dyn Component;
			std::ptr::eq(child_ptr, ptr)
		}) {
			self.children.remove(index);
		}
	}

	pub fn remove_child_by_id(&mut self, id: usize) -> bool {
		let before = self.children.len();
		self.children.retain(|child| {
			let child_id = child.as_ref() as *const dyn Component as *const () as usize;
			child_id != id
		});
		before != self.children.len()
	}

	pub fn component_mut(&mut self, id: usize) -> Option<&mut dyn Component> {
		self.find_component_mut(id)
	}

	pub fn clear(&mut self) {
		self.children.clear();
	}

	pub fn render(&mut self, width: usize) -> Vec<String> {
		let mut lines = Vec::new();
		for child in &mut self.children {
			lines.extend(child.render(width));
		}
		lines
	}

	pub fn invalidate(&mut self) {
		for child in &mut self.children {
			child.invalidate();
		}
		for overlay in &mut self.overlays {
			overlay.component.invalidate();
		}
	}

	pub fn get_show_hardware_cursor(&self) -> bool {
		self.show_hardware_cursor
	}

	pub fn get_clear_on_shrink(&self) -> bool {
		self.clear_on_shrink
	}

	pub fn set_clear_on_shrink(&mut self, enabled: bool) {
		self.clear_on_shrink = enabled;
	}

	/// Set the handler notified when a SIGTSTP arrives while the TUI owns the terminal.
	pub fn set_suspend_signal_handler(&mut self, handler: Option<Box<dyn FnMut()>>) {
		self.suspend_signal_handler = handler;
		crate::terminal::set_suspend_signal_enabled(self.suspend_signal_handler.is_some());
	}

	/// Invoke the suspend handler after the terminal signal handler recorded a request.
	pub fn notify_suspend_signal(&mut self) {
		if let Some(handler) = &mut self.suspend_signal_handler {
			handler();
		}
	}

	fn find_component_mut(&mut self, id: usize) -> Option<&mut dyn Component> {
		for child in &mut self.children {
			if let Some(found) = find_component_mut(child.as_mut(), id) {
				return Some(found);
			}
		}
		for overlay in &mut self.overlays {
			if let Some(found) = find_component_mut(overlay.component.as_mut(), id) {
				return Some(found);
			}
		}
		None
	}

	pub fn focused_component_id(&self) -> Option<usize> {
		self.focused_component
	}

	pub fn forward_focused_input(&mut self, data: &str) -> bool {
		let Some(id) = self.focused_component else {
			return false;
		};
		let release = crate::keys::is_key_release(data);
		let wants_release = self
			.find_component_mut(id)
			.map(|component| component.wants_key_release())
			.unwrap_or(false);
		if release && !wants_release {
			return false;
		}
		if let Some(component) = self.find_component_mut(id) {
			component.handle_input(data);
			return true;
		}
		false
	}

	pub fn focused_component_captures_viewport_input(&mut self) -> bool {
		let Some(id) = self.focused_component else {
			return false;
		};
		self.find_component_mut(id)
			.map(|component| component.captures_viewport_input())
			.unwrap_or(false)
	}

	pub fn sync_focus_for_input(&mut self) {
		let focused = self.focused_component;
		if let Some(focused_id) = focused
			&& let Some(index) = self.overlay_index_by_component(focused_id)
			&& !self.is_overlay_visible_idx(index)
		{
			if let Some(top) = self.get_topmost_visible_overlay() {
				let component_id = self.overlays[top].component_id;
				self.set_focus_component(Some(component_id));
			} else {
				let pre_focus = self.overlays[index].pre_focus;
				self.set_focus_internal(pre_focus, OverlayFocusRestorePolicy::Preserve);
			}
		}
		let focus_is_overlay = self
			.focused_component
			.map(|id| self.overlay_index_by_component(id).is_some())
			.unwrap_or(false);
		if !focus_is_overlay {
			let restore = self.get_visible_overlay_focus_restore();
			match restore {
				OverlayFocusRestore::Eligible { overlay_id } => {
					if let Some(entry) = self.overlays.iter().find(|entry| entry.id == overlay_id) {
						let component_id = entry.component_id;
						self.set_focus_component(Some(component_id));
					}
				}
				OverlayFocusRestore::Blocked {
					overlay_id,
					blocked_by,
					resume,
				} if blocked_by != self.focused_component => match resume {
					OverlayBlockedResume::RestoreOverlay => {
						if let Some(entry) = self.overlays.iter().find(|entry| entry.id == overlay_id) {
							let component_id = entry.component_id;
							self.set_focus_component(Some(component_id));
						}
					}
					OverlayBlockedResume::FocusTarget(target) => {
						self.clear_overlay_focus_restore();
						self.set_focus_component(target);
					}
				},
				_ => {}
			}
		}
	}

	pub fn focusable_of(&mut self, id: usize, focused: bool) {
		if let Some(component) = self.find_component_mut(id)
			&& component.is_focusable()
		{
			component.set_focused(focused);
		}
	}

	pub fn set_show_hardware_cursor(&mut self, enabled: bool) -> bool {
		if self.show_hardware_cursor == enabled {
			return false;
		}
		self.show_hardware_cursor = enabled;
		if !enabled && !self.stopped {
			self.terminal.hide_cursor();
		}
		self.content_changed = true;
		true
	}

	pub fn set_focus_component(&mut self, component: Option<usize>) {
		self.set_focus_internal(component, OverlayFocusRestorePolicy::Clear);
	}

	fn clear_overlay_focus_restore(&mut self) {
		self.overlay_focus_restore = OverlayFocusRestore::Inactive;
	}

	fn clear_overlay_focus_restore_for(&mut self, overlay_id: u64) {
		if let OverlayFocusRestore::Eligible { overlay_id: id } | OverlayFocusRestore::Blocked { overlay_id: id, .. } =
			self.overlay_focus_restore
			&& id == overlay_id
		{
			self.clear_overlay_focus_restore();
		}
	}

	fn is_overlay_visible_idx(&self, index: usize) -> bool {
		let entry = &self.overlays[index];
		if entry.hidden {
			return false;
		}
		if let Some(options) = &entry.options
			&& let Some(visible) = &options.visible
		{
			return visible(self.terminal.columns(), self.terminal.rows());
		}
		true
	}

	fn is_overlay_visible_id(&self, overlay_id: u64) -> bool {
		self.overlays
			.iter()
			.position(|entry| entry.id == overlay_id)
			.map(|index| self.is_overlay_visible_idx(index))
			.unwrap_or(false)
	}

	fn overlay_index_by_id(&self, id: u64) -> Option<usize> {
		self.overlays.iter().position(|entry| entry.id == id)
	}

	fn overlay_index_by_component(&self, component_id: usize) -> Option<usize> {
		self.overlays
			.iter()
			.position(|entry| entry.component_id == component_id)
	}

	fn get_topmost_visible_overlay(&self) -> Option<usize> {
		let mut topmost: Option<usize> = None;
		for index in 0..self.overlays.len() {
			let entry = &self.overlays[index];
			if entry.options.as_ref().map(|o| o.non_capturing()).unwrap_or(false) || !self.is_overlay_visible_idx(index)
			{
				continue;
			}
			match topmost {
				None => topmost = Some(index),
				Some(current) if entry.focus_order > self.overlays[current].focus_order => topmost = Some(index),
				_ => {}
			}
		}
		topmost
	}

	fn is_component_mounted(&self, id: usize) -> bool {
		self.children
			.iter()
			.any(|child| child.as_ref() as *const dyn Component as *const () as usize == id)
	}

	fn is_overlay_focus_ancestor(&self, overlay_index: usize, component: usize) -> bool {
		let mut visited = std::collections::HashSet::new();
		let mut current = self.overlays[overlay_index].pre_focus;
		while let Some(id) = current {
			if !visited.insert(id) {
				break;
			}
			if id == component {
				return true;
			}
			current = self
				.overlays
				.iter()
				.find(|o| o.component_id == id)
				.and_then(|o| o.pre_focus);
		}
		false
	}

	fn get_visible_overlay_focus_restore(&self) -> OverlayFocusRestore {
		match self.overlay_focus_restore.clone() {
			OverlayFocusRestore::Inactive => OverlayFocusRestore::Inactive,
			restore @ OverlayFocusRestore::Eligible { overlay_id }
			| restore @ OverlayFocusRestore::Blocked { overlay_id, .. } => {
				if !self.is_overlay_visible_id(overlay_id) {
					OverlayFocusRestore::Inactive
				} else {
					restore
				}
			}
		}
	}

	fn set_focus_internal(&mut self, component: Option<usize>, policy: OverlayFocusRestorePolicy) {
		self.content_changed = true;
		let previous_focus = self.focused_component;
		let mut next_focus = component;
		let previous_focused_overlay = previous_focus
			.and_then(|id| self.overlay_index_by_component(id))
			.filter(|&index| self.is_overlay_visible_idx(index));
		let next_is_overlay = next_focus
			.map(|id| self.overlay_index_by_component(id).is_some())
			.unwrap_or(false);
		let restore_state = self.get_visible_overlay_focus_restore();
		if let Some(target) = next_focus {
			if !next_is_overlay {
				let handled = match &restore_state {
					OverlayFocusRestore::Blocked {
						overlay_id,
						blocked_by,
						resume,
					} if *blocked_by == previous_focus => {
						let resume_to_focus_target = matches!(resume, OverlayBlockedResume::FocusTarget(_));
						let blocked_id = blocked_by.unwrap_or_default();
						if resume_to_focus_target || !self.is_component_mounted(blocked_id) {
							next_focus =
								self.resolve_blocked_overlay_focus_resume(*overlay_id, blocked_id, resume.clone());
						} else {
							self.overlay_focus_restore = OverlayFocusRestore::Blocked {
								overlay_id: *overlay_id,
								blocked_by: Some(target),
								resume: resume.clone(),
							};
						}
						true
					}
					_ => false,
				};
				if !handled
					&& let Some(prev_overlay) = previous_focused_overlay
					&& !matches!(restore_state, OverlayFocusRestore::Inactive)
					&& let OverlayFocusRestore::Eligible {
						overlay_id: restore_overlay,
					} = restore_state
					&& self.overlays[prev_overlay].id == restore_overlay
					&& !self.is_overlay_focus_ancestor(prev_overlay, target)
				{
					let overlay_id = self.overlays[prev_overlay].id;
					self.overlay_focus_restore = OverlayFocusRestore::Blocked {
						overlay_id,
						blocked_by: Some(target),
						resume: OverlayBlockedResume::RestoreOverlay,
					};
				}
			}
		} else {
			match restore_state {
				OverlayFocusRestore::Blocked {
					overlay_id,
					blocked_by,
					resume,
				} if blocked_by == previous_focus => {
					next_focus =
						self.resolve_blocked_overlay_focus_resume(overlay_id, blocked_by.unwrap_or_default(), resume);
				}
				_ => {
					if matches!(policy, OverlayFocusRestorePolicy::Clear) {
						self.clear_overlay_focus_restore();
					}
				}
			}
		}
		if let Some(prev) = previous_focus {
			self.focusable_of(prev, false);
		}
		self.focused_component = next_focus;
		if let Some(next) = next_focus {
			self.focusable_of(next, true);
		}
		if let Some(focused_id) = next_focus
			&& let Some(index) = self.overlay_index_by_component(focused_id)
			&& self.is_overlay_visible_idx(index)
		{
			self.overlay_focus_restore = OverlayFocusRestore::Eligible {
				overlay_id: self.overlays[index].id,
			};
		}
	}

	fn resolve_blocked_overlay_focus_resume(
		&mut self,
		overlay_id: u64,
		_blocked_by: usize,
		resume: OverlayBlockedResume,
	) -> Option<usize> {
		match resume {
			OverlayBlockedResume::RestoreOverlay => self
				.overlays
				.iter()
				.find(|entry| entry.id == overlay_id)
				.map(|entry| entry.component_id),
			OverlayBlockedResume::FocusTarget(target) => {
				self.clear_overlay_focus_restore();
				target
			}
		}
	}

	fn retarget_overlay_pre_focus(&mut self, removed_component_id: usize, removed_pre_focus: Option<usize>) {
		for overlay in &mut self.overlays {
			if overlay.pre_focus == Some(removed_component_id) {
				overlay.pre_focus = removed_pre_focus;
			}
		}
	}

	pub fn show_overlay_internal(&mut self, component: Box<dyn Component>, options: Option<OverlayOptions>) -> u64 {
		let component_id = component_id(component.as_ref());
		let id = self.next_overlay_id;
		self.next_overlay_id += 1;
		self.focus_order_counter += 1;
		let pre_focus = self.focused_component;
		let entry = OverlayEntry {
			id,
			component,
			component_id,
			options,
			pre_focus,
			hidden: false,
			focus_order: self.focus_order_counter,
			bounds: None,
		};
		let non_capturing = entry.options.as_ref().map(|o| o.non_capturing()).unwrap_or(false);
		self.overlays.push(entry);
		let visible = self.is_overlay_visible_id(id);
		if visible && !non_capturing {
			self.set_focus_component(Some(component_id));
		}
		if !self.stopped {
			self.terminal.hide_cursor();
		}
		self.content_changed = true;
		id
	}

	pub fn hide_overlay_by_id(&mut self, id: u64) -> bool {
		let Some(index) = self.overlay_index_by_id(id) else {
			return false;
		};
		self.clear_overlay_focus_restore_for(id);
		let removed = self.overlays.remove(index);
		self.retarget_overlay_pre_focus(removed.component_id, removed.pre_focus);
		if self.focused_component == Some(removed.component_id) {
			let top_visible = self
				.get_topmost_visible_overlay()
				.map(|idx| self.overlays[idx].component_id);
			self.set_focus_component(top_visible.or(removed.pre_focus));
		}
		if self.overlays.is_empty() && !self.stopped {
			self.terminal.hide_cursor();
		}
		self.content_changed = true;
		true
	}

	pub fn hide_topmost_overlay(&mut self) -> bool {
		let Some(last) = self.overlays.last().map(|entry| entry.id) else {
			return false;
		};
		self.clear_overlay_focus_restore_for(last);
		let removed = self.overlays.pop().unwrap();
		self.retarget_overlay_pre_focus(removed.component_id, removed.pre_focus);
		if self.focused_component == Some(removed.component_id) {
			let top_visible = self
				.get_topmost_visible_overlay()
				.map(|idx| self.overlays[idx].component_id);
			self.set_focus_component(top_visible.or(removed.pre_focus));
		}
		if self.overlays.is_empty() && !self.stopped {
			self.terminal.hide_cursor();
		}
		self.content_changed = true;
		true
	}

	pub fn set_overlay_hidden(&mut self, id: u64, hidden: bool) -> bool {
		let Some(index) = self.overlay_index_by_id(id) else {
			return false;
		};
		if self.overlays[index].hidden == hidden {
			return false;
		}
		let component_id = self.overlays[index].component_id;
		let non_capturing = self.overlays[index]
			.options
			.as_ref()
			.map(|o| o.non_capturing())
			.unwrap_or(false);
		self.overlays[index].hidden = hidden;
		if hidden {
			self.clear_overlay_focus_restore_for(id);
			if self.focused_component == Some(component_id) {
				let top_visible = self
					.get_topmost_visible_overlay()
					.map(|idx| self.overlays[idx].component_id);
				let pre_focus = self.overlays[index].pre_focus;
				self.set_focus_component(top_visible.or(pre_focus));
			}
		} else if !non_capturing && self.is_overlay_visible_id(id) {
			self.focus_order_counter += 1;
			let order = self.focus_order_counter;
			self.overlays[index].focus_order = order;
			self.set_focus_component(Some(component_id));
		}
		self.content_changed = true;
		true
	}

	pub fn focus_overlay_id(&mut self, id: u64) -> bool {
		let Some(index) = self.overlay_index_by_id(id) else {
			return false;
		};
		if !self.is_overlay_visible_idx(index) {
			return false;
		}
		self.focus_order_counter += 1;
		let order = self.focus_order_counter;
		self.overlays[index].focus_order = order;
		let component_id = self.overlays[index].component_id;
		self.set_focus_component(Some(component_id));
		self.content_changed = true;
		true
	}

	pub fn unfocus_overlay_id(&mut self, id: u64, target: Option<Option<usize>>) -> bool {
		let Some(index) = self.overlay_index_by_id(id) else {
			return false;
		};
		let component_id = self.overlays[index].component_id;
		let is_focused = self.focused_component == Some(component_id);
		let has_pending_restore = match &self.overlay_focus_restore {
			OverlayFocusRestore::Blocked { overlay_id, .. } => *overlay_id == id,
			_ => false,
		};
		if !is_focused && !has_pending_restore {
			return false;
		}
		if let OverlayFocusRestore::Blocked {
			overlay_id, blocked_by, ..
		} = &self.overlay_focus_restore
			&& *overlay_id == id
			&& self.focused_component == *blocked_by
		{
			if let Some(target) = target {
				let blocked = *blocked_by;
				self.overlay_focus_restore = OverlayFocusRestore::Blocked {
					overlay_id: id,
					blocked_by: blocked,
					resume: OverlayBlockedResume::FocusTarget(target),
				};
			} else {
				self.clear_overlay_focus_restore();
			}
			self.content_changed = true;
			return true;
		}
		self.clear_overlay_focus_restore_for(id);
		if is_focused || target.is_some() {
			let top_visible = self.get_topmost_visible_overlay();
			let fallback_target = top_visible
				.filter(|&idx| self.overlays[idx].id != id)
				.map(|idx| self.overlays[idx].component_id)
				.or(self.overlays[index].pre_focus);
			self.set_focus_component(match target {
				Some(target) => target,
				None => fallback_target,
			});
		}
		self.content_changed = true;
		true
	}

	pub fn is_overlay_focused_id(&self, id: u64) -> bool {
		self.overlays
			.iter()
			.find(|entry| entry.id == id)
			.map(|entry| self.focused_component == Some(entry.component_id))
			.unwrap_or(false)
	}

	pub fn overlay_bounds_for_id(&self, id: u64) -> Option<OverlayBounds> {
		let index = self.overlay_index_by_id(id)?;
		if !self.is_overlay_visible_idx(index) {
			return None;
		}
		self.overlays[index].bounds
	}

	pub fn is_overlay_focused(&self) -> bool {
		self.overlays.iter().enumerate().any(|(index, entry)| {
			self.focused_component == Some(entry.component_id) && self.is_overlay_visible_idx(index)
		})
	}

	pub fn has_overlay(&self) -> bool {
		(0..self.overlays.len()).any(|index| self.is_overlay_visible_idx(index))
	}

	fn resolve_overlay_layout(
		&self,
		options: Option<&OverlayOptions>,
		overlay_height: i64,
		term_width: i64,
		term_height: i64,
	) -> (usize, i64, i64, Option<usize>) {
		let default = OverlayOptions::default();
		let opt = options.unwrap_or(&default);
		let margin = match opt.margin.unwrap_or_default() {
			OverlayMarginSpec::Number(value) => OverlayMargin {
				top: value,
				right: value,
				bottom: value,
				left: value,
			},
			OverlayMarginSpec::Edges(edges) => edges,
			OverlayMarginSpec::None => OverlayMargin::default(),
		};
		let margin_top = margin.top.max(0);
		let margin_right = margin.right.max(0);
		let margin_bottom = margin.bottom.max(0);
		let margin_left = margin.left.max(0);
		let avail_width = (term_width - margin_left - margin_right).max(1);
		let avail_height = (term_height - margin_top - margin_bottom).max(1);

		let parse_size = |value: Option<SizeValue>, reference: i64| -> Option<i64> {
			match value {
				None => None,
				Some(SizeValue::Number(n)) => Some(n),
				Some(SizeValue::Percent(p)) => Some(((reference as f64 * p) / 100.0).floor() as i64),
			}
		};

		let mut width = parse_size(opt.width, term_width).unwrap_or(80.min(avail_width));
		if let Some(min_width) = opt.min_width {
			width = width.max(min_width as i64);
		}
		width = width.clamp(1, avail_width);

		let mut max_height = parse_size(opt.max_height, term_height);
		if let Some(mh) = max_height {
			max_height = Some(mh.clamp(1, avail_height));
		}
		let effective_height = match max_height {
			Some(mh) => overlay_height.min(mh),
			None => overlay_height,
		};

		let anchor = opt.anchor.unwrap_or(OverlayAnchor::Center);
		let resolve_anchor_row = |anchor: OverlayAnchor, height: i64, avail_height: i64, margin_top: i64| -> i64 {
			match anchor {
				OverlayAnchor::TopLeft | OverlayAnchor::TopCenter | OverlayAnchor::TopRight => margin_top,
				OverlayAnchor::BottomLeft | OverlayAnchor::BottomCenter | OverlayAnchor::BottomRight => {
					margin_top + avail_height - height
				}
				OverlayAnchor::LeftCenter | OverlayAnchor::Center | OverlayAnchor::RightCenter => {
					margin_top + (avail_height - height) / 2
				}
			}
		};
		let resolve_anchor_col = |anchor: OverlayAnchor, width: i64, avail_width: i64, margin_left: i64| -> i64 {
			match anchor {
				OverlayAnchor::TopLeft | OverlayAnchor::LeftCenter | OverlayAnchor::BottomLeft => margin_left,
				OverlayAnchor::TopRight | OverlayAnchor::RightCenter | OverlayAnchor::BottomRight => {
					margin_left + avail_width - width
				}
				OverlayAnchor::TopCenter | OverlayAnchor::Center | OverlayAnchor::BottomCenter => {
					margin_left + (avail_width - width) / 2
				}
			}
		};

		let mut row = match opt.row {
			Some(SizeValue::Percent(percent)) => {
				let max_row = (avail_height - effective_height).max(0);
				margin_top + ((max_row as f64 * percent / 100.0).floor() as i64)
			}
			Some(SizeValue::Number(value)) => value,
			None => resolve_anchor_row(anchor, effective_height, avail_height, margin_top),
		};
		let mut col = match opt.col {
			Some(SizeValue::Percent(percent)) => {
				let max_col = (avail_width - width).max(0);
				margin_left + ((max_col as f64 * percent / 100.0).floor() as i64)
			}
			Some(SizeValue::Number(value)) => value,
			None => resolve_anchor_col(anchor, width, avail_width, margin_left),
		};
		if let Some(offset_y) = opt.offset_y {
			row += offset_y;
		}
		if let Some(offset_x) = opt.offset_x {
			col += offset_x;
		}
		row = row.max(margin_top).min(term_height - margin_bottom - effective_height);
		col = col.max(margin_left).min(term_width - margin_right - width);
		(width as usize, row, col, max_height.map(|mh| mh as usize))
	}

	pub fn composite_overlays(&mut self, lines: Vec<String>, term_width: usize, term_height: usize) -> Vec<String> {
		if self.overlays.is_empty() {
			self.rendered_overlay_layouts.clear();
			return lines;
		}
		let mut result = lines;
		for entry in &mut self.overlays {
			entry.bounds = None;
		}
		let mut visible_indices: Vec<usize> = (0..self.overlays.len())
			.filter(|&index| self.is_overlay_visible_idx(index))
			.collect();
		visible_indices.sort_by_key(|&index| self.overlays[index].focus_order);
		struct Rendered {
			entry_id: u64,
			component_id: usize,
			overlay_lines: Vec<String>,
			row: i64,
			col: i64,
			width: usize,
		}
		let mut rendered: Vec<Rendered> = Vec::new();
		let mut min_lines_needed = result.len();
		let term_width_i = term_width as i64;
		let term_height_i = term_height as i64;
		for index in visible_indices {
			let options = self.overlays[index].options.take();
			let (width, _row0, _col0, max_height) =
				self.resolve_overlay_layout(options.as_ref(), 0, term_width_i, term_height_i);
			let mut overlay_lines = self.overlays[index].component.render(width);
			overlay_lines = overlay_lines
				.iter()
				.map(|line| self.resolve_fake_cursor(line))
				.collect();
			if let Some(max_height) = max_height
				&& overlay_lines.len() > max_height
			{
				overlay_lines.truncate(max_height);
			}
			let (_, row, col, _) = self.resolve_overlay_layout(
				options.as_ref(),
				overlay_lines.len() as i64,
				term_width_i,
				term_height_i,
			);
			self.overlays[index].options = options;
			self.overlays[index].bounds = Some(OverlayBounds {
				row,
				col,
				width,
				height: overlay_lines.len(),
			});
			min_lines_needed = min_lines_needed.max((row as usize) + overlay_lines.len());
			let id = self.overlays[index].id;
			let component_id = self.overlays[index].component_id;
			rendered.push(Rendered {
				entry_id: id,
				component_id,
				overlay_lines,
				row,
				col,
				width,
			});
		}
		self.rendered_overlay_layouts = rendered
			.iter()
			.map(|item| RenderedOverlayLayout {
				entry_id: item.entry_id,
				component_id: item.component_id,
				row: item.row,
				col: item.col,
				width: item.width,
				height: item.overlay_lines.len(),
			})
			.collect();
		let working_height = result.len().max(term_height).max(min_lines_needed);
		while result.len() < working_height {
			result.push(String::new());
		}
		let viewport_start = working_height.saturating_sub(term_height);
		for item in rendered {
			let bounds = OverlayBounds {
				row: item.row,
				col: item.col,
				width: item.width,
				height: item.overlay_lines.len(),
			};
			hide_images_under_overlay(&mut result, bounds, viewport_start);
			for (i, overlay_line) in item.overlay_lines.iter().enumerate() {
				let idx = viewport_start as i64 + item.row + i as i64;
				if idx >= 0 && (idx as usize) < result.len() {
					let truncated = if visible_width(overlay_line) > item.width {
						slice_by_column(overlay_line, 0, item.width, true)
					} else {
						overlay_line.clone()
					};
					let base = result[idx as usize].clone();
					result[idx as usize] =
						composite_tui_line(&base, &truncated, item.col as i32, item.width as i32, term_width as i32);
				}
			}
		}
		result
	}

	pub fn apply_line_resets(lines: &mut [String]) {
		for line in lines.iter_mut() {
			if !is_image_line(line) {
				*line = format!("{}{}", Self::prepare_text_line(line), SEGMENT_RESET);
			}
		}
	}

	pub fn prepare_text_line(line: &str) -> String {
		let without_markers = if line.contains(CURSOR_MARKER) {
			line.replace(CURSOR_MARKER, "")
		} else {
			line.to_string()
		};
		crate::utils::normalize_terminal_output(&without_markers)
	}

	pub fn extract_cursor_position(&self, lines: &mut [String], height: usize) -> Option<(usize, usize)> {
		let viewport_top = lines.len().saturating_sub(height);
		for row in (viewport_top..lines.len()).rev() {
			let line = &lines[row];
			if let Some(marker_index) = line.find(CURSOR_MARKER) {
				let before = &line[..marker_index];
				let col = visible_width(before);
				lines[row] = line.replace(CURSOR_MARKER, "");
				return Some((row, col));
			}
		}
		None
	}

	pub fn resolve_fake_cursors(&self, lines: Vec<String>) -> Vec<String> {
		lines.iter().map(|line| self.resolve_fake_cursor(line)).collect()
	}

	pub fn resolve_fake_cursor(&self, line: &str) -> String {
		if !line.contains(FAKE_CURSOR_START) {
			return line.to_string();
		}
		let mut resolved = if self.show_hardware_cursor {
			strip_focused_fake_cursor(line)
		} else {
			line.to_string()
		};
		resolved = resolved.replace(FAKE_CURSOR_START, "\x1b[7m");
		resolved = resolved.replace(FAKE_CURSOR_END, "\x1b[27m");
		resolved
	}

	pub fn get_exit_restore_prefix(&self) -> String {
		format!(
			"{}\x1b[?25h",
			if self.terminal_color_scheme_notifications_enabled {
				"\x1b[?2031l"
			} else {
				""
			}
		)
	}

	pub fn get_exit_restore_suffix(&self) -> String {
		String::new()
	}

	pub fn input_listener_add(&mut self, callback: InputListenerCallback) -> u64 {
		let id = self.next_listener_id;
		self.next_listener_id += 1;
		self.listener_order += 1;
		let order = self.listener_order;
		self.input_listeners.push(InputListenerEntry { id, callback, order });
		id
	}

	pub fn input_listener_remove(&mut self, id: u64) {
		self.input_listeners.retain(|listener| listener.id != id);
	}

	pub fn set_terminal_color_scheme_notifications(&mut self, enabled: bool) -> bool {
		if self.terminal_color_scheme_notifications_enabled == enabled {
			return false;
		}
		self.terminal_color_scheme_notifications_enabled = enabled;
		if !self.stopped {
			self.terminal.write(if enabled { "\x1b[?2031h" } else { "\x1b[?2031l" });
		}
		true
	}

	pub fn add_terminal_color_scheme_listener(&mut self, listener: TerminalColorSchemeListener) -> u64 {
		let id = self.next_scheme_listener_id;
		self.next_scheme_listener_id += 1;
		self.terminal_color_scheme_listeners.push((id, listener));
		id
	}

	pub fn query_terminal_colors(
		&mut self,
		timeout_ms: u64,
		on_late_reply: Option<TerminalColorLateReply>,
	) -> TerminalColorsFuture {
		let shared = Arc::new(Mutex::new(TerminalColorQueryState {
			foreground: None,
			background: None,
			palette: vec![None; 16],
			replied: std::collections::HashSet::new(),
			delivered: false,
			timed_out: false,
			waker: None,
		}));
		self.pending_terminal_color_queries.push(PendingTerminalColorQuery {
			shared: shared.clone(),
			on_late_reply,
		});
		self.terminal.write(TERMINAL_COLOR_QUERY);
		let timer_shared = shared.clone();
		std::thread::spawn(move || {
			if timeout_ms > 0 {
				std::thread::sleep(Duration::from_millis(timeout_ms));
			}
			let mut state = timer_shared.lock().unwrap_or_else(|e| e.into_inner());
			if !state.delivered && !state.timed_out {
				state.timed_out = true;
				if let Some(waker) = state.waker.take() {
					drop(state);
					waker.wake();
				}
			}
		});
		TerminalColorsFuture { shared }
	}

	/// Consume an OSC 10/11/4 color reply or a DA1 device-attributes reply belonging to the oldest
	/// pending terminal color query. Returns true when the input belonged to a query.
	pub fn consume_terminal_color_response(&mut self, data: &str) -> bool {
		if self.pending_terminal_color_queries.is_empty() {
			return false;
		}
		if is_device_attributes_response(data) {
			let query = self.pending_terminal_color_queries.remove(0);
			let mut call_late = false;
			let result;
			{
				let mut state = query.shared.lock().unwrap_or_else(|e| e.into_inner());
				result = state.result();
				if !state.delivered {
					if state.timed_out {
						call_late = true;
					} else {
						state.delivered = true;
						if let Some(waker) = state.waker.take() {
							waker.wake();
						}
					}
				}
			}
			if call_late && let Some(mut callback) = query.on_late_reply {
				callback(result);
			}
			return true;
		}
		let Some((target, rgb)) = crate::terminal_colors::parse_osc_color_response(data) else {
			return false;
		};
		let key = match target {
			OscColorTarget::Foreground => "foreground".to_string(),
			OscColorTarget::Background => "background".to_string(),
			OscColorTarget::Index(index) => index.to_string(),
		};
		let shared = self.pending_terminal_color_queries[0].shared.clone();
		let mut call_late = false;
		let result;
		{
			let mut state = shared.lock().unwrap_or_else(|e| e.into_inner());
			if state.delivered {
				return true;
			}
			if !state.replied.insert(key) {
				return true;
			}
			match target {
				OscColorTarget::Foreground => state.foreground = rgb,
				OscColorTarget::Background => state.background = rgb,
				OscColorTarget::Index(index) if (index as usize) < 16 => {
					state.palette[index as usize] = rgb;
				}
				_ => {}
			}
			result = state.result();
			if state.replied.len() == 18 {
				if state.timed_out {
					call_late = true;
					state.delivered = true;
				} else {
					state.delivered = true;
					if let Some(waker) = state.waker.take() {
						waker.wake();
					}
				}
			}
		}
		if call_late && let Some(mut callback) = self.pending_terminal_color_queries[0].on_late_reply.take() {
			callback(result);
		}
		true
	}

	pub fn consume_terminal_color_scheme_report(&mut self, data: &str) -> bool {
		let Some(scheme) = crate::terminal_colors::parse_terminal_color_scheme_report(data) else {
			return false;
		};
		let mut listeners = std::mem::take(&mut self.terminal_color_scheme_listeners);
		for (_, listener) in &mut listeners {
			listener(scheme);
		}
		if self.terminal_color_scheme_listeners.is_empty() {
			self.terminal_color_scheme_listeners = listeners;
		} else {
			listeners.extend(std::mem::take(&mut self.terminal_color_scheme_listeners));
			self.terminal_color_scheme_listeners = listeners;
		}
		true
	}

	pub fn remove_terminal_color_scheme_listener(&mut self, id: u64) {
		self.terminal_color_scheme_listeners
			.retain(|(listener_id, _)| *listener_id != id);
	}
}

/// Shared public TUI surface implemented by both concrete renderers.
pub trait Tui {
	fn mode(&self) -> &'static str {
		"regular"
	}
	fn add_child(&mut self, component: Box<dyn Component>);
	fn remove_child(&mut self, component: &dyn Component);
	fn remove_child_by_id(&mut self, id: usize) -> bool;
	fn clear(&mut self);
	fn children_ids(&self) -> Vec<usize>;
	fn with_child_mut(&mut self, id: usize, visitor: &mut dyn FnMut(&mut dyn Component)) -> bool;
	fn take_children(&mut self) -> Vec<Box<dyn Component>>;
	fn set_children(&mut self, children: Vec<Box<dyn Component>>);
	fn set_focus_component_id(&mut self, id: Option<usize>);
	fn focused_component_id(&self) -> Option<usize>;
	fn show_overlay(&mut self, component: Box<dyn Component>, options: Option<OverlayOptions>) -> OverlayHandle;
	fn hide_overlay(&mut self);
	fn has_overlay(&self) -> bool;
	fn start(&mut self);
	fn stop(&mut self);
	fn stop_with_options(&mut self, options: TuiStopOptions);
	fn render_now(&mut self);
	fn request_render(&mut self, force: bool);
	fn request_view_render(&mut self);
	fn invalidate(&mut self);
	fn terminal_columns(&self) -> usize;
	fn terminal_rows(&self) -> usize;
	fn get_show_hardware_cursor(&self) -> bool;
	fn set_show_hardware_cursor(&mut self, enabled: bool);
	fn set_on_debug(&mut self, _callback: Option<Box<dyn FnMut()>>) {}
	fn set_suspend_signal_handler(&mut self, _handler: Option<Box<dyn FnMut()>>) {}
	fn notify_suspend_signal(&mut self) {}
	fn get_clear_on_shrink(&self) -> bool;
	fn set_clear_on_shrink(&mut self, enabled: bool);
	fn add_input_listener(&mut self, listener: InputListenerCallback) -> u64;
	fn remove_input_listener(&mut self, id: u64);
	fn poll_terminal_events(&mut self);
	fn query_terminal_colors(
		&mut self,
		timeout_ms: u64,
		on_late_reply: Option<TerminalColorLateReply>,
	) -> TerminalColorsFuture;
	fn add_terminal_color_scheme_listener(&mut self, listener: TerminalColorSchemeListener) -> u64;
	fn remove_terminal_color_scheme_listener(&mut self, id: u64);
	fn set_terminal_color_scheme_notifications(&mut self, enabled: bool);
	fn set_layout_root(&mut self, _component: Option<Box<dyn Component>>) {}
	fn layout_root_id(&self) -> Option<usize> {
		None
	}
	fn take_layout_root(&mut self) -> Option<Box<dyn Component>> {
		None
	}
}

fn strip_focused_fake_cursor(line: &str) -> String {
	let mut out = String::with_capacity(line.len());
	let mut rest = line;
	while let Some(marker) = rest.find(CURSOR_MARKER) {
		let before = &rest[..marker];
		out.push_str(before);
		out.push_str(CURSOR_MARKER);
		rest = &rest[marker + CURSOR_MARKER.len()..];
		if let Some(after_start) = rest.strip_prefix(FAKE_CURSOR_START) {
			if let Some(end) = after_start.find(FAKE_CURSOR_END) {
				out.push_str(&after_start[..end]);
				rest = &after_start[end + FAKE_CURSOR_END.len()..];
			} else {
				out.push_str(after_start);
				rest = "";
			}
		}
	}
	out.push_str(rest);
	out
}

fn hide_images_under_overlay(lines: &mut [String], overlay: OverlayBounds, viewport_start: usize) {
	if overlay.height == 0 {
		return;
	}
	let max_kitty_rows = crate::terminal_image::get_max_kitty_image_rows();
	let start = viewport_start.saturating_sub(max_kitty_rows);
	for (index, line) in lines.iter_mut().enumerate().skip(start) {
		let Some(extent) = crate::terminal_image::get_image_line_extent(line) else {
			continue;
		};
		let first_row = index as i64 + extent.first_row as i64 - viewport_start as i64;
		let last_row = index as i64 + extent.last_row as i64 - viewport_start as i64;
		if first_row < overlay.row + overlay.height as i64
			&& last_row >= overlay.row
			&& (extent.start_col as i64) < overlay.col + overlay.width as i64
			&& (extent.end_col as i64) > overlay.col
		{
			*line = crate::terminal_image::strip_image_sequences(line);
		}
	}
}

fn is_device_attributes_response(data: &str) -> bool {
	if !data.starts_with("\x1b[?") || !data.ends_with('c') {
		return false;
	}
	let inner = &data[3..data.len() - 1];
	!inner.is_empty() && inner.bytes().all(|b| b.is_ascii_digit() || b == b';')
}

#[cfg(test)]
mod tests {
	use super::*;
	use crate::utils::strip_terminal_sequences;

	#[test]
	fn composite_overlays_at_column() {
		let result = composite_tui_line("abcdefghij", "XY", 3, 2, 10);
		assert_eq!(strip_terminal_sequences(&result), "abcXYfghij");
		assert_eq!(visible_width(&result), 10);
	}

	#[test]
	fn composite_skips_image_lines() {
		let image = "\x1b_Gf=100;AAAA\x1b\\";
		assert_eq!(composite_tui_line(image, "XY", 0, 2, 10), image);
	}

	#[derive(Default)]
	struct RowComponent {
		height: usize,
		handled_rows: Vec<i32>,
	}

	impl Component for RowComponent {
		fn render(&mut self, _width: usize) -> Vec<String> {
			vec![String::new(); self.height]
		}

		fn handle_mouse(&mut self, event: &TuiMouseEvent) -> Option<TuiMouseEventResult> {
			self.handled_rows.push(event.y);
			Some(TuiMouseEventResult::handled())
		}
	}

	#[test]
	fn container_routes_mouse_by_row() {
		let mut container = Container::new();
		container.add_child(Box::new(RowComponent {
			height: 2,
			handled_rows: Vec::new(),
		}));
		container.add_child(Box::new(RowComponent {
			height: 3,
			handled_rows: Vec::new(),
		}));
		let event = TuiMouseEvent {
			event_type: TuiMouseEventType::Press,
			button: TuiMouseButton::Left,
			x: 0,
			y: 3,
			screen_x: 0,
			screen_y: 3,
			width: 10,
			height: 5,
			shift: false,
			alt: false,
			ctrl: false,
			wheel_delta: None,
			click_count: None,
		};
		let result = container.handle_mouse(&event);
		assert!(result.map(|r| r.handled).unwrap_or(false));
	}
}
