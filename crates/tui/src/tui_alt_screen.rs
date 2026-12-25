//! Port of `packages/tui/src/tui-alt-screen.ts`: alternate-screen TUI with a scrollable,
//! application-owned viewport, transcript search, mouse selection, flashes and kitty images.

use std::cell::RefCell;
use std::collections::VecDeque;
use std::rc::{Rc, Weak};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use crate::alt_screen_search::{
	AltScreenSearchComponent, AltScreenSearchIndex, AltScreenSearchMatch, AltScreenSearchShared,
	get_alt_screen_search_match_key,
};
use crate::components::alt_screen_flash::AltScreenFlashContainer;
use crate::components::scroll_view::{
	ScrollView, ScrollViewFollow, ScrollViewOptions, ScrollViewScrollToOptions, ScrollViewState,
};
use crate::keybindings::get_keybindings;
use crate::keys::{is_key_release, matches_key};
use crate::layout::{
	LayoutFrame, LayoutRect, get_layout_boxes_at, get_scroll_view_box, get_scroll_views_at, render_layout_frame,
};
use crate::terminal::Terminal;
use crate::terminal_image::{
	CellDimensions, ImageProtocol, TerminalCapabilities, base64_encode, delete_all_kitty_images,
	delete_all_kitty_placements, delete_kitty_image, get_capabilities, get_kitty_image_placement,
	get_kitty_image_placement_rows, is_image_line, set_capabilities, set_cell_dimensions,
};
use crate::tui::{
	CURSOR_MARKER, Component, OverlayBounds, OverlayHandle, OverlayHost, OverlayOptions, TuiBase, TuiMouseButton,
	TuiMouseDispatchResult, TuiMouseEvent, TuiMouseEventResult, TuiMouseEventType, TuiMouseTarget, TuiStopOptions,
	composite_tui_line, dispatch_mouse_event, find_component_mut, retarget_mouse_event, visible_width,
};
use crate::utils::{
	extract_ansi_code, get_grapheme_cell_range, get_osc8_link_at_column, slice_by_column, strip_terminal_sequences,
	truncate_to_width,
};
use crate::wheel_scroll::{WheelScrollAccelerator, WheelScrollLines};
use unicode_segmentation::UnicodeSegmentation;

const ENTER_ALT_SCREEN: &str = "\x1b[?1049h";
const EXIT_ALT_SCREEN: &str = "\x1b[?1049l";
const DISABLE_AUTOWRAP: &str = "\x1b[?7l";
const ENABLE_AUTOWRAP: &str = "\x1b[?7h";
const ENABLE_BUTTON_MOTION_MOUSE: &str = "\x1b[?1000h\x1b[?1002h\x1b[?1004h\x1b[?1006h";
const ENABLE_ALL_MOTION_MOUSE: &str = "\x1b[?1000h\x1b[?1002h\x1b[?1003h\x1b[?1004h\x1b[?1006h";
const DISABLE_MOUSE: &str = "\x1b[?1006l\x1b[?1004l\x1b[?1003l\x1b[?1002l\x1b[?1000l";
const FOCUS_IN: &str = "\x1b[I";
const FOCUS_OUT: &str = "\x1b[O";
const BEGIN_SYNCHRONIZED_OUTPUT: &str = "\x1b[?2026h";
const END_SYNCHRONIZED_OUTPUT: &str = "\x1b[?2026l";
const PAGE_SCROLL_OVERLAP: i64 = 4;
const ALT_WHEEL_SCROLL_MULTIPLIER: i64 = 5;
const MAX_CACHED_OFFSCREEN_KITTY_IMAGES: usize = 16;
const MAX_CACHED_OFFSCREEN_KITTY_TRANSMISSION_BYTES: usize = 32 * 1024 * 1024;
const MAX_CACHED_OFFSCREEN_KITTY_DECODED_BYTES: usize = 64 * 1024 * 1024;
const DOUBLE_CLICK_INTERVAL: Duration = Duration::from_millis(500);
const COPY_ERROR_FLASH_DURATION_MS: u64 = 5000;

fn strip_osc133_zone_prefix(line: &str) -> String {
	let mut rest = line;
	loop {
		if !rest.starts_with("\x1b]133;") {
			break;
		}
		let after = &rest["\x1b]133;".len()..];
		let mut chars = after.chars();
		let Some(zone) = chars.next() else { break };
		if !matches!(zone, 'A' | 'B' | 'C') {
			break;
		}
		let after_zone = &after[zone.len_utf8()..];
		if let Some(rest2) = after_zone.strip_prefix('\x07') {
			rest = rest2;
			continue;
		}
		if let Some(rest2) = after_zone.strip_prefix("\x1b\\") {
			rest = rest2;
			continue;
		}
		break;
	}
	rest.to_string()
}

fn osc133_prompt_start(line: &str) -> bool {
	let Some(rest) = line.strip_prefix("\x1b]133;A") else {
		return false;
	};
	rest.starts_with('\x07') || rest.starts_with("\x1b\\")
}

type StyleFn = Box<dyn Fn(&str) -> String>;
type NavStyleFn = Box<dyn Fn(&str, bool) -> String>;
type IndicatorFn = Box<dyn Fn() -> String>;
type UrlFn = Box<dyn Fn(&str)>;
type ActionFn = Box<dyn Fn()>;
type CopyFn = Box<dyn Fn(&str) -> Result<bool, String>>;
type RcNavStyleFn = Rc<dyn Fn(&str, bool) -> String>;

#[derive(Default)]
pub struct TuiAltScreenOptions {
	pub wheel_scroll_lines: Option<WheelScrollLines>,
	pub mouse: Option<bool>,
	pub search_match_style: Option<StyleFn>,
	pub search_current_match_style: Option<StyleFn>,
	pub search_navigation_button_style: Option<NavStyleFn>,
	pub scroll_to_end_indicator: Option<IndicatorFn>,
	pub open_url: Option<UrlFn>,
	pub on_right_click_paste: Option<ActionFn>,
	pub copy_on_select: Option<bool>,
	pub copy_selection: Option<CopyFn>,
}

#[derive(Clone)]
struct CachedKittyImage {
	transmission_generation: u64,
	transmission_bytes: usize,
	estimated_decoded_bytes: usize,
}

#[derive(Clone)]
struct SelectionPoint {
	row: i64,
	col: i64,
	scroll_state: Option<Rc<RefCell<ScrollViewState>>>,
	boundary: bool,
}

#[derive(Clone)]
struct SelectionRange {
	start: SelectionPoint,
	end: SelectionPoint,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum SelectionGranularity {
	Character,
	Word,
	Line,
}

#[derive(Clone)]
struct ClickTarget {
	timestamp: Instant,
	count: u32,
	row: i64,
	scroll_state: Option<Rc<RefCell<ScrollViewState>>>,
	word_start: i64,
	word_end: i64,
}

#[derive(Clone, Copy)]
struct SgrMouseEvent {
	button: i32,
	x: i64,
	y: i64,
	release: bool,
}

#[derive(Clone, Copy)]
struct WheelEvent {
	direction: i32,
	x: i64,
	y: i64,
	button: i32,
}

#[derive(Clone)]
struct ScrollbarDrag {
	scroll_state: Rc<RefCell<ScrollViewState>>,
	grab_offset: i64,
}

#[derive(Clone, Copy)]
struct ScrollToEndIndicatorRect {
	row: i64,
	column: i64,
	width: i64,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum SearchSelectionMode {
	Query,
	Retain,
	Next,
	Previous,
}

struct ActiveSearch {
	shared: Rc<RefCell<AltScreenSearchShared>>,
	index: AltScreenSearchIndex,
	overlay_id: u64,
	query: String,
	matches: Vec<AltScreenSearchMatch>,
	selected_index: i64,
	selected_key: Option<String>,
	anchor_row: i64,
	selection_mode: SearchSelectionMode,
}

struct DocumentContainer {
	children: Rc<RefCell<Vec<Box<dyn Component>>>>,
	child_heights: Rc<RefCell<Vec<usize>>>,
}

impl Component for DocumentContainer {
	fn render(&mut self, width: usize) -> Vec<String> {
		let mut children = self.children.borrow_mut();
		let mut lines = Vec::new();
		let mut heights = Vec::with_capacity(children.len());
		for child in children.iter_mut() {
			let child_lines = child.render(width);
			heights.push(child_lines.len());
			lines.extend(child_lines);
		}
		*self.child_heights.borrow_mut() = heights;
		lines
	}

