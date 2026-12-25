//! Port of `packages/tui/src/components/v-stack.ts`.

use crate::components::stack::{
	Basis, LayoutViewport, MAX_SAFE_INTEGER, StackEntry, StackEntryOptions, StackOptions, allocate_stack_sizes,
};
use crate::layout::{LayoutBox, LayoutContext, LayoutRect, intersect, layout_component, measure_height};
use crate::tui::Component;

pub struct VStack {
	entries: Vec<StackEntry>,
	gap: usize,
	align: crate::components::stack::StackAlign,
}

impl VStack {
	pub fn new() -> Self {
		Self {
			entries: Vec::new(),
			gap: 0,
			align: crate::components::stack::StackAlign::Stretch,
		}
	}

	pub fn with_gap(gap: usize) -> Self {
		Self {
			entries: Vec::new(),
			gap,
			align: crate::components::stack::StackAlign::Stretch,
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

	pub fn remove_last(&mut self) {
		self.entries.pop();
	}

	pub fn entries_mut(&mut self) -> &mut Vec<StackEntry> {
		&mut self.entries
	}

	pub fn gap(&self) -> usize {
		self.gap
	}

	pub fn align(&self) -> crate::components::stack::StackAlign {
		self.align
	}
}

impl Default for VStack {
	fn default() -> Self {
		Self::new()
	}
}

impl crate::layout_node::LayoutComponent for VStack {}

impl Component for VStack {
	fn layout_node_kind(&self) -> Option<crate::layout_node::LayoutNodeKind> {
		Some(crate::layout_node::LayoutNodeKind::VStack)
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
		let mut intrinsic_heights: Vec<f64> = Vec::with_capacity(visible_indices.len());
		for &index in &visible_indices {
			let entry = &mut self.entries[index];
			let basis = match entry.options.basis {
				Basis::Fixed(value) => value,
				Basis::Auto => measure_height(ctx, entry.component.as_mut(), safe_width) as f64,
			};
			intrinsic_heights.push(basis);
		}
		let entry_refs: Vec<&StackEntry> = visible_indices.iter().map(|&i| &self.entries[i]).collect();
		let sizes = allocate_stack_sizes(
			&entry_refs,
			&intrinsic_heights,
			height.map(|h| h as f64),
			self.gap as f64,
		);
		let gap_total = visible_indices.len().saturating_sub(1) as f64 * self.gap as f64;
		let natural_height: f64 = sizes.iter().sum::<f64>() + gap_total;
		let allocated_height = match height {
			None => natural_height.floor() as i64,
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
		let mut child_y = y;
		for (position, &index) in visible_indices.iter().enumerate() {
			let size = sizes[position].floor() as i64;
			let entry = &mut self.entries[index];
			let child = layout_component(
				ctx,
				entry.component.as_mut(),
				x,
				child_y,
				safe_width,
				Some(size),
				intersect(clip, rect),
			);
			children.push(child);
			child_y += size + self.gap as i64;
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
		let viewport = LayoutViewport {
			width: width.max(1),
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
		let mut rendered_lines: Vec<Vec<String>> = Vec::with_capacity(visible_indices.len());
		for &index in &visible_indices {
			rendered_lines.push(self.entries[index].component.render(viewport.width));
		}
		let entry_refs: Vec<&StackEntry> = visible_indices.iter().map(|&i| &self.entries[i]).collect();
		let intrinsic: Vec<f64> = rendered_lines.iter().map(|lines| lines.len() as f64).collect();
		let sizes = allocate_stack_sizes(&entry_refs, &intrinsic, None, self.gap as f64);

		let mut lines: Vec<String> = Vec::new();
		for (position, child_lines) in rendered_lines.iter().enumerate() {
			if position > 0 {
				for _ in 0..self.gap {
					lines.push(String::new());
				}
			}
			let size = sizes[position] as usize;
			for line in child_lines.iter().take(size) {
				lines.push(line.clone());
			}
			for _ in child_lines.len()..size {
				lines.push(String::new());
			}
		}
		lines
	}
}

#[cfg(test)]
mod tests {
	use super::*;
	use crate::components::Text;

	#[test]
	fn stacks_with_gap() {
		let mut stack = VStack::with_gap(1);
		stack.add_child(Box::new(Text::with_padding("a", 0, 0)));
		stack.add_child(Box::new(Text::with_padding("b", 0, 0)));
		let lines = stack.render(10);
		let trimmed: Vec<String> = lines.iter().map(|l| l.trim_end().to_string()).collect();
		assert_eq!(trimmed, vec!["a".to_string(), String::new(), "b".to_string()]);
	}
}
