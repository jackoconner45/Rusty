//! Port of `packages/tui/src/components/scroll-view.ts`.

use std::cell::RefCell;
use std::rc::Rc;

use crate::layout::{LayoutBox, LayoutContext, LayoutRect, intersect, layout_component, render_cached, update_clips};
use crate::tui::{Component, find_component_mut};
use crate::utils::{extract_ansi_code, visible_width};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum ScrollViewScrollbar {
	#[default]
	Hidden,
	Auto,
	Always,
}

impl ScrollViewScrollbar {
	pub fn as_str(self) -> &'static str {
		match self {
			ScrollViewScrollbar::Hidden => "hidden",
			ScrollViewScrollbar::Auto => "auto",
			ScrollViewScrollbar::Always => "always",
		}
	}
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum ScrollViewAxis {
	#[default]
	Vertical,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum ScrollViewFollow {
	#[default]
	None,
	End,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum ScrollViewOverscroll {
	#[default]
	Chain,
	Contain,
}

type StyleFn = Box<dyn Fn(&str) -> String>;

pub struct ScrollViewOptions {
	pub axis: ScrollViewAxis,
	pub follow: ScrollViewFollow,
	pub primary: bool,
	pub overscroll: ScrollViewOverscroll,
	pub scrollbar: ScrollViewScrollbar,
	pub scrollbar_track_style: Option<StyleFn>,
	pub scrollbar_thumb_style: Option<StyleFn>,
	pub scrollbar_hide_delay_ms: Option<u64>,
}

impl Default for ScrollViewOptions {
	fn default() -> Self {
		Self {
			axis: ScrollViewAxis::Vertical,
			follow: ScrollViewFollow::None,
			primary: false,
			overscroll: ScrollViewOverscroll::Chain,
			scrollbar: ScrollViewScrollbar::Hidden,
			scrollbar_track_style: None,
			scrollbar_thumb_style: None,
			scrollbar_hide_delay_ms: None,
		}
	}
}

#[derive(Debug, Clone, Copy, Default)]
pub struct ScrollViewScrollToOptions {
	/// Keep follow-end disabled even when the target is the current content end.
	pub disable_follow: bool,
}

fn count_text(line: &str) -> usize {
	let mut count = 0usize;
	let mut index = 0usize;
	while index < line.len() {
		if let Some((_code, length)) = extract_ansi_code(line, index) {
			index += length;
			continue;
		}
		let character = line[index..].chars().next().unwrap_or(' ');
		let code = character as u32;
		if code > 0x20 && code != 0xa0 && !(0x2500..=0x259f).contains(&code) {
			count += 1;
		}
		index += character.len_utf8();
	}
	count
}

#[derive(Debug, Clone, Copy)]
struct ChildLinesAnchor {
	text_before: usize,
	blank: bool,
	blank_rows_above: usize,
}

#[derive(Debug, Clone)]
pub(crate) struct ChildLines {
	pub width: usize,
	pub lines: Vec<String>,
}

impl ChildLines {
	fn anchor_at(&self, row: usize) -> Option<ChildLinesAnchor> {
		let row = row.min(self.lines.len().saturating_sub(1));
		let line = self.lines.get(row)?;
		let text_before: usize = self.lines[..row].iter().map(|line| count_text(line)).sum();
		if count_text(line) == 0 {
			let mut blank_rows_above = 0usize;
			while blank_rows_above < row && count_text(&self.lines[row - blank_rows_above - 1]) == 0 {
				blank_rows_above += 1;
			}
			return Some(ChildLinesAnchor {
				text_before,
				blank: true,
				blank_rows_above,
			});
		}
		Some(ChildLinesAnchor {
			text_before,
			blank: false,
			blank_rows_above: 0,
		})
	}

	fn row_of(&self, anchor: ChildLinesAnchor) -> Option<usize> {
		if self.lines.is_empty() {
			return None;
		}
		let mut index = 0usize;
		let mut count = 0usize;
		if !anchor.blank {
			while index < self.lines.len() && count + count_text(&self.lines[index]) <= anchor.text_before {
				count += count_text(&self.lines[index]);
				index += 1;
			}
		} else {
			while index < self.lines.len() && count < anchor.text_before {
				count += count_text(&self.lines[index]);
				index += 1;
			}
			for _ in 0..anchor.blank_rows_above {
				if index + 1 >= self.lines.len() {
					break;
				}
				if count_text(&self.lines[index + 1]) > 0 {
					break;
				}
				index += 1;
			}
		}
		Some(index.min(self.lines.len() - 1))
	}
}

pub struct ScrollViewState {
	pub follow_end: bool,
	pub primary: bool,
	pub overscroll: ScrollViewOverscroll,
	scrollbar_track_style: StyleFn,
	scrollbar_thumb_style: StyleFn,
	current_scrollbar: ScrollViewScrollbar,
	scrollbar_hide_delay_ms: u64,
	current_scroll_top: i64,
	content_height: i64,
	current_viewport_height: i64,
	content_lines: Option<ChildLines>,
	resize_anchor: Option<ChildLinesAnchor>,
	following_end: bool,
	follow_suppressed_at_end: bool,
	request_render_callback: Option<Rc<dyn Fn()>>,
	transient_scrollbar_visible: bool,
	scrollbar_active: bool,
	scrollbar_hide_pending: bool,
	last_render: Option<ChildLines>,
}

impl std::fmt::Debug for ScrollViewState {
	fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
		f.debug_struct("ScrollViewState")
			.field("scroll_top", &self.current_scroll_top)
			.finish()
	}
}

impl ScrollViewState {
	pub fn new(mut options: ScrollViewOptions) -> Self {
		let track_style = options
			.scrollbar_track_style
			.take()
			.unwrap_or_else(|| Box::new(|text: &str| format!("\x1b[90m{}\x1b[39m", text)));
		let thumb_style = options
			.scrollbar_thumb_style
			.take()
			.unwrap_or_else(|| Box::new(|text: &str| format!("\x1b[37m{}\x1b[39m", text)));
		Self {
			follow_end: options.follow == ScrollViewFollow::End,
			following_end: options.follow == ScrollViewFollow::End,
			primary: options.primary,
			overscroll: options.overscroll,
			current_scrollbar: options.scrollbar,
			scrollbar_track_style: track_style,
			scrollbar_thumb_style: thumb_style,
			scrollbar_hide_delay_ms: options.scrollbar_hide_delay_ms.unwrap_or(1000),
			current_scroll_top: 0,
			content_height: 0,
			current_viewport_height: 0,
			content_lines: None,
			resize_anchor: None,
			follow_suppressed_at_end: false,
			request_render_callback: None,
			transient_scrollbar_visible: false,
			scrollbar_active: false,
			scrollbar_hide_pending: false,
			last_render: None,
		}
	}

	pub fn scroll_top(&self) -> i64 {
		self.current_scroll_top
	}

	pub fn is_following_end(&self) -> bool {
		self.following_end
	}

	pub fn follow_end(&self) -> bool {
		self.follow_end
	}

	pub fn viewport_height(&self) -> i64 {
		self.current_viewport_height
	}

	pub fn scrollbar(&self) -> ScrollViewScrollbar {
		self.current_scrollbar
	}

	pub fn is_scrollbar_visible(&self) -> bool {
		if self.current_scrollbar == ScrollViewScrollbar::Always {
			return self.current_viewport_height > 0;
		}
		self.current_scrollbar == ScrollViewScrollbar::Auto
			&& self.content_height > self.current_viewport_height
			&& self.transient_scrollbar_visible
	}

	pub fn is_scrollbar_active(&self) -> bool {
		self.scrollbar_active
	}

	pub fn overscroll(&self) -> ScrollViewOverscroll {
		self.overscroll
	}

	pub fn scrollbar_track_style(&self, text: &str) -> String {
		(self.scrollbar_track_style)(text)
	}

	pub fn scrollbar_thumb_style(&self, text: &str) -> String {
		(self.scrollbar_thumb_style)(text)
	}

	pub fn scrollbar_hide_delay_ms(&self) -> u64 {
		self.scrollbar_hide_delay_ms
	}

	pub fn is_scrollbar_hide_pending(&self) -> bool {
		self.scrollbar_hide_pending
	}

	pub fn set_scrollbar(&mut self, scrollbar: ScrollViewScrollbar) {
		if scrollbar == self.current_scrollbar {
			return;
		}
		self.current_scrollbar = scrollbar;
		if scrollbar != ScrollViewScrollbar::Auto {
			self.hide_transient_scrollbar();
		} else if self.scrollbar_active {
			self.mark_scrollbar_activity();
		}
		self.request_render();
	}

	pub fn get_content_width(&self, width: usize) -> usize {
		if self.current_scrollbar == ScrollViewScrollbar::Always && width > 1 {
			width - 1
		} else {
			width
		}
	}

	fn request_render(&self) {
		if let Some(callback) = &self.request_render_callback {
			callback();
		}
	}

	fn mark_scrollbar_activity(&mut self) {
		if self.current_scrollbar != ScrollViewScrollbar::Auto || self.content_height <= self.current_viewport_height {
			return;
		}
		self.transient_scrollbar_visible = true;
		self.scrollbar_hide_pending = false;
		if self.scrollbar_active {
			return;
		}
		self.scrollbar_hide_pending = true;
	}

	fn hide_transient_scrollbar(&mut self) {
		self.transient_scrollbar_visible = false;
		self.scrollbar_hide_pending = false;
	}

	pub fn handle_scrollbar_hide_timeout(&mut self) {
		self.scrollbar_hide_pending = false;
		self.transient_scrollbar_visible = false;
		self.request_render();
	}

	pub fn set_scrollbar_active(&mut self, active: bool) {
		if active == self.scrollbar_active {
			return;
		}
		self.scrollbar_active = active;
		self.mark_scrollbar_activity();
		self.request_render();
	}

	pub fn scroll_to(&mut self, scroll_top: i64, options: ScrollViewScrollToOptions) {
		let requested = scroll_top;
		let max_scroll_top = (self.content_height - self.current_viewport_height).max(0);
		let next = requested.clamp(0, max_scroll_top);
		let next_follow_suppressed_at_end = options.disable_follow && next == max_scroll_top;
		let next_following_end = !next_follow_suppressed_at_end && self.follow_end && next == max_scroll_top;
		if next == self.current_scroll_top
			&& next_following_end == self.following_end
			&& next_follow_suppressed_at_end == self.follow_suppressed_at_end
		{
			return;
		}
		let moved = next != self.current_scroll_top;
		if moved {
			self.resize_anchor = None;
		}
		self.current_scroll_top = next;
		self.following_end = next_following_end;
		self.follow_suppressed_at_end = next_follow_suppressed_at_end;
		if moved {
			self.mark_scrollbar_activity();
		}
		self.request_render();
	}

	pub fn scroll_by(&mut self, lines: i64) -> i64 {
		if lines == 0 {
			return 0;
		}
		let max_scroll_top = (self.content_height - self.current_viewport_height).max(0);
		let start = if self.following_end {
			max_scroll_top
		} else {
			self.current_scroll_top
		};
		let next = (start + lines).clamp(0, max_scroll_top);
		let moved = next - start;
		let was_following_end = self.following_end;
		if moved != 0 {
			self.resize_anchor = None;
		}
		self.current_scroll_top = next;
		self.following_end = self.follow_end && next == max_scroll_top;
		self.follow_suppressed_at_end = false;
		if moved != 0 {
			self.mark_scrollbar_activity();
		}
		if moved != 0 || self.following_end != was_following_end {
			self.request_render();
		}
		lines - moved
	}

	pub fn scroll_to_start(&mut self) {
		let changed = self.current_scroll_top != 0
			|| self.following_end != (self.follow_end && self.content_height <= self.current_viewport_height);
		self.current_scroll_top = 0;
		self.following_end = self.follow_end && self.content_height <= self.current_viewport_height;
		self.follow_suppressed_at_end = false;
		if changed {
			self.resize_anchor = None;
			self.mark_scrollbar_activity();
			self.request_render();
		}
	}

	pub fn scroll_to_end(&mut self) {
		let next = (self.content_height - self.current_viewport_height).max(0);
		let changed = self.current_scroll_top != next || self.following_end != self.follow_end;
		self.current_scroll_top = next;
		self.following_end = self.follow_end;
		self.follow_suppressed_at_end = false;
		if changed {
			self.resize_anchor = None;
			self.mark_scrollbar_activity();
			self.request_render();
		}
	}

	pub fn update_layout(&mut self, content_height: i64, viewport_height: i64, request_render: impl Fn() + 'static) {
		self.content_height = content_height.max(0);
		self.current_viewport_height = viewport_height.max(0);
		self.request_render_callback = Some(Rc::new(request_render));
		let previous_content = self.content_lines.clone();
		let rendered = self.last_render.clone();
		let content = rendered.filter(|lines| lines.lines.len() as i64 == self.content_height);
		let max_scroll_top = (self.content_height - self.current_viewport_height).max(0);
		let mut anchor: Option<ChildLinesAnchor> = None;
		if self.following_end {
			self.current_scroll_top = max_scroll_top;
		} else {
			let mut scroll_top = self.current_scroll_top;
			if let (Some(content), Some(previous_content)) = (&content, &previous_content)
				&& content.width != previous_content.width
			{
				anchor = self
					.resize_anchor
					.or_else(|| previous_content.anchor_at(scroll_top.max(0) as usize));
				let row = anchor.and_then(|anchor| content.row_of(anchor));
				match row {
					Some(row) => scroll_top = row as i64,
					None => anchor = None,
				}
			}
			self.current_scroll_top = scroll_top.clamp(0, max_scroll_top);
			if anchor.is_some() && self.current_scroll_top == max_scroll_top {
				self.follow_suppressed_at_end = true;
			}
		}
		if self.current_scroll_top < max_scroll_top {
			self.follow_suppressed_at_end = false;
		}
		if self.follow_end && self.current_scroll_top == max_scroll_top && !self.follow_suppressed_at_end {
			self.following_end = true;
		}
		if self.following_end {
			self.content_lines = None;
			self.resize_anchor = None;
		} else {
			let content_changed = match (&content, &previous_content) {
				(Some(content), Some(previous)) => content.width != previous.width || content.lines != previous.lines,
				_ => true,
			};
			self.content_lines = content;
			if let Some(anchor) = anchor {
				self.resize_anchor = Some(anchor);
			} else if content_changed {
				self.resize_anchor = None;
			}
		}
		if self.content_height <= self.current_viewport_height {
			self.hide_transient_scrollbar();
		}
	}
}

pub struct ScrollView {
	child: Box<dyn Component>,
	state: Rc<RefCell<ScrollViewState>>,
}

impl ScrollView {
	pub fn new(component: Box<dyn Component>, options: ScrollViewOptions) -> Self {
		Self::from_state(component, Rc::new(RefCell::new(ScrollViewState::new(options))))
	}

	pub fn from_state(component: Box<dyn Component>, state: Rc<RefCell<ScrollViewState>>) -> Self {
		Self {
			child: component,
			state,
		}
	}

	pub fn state_handle(&self) -> Rc<RefCell<ScrollViewState>> {
		self.state.clone()
	}

	pub fn child_mut(&mut self) -> &mut dyn Component {
		self.child.as_mut()
	}

	pub fn scroll_top(&self) -> i64 {
		self.state.borrow().scroll_top()
	}
	pub fn is_following_end(&self) -> bool {
		self.state.borrow().is_following_end()
	}
	pub fn viewport_height(&self) -> i64 {
		self.state.borrow().viewport_height()
	}
	pub fn scrollbar(&self) -> ScrollViewScrollbar {
		self.state.borrow().scrollbar()
	}
	pub fn is_scrollbar_visible(&self) -> bool {
		self.state.borrow().is_scrollbar_visible()
	}
	pub fn is_scrollbar_active(&self) -> bool {
		self.state.borrow().is_scrollbar_active()
	}
	pub fn primary(&self) -> bool {
		self.state.borrow().primary
	}
	pub fn overscroll(&self) -> ScrollViewOverscroll {
		self.state.borrow().overscroll()
	}
	pub fn child(&self) -> &dyn Component {
		self.child.as_ref()
	}
	pub fn scrollbar_track_style(&self, text: &str) -> String {
		self.state.borrow().scrollbar_track_style(text)
	}
	pub fn scrollbar_thumb_style(&self, text: &str) -> String {
		self.state.borrow().scrollbar_thumb_style(text)
	}
	pub fn scrollbar_hide_delay_ms(&self) -> u64 {
		self.state.borrow().scrollbar_hide_delay_ms()
	}
	pub fn is_scrollbar_hide_pending(&self) -> bool {
		self.state.borrow().is_scrollbar_hide_pending()
	}
	pub fn set_scrollbar(&mut self, scrollbar: ScrollViewScrollbar) {
		self.state.borrow_mut().set_scrollbar(scrollbar);
	}
	pub fn get_content_width(&self, width: usize) -> usize {
		self.state.borrow().get_content_width(width)
	}
	pub fn handle_scrollbar_hide_timeout(&mut self) {
		self.state.borrow_mut().handle_scrollbar_hide_timeout();
	}
	pub fn set_scrollbar_active(&mut self, active: bool) {
		self.state.borrow_mut().set_scrollbar_active(active);
	}
	pub fn scroll_to(&mut self, scroll_top: i64, options: ScrollViewScrollToOptions) {
		self.state.borrow_mut().scroll_to(scroll_top, options);
	}
	pub fn scroll_by(&mut self, lines: i64) -> i64 {
		self.state.borrow_mut().scroll_by(lines)
	}
	pub fn scroll_to_start(&mut self) {
		self.state.borrow_mut().scroll_to_start();
	}
	pub fn scroll_to_end(&mut self) {
		self.state.borrow_mut().scroll_to_end();
	}
	pub fn update_layout(&mut self, content_height: i64, viewport_height: i64, request_render: impl Fn() + 'static) {
		self.state
			.borrow_mut()
			.update_layout(content_height, viewport_height, request_render);
	}
}

impl crate::layout_node::LayoutComponent for ScrollView {}

impl Component for ScrollView {
	fn layout_node_kind(&self) -> Option<crate::layout_node::LayoutNodeKind> {
		Some(crate::layout_node::LayoutNodeKind::Scroll)
	}

	fn render(&mut self, width: usize) -> Vec<String> {
		let content_width = self.state.borrow().get_content_width(width);
		let lines = self.child.render(content_width);
		self.state.borrow_mut().last_render = Some(ChildLines {
			width: content_width,
			lines: lines.clone(),
		});
		if content_width == width {
			lines
		} else {
			lines
				.iter()
				.map(|line| {
					let _ = visible_width(line);
					format!("{} ", line)
				})
				.collect()
		}
	}

	fn invalidate(&mut self) {
		self.child.invalidate();
	}

	fn find_child_by_id(&mut self, id: usize) -> Option<&mut dyn Component> {
		find_component_mut(self.child.as_mut(), id)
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
		let safe_width = width.max(1);
		let state = self.state.clone();
		let previous_scroll_top = state.borrow().scroll_top();
		let content_width = state.borrow().get_content_width(safe_width as usize) as i64;
		let mut child_box = layout_component(
			ctx,
			self.child.as_mut(),
			x,
			y - previous_scroll_top,
			content_width,
			None,
			clip,
		);
		let content_height = child_box.rect.height;
		let viewport_height = height.map(|h| h.max(0)).unwrap_or(content_height);
		let lines = render_cached(ctx, self.child.as_mut(), content_width);
		{
			let mut state_mut = state.borrow_mut();
			state_mut.last_render = Some(ChildLines {
				width: content_width.max(1) as usize,
				lines: lines.clone(),
			});
			let request = ctx.request_render.clone();
			state_mut.update_layout(content_height, viewport_height, move || request());
		}
		let new_scroll_top = state.borrow().scroll_top();
		let delta = previous_scroll_top - new_scroll_top;
		translate_box(&mut child_box, delta);
		if state.borrow().primary || ctx.primary_scroll_state.is_none() {
			ctx.primary_scroll_state = Some(state.clone());
		}
		let rect = LayoutRect {
			x,
			y,
			width: safe_width,
			height: viewport_height,
		};
		let child_clip = intersect(clip, rect);
		update_clips(&mut child_box, child_clip);
		let component_id = self as *const Self as usize;
		Some(LayoutBox {
			component_id,
			rect,
			clip: child_clip,
			children: vec![child_box],
			lines: None,
			line_offset: 0,
			scroll_state: Some(state),
			scroll_content_lines: Some(lines),
			layer: 0,
		})
	}
}

fn translate_box(boxed: &mut LayoutBox, delta: i64) {
	if delta == 0 {
		return;
	}
	boxed.rect.y += delta;
	for child in &mut boxed.children {
		translate_box(child, delta);
	}
}

#[cfg(test)]
mod tests {
	use super::*;
	use crate::components::text::Text;

	/// Render `view` at `width`, then lay it out as `renderLayoutFrame` would.
	fn layout_frame(view: &mut ScrollView, width: usize, height: i64) {
		let lines = view.render(width);
		view.update_layout(lines.len() as i64, height, Box::new(|| {}));
	}

	fn top_line(view: &mut ScrollView, width: usize, height: i64) -> String {
		layout_frame(view, width, height);
		let lines = view.render(width);
		let top = view.scroll_top().max(0) as usize;
		lines
			.get(top)
			.map(|line| line.trim_end().to_string())
			.unwrap_or_default()
	}

	/// Rows occupied by `messages[..index]` when each is a `Text` at `width`.
	fn row_of(messages: &[String], width: usize, index: usize) -> i64 {
		messages[..index]
			.iter()
			.map(|message| Text::with_padding(message.clone(), 0, 0).render(width).len() as i64)
			.sum()
	}

	#[test]
	fn tracks_follow_end_state_and_returns_unused_scroll_delta() {
		let mut view = ScrollView::new(
			Box::new(Text::with_padding("1\n2\n3\n4\n5\n6", 0, 0)),
			ScrollViewOptions {
				follow: ScrollViewFollow::End,
				primary: true,
				..Default::default()
			},
		);
		layout_frame(&mut view, 10, 3);
		assert_eq!(view.scroll_top(), 3);
		assert!(view.is_following_end());

		assert_eq!(view.scroll_by(-2), 0);
		assert_eq!(view.scroll_top(), 1);
		assert!(!view.is_following_end());
		assert_eq!(view.scroll_by(-3), -2);
		assert_eq!(view.scroll_top(), 0);
		assert_eq!(view.scroll_by(10), 7);
		assert_eq!(view.scroll_top(), 3);
		assert!(view.is_following_end());
	}

	#[test]
	fn keeps_the_top_message_in_view_when_the_width_changes() {
		let words = "one two three four five six seven eight nine ten";
		let messages: Vec<String> = (1..=10).map(|index| format!("message {} {}", index, words)).collect();
		let mut child = crate::tui::Container::new();
		for message in &messages {
			child.add_child(Box::new(Text::with_padding(message, 0, 0)));
		}
		let mut view = ScrollView::new(
			Box::new(child),
			ScrollViewOptions {
				follow: ScrollViewFollow::End,
				primary: true,
				..Default::default()
			},
		);
		top_line(&mut view, 30, 4);
		view.scroll_to(row_of(&messages, 30, 3), ScrollViewScrollToOptions::default());
		assert_eq!(top_line(&mut view, 30, 4), "message 4 one two three four");
		assert_eq!(top_line(&mut view, 15, 4), "message 4 one");
		assert_eq!(
			top_line(&mut view, 60, 4),
			"message 4 one two three four five six seven eight nine ten"
		);
		assert!(!view.is_following_end());

		top_line(&mut view, 15, 4);
		view.scroll_to(row_of(&messages, 15, 2) + 2, ScrollViewScrollToOptions::default());
		assert_eq!(top_line(&mut view, 15, 4), "five six seven");
		assert_eq!(top_line(&mut view, 30, 4), "five six seven eight nine ten");
		assert_eq!(top_line(&mut view, 15, 4), "five six seven");
	}

	#[test]
	fn finds_the_top_row_inside_a_message_by_the_text_above_it() {
		let long = "alpha bravo charlie delta echo foxtrot golf hotel india juliet kilo lima mike";
		let mut child = crate::tui::Container::new();
		child.add_child(Box::new(Text::with_padding(format!("a\nb\nc\n{}", long), 0, 0)));
		for index in 2..8 {
			child.add_child(Box::new(Text::with_padding(
				format!("message {} one two three four five six seven eight nine ten", index),
				0,
				0,
			)));
		}
		let mut view = ScrollView::new(
			Box::new(child),
			ScrollViewOptions {
				follow: ScrollViewFollow::End,
				primary: true,
				..Default::default()
			},
		);
		top_line(&mut view, 30, 4);
		view.scroll_to(4, ScrollViewScrollToOptions::default());
		assert_eq!(top_line(&mut view, 30, 4), "foxtrot golf hotel india");
		assert_eq!(top_line(&mut view, 15, 4), "echo foxtrot");
		assert_eq!(top_line(&mut view, 30, 4), "foxtrot golf hotel india");
	}

	#[test]
	fn does_not_follow_the_end_after_a_resize_reaches_it() {
		let words = "one two three four five six seven eight nine ten";
		let messages: Vec<String> = (1..5).map(|index| format!("message {} {}", index, words)).collect();
		let mut child = crate::tui::Container::new();
		for message in &messages {
			child.add_child(Box::new(Text::with_padding(message, 0, 0)));
		}
		let mut view = ScrollView::new(
			Box::new(child),
			ScrollViewOptions {
				follow: ScrollViewFollow::End,
				primary: true,
				..Default::default()
			},
		);
		top_line(&mut view, 15, 4);
		view.scroll_to(row_of(&messages, 15, 2), ScrollViewScrollToOptions::default());
		assert_eq!(top_line(&mut view, 15, 4), "message 3 one");
		top_line(&mut view, 60, 4);
		assert!(!view.is_following_end());
		assert_eq!(top_line(&mut view, 15, 4), "message 3 one");
	}

	#[test]
	fn reserves_a_column_when_the_scrollbar_is_always_visible() {
		let mut view = ScrollView::new(
			Box::new(Text::with_padding("abc", 0, 0)),
			ScrollViewOptions {
				scrollbar: ScrollViewScrollbar::Always,
				..Default::default()
			},
		);
		let lines = view.render(10);
		assert_eq!(visible_width(&lines[0]), 10);
		assert!(lines[0].ends_with(' '));
	}
}