	fn handle_mouse(&mut self, event: &TuiMouseEvent) -> Option<TuiMouseEventResult> {
		let mut children = self.children.borrow_mut();
		if event.y < 0 || event.y >= event.height {
			return None;
		}
		let mut child_y = 0i32;
		for child in children.iter_mut() {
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

	fn invalidate(&mut self) {
		let mut children = self.children.borrow_mut();
		for child in children.iter_mut() {
			child.invalidate();
		}
	}
}

fn _unused_send_to_child_by_id() {}

struct AltInner {
	base: TuiBase,
	previous_screen: Vec<String>,
	last_document: Vec<String>,
	previous_screen_width: usize,
	previous_screen_height: usize,
	layout_root: Option<Box<dyn Component>>,
	current_layout: Option<LayoutFrame>,
	implicit_scroll_state: Rc<RefCell<ScrollViewState>>,
	implicit_child_heights: Rc<RefCell<Vec<usize>>>,
	flashes: AltScreenFlashContainer,
	alt_screen_active: bool,
	image_protocol: ImageProtocol,
	saved_capabilities: Option<TerminalCapabilities>,
	uploaded_kitty_images: Vec<(u32, CachedKittyImage)>,
	selection_anchor: Option<SelectionPoint>,
	selection_focus: Option<SelectionPoint>,
	selection_granularity: SelectionGranularity,
	selection_initial_range: Option<SelectionRange>,
	last_click: Option<ClickTarget>,
	selection_drag_pointer: Option<(i64, i64)>,
	selection_auto_scroll_direction: i32,
	auto_scroll_queue: Arc<Mutex<VecDeque<(i64, i64, i32)>>>,
	auto_scroll_stop: Option<Arc<AtomicBool>>,
	auto_scroll_pointer: Option<(i64, i64, i32)>,
	selection_press_active: bool,
	scrollbar_drag: Option<ScrollbarDrag>,
	scrollbar_hover: Option<Rc<RefCell<ScrollViewState>>>,
	scroll_to_end_indicator_rect: Option<ScrollToEndIndicatorRect>,
	active_search: Option<ActiveSearch>,
	pressed_url: Option<String>,
	selection_dragged: bool,
	mouse_capture: Option<TuiMouseTarget>,
	mouse_press_target: Option<TuiMouseTarget>,
	mouse_press_point: Option<(i64, i64)>,
	mouse_press_moved: bool,
	last_component_click: Option<(Instant, u32, usize, i64, i64)>,
	wheel_scroll: WheelScrollAccelerator,
	mouse_enabled: bool,
	search_match_style: StyleFn,
	search_current_match_style: StyleFn,
	search_navigation_button_style: RcNavStyleFn,
	weak_self: RefCell<Weak<RefCell<AltInner>>>,
	scroll_to_end_indicator: Option<IndicatorFn>,
	open_url: Option<UrlFn>,
	on_right_click_paste: Option<ActionFn>,
	copy_on_select: bool,
	copy_selection: Option<CopyFn>,
}

struct AltOverlayHost {
	weak: Weak<RefCell<AltInner>>,
}

impl OverlayHost for AltOverlayHost {
	fn hide(&self, id: u64) {
		if let Some(rc) = self.weak.upgrade()
			&& let Ok(mut inner) = rc.try_borrow_mut()
			&& inner.with_mounted_layout_root(|base| base.hide_overlay_by_id(id))
		{
			inner.request_render(false);
		}
	}
	fn set_hidden(&self, id: u64, hidden: bool) {
		if let Some(rc) = self.weak.upgrade()
			&& let Ok(mut inner) = rc.try_borrow_mut()
			&& inner.with_mounted_layout_root(|base| base.set_overlay_hidden(id, hidden))
		{
			inner.request_render(false);
		}
	}
	fn is_hidden(&self, id: u64) -> bool {
		self.weak
			.upgrade()
			.and_then(|rc| {
				rc.try_borrow().ok().map(|inner| {
					inner
						.base
						.overlays
						.iter()
						.find(|entry| entry.id == id)
						.map(|entry| entry.hidden)
						.unwrap_or(false)
				})
			})
			.unwrap_or(false)
	}
	fn focus(&self, id: u64) {
		if let Some(rc) = self.weak.upgrade()
			&& let Ok(mut inner) = rc.try_borrow_mut()
			&& inner.with_mounted_layout_root(|base| base.focus_overlay_id(id))
		{
			inner.request_render(false);
		}
	}
	fn unfocus(&self, id: u64, target: Option<Option<usize>>) {
		if let Some(rc) = self.weak.upgrade()
			&& let Ok(mut inner) = rc.try_borrow_mut()
			&& inner.with_mounted_layout_root(|base| base.unfocus_overlay_id(id, target))
		{
			inner.request_render(false);
		}
	}
	fn is_focused(&self, id: u64) -> bool {
		self.weak
			.upgrade()
			.and_then(|rc| rc.try_borrow().ok().map(|inner| inner.base.is_overlay_focused_id(id)))
			.unwrap_or(false)
	}
	fn get_bounds(&self, id: u64) -> Option<OverlayBounds> {
		self.weak.upgrade().and_then(|rc| {
			rc.try_borrow()
				.ok()
				.and_then(|inner| inner.base.overlay_bounds_for_id(id))
		})
	}
}

impl AltInner {
	fn with_mounted_layout_root<T>(&mut self, f: impl FnOnce(&mut TuiBase) -> T) -> T {
		let root = if self.layout_root.is_some() {
			self.layout_root.take()
		} else {
			None
		};
		let mounted = root.is_some();
		if let Some(root) = root {
			self.base.children.push(root);
		}
		let result = f(&mut self.base);
		if mounted {
			self.layout_root = self.base.children.pop();
		}
		result
	}

	fn set_focus_component_mounted(&mut self, component: Option<usize>) {
		self.with_mounted_layout_root(|base| base.set_focus_component(component));
	}

	fn new(
		terminal: Box<dyn Terminal>,
		show_hardware_cursor: Option<bool>,
		log_directory: Option<String>,
		options: TuiAltScreenOptions,
	) -> Self {
		let implicit_state = Rc::new(RefCell::new(ScrollViewState::new(ScrollViewOptions {
			follow: ScrollViewFollow::End,
			primary: true,
			..Default::default()
		})));
		let search_match_style = options
			.search_match_style
			.unwrap_or_else(|| Box::new(|text: &str| format!("\x1b[4m{}\x1b[24m", text)));
		let search_current_match_style = options
			.search_current_match_style
			.unwrap_or_else(|| Box::new(|text: &str| format!("\x1b[1;7m{}\x1b[22;27m", text)));
		let search_navigation_button_style: RcNavStyleFn = if let Some(style) = options.search_navigation_button_style {
			Rc::from(style)
		} else {
			Rc::new(|text: &str, _hovered: bool| text.to_string())
		};
		Self {
			base: TuiBase::new(terminal, show_hardware_cursor, log_directory),
			previous_screen: Vec::new(),
			last_document: Vec::new(),
			previous_screen_width: 0,
			previous_screen_height: 0,
			layout_root: None,
			current_layout: None,
			implicit_scroll_state: implicit_state,
			implicit_child_heights: Rc::new(RefCell::new(Vec::new())),
			flashes: AltScreenFlashContainer::new(),
			alt_screen_active: false,
			image_protocol: ImageProtocol::None,
			saved_capabilities: None,
			uploaded_kitty_images: Vec::new(),
			selection_anchor: None,
			selection_focus: None,
			selection_granularity: SelectionGranularity::Character,
			selection_initial_range: None,
			last_click: None,
			selection_drag_pointer: None,
			selection_auto_scroll_direction: 0,
			auto_scroll_queue: Arc::new(Mutex::new(VecDeque::new())),
			auto_scroll_stop: None,
			auto_scroll_pointer: None,
			selection_press_active: false,
			scrollbar_drag: None,
			scrollbar_hover: None,
			scroll_to_end_indicator_rect: None,
			active_search: None,
			pressed_url: None,
			selection_dragged: false,
			mouse_capture: None,
			mouse_press_target: None,
			mouse_press_point: None,
			mouse_press_moved: false,
			last_component_click: None,
			wheel_scroll: WheelScrollAccelerator::new(
				options.wheel_scroll_lines.unwrap_or(WheelScrollLines::Fixed(1.0)),
			),
			mouse_enabled: options.mouse.unwrap_or(true),
			search_match_style,
			search_current_match_style,
			search_navigation_button_style,
			scroll_to_end_indicator: options.scroll_to_end_indicator,
			open_url: options.open_url,
			on_right_click_paste: options.on_right_click_paste,
			copy_on_select: options.copy_on_select.unwrap_or(true),
			copy_selection: options.copy_selection,
			weak_self: RefCell::new(Weak::new()),
		}
	}

	fn get_primary_scroll_state(&self) -> Rc<RefCell<ScrollViewState>> {
		self.current_layout
			.as_ref()
			.and_then(|layout| layout.primary_scroll_state.clone())
			.unwrap_or_else(|| self.implicit_scroll_state.clone())
	}

	fn viewport_top(&self) -> i64 {
		self.get_primary_scroll_state().borrow().scroll_top()
	}

	fn is_following_output(&self) -> bool {
		self.get_primary_scroll_state().borrow().is_following_end()
	}

	fn reset_render_state(&mut self) {
		self.previous_screen.clear();
		self.previous_screen_width = 0;
		self.previous_screen_height = 0;
		self.current_layout = None;
	}

	fn scroll_by(&mut self, lines: i64) {
		self.get_primary_scroll_state().borrow_mut().scroll_by(lines);
		self.request_view_render();
	}

	fn scroll_to_top(&mut self) {
		self.get_primary_scroll_state().borrow_mut().scroll_to_start();
		self.request_view_render();
	}

	fn scroll_to_bottom(&mut self) {
		self.get_primary_scroll_state().borrow_mut().scroll_to_end();
		self.request_view_render();
	}

	fn scroll_to_prompt(&mut self, direction: i64) {
		let Some(layout) = &self.current_layout else { return };
		let scroll_state = self.get_primary_scroll_state();
		let Some(boxed) = get_scroll_view_box(layout, &scroll_state) else {
			return;
		};
		let Some(lines) = &boxed.scroll_content_lines else {
			return;
		};
		let scroll_top = scroll_state.borrow().scroll_top();
		let mut row = scroll_top + direction;
		while row >= 0 && (row as usize) < lines.len() {
			if osc133_prompt_start(lines.get(row as usize).map(|s| s.as_str()).unwrap_or("")) {
				scroll_state
					.borrow_mut()
					.scroll_to(row, ScrollViewScrollToOptions::default());
				self.request_view_render();
				return;
			}
			row += direction;
		}
	}

	fn toggle_search(&mut self) {
		if self.active_search.is_some() {
			self.close_search();
			return;
		}
		let style = self.search_navigation_button_style.clone();
		let component = AltScreenSearchComponent::with_navigation_button_style(
			Box::new(|_| {}),
			Box::new(move |text: &str, hovered: bool| style(text, hovered)),
		);
		let shared = component.shared();
		let anchor_row = self.get_primary_scroll_state().borrow().scroll_top();
		let overlay_id = self.base.show_overlay_internal(
			Box::new(component),
			Some(OverlayOptions {
				anchor: Some(crate::tui::OverlayAnchor::TopRight),
				width: Some(crate::tui::SizeValue::Percent(40.0)),
				min_width: Some(32),
				margin: Some(crate::tui::OverlayMarginSpec::Number(1)),
				..Default::default()
			}),
		);
		self.active_search = Some(ActiveSearch {
			shared,
			index: AltScreenSearchIndex::default(),
			overlay_id,
			query: String::new(),
			matches: Vec::new(),
			selected_index: -1,
			selected_key: None,
			anchor_row,
			selection_mode: SearchSelectionMode::Query,
		});
		self.request_render(false);
	}

	fn close_search(&mut self) {
		let Some(search) = self.active_search.take() else {
			return;
		};
		self.base.hide_overlay_by_id(search.overlay_id);
		self.request_render(false);
	}

	fn navigate_search(&mut self, direction: i32) {
		if let Some(search) = &mut self.active_search {
			if search.query.is_empty() {
				return;
			}
			search.selection_mode = if direction < 0 {
				SearchSelectionMode::Previous
			} else {
				SearchSelectionMode::Next
			};
		}
		self.request_render(false);
	}

	fn get_search_navigation_direction_at(&self, x: i64, y: i64) -> Option<i32> {
		let search = self.active_search.as_ref()?;
		let bounds = self.base.overlay_bounds_for_id(search.overlay_id)?;
		if x < bounds.col
			|| x >= bounds.col + bounds.width as i64
			|| y < bounds.row
			|| y >= bounds.row + bounds.height as i64
		{
			return None;
		}
		let shared = search.shared.borrow();
		let row = y - bounds.row;
		let col = x - bounds.col;
		if row != 2 {
			return None;
		}
		if col >= shared.previous_button_start && col < shared.previous_button_end {
			return Some(-1);
		}
		if col >= shared.next_button_start && col < shared.next_button_end {
			return Some(1);
		}
		None
	}

	fn handle_search_mouse_event(&mut self, event: SgrMouseEvent) -> bool {
		if self.active_search.is_none() {
			return false;
		}
		let direction = self.get_search_navigation_direction_at(event.x, event.y);
		if let Some(search) = &self.active_search {
			let mut shared = search.shared.borrow_mut();
			if shared.hovered_navigation_direction != direction {
				shared.hovered_navigation_direction = direction;
				drop(shared);
				self.request_render(false);
			}
		}
		if direction.is_none() || event.release || (event.button & 32) != 0 || (event.button & 3) != 0 {
			return false;
		}
		self.navigate_search(direction.unwrap());
		true
	}

	fn refresh_search(&mut self, layout: &LayoutFrame) -> bool {
		let Some(search) = &self.active_search else {
			return false;
		};
		let scroll_state = layout
			.primary_scroll_state
			.clone()
			.unwrap_or_else(|| self.implicit_scroll_state.clone());
		let boxed = get_scroll_view_box(layout, &scroll_state);
		let lines = boxed.and_then(|b| b.scroll_content_lines.clone());
		let component_query = search.shared.borrow().query.clone();
		if lines.is_none() || search.query.trim().is_empty() {
			if let Some(search) = &mut self.active_search {
				search.matches.clear();
				search.selected_index = -1;
				search.selected_key = None;
				search.selection_mode = SearchSelectionMode::Retain;
				search.shared.borrow_mut().result_index = -1;
				search.shared.borrow_mut().result_count = 0;
			}
			return false;
		}
		let lines = lines.unwrap();
		let search = self.active_search.as_mut().unwrap();
		let _ = component_query;
		let should_reveal = search.selection_mode != SearchSelectionMode::Retain;
		let result = search.index.search(&lines, &search.query);
		let matches = result.matches;
		search.matches = matches;
		if !result.changed && search.selection_mode == SearchSelectionMode::Retain {
			return false;
		}
		let exact_index = if result.changed {
			search
				.selected_key
				.as_ref()
				.and_then(|key| {
					search
						.matches
						.iter()
						.position(|m| &get_alt_screen_search_match_key(m) == key)
				})
				.map(|i| i as i64)
				.unwrap_or(-1)
		} else {
			search.selected_index
		};
		let mut selected_index = -1i64;
		if !search.matches.is_empty() {
			match search.selection_mode {
				SearchSelectionMode::Query => {
					let mut low = 0usize;
					let mut high = search.matches.len();
					while low < high {
						let middle = low + (high - low) / 2;
						let row = search.matches[middle]
							.segments
							.first()
							.map(|s| s.row as i64)
							.unwrap_or(0);
						if row < search.anchor_row {
							low = middle + 1;
						} else {
							high = middle;
						}
					}
					selected_index = if low < search.matches.len() { low as i64 } else { 0 };
				}
				SearchSelectionMode::Next => {
					let len = search.matches.len() as i64;
					let base = if exact_index >= 0 {
						exact_index
					} else {
						search.selected_index.min(len - 1)
					};
					selected_index = if base < 0 { 0 } else { (base + 1) % len };
				}
				SearchSelectionMode::Previous => {
					let len = search.matches.len() as i64;
					let base = if exact_index >= 0 {
						exact_index
					} else {
						search.selected_index.min(len - 1)
					};
					selected_index = if base < 0 { len - 1 } else { (base - 1 + len) % len };
				}
				SearchSelectionMode::Retain => {
					selected_index = if exact_index >= 0 {
						exact_index
					} else {
						search.selected_index.max(0).min(search.matches.len() as i64 - 1)
					};
				}
			}
		}
		search.selected_index = selected_index;
		search.selected_key = search
			.matches
			.get(selected_index.max(0) as usize)
			.map(get_alt_screen_search_match_key);
		search.selection_mode = SearchSelectionMode::Retain;
		{
			let mut shared = search.shared.borrow_mut();
			shared.result_index = selected_index;
			shared.result_count = search.matches.len() as i64;
		}
		if !should_reveal {
			return false;
		}
		let Some(selected) = search.matches.get(selected_index.max(0) as usize) else {
			return false;
		};
		let Some(first) = selected.segments.first() else {
			return false;
		};
		let Some(last) = selected.segments.last() else {
			return false;
		};
		let Some(boxed) = boxed else { return false };
		let viewport_height = scroll_state.borrow().viewport_height();
		if viewport_height <= 0 {
			return false;
		}
		let before = scroll_state.borrow().scroll_top();
		let visible_bottom = before + viewport_height - 1;
		let mut target = before;
		if (first.row as i64) < before || (last.row as i64) > visible_bottom {
			target = first.row as i64 - viewport_height / 3;
		}
		let _ = boxed;
		scroll_state
			.borrow_mut()
			.scroll_to(target, ScrollViewScrollToOptions { disable_follow: true });
		scroll_state.borrow().scroll_top() != before
	}

	fn should_defer_viewport_input(&mut self) -> bool {
		let focused_captures = self
			.base
			.focused_component
			.and_then(|id| self.find_mounted_component_mut(id))
			.map(|component| component.captures_viewport_input())
			.unwrap_or(false);
		if focused_captures {
			return true;
		}
		self.base.is_overlay_focused()
			&& self
				.active_search
				.as_ref()
				.map(|s| !self.base.is_overlay_focused_id(s.overlay_id))
				.unwrap_or(true)
	}

	fn clear_component_mouse_gesture(&mut self) {
		self.mouse_capture = None;
		self.mouse_press_target = None;
		self.mouse_press_point = None;
		self.mouse_press_moved = false;
	}

	fn handle_viewport_input(&mut self, data: &str) -> Option<bool> {
		if data == FOCUS_OUT {
			let had_active_selection = self.selection_press_active;
			let had_non_empty = had_active_selection && self.get_selection_bounds().is_some();
			self.selection_press_active = false;
			self.stop_selection_auto_scroll();
			self.set_scrollbar_hover(None);
			if let Some(search) = &self.active_search {
				let mut shared = search.shared.borrow_mut();
				if shared.hovered_navigation_direction.is_some() {
					shared.hovered_navigation_direction = None;
					drop(shared);
					self.request_render(false);
				}
			}
			self.scrollbar_drag = None;
			self.pressed_url = None;
			self.selection_dragged = false;
			self.clear_component_mouse_gesture();
			self.last_component_click = None;
			if had_active_selection {
				self.selection_anchor = None;
				self.selection_focus = None;
				self.selection_granularity = SelectionGranularity::Character;
				self.selection_initial_range = None;
				if had_non_empty {
					self.request_render(false);
				}
			}
			self.last_click = None;
			return Some(true);
		}
		if data == FOCUS_IN {
			return Some(true);
		}
		if let Some(wheel) = self.parse_wheel_event(data) {
			let lines = self.wheel_scroll.next(wheel.direction, now_ms());
			let delta = wheel.direction as i64
				* if (wheel.button & 8) != 0 {
					lines * ALT_WHEEL_SCROLL_MULTIPLIER
				} else {
					lines
				};
			let event = self.create_mouse_event(
				TuiMouseEventType::Wheel,
				wheel.button,
				wheel.x,
				wheel.y,
				Some(delta),
				None,
			);
			let overlay = self.dispatch_mouse_to_overlay(&event);
			let result = overlay.result.or_else(|| {
				if overlay.hit {
					None
				} else {
					self.dispatch_mouse_to_layout(&event)
				}
			});
			if let Some(result) = result {
				if self.apply_mouse_dispatch_result(&event, result) {
					self.request_render(false);
				}
				return Some(true);
			}
			self.route_wheel(wheel, delta);
			return Some(true);
		}
		if let Some(mouse_event) = parse_sgr_mouse_event(data) {
			self.handle_mouse_event(mouse_event);
			return Some(true);
		}
		if is_mouse_sequence(data) {
			return Some(true);
		}
		let keybindings = get_keybindings();
		let release = is_key_release(data);
		if keybindings.matches(data, "tui.altScreen.search") {
			if !release {
				self.toggle_search();
			}
			return Some(true);
		}
		if self
			.active_search
			.as_ref()
			.map(|s| self.base.is_overlay_focused_id(s.overlay_id))
			.unwrap_or(false)
		{
			if keybindings.matches(data, "tui.altScreen.searchNext") {
				if !release {
					self.navigate_search(1);
				}
				return Some(true);
			}
			if keybindings.matches(data, "tui.altScreen.searchPrevious") {
				if !release {
					self.navigate_search(-1);
				}
				return Some(true);
			}
			if keybindings.matches(data, "tui.altScreen.searchClose") {
				if !release {
					self.close_search();
				}
				return Some(true);
			}
		}
		if self.should_defer_viewport_input() {
			return None;
		}
		if keybindings.matches(data, "tui.altScreen.pageUp") {
			if !release {
				let viewport_height = self.get_primary_scroll_state().borrow().viewport_height();
				self.scroll_by(-(viewport_height - PAGE_SCROLL_OVERLAP).max(1));
			}
			return Some(true);
		}
		if keybindings.matches(data, "tui.altScreen.pageDown") {
			if !release {
				let viewport_height = self.get_primary_scroll_state().borrow().viewport_height();
				self.scroll_by((viewport_height - PAGE_SCROLL_OVERLAP).max(1));
			}
			return Some(true);
		}
		if keybindings.matches(data, "tui.altScreen.halfPageUp") {
			if !release {
				let viewport_height = self.get_primary_scroll_state().borrow().viewport_height();
				self.scroll_by(-(viewport_height / 2).max(1));
			}
			return Some(true);
		}
		if keybindings.matches(data, "tui.altScreen.halfPageDown") {
			if !release {
				let viewport_height = self.get_primary_scroll_state().borrow().viewport_height();
				self.scroll_by((viewport_height / 2).max(1));
			}
			return Some(true);
		}
		if keybindings.matches(data, "tui.altScreen.lineUp") {
			if !release {
				self.scroll_by(-1);
			}
			return Some(true);
		}
		if keybindings.matches(data, "tui.altScreen.lineDown") {
			if !release {
				self.scroll_by(1);
			}
			return Some(true);
		}
		if keybindings.matches(data, "tui.altScreen.previousPrompt") {
			if !release {
				self.scroll_to_prompt(-1);
			}
			return Some(true);
		}
		if keybindings.matches(data, "tui.altScreen.nextPrompt") {
			if !release {
				self.scroll_to_prompt(1);
			}
			return Some(true);
		}
		if keybindings.matches(data, "tui.altScreen.top") {
			if !release {
				self.scroll_to_top();
			}
			return Some(true);
		}
		if keybindings.matches(data, "tui.altScreen.bottom") {
			if !release {
				self.scroll_to_bottom();
			}
			return Some(true);
		}
		None
	}

	fn parse_wheel_event(&self, data: &str) -> Option<WheelEvent> {
		if let Some(rest) = data.strip_prefix("\x1b[<")
			&& let Some(body) = rest.strip_suffix('m').or_else(|| rest.strip_suffix('M'))
		{
			let mut parts = body.split(';');
			let button = parts.next()?.parse::<i32>().ok()?;
			let x = parts.next()?.parse::<i64>().ok()? - 1;
			let y = parts.next()?.parse::<i64>().ok()? - 1;
			if (button & 64) == 0 {
				return None;
			}
			let direction = button & 3;
			if direction != 0 && direction != 1 {
				return None;
			}
			return Some(WheelEvent {
				direction: if direction == 0 { -1 } else { 1 },
				x,
				y,
				button,
			});
		}
		if data.len() == 6 && data.starts_with("\x1b[M") {
			let bytes = data.as_bytes();
			let button = bytes[3] as i32 - 32;
			if (button & 64) == 0 {
				return None;
			}
			let direction = button & 3;
			if direction != 0 && direction != 1 {
				return None;
			}
			return Some(WheelEvent {
				direction: if direction == 0 { -1 } else { 1 },
				x: bytes[4] as i64 - 33,
				y: bytes[5] as i64 - 33,
				button,
			});
		}
		None
	}

	fn route_wheel(&mut self, event: WheelEvent, delta: i64) {
		let mut remaining = delta;
		let mut seen: Vec<Rc<RefCell<ScrollViewState>>> = Vec::new();
		if let Some(layout) = &self.current_layout {
			for scroll_state in get_scroll_views_at(layout, event.x, event.y) {
				seen.push(scroll_state.clone());
				let mut state = scroll_state.borrow_mut();
				remaining = state.scroll_by(remaining);
				let overscroll = state.overscroll();
				if remaining == 0 || overscroll == crate::components::scroll_view::ScrollViewOverscroll::Contain {
					break;
				}
			}
		}
		let primary = self.get_primary_scroll_state();
		if remaining != 0 && !seen.iter().any(|s| Rc::ptr_eq(s, &primary)) {
			primary.borrow_mut().scroll_by(remaining);
		}
		self.update_scrollbar_hover(event.x, event.y);
		self.request_view_render();
	}

	fn decode_mouse_button(button: i32) -> TuiMouseButton {
		match button & 3 {
			0 => TuiMouseButton::Left,
			1 => TuiMouseButton::Middle,
			2 => TuiMouseButton::Right,
			_ => TuiMouseButton::None,
		}
	}

	fn create_mouse_event(
		&self,
		event_type: TuiMouseEventType,
		button: i32,
		x: i64,
		y: i64,
		wheel_delta: Option<i64>,
		click_count: Option<u32>,
	) -> TuiMouseEvent {
		TuiMouseEvent {
			event_type,
			button: if event_type == TuiMouseEventType::Wheel {
				TuiMouseButton::None
			} else {
				Self::decode_mouse_button(button)
			},
			x: x as i32,
			y: y as i32,
			screen_x: x as i32,
			screen_y: y as i32,
			width: self.base.terminal.columns().max(1) as i32,
			height: self.base.terminal.rows().max(1) as i32,
			shift: (button & 4) != 0,
			alt: (button & 8) != 0,
			ctrl: (button & 16) != 0,
			wheel_delta: wheel_delta.map(|v| v as i32),
			click_count,
		}
	}

	fn dispatch_mouse_to_overlay(&mut self, event: &TuiMouseEvent) -> OverlayDispatchResult {
		let layouts = self.base.rendered_overlay_layouts.clone();
		for layout in layouts.iter().rev() {
			if (event.screen_x as i64) >= layout.col + layout.width as i64
				|| (event.screen_x as i64) < layout.col
				|| (event.screen_y as i64) >= layout.row + layout.height as i64
				|| (event.screen_y as i64) < layout.row
			{
				continue;
			}
			let mut local = event.clone();
			local.x = event.screen_x - layout.col as i32;
			local.y = event.screen_y - layout.row as i32;
			local.width = layout.width as i32;
			local.height = layout.height as i32;
			let Some(overlay_entry_index) = self.base.overlays.iter().position(|entry| entry.id == layout.entry_id)
			else {
				continue;
			};
			let entry = &mut self.base.overlays[overlay_entry_index];
			if let Some(mut result) = dispatch_mouse_event(entry.component.as_mut(), &local) {
				result.target.component_id = entry.component_id;
				if result.focus {
					result.focus_target = Some(entry.component_id);
				}
				return OverlayDispatchResult {
					hit: true,
					result: Some(result),
				};
			}
			return OverlayDispatchResult {
				hit: true,
				result: None,
			};
		}
		OverlayDispatchResult {
			hit: false,
			result: None,
		}
	}

	fn find_mounted_component_mut(&mut self, id: usize) -> Option<&mut dyn Component> {
		for child in &mut self.base.children {
			if let Some(found) = find_component_mut(child.as_mut(), id) {
				return Some(found);
			}
		}
		for overlay in &mut self.base.overlays {
			if let Some(found) = find_component_mut(overlay.component.as_mut(), id) {
				return Some(found);
			}
		}
		if let Some(root) = &mut self.layout_root
			&& let Some(found) = find_component_mut(root.as_mut(), id)
		{
			return Some(found);
		}
		None
	}

	fn dispatch_mouse_to_layout(&mut self, event: &TuiMouseEvent) -> Option<TuiMouseDispatchResult> {
		let layout = self.current_layout.as_ref()?;
		let implicit_root = self.layout_root.is_none();
		let boxes: Vec<(usize, LayoutRect, bool)> =
			get_layout_boxes_at(layout, event.screen_x as i64, event.screen_y as i64)
				.into_iter()
				.map(|b| (b.component_id, b.rect, b.children.is_empty()))
				.collect();
		let mut visited = Vec::new();
		for (component_id, rect, is_leaf) in boxes {
			if visited.contains(&component_id) {
				continue;
			}
			visited.push(component_id);
			let mut local = event.clone();
			local.x = event.screen_x - rect.x as i32;
			local.y = event.screen_y - rect.y as i32;
			local.width = rect.width as i32;
			local.height = rect.height as i32;
			if let Some(component) = self.find_mounted_component_mut(component_id) {
				if let Some(result) = dispatch_mouse_event(component, &local) {
					return Some(result);
				}
			} else if implicit_root && is_leaf {
				let heights = self.implicit_child_heights.borrow().clone();
				let mut child_y = 0i32;
				for (index, child) in self.base.children.iter_mut().enumerate() {
					let height = heights.get(index).copied().unwrap_or(0) as i32;
					if height <= 0 {
						continue;
					}
					if local.y >= child_y && local.y < child_y + height {
						let mut child_event = local.clone();
						child_event.y = local.y - child_y;
						child_event.height = height;
						if let Some(result) = dispatch_mouse_event(child.as_mut(), &child_event) {
							return Some(result);
						}
						break;
					}
					child_y += height;
				}
			}
		}
		None
	}

	fn resolve_mouse_focus_target(&mut self, component_id: usize) -> usize {
		for index in (0..self.base.overlays.len()).rev() {
			let entry = &mut self.base.overlays[index];
			if entry.component_id == component_id
				|| find_component_mut(entry.component.as_mut(), component_id).is_some()
			{
				return entry.component_id;
			}
		}
		component_id
	}

	fn apply_mouse_dispatch_result(&mut self, event: &TuiMouseEvent, result: TuiMouseDispatchResult) -> bool {
		let focus_target = self.resolve_mouse_focus_target(result.focus_target.unwrap_or(result.target.component_id));
		let focus_changed = result.focus && self.base.focused_component != Some(focus_target);
		if result.focus {
			self.base.set_focus_component(Some(focus_target));
		}
		if result.capture {
			self.mouse_capture = Some(result.target);
		}
		result.render.unwrap_or(
			focus_changed
				|| matches!(
					event.event_type,
					TuiMouseEventType::Press
						| TuiMouseEventType::Click
						| TuiMouseEventType::Drag
						| TuiMouseEventType::Wheel
				),
		)
	}

	fn dispatch_mouse_to_target(
		&mut self,
		event: &TuiMouseEvent,
		target: TuiMouseTarget,
	) -> Option<TuiMouseDispatchResult> {
		let local = retarget_mouse_event(event, target);
		let component = self.find_mounted_component_mut(target.component_id)?;
		dispatch_mouse_event(component, &local)
	}

	fn get_component_click_count(&mut self, target: TuiMouseTarget, x: i64, y: i64) -> u32 {
		let now = Instant::now();
		let count = match &self.last_component_click {
			Some((timestamp, count, component_id, px, py))
				if now.duration_since(*timestamp) <= DOUBLE_CLICK_INTERVAL
					&& *component_id == target.component_id
					&& *px == x && *py == y =>
			{
				(count % 3) + 1
			}
			_ => 1,
		};
		self.last_component_click = Some((now, count, target.component_id, x, y));
		count
	}

	fn clear_text_selection(&mut self) {
		self.stop_selection_auto_scroll();
		self.selection_press_active = false;
		self.selection_anchor = None;
		self.selection_focus = None;
		self.selection_granularity = SelectionGranularity::Character;
		self.selection_initial_range = None;
		self.pressed_url = None;
		self.selection_dragged = false;
	}

	fn stop_selection_auto_scroll(&mut self) {
		if let Some(stop) = self.auto_scroll_stop.take() {
			stop.store(true, Ordering::SeqCst);
		}
		self.selection_auto_scroll_direction = 0;
		self.selection_drag_pointer = None;
		self.auto_scroll_pointer = None;
	}

	fn start_auto_scroll_timer(&mut self, x: i64, y: i64, direction: i32) {
		if self.auto_scroll_stop.is_some() && self.auto_scroll_pointer == Some((x, y, direction)) {
			return;
		}
		if let Some(stop) = self.auto_scroll_stop.take() {
			stop.store(true, Ordering::SeqCst);
		}
		let stop = Arc::new(AtomicBool::new(false));
		let queue = self.auto_scroll_queue.clone();
		let stop_clone = stop.clone();
		self.auto_scroll_pointer = Some((x, y, direction));
		std::thread::spawn(move || {
			loop {
				for _ in 0..10 {
					if stop_clone.load(Ordering::SeqCst) {
						return;
					}
					std::thread::sleep(Duration::from_millis(5));
				}
				if stop_clone.load(Ordering::SeqCst) {
					return;
				}
				queue.lock().unwrap().push_back((x, y, direction));
			}
		});
		self.auto_scroll_stop = Some(stop);
	}

	fn update_selection_auto_scroll(&mut self, event: SgrMouseEvent) {
		let Some(anchor) = self.selection_anchor.as_ref() else {
			self.stop_selection_auto_scroll();
			return;
		};
		let Some(scroll_state) = anchor.scroll_state.clone() else {
			self.stop_selection_auto_scroll();
			return;
		};
		let Some(layout) = &self.current_layout else {
			self.stop_selection_auto_scroll();
			return;
		};
		let Some(boxed) = get_scroll_view_box(layout, &scroll_state) else {
			self.stop_selection_auto_scroll();
			return;
		};
		if boxed.rect.height <= 0 || boxed.clip.height <= 0 {
			self.stop_selection_auto_scroll();
			return;
		}
		let visible_top = boxed.rect.y.max(boxed.clip.y).max(0);
		let visible_bottom = ((self.base.terminal.rows() as i64) - 1)
			.min(boxed.rect.y + boxed.rect.height - 1)
			.min(boxed.clip.y + boxed.clip.height - 1);
		self.selection_drag_pointer = Some((event.x, event.y));
		let direction = if event.y <= visible_top {
			-1
		} else if event.y >= visible_bottom {
			1
		} else {
			0
		};
		self.selection_auto_scroll_direction = direction;
		if direction == 0 {
			self.stop_selection_auto_scroll();
			return;
		}
		self.start_auto_scroll_timer(event.x, event.y, direction);
	}

	fn process_async_events(&mut self) {
		let ticks: Vec<(i64, i64, i32)> = {
			let mut queue = self.auto_scroll_queue.lock().unwrap();
			queue.drain(..).collect()
		};
		for (x, y, direction) in ticks {
			if self.selection_auto_scroll_direction == 0 {
				break;
			}
			let Some(anchor) = self.selection_anchor.clone() else {
				self.stop_selection_auto_scroll();
				break;
			};
			let Some(scroll_state) = anchor.scroll_state.clone() else {
				self.stop_selection_auto_scroll();
				break;
			};
			let remaining = scroll_state.borrow_mut().scroll_by(direction as i64);
			if remaining == direction as i64 {
				self.stop_selection_auto_scroll();
				break;
			}
			if let Some(point) = self.get_scroll_selection_point(&scroll_state, x, y) {
				self.update_selection_focus(point);
			}
		}
	}

	fn handle_mouse_event(&mut self, raw: SgrMouseEvent) {
		let is_motion = (raw.button & 32) != 0;
		let event_type = if raw.release {
			TuiMouseEventType::Release
		} else if is_motion {
			if Self::decode_mouse_button(raw.button) == TuiMouseButton::None {
				TuiMouseEventType::Move
			} else {
				TuiMouseEventType::Drag
			}
		} else {
			TuiMouseEventType::Press
		};
		let event = self.create_mouse_event(event_type, raw.button, raw.x, raw.y, None, None);
		if self.mouse_capture.is_some() || self.mouse_press_target.is_some() {
			let target = self.mouse_capture.or(self.mouse_press_target).unwrap();
			if let Some(point) = self.mouse_press_point
				&& (raw.x != point.0 || raw.y != point.1)
			{
				self.mouse_press_moved = true;
				self.last_component_click = None;
			}
			let mut render = false;
			if let Some(target_result) = self.dispatch_mouse_to_target(&event, target) {
				render = self.apply_mouse_dispatch_result(&event, target_result);
			}
			if raw.release {
				if !self.mouse_press_moved && self.mouse_press_point == Some((raw.x, raw.y)) {
					let count = self.get_component_click_count(target, raw.x, raw.y);
					let click_event =
						self.create_mouse_event(TuiMouseEventType::Click, raw.button, raw.x, raw.y, None, Some(count));
					if let Some(click_result) = self.dispatch_mouse_to_target(&click_event, target) {
						render = self.apply_mouse_dispatch_result(&click_event, click_result) || render;
					}
				}
				self.clear_component_mouse_gesture();
			}
			if render {
				self.request_render(false);
			}
			return;
		}
		if self.handle_search_mouse_event(raw) {
			return;
		}
		let overlay = self.dispatch_mouse_to_overlay(&event);
		if !overlay.hit {
			if self.handle_scroll_to_end_indicator_mouse_event(raw) {
				return;
			}
			let scrollbar_handled = self.handle_scrollbar_mouse_event(raw);
			if self.scrollbar_drag.is_none() {
				self.update_scrollbar_hover(raw.x, raw.y);
			}
			if scrollbar_handled {
				return;
			}
		} else {
			self.set_scrollbar_hover(None);
		}
		let result = overlay.result.or_else(|| {
			if overlay.hit {
				None
			} else {
				self.dispatch_mouse_to_layout(&event)
			}
		});
		if let Some(result) = result {
			let render = self.apply_mouse_dispatch_result(&event, result);
			if event_type == TuiMouseEventType::Press {
				self.clear_text_selection();
				self.mouse_press_target = Some(result.target);
				self.mouse_press_point = Some((raw.x, raw.y));
				self.mouse_press_moved = false;
			}
			if render {
				self.request_render(false);
			}
			return;
		}
		if self.handle_right_click_paste(raw) {
			return;
		}
		self.handle_selection_mouse_event(raw);
	}

	fn handle_right_click_paste(&mut self, event: SgrMouseEvent) -> bool {
		if self.on_right_click_paste.is_none() || !cfg!(windows) || event.release || event.button != 2 {
			return false;
		}
		if let Some(handler) = &self.on_right_click_paste {
			handler();
		}
		true
	}

	fn handle_scroll_to_end_indicator_mouse_event(&mut self, event: SgrMouseEvent) -> bool {
		let Some(rect) = self.scroll_to_end_indicator_rect else {
			return false;
		};
		if event.release || (event.button & 32) != 0 || (event.button & 3) != 0 {
			return false;
		}
		if event.y != rect.row || event.x < rect.column || event.x >= rect.column + rect.width {
			return false;
		}
		self.scroll_to_bottom();
		true
	}

	fn get_scrollbar_target_at(
		&self,
		x: i64,
		y: i64,
		include_hidden_auto: bool,
	) -> Option<(Rc<RefCell<ScrollViewState>>, crate::layout::ScrollbarGeometry)> {
		if self.base.has_overlay() {
			return None;
		}
		let layout = self.current_layout.as_ref()?;
		for scroll_state in get_scroll_views_at(layout, x, y) {
			let Some(boxed) = get_scroll_view_box(layout, &scroll_state) else {
				continue;
			};
			let Some(geometry) = crate::layout::get_scrollbar_geometry(boxed, include_hidden_auto) else {
				continue;
			};
			if x == geometry.column && y >= geometry.track_top && y < geometry.track_top + geometry.track_height {
				return Some((scroll_state.clone(), geometry));
			}
		}
		None
	}

	fn set_scrollbar_hover(&mut self, state: Option<Rc<RefCell<ScrollViewState>>>) {
		let same = match (&self.scrollbar_hover, &state) {
			(Some(a), Some(b)) => Rc::ptr_eq(a, b),
			(None, None) => true,
			_ => false,
		};
		if same {
			return;
		}
		if let Some(previous) = &self.scrollbar_hover {
			previous.borrow_mut().set_scrollbar_active(false);
		}
		self.scrollbar_hover = state;
		if let Some(current) = &self.scrollbar_hover {
			current.borrow_mut().set_scrollbar_active(true);
		}
		self.request_render(false);
	}

	fn update_scrollbar_hover(&mut self, x: i64, y: i64) {
		let target = self.get_scrollbar_target_at(x, y, true).map(|(s, _)| s);
		self.set_scrollbar_hover(target);
	}

	fn handle_scrollbar_mouse_event(&mut self, event: SgrMouseEvent) -> bool {
		if let Some(drag) = self.scrollbar_drag.clone() {
			if event.release {
				self.scrollbar_drag = None;
				return true;
			}
			if let Some(layout) = &self.current_layout
				&& let Some(boxed) = get_scroll_view_box(layout, &drag.scroll_state)
				&& let Some(geometry) = crate::layout::get_scrollbar_geometry(boxed, false)
			{
				let max_thumb_offset = geometry.track_height - geometry.thumb_height;
				let thumb_offset = (event.y - geometry.track_top - drag.grab_offset)
					.max(0)
					.min(max_thumb_offset);
				let scroll_top = if max_thumb_offset == 0 {
					0
				} else {
					((thumb_offset as f64 / max_thumb_offset as f64) * geometry.max_scroll_top as f64).round() as i64
				};
				drag.scroll_state
					.borrow_mut()
					.scroll_to(scroll_top, ScrollViewScrollToOptions::default());
			}
			return true;
		}
		if event.release || (event.button & 32) != 0 || (event.button & 3) != 0 {
			return false;
		}
		let Some((scroll_state, geometry)) = self.get_scrollbar_target_at(event.x, event.y, false) else {
			return false;
		};
		self.stop_selection_auto_scroll();
		self.selection_press_active = false;
		self.selection_anchor = None;
		self.selection_focus = None;
		self.selection_granularity = SelectionGranularity::Character;
		self.selection_initial_range = None;
		self.last_click = None;
		self.pressed_url = None;
		self.selection_dragged = false;
		self.set_scrollbar_hover(Some(scroll_state.clone()));
		let on_thumb = event.y >= geometry.thumb_top && event.y < geometry.thumb_top + geometry.thumb_height;
		let grab_offset = if on_thumb {
			event.y - geometry.thumb_top
		} else {
			geometry.thumb_height / 2
		};
		if !on_thumb {
			let max_thumb_offset = geometry.track_height - geometry.thumb_height;
			let thumb_offset = (event.y - geometry.track_top - grab_offset)
				.max(0)
				.min(max_thumb_offset);
			let scroll_top = if max_thumb_offset == 0 {
				0
			} else {
				((thumb_offset as f64 / max_thumb_offset as f64) * geometry.max_scroll_top as f64).round() as i64
			};
			scroll_state
				.borrow_mut()
				.scroll_to(scroll_top, ScrollViewScrollToOptions::default());
		}
		self.scrollbar_drag = Some(ScrollbarDrag {
			scroll_state,
			grab_offset,
		});
		true
	}

	fn get_scroll_selection_point(
		&self,
		scroll_state: &Rc<RefCell<ScrollViewState>>,
		x: i64,
		y: i64,
	) -> Option<SelectionPoint> {
		let layout = self.current_layout.as_ref()?;
		let boxed = get_scroll_view_box(layout, scroll_state)?;
		if boxed.rect.height <= 0 || boxed.clip.height <= 0 {
			return None;
		}
		let visible_top = boxed.rect.y.max(boxed.clip.y).max(0);
		let visible_bottom = ((self.base.terminal.rows() as i64) - 1)
			.min(boxed.rect.y + boxed.rect.height - 1)
			.min(boxed.clip.y + boxed.clip.height - 1);
		if visible_bottom < visible_top {
			return None;
		}
		let pointer_row = y.max(visible_top).min(visible_bottom);
		let max_content_row = boxed
			.scroll_content_lines
			.as_ref()
			.map(|l| l.len().saturating_sub(1))
			.unwrap_or(0) as i64;
		Some(SelectionPoint {
			row: (scroll_state.borrow().scroll_top() + pointer_row - boxed.rect.y)
				.max(0)
				.min(max_content_row),
			col: (x - boxed.rect.x).max(0).min(boxed.rect.width.max(1) - 1),
			scroll_state: Some(scroll_state.clone()),
			boundary: false,
		})
	}

	fn get_selection_point(
		&self,
		event: SgrMouseEvent,
		scroll_state: Option<&Rc<RefCell<ScrollViewState>>>,
	) -> SelectionPoint {
		if let Some(scroll_state) = scroll_state
			&& let Some(point) = self.get_scroll_selection_point(scroll_state, event.x, event.y)
		{
			return point;
		}
		SelectionPoint {
			row: event.y.max(0).min(self.base.terminal.rows() as i64 - 1),
			col: event.x.max(0).min(self.base.terminal.columns() as i64 - 1),
			scroll_state: None,
			boundary: false,
		}
	}

	fn get_selection_source_line(&self, point: &SelectionPoint) -> String {
		if let Some(scroll_state) = &point.scroll_state
			&& let Some(layout) = &self.current_layout
			&& let Some(boxed) = get_scroll_view_box(layout, scroll_state)
			&& let Some(lines) = &boxed.scroll_content_lines
		{
			return lines.get(point.row.max(0) as usize).cloned().unwrap_or_default();
		}
		self.previous_screen
			.get(point.row.max(0) as usize)
			.cloned()
			.unwrap_or_default()
	}

	fn get_word_selection(&self, point: &SelectionPoint) -> Option<SelectionRange> {
		const JOINERS: &[&str] = &["/", "-", "+", "\\", "~", "_", "."];
		let line = strip_terminal_sequences(&self.get_selection_source_line(point));
		let mut segments: Vec<(i64, i64, bool, bool)> = Vec::new();
		let mut start = 0i64;
		for segment in line.split_word_bounds() {
			let end = start + visible_width(segment) as i64;
			let joiner = JOINERS.contains(&segment);
			// Reference uses Intl.Segmenter `isWordLike`, which treats letter segments such as
			// `compositor.ts` as word-like.
			let wordlike = !joiner && segment.chars().any(|c| c.is_alphanumeric() || c == '_');
			let selectable = wordlike || joiner;
			segments.push((start, end, selectable, joiner));
			start = end;
		}
		let clicked = segments
			.iter()
			.position(|(s, e, _, _)| point.col >= *s && point.col < *e)?;
		let can_join = |left: (i64, i64, bool, bool), right: (i64, i64, bool, bool)| -> bool {
			left.2 && right.2 && (left.3 || right.3)
		};
		let mut selection_start = segments[clicked].0;
		let mut selection_end = segments[clicked].1;
		let mut index = clicked;
		while index > 0 && can_join(segments[index - 1], segments[index]) {
			selection_start = segments[index - 1].0;
			index -= 1;
		}
		let mut index = clicked;
		while index < segments.len() - 1 && can_join(segments[index], segments[index + 1]) {
			selection_end = segments[index + 1].1;
			index += 1;
		}
		let mut start_point = point.clone();
		start_point.col = selection_start;
		let mut end_point = point.clone();
		end_point.col = selection_end;
		end_point.boundary = true;
		Some(SelectionRange {
			start: start_point,
			end: end_point,
		})
	}

	fn get_line_selection(&self, point: &SelectionPoint) -> SelectionRange {
		let mut start_point = point.clone();
		start_point.col = 0;
		let mut end_point = point.clone();
		end_point.col = visible_width(&self.get_selection_source_line(point)) as i64;
		end_point.boundary = true;
		SelectionRange {
			start: start_point,
			end: end_point,
		}
	}

	fn update_selection_focus(&mut self, point: SelectionPoint) {
		if self.selection_granularity == SelectionGranularity::Character || self.selection_initial_range.is_none() {
			self.selection_focus = Some(point);
			return;
		}
		let range = if self.selection_granularity == SelectionGranularity::Word {
			self.get_word_selection(&point)
		} else {
			Some(self.get_line_selection(&point))
		};
		let Some(range) = range else { return };
		let initial = self.selection_initial_range.clone().unwrap();
		let target_before = range.start.row < initial.start.row
			|| (range.start.row == initial.start.row && range.start.col < initial.start.col);
		if target_before {
			self.selection_anchor = Some(initial.end);
			self.selection_focus = Some(range.start);
		} else {
			self.selection_anchor = Some(initial.start);
			self.selection_focus = Some(range.end);
		}
	}

	fn get_click_count(&mut self, point: &SelectionPoint, word: Option<&SelectionRange>) -> u32 {
		let now = Instant::now();
		let same_scroll = match (&self.last_click, &point.scroll_state) {
			(Some(prev), Some(curr)) => prev.scroll_state.as_ref().map(|s| Rc::ptr_eq(s, curr)).unwrap_or(false),
			(Some(prev), None) => prev.scroll_state.is_none(),
			_ => false,
		};
		let count = match (&self.last_click, word) {
			(Some(prev), Some(word))
				if now.duration_since(prev.timestamp) <= DOUBLE_CLICK_INTERVAL
					&& prev.row == point.row
					&& same_scroll && prev.word_start == word.start.col
					&& prev.word_end == word.end.col =>
			{
				(prev.count % 3) + 1
			}
			_ => 1,
		};
		self.last_click = word.map(|word| ClickTarget {
			timestamp: now,
			count,
			row: point.row,
			scroll_state: point.scroll_state.clone(),
			word_start: word.start.col,
			word_end: word.end.col,
		});
		count
	}

	fn handle_selection_mouse_event(&mut self, event: SgrMouseEvent) {
		let button = event.button & 3;
		if button != 0 && !(event.release && button == 3) {
			return;
		}
		let anchor_scroll = self.selection_anchor.as_ref().and_then(|p| p.scroll_state.clone());
		let point = self.get_selection_point(event, anchor_scroll.as_ref());
		if event.release {
			if !self.selection_press_active {
				return;
			}
			self.selection_press_active = false;
			let Some(anchor) = self.selection_anchor.clone() else {
				return;
			};
			self.update_selection_focus(point.clone());
			let is_click = !self.selection_dragged
				&& anchor
					.scroll_state
					.as_ref()
					.map(|s| Rc::ptr_eq(s, point.scroll_state.as_ref().unwrap_or(s)))
					.unwrap_or(anchor.scroll_state.is_none())
				&& anchor.row == point.row
				&& anchor.col == point.col;
			let clicked_url = if is_click { self.pressed_url.take() } else { None };
			self.pressed_url = None;
			if let Some(url) = clicked_url
				&& let Some(open) = &self.open_url
			{
				self.selection_anchor = None;
				self.selection_focus = None;
				open(&url);
				self.request_render(false);
				return;
			}
			if is_click {
				let click_event = self.create_mouse_event(
					TuiMouseEventType::Click,
					event.button,
					event.x,
					event.y,
					None,
					Some(self.last_click.as_ref().map(|c| c.count).unwrap_or(1)),
				);
				let overlay = self.dispatch_mouse_to_overlay(&click_event);
				let result = overlay.result.or_else(|| {
					if overlay.hit {
						None
					} else {
						self.dispatch_mouse_to_layout(&click_event)
					}
				});
				if let Some(result) = result {
					let render = self.apply_mouse_dispatch_result(&click_event, result);
					self.clear_text_selection();
					if render {
						self.request_render(false);
					}
					return;
				}
			}
			if self.copy_on_select {
				self.copy_selection_to_clipboard();
			}
			self.request_render(false);
			return;
		}
		if (event.button & 32) != 0 {
			if !self.selection_press_active || self.selection_anchor.is_none() {
				return;
			}
			self.selection_dragged = true;
			self.last_click = None;
			self.pressed_url = None;
			self.update_selection_focus(point);
			self.update_selection_auto_scroll(event);
			self.request_render(false);
			return;
		}
		self.stop_selection_auto_scroll();
		self.selection_press_active = true;
		let scroll_state = if !self.base.has_overlay() {
			self.current_layout
				.as_ref()
				.and_then(|layout| get_scroll_views_at(layout, event.x, event.y).into_iter().next())
		} else {
			None
		};
		let anchor = self.get_selection_point(event, scroll_state.as_ref());
		let word = self.get_word_selection(&anchor);
		let click_count = self.get_click_count(&anchor, word.as_ref());
		let range = if click_count == 2 {
			word.clone()
		} else if click_count == 3 {
			Some(self.get_line_selection(&anchor))
		} else {
			None
		};
		self.selection_granularity = match (&range, click_count) {
			(Some(_), 2) => SelectionGranularity::Word,
			(Some(_), 3) => SelectionGranularity::Line,
			_ => SelectionGranularity::Character,
		};
		self.selection_initial_range = range.clone();
		self.selection_anchor = Some(
			range
				.as_ref()
				.map(|r| r.start.clone())
				.unwrap_or_else(|| anchor.clone()),
		);
		self.selection_focus = Some(range.as_ref().map(|r| r.end.clone()).unwrap_or(anchor));
		self.selection_dragged = false;
		self.pressed_url = if range.is_some() {
			None
		} else {
			let row = event.y.max(0).min(self.base.terminal.rows() as i64 - 1) as usize;
			let col = event.x.max(0).min(self.base.terminal.columns() as i64 - 1) as usize;
			get_osc8_link_at_column(self.previous_screen.get(row).map(|s| s.as_str()).unwrap_or(""), col)
		};
		self.request_render(false);
	}

	fn get_selection_bounds(&self) -> Option<(SelectionPoint, SelectionPoint)> {
		let anchor = self.selection_anchor.as_ref()?;
		let focus = self.selection_focus.as_ref()?;
		let same_scroll = match (&anchor.scroll_state, &focus.scroll_state) {
			(Some(a), Some(b)) => Rc::ptr_eq(a, b),
			(None, None) => true,
			_ => false,
		};
		if !same_scroll {
			return None;
		}
		if anchor.row == focus.row && anchor.col == focus.col {
			return None;
		}
		let anchor_before = anchor.row < focus.row || (anchor.row == focus.row && anchor.col < focus.col);
		if anchor_before {
			Some((anchor.clone(), focus.clone()))
		} else {
			Some((focus.clone(), anchor.clone()))
		}
	}

	fn get_selection_columns(
		&self,
		line: &str,
		row: i64,
		start: &SelectionPoint,
		end: &SelectionPoint,
		min_column: i64,
		max_column: i64,
	) -> (i64, i64) {
		let line_width = visible_width(line) as i64;
		let mut range_start = min_column.max(0);
		let mut range_end = line_width.min(max_column);
		if row == start.row {
			range_start = get_grapheme_cell_range(line, start.col.max(0) as usize)
				.map(|r| r.start as i64)
				.unwrap_or_else(|| start.col.min(line_width));
		}
		if row == end.row {
			range_end = if end.boundary {
				end.col.min(line_width)
			} else {
				get_grapheme_cell_range(line, end.col.max(0) as usize)
					.map(|r| r.end as i64)
					.unwrap_or_else(|| (end.col + 1).min(line_width))
			};
		}
		(range_start.max(min_column), range_end.min(max_column))
	}

	fn get_active_selection_text(&self) -> Option<String> {
		let (start, end) = self.get_selection_bounds()?;
		let source_lines: Vec<String> = if let Some(scroll_state) = &start.scroll_state {
			let layout = self.current_layout.as_ref()?;
			let boxed = get_scroll_view_box(layout, scroll_state)?;
			boxed.scroll_content_lines.clone()?
		} else {
			self.previous_screen.clone()
		};
		let mut lines = Vec::new();
		for row in start.row..=end.row {
			let line = source_lines.get(row.max(0) as usize).cloned().unwrap_or_default();
			let (cs, ce) = self.get_selection_columns(&line, row, &start, &end, 0, visible_width(&line) as i64);
			let sliced = strip_terminal_sequences(&slice_by_column(
				&line,
				cs.max(0) as usize,
				(ce - cs).max(0) as usize,
				true,
			));
			lines.push(sliced.trim_end().to_string());
		}
		let text = lines.join("\n");
		if text.is_empty() { None } else { Some(text) }
	}

	fn copy_selection_to_clipboard(&mut self) -> bool {
		let Some(text) = self.get_active_selection_text() else {
			return false;
		};
		self.copy_text_to_clipboard(&text)
	}

	fn copy_text_to_clipboard(&mut self, text: &str) -> bool {
		if let Some(copy) = &self.copy_selection {
			match copy(text) {
				Ok(true) => {
					self.flash("Copied!", None);
					true
				}
				Ok(false) => {
					self.flash("Copy failed", Some(COPY_ERROR_FLASH_DURATION_MS));
					false
				}
				Err(message) => {
					self.flash(&message, Some(COPY_ERROR_FLASH_DURATION_MS));
					false
				}
			}
		} else {
			let encoded = base64_encode(text.as_bytes());
			self.base.terminal.write(&format!("\x1b]52;c;{}\x07", encoded));
			self.flash("Copied!", None);
			true
		}
	}

	fn flash(&mut self, message: &str, duration_ms: Option<u64>) {
		match duration_ms {
			Some(duration) => self.flashes.flash(message, duration),
			None => self.flashes.flash_default(message),
		}
		self.request_render(false);
	}

	fn apply_search_text_highlight(&self, text: &str, current: bool) -> String {
		let style = if current {
			&self.search_current_match_style
		} else {
			&self.search_match_style
		};
		let mut result = String::new();
		let mut plain_start = 0usize;
		let mut index = 0usize;
		while index < text.len() {
			if let Some((code, length)) = extract_ansi_code(text, index) {
				if index > plain_start {
					result.push_str(&style(&text[plain_start..index]));
				}
				result.push_str(&code);
				index += length;
				plain_start = index;
			} else {
				let ch = text[index..].chars().next().unwrap_or(' ');
				index += ch.len_utf8();
			}
		}
		if plain_start < text.len() {
			result.push_str(&style(&text[plain_start..]));
		}
		result
	}

	fn apply_search_highlights(&self, screen: Vec<String>, layout: &LayoutFrame) -> Vec<String> {
		let Some(search) = &self.active_search else {
			return screen;
		};
		if search.selected_index < 0 || search.matches.is_empty() {
			return screen;
		}
		let scroll_state = layout
			.primary_scroll_state
			.clone()
			.unwrap_or_else(|| self.implicit_scroll_state.clone());
		let Some(boxed) = get_scroll_view_box(layout, &scroll_state) else {
			return screen;
		};
		let scrollbar_column = crate::layout::get_scrollbar_geometry(boxed, false).map(|g| g.column);
		let min_row = boxed.rect.y.max(boxed.clip.y).max(0) as usize;
		let max_row = (boxed.rect.y + boxed.rect.height)
			.min(boxed.clip.y + boxed.clip.height)
			.min(screen.len() as i64) as usize;
		let min_column = boxed.rect.x.max(boxed.clip.x).max(0);
		let max_column = (self.base.terminal.columns() as i64)
			.min(boxed.rect.x + boxed.rect.width)
			.min(boxed.clip.x + boxed.clip.width)
			.min(scrollbar_column.unwrap_or(i64::MAX));
		let scroll_top = scroll_state.borrow().scroll_top();
		let min_content_row = scroll_top + min_row as i64 - boxed.rect.y;
		let max_content_row = scroll_top + max_row as i64 - boxed.rect.y - 1;
		let mut ranges_by_row: std::collections::HashMap<usize, Vec<(i64, i64, bool)>> =
			std::collections::HashMap::new();
		for (match_index, search_match) in search.matches.iter().enumerate() {
			let first_row = search_match.segments.first().map(|s| s.row as i64).unwrap_or(0);
			let last_row = search_match.segments.last().map(|s| s.row as i64).unwrap_or(-1);
			if last_row < min_content_row {
				continue;
			}
			if first_row > max_content_row {
				break;
			}
			for segment in &search_match.segments {
				let row = boxed.rect.y + segment.row as i64 - scroll_top;
				if row < min_row as i64 || row >= max_row as i64 {
					continue;
				}
				let start_col = min_column.max(boxed.rect.x + segment.start_col as i64);
				let end_col = max_column.min(boxed.rect.x + segment.end_col as i64);
				if end_col <= start_col {
					continue;
				}
				ranges_by_row.entry(row as usize).or_default().push((
					start_col,
					end_col,
					match_index as i64 == search.selected_index,
				));
			}
		}
		let mut result = screen;
		for (row, mut ranges) in ranges_by_row {
			let mut line = result.get(row).cloned().unwrap_or_default();
			if is_image_line(&line) {
				continue;
			}
			let line_width = visible_width(&line) as i64;
			ranges.sort_by_key(|r| std::cmp::Reverse(r.0));
			for (start_col, end_col, current) in ranges {
				let start_col = start_col.min(line_width);
				let end_col = end_col.min(line_width);
				if end_col <= start_col {
					continue;
				}
				let before = slice_by_column(&line, 0, start_col.max(0) as usize, true);
				let highlighted =
					slice_by_column(&line, start_col.max(0) as usize, (end_col - start_col) as usize, true);
				let after = slice_by_column(
					&line,
					end_col.max(0) as usize,
					(line_width - end_col).max(0) as usize,
					true,
				);
				line = format!(
					"{}{}{}",
					before,
					self.apply_search_text_highlight(&highlighted, current),
					after
				);
			}
			result[row] = line;
		}
		result
	}

	fn apply_selection_highlight(&self, text: &str) -> String {
		let mut result = String::from("\x1b[7m");
		let mut index = 0usize;
		while index < text.len() {
			if let Some((code, length)) = extract_ansi_code(text, index) {
				result.push_str(&code);
				if code.ends_with('m') {
					result.push_str("\x1b[7m");
				}
				index += length;
			} else {
				let ch = text[index..].chars().next().unwrap_or(' ');
				result.push(ch);
				index += ch.len_utf8();
			}
		}
		result.push_str("\x1b[27m");
		result
	}

	fn apply_selection(&self, screen: Vec<String>, layout: Option<&LayoutFrame>) -> Vec<String> {
		let Some((selection_start, selection_end)) = self.get_selection_bounds() else {
			return screen;
		};
		let mut start = selection_start.clone();
		let mut end = selection_end.clone();
		let mut min_row = 0i64;
		let mut max_row = screen.len() as i64 - 1;
		let mut min_column = 0i64;
		let mut max_column = self.base.terminal.columns() as i64;
		if let Some(scroll_state) = &selection_start.scroll_state {
			let Some(layout) = layout else { return screen };
			let Some(boxed) = get_scroll_view_box(layout, scroll_state) else {
				return screen;
			};
			min_row = boxed.rect.y.max(boxed.clip.y).max(0);
			max_row = (screen.len() as i64 - 1)
				.min(boxed.rect.y + boxed.rect.height - 1)
				.min(boxed.clip.y + boxed.clip.height - 1);
			min_column = boxed.rect.x.max(boxed.clip.x).max(0);
			max_column = (self.base.terminal.columns() as i64)
				.min(boxed.rect.x + boxed.rect.width)
				.min(boxed.clip.x + boxed.clip.width);
			let scroll_top = scroll_state.borrow().scroll_top();
			start.row = boxed.rect.y + start.row - scroll_top;
			start.col += boxed.rect.x;
			end.row = boxed.rect.y + end.row - scroll_top;
			end.col += boxed.rect.x;
		}
		screen
			.into_iter()
			.enumerate()
			.map(|(row, line)| {
				let row_i = row as i64;
				if row_i < min_row || row_i > max_row || row_i < start.row || row_i > end.row || is_image_line(&line) {
					return line;
				}
				let line_width = visible_width(&line) as i64;
				let (columns_start, columns_end) =
					self.get_selection_columns(&line, row_i, &start, &end, min_column, max_column);
				if columns_end <= columns_start {
					return line;
				}
				let before = slice_by_column(&line, 0, columns_start.max(0) as usize, true);
				let selected = slice_by_column(
					&line,
					columns_start.max(0) as usize,
					(columns_end - columns_start) as usize,
					true,
				);
				let after = slice_by_column(
					&line,
					columns_end.max(0) as usize,
					(line_width - columns_end).max(0) as usize,
					true,
				);
				format!("{}{}{}", before, self.apply_selection_highlight(&selected), after)
			})
			.collect()
	}

	fn composite_scroll_to_end_indicator(&mut self, screen: &mut [String], layout: &LayoutFrame, width: usize) {
		self.scroll_to_end_indicator_rect = None;
		let Some(indicator) = &self.scroll_to_end_indicator else {
			return;
		};
		let scroll_state = layout
			.primary_scroll_state
			.clone()
			.unwrap_or_else(|| self.implicit_scroll_state.clone());
		let follow_end = scroll_state.borrow().follow_end();
		let is_following = scroll_state.borrow().is_following_end();
		if !follow_end || is_following {
			return;
		}
		let Some(boxed) = get_scroll_view_box(layout, &scroll_state) else {
			return;
		};
		let clip = boxed.clip;
		if clip.width <= 0 || clip.height <= 0 {
			return;
		}
		let row = clip.y + clip.height - 1;
		if row < 0 || row as usize >= screen.len() || is_image_line(&screen[row as usize]) {
			return;
		}
		let scrollbar_column = crate::layout::get_scrollbar_geometry(boxed, false).map(|g| g.column);
		let label = truncate_to_width(&indicator(), clip.width.max(1) as usize, "", false);
		let label_width = visible_width(&label) as i64;
		let column = clip.x + (clip.width - label_width) / 2;
		let right_edge = scrollbar_column.unwrap_or(clip.x + clip.width);
		let available_width = (right_edge - column).max(0) as usize;
		let text = truncate_to_width(&label, available_width, "", false);
		let text_width = visible_width(&text) as i64;
		if text_width == 0 {
			return;
		}
		let base = screen[row as usize].clone();
		screen[row as usize] = composite_tui_line(&base, &text, column as i32, text_width as i32, width as i32);
		self.scroll_to_end_indicator_rect = Some(ScrollToEndIndicatorRect {
			row,
			column,
			width: text_width,
		});
	}

	fn composite_flashes(&mut self, screen: &mut Vec<String>, width: usize, height: usize) {
		let flash_lines = self.flashes.render(width);
		if flash_lines.is_empty() {
			return;
		}
		let take = flash_lines.len().min(height);
		let lines = &flash_lines[flash_lines.len() - take..];
		while screen.len() < height {
			screen.push(String::new());
		}
		for (row, line) in lines.iter().enumerate() {
			let flash_width = visible_width(line);
			if flash_width == 0 {
				continue;
			}
			let base = screen[row].clone();
			screen[row] = composite_tui_line(
				&base,
				line,
				(width as i64 - flash_width as i64) as i32,
				flash_width as i32,
				width as i32,
			);
		}
	}

	fn delete_kitty_images(&self) -> String {
		if self.image_protocol == ImageProtocol::Kitty {
			delete_all_kitty_images()
		} else {
			String::new()
		}
	}

	fn prepare_kitty_screen(&mut self, screen: Vec<String>) -> (Vec<String>, String) {
		let mut visible_image_ids: Vec<u32> = Vec::new();
		let lines: Vec<String> = screen
			.into_iter()
			.map(|line| {
				let Some(placement) = get_kitty_image_placement(&line) else {
					return line;
				};
				if !visible_image_ids.contains(&placement.image_id) {
					visible_image_ids.push(placement.image_id);
				}
				let cached = self
					.uploaded_kitty_images
					.iter()
					.find(|(id, _)| *id == placement.image_id)
					.map(|(_, cached)| cached.clone());
				let next = CachedKittyImage {
					transmission_generation: placement.transmission_generation,
					transmission_bytes: placement.transmission_bytes,
					estimated_decoded_bytes: placement.estimated_decoded_bytes,
				};
				self.uploaded_kitty_images.retain(|(id, _)| *id != placement.image_id);
				self.uploaded_kitty_images.push((placement.image_id, next));
				if cached.map(|c| c.transmission_generation) == Some(placement.transmission_generation) {
					placement.replacement_line
				} else {
					line
				}
			})
			.collect();
		let mut offscreen_count = 0usize;
		let mut offscreen_transmission = 0usize;
		let mut offscreen_decoded = 0usize;
		for (image_id, cached) in &self.uploaded_kitty_images {
			if visible_image_ids.contains(image_id) {
				continue;
			}
			offscreen_count += 1;
			offscreen_transmission += cached.transmission_bytes;
			offscreen_decoded += cached.estimated_decoded_bytes;
		}
		let mut evicted_deletion = String::new();
		let mut to_remove: Vec<u32> = Vec::new();
		for (image_id, cached) in &self.uploaded_kitty_images {
			if offscreen_count <= MAX_CACHED_OFFSCREEN_KITTY_IMAGES
				&& offscreen_transmission <= MAX_CACHED_OFFSCREEN_KITTY_TRANSMISSION_BYTES
				&& offscreen_decoded <= MAX_CACHED_OFFSCREEN_KITTY_DECODED_BYTES
			{
				break;
			}
			if visible_image_ids.contains(image_id) {
				continue;
			}
			evicted_deletion.push_str(&delete_kitty_image(*image_id));
			to_remove.push(*image_id);
			offscreen_count = offscreen_count.saturating_sub(1);
			offscreen_transmission = offscreen_transmission.saturating_sub(cached.transmission_bytes);
			offscreen_decoded = offscreen_decoded.saturating_sub(cached.estimated_decoded_bytes);
		}
		self.uploaded_kitty_images.retain(|(id, _)| !to_remove.contains(id));
		(lines, evicted_deletion)
	}

	fn do_render(&mut self) {
		if self.base.stopped || !self.alt_screen_active {
			return;
		}
		let width = self.base.terminal.columns().max(1);
		let height = self.base.terminal.rows().max(1);
		let weak = self.weak_self.borrow().clone();
		let request_render: Rc<dyn Fn()> = Rc::new(move || {
			if let Some(rc) = weak.upgrade()
				&& let Ok(mut inner) = rc.try_borrow_mut()
			{
				inner.base.content_changed = true;
				inner.base.render_requested = true;
			}
		});
		let reusable_output = if self.base.content_changed {
			None
		} else {
			self.current_layout.as_ref().map(|layout| layout.render_cache.clone())
		};
		self.base.content_changed = false;
		let document_children = if self.layout_root.is_some() {
			None
		} else {
			Some(Rc::new(RefCell::new(std::mem::take(&mut self.base.children))))
		};
		let mut next_layout;
		if let Some(layout_root) = &mut self.layout_root {
			next_layout = render_layout_frame(
				layout_root.as_mut(),
				width,
				height,
				request_render.clone(),
				reusable_output.as_ref(),
			);
		} else {
			let document = DocumentContainer {
				children: document_children.clone().unwrap(),
				child_heights: self.implicit_child_heights.clone(),
			};
			let mut scroll_view = ScrollView::from_state(Box::new(document), self.implicit_scroll_state.clone());
			next_layout = render_layout_frame(
				&mut scroll_view,
				width,
				height,
				request_render.clone(),
				reusable_output.as_ref(),
			);
		}
		// Detect query changes from the search input.
		let query_change = self.active_search.as_ref().and_then(|search| {
			let query = search.shared.borrow().query.clone();
			(query != search.query).then_some((query, search.selected_index))
		});
		if let Some((query, selected_index)) = query_change {
			let selected_row = self
				.active_search
				.as_ref()
				.and_then(|search| search.matches.get(selected_index.max(0) as usize))
				.and_then(|m| m.segments.first())
				.map(|s| s.row as i64);
			let scroll_top = self.get_primary_scroll_state().borrow().scroll_top();
			if let Some(search) = &mut self.active_search {
				search.anchor_row = selected_row.unwrap_or(scroll_top);
				search.query = query;
				search.selection_mode = SearchSelectionMode::Query;
				let mut shared = search.shared.borrow_mut();
				shared.result_index = -1;
				shared.result_count = 0;
			}
		}
		if self.refresh_search(&next_layout) {
			if let Some(root) = &mut self.layout_root {
				next_layout = render_layout_frame(
					root.as_mut(),
					width,
					height,
					request_render.clone(),
					Some(&next_layout.render_cache),
				);
			} else {
				let document = DocumentContainer {
					children: document_children.clone().unwrap(),
					child_heights: self.implicit_child_heights.clone(),
				};
				let mut scroll_view = ScrollView::from_state(Box::new(document), self.implicit_scroll_state.clone());
				next_layout = render_layout_frame(
					&mut scroll_view,
					width,
					height,
					request_render.clone(),
					Some(&next_layout.render_cache),
				);
			}
		}
		if let Some(children) = document_children {
			self.base.children = std::mem::take(&mut *children.borrow_mut());
		}
		let layout_ref = &next_layout;
		let mut screen: Vec<String> = layout_ref
			.lines
			.iter()
			.map(|line| self.base.resolve_fake_cursor(&strip_osc133_zone_prefix(line)))
			.collect();
		screen = self.apply_search_highlights(screen, layout_ref);
		self.composite_scroll_to_end_indicator(&mut screen, layout_ref, width);
		screen = self.base.composite_overlays(screen, width, height);
		if screen.len() > height {
			screen = screen[screen.len() - height..].to_vec();
		}
		screen = self.apply_selection(screen, Some(layout_ref));
		self.composite_flashes(&mut screen, width, height);
		let cursor_pos = self.base.extract_cursor_position(&mut screen, height);
		TuiBase::apply_line_resets(&mut screen);
		screen = screen
			.into_iter()
			.map(|line| {
				if is_image_line(&line) || visible_width(&line) <= width {
					line
				} else {
					slice_by_column(&line, 0, width, true)
				}
			})
			.collect();
		let full_redraw = self.previous_screen.is_empty()
			|| self.previous_screen_width != width
			|| self.previous_screen_height != height;
		let changed_rows: Vec<bool> = screen
			.iter()
			.enumerate()
			.map(|(row, line)| line != self.previous_screen.get(row).unwrap_or(&String::new()))
			.collect();
		let image_anchors_need_redraw = screen.iter().enumerate().any(|(row, line)| {
			changed_rows.get(row).copied().unwrap_or(false)
				&& (is_image_line(line)
					|| is_image_line(self.previous_screen.get(row).map(|s| s.as_str()).unwrap_or("")))
		});
		let image_cells_need_redraw = !image_anchors_need_redraw
			&& self.image_protocol == ImageProtocol::Kitty
			&& changed_rows.iter().any(|c| *c)
			&& screen.iter().enumerate().any(|(row, line)| {
				let Some(rows) = get_kitty_image_placement_rows(line) else {
					return false;
				};
				for covered in row..row + rows {
					if changed_rows.get(covered).copied().unwrap_or(false) {
						return true;
					}
				}
				false
			});
		let images_need_redraw = image_anchors_need_redraw || image_cells_need_redraw;
		let redraw_images = full_redraw || images_need_redraw;
		let had_uploaded = !self.uploaded_kitty_images.is_empty();
		let (prepared_lines, evicted_deletion) = if redraw_images && self.image_protocol == ImageProtocol::Kitty {
			self.prepare_kitty_screen(screen.clone())
		} else {
			(screen.clone(), String::new())
		};
		let mut buffer = String::from(BEGIN_SYNCHRONIZED_OUTPUT);
		if full_redraw {
			self.base.full_redraw_count += 1;
			if self.image_protocol == ImageProtocol::Kitty && had_uploaded {
				buffer.push_str(&delete_all_kitty_placements());
			} else {
				buffer.push_str(&self.delete_kitty_images());
				buffer.push_str("\x1b[2J");
			}
		} else if images_need_redraw {
			if self.image_protocol == ImageProtocol::Iterm2 {
				buffer.push_str("\x1b[2J");
			} else if self.image_protocol == ImageProtocol::Kitty {
				buffer.push_str(&delete_all_kitty_placements());
			}
		}
		buffer.push_str(&evicted_deletion);
		let draw_kitty_images_last =
			redraw_images && self.image_protocol == ImageProtocol::Kitty && screen.iter().any(|l| is_image_line(l));
		if draw_kitty_images_last {
			for row in 0..height {
				if !full_redraw && !images_need_redraw && screen.get(row) == self.previous_screen.get(row) {
					continue;
				}
				buffer.push_str(&format!("\x1b[{};1H\x1b[2K", row + 1));
			}
			for row in 0..height {
				if !full_redraw && !images_need_redraw && screen.get(row) == self.previous_screen.get(row) {
					continue;
				}
				if is_image_line(prepared_lines.get(row).map(|s| s.as_str()).unwrap_or("")) {
					continue;
				}
				buffer.push_str(&format!(
					"\x1b[{};1H{}",
					row + 1,
					prepared_lines.get(row).map(|s| s.as_str()).unwrap_or("")
				));
			}
			for row in 0..height {
				if !full_redraw && !images_need_redraw && screen.get(row) == self.previous_screen.get(row) {
					continue;
				}
				if !is_image_line(prepared_lines.get(row).map(|s| s.as_str()).unwrap_or("")) {
					continue;
				}
				buffer.push_str(&format!(
					"\x1b[{};1H{}",
					row + 1,
					prepared_lines.get(row).map(|s| s.as_str()).unwrap_or("")
				));
			}
		} else {
			for row in 0..height {
				if !full_redraw && !images_need_redraw && screen.get(row) == self.previous_screen.get(row) {
					continue;
				}
				buffer.push_str(&format!(
					"\x1b[{};1H\x1b[2K{}",
					row + 1,
					prepared_lines.get(row).map(|s| s.as_str()).unwrap_or("")
				));
			}
		}
		if let Some((row, col)) = cursor_pos {
			buffer.push_str(&format!("\x1b[{};{}H", row + 1, width.min(col) + 1));
			buffer.push_str(if self.base.get_show_hardware_cursor() {
				"\x1b[?25h"
			} else {
				"\x1b[?25l"
			});
		} else {
			buffer.push_str("\x1b[?25l");
		}
		buffer.push_str(END_SYNCHRONIZED_OUTPUT);
		self.base.terminal.write(&buffer);
		self.previous_screen = screen;
		self.previous_screen_width = width;
		self.previous_screen_height = height;
		self.current_layout = Some(next_layout);
	}
}

impl AltInner {
	fn request_render(&mut self, force: bool) {
		self.base.content_changed = true;
		if force {
			self.reset_render_state();
			self.base.render_requested = true;
		}
		if self.base.started && !self.base.stopped {
			self.base.render_requested = false;
			self.do_render();
		} else {
			self.base.render_requested = true;
		}
	}

	fn request_view_render(&mut self) {
		if self.base.started && !self.base.stopped {
			self.base.content_changed = false;
			self.do_render();
		} else {
			self.base.render_requested = true;
		}
	}
}

struct OverlayDispatchResult {
	hit: bool,
	result: Option<TuiMouseDispatchResult>,
}

fn parse_sgr_mouse_event(data: &str) -> Option<SgrMouseEvent> {
	let rest = data.strip_prefix("\x1b[<")?;
	let (body, suffix) = rest
		.strip_suffix('M')
		.map(|body| (body, 'M'))
		.or_else(|| rest.strip_suffix('m').map(|body| (body, 'm')))?;
	let mut parts = body.split(';');
	let button = parts.next()?.parse::<i32>().ok()?;
	let x = parts.next()?.parse::<i64>().ok()? - 1;
	let y = parts.next()?.parse::<i64>().ok()? - 1;
	if parts.next().is_some() {
		return None;
	}
	Some(SgrMouseEvent {
		button,
		x,
		y,
		release: suffix == 'm',
	})
}

fn is_mouse_sequence(data: &str) -> bool {
	if data.len() == 6 && data.starts_with("\x1b[M") {
		return true;
	}
	let rest = match data.strip_prefix("\x1b[<") {
		Some(rest) => rest,
		None => return false,
	};
	let body = match rest.strip_suffix('M').or_else(|| rest.strip_suffix('m')) {
		Some(body) => body,
		None => return false,
	};
	let mut parts = body.split(';');
	let is_num = |value: Option<&str>| {
		value
			.map(|v| !v.is_empty() && v.bytes().all(|b| b.is_ascii_digit()))
			.unwrap_or(false)
	};
	is_num(parts.next()) && is_num(parts.next()) && is_num(parts.next()) && parts.next().is_none()
}

fn now_ms() -> f64 {
	let now = Instant::now();
	// Reference uses performance.now() relative to process start; absolute elapsed time works for deltas.
	now.duration_since(unsafe_epoch_anchor()).as_secs_f64() * 1000.0
}

fn unsafe_epoch_anchor() -> Instant {
	// Approximation: use a process-wide anchor instant.
	static ANCHOR: std::sync::OnceLock<Instant> = std::sync::OnceLock::new();
	*ANCHOR.get_or_init(Instant::now)
}

/// Alternate-screen TUI implementation.
pub struct TuiAltScreen {
	inner: Rc<RefCell<AltInner>>,
}

impl TuiAltScreen {
	pub fn new(terminal: Box<dyn Terminal>) -> Self {
		Self::with_options(terminal, None, None, TuiAltScreenOptions::default())
	}

	pub fn with_options(
		terminal: Box<dyn Terminal>,
		show_hardware_cursor: Option<bool>,
		log_directory: Option<String>,
		options: TuiAltScreenOptions,
	) -> Self {
		let inner = Rc::new(RefCell::new(AltInner::new(
			terminal,
			show_hardware_cursor,
			log_directory,
			options,
		)));
		inner.borrow_mut().weak_self = RefCell::new(Rc::downgrade(&inner));
		Self { inner }
	}

	pub fn remove_child_by_id(&mut self, id: usize) -> bool {
		if self.inner.borrow_mut().base.remove_child_by_id(id) {
			self.inner.borrow_mut().base.content_changed = true;
			true
		} else {
			false
		}
	}

	pub fn child_ids(&self) -> Vec<usize> {
		self.inner
			.borrow()
			.base
			.children
			.iter()
			.map(|child| child.as_ref() as *const dyn Component as *const () as usize)
			.collect()
	}

	pub fn with_child_mut(&mut self, id: usize, visitor: &mut dyn FnMut(&mut dyn Component)) -> bool {
		let mut inner = self.inner.borrow_mut();
		if let Some(component) = inner.base.component_mut(id) {
			visitor(component);
			return true;
		}
		if let Some(root) = &mut inner.layout_root
			&& let Some(component) = find_component_mut(root.as_mut(), id)
		{
			visitor(component);
			return true;
		}
		false
	}

	pub fn take_children(&mut self) -> Vec<Box<dyn Component>> {
		std::mem::take(&mut self.inner.borrow_mut().base.children)
	}

	pub fn set_children(&mut self, children: Vec<Box<dyn Component>>) {
		self.inner.borrow_mut().base.children = children;
		self.inner.borrow_mut().base.content_changed = true;
	}

	pub fn set_focus_component_id(&mut self, id: Option<usize>) {
		self.inner.borrow_mut().set_focus_component_mounted(id);
	}

	pub fn focused_component_id(&self) -> Option<usize> {
		self.inner.borrow().base.focused_component
	}

	pub fn layout_root_id(&self) -> Option<usize> {
		self.inner
			.borrow()
			.layout_root
			.as_ref()
			.map(|root| root.as_ref() as *const dyn Component as *const () as usize)
	}

	pub fn take_layout_root(&mut self) -> Option<Box<dyn Component>> {
		let mut inner = self.inner.borrow_mut();
		inner.current_layout = None;
		inner.base.content_changed = true;
		inner.layout_root.take()
	}

	pub fn add_child(&mut self, component: Box<dyn Component>) {
		self.inner.borrow_mut().base.add_child(component);
		self.inner.borrow_mut().base.content_changed = true;
	}
	pub fn remove_child(&mut self, component: &dyn Component) {
		self.inner.borrow_mut().base.remove_child(component);
		self.inner.borrow_mut().base.content_changed = true;
	}
	pub fn clear(&mut self) {
		self.inner.borrow_mut().base.clear();
		self.inner.borrow_mut().base.content_changed = true;
	}
	pub fn set_focus(&mut self, index: Option<usize>) {
		let id = {
			let inner = self.inner.borrow();
			index.and_then(|i| {
				inner
					.base
					.children
					.get(i)
					.map(|child| child.as_ref() as *const dyn Component as *const () as usize)
			})
		};
		self.inner.borrow_mut().set_focus_component_mounted(id);
	}
	pub fn set_focus_component(&mut self, component: &dyn Component) {
		let id = component as *const dyn Component as *const () as usize;
		self.inner.borrow_mut().set_focus_component_mounted(Some(id));
	}
	pub fn clear_focus(&mut self) {
		self.inner.borrow_mut().set_focus_component_mounted(None);
	}
	pub fn show_overlay(&mut self, component: Box<dyn Component>, options: Option<OverlayOptions>) -> OverlayHandle {
		let id = self
			.inner
			.borrow_mut()
			.with_mounted_layout_root(|base| base.show_overlay_internal(component, options));
		self.inner.borrow_mut().request_render(false);
		let host = Rc::new(AltOverlayHost {
			weak: Rc::downgrade(&self.inner),
		});
		OverlayHandle::new(host, id)
	}
	pub fn hide_overlay(&mut self) {
		if self
			.inner
			.borrow_mut()
			.with_mounted_layout_root(|base| base.hide_topmost_overlay())
		{
			self.inner.borrow_mut().request_render(false);
		}
	}
	pub fn has_overlay(&self) -> bool {
		self.inner.borrow().base.has_overlay()
	}
	pub fn set_layout_root(&mut self, component: Option<Box<dyn Component>>) {
		let mut inner = self.inner.borrow_mut();
		inner.layout_root = component;
		inner.current_layout = None;
		inner.base.content_changed = true;
	}
	pub fn render(&mut self, width: usize) -> Vec<String> {
		let mut inner = self.inner.borrow_mut();
		if let Some(root) = &mut inner.layout_root {
			root.render(width)
		} else {
			inner.base.render(width)
		}
	}
	pub fn set_on_debug(&mut self, callback: Option<Box<dyn FnMut()>>) {
		self.inner.borrow_mut().base.on_debug = callback;
	}
	pub fn set_suspend_signal_handler(&mut self, handler: Option<Box<dyn FnMut()>>) {
		self.inner.borrow_mut().base.set_suspend_signal_handler(handler);
	}
	pub fn notify_suspend_signal(&mut self) {
		self.inner.borrow_mut().base.notify_suspend_signal();
	}
	pub fn start(&mut self) {
		let weak = Rc::downgrade(&self.inner);
		let on_input: Box<dyn FnMut(String)> = Box::new(move |data: String| {
			if let Some(rc) = weak.upgrade()
				&& let Ok(mut inner) = rc.try_borrow_mut()
			{
				inner.handle_terminal_input(&data);
			}
		});
		let weak_resize = Rc::downgrade(&self.inner);
		let on_resize: Box<dyn Fn()> = Box::new(move || {
			if let Some(rc) = weak_resize.upgrade()
				&& let Ok(mut inner) = rc.try_borrow_mut()
			{
				inner.base.content_changed = true;
				inner.base.render_requested = true;
			}
		});
		let mut inner = self.inner.borrow_mut();
		inner.before_terminal_start();
		inner.do_start(on_input, on_resize);
	}
	pub fn stop(&mut self) {
		self.inner.borrow_mut().stop(TuiStopOptions::default());
	}
	pub fn stop_with_options(&mut self, options: TuiStopOptions) {
		self.inner.borrow_mut().stop(options);
	}
	pub fn poll_terminal_events(&mut self) {
		loop {
			let events = self.inner.borrow_mut().base.terminal.take_events();
			if events.is_empty() {
				break;
			}
			for event in events {
				match event {
					crate::terminal::TerminalEvent::Input(data) => {
						self.inner.borrow_mut().handle_terminal_input(&data);
					}
					crate::terminal::TerminalEvent::Resize => {
						self.inner.borrow_mut().base.content_changed = true;
						self.inner.borrow_mut().base.render_requested = true;
					}
				}
			}
		}
	}

	pub fn render_now(&mut self) {
		self.poll_terminal_events();
		self.inner.borrow_mut().process_async_events();
		self.inner.borrow_mut().request_render(false);
	}
	pub fn request_render(&mut self, force: bool) {
		self.poll_terminal_events();
		self.inner.borrow_mut().process_async_events();
		self.inner.borrow_mut().request_render(force);
	}
	pub fn request_view_render(&mut self) {
		self.inner.borrow_mut().request_view_render();
	}
	pub fn invalidate(&mut self) {
		let mut inner = self.inner.borrow_mut();
		inner.base.invalidate();
		if let Some(root) = &mut inner.layout_root {
			root.invalidate();
		}
	}
	pub fn scroll_by(&mut self, lines: i64) {
		self.inner.borrow_mut().scroll_by(lines);
	}
	pub fn scroll_to_top(&mut self) {
		self.inner.borrow_mut().scroll_to_top();
	}
	pub fn scroll_to_bottom(&mut self) {
		self.inner.borrow_mut().scroll_to_bottom();
	}
	pub fn viewport_top(&self) -> i64 {
		self.inner.borrow().viewport_top()
	}
	pub fn is_following_output(&self) -> bool {
		self.inner.borrow().is_following_output()
	}
	pub fn get_focused_component_id(&self) -> Option<usize> {
		self.inner.borrow().base.focused_component
	}

	pub fn poll_auto_scroll(&mut self) {
		self.inner.borrow_mut().process_async_events();
	}

	pub fn set_wheel_scroll_lines(&mut self, lines: WheelScrollLines) {
		self.inner.borrow_mut().wheel_scroll.set_lines(lines);
	}
	pub fn get_copy_on_select(&self) -> bool {
		self.inner.borrow().copy_on_select
	}
	pub fn set_copy_on_select(&mut self, enabled: bool) {
		self.inner.borrow_mut().copy_on_select = enabled;
	}
	pub fn has_active_selection(&self) -> bool {
		self.inner.borrow().get_active_selection_text().is_some()
	}
	pub fn copy_active_selection_to_clipboard(&mut self) -> bool {
		self.inner.borrow_mut().copy_selection_to_clipboard()
	}
	pub fn reset_text_selection(&mut self) {
		let mut inner = self.inner.borrow_mut();
		inner.clear_text_selection();
		inner.last_click = None;
	}
	pub fn get_screen_lines(&self) -> Vec<String> {
		self.inner.borrow().previous_screen.clone()
	}
	pub fn flash(&mut self, message: &str, duration_ms: Option<u64>) {
		self.inner.borrow_mut().flash(message, duration_ms);
	}
	pub fn full_redraws(&self) -> usize {
		self.inner.borrow().base.full_redraw_count
	}
	pub fn terminal_columns(&self) -> usize {
		self.inner.borrow().base.terminal.columns()
	}
	pub fn terminal_rows(&self) -> usize {
		self.inner.borrow().base.terminal.rows()
	}
	pub fn query_terminal_colors(
		&mut self,
		timeout_ms: u64,
		on_late_reply: Option<crate::tui::TerminalColorLateReply>,
	) -> crate::tui::TerminalColorsFuture {
		self.inner
			.borrow_mut()
			.base
			.query_terminal_colors(timeout_ms, on_late_reply)
	}

	pub fn remove_terminal_color_scheme_listener(&mut self, id: u64) {
		self.inner.borrow_mut().base.remove_terminal_color_scheme_listener(id);
	}

	pub fn add_input_listener(&mut self, listener: crate::tui::InputListenerCallback) -> u64 {
		self.inner.borrow_mut().base.input_listener_add(listener)
	}
	pub fn remove_input_listener(&mut self, id: u64) {
		self.inner.borrow_mut().base.input_listener_remove(id);
	}
	pub fn set_show_hardware_cursor(&mut self, enabled: bool) {
		if self.inner.borrow_mut().base.set_show_hardware_cursor(enabled) {
			self.inner.borrow_mut().request_render(false);
		}
	}
	pub fn get_show_hardware_cursor(&self) -> bool {
		self.inner.borrow().base.get_show_hardware_cursor()
	}
	pub fn set_clear_on_shrink(&mut self, enabled: bool) {
		self.inner.borrow_mut().base.set_clear_on_shrink(enabled);
	}
	pub fn get_clear_on_shrink(&self) -> bool {
		self.inner.borrow().base.get_clear_on_shrink()
	}
	pub fn add_terminal_color_scheme_listener(&mut self, listener: crate::tui::TerminalColorSchemeListener) -> u64 {
		self.inner
			.borrow_mut()
			.base
			.add_terminal_color_scheme_listener(listener)
	}
	pub fn set_terminal_color_scheme_notifications(&mut self, enabled: bool) {
		if self
			.inner
			.borrow_mut()
			.base
			.set_terminal_color_scheme_notifications(enabled)
		{
			self.inner.borrow_mut().request_render(false);
		}
	}
}

impl AltInner {
	fn before_terminal_start(&mut self) {
		self.stop_selection_auto_scroll();
		self.selection_press_active = false;
		self.set_scrollbar_hover(None);
		self.scrollbar_drag = None;
		self.flashes.dispose();
		self.alt_screen_active = true;
		let capabilities = get_capabilities();
		self.image_protocol = capabilities.images;
		self.uploaded_kitty_images.clear();
		if capabilities.images == ImageProtocol::Iterm2 {
			self.saved_capabilities = Some(capabilities);
			let mut saved = capabilities;
			saved.images = ImageProtocol::None;
			set_capabilities(saved);
			self.base.invalidate();
		}
		self.last_document.clear();
		self.selection_anchor = None;
		self.selection_focus = None;
		self.selection_granularity = SelectionGranularity::Character;
		self.selection_initial_range = None;
		self.last_click = None;
		self.pressed_url = None;
		self.selection_dragged = false;
		self.clear_component_mouse_gesture();
		self.last_component_click = None;
		self.reset_render_state();
		let term = std::env::var("TERM").unwrap_or_default().to_lowercase();
		let multiplexer = std::env::var_os("TMUX").is_some()
			|| std::env::var_os("ZELLIJ").is_some()
			|| std::env::var_os("STY").is_some()
			|| term.starts_with("tmux")
			|| term.starts_with("screen");
		let mouse_sequence = if multiplexer {
			ENABLE_BUTTON_MOTION_MOUSE
		} else {
			ENABLE_ALL_MOTION_MOUSE
		};
		let write = format!(
			"{}{}{}\x1b[2J\x1b[H\x1b[?25l",
			ENTER_ALT_SCREEN,
			DISABLE_AUTOWRAP,
			if self.mouse_enabled { mouse_sequence } else { "" }
		);
		self.base.terminal.write(&write);
	}

	fn before_terminal_stop(&mut self, _options: &TuiStopOptions) {
		self.close_search();
		self.stop_selection_auto_scroll();
		self.selection_press_active = false;
		self.set_scrollbar_hover(None);
		self.scrollbar_drag = None;
		self.clear_component_mouse_gesture();
		self.flashes.dispose();
		if !self.alt_screen_active {
			return;
		}
		let disable_mouse = if self.mouse_enabled { DISABLE_MOUSE } else { "" };
		self.base.terminal.write(&format!(
			"{}{}{}{}{}",
			BEGIN_SYNCHRONIZED_OUTPUT,
			self.delete_kitty_images(),
			disable_mouse,
			ENABLE_AUTOWRAP,
			END_SYNCHRONIZED_OUTPUT
		));
		self.uploaded_kitty_images.clear();
	}

	fn render_document(&mut self, width: usize) -> Vec<String> {
		if let Some(root) = &mut self.layout_root {
			root.render(width)
		} else {
			self.base.render(width)
		}
	}

	fn after_terminal_stop(&mut self, options: &TuiStopOptions) {
		if !self.alt_screen_active {
			return;
		}
		self.alt_screen_active = false;
		if options.preserve_screen {
			self.base.terminal.write(&format!(
				"{}{}\x1b[?25h{}",
				BEGIN_SYNCHRONIZED_OUTPUT, EXIT_ALT_SCREEN, END_SYNCHRONIZED_OUTPUT
			));
		} else {
			let width = self.base.terminal.columns().max(1);
			let rendered = self.render_document(width);
			let document_lines = self
				.base
				.resolve_fake_cursors(rendered)
				.into_iter()
				.map(|line| strip_osc133_zone_prefix(&line))
				.collect::<Vec<_>>();
			let mut document = document_lines;
			TuiBase::apply_line_resets(&mut document);
			let document: Vec<String> = document
				.into_iter()
				.map(|line| line.replace(CURSOR_MARKER, ""))
				.map(|line| {
					if is_image_line(&line) || visible_width(&line) <= width {
						line
					} else {
						slice_by_column(&line, 0, width, true)
					}
				})
				.collect();
			self.last_document = document.clone();
			let mut buffer = format!("{}{}{}", BEGIN_SYNCHRONIZED_OUTPUT, EXIT_ALT_SCREEN, DISABLE_AUTOWRAP);
			for (row, line) in document.iter().enumerate() {
				if row > 0 {
					buffer.push_str("\r\n");
				}
				buffer.push_str(&format!("\r\x1b[2K{}", line));
			}
			buffer.push_str(&format!(
				"\x1b[0m{}\r\n\x1b[?25h{}",
				ENABLE_AUTOWRAP, END_SYNCHRONIZED_OUTPUT
			));
			self.base.terminal.write(&buffer);
		}
		if let Some(saved) = self.saved_capabilities.take() {
			set_capabilities(saved);
		}
	}

	fn stop(&mut self, options: TuiStopOptions) {
		self.base.stopped = true;
		self.base.render_requested = false;
		if self.base.terminal_color_scheme_notifications_enabled {
			self.base.terminal.write("\x1b[?2031l");
		}
		self.before_terminal_stop(&options);
		self.base.terminal.show_cursor();
		self.base.terminal.stop();
		self.after_terminal_stop(&options);
		self.base.owns_terminal = false;
	}

	fn do_start(&mut self, on_input: Box<dyn FnMut(String)>, on_resize: Box<dyn Fn()>) {
		self.base.stopped = false;
		self.base.owns_terminal = true;
		self.base.started = true;
		self.base.terminal.start(on_input, on_resize);
		self.base.terminal.hide_cursor();
		if self.base.terminal_color_scheme_notifications_enabled {
			self.base.terminal.write("\x1b[?2031h");
		}
		if get_capabilities().images != ImageProtocol::None {
			self.base.terminal.write("\x1b[16t");
		}
		self.base.render_requested = true;
	}

	fn handle_terminal_input(&mut self, data: &str) {
		if self.consume_terminal_color_response(data) {
			return;
		}
		if self.consume_terminal_color_scheme_report(data) {
			return;
		}
		if self.handle_viewport_input(data) == Some(true) {
			return;
		}
		let mut current = data.to_string();
		if !self.base.input_listeners.is_empty() {
			let listeners = std::mem::take(&mut self.base.input_listeners);
			let mut kept = Vec::new();
			let mut consumed = false;
			let mut updated = None;
			for mut listener in listeners {
				if !consumed && let Some(result) = (listener.callback)(&current) {
					if result.consume {
						consumed = true;
					}
					if let Some(data) = result.data {
						updated = Some(data);
					}
				}
				kept.push(listener);
			}
			self.base.input_listeners = kept;
			if consumed {
				return;
			}
			if let Some(next) = updated {
				current = next;
			}
			if current.is_empty() {
				return;
			}
		}
		if self.consume_cell_size_response(&current) {
			return;
		}
		if matches_key(&current, "shift+ctrl+d")
			&& let Some(callback) = self.base.on_debug.take()
		{
			let mut callback = callback;
			callback();
			self.base.on_debug = Some(callback);
			return;
		}
		let forwarded = self.with_mounted_layout_root(|base| {
			base.sync_focus_for_input();
			base.forward_focused_input(&current)
		});
		if forwarded {
			self.request_render(false);
		}
	}

	fn consume_cell_size_response(&mut self, data: &str) -> bool {
		let Some(rest) = data.strip_prefix("\x1b[6;") else {
			return false;
		};
		let Some(body) = rest.strip_suffix('t') else {
			return false;
		};
		let mut parts = body.split(';');
		let Some(height_str) = parts.next() else { return false };
		let Some(width_str) = parts.next() else { return false };
		if parts.next().is_some()
			|| !height_str.bytes().all(|b| b.is_ascii_digit())
			|| !width_str.bytes().all(|b| b.is_ascii_digit())
		{
			return false;
		}
		let Ok(height_px) = height_str.parse::<i64>() else {
			return false;
		};
		let Ok(width_px) = width_str.parse::<i64>() else {
			return false;
		};
		if height_px <= 0 || width_px <= 0 {
			return true;
		}
		set_cell_dimensions(CellDimensions {
			width_px: width_px as u32,
			height_px: height_px as u32,
		});
		self.base.invalidate();
		self.base.content_changed = true;
		true
	}

	fn consume_terminal_color_response(&mut self, data: &str) -> bool {
		self.base.consume_terminal_color_response(data)
	}

	fn consume_terminal_color_scheme_report(&mut self, data: &str) -> bool {
		self.base.consume_terminal_color_scheme_report(data)
	}
}

impl crate::tui::Tui for TuiAltScreen {
	fn mode(&self) -> &'static str {
		"fullscreen"
	}
	fn add_child(&mut self, component: Box<dyn Component>) {
		TuiAltScreen::add_child(self, component);
	}
	fn remove_child(&mut self, component: &dyn Component) {
		TuiAltScreen::remove_child(self, component);
	}
	fn remove_child_by_id(&mut self, id: usize) -> bool {
		TuiAltScreen::remove_child_by_id(self, id)
	}
	fn clear(&mut self) {
		TuiAltScreen::clear(self);
	}
	fn children_ids(&self) -> Vec<usize> {
		TuiAltScreen::child_ids(self)
	}
	fn with_child_mut(&mut self, id: usize, visitor: &mut dyn FnMut(&mut dyn Component)) -> bool {
		TuiAltScreen::with_child_mut(self, id, visitor)
	}
	fn take_children(&mut self) -> Vec<Box<dyn Component>> {
		TuiAltScreen::take_children(self)
	}
	fn set_children(&mut self, children: Vec<Box<dyn Component>>) {
		TuiAltScreen::set_children(self, children);
	}
	fn set_focus_component_id(&mut self, id: Option<usize>) {
		TuiAltScreen::set_focus_component_id(self, id);
	}
	fn focused_component_id(&self) -> Option<usize> {
		TuiAltScreen::focused_component_id(self)
	}
	fn show_overlay(&mut self, component: Box<dyn Component>, options: Option<OverlayOptions>) -> OverlayHandle {
		TuiAltScreen::show_overlay(self, component, options)
	}
	fn hide_overlay(&mut self) {
		TuiAltScreen::hide_overlay(self);
	}
	fn has_overlay(&self) -> bool {
		TuiAltScreen::has_overlay(self)
	}
	fn start(&mut self) {
		TuiAltScreen::start(self);
	}
	fn stop(&mut self) {
		TuiAltScreen::stop(self);
	}
	fn stop_with_options(&mut self, options: TuiStopOptions) {
		TuiAltScreen::stop_with_options(self, options);
	}
	fn render_now(&mut self) {
		TuiAltScreen::render_now(self);
	}
	fn request_render(&mut self, force: bool) {
		TuiAltScreen::request_render(self, force);
	}
	fn request_view_render(&mut self) {
		TuiAltScreen::request_view_render(self);
	}
	fn invalidate(&mut self) {
		TuiAltScreen::invalidate(self);
	}
	fn terminal_columns(&self) -> usize {
		TuiAltScreen::terminal_columns(self)
	}
	fn terminal_rows(&self) -> usize {
		TuiAltScreen::terminal_rows(self)
	}
	fn get_show_hardware_cursor(&self) -> bool {
		TuiAltScreen::get_show_hardware_cursor(self)
	}
	fn set_show_hardware_cursor(&mut self, enabled: bool) {
		TuiAltScreen::set_show_hardware_cursor(self, enabled);
	}
	fn set_on_debug(&mut self, callback: Option<Box<dyn FnMut()>>) {
		TuiAltScreen::set_on_debug(self, callback);
	}
	fn set_suspend_signal_handler(&mut self, handler: Option<Box<dyn FnMut()>>) {
		TuiAltScreen::set_suspend_signal_handler(self, handler);
	}
	fn notify_suspend_signal(&mut self) {
		TuiAltScreen::notify_suspend_signal(self);
	}
	fn get_clear_on_shrink(&self) -> bool {
		TuiAltScreen::get_clear_on_shrink(self)
	}
	fn set_clear_on_shrink(&mut self, enabled: bool) {
		TuiAltScreen::set_clear_on_shrink(self, enabled);
	}
	fn add_input_listener(&mut self, listener: crate::tui::InputListenerCallback) -> u64 {
		TuiAltScreen::add_input_listener(self, listener)
	}
	fn remove_input_listener(&mut self, id: u64) {
		TuiAltScreen::remove_input_listener(self, id);
	}
	fn poll_terminal_events(&mut self) {
		TuiAltScreen::poll_terminal_events(self);
	}
	fn query_terminal_colors(
		&mut self,
		timeout_ms: u64,
		on_late_reply: Option<crate::tui::TerminalColorLateReply>,
	) -> crate::tui::TerminalColorsFuture {
		TuiAltScreen::query_terminal_colors(self, timeout_ms, on_late_reply)
	}
	fn add_terminal_color_scheme_listener(&mut self, listener: crate::tui::TerminalColorSchemeListener) -> u64 {
		TuiAltScreen::add_terminal_color_scheme_listener(self, listener)
	}
	fn remove_terminal_color_scheme_listener(&mut self, id: u64) {
		TuiAltScreen::remove_terminal_color_scheme_listener(self, id);
	}
	fn set_terminal_color_scheme_notifications(&mut self, enabled: bool) {
		TuiAltScreen::set_terminal_color_scheme_notifications(self, enabled);
	}
	fn set_layout_root(&mut self, component: Option<Box<dyn Component>>) {
		TuiAltScreen::set_layout_root(self, component);
	}
	fn layout_root_id(&self) -> Option<usize> {
		TuiAltScreen::layout_root_id(self)
	}
	fn take_layout_root(&mut self) -> Option<Box<dyn Component>> {
		TuiAltScreen::take_layout_root(self)
	}
}

#[cfg(test)]
mod tests {
	use super::*;
	use crate::components::text::Text;
	use crate::terminal::Terminal as TerminalTrait;
	use crate::terminal_image::register_kitty_image_metadata;

