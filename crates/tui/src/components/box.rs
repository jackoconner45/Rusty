//! Port of `packages/tui/src/components/box.ts`.

use crate::tui::{Component, TuiMouseEvent, TuiMouseEventResult};
use crate::utils::visible_width;
use std::boxed::Box as StdBox;

pub type BgFn = StdBox<dyn Fn(&str) -> String>;

/// Box component - a container that applies padding and background to all children.
pub struct Box {
	children: Vec<StdBox<dyn Component>>,
	padding_x: usize,
	padding_y: usize,
	bg_fn: Option<BgFn>,
	cached_width: Option<usize>,
	cached_child_lines: Option<Vec<String>>,
	cached_output: Option<Vec<String>>,
}

impl Box {
	pub fn new(padding_x: usize, padding_y: usize) -> Self {
		Self {
			children: Vec::new(),
			padding_x,
			padding_y,
			bg_fn: None,
			cached_width: None,
			cached_child_lines: None,
			cached_output: None,
		}
	}

	pub fn with_bg(padding_x: usize, padding_y: usize, bg_fn: BgFn) -> Self {
		Self {
			children: Vec::new(),
			padding_x,
			padding_y,
			bg_fn: Some(bg_fn),
			cached_width: None,
			cached_child_lines: None,
			cached_output: None,
		}
	}

	fn clear_cache(&mut self) {
		self.cached_width = None;
		self.cached_child_lines = None;
		self.cached_output = None;
	}

	pub fn add_child(&mut self, component: StdBox<dyn Component>) {
		self.children.push(component);
		self.clear_cache();
	}

	pub fn remove_child(&mut self, component: &dyn Component) {
		let ptr = component as *const dyn Component;
		if let Some(index) = self.children.iter().position(|child| {
			let child_ptr = child.as_ref() as *const dyn Component;
			std::ptr::eq(child_ptr, ptr)
		}) {
			self.children.remove(index);
		}
		self.clear_cache();
	}

	pub fn clear(&mut self) {
		self.children.clear();
		self.clear_cache();
	}

	pub fn set_bg_fn(&mut self, bg_fn: Option<BgFn>) {
		self.bg_fn = bg_fn;
		self.clear_cache();
	}

	pub fn set_padding_x(&mut self, padding_x: usize) {
		self.padding_x = padding_x;
		self.clear_cache();
	}

	fn apply_bg(&self, line: &str, width: usize) -> String {
		let vis_len = visible_width(line);
		let pad_needed = width.saturating_sub(vis_len);
		let padded = format!("{}{}", line, " ".repeat(pad_needed));
		match &self.bg_fn {
			Some(bg_fn) => bg_fn(&padded),
			None => padded,
		}
	}
}

impl Component for Box {
	fn invalidate(&mut self) {
		for child in &mut self.children {
			child.invalidate();
		}
		self.clear_cache();
	}

	fn handle_mouse(&mut self, event: &TuiMouseEvent) -> Option<TuiMouseEventResult> {
		let content_width = 1.max(event.width - self.padding_x as i32 * 2);
		let content_y = event.y - self.padding_y as i32;
		let content_x = event.x - self.padding_x as i32;
		if content_y < 0 || content_x < 0 || content_x >= content_width {
			return None;
		}
		let mut child_y = 0i32;
		for child in &mut self.children {
			let height = child.render(content_width.max(1) as usize).len() as i32;
			if content_y >= child_y && content_y < child_y + height {
				let mut local = event.clone();
				local.x = content_x;
				local.y = content_y - child_y;
				local.width = content_width;
				local.height = height;
				return child.handle_mouse(&local);
			}
			child_y += height;
		}
		None
	}

	fn render(&mut self, width: usize) -> Vec<String> {
		if self.children.is_empty() {
			return Vec::new();
		}

		let content_width = 1.max(width.saturating_sub(self.padding_x * 2));
		let mut child_lines: Vec<String> = Vec::new();
		for child in &mut self.children {
			child_lines.extend(child.render(content_width));
		}
		if child_lines.is_empty() {
			return Vec::new();
		}
		if self.cached_width == Some(width)
			&& self.cached_child_lines.as_ref() == Some(&child_lines)
			&& let Some(output) = &self.cached_output
		{
			return output.clone();
		}

		let left_pad = " ".repeat(self.padding_x);
		let mut result: Vec<String> = Vec::new();
		for _ in 0..self.padding_y {
			result.push(self.apply_bg("", width));
		}
		for line in &child_lines {
			result.push(self.apply_bg(&format!("{}{}", left_pad, line), width));
		}
		for _ in 0..self.padding_y {
			result.push(self.apply_bg("", width));
		}
		self.cached_width = Some(width);
		self.cached_child_lines = Some(child_lines);
		self.cached_output = Some(result.clone());
		result
	}
}

#[cfg(test)]
mod tests {
	use super::*;
	use crate::components::Text;

	#[test]
	fn pads_and_offsets() {
		let mut b = Box::new(1, 0);
		b.add_child(std::boxed::Box::new(Text::with_padding("boxed", 0, 0)));
		let lines = b.render(20);
		assert_eq!(lines.len(), 1);
		assert_eq!(visible_width(&lines[0]), 20);
		assert!(lines[0].starts_with(" boxed"));
	}

	#[test]
	fn empty_children_render_nothing() {
		let mut b = Box::new(1, 1);
		assert!(b.render(10).is_empty());
	}
}
