//! Port of `packages/coding-agent/src/modes/interactive/chat-viewport.ts`.

use std::cell::RefCell;
use std::rc::Rc;

use rusty_tui::components::scroll_view::{
	ScrollView, ScrollViewFollow, ScrollViewOptions, ScrollViewOverscroll, ScrollViewScrollbar, ScrollViewState,
};
use rusty_tui::components::stack::{Basis, StackEntry, StackEntryOptions, StackOptions};
use rusty_tui::components::v_stack::VStack;
use rusty_tui::layout::{LayoutBox, LayoutContext, LayoutRect};
use rusty_tui::tui::Component;
use rusty_tui::tui::{TuiMouseEvent, TuiMouseEventResult};

/// Shared handle to a scroll view used both as the transcript field and inside the root stack.
#[derive(Clone)]
pub struct SharedScrollView {
	inner: Rc<RefCell<ScrollView>>,
}

impl SharedScrollView {
	fn new(component: Box<dyn Component>, options: ScrollViewOptions) -> Self {
		Self {
			inner: Rc::new(RefCell::new(ScrollView::new(component, options))),
		}
	}

	pub fn state_handle(&self) -> Rc<RefCell<ScrollViewState>> {
		self.inner.borrow().state_handle()
	}
	pub fn scroll_top(&self) -> i64 {
		self.inner.borrow().scroll_top()
	}
	pub fn is_following_end(&self) -> bool {
		self.inner.borrow().is_following_end()
	}
	pub fn viewport_height(&self) -> i64 {
		self.inner.borrow().viewport_height()
	}
	pub fn scrollbar(&self) -> ScrollViewScrollbar {
		self.inner.borrow().scrollbar()
	}
	pub fn is_scrollbar_visible(&self) -> bool {
		self.inner.borrow().is_scrollbar_visible()
	}
	pub fn scroll_to(&self, scroll_top: i64, options: rusty_tui::components::scroll_view::ScrollViewScrollToOptions) {
		self.inner.borrow_mut().scroll_to(scroll_top, options);
	}
	pub fn scroll_by(&self, lines: i64) -> i64 {
		self.inner.borrow_mut().scroll_by(lines)
	}
	pub fn scroll_to_start(&self) {
		self.inner.borrow_mut().scroll_to_start()
	}
	pub fn scroll_to_end(&self) {
		self.inner.borrow_mut().scroll_to_end()
	}
	pub fn update_layout(&self, content_height: i64, viewport_height: i64, request_render: impl Fn() + 'static) {
		self.inner
			.borrow_mut()
			.update_layout(content_height, viewport_height, request_render);
	}
	pub fn with_mut<R>(&self, f: impl FnOnce(&mut ScrollView) -> R) -> R {
		f(&mut self.inner.borrow_mut())
	}
}

impl Component for SharedScrollView {
	fn render(&mut self, width: usize) -> Vec<String> {
		self.inner.borrow_mut().render(width)
	}
	fn invalidate(&mut self) {
		self.inner.borrow_mut().invalidate();
	}
	fn handle_input(&mut self, data: &str) {
		self.inner.borrow_mut().handle_input(data);
	}
	fn handle_mouse(&mut self, event: &TuiMouseEvent) -> Option<TuiMouseEventResult> {
		self.inner.borrow_mut().handle_mouse(event)
	}
	fn layout_override(
		&mut self,
		ctx: &mut LayoutContext,
		x: i64,
		y: i64,
		width: i64,
		height: Option<i64>,
		clip: LayoutRect,
	) -> Option<LayoutBox> {
		self.inner.borrow_mut().layout_override(ctx, x, y, width, height, clip)
	}
	fn visit_children(&mut self, visitor: &mut dyn FnMut(&mut dyn Component)) {
		self.inner.borrow_mut().visit_children(visitor);
	}
}

pub type ScrollbarStyle = Box<dyn Fn(&str) -> String>;

pub struct ChatViewportOptions {
	pub document: Box<dyn Component>,
	pub pending_messages: Box<dyn Component>,
	pub status: Box<dyn Component>,
	pub editor: Box<dyn Component>,
	pub footer: Box<dyn Component>,
	pub widgets_above: Option<Box<dyn Component>>,
	pub widgets_below: Option<Box<dyn Component>>,
	pub scrollbar: Option<ScrollViewScrollbar>,
	pub scrollbar_track_style: Option<ScrollbarStyle>,
	pub scrollbar_thumb_style: Option<ScrollbarStyle>,
}

pub struct ChatViewport {
	pub root: VStack,
	pub transcript: SharedScrollView,
}

fn fixed_entry(component: Box<dyn Component>, grow: f64, shrink: f64, min_size: f64) -> StackEntry {
	StackEntry::with_options(
		component,
		StackEntryOptions {
			basis: Basis::Fixed(0.0),
			grow,
			shrink,
			min_size,
			..StackEntryOptions::default()
		},
	)
}

fn auto_entry(component: Box<dyn Component>, grow: f64, shrink: f64, min_size: f64) -> StackEntry {
	StackEntry::with_options(
		component,
		StackEntryOptions {
			basis: Basis::Auto,
			grow,
			shrink,
			min_size,
			..StackEntryOptions::default()
		},
	)
}

/// Shared fullscreen transcript and fixed input-dock layout.
pub fn create_chat_viewport(options: ChatViewportOptions) -> ChatViewport {
	let transcript = SharedScrollView::new(
		options.document,
		ScrollViewOptions {
			follow: ScrollViewFollow::End,
			primary: true,
			overscroll: ScrollViewOverscroll::Chain,
			scrollbar: options.scrollbar.unwrap_or(ScrollViewScrollbar::Auto),
			scrollbar_track_style: options.scrollbar_track_style,
			scrollbar_thumb_style: options.scrollbar_thumb_style,
			..ScrollViewOptions::default()
		},
	);
	let mut dock_entries = vec![
		auto_entry(options.pending_messages, 0.0, 1.0, 0.0),
		auto_entry(options.status, 0.0, 1.0, 0.0),
	];
	if let Some(widgets_above) = options.widgets_above {
		dock_entries.push(auto_entry(widgets_above, 0.0, 1.0, 0.0));
	}
	dock_entries.push(auto_entry(options.editor, 0.0, 1.0, 3.0));
	if let Some(widgets_below) = options.widgets_below {
		dock_entries.push(auto_entry(widgets_below, 0.0, 1.0, 0.0));
	}
	dock_entries.push(auto_entry(options.footer, 0.0, 1.0, 0.0));
	let dock = VStack::from_entries(dock_entries, StackOptions::default());
	let root = VStack::from_entries(
		vec![
			fixed_entry(Box::new(transcript.clone()), 1.0, 1.0, 1.0),
			auto_entry(Box::new(dock), 0.0, 1.0, 1.0),
		],
		StackOptions::default(),
	);
	ChatViewport { root, transcript }
}