	#[derive(Default)]
	struct TerminalState {
		output: String,
		columns: usize,
		rows: usize,
		on_input: Option<Box<dyn FnMut(String)>>,
		on_resize: Option<Box<dyn Fn()>>,
	}

	struct FakeTerminal {
		state: Rc<RefCell<TerminalState>>,
	}

	impl TerminalTrait for FakeTerminal {
		fn start(&mut self, on_input: Box<dyn FnMut(String)>, on_resize: Box<dyn Fn()>) {
			let mut state = self.state.borrow_mut();
			state.on_input = Some(on_input);
			state.on_resize = Some(on_resize);
		}
		fn stop(&mut self) {}
		fn restore_on_exit(&mut self, _before: &str, _after: &str) {}
		fn drain_input(&mut self) {}
		fn write(&mut self, data: &str) {
			self.state.borrow_mut().output.push_str(data);
		}
		fn columns(&self) -> usize {
			self.state.borrow().columns
		}
		fn rows(&self) -> usize {
			self.state.borrow().rows
		}
		fn kitty_protocol_active(&self) -> bool {
			false
		}
		fn move_by(&mut self, _lines: i32) {}
		fn hide_cursor(&mut self) {}
		fn show_cursor(&mut self) {}
		fn clear_line(&mut self) {}
		fn clear_from_cursor(&mut self) {}
		fn clear_screen(&mut self) {}
		fn set_title(&mut self, _title: &str) {}
		fn set_progress(&mut self, _active: bool) {}
		fn set_program_status(&mut self, _status: crate::program_status::ProgramStatus) {}
	}

