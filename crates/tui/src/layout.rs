//! Port of `packages/tui/src/layout.ts`: viewport layout, painting, scrollbar geometry, hit tests.

use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;

use crate::components::scroll_view::{ScrollViewScrollbar, ScrollViewState};
use crate::terminal_image::{crop_kitty_image_line, get_kitty_image_metadata, get_max_kitty_image_rows, is_image_line};
use crate::tui::{CURSOR_MARKER, Component, composite_tui_line};
use crate::utils::{
	extract_ansi_code, get_active_background_ansi, get_grapheme_cell_range, slice_by_column, visible_width,
};

const OSC133_ZONE_PREFIX: &str = "\x1b]133;";

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct LayoutRect {
	pub x: i64,
	pub y: i64,
	pub width: i64,
	pub height: i64,
}

#[derive(Debug, Clone)]
pub struct LayoutBox {
	pub component_id: usize,
	pub rect: LayoutRect,
	pub clip: LayoutRect,
	pub children: Vec<LayoutBox>,
	pub lines: Option<Vec<String>>,
	pub line_offset: usize,
	pub scroll_state: Option<Rc<RefCell<ScrollViewState>>>,
	pub scroll_content_lines: Option<Vec<String>>,
	pub layer: usize,
}

pub type LayoutRenderCache = HashMap<usize, HashMap<usize, Vec<String>>>;

