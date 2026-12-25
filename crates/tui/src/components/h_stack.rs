//! Port of `packages/tui/src/components/h-stack.ts`.

use crate::components::stack::{
	Basis, LayoutViewport, MAX_SAFE_INTEGER, StackAlign, StackEntry, StackEntryOptions, StackOptions,
	allocate_stack_sizes,
};
use crate::layout::{LayoutBox, LayoutContext, LayoutRect, intersect, layout_component, measure_height, measure_width};
use crate::tui::{Component, composite_tui_line};
use crate::utils::visible_width;

pub struct HStack {
	entries: Vec<StackEntry>,
	gap: usize,
	align: StackAlign,
}

impl HStack {
	pub fn new() -> Self {
		Self {
			entries: Vec::new(),
			gap: 0,
			align: StackAlign::Stretch,
		}
	}

	pub fn with_gap(gap: usize) -> Self {
		Self {
			entries: Vec::new(),
			gap,
			align: StackAlign::Stretch,
		}
	}

	pub fn from_entries(entries: Vec<StackEntry>, options: StackOptions) -> Self {
		Self {
			entries,
			gap: options.gap,
			align: options.align,
		}
	}

	pub fn add_child(&mut self, component: Box<dyn Component>) {
		self.entries.push(StackEntry::new(component));
	}

	pub fn add_child_with_options(&mut self, component: Box<dyn Component>, options: StackEntryOptions) {
		self.entries.push(StackEntry::with_options(component, options));
	}

	pub fn entries_mut(&mut self) -> &mut Vec<StackEntry> {
		&mut self.entries
	}

	pub fn gap(&self) -> usize {
		self.gap
	}

	pub fn align(&self) -> StackAlign {
		self.align
	}
}

impl Default for HStack {
	fn default() -> Self {
		Self::new()
	}
}

impl crate::layout_node::LayoutComponent for HStack {}

impl Component for HStack {
	fn layout_node_kind(&self) -> Option<crate::layout_node::LayoutNodeKind> {
		Some(crate::layout_node::LayoutNodeKind::HStack)
	}

	fn invalidate(&mut self) {
		for entry in &mut self.entries {
			entry.component.invalidate();
		}
	}

	fn find_child_by_id(&mut self, id: usize) -> Option<&mut dyn Component> {
		for entry in &mut self.entries {
			if let Some(found) = crate::tui::find_component_mut(entry.component.as_mut(), id) {
				return Some(found);
			}
		}
		None
	}

	fn visit_children(&mut self, visitor: &mut dyn FnMut(&mut dyn Component)) {
		for entry in &mut self.entries {
			visitor(entry.component.as_mut());
		}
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
		let viewport = ctx.viewport;
		let visible_indices: Vec<usize> = self
			.entries
			.iter()
			.enumerate()
			.filter(|(_, entry)| match &entry.options.visible {
				Some(visible) => visible(&viewport),
				None => true,
			})
			.map(|(index, _)| index)
			.collect();
		let mut intrinsic_widths: Vec<f64> = Vec::with_capacity(visible_indices.len());
		for &index in &visible_indices {
			let entry = &mut self.entries[index];
			let basis = match entry.options.basis {
				Basis::Fixed(value) => value,
				Basis::Auto => measure_width(ctx, entry.component.as_mut(), safe_width) as f64,
			};
			intrinsic_widths.push(basis);
		}
		let entry_refs: Vec<&StackEntry> = visible_indices.iter().map(|&i| &self.entries[i]).collect();
		let widths = allocate_stack_sizes(&entry_refs, &intrinsic_widths, Some(safe_width as f64), self.gap as f64);
		let mut intrinsic_heights: Vec<f64> = Vec::with_capacity(visible_indices.len());
		for (position, &index) in visible_indices.iter().enumerate() {
			let entry = &mut self.entries[index];
			let child_width = widths[position].floor().max(1.0) as i64;
			intrinsic_heights.push(measure_height(ctx, entry.component.as_mut(), child_width) as f64);
		}
		let allocated_height = match height {
			None => intrinsic_heights.iter().cloned().fold(0.0, f64::max).floor() as i64,
			Some(h) => h.max(0),
		};
		let rect = LayoutRect {
			x,
			y,
			width: safe_width,
			height: allocated_height,
		};
		let component_id = self as *const Self as usize;
		let mut children = Vec::new();
		let mut child_x = x;
		for (position, &index) in visible_indices.iter().enumerate() {
			let child_width = widths[position].floor() as i64;
			let natural_child_height = intrinsic_heights[position].floor() as i64;
			let child_height = if self.align == StackAlign::Stretch {
				allocated_height
			} else {
				allocated_height.min(natural_child_height)
			};
			let mut child_y = y;
			if self.align == StackAlign::Center {
				child_y += (allocated_height - child_height) / 2;
			} else if self.align == StackAlign::End {
				child_y += allocated_height - child_height;
			}
			let entry = &mut self.entries[index];
			if child_width == 0 {
				let child_rect = LayoutRect {
					x: child_x,
					y: child_y,
					width: 0,
					height: child_height,
				};
				children.push(LayoutBox {
					component_id: entry.component.as_ref() as *const dyn Component as *const () as usize,
					rect: child_rect,
					clip: LayoutRect {
						x: child_x,
						y: child_y,
						width: 0,
						height: 0,
					},
					children: Vec::new(),
					lines: None,
					line_offset: 0,
					scroll_state: None,
					scroll_content_lines: None,
					layer: 0,
				});
			} else {
				children.push(layout_component(
					ctx,
					entry.component.as_mut(),
					child_x,
					child_y,
					child_width,
					Some(child_height),
					rect,
				));
			}
			child_x += child_width + self.gap as i64;
		}
		Some(LayoutBox {
			component_id,
			rect,
			clip: intersect(clip, rect),
			children,
			lines: None,
			line_offset: 0,
			scroll_state: None,
			scroll_content_lines: None,
			layer: 0,
		})
	}