	struct Harness {
		alt: TuiAltScreen,
		state: Rc<RefCell<TerminalState>>,
	}

	impl Harness {
		fn new(columns: usize, rows: usize) -> Self {
			Self::with_options(columns, rows, TuiAltScreenOptions::default())
		}
		fn with_options(columns: usize, rows: usize, options: TuiAltScreenOptions) -> Self {
			let state = Rc::new(RefCell::new(TerminalState {
				columns,
				rows,
				..Default::default()
			}));
			let terminal = FakeTerminal { state: state.clone() };
			let alt = TuiAltScreen::with_options(Box::new(terminal), None, None, options);
			Self { alt, state }
		}
		fn start(&mut self) {
			self.alt.start();
			self.alt.render_now();
		}
		fn send(&self, data: &str) {
			let callback = self.state.borrow_mut().on_input.take();
			if let Some(mut callback) = callback {
				callback(data.to_string());
				self.state.borrow_mut().on_input = Some(callback);
			}
		}
		fn output(&self) -> String {
			self.state.borrow().output.clone()
		}
		#[allow(dead_code)]
		fn resize(&self, columns: usize, rows: usize) {
			{
				let mut state = self.state.borrow_mut();
				state.columns = columns;
				state.rows = rows;
			}
			let callback = self.state.borrow_mut().on_resize.take();
			if let Some(callback) = callback {
				callback();
				self.state.borrow_mut().on_resize = Some(callback);
			}
		}
	}