pub struct LayoutFrame {
	pub root: LayoutBox,
	pub width: usize,
	pub height: usize,
	pub lines: Vec<String>,
	pub primary_scroll_state: Option<Rc<RefCell<ScrollViewState>>>,
	pub render_cache: LayoutRenderCache,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct ScrollbarGeometry {
	pub column: i64,
	pub track_top: i64,
	pub track_height: i64,
	pub thumb_top: i64,
	pub thumb_height: i64,
	pub max_scroll_top: i64,
}

pub struct LayoutContext {
	pub viewport: crate::components::stack::LayoutViewport,
	pub render_cache: LayoutRenderCache,
	pub reusable_output: Option<LayoutRenderCache>,
	pub request_render: Rc<dyn Fn()>,
	pub primary_scroll_state: Option<Rc<RefCell<ScrollViewState>>>,
}

pub fn intersect(a: LayoutRect, b: LayoutRect) -> LayoutRect {
	let x = a.x.max(b.x);
	let y = a.y.max(b.y);
	let right = (a.x + a.width).min(b.x + b.width);
	let bottom = (a.y + a.height).min(b.y + b.height);
	LayoutRect {
		x,
		y,
		width: (right - x).max(0),
		height: (bottom - y).max(0),
	}
}

fn box_component_id(component: &dyn Component) -> usize {
	let ptr: *const dyn Component = component;
	ptr as *const () as usize
}

fn render_cached_into(ctx: &mut LayoutContext, component: &mut dyn Component, width: i64) -> Vec<String> {
	let safe_width = width.max(1) as usize;
	let id = box_component_id(component);
	if let Some(lines) = ctx.render_cache.get(&id).and_then(|widths| widths.get(&safe_width)) {
		return lines.clone();
	}
	let reused = ctx
		.reusable_output
		.as_ref()
		.and_then(|cache| cache.get(&id))
		.and_then(|widths| widths.get(&safe_width))
		.cloned();
	let lines = match reused {
		Some(lines) => lines,
		None => component.render(safe_width),
	};
	ctx.render_cache
		.entry(id)
		.or_default()
		.insert(safe_width, lines.clone());
	lines
}

pub fn render_cached(ctx: &mut LayoutContext, component: &mut dyn Component, width: i64) -> Vec<String> {
	render_cached_into(ctx, component, width)
}

pub fn measure_height(ctx: &mut LayoutContext, component: &mut dyn Component, width: i64) -> i64 {
	render_cached(ctx, component, width).len() as i64
}

pub fn measure_width(ctx: &mut LayoutContext, component: &mut dyn Component, width: i64) -> i64 {
	render_cached(ctx, component, width)
		.iter()
		.map(|line| visible_width(line) as i64)
		.max()
		.unwrap_or(0)
}

pub fn update_clips(boxed: &mut LayoutBox, parent_clip: LayoutRect) {
	boxed.clip = intersect(parent_clip, boxed.rect);
	for child in &mut boxed.children {
		update_clips(child, boxed.clip);
	}
}

pub fn translate_box(boxed: &mut LayoutBox, delta_y: i64) {
	if delta_y == 0 {
		return;
	}
	boxed.rect.y += delta_y;
	for child in &mut boxed.children {
		translate_box(child, delta_y);
	}
}

pub fn layout_component(
	ctx: &mut LayoutContext,
	component: &mut dyn Component,
	x: i64,
	y: i64,
	width: i64,
	height: Option<i64>,
	clip: LayoutRect,
) -> LayoutBox {
	let safe_width = width.max(1);
	if let Some(boxed) = component.layout_override(ctx, x, y, width, height, clip) {
		return boxed;
	}
	let lines = render_cached(ctx, component, safe_width);
	let allocated_height = match height {
		None => lines.len() as i64,
		Some(height) => height.max(0),
	};
	let mut line_offset = 0usize;
	if lines.len() as i64 > allocated_height
		&& allocated_height > 0
		&& let Some(cursor_line) = lines.iter().position(|line| line.contains(CURSOR_MARKER))
		&& cursor_line as i64 >= allocated_height
	{
		line_offset = cursor_line - allocated_height as usize + 1;
	}
	let rect = LayoutRect {
		x,
		y,
		width: safe_width,
		height: allocated_height,
	};
	LayoutBox {
		component_id: box_component_id(component),
		rect,
		clip: intersect(clip, rect),
		children: Vec::new(),
		lines: Some(lines),
		line_offset,
		scroll_state: None,
		scroll_content_lines: None,
		layer: 0,
	}
}

fn strip_osc133_zone_prefix(line: &str) -> String {
	let mut rest = line;
	loop {
		if !rest.starts_with(OSC133_ZONE_PREFIX) {
			break;
		}
		let after = &rest[OSC133_ZONE_PREFIX.len()..];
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

pub fn get_scrollbar_geometry(boxed: &LayoutBox, include_hidden_auto: bool) -> Option<ScrollbarGeometry> {
	let scroll_state = boxed.scroll_state.as_ref()?;
	if boxed.rect.width <= 0 || boxed.rect.height <= 0 {
		return None;
	}
	let state = scroll_state.borrow();
	let content_height = boxed
		.children
		.first()
		.map(|child| child.rect.height)
		.or_else(|| boxed.scroll_content_lines.as_ref().map(|lines| lines.len() as i64))
		.unwrap_or(0);
	let track_height = boxed.rect.height;
	let can_reveal_hidden_auto =
		include_hidden_auto && state.scrollbar() == ScrollViewScrollbar::Auto && content_height > track_height;
	if !state.is_scrollbar_visible() && !can_reveal_hidden_auto {
		return None;
	}
	let min_thumb_height = 2_i64.min(track_height);
	let proportional = if content_height > 0 {
		((track_height * track_height) as f64 / content_height as f64).round() as i64
	} else {
		track_height
	};
	let thumb_height = min_thumb_height.max(track_height.min(proportional));
	let max_scroll_top = (content_height - track_height).max(0);
	let max_thumb_top = track_height - thumb_height;
	let thumb_offset = if max_scroll_top == 0 {
		0
	} else {
		((state.scroll_top() as f64 / max_scroll_top as f64) * max_thumb_top as f64).round() as i64
	};
	let column = boxed.rect.x + boxed.rect.width - 1;
	if column < boxed.clip.x || column >= boxed.clip.x + boxed.clip.width {
		return None;
	}
	Some(ScrollbarGeometry {
		column,
		track_top: boxed.rect.y,
		track_height,
		thumb_top: boxed.rect.y + thumb_offset,
		thumb_height,
		max_scroll_top,
	})
}

fn replace_scrollbar_cell(
	line: &str,
	column: i64,
	total_width: i64,
	replacement: &str,
	preserve_target_background: bool,
) -> String {
	if is_image_line(line) {
		return line.to_string();
	}
	let column = column.max(0) as usize;
	let total_width = total_width.max(0) as usize;
	let grapheme_range = get_grapheme_cell_range(line, column);
	let start = grapheme_range.as_ref().map(|r| r.start).unwrap_or(column);
	let end = grapheme_range.as_ref().map(|r| r.end).unwrap_or(column + 1);
	let before = slice_by_column(line, 0, start, true);
	let target = slice_by_column(line, start, end.saturating_sub(start), true);
	let after = slice_by_column(line, end, total_width.saturating_sub(end), true);
	let mut target_prefix = String::new();
	let mut target_index = 0usize;
	while target_index < target.len() {
		let Some((code, length)) = extract_ansi_code(&target, target_index) else {
			break;
		};
		target_prefix.push_str(&code);
		target_index += length;
	}
	let before_padding = " ".repeat(start.saturating_sub(visible_width(&before)));
	let cell_padding_before = " ".repeat(column.saturating_sub(start));
	let cell_padding_after = " ".repeat(end.saturating_sub(column + 1));
	let target_style = format!(
		"\x1b[0m\x1b]8;;\x07{}",
		if preserve_target_background {
			get_active_background_ansi(&target_prefix)
		} else {
			String::new()
		}
	);
	format!(
		"{}{}{}{}{}{}{}",
		before, before_padding, target_style, cell_padding_before, replacement, cell_padding_after, after
	)
}

fn paint_scrollbar(boxed: &LayoutBox, screen: &mut [String], total_width: i64) {
	let Some(geometry) = get_scrollbar_geometry(boxed, false) else {
		return;
	};
	let Some(scroll_state) = &boxed.scroll_state else {
		return;
	};
	let state = scroll_state.borrow();
	for offset in 0..geometry.track_height {
		let row = geometry.track_top + offset;
		if row < boxed.clip.y || row >= boxed.clip.y + boxed.clip.height || row < 0 || row as usize >= screen.len() {
			continue;
		}
		let is_thumb = row >= geometry.thumb_top && row < geometry.thumb_top + geometry.thumb_height;
		let replacement = if is_thumb {
			state.scrollbar_thumb_style(if state.is_scrollbar_active() { "█" } else { "┃" })
		} else {
			state.scrollbar_track_style("│")
		};
		screen[row as usize] = replace_scrollbar_cell(
			&screen[row as usize],
			geometry.column,
			total_width,
			&replacement,
			state.scrollbar() != ScrollViewScrollbar::Always,
		);
	}
}

fn paint_box(boxed: &LayoutBox, screen: &mut [String], total_width: i64) {
	if let Some(lines) = &boxed.lines {
		let offset = boxed.line_offset as i64;
		let first_row = boxed.rect.y.max(boxed.clip.y).max(0);
		let last_row = (boxed.rect.y + boxed.rect.height)
			.min(boxed.clip.y + boxed.clip.height)
			.min(screen.len() as i64);
		for row in first_row..last_row {
			let source_index = offset + row - boxed.rect.y;
			if source_index < 0 || source_index as usize >= lines.len() {
				continue;
			}
			let mut line = strip_osc133_zone_prefix(&lines[source_index as usize]);
			if let Some(metadata) = get_kitty_image_metadata(&line) {
				let clip_bottom = screen.len().min((boxed.clip.y + boxed.clip.height) as usize) as i64;
				let visible_rows = (metadata.rows as i64).min(clip_bottom - row);
				if visible_rows < metadata.rows as i64 {
					line = crop_kitty_image_line(&line, 0, visible_rows);
				}
			}
			let row_index = row as usize;
			if boxed.rect.x == 0
				&& boxed.rect.width >= total_width
				&& (is_image_line(&line) || screen[row_index].is_empty())
			{
				screen[row_index] = line;
			} else {
				let base = screen[row_index].clone();
				screen[row_index] = composite_tui_line(
					&base,
					&line,
					boxed.rect.x as i32,
					boxed.rect.width as i32,
					total_width as i32,
				);
			}
		}
	}
	for child in &boxed.children {
		paint_box(child, screen, total_width);
	}
	if let Some(scroll_state) = &boxed.scroll_state
		&& let Some(scroll_content_lines) = &boxed.scroll_content_lines
		&& scroll_state.borrow().scroll_top() > 0
		&& boxed.rect.height > 0
	{
		let scroll_top = scroll_state.borrow().scroll_top();
		let min_row = (scroll_top - get_max_kitty_image_rows() as i64).max(0);
		for image_row in (min_row..scroll_top).rev() {
			if image_row as usize >= scroll_content_lines.len() {
				continue;
			}
			let image_line = &scroll_content_lines[image_row as usize];
			if !is_image_line(image_line) {
				continue;
			}
			let Some(metadata) = get_kitty_image_metadata(image_line) else {
				continue;
			};
			let hidden_rows = scroll_top - image_row;
			if hidden_rows < metadata.rows as i64 {
				let visible_rows = boxed.rect.height.min(metadata.rows as i64 - hidden_rows);
				let cropped = crop_kitty_image_line(image_line, hidden_rows, visible_rows);
				if boxed.rect.x == 0 && boxed.rect.width >= total_width && boxed.rect.y >= 0 {
					screen[boxed.rect.y as usize] = cropped;
				}
			}
			break;
		}
	}
	paint_scrollbar(boxed, screen, total_width);
}

pub fn render_layout_frame(
	root: &mut dyn Component,
	width: usize,
	height: usize,
	request_render: Rc<dyn Fn()>,
	reusable_output: Option<&LayoutRenderCache>,
) -> LayoutFrame {
	let safe_width = width.max(1) as i64;
	let safe_height = height.max(1) as i64;
	let context_render_cache = LayoutRenderCache::new();
	let mut ctx = LayoutContext {
		viewport: crate::components::stack::LayoutViewport {
			width: safe_width as usize,
			height: safe_height as usize,
		},
		render_cache: context_render_cache,
		reusable_output: reusable_output.cloned(),
		request_render,
		primary_scroll_state: None,
	};
	let clip = LayoutRect {
		x: 0,
		y: 0,
		width: safe_width,
		height: safe_height,
	};
	let root_box = layout_component(&mut ctx, root, 0, 0, safe_width, Some(safe_height), clip);
	let mut lines = vec![String::new(); safe_height as usize];
	paint_box(&root_box, &mut lines, safe_width);
	LayoutFrame {
		root: root_box,
		width: safe_width as usize,
		height: safe_height as usize,
		lines,
		primary_scroll_state: ctx.primary_scroll_state,
		render_cache: ctx.render_cache,
	}
}

fn contains_point(rect: LayoutRect, x: i64, y: i64) -> bool {
	x >= rect.x && x < rect.x + rect.width && y >= rect.y && y < rect.y + rect.height
}

pub fn get_layout_boxes_at(frame: &LayoutFrame, x: i64, y: i64) -> Vec<&LayoutBox> {
	let mut result: Vec<(&LayoutBox, usize)> = Vec::new();
	fn visit<'a>(boxed: &'a LayoutBox, x: i64, y: i64, depth: usize, result: &mut Vec<(&'a LayoutBox, usize)>) {
		if !contains_point(boxed.clip, x, y) {
			return;
		}
		result.push((boxed, depth));
		for child in &boxed.children {
			visit(child, x, y, depth + 1, result);
		}
	}
	visit(&frame.root, x, y, 0, &mut result);
	result.sort_by(|a, b| b.0.layer.cmp(&a.0.layer).then(b.1.cmp(&a.1)));
	result.into_iter().map(|(boxed, _)| boxed).collect()
}

pub fn get_scroll_view_box<'a>(
	frame: &'a LayoutFrame,
	scroll_state: &Rc<RefCell<ScrollViewState>>,
) -> Option<&'a LayoutBox> {
	fn visit<'a>(boxed: &'a LayoutBox, scroll_state: &Rc<RefCell<ScrollViewState>>) -> Option<&'a LayoutBox> {
		if let Some(state) = &boxed.scroll_state
			&& Rc::ptr_eq(state, scroll_state)
		{
			return Some(boxed);
		}
		for child in &boxed.children {
			if let Some(matched) = visit(child, scroll_state) {
				return Some(matched);
			}
		}
		None
	}
	visit(&frame.root, scroll_state)
}

