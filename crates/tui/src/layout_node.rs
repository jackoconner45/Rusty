//! Port of `packages/tui/src/layout-node.ts` (node type definitions).

use crate::tui::Component;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct LayoutViewport {
	pub width: usize,
	pub height: usize,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StackAxis {
	VStack,
	HStack,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StackAlign {
	Stretch,
	Start,
	Center,
	End,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LayoutNodeKind {
	VStack,
	HStack,
	Scroll,
}

/// Components that expose a layout node (settled stack or scroll) implement this.
pub trait LayoutComponent: Component {}

/// The stack/scroll layout kind of a component, if it exposes one.
pub fn get_layout_node_kind(component: &dyn Component) -> Option<LayoutNodeKind> {
	component.layout_node_kind()
}

#[cfg(test)]
mod tests {
	use super::*;
	use crate::components::h_stack::HStack;
	use crate::components::scroll_view::{ScrollView, ScrollViewOptions};
	use crate::components::text::Text;
	use crate::components::v_stack::VStack;

	#[test]
	fn reports_stack_and_scroll_layout_kinds() {
		let stack = VStack::default();
		assert_eq!(get_layout_node_kind(&stack), Some(LayoutNodeKind::VStack));
		let stack = HStack::default();
		assert_eq!(get_layout_node_kind(&stack), Some(LayoutNodeKind::HStack));
		let scroll = ScrollView::new(Box::new(Text::new("x")), ScrollViewOptions::default());
		assert_eq!(get_layout_node_kind(&scroll), Some(LayoutNodeKind::Scroll));
		assert_eq!(get_layout_node_kind(&Text::new("x")), None);
	}
}