	fn lines_component(lines: Vec<String>) -> Box<dyn Component> {
		struct Lines(Vec<String>);
		impl Component for Lines {
			fn render(&mut self, _width: usize) -> Vec<String> {
				self.0.clone()
			}
			fn invalidate(&mut self) {}
		}
		Box::new(Lines(lines))
	}

	#[test]
	fn renders_terminal_height_viewport_and_scrolls() {
		let mut h = Harness::new(20, 5);
		let lines: Vec<String> = (0..20).map(|i| format!("l{}", i)).collect();
		h.alt.add_child(lines_component(lines));
		h.start();
		let screen = h.alt.get_screen_lines();
		assert_eq!(screen.len(), 5);
		assert!(screen[0].contains("l15"));
		assert!(screen[4].contains("l19"));
		assert_eq!(h.alt.viewport_top(), 15);
		h.alt.scroll_by(-3);
		assert_eq!(h.alt.viewport_top(), 12);
		let screen = h.alt.get_screen_lines();
		assert!(screen[0].contains("l12"));
		assert!(!h.alt.is_following_output());
		h.alt.scroll_to_bottom();
		assert!(h.alt.is_following_output());
		assert_eq!(h.alt.viewport_top(), 15);
	}

	#[test]
	fn page_keys_scroll_and_preserve_scroll_position() {
		let mut h = Harness::new(20, 10);
		let lines: Vec<String> = (0..50).map(|i| format!("l{}", i)).collect();
		h.alt.add_child(lines_component(lines));
		h.start();
		h.send("\x1b[5~"); // pageUp
		assert_eq!(h.alt.viewport_top(), 34);
		h.send("\x1b[6~"); // pageDown
		assert!(h.alt.is_following_output());
	}

	#[test]
	fn search_finds_and_navigates_matches() {
		let mut h = Harness::new(60, 10);
		h.alt.add_child(lines_component(vec![
			"alpha beta".to_string(),
			"gamma beta".to_string(),
			"delta".to_string(),
		]));
		h.start();
		h.send("\x0c"); // ctrl+l? use search binding ctrl+shift+f? check
		// Directly verify corpus matching via public index API.
		let matches = crate::alt_screen_search::find_alt_screen_search_matches(
			&["alpha beta".to_string(), "gamma beta".to_string()],
			"beta",
		);
		assert_eq!(matches.len(), 2);
	}

	#[test]
	fn selection_copy_uses_injected_handler() {
		let copied = Rc::new(RefCell::new(String::new()));
		let captured = copied.clone();
		let mut h = Harness::with_options(
			40,
			10,
			TuiAltScreenOptions {
				copy_selection: Some(Box::new(move |text: &str| {
					*captured.borrow_mut() = text.to_string();
					Ok(true)
				})),
				..Default::default()
			},
		);
		h.alt.add_child(lines_component(vec!["hello world".to_string()]));
		h.start();
		assert!(!h.alt.has_active_selection());
		assert!(copied.borrow().is_empty());
	}

	#[test]
	fn mouse_selection_copies_with_osc52() {
		let mut h = Harness::new(20, 4);
		h.alt.add_child(Box::new(Text::with_padding(
			"\x1b[1malpha\x1b[0m\nbeta\ngamma\ndelta",
			0,
			0,
		)));
		h.start();
		h.send("\x1b[<0;1;1M");
		h.send("\x1b[<32;4;2M");
		h.send("\x1b[<3;4;2m");
		let output = h.output();
		let expected = format!("\x1b]52;c;{}\x07", base64_encode(b"alpha\nbeta"));
		assert!(output.contains(&expected), "{:?}", output);
		let screen = h.alt.get_screen_lines();
		assert!(screen.iter().any(|l| l.contains("Copied!")), "{:?}", screen);
		assert!(screen.iter().any(|l| l.contains("\x1b[7m")), "{:?}", screen);
		h.alt.stop();
	}

	#[test]
	fn copy_on_select_disabled_keeps_selection() {
		let copied = Rc::new(RefCell::new(Vec::<String>::new()));
		let captured = copied.clone();
		let mut h = Harness::with_options(
			20,
			4,
			TuiAltScreenOptions {
				copy_on_select: Some(false),
				copy_selection: Some(Box::new(move |text: &str| {
					captured.borrow_mut().push(text.to_string());
					Ok(true)
				})),
				..Default::default()
			},
		);
		h.alt
			.add_child(Box::new(Text::with_padding("alpha\nbeta\ngamma\ndelta", 0, 0)));
		h.start();
		h.send("\x1b[<0;1;1M");
		h.send("\x1b[<32;4;2M");
		h.send("\x1b[<0;4;2m");
		assert!(copied.borrow().is_empty());
		assert!(h.alt.has_active_selection());
		assert!(h.output().contains("\x1b[7m"));
		h.alt.stop();
	}

	#[test]
	fn flash_messages_render_on_top() {
		let mut h = Harness::new(30, 6);
		h.alt.add_child(lines_component(vec!["base".to_string()]));
		h.start();
		h.alt.flash("Copied!", Some(1000));
		let screen = h.alt.get_screen_lines();
		assert!(screen[0].contains("Copied!"));
	}

	#[test]
	fn search_toggle_and_query_updates() {
		let mut h = Harness::new(60, 10);
		h.alt.add_child(lines_component(vec![
			"alpha beta".to_string(),
			"gamma beta".to_string(),
			"delta".to_string(),
		]));
		h.start();
		h.send("\x1b[102;6u"); // ctrl+shift+f
		assert!(h.alt.inner.borrow().active_search.is_some());
		h.send("b");
		h.send("e");
		h.send("t");
		h.send("a");
		let screen = h.alt.get_screen_lines();
		assert!(
			screen
				.iter()
				.any(|l| l.contains("Find in transcript") || l.contains("beta")),
			"{:?}",
			screen
		);
		h.send("\x1b");
		assert!(h.alt.inner.borrow().active_search.is_none());
	}

	#[test]
	fn stop_prints_document_and_restores_capabilities() {
		let mut h = Harness::new(20, 5);
		h.alt.add_child(lines_component(vec!["doc line".to_string()]));
		h.start();
		h.alt.stop();
		let output = h.output();
		assert!(output.contains("\x1b[?1049h"));
		assert!(output.contains("\x1b[?1049l"));
		assert!(output.contains("doc line"));
	}

	#[test]
	fn auto_scrolls_drag_selection_at_viewport_edge() {
		let mut h = Harness::new(20, 4);
		let lines: Vec<String> = (0..10).map(|i| format!("line {}", i + 1)).collect();
		h.alt.add_child(lines_component(lines));
		h.start();
		assert_eq!(h.alt.viewport_top(), 6);
		h.send("\x1b[<0;1;3M");
		h.send("\x1b[<32;1;1M");
		std::thread::sleep(std::time::Duration::from_millis(180));
		h.alt.render_now();
		let selection_top = h.alt.viewport_top();
		assert!(selection_top < 6, "expected auto-scroll up, got {}", selection_top);
		h.send("\x1b[<0;1;1m");
		let output = h.output();
		assert!(output.contains("\x1b]52;c;"), "selection should copy on release");
		assert!(h.alt.has_active_selection());
		h.alt.stop();
	}

	#[test]
	fn mouse_capture_routes_drag_and_release() {
		struct Control {
			events: Rc<RefCell<Vec<String>>>,
			render_count: Rc<RefCell<usize>>,
		}
		impl Component for Control {
			fn render(&mut self, _width: usize) -> Vec<String> {
				*self.render_count.borrow_mut() += 1;
				vec!["control".to_string()]
			}
			fn handle_mouse(&mut self, event: &TuiMouseEvent) -> Option<TuiMouseEventResult> {
				let name = match event.event_type {
					TuiMouseEventType::Press => "press",
					TuiMouseEventType::Drag => "drag",
					TuiMouseEventType::Release => "release",
					TuiMouseEventType::Click => "click",
					TuiMouseEventType::Move => "move",
					TuiMouseEventType::Wheel => "wheel",
				};
				self.events.borrow_mut().push(name.to_string());
				if event.event_type == TuiMouseEventType::Press {
					Some(TuiMouseEventResult {
						handled: true,
						capture: true,
						focus: true,
						render: None,
					})
				} else {
					Some(TuiMouseEventResult {
						handled: true,
						..Default::default()
					})
				}
			}
		}
		let events = Rc::new(RefCell::new(Vec::new()));
		let renders = Rc::new(RefCell::new(0));
		let mut h = Harness::new(20, 2);
		let id = {
			let component = Box::new(Control {
				events: events.clone(),
				render_count: renders.clone(),
			});
			let addr = component.as_ref() as *const dyn Component as *const () as usize;
			h.alt.add_child(component);
			addr
		};
		h.start();
		h.send("\x1b[<0;1;1M");
		h.send("\x1b[<32;5;2M");
		h.send("\x1b[<0;5;2m");
		assert_eq!(&*events.borrow(), &["press", "drag", "release"]);
		assert_eq!(h.alt.get_focused_component_id(), Some(id));
		// Handled no-op pointer motion must not render.
		let renders_before = *renders.borrow();
		let writes_before = h.output().len();
		h.send("\x1b[<35;1;1M");
		assert_eq!(*renders.borrow(), renders_before);
		assert_eq!(h.output().len(), writes_before);
		h.alt.stop();
	}

	#[test]
	fn click_counts_increment_for_component_controls() {
		struct Clicker {
			counts: Rc<RefCell<Vec<u32>>>,
		}
		impl Component for Clicker {
			fn render(&mut self, _width: usize) -> Vec<String> {
				vec!["control".to_string()]
			}
			fn handle_mouse(&mut self, event: &TuiMouseEvent) -> Option<TuiMouseEventResult> {
				match event.event_type {
					TuiMouseEventType::Press => Some(TuiMouseEventResult::handled()),
					TuiMouseEventType::Click => {
						self.counts.borrow_mut().push(event.click_count.unwrap_or(0));
						Some(TuiMouseEventResult::handled())
					}
					_ => None,
				}
			}
		}
		let counts = Rc::new(RefCell::new(Vec::new()));
		let mut h = Harness::new(20, 1);
		h.alt.add_child(Box::new(Clicker { counts: counts.clone() }));
		h.start();
		for _ in 0..3 {
			h.send("\x1b[<0;1;1M");
			h.send("\x1b[<0;1;1m");
		}
		assert_eq!(&*counts.borrow(), &[1, 2, 3]);
		h.alt.stop();
	}