pub fn get_scroll_views_at(frame: &LayoutFrame, x: i64, y: i64) -> Vec<Rc<RefCell<ScrollViewState>>> {
	let mut result: Vec<(Rc<RefCell<ScrollViewState>>, usize)> = Vec::new();
	fn visit(boxed: &LayoutBox, x: i64, y: i64, depth: usize, result: &mut Vec<(Rc<RefCell<ScrollViewState>>, usize)>) {
		if !contains_point(boxed.clip, x, y) {
			return;
		}
		if let Some(state) = &boxed.scroll_state
			&& contains_point(boxed.rect, x, y)
		{
			result.push((state.clone(), depth));
		}
		for child in &boxed.children {
			visit(child, x, y, depth + 1, result);
		}
	}
	visit(&frame.root, x, y, 0, &mut result);
	result.sort_by_key(|entry| std::cmp::Reverse(entry.1));
	result.into_iter().map(|(state, _)| state).collect()
}

/// Render a component into a layout frame for the given viewport (convenience wrapper).
pub fn compute_layout(component: &mut dyn Component, width: usize, height: usize) -> LayoutFrame {
	render_layout_frame(component, width, height, Rc::new(|| {}), None)
}

#[cfg(test)]
mod tests {
	use super::*;
	use crate::components::Text;
	use crate::components::h_stack::HStack;
	use crate::components::stack::{Basis, StackEntry, StackEntryOptions, StackOptions};
	use crate::components::v_stack::VStack;
	use std::rc::Rc;