	fn render(&mut self, width: usize) -> Vec<String> {
		let safe_width = width.max(1);
		let viewport = LayoutViewport {
			width: safe_width,
			height: MAX_SAFE_INTEGER as usize,
		};
		let mut visible_indices: Vec<usize> = Vec::new();
		for (index, entry) in self.entries.iter().enumerate() {
			let visible = match &entry.options.visible {
				Some(visible) => visible(&viewport),
				None => true,
			};
			if visible {
				visible_indices.push(index);
			}
		}
		if visible_indices.is_empty() {
			return Vec::new();
		}

		let mut intrinsic_widths: Vec<f64> = Vec::with_capacity(visible_indices.len());
		for &index in &visible_indices {
			let lines = self.entries[index].component.render(safe_width);
			let max = lines.iter().map(|line| visible_width(line)).max().unwrap_or(0);
			intrinsic_widths.push(max as f64);
		}
		let entry_refs: Vec<&StackEntry> = visible_indices.iter().map(|&i| &self.entries[i]).collect();
		let widths = allocate_stack_sizes(&entry_refs, &intrinsic_widths, Some(safe_width as f64), self.gap as f64);

		let mut rendered: Vec<Vec<String>> = Vec::with_capacity(visible_indices.len());
		for (position, &index) in visible_indices.iter().enumerate() {
			let child_width = widths[position] as usize;
			if child_width == 0 {
				rendered.push(Vec::new());
			} else {
				rendered.push(self.entries[index].component.render(child_width));
			}
		}

		let height = rendered.iter().map(|lines| lines.len()).max().unwrap_or(0);
		let mut result = vec![String::new(); height];
		let mut x: i32 = 0;
		for (position, lines) in rendered.iter().enumerate() {
			let child_width = widths[position] as i32;
			let offset = match self.align {
				StackAlign::Center => (height.saturating_sub(lines.len())) / 2,
				StackAlign::End => height.saturating_sub(lines.len()),
				_ => 0,
			};
			for (row, line) in lines.iter().enumerate() {
				let target = row + offset;
				if target >= result.len() {
					continue;
				}
				result[target] = composite_tui_line(&result[target], line, x, child_width, safe_width as i32);
			}
			x += child_width + self.gap as i32;
		}
		result
	}
}

#[cfg(test)]
mod tests {
	use super::*;
	use crate::components::Text;

	#[test]
	fn places_side_by_side() {
		let mut stack = HStack::with_gap(1);
		stack.add_child(Box::new(Text::with_padding("ab", 0, 0)));
		stack.add_child(Box::new(Text::with_padding("cd", 0, 0)));
		let lines = stack.render(10);
		assert_eq!(lines.len(), 1);
		let visible = crate::utils::strip_terminal_sequences(&lines[0]);
		assert!(visible.starts_with("ab"));
		assert!(visible.contains("cd"));
		assert_eq!(visible_width(&lines[0]), 10);
	}
}