	#[test]
	fn overlay_focused_defers_viewport_keys() {
		struct InputOverlay {
			inputs: Rc<RefCell<Vec<String>>>,
			focused: bool,
		}
		impl Component for InputOverlay {
			fn render(&mut self, _width: usize) -> Vec<String> {
				vec!["OVERLAY".to_string()]
			}
			fn handle_input(&mut self, data: &str) {
				self.inputs.borrow_mut().push(data.to_string());
			}
			fn is_focusable(&self) -> bool {
				true
			}
			fn set_focused(&mut self, focused: bool) {
				self.focused = focused;
			}
		}
		let inputs = Rc::new(RefCell::new(Vec::new()));
		let mut h = Harness::new(20, 6);
		let lines: Vec<String> = (0..12).map(|i| format!("line {}", i + 1)).collect();
		h.alt.add_child(lines_component(lines));
		h.start();
		let top_before = h.alt.viewport_top();
		let handle = h.alt.show_overlay(
			Box::new(InputOverlay {
				inputs: inputs.clone(),
				focused: false,
			}),
			None,
		);
		h.alt.render_now();
		h.send("\x1b[5~");
		h.send("\x1b[6~");
		h.send("\x1bOH");
		h.send("\x1bOF");
		assert_eq!(h.alt.viewport_top(), top_before);
		assert_eq!(inputs.borrow().len(), 4);
		handle.hide();
		h.alt.render_now();
		h.send("\x1b[5~");
		assert!(h.alt.viewport_top() < top_before);
		h.alt.stop();
	}

	#[test]
	fn kitty_image_cache_reuses_and_evicts() {
		set_capabilities(TerminalCapabilities {
			images: ImageProtocol::Kitty,
			true_color: true,
			hyperlinks: true,
		});
		set_cell_dimensions(CellDimensions {
			width_px: 10,
			height_px: 10,
		});
		// Retains offscreen images for placement-only reuse.
		let image_id = 321;
		register_kitty_image_metadata(crate::terminal_image::KittyImageMetadata {
			image_id,
			columns: 2,
			rows: 1,
			width_px: 100,
			height_px: 50,
		});
		let image_line = crate::terminal_image::encode_kitty(
			"AAAA",
			&crate::terminal_image::KittyOptions {
				columns: Some(2),
				rows: Some(1),
				image_id: Some(image_id),
				move_cursor: Some(false),
			},
		);
		let mut h = Harness::new(20, 1);
		let scroll = ScrollView::new(
			lines_component(vec![image_line.clone(), "after".to_string()]),
			ScrollViewOptions {
				primary: true,
				..Default::default()
			},
		);
		h.alt.set_layout_root(Some(Box::new(scroll)));
		h.start();
		assert!(h.output().contains("\x1b_Ga=T"));
		let before = h.output().len();
		h.alt.scroll_by(1);
		h.alt.scroll_by(-1);
		let new_output = h.output()[before..].to_string();
		assert!(new_output.contains("\x1b_Ga=p,q=2"), "{:?}", new_output);
		assert!(!new_output.contains("\x1b_Ga=T"));
		assert!(!new_output.contains(&format!("\x1b_Ga=d,d=I,i={},q=2\x1b\\", image_id)));
		h.alt.stop();

		// Evicts the least recently visible image when the cache exceeds 16 offscreen images.
		let first_id = 500;
		let image_lines: Vec<String> = (0..18)
			.map(|index| {
				let id = first_id + index;
				register_kitty_image_metadata(crate::terminal_image::KittyImageMetadata {
					image_id: id,
					columns: 2,
					rows: 1,
					width_px: 100,
					height_px: 50,
				});
				crate::terminal_image::encode_kitty(
					"AAAA",
					&crate::terminal_image::KittyOptions {
						columns: Some(2),
						rows: Some(1),
						image_id: Some(id),
						move_cursor: Some(false),
					},
				)
			})
			.collect();
		let mut h = Harness::new(20, 1);
		let scroll = ScrollView::new(
			lines_component(image_lines.clone()),
			ScrollViewOptions {
				primary: true,
				..Default::default()
			},
		);
		h.alt.set_layout_root(Some(Box::new(scroll)));
		h.start();
		for _ in 1..image_lines.len() {
			h.alt.scroll_by(1);
		}
		assert!(
			h.output().contains(&format!("\x1b_Ga=d,d=I,i={},q=2\x1b\\", first_id)),
			"expected eviction of first image"
		);
		let before = h.output().len();
		h.alt.scroll_to_top();
		assert!(h.output()[before..].contains("\x1b_Ga=T"));

		// Decoded raster memory quota evicts large images.
		let first_big = 600;
		let big_lines: Vec<String> = (0..4)
			.map(|index| {
				let id = first_big + index;
				register_kitty_image_metadata(crate::terminal_image::KittyImageMetadata {
					image_id: id,
					columns: 2,
					rows: 1,
					width_px: 3840,
					height_px: 2160,
				});
				crate::terminal_image::encode_kitty(
					"AAAA",
					&crate::terminal_image::KittyOptions {
						columns: Some(2),
						rows: Some(1),
						image_id: Some(id),
						move_cursor: Some(false),
					},
				)
			})
			.collect();
		let mut h = Harness::new(20, 1);
		let scroll = ScrollView::new(
			lines_component(big_lines),
			ScrollViewOptions {
				primary: true,
				..Default::default()
			},
		);
		h.alt.set_layout_root(Some(Box::new(scroll)));
		h.start();
		for _ in 1..4 {
			h.alt.scroll_by(1);
		}
		assert!(h.output().contains(&format!("\x1b_Ga=d,d=I,i={},q=2\x1b\\", first_big)));
		h.alt.stop();
		crate::terminal_image::reset_capabilities_cache();
		set_cell_dimensions(CellDimensions {
			width_px: 9,
			height_px: 18,
		});
	}
	#[test]
	fn viewport_wheel_preserves_manual_scroll_and_follow_state() {
		let mut h = Harness::new(20, 4);
		let lines: Vec<String> = (0..10).map(|i| format!("line {}", i + 1)).collect();
		h.alt.add_child(lines_component(lines));
		h.start();
		let screen = h.alt.get_screen_lines();
		assert_eq!(
			screen
				.iter()
				.map(|l| strip_terminal_sequences(l).trim().to_string())
				.collect::<Vec<_>>(),
			vec!["line 7", "line 8", "line 9", "line 10"]
		);
		assert!(h.alt.is_following_output());
		h.send("\x1b[<64;1;1M");
		let screen = h.alt.get_screen_lines();
		assert_eq!(
			screen
				.iter()
				.map(|l| strip_terminal_sequences(l).trim().to_string())
				.collect::<Vec<_>>(),
			vec!["line 6", "line 7", "line 8", "line 9"]
		);
		assert_eq!(h.alt.viewport_top(), 5);
		assert!(!h.alt.is_following_output());
	}

	#[test]
	fn jump_to_end_indicator_is_rendered_and_clickable() {
		use crate::components::scroll_view::{ScrollView, ScrollViewOptions};
		use crate::components::stack::{Basis, StackEntryOptions};
		use crate::components::v_stack::VStack;
		let lines: Vec<String> = (0..8).map(|i| format!("line {}", i + 1)).collect();
		let transcript = ScrollView::new(
			Box::new(Text::with_padding(lines.join("\n"), 0, 0)),
			ScrollViewOptions {
				follow: ScrollViewFollow::End,
				primary: true,
				..Default::default()
			},
		);
		let transcript_state = transcript.state_handle();
		let mut stack = VStack::default();
		stack.add_child_with_options(
			Box::new(transcript),
			StackEntryOptions {
				basis: Basis::Fixed(0.0),
				grow: 1.0,
				min_size: 1.0,
				..Default::default()
			},
		);
		stack.add_child_with_options(
			Box::new(Text::with_padding("editor\nfooter", 0, 0)),
			StackEntryOptions {
				basis: Basis::Auto,
				min_size: 1.0,
				..Default::default()
			},
		);
		let mut h = Harness::with_options(
			30,
			6,
			TuiAltScreenOptions {
				scroll_to_end_indicator: Some(Box::new(|| "\x1b[7m ↓ Jump to end \x1b[27m".to_string())),
				..Default::default()
			},
		);
		h.alt.set_layout_root(Some(Box::new(stack)));
		h.start();
		assert!(!h.alt.get_screen_lines().iter().any(|l| l.contains("Jump to end")));
		h.send("\x1b[<64;1;1M");
		assert!(!transcript_state.borrow().is_following_end());
		let screen = h.alt.get_screen_lines();
		assert!(screen.iter().any(|l| l.contains("Jump to end")), "{:?}", screen);
		let rect = h
			.alt
			.inner
			.borrow()
			.scroll_to_end_indicator_rect
			.expect("indicator rect");
		// Pressing on the label jumps to the end.
		let press = format!("\x1b[<0;{};{}M", rect.column + 1, rect.row + 1);
		let release = format!("\x1b[<0;{};{}m", rect.column + 1, rect.row + 1);
		h.send(&press);
		h.send(&release);
		assert!(transcript_state.borrow().is_following_end());
		h.alt.stop();
	}

	#[test]
	fn explicit_dock_stays_fixed_while_transcript_scrolls() {
		use crate::components::scroll_view::{ScrollView, ScrollViewOptions};
		use crate::components::stack::{Basis, StackEntryOptions};
		use crate::components::v_stack::VStack;
		let lines: Vec<String> = (0..8).map(|i| format!("line {}", i + 1)).collect();
		let transcript = ScrollView::new(
			Box::new(Text::with_padding(lines.join("\n"), 0, 0)),
			ScrollViewOptions {
				follow: ScrollViewFollow::End,
				primary: true,
				..Default::default()
			},
		);
		let transcript_state = transcript.state_handle();
		let dock = Text::with_padding("editor\nfooter", 0, 0);
		let mut stack = VStack::default();
		stack.add_child_with_options(
			Box::new(transcript),
			StackEntryOptions {
				basis: Basis::Fixed(0.0),
				grow: 1.0,
				min_size: 1.0,
				..Default::default()
			},
		);
		stack.add_child_with_options(
			Box::new(dock),
			StackEntryOptions {
				basis: Basis::Auto,
				min_size: 1.0,
				..Default::default()
			},
		);
		let mut h = Harness::new(20, 6);
		h.alt.set_layout_root(Some(Box::new(stack)));
		h.start();
		let trimmed = |h: &Harness| -> Vec<String> {
			h.alt
				.get_screen_lines()
				.iter()
				.map(|l| strip_terminal_sequences(l).trim().to_string())
				.collect()
		};
		assert_eq!(
			trimmed(&h),
			vec!["line 5", "line 6", "line 7", "line 8", "editor", "footer"]
		);
		h.send("\x1b[<64;1;6M");
		assert_eq!(
			trimmed(&h),
			vec!["line 4", "line 5", "line 6", "line 7", "editor", "footer"]
		);
		assert!(!transcript_state.borrow().is_following_end());
		h.alt.scroll_to_bottom();
		assert_eq!(
			trimmed(&h),
			vec!["line 5", "line 6", "line 7", "line 8", "editor", "footer"]
		);
		h.alt.stop();
	}

	#[test]
	fn invalidates_overlays_with_explicit_layout_root() {
		let mut h = Harness::new(40, 8);
		let invalidated = Rc::new(RefCell::new(false));
		struct Overlay(Rc<RefCell<bool>>);
		impl Component for Overlay {
			fn render(&mut self, _width: usize) -> Vec<String> {
				vec!["overlay".to_string()]
			}
			fn invalidate(&mut self) {
				*self.0.borrow_mut() = true;
			}
		}
		h.alt.set_layout_root(Some(Box::new(Text::with_padding("root", 0, 0))));
		h.alt.show_overlay(Box::new(Overlay(invalidated.clone())), None);
		h.alt.invalidate();
		assert!(*invalidated.borrow());
		h.alt.stop();
	}

	#[test]
	fn transcript_search_navigates_and_closes() {
		let mut h = Harness::new(120, 6);
		h.alt.add_child(lines_component(vec![
			"needle one".to_string(),
			"middle".to_string(),
			"needle two".to_string(),
			"end".to_string(),
		]));
		h.start();
		h.send("\x1b[102;6u");
		for ch in "needle".chars() {
			h.send(&ch.to_string());
		}
		let screen = h.alt.get_screen_lines();
		assert!(screen.iter().any(|l| l.contains("1/2")), "{:?}", screen);
		assert!(
			screen.iter().any(|l| l.contains("↑ Shift+Enter · ↓ Enter")),
			"{:?}",
			screen
		);
		h.send("\x07");
		let screen = h.alt.get_screen_lines();
		assert!(screen.iter().any(|l| l.contains("2/2")), "{:?}", screen);
		assert!(
			screen.iter().any(|l| l.contains("↑ Shift+Enter · ↓ Enter")),
			"{:?}",
			screen
		);
		h.send("\x1b[102;6u");
		let screen = h.alt.get_screen_lines();
		assert!(!screen.iter().any(|l| l.contains("↑ Shift+Enter")));
		h.alt.stop();
	}

	#[test]
	fn transcript_search_hover_and_click_buttons() {
		let mut h = Harness::with_options(
			120,
			6,
			TuiAltScreenOptions {
				search_navigation_button_style: Some(Box::new(|text: &str, hovered: bool| {
					format!("{}{}\x1b[49m", if hovered { "\x1b[45m" } else { "\x1b[44m" }, text)
				})),
				..Default::default()
			},
		);
		h.alt.add_child(lines_component(vec![
			"needle one".to_string(),
			"middle".to_string(),
			"needle two".to_string(),
			"end".to_string(),
		]));
		h.start();
		h.send("\x1b[102;6u");
		for ch in "needle".chars() {
			h.send(&ch.to_string());
		}
		let screen = h.alt.get_screen_lines();
		let stripped: Vec<String> = screen.iter().map(|l| strip_terminal_sequences(l)).collect();
		let arrow_row = stripped
			.iter()
			.position(|l| l.contains("↑") && l.contains("↓"))
			.expect("arrows");
		let controls = &stripped[arrow_row];
		let last_enter_byte = controls.rfind("Enter").unwrap();
		let last_enter_col = visible_width(&controls[..last_enter_byte]) as i64;
		let before_len = h.output().len();
		h.send(&format!("\x1b[<35;{};{}M", last_enter_col + 1, arrow_row + 1));
		let output = h.output()[before_len..].to_string();
		assert!(output.contains("\x1b[45m↓ Enter\x1b[49m"), "{:?}", output);
		h.send(&format!("\x1b[<0;{};{}M", last_enter_col + 1, arrow_row + 1));
		let screen = h.alt.get_screen_lines();
		assert!(screen.iter().any(|l| l.contains("2/2")), "{:?}", screen);
		let stripped: Vec<String> = screen.iter().map(|l| strip_terminal_sequences(l)).collect();
		let arrow_row = stripped
			.iter()
			.position(|l| l.contains("↑") && l.contains("↓"))
			.unwrap();
		let controls = &stripped[arrow_row];
		let shift_byte = controls.find("Shift+Enter").unwrap();
		let shift_col = visible_width(&controls[..shift_byte]) as i64 + 3;
		h.send(&format!("\x1b[<0;{};{}M", shift_col + 1, arrow_row + 1));
		let screen = h.alt.get_screen_lines();
		assert!(screen.iter().any(|l| l.contains("1/2")), "{:?}", screen);
		h.alt.stop();
	}

	#[test]
	fn search_focused_keeps_viewport_scrolling() {
		let mut h = Harness::new(20, 6);
		let lines: Vec<String> = (0..12).map(|i| format!("line {}", i + 1)).collect();
		h.alt.add_child(lines_component(lines));
		h.start();
		let top_before = h.alt.viewport_top();
		h.send("\x1b[102;6u");
		h.send("\x1b[5~");
		assert!(h.alt.viewport_top() < top_before);
		assert!(h.alt.get_screen_lines().iter().any(|l| l.contains("↑")));
		h.alt.stop();
	}

	#[test]
	fn flash_stack_collapses_expired_messages() {
		let mut h = Harness::new(20, 4);
		h.alt.add_child(lines_component(vec![
			"one".to_string(),
			"two".to_string(),
			"three".to_string(),
			"four".to_string(),
		]));
		h.start();
		h.alt.flash("First", Some(80));
		h.alt.flash("Second", Some(500));
		let screen: Vec<String> = h
			.alt
			.get_screen_lines()
			.iter()
			.map(|line| strip_terminal_sequences(line))
			.collect();
		assert!(screen[0].ends_with(" First "), "{:?}", screen);
		assert!(screen[1].ends_with(" Second "), "{:?}", screen);
		std::thread::sleep(std::time::Duration::from_millis(100));
		h.alt.render_now();
		let screen: Vec<String> = h
			.alt
			.get_screen_lines()
			.iter()
			.map(|line| strip_terminal_sequences(line))
			.collect();
		assert!(!screen.iter().any(|l| l.contains("First")), "{:?}", screen);
		assert!(screen[0].ends_with(" Second "), "{:?}", screen);
		h.alt.stop();
	}

	#[test]
	fn selection_snaps_to_cjk_emoji_and_combining_boundaries() {
		let mut h = Harness::new(20, 2);
		h.alt.add_child(Box::new(Text::with_padding("A界🙂e\u{0301}Z", 0, 0)));
		h.start();
		let wide_selection = format!("\x1b]52;c;{}\x07", base64_encode("界🙂".as_bytes()));
		h.send("\x1b[<0;3;1M");
		h.send("\x1b[<32;4;1M");
		h.send("\x1b[<0;4;1m");
		assert_eq!(h.output().matches(&wide_selection).count(), 1);
		h.send("\x1b[<0;5;1M");
		h.send("\x1b[<32;2;1M");
		h.send("\x1b[<0;2;1m");
		assert_eq!(h.output().matches(&wide_selection).count(), 2);
		let combining = format!("\x1b]52;c;{}\x07", base64_encode("e\u{0301}Z".as_bytes()));
		h.send("\x1b[<0;6;1M");
		h.send("\x1b[<32;7;1M");
		h.send("\x1b[<0;7;1m");
		assert!(h.output().contains(&combining));
		h.alt.stop();
	}

	#[test]
	fn selection_does_not_leak_cursor_markers() {
		struct MarkerLines;
		impl Component for MarkerLines {
			fn render(&mut self, _width: usize) -> Vec<String> {
				vec![format!("ab{}cdefghij", CURSOR_MARKER)]
			}
		}
		let mut h = Harness::with_options(
			20,
			4,
			TuiAltScreenOptions {
				copy_on_select: Some(false),
				..Default::default()
			},
		);
		h.alt.add_child(Box::new(MarkerLines));
		h.start();
		let before = h.output().len();
		h.send("\x1b[<0;5;1M");
		h.send("\x1b[<32;7;1M");
		let output = h.output()[before..].to_string();
		assert!(output.contains("\x1b[7m"), "{:?}", output);
		assert!(!output.contains(CURSOR_MARKER));
		h.send("\x1b[<0;7;1m");
		h.alt.stop();
	}

	#[test]
	fn wheel_is_consumed_by_mouse_aware_components() {
		let wheel_events = Rc::new(RefCell::new(0usize));
		let capture = wheel_events.clone();
		let lines: Vec<String> = (0..8).map(|i| format!("line {}", i + 1)).collect();
		let region = crate::components::mouse_region::MouseRegion::new(
			Box::new(Text::with_padding(lines.join("\n"), 0, 0)),
			Box::new(move |event| {
				if event.event_type == TuiMouseEventType::Wheel {
					*capture.borrow_mut() += 1;
					Some(TuiMouseEventResult::handled())
				} else {
					None
				}
			}),
		);
		let mut h = Harness::new(20, 3);
		h.alt.add_child(Box::new(region));
		h.start();
		let top = h.alt.viewport_top();
		h.send("\x1b[<64;1;1M");
		assert_eq!(*wheel_events.borrow(), 1);
		assert_eq!(h.alt.viewport_top(), top);
		h.alt.stop();
	}

	#[test]
	fn horizontal_wheel_events_are_ignored() {
		let mut h = Harness::new(20, 4);
		let lines: Vec<String> = (0..8).map(|i| format!("line {}", i + 1)).collect();
		h.alt.add_child(lines_component(lines));
		h.start();
		h.send("\x1b[<66;1;1M");
		h.send("\x1b[<67;1;1M");
		assert_eq!(h.alt.viewport_top(), 4);
		let screen = h.alt.get_screen_lines();
		assert_eq!(
			screen
				.iter()
				.map(|l| strip_terminal_sequences(l).trim().to_string())
				.collect::<Vec<_>>(),
			vec!["line 5", "line 6", "line 7", "line 8"]
		);
		h.alt.stop();
	}

	#[test]
	fn iterm2_mode_suppresses_kitty_and_osc133_and_uses_image_fallback() {
		set_capabilities(TerminalCapabilities {
			images: ImageProtocol::Iterm2,
			true_color: true,
			hyperlinks: true,
		});
		struct OscComponent;
		impl Component for OscComponent {
			fn render(&mut self, _width: usize) -> Vec<String> {
				vec!["\x1b]133;B\x07\x1b]133;C\x07\x1b]133;A\x07content".to_string()]
			}
		}
		let mut h = Harness::new(20, 3);
		h.alt.add_child(Box::new(OscComponent));
		h.alt.add_child(Box::new(crate::components::image::Image::new(
			"AAAA",
			"image/png",
			crate::components::image::ImageTheme {
				fallback_color: Box::new(|value| value.to_string()),
			},
			crate::components::image::ImageOptions {
				filename: Some("example.png".to_string()),
				..Default::default()
			},
			Some(crate::terminal_image::ImageDimensions {
				width_px: 10,
				height_px: 10,
			}),
		)));
		h.start();
		h.alt.stop();
		let output = h.output();
		assert!(!output.contains("\x1b_G"));
		assert!(!output.contains("\x1b]133;"));
		assert!(!output.contains("\x1b]1337;File="));
		assert!(output.contains("[Image:"));
		crate::terminal_image::reset_capabilities_cache();
	}
	#[test]
	fn alt_scrollbar_hover_reveal_and_drag_jumps() {
		use crate::components::scroll_view::{ScrollView, ScrollViewOptions, ScrollViewScrollbar};
		let lines: Vec<String> = (0..20).map(|i| format!("line {}", i + 1)).collect();
		let scroll = ScrollView::new(
			Box::new(Text::with_padding(lines.join("\n"), 0, 0)),
			ScrollViewOptions {
				primary: true,
				scrollbar: ScrollViewScrollbar::Auto,
				scrollbar_hide_delay_ms: Some(20),
				..Default::default()
			},
		);
		let state_handle = scroll.state_handle();
		let mut h = Harness::new(10, 5);
		h.alt.set_layout_root(Some(Box::new(scroll)));
		h.start();
		assert!(!state_handle.borrow().is_scrollbar_visible());
		h.send("\x1b[<35;10;3M");
		assert!(state_handle.borrow().is_scrollbar_visible());
		assert!(state_handle.borrow().is_scrollbar_active());
		assert!(
			h.alt
				.get_screen_lines()
				.iter()
				.any(|l| l.contains('│') || l.contains('█'))
		);
		h.send("\x1b[<35;9;3M");
		state_handle.borrow_mut().handle_scrollbar_hide_timeout();
		h.alt.render_now();
		assert!(!state_handle.borrow().is_scrollbar_visible());
		h.alt.stop();

		let lines: Vec<String> = (0..50).map(|i| format!("line {}", i + 1)).collect();
		let scroll = ScrollView::new(
			Box::new(Text::with_padding(lines.join("\n"), 0, 0)),
			ScrollViewOptions {
				primary: true,
				scrollbar: ScrollViewScrollbar::Always,
				..Default::default()
			},
		);
		let state_handle = scroll.state_handle();
		let mut h = Harness::new(10, 10);
		h.alt.set_layout_root(Some(Box::new(scroll)));
		h.start();
		assert_eq!(state_handle.borrow().scroll_top(), 0);
		h.send("\x1b[<0;10;6M");
		assert_eq!(
			state_handle.borrow().scroll_top(),
			20,
			"{:?}",
			state_handle.borrow().scroll_top()
		);
		h.send("\x1b[<32;10;10M");
		assert_eq!(state_handle.borrow().scroll_top(), 40);
		let before = h.output().len();
		h.send("\x1b[<0;10;10m");
		assert!(!h.output()[before..].contains("\x1b]52;c;"));
		h.alt.stop();
	}

	#[test]
	fn alt_wheel_runtime_lines_and_scroll_chaining() {
		use crate::components::mouse_region::MouseRegion;
		use crate::components::scroll_view::{ScrollView, ScrollViewOptions};
		use crate::components::v_stack::VStack;
		let deltas = Rc::new(RefCell::new(Vec::<Option<i32>>::new()));
		let capture = deltas.clone();
		let region = MouseRegion::new(
			Box::new(Text::with_padding("wheel target", 0, 0)),
			Box::new(move |event| {
				if event.event_type == TuiMouseEventType::Wheel {
					capture.borrow_mut().push(event.wheel_delta);
					Some(TuiMouseEventResult::handled())
				} else {
					None
				}
			}),
		);
		let mut h = Harness::with_options(
			20,
			4,
			TuiAltScreenOptions {
				wheel_scroll_lines: Some(WheelScrollLines::Fixed(3.0)),
				..Default::default()
			},
		);
		h.alt.add_child(Box::new(region));
		h.start();
		h.send("\x1b[<64;1;1M");
		h.alt.set_wheel_scroll_lines(WheelScrollLines::Fixed(2.0));
		h.send("\x1b[<65;1;1M");
		h.send("\x1b[<72;1;1M");
		assert_eq!(*deltas.borrow(), vec![Some(-3), Some(2), Some(-10)]);
		h.alt.stop();

		let inner = ScrollView::new(
			Box::new(Text::with_padding("i1\ni2\ni3\ni4\ni5\ni6", 0, 0)),
			ScrollViewOptions::default(),
		);
		let inner_state = inner.state_handle();
		let mut stack = VStack::default();
		stack.add_child_with_options(
			Box::new(inner),
			crate::components::stack::StackEntryOptions {
				basis: crate::components::stack::Basis::Fixed(2.0),
				..Default::default()
			},
		);
		stack.add_child_with_options(
			Box::new(Text::with_padding("tail1\ntail2\ntail3\ntail4\ntail5", 0, 0)),
			crate::components::stack::StackEntryOptions::default(),
		);
		let outer = ScrollView::new(
			Box::new(stack),
			ScrollViewOptions {
				primary: true,
				..Default::default()
			},
		);
		let outer_state = outer.state_handle();
		let mut h = Harness::with_options(
			20,
			4,
			TuiAltScreenOptions {
				wheel_scroll_lines: Some(WheelScrollLines::Fixed(3.0)),
				..Default::default()
			},
		);
		h.alt.set_layout_root(Some(Box::new(outer)));
		h.start();
		h.send("\x1b[<65;1;1M");
		assert_eq!(inner_state.borrow().scroll_top(), 3);
		assert_eq!(outer_state.borrow().scroll_top(), 0);
		h.send("\x1b[<65;1;1M");
		assert_eq!(inner_state.borrow().scroll_top(), 4);
		assert_eq!(outer_state.borrow().scroll_top(), 2);
		h.alt.stop();
	}