	#[test]
	fn vstack_layout_allocates_and_paints() {
		let mut stack = VStack::default();
		let mut first = StackEntry::new(Box::new(Text::with_padding("one", 0, 0)));
		first.options.grow = 1.0;
		let second = StackEntry::new(Box::new(Text::with_padding("two", 0, 0)));
		stack.add_child_with_options(first.component, first.options);
		stack.add_child_with_options(second.component, second.options);
		let frame = render_layout_frame(&mut stack, 10, 4, Rc::new(|| {}), None);
		assert_eq!(frame.lines.len(), 4);
		assert!(frame.lines[0].trim_end().starts_with("one"));
		assert!(frame.lines.iter().any(|l| l.trim_end().starts_with("two")));
	}

	#[test]
	fn hstack_layout_composes_at_allocated_widths() {
		let mut stack = HStack::default();
		stack.add_child_with_options(
			Box::new(Text::with_padding("ab", 0, 0)),
			StackEntryOptions {
				basis: Basis::Fixed(2.0),
				..Default::default()
			},
		);
		stack.add_child_with_options(
			Box::new(Text::with_padding("cd", 0, 0)),
			StackEntryOptions {
				basis: Basis::Fixed(2.0),
				..Default::default()
			},
		);
		let frame = render_layout_frame(&mut stack, 6, 1, Rc::new(|| {}), None);
		let line = crate::utils::strip_terminal_sequences(&frame.lines[0]);
		assert!(line.starts_with("ab"), "{:?}", line);
		assert!(line.contains("cd"), "{:?}", line);
		let _ = StackOptions::default();
	}
}