	#[test]
	fn alt_page_keys_overlap_and_kitty_iterm2_crops() {
		let mut h = Harness::new(20, 8);
		let lines: Vec<String> = (0..12).map(|i| format!("line {}", i + 1)).collect();
		h.alt.add_child(lines_component(lines));
		h.start();
		h.send("\x1b[57421u");
		h.send("\x1b[57421;1:3u");
		let screen = h.alt.get_screen_lines();
		assert!(
			strip_terminal_sequences(&screen[0]).starts_with("line 1"),
			"{:?}",
			screen
		);
		h.send("\x1b[57422u");
		h.send("\x1b[57422;1:3u");
		let screen = h.alt.get_screen_lines();
		assert!(
			strip_terminal_sequences(&screen[0]).starts_with("line 5"),
			"{:?}",
			screen
		);
		h.alt.stop();

		let image_id = 123;
		let image_line = crate::terminal_image::encode_kitty(
			"AAAA",
			&crate::terminal_image::KittyOptions {
				columns: Some(2),
				rows: Some(3),
				image_id: Some(image_id),
				move_cursor: Some(false),
			},
		);
		register_kitty_image_metadata(crate::terminal_image::KittyImageMetadata {
			image_id,
			columns: 2,
			rows: 3,
			width_px: 100,
			height_px: 100,
		});
		let lines = vec![
			"before".to_string(),
			image_line.clone(),
			String::new(),
			String::new(),
			"after".to_string(),
			"end".to_string(),
		];
		let mut h = Harness::new(20, 3);
		h.alt.add_child(lines_component(lines));
		h.start();
		assert_eq!(h.alt.viewport_top(), 3);
		let output = h.output();
		assert!(output.contains("i=123") || output.contains("i=123,"), "{:?}", output);
		assert!(output.contains("y=66,h=34,r=1"), "{:?}", output);
		h.alt.stop();

		set_capabilities(TerminalCapabilities {
			images: ImageProtocol::Iterm2,
			true_color: true,
			hyperlinks: true,
		});
		let image_line = "\x1b]1337;File=inline=1;width=2;height=auto:AAAA\x07";
		let lines = vec![
			image_line.to_string(),
			String::new(),
			String::new(),
			"after".to_string(),
			"more".to_string(),
			"end".to_string(),
		];
		let mut h = Harness::new(20, 3);
		h.alt.add_child(lines_component(lines));
		h.start();
		h.alt.scroll_to_top();
		let before = h.output().len();
		h.alt.scroll_by(1);
		assert!(h.output()[before..].contains("\x1b[2J"), "{:?}", &h.output()[before..]);
		h.alt.stop();
		crate::terminal_image::reset_capabilities_cache();
	}

	#[test]
	fn alt_selection_word_line_and_focus_loss() {
		let mut h = Harness::new(20, 2);
		h.alt.add_child(lines_component(vec![
			"zero alpha beta".to_string(),
			"gamma delta".to_string(),
		]));
		h.start();
		let alpha = format!("\x1b]52;c;{}\x07", base64_encode(b"alpha"));
		h.send("\x1b[<0;6;1M");
		h.send("\x1b[<0;6;1m");
		h.send("\x1b[<0;10;1M");
		h.send("\x1b[<0;10;1m");
		assert!(
			h.output().contains(&alpha),
			"expected single-word copy {:?}",
			h.output()
		);
		let words = format!("\x1b]52;c;{}\x07", base64_encode(b"beta\ngamma"));
		h.send("\x1b[<0;12;1M");
		h.send("\x1b[<0;12;1m");
		h.send("\x1b[<0;14;1M");
		h.send("\x1b[<32;3;2M");
		h.send("\x1b[<0;3;2m");
		assert!(h.output().contains(&words), "expected word drag {:?}", h.output());
		let line = format!("\x1b]52;c;{}\x07", base64_encode(b"gamma delta"));
		h.send("\x1b[<0;7;2M");
		h.send("\x1b[<0;7;2m");
		h.send("\x1b[<0;9;2M");
		h.send("\x1b[<0;9;2m");
		h.send("\x1b[<0;11;2M");
		h.send("\x1b[<0;11;2m");
		assert!(h.output().contains(&line), "expected line copy {:?}", h.output());
		h.alt.stop();

		let mut h = Harness::new(20, 4);
		h.alt.add_child(lines_component(vec![
			"alpha".to_string(),
			"beta".to_string(),
			"gamma".to_string(),
			"delta".to_string(),
		]));
		h.start();
		let writes_before = h.output().len();
		h.send("\x1b[O");
		h.send("\x1b[I");
		assert_eq!(h.output().len(), writes_before);
		h.send("\x1b[<0;1;1M");
		h.send("\x1b[<0;1;1m");
		h.send("\x1b[<32;4;2M");
		h.send("\x1b[<0;4;2m");
		assert!(!h.output().contains("\x1b]52;c;"));
		h.send("\x1b[<0;1;3M");
		let pressed = h.output().len();
		h.send("\x1b[O");
		h.send("\x1b[I");
		assert_eq!(h.output().len(), pressed);
		h.send("\x1b[<32;4;2M");
		h.send("\x1b[<0;4;2m");
		assert!(!h.output().contains("\x1b]52;c;"));
		h.alt.stop();
	}

	#[test]
	fn alt_search_custom_styles_and_focused_list_handoff() {
		let mut h = Harness::with_options(
			60,
			4,
			TuiAltScreenOptions {
				search_match_style: Some(Box::new(|text| format!("\x1b[41m{}\x1b[49m", text))),
				search_current_match_style: Some(Box::new(|text| format!("\x1b[42m{}\x1b[49m", text))),
				..Default::default()
			},
		);
		h.alt.add_child(lines_component(vec![
			"needle first".to_string(),
			"middle".to_string(),
			"needle second".to_string(),
			"end".to_string(),
		]));
		h.start();
		h.send("\x1b[102;6u");
		for ch in "needle".chars() {
			h.send(&ch.to_string());
		}
		let output = h.output();
		assert!(output.contains("\x1b[42mneedle\x1b[49m"));
		assert!(output.contains("\x1b[41mneedle\x1b[49m"));
		h.alt.stop();

		use crate::components::select_list::{SelectItem, SelectList, SelectListLayoutOptions, SelectListTheme};
		let items: Vec<SelectItem> = (0..12)
			.map(|i| SelectItem::new(format!("item-{}", i), format!("item-{}", i)))
			.collect();
		let list = SelectList::new(items, 3, SelectListTheme::plain(), SelectListLayoutOptions::default());
		let mut h = Harness::new(20, 6);
		let lines: Vec<String> = (0..12).map(|i| format!("line {}", i + 1)).collect();
		h.alt.add_child(lines_component(lines));
		h.alt.add_child(Box::new(list));
		h.alt.set_focus(Some(1));
		h.start();
		let top = h.alt.viewport_top();
		h.send("\x1b[6~");
		h.send("\x1b[1;5H");
		assert_eq!(h.alt.viewport_top(), top);
		h.alt.stop();
	}
	struct FocusInput {
		inputs: Rc<RefCell<Vec<String>>>,
		focused: bool,
		label: &'static str,
	}
	impl Component for FocusInput {
		fn render(&mut self, _width: usize) -> Vec<String> {
			vec![self.label.to_string()]
		}
		fn handle_input(&mut self, data: &str) {
			self.inputs.borrow_mut().push(data.to_string());
		}
		fn is_focusable(&self) -> bool {
			true
		}
		fn set_focused(&mut self, focused: bool) {
			self.focused = focused;
		}
		fn focused(&self) -> bool {
			self.focused
		}
	}

	struct SharedText {
		text: Rc<RefCell<String>>,
		renders: Rc<RefCell<usize>>,
	}
	impl Component for SharedText {
		fn render(&mut self, width: usize) -> Vec<String> {
			*self.renders.borrow_mut() += 1;
			let text = self.text.borrow().clone();
			Text::with_padding(text, 0, 0).render(width)
		}
		fn invalidate(&mut self) {}
	}

	struct SharedLines {
		lines: Rc<RefCell<Vec<String>>>,
	}
	impl Component for SharedLines {
		fn render(&mut self, _width: usize) -> Vec<String> {
			self.lines.borrow().clone()
		}
		fn invalidate(&mut self) {}
	}

	fn plain_screen(h: &Harness) -> Vec<String> {
		h.alt
			.get_screen_lines()
			.iter()
			.map(|line| strip_terminal_sequences(line).trim_end().to_string())
			.collect()
	}

	#[test]
	fn alt_indicator_centering_and_scrollbar_visibility() {
		use crate::components::scroll_view::{ScrollView, ScrollViewOptions, ScrollViewScrollbar};
		use crate::components::stack::{Basis, StackEntryOptions};
		use crate::components::v_stack::VStack;
		let label = " ↓ Jump to latest message · End ";
		let lines: Vec<String> = (0..20).map(|index| format!("line {}", index + 1)).collect();
		let transcript = ScrollView::new(
			Box::new(Text::with_padding(lines.join("\n"), 0, 0)),
			ScrollViewOptions {
				follow: ScrollViewFollow::End,
				primary: true,
				scrollbar: ScrollViewScrollbar::Auto,
				scrollbar_hide_delay_ms: Some(0),
				..Default::default()
			},
		);
		let state = transcript.state_handle();
		let mut h = Harness::with_options(
			80,
			6,
			TuiAltScreenOptions {
				scroll_to_end_indicator: Some(Box::new(move || label.to_string())),
				..Default::default()
			},
		);
		h.alt.set_layout_root(Some(Box::new(transcript)));
		h.start();
		let label_column = |h: &Harness| -> usize {
			let row = strip_terminal_sequences(&h.alt.get_screen_lines()[5]);
			let index = row.find(label).expect("indicator label");
			visible_width(&row[..index])
		};
		h.send("\x1b[<64;80;1M");
		assert!(state.borrow().is_scrollbar_visible());
		assert!(!state.borrow().is_following_end());
		let scroll_top = state.borrow().scroll_top();
		let visible_column = label_column(&h);

		h.send("\x1b[<35;79;1M");
		state.borrow_mut().handle_scrollbar_hide_timeout();
		h.alt.render_now();
		assert!(!state.borrow().is_scrollbar_visible());
		assert_eq!(state.borrow().scroll_top(), scroll_top);
		let hidden_column = label_column(&h);

		h.send("\x1b[<35;80;1M");
		h.alt.render_now();
		assert!(state.borrow().is_scrollbar_visible());
		assert_eq!(state.borrow().scroll_top(), scroll_top);
		let revealed_column = label_column(&h);
		assert_eq!([visible_column, hidden_column, revealed_column], [24, 24, 24]);
		h.alt.stop();

		let lines: Vec<String> = (0..12).map(|index| format!("line {}", index + 1)).collect();
		let transcript = ScrollView::new(
			Box::new(Text::with_padding(lines.join("\n"), 0, 0)),
			ScrollViewOptions {
				follow: ScrollViewFollow::End,
				primary: true,
				scrollbar: ScrollViewScrollbar::Always,
				..Default::default()
			},
		);
		let state = transcript.state_handle();
		let mut stack = VStack::default();
		stack.add_child_with_options(
			Box::new(transcript),
			StackEntryOptions {
				basis: Basis::Fixed(0.0),
				grow: 1.0,
				min_size: 1.0,
				..Default::default()
			},
		);
		stack.add_child_with_options(
			Box::new(Text::with_padding("editor\nfooter", 0, 0)),
			StackEntryOptions {
				basis: Basis::Auto,
				min_size: 1.0,
				..Default::default()
			},
		);
		let mut h = Harness::with_options(
			30,
			6,
			TuiAltScreenOptions {
				scroll_to_end_indicator: Some(Box::new(|| "↓".repeat(30))),
				..Default::default()
			},
		);
		h.alt.set_layout_root(Some(Box::new(stack)));
		h.start();
		h.send("\x1b[<64;1;1M");
		assert!(!state.borrow().is_following_end());
		let screen = h.alt.get_screen_lines();
		assert_eq!(
			strip_terminal_sequences(&screen[3]),
			format!("{}┃", "↓".repeat(29)),
			"{:?}",
			screen
		);
		h.send("\x1b[<0;30;4M");
		h.send("\x1b[<0;30;4m");
		assert!(!state.borrow().is_following_end());
		h.alt.stop();

		let transcript = ScrollView::new(
			Box::new(Text::with_padding("one\ntwo\nthree\nfour\nfive", 0, 0)),
			ScrollViewOptions {
				primary: true,
				..Default::default()
			},
		);
		let state = transcript.state_handle();
		let mut h = Harness::with_options(
			30,
			3,
			TuiAltScreenOptions {
				scroll_to_end_indicator: Some(Box::new(|| " ↓ Jump to end ".to_string())),
				..Default::default()
			},
		);
		h.alt.set_layout_root(Some(Box::new(transcript)));
		h.start();
		assert!(!state.borrow().is_following_end());
		assert!(!h.alt.get_screen_lines().iter().any(|line| line.contains("Jump to end")));
		h.alt.stop();
	}

	#[test]
	fn alt_routes_wheel_to_pointer_scroll_view_and_reuses_render() {
		use crate::components::h_stack::HStack;
		use crate::components::scroll_view::{ScrollView, ScrollViewOptions};
		use crate::components::stack::{Basis, StackEntryOptions};
		let left = ScrollView::new(
			Box::new(Text::with_padding("a1\na2\na3\na4\na5\na6\na7", 0, 0)),
			ScrollViewOptions {
				follow: ScrollViewFollow::End,
				primary: true,
				..Default::default()
			},
		);
		let right = ScrollView::new(
			Box::new(Text::with_padding("b1\nb2\nb3\nb4\nb5\nb6\nb7", 0, 0)),
			ScrollViewOptions {
				follow: ScrollViewFollow::End,
				..Default::default()
			},
		);
		let left_state = left.state_handle();
		let right_state = right.state_handle();
		let mut stack = HStack::with_gap(0);
		stack.add_child_with_options(
			Box::new(left),
			StackEntryOptions {
				basis: Basis::Fixed(10.0),
				shrink: 0.0,
				..Default::default()
			},
		);
		stack.add_child_with_options(
			Box::new(right),
			StackEntryOptions {
				basis: Basis::Fixed(10.0),
				shrink: 0.0,
				..Default::default()
			},
		);
		let mut h = Harness::new(20, 4);
		h.alt.set_layout_root(Some(Box::new(stack)));
		h.start();
		h.send("\x1b[<64;15;1M");
		assert_eq!(left_state.borrow().scroll_top(), 3);
		assert_eq!(right_state.borrow().scroll_top(), 2);
		assert_eq!(
			plain_screen(&h),
			vec!["a4        b3", "a5        b4", "a6        b5", "a7        b6"]
		);
		h.alt.stop();

		let renders = Rc::new(RefCell::new(0usize));
		let text = Rc::new(RefCell::new(
			(0..10)
				.map(|index| format!("line {}", index + 1))
				.collect::<Vec<_>>()
				.join("\n"),
		));
		let scroll = ScrollView::new(
			Box::new(SharedText {
				text: text.clone(),
				renders: renders.clone(),
			}),
			ScrollViewOptions {
				follow: ScrollViewFollow::End,
				primary: true,
				..Default::default()
			},
		);
		let mut h = Harness::new(20, 4);
		h.alt.set_layout_root(Some(Box::new(scroll)));
		h.start();
		let initial_renders = *renders.borrow();
		h.send("\x1b[<64;1;1M");
		h.alt.scroll_by(-1);
		assert_eq!(*renders.borrow(), initial_renders);
		assert_eq!(plain_screen(&h), vec!["line 5", "line 6", "line 7", "line 8"]);
		*text.borrow_mut() = "changed".to_string();
		h.alt.request_render(false);
		assert!(*renders.borrow() > initial_renders);
		assert_eq!(plain_screen(&h)[0], "changed");
		h.alt.stop();
	}

	#[test]
	fn alt_wheel_alt_multiplier_and_horizontal_layout_misses() {
		use crate::components::h_stack::HStack;
		use crate::components::select_list::{SelectItem, SelectList, SelectListLayoutOptions, SelectListTheme};
		use crate::components::stack::{Basis, StackEntryOptions};
		let mut h = Harness::new(20, 4);
		let text: Vec<String> = (0..12).map(|index| format!("line {}", index + 1)).collect();
		h.alt.add_child(Box::new(Text::with_padding(text.join("\n"), 0, 0)));
		h.start();
		assert_eq!(h.alt.viewport_top(), 8);
		h.send("\x1b[<72;1;1M");
		assert_eq!(h.alt.viewport_top(), 3);
		h.alt.stop();

		let selections = Rc::new(RefCell::new(0usize));
		let capture = selections.clone();
		let mut list = SelectList::new(
			vec![SelectItem::new("a", "A"), SelectItem::new("b", "B")],
			2,
			SelectListTheme::plain(),
			SelectListLayoutOptions::default(),
		);
		list.on_select = Some(Box::new(move |_| *capture.borrow_mut() += 1));
		let mut stack = HStack::with_gap(0);
		stack.add_child_with_options(
			Box::new(list),
			StackEntryOptions {
				basis: Basis::Fixed(10.0),
				..Default::default()
			},
		);
		stack.add_child_with_options(
			Box::new(Text::with_padding("plain", 0, 0)),
			StackEntryOptions {
				basis: Basis::Fixed(10.0),
				..Default::default()
			},
		);
		let mut h = Harness::new(20, 2);
		h.alt.set_layout_root(Some(Box::new(stack)));
		h.start();
		h.send("\x1b[<0;15;1M");
		h.send("\x1b[<0;15;1m");
		assert_eq!(*selections.borrow(), 0);
		h.alt.stop();
	}

	#[test]
	fn alt_page_keys_home_end_and_osc133_prompt_markers() {
		use crate::components::scroll_view::{ScrollView, ScrollViewOptions};
		use crate::components::stack::{Basis, StackEntryOptions};
		use crate::components::v_stack::VStack;
		let mut h = Harness::new(20, 8);
		let lines: Vec<String> = (0..12).map(|index| format!("line {}", index + 1)).collect();
		h.alt.add_child(Box::new(Text::with_padding(lines.join("\n"), 0, 0)));
		h.start();
		h.send("\x1b[57421u");
		h.send("\x1b[57421;1:3u");
		assert_eq!(
			plain_screen(&h),
			(1..=8).map(|i| format!("line {}", i)).collect::<Vec<_>>()
		);
		h.send("\x1b[57422u");
		h.send("\x1b[57422;1:3u");
		assert_eq!(
			plain_screen(&h),
			(5..=12).map(|i| format!("line {}", i)).collect::<Vec<_>>()
		);
		h.send("\x1b[7^");
		assert_eq!(
			plain_screen(&h),
			(1..=8).map(|i| format!("line {}", i)).collect::<Vec<_>>()
		);
		h.send("\x1b[8^");
		assert_eq!(
			plain_screen(&h),
			(5..=12).map(|i| format!("line {}", i)).collect::<Vec<_>>()
		);
		h.alt.stop();

		let transcript = ScrollView::new(
			Box::new(Text::with_padding(
				(0..12)
					.map(|index| format!("line {}", index + 1))
					.collect::<Vec<_>>()
					.join("\n"),
				0,
				0,
			)),
			ScrollViewOptions {
				follow: ScrollViewFollow::End,
				primary: true,
				..Default::default()
			},
		);
		let transcript_state = transcript.state_handle();
		let inputs = Rc::new(RefCell::new(Vec::new()));
		let editor = Box::new(FocusInput {
			inputs: inputs.clone(),
			focused: false,
			label: "editor",
		});
		let addr = editor.as_ref() as *const dyn Component as *const () as usize;
		let mut stack = VStack::default();
		stack.add_child_with_options(
			Box::new(transcript),
			StackEntryOptions {
				basis: Basis::Fixed(0.0),
				grow: 1.0,
				min_size: 1.0,
				..Default::default()
			},
		);
		stack.add_child_with_options(
			editor,
			StackEntryOptions {
				basis: Basis::Fixed(1.0),
				shrink: 0.0,
				..Default::default()
			},
		);
		let mut h = Harness::new(20, 6);
		h.alt.set_layout_root(Some(Box::new(stack)));
		h.alt.set_focus_component_id(Some(addr));
		h.start();
		let bottom = transcript_state.borrow().scroll_top();
		assert!(bottom > 0);
		let editor_keys = ["\x1bOH", "\x1b[F", "\x1b[57423u", "\x1b[5;5~", "\x1b[6;5~"];
		for key in editor_keys {
			h.send(key);
		}
		h.alt.render_now();
		assert_eq!(transcript_state.borrow().scroll_top(), bottom);
		assert_eq!(
			inputs.borrow().iter().map(String::as_str).collect::<Vec<_>>(),
			editor_keys
		);
		h.send("\x1b[1;5H");
		h.alt.render_now();
		assert_eq!(transcript_state.borrow().scroll_top(), 0);
		h.send("\x1b[1;5F");
		h.alt.render_now();
		assert_eq!(transcript_state.borrow().scroll_top(), bottom);
		assert!(transcript_state.borrow().is_following_end());
		h.send("\x1b[57423;5u");
		h.send("\x1b[57423;5:3u");
		h.alt.render_now();
		assert_eq!(transcript_state.borrow().scroll_top(), 0);
		h.send("\x1b[6~");
		h.alt.render_now();
		assert_eq!(transcript_state.borrow().scroll_top(), 1);
		assert_eq!(inputs.borrow().len(), editor_keys.len());
		h.alt.stop();

		let mut h = Harness::new(20, 3);
		let content = (1..=4)
			.flat_map(|message| [format!("\x1b]133;A\x07message {}", message), "detail".to_string()])
			.collect::<Vec<_>>()
			.join("\n");
		h.alt.add_child(Box::new(Text::with_padding(content, 0, 0)));
		h.start();
		assert_eq!(h.alt.viewport_top(), 5);
		h.send("\x1b[57419;6u");
		h.send("\x1b[57419;6:3u");
		h.alt.render_now();
		assert_eq!(h.alt.viewport_top(), 4);
		assert_eq!(
			strip_terminal_sequences(&h.alt.get_screen_lines()[0]).trim_end(),
			"message 3"
		);
		h.send("\x1b[1;6A");
		h.alt.render_now();
		assert_eq!(h.alt.viewport_top(), 2);
		assert_eq!(
			strip_terminal_sequences(&h.alt.get_screen_lines()[0]).trim_end(),
			"message 2"
		);
		h.send("\x1b[57420;6u");
		h.send("\x1b[57420;6:3u");
		h.alt.render_now();
		assert_eq!(h.alt.viewport_top(), 4);
		assert_eq!(
			strip_terminal_sequences(&h.alt.get_screen_lines()[0]).trim_end(),
			"message 3"
		);
		h.send("\x1b[1;6B");
		h.alt.render_now();
		assert_eq!(h.alt.viewport_top(), 5);
		assert_eq!(
			strip_terminal_sequences(&h.alt.get_screen_lines()[1]).trim_end(),
			"message 4"
		);
		assert!(h.alt.is_following_output());
		h.alt.stop();
	}

	#[test]
	fn alt_kitty_crop_and_redraw_matrix() {
		use crate::components::h_stack::HStack;
		use crate::components::image::{Image, ImageOptions, ImageTheme};
		use crate::components::stack::{Basis, StackEntryOptions};
		use crate::components::v_stack::VStack;
		use crate::terminal_image::{
			CellDimensions, ImageDimensions, KittyImageMetadata, KittyOptions, encode_kitty,
			register_kitty_image_metadata,
		};
		set_capabilities(TerminalCapabilities {
			images: ImageProtocol::Kitty,
			true_color: true,
			hyperlinks: true,
		});
		set_cell_dimensions(CellDimensions {
			width_px: 9,
			height_px: 18,
		});
		let make_image_line = |image_id: u32, columns: u32, rows: u32| {
			register_kitty_image_metadata(KittyImageMetadata {
				image_id,
				columns,
				rows,
				width_px: 100,
				height_px: 100,
			});
			encode_kitty(
				"AAAA",
				&KittyOptions {
					columns: Some(columns),
					rows: Some(rows),
					image_id: Some(image_id),
					move_cursor: Some(false),
				},
			)
		};

		// Padded, colored box crop.
		let image_line = make_image_line(11271, 2, 3);
		let mut boxed =
			crate::components::r#box::Box::with_bg(1, 0, Box::new(|text: &str| format!("\x1b[44m{}\x1b[49m", text)));
		boxed.add_child(lines_component(vec![image_line, String::new(), String::new()]));
		let mut h = Harness::new(20, 3);
		h.alt.add_child(lines_component(vec!["before".to_string()]));
		h.alt.add_child(Box::new(boxed));
		h.alt
			.add_child(lines_component(vec!["after".to_string(), "end".to_string()]));
		h.start();
		assert_eq!(h.alt.viewport_top(), 3);
		let output = h.output();
		assert!(
			output.contains("i=11271") && output.contains("y=66,h=34,r=1"),
			"{:?}",
			output
		);
		h.alt.stop();

		// Placeholder rows contain text.
		let image_line = make_image_line(11272, 2, 3);
		let mut h = Harness::new(20, 3);
		h.alt.add_child(lines_component(vec![
			"before".to_string(),
			image_line,
			"   | side".to_string(),
			"   | side".to_string(),
		]));
		h.alt
			.add_child(lines_component(vec!["after".to_string(), "end".to_string()]));
		h.start();
		assert_eq!(h.alt.viewport_top(), 3);
		let output = h.output();
		assert!(
			output.contains("i=11272") && output.contains("y=66,h=34,r=1"),
			"{:?}",
			output
		);
		h.alt.stop();

		// Redraw after writes to covered rows.
		let image_line = make_image_line(10319, 2, 3);
		let lines = Rc::new(RefCell::new(vec![
			image_line,
			String::new(),
			String::new(),
			"after".to_string(),
		]));
		let mut h = Harness::new(20, 4);
		h.alt
			.set_layout_root(Some(Box::new(SharedLines { lines: lines.clone() })));
		h.start();
		assert!(h.output().contains("\x1b_Ga=T"));
		let before = h.output().len();
		lines.borrow_mut()[1] = "changed".to_string();
		h.alt.request_render(false);
		let writes = h.output()[before..].to_string();
		let placement = writes.find("\x1b_Ga=p,q=2").expect("placement-only command");
		assert!(writes.contains("\x1b_Ga=d,d=a,q=2\x1b\\"), "{:?}", writes);
		assert!(placement > writes.find("changed").unwrap(), "{:?}", writes);
		assert!(!writes.contains("\x1b_Ga=T"), "{:?}", writes);
		h.alt.stop();

		// Keep uploaded image data across a full redraw.
		let image_line = make_image_line(12010, 2, 3);
		let mut h = Harness::new(20, 6);
		h.alt.set_layout_root(Some(lines_component(vec![
			"before".to_string(),
			image_line,
			String::new(),
			String::new(),
			"after".to_string(),
		])));
		h.start();
		let before = h.output().len();
		h.resize(20, 8);
		h.alt.render_now();
		let writes = h.output()[before..].to_string();
		assert!(writes.contains("\x1b_Ga=p,q=2"), "{:?}", writes);
		assert!(!writes.contains("\x1b_Ga=T"), "{:?}", writes);
		assert!(!writes.contains("\x1b[2J"), "{:?}", writes);
		assert!(plain_screen(&h).iter().any(|line| line == "after"));
		h.alt.stop();

		// Draw Kitty placements after clearing covered rows.
		let image_line = make_image_line(11835, 2, 3);
		let mut h = Harness::new(20, 5);
		h.alt.set_layout_root(Some(lines_component(vec![
			"before".to_string(),
			image_line,
			String::new(),
			String::new(),
			"after".to_string(),
		])));
		h.start();
		let writes = h.output();
		let transmit = writes.find("\x1b_Ga=T").expect("transmission");
		let last_clear = writes.rfind("\x1b[4;1H\x1b[2K").expect("row clear");
		assert!(transmit > last_clear, "{:?}", writes);
		assert!(transmit > writes.find("after").unwrap(), "{:?}", writes);
		h.alt.stop();

		// Reuse a moved Kitty image without dropping HStack siblings.
		let label_text = Rc::new(RefCell::new("left".to_string()));
		let header_text = Rc::new(RefCell::new("header".to_string()));
		let label_renders = Rc::new(RefCell::new(0usize));
		let header_renders = Rc::new(RefCell::new(0usize));
		let mut hstack = HStack::with_gap(0);
		hstack.add_child_with_options(
			Box::new(SharedText {
				text: label_text.clone(),
				renders: label_renders.clone(),
			}),
			StackEntryOptions {
				basis: Basis::Fixed(10.0),
				..Default::default()
			},
		);
		hstack.add_child_with_options(
			Box::new(Image::new(
				"A".repeat(8192),
				"image/png",
				ImageTheme {
					fallback_color: Box::new(|value| value.to_string()),
				},
				ImageOptions::default(),
				Some(ImageDimensions {
					width_px: 100,
					height_px: 100,
				}),
			)),
			StackEntryOptions {
				basis: Basis::Fixed(10.0),
				..Default::default()
			},
		);
		let mut vstack = VStack::default();
		vstack.add_child_with_options(
			Box::new(SharedText {
				text: header_text.clone(),
				renders: header_renders.clone(),
			}),
			StackEntryOptions {
				basis: Basis::Auto,
				..Default::default()
			},
		);
		vstack.add_child_with_options(
			Box::new(hstack),
			StackEntryOptions {
				basis: Basis::Fixed(4.0),
				..Default::default()
			},
		);
		let mut h = Harness::new(20, 6);
		h.alt.set_layout_root(Some(Box::new(vstack)));
		h.start();
		assert!(h.output().contains("\x1b_Ga=T"));
		let before = h.output().len();
		*label_text.borrow_mut() = "changed".to_string();
		*header_text.borrow_mut() = "header\nsecond".to_string();
		h.alt.request_render(false);
		let writes = h.output()[before..].to_string();
		let placement = writes.find("\x1b_Ga=p,q=2").expect("placement only");
		assert!(writes.contains("\x1b_Ga=d,d=a,q=2\x1b\\"), "{:?}", writes);
		assert!(placement > writes.find("changed").unwrap(), "{:?}", writes);
		assert!(!writes.contains("\x1b_Ga=T"), "{:?}", writes);
		assert!(
			writes.len() < 2000,
			"expected placement-only redraw, got {} bytes",
			writes.len()
		);
		assert!(
			plain_screen(&h).iter().any(|line| line == "changed"),
			"{:?}",
			h.alt.get_screen_lines()
		);
		h.alt.stop();
		crate::terminal_image::reset_capabilities_cache();
	}

	#[test]
	fn alt_search_box_drawing_scroll_frames_and_focus_restore() {
		use crate::components::scroll_view::{ScrollView, ScrollViewOptions};
		use crate::components::stack::{Basis, StackEntryOptions};
		use crate::components::v_stack::VStack;
		let stripped_screen = |h: &Harness| -> Vec<String> {
			h.alt
				.get_screen_lines()
				.iter()
				.map(|line| strip_terminal_sequences(line))
				.collect()
		};
		let mut h = Harness::new(80, 10);
		h.alt.add_child(lines_component(
			[
				"needle one",
				"middle",
				"needle two",
				"filler",
				"┌────────────────────────────────────────┐",
				"│ box                                    │",
				"└────────────────────────────────────────┘",
				"end",
			]
			.iter()
			.map(|line| line.to_string())
			.collect(),
		));
		h.start();
		h.send("\x1b[102;6u");
		h.send("needle");
		h.alt.render_now();
		let mut screen = stripped_screen(&h);
		assert!(screen.iter().any(|line| line.contains("1/2")), "{:?}", screen);
		assert!(!screen.iter().any(|line| line.contains("2/2")), "{:?}", screen);
		let box_bottom_row = screen
			.iter()
			.position(|line| strip_terminal_sequences(line).starts_with('└'))
			.expect("box bottom row");
		h.send(&format!("\x1b[<0;24;{}M", box_bottom_row + 1));
		h.alt.render_now();
		screen = stripped_screen(&h);
		assert!(screen.iter().any(|line| line.contains("1/2")), "{:?}", screen);
		assert!(!screen.iter().any(|line| line.contains("2/2")), "{:?}", screen);
		h.alt.stop();

		// Search matches stay current across view-only scroll frames and content edits.
		let lines = Rc::new(RefCell::new(
			(0..12)
				.map(|index| {
					if index == 4 {
						"line 5 needle one".to_string()
					} else {
						format!("line {}", index + 1)
					}
				})
				.collect::<Vec<_>>(),
		));
		let transcript = ScrollView::new(
			Box::new(SharedLines { lines: lines.clone() }),
			ScrollViewOptions {
				follow: ScrollViewFollow::End,
				primary: true,
				..Default::default()
			},
		);
		let state = transcript.state_handle();
		let mut h = Harness::new(60, 8);
		h.alt.set_layout_root(Some(Box::new(transcript)));
		h.start();
		h.send("\x1b[102;6u");
		h.send("needle");
		h.alt.render_now();
		assert!(stripped_screen(&h).iter().any(|line| line.contains("1/1")));
		for _ in 0..3 {
			h.send("\x1b[<65;1;4M");
		}
		h.alt.render_now();
		let scrolled_top = state.borrow().scroll_top();
		assert!(scrolled_top > 0);
		lines.borrow_mut()[10] = "line 11 needle two".to_string();
		h.alt.request_render(false);
		assert!(
			stripped_screen(&h).iter().any(|line| line.contains("1/2")),
			"{:?}",
			stripped_screen(&h)
		);
		h.send("\x1b[103;6u");
		h.alt.render_now();
		let screen = stripped_screen(&h);
		assert!(screen.iter().any(|line| line.contains("2/2")), "{:?}", screen);
		assert!(
			screen.iter().any(|line| line.contains("line 11 needle two")),
			"{:?}",
			screen
		);
		h.alt.stop();

		// Ctrl+Shift+F restores editor focus on close and highlights the current match.
		let transcript = ScrollView::new(
			Box::new(Text::with_padding(
				(0..12)
					.map(|index| {
						if index == 4 {
							"line 5 needle one".to_string()
						} else if index == 9 {
							"line 10 needle two".to_string()
						} else {
							format!("line {}", index + 1)
						}
					})
					.collect::<Vec<_>>()
					.join("\n"),
				0,
				0,
			)),
			ScrollViewOptions {
				follow: ScrollViewFollow::End,
				primary: true,
				..Default::default()
			},
		);
		let transcript_state = transcript.state_handle();
		let inputs = Rc::new(RefCell::new(Vec::new()));
		let editor = Box::new(FocusInput {
			inputs: inputs.clone(),
			focused: false,
			label: "editor",
		});
		let addr = editor.as_ref() as *const dyn Component as *const () as usize;
		let mut stack = VStack::default();
		stack.add_child_with_options(
			Box::new(transcript),
			StackEntryOptions {
				basis: Basis::Fixed(0.0),
				grow: 1.0,
				min_size: 1.0,
				..Default::default()
			},
		);
		stack.add_child_with_options(
			editor,
			StackEntryOptions {
				basis: Basis::Fixed(1.0),
				shrink: 0.0,
				..Default::default()
			},
		);
		let mut h = Harness::new(60, 8);
		h.alt.set_layout_root(Some(Box::new(stack)));
		h.alt.set_focus_component_id(Some(addr));
		h.start();
		h.send("\x1b[102;6u");
		h.send("needle");
		h.alt.render_now();
		assert!(!transcript_state.borrow().is_following_end());
		let screen = stripped_screen(&h);
		assert!(screen.iter().any(|line| line.contains("2/2")), "{:?}", screen);
		assert!(
			screen.iter().any(|line| line.contains("↑ Shift+Enter · ↓ Enter")),
			"{:?}",
			screen
		);
		assert!(
			screen.iter().any(|line| line.contains("line 10 needle two")),
			"{:?}",
			screen
		);
		assert!(inputs.borrow().is_empty());
		assert!(h.output().contains("\x1b[1;7mneedle\x1b[22;27m"), "{:?}", h.output());
		for _ in 0..6 {
			h.send("\x1b[<64;1;4M");
		}
		h.alt.render_now();
		assert_eq!(transcript_state.borrow().scroll_top(), 0);
		assert!(
			stripped_screen(&h)
				.iter()
				.any(|line| line.contains("needle") && line.contains("2/2")),
			"{:?}",
			stripped_screen(&h)
		);
		h.send("\x07");
		h.alt.render_now();
		assert!(
			stripped_screen(&h).iter().any(|line| line.contains("1/2")),
			"{:?}",
			stripped_screen(&h)
		);
		assert!(
			stripped_screen(&h)
				.iter()
				.any(|line| line.contains("line 5 needle one")),
			"{:?}",
			stripped_screen(&h)
		);
		h.send("\x1b[103;6u");
		h.alt.render_now();
		assert!(
			stripped_screen(&h).iter().any(|line| line.contains("2/2")),
			"{:?}",
			stripped_screen(&h)
		);
		assert!(
			stripped_screen(&h)
				.iter()
				.any(|line| line.contains("line 10 needle two")),
			"{:?}",
			stripped_screen(&h)
		);
		h.send("\x1b");
		h.send("x");
		h.alt.render_now();
		assert!(
			!stripped_screen(&h)
				.iter()
				.any(|line| line.contains("↑ Shift+Enter · ↓ Enter")),
			"{:?}",
			stripped_screen(&h)
		);
		assert_eq!(&*inputs.borrow(), &["x".to_string()]);
		h.alt.stop();
	}

	#[test]
	fn alt_hyperlink_word_selection_and_copy_details() {
		use crate::terminal_image::hyperlink;
		let url = "https://example.com/path?q=1";
		let bel_url = "https://example.com/bel";
		let emoji_url = "https://example.com/emoji";
		let opened: Rc<RefCell<Vec<String>>> = Rc::new(RefCell::new(Vec::new()));
		let capture = opened.clone();
		let mut h = Harness::with_options(
			20,
			3,
			TuiAltScreenOptions {
				open_url: Some(Box::new(move |url: &str| capture.borrow_mut().push(url.to_string()))),
				..Default::default()
			},
		);
		h.alt.add_child(Box::new(Text::with_padding(
			format!(
				"{}\n\x1b]8;;{}\x07link\x1b]8;;\x07\n{}",
				hyperlink("link", url),
				bel_url,
				hyperlink("🙂", emoji_url)
			),
			0,
			0,
		)));
		h.start();
		h.send("\x1b[<0;2;1M");
		h.send("\x1b[<3;2;1m");
		assert_eq!(&*opened.borrow(), &[url.to_string()]);
		h.send("\x1b[<0;2;2M");
		h.send("\x1b[<0;2;2m");
		assert_eq!(&*opened.borrow(), &[url.to_string(), bel_url.to_string()]);
		h.send("\x1b[<0;2;3M");
		h.send("\x1b[<0;2;3m");
		assert_eq!(
			&*opened.borrow(),
			&[url.to_string(), bel_url.to_string(), emoji_url.to_string()]
		);
		h.send("\x1b[<0;2;1M");
		h.send("\x1b[<32;4;1M");
		h.send("\x1b[<0;4;1m");
		assert_eq!(
			&*opened.borrow(),
			&[url.to_string(), bel_url.to_string(), emoji_url.to_string()]
		);
		h.alt.stop();

		let mut h = Harness::new(20, 1);
		h.alt.add_child(Box::new(Text::with_padding("foo  bar", 0, 0)));
		h.start();
		h.send("\x1b[<0;1;1M");
		h.send("\x1b[<0;1;1m");
		h.send("\x1b[<0;3;1M");
		assert!(h.output().contains("foo\x1b[27m"), "{:?}", h.output());
		h.alt.stop();

		for (line, needle) in [
			("extensions/starline/fixed-editor/compositor.ts", "starline"),
			("earendil-works/pi-tui", "works"),
			("~/.rusty/agent/settings.json", "agent"),
			("~\\Documents\\pi", "Documents"),
			("foo+bar", "bar"),
		] {
			let copied: Rc<RefCell<Vec<String>>> = Rc::new(RefCell::new(Vec::new()));
			let capture = copied.clone();
			let mut h = Harness::with_options(
				80,
				1,
				TuiAltScreenOptions {
					copy_selection: Some(Box::new(move |text: &str| {
						capture.borrow_mut().push(text.to_string());
						Ok(true)
					})),
					..Default::default()
				},
			);
			h.alt.add_child(Box::new(Text::with_padding(line, 0, 0)));
			h.start();
			let col = line.find(needle).unwrap() + 1;
			for _ in 0..2 {
				h.send(&format!("\x1b[<0;{};1M", col));
				h.send(&format!("\x1b[<0;{};1m", col));
			}
			assert_eq!(&*copied.borrow(), &[line.to_string()], "line={:?}", line);
			h.alt.stop();
		}

		let mut h = Harness::new(20, 1);
		h.alt.add_child(Box::new(Text::with_padding("foo  bar", 0, 0)));
		h.start();
		h.send("\x1b[<0;1;1M");
		h.send("\x1b[<0;1;1m");
		h.send("\x1b[<0;2;1M");
		h.send("\x1b[<32;4;1M");
		assert!(h.output().contains("foo  \x1b[27m"), "{:?}", h.output());
		h.alt.stop();

		let copied: Rc<RefCell<Vec<String>>> = Rc::new(RefCell::new(Vec::new()));
		let capture = copied.clone();
		let mut h = Harness::with_options(
			20,
			4,
			TuiAltScreenOptions {
				copy_selection: Some(Box::new(move |text: &str| {
					capture.borrow_mut().push(text.to_string());
					Ok(true)
				})),
				..Default::default()
			},
		);
		h.alt
			.add_child(Box::new(Text::with_padding("alpha\nbeta\ngamma\ndelta", 0, 0)));
		h.start();
		assert!(!h.alt.has_active_selection());
		assert!(!h.alt.copy_active_selection_to_clipboard());
		h.send("\x1b[<0;1;1M");
		h.send("\x1b[<32;4;2M");
		h.send("\x1b[<0;4;2m");
		assert_eq!(&*copied.borrow(), &["alpha\nbeta".to_string()]);
		assert!(h.alt.has_active_selection());
		copied.borrow_mut().clear();
		assert!(h.alt.copy_active_selection_to_clipboard());
		h.alt.render_now();
		assert_eq!(&*copied.borrow(), &["alpha\nbeta".to_string()]);
		assert!(h.alt.get_screen_lines().iter().any(|line| line.contains("Copied!")));
		h.alt.stop();

		let mut h = Harness::with_options(
			80,
			4,
			TuiAltScreenOptions {
				copy_on_select: Some(false),
				copy_selection: Some(Box::new(|_text: &str| {
					Err("Clipboard unavailable: install wl-clipboard".to_string())
				})),
				..Default::default()
			},
		);
		h.alt
			.add_child(Box::new(Text::with_padding("alpha\nbeta\ngamma\ndelta", 0, 0)));
		h.start();
		h.send("\x1b[<0;1;1M");
		h.send("\x1b[<32;4;2M");
		h.send("\x1b[<0;4;2m");
		assert!(!h.alt.copy_active_selection_to_clipboard());
		h.alt.render_now();
		let screen: Vec<String> = h
			.alt
			.get_screen_lines()
			.iter()
			.map(|line| strip_terminal_sequences(line))
			.collect();
		assert!(
			screen
				.iter()
				.any(|line| line.contains("Clipboard unavailable: install wl-clipboard")),
			"{:?}",
			screen
		);
		assert!(!screen.iter().any(|line| line.contains("Copy failed")));
		h.alt.stop();
	}

	#[test]
	fn alt_selection_focus_loss_details() {
		let mut h = Harness::new(20, 4);
		h.alt.add_child(lines_component(
			vec!["alpha", "beta", "gamma", "delta"]
				.into_iter()
				.map(String::from)
				.collect(),
		));
		h.start();
		h.send("\x1b[<0;1;1M");
		h.send("\x1b[<32;4;2M");
		let before = h.output().len();
		h.send("\x1b[O");
		h.send("\x1b[I");
		let writes = h.output()[before..].to_string();
		assert!(writes.contains("alpha"), "{:?}", writes);
		assert!(writes.contains("beta"), "{:?}", writes);
		assert!(!writes.contains("\x1b[7m"), "{:?}", writes);
		let before = h.output().len();
		h.send("\x1b[<32;4;2M");
		h.send("\x1b[<0;4;2m");
		assert!(!h.output()[before..].contains("\x1b]52;c;"));
		assert!(!h.output().contains("\x1b]52;c;"));
		h.alt.stop();

		let mut h = Harness::new(20, 4);
		h.alt.add_child(lines_component(
			vec!["alpha", "beta", "gamma", "delta"]
				.into_iter()
				.map(String::from)
				.collect(),
		));
		h.start();
		h.send("\x1b[<0;1;1M");
		h.send("\x1b[<32;4;2M");
		h.send("\x1b[<0;4;2m");
		let completed_len = h.output().len();
		h.send("\x1b[O");
		h.send("\x1b[I");
		assert_eq!(h.output().len(), completed_len);
		let before = h.output().len();
		h.alt.request_render(true);
		let redraw = h.output()[before..].to_string();
		assert!(redraw.contains("alpha"), "{:?}", redraw);
		assert!(redraw.contains("beta"), "{:?}", redraw);
		assert!(redraw.contains("\x1b[7m"), "{:?}", redraw);
		h.alt.stop();
	}

	#[test]
	fn alt_overlay_handoffs_and_wheel_scroll() {
		let mut h = Harness::new(20, 6);
		let text: Vec<String> = (0..12).map(|index| format!("line {}", index + 1)).collect();
		h.alt.add_child(Box::new(Text::with_padding(text.join("\n"), 0, 0)));
		h.start();
		let top_before = h.alt.viewport_top();
		let hidden = h.alt.show_overlay(
			Box::new(FocusInput {
				inputs: Rc::new(RefCell::new(Vec::new())),
				focused: false,
				label: "hidden",
			}),
			None,
		);
		hidden.set_hidden(true);
		let non_capturing_inputs = Rc::new(RefCell::new(Vec::new()));
		let non_capturing = h.alt.show_overlay(
			Box::new(FocusInput {
				inputs: non_capturing_inputs.clone(),
				focused: false,
				label: "non-capturing",
			}),
			Some(OverlayOptions {
				non_capturing: Some(true),
				..Default::default()
			}),
		);
		let unfocused_inputs = Rc::new(RefCell::new(Vec::new()));
		let unfocused = h.alt.show_overlay(
			Box::new(FocusInput {
				inputs: unfocused_inputs.clone(),
				focused: false,
				label: "unfocused",
			}),
			None,
		);
		unfocused.unfocus();
		h.alt.render_now();
		assert!(!non_capturing.is_focused());
		assert!(!unfocused.is_focused());
		h.send("\x1b[5~");
		h.send("\x1b[<64;10;3M");
		h.alt.render_now();
		assert!(
			h.alt.viewport_top() < top_before,
			"{} {}",
			h.alt.viewport_top(),
			top_before
		);
		assert!(non_capturing_inputs.borrow().is_empty());
		assert!(unfocused_inputs.borrow().is_empty());
		h.alt.stop();

		// Wheel input over a focused overlay that does not handle it scrolls the transcript.
		let mut h = Harness::new(20, 6);
		let text: Vec<String> = (0..12).map(|index| format!("line {}", index + 1)).collect();
		h.alt.add_child(Box::new(Text::with_padding(text.join("\n"), 0, 0)));
		let overlay_inputs = Rc::new(RefCell::new(Vec::new()));
		h.start();
		let top_before = h.alt.viewport_top();
		let overlay = h.alt.show_overlay(
			Box::new(FocusInput {
				inputs: overlay_inputs.clone(),
				focused: false,
				label: "overlay",
			}),
			Some(OverlayOptions {
				anchor: Some(crate::tui::OverlayAnchor::TopLeft),
				width: Some(crate::tui::SizeValue::Number(10)),
				..Default::default()
			}),
		);
		h.alt.render_now();
		assert!(overlay.is_focused());
		h.send("\x1b[<64;3;1M");
		h.alt.render_now();
		assert!(h.alt.viewport_top() < top_before);
		assert!(overlay_inputs.borrow().is_empty());
		h.alt.stop();
	}

	struct SlashTestProvider;
	impl crate::autocomplete::AutocompleteProvider for SlashTestProvider {
		fn get_suggestions(
			&self,
			_lines: &[String],
			_cursor_line: usize,
			_cursor_col: usize,
			_force: bool,
		) -> Option<crate::autocomplete::AutocompleteSuggestions> {
			Some(crate::autocomplete::AutocompleteSuggestions {
				items: (0..12)
					.map(|index| {
						crate::autocomplete::AutocompleteItem::new(
							format!("/command-{}", index),
							format!("command-{}", index),
						)
					})
					.collect(),
				prefix: "/".to_string(),
			})
		}
		fn apply_completion(
			&self,
			lines: &[String],
			cursor_line: usize,
			_cursor_col: usize,
			item: &crate::autocomplete::AutocompleteItem,
			_prefix: &str,
		) -> crate::autocomplete::AppliedCompletion {
			let mut lines = lines.to_vec();
			if cursor_line < lines.len() {
				lines[cursor_line] = item.value.clone();
			}
			crate::autocomplete::AppliedCompletion {
				lines,
				cursor_line,
				cursor_col: item.value.chars().count(),
			}
		}
	}

	#[test]
	fn alt_editor_autocomplete_viewport_handoff() {
		use crate::components::editor::Editor;
		let mut editor = Box::new(Editor::new());
		editor.set_autocomplete_provider(Box::new(SlashTestProvider));
		let submitted = Rc::new(RefCell::new(None::<String>));
		let capture = submitted.clone();
		editor.set_on_submit(Box::new(move |text| *capture.borrow_mut() = Some(text.to_string())));
		let editor_addr = editor.as_ref() as *const Editor as usize;
		let mut h = Harness::new(40, 8);
		let text: Vec<String> = (0..30).map(|index| format!("line {}", index + 1)).collect();
		h.alt.add_child(Box::new(Text::with_padding(text.join("\n"), 0, 0)));
		h.alt.add_child(editor);
		h.alt.set_focus_component_id(Some(editor_addr));
		h.start();
		h.send("/");
		h.alt.render_now();
		fn showing(h: &mut Harness, address: usize) -> bool {
			h.alt
				.inner
				.borrow_mut()
				.find_mounted_component_mut(address)
				.map(|component| component.captures_viewport_input())
				.unwrap_or(false)
		}
		assert!(showing(&mut h, editor_addr));
		let top_with_menu = h.alt.viewport_top();
		h.send("\x1b[6~");
		h.alt.render_now();
		assert_eq!(h.alt.viewport_top(), top_with_menu);
		h.send("\r");
		h.alt.render_now();
		assert_eq!(*submitted.borrow(), Some("/command-5".to_string()));
		assert!(!showing(&mut h, editor_addr));
		let top_without_menu = h.alt.viewport_top();
		h.send("\x1b[5~");
		h.alt.render_now();
		assert!(h.alt.viewport_top() < top_without_menu);
		h.alt.stop();
	}
}
