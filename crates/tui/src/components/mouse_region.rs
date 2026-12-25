//! Port of `packages/tui/src/components/mouse-region.ts`.

use crate::tui::{Component, TuiMouseEvent, TuiMouseEventResult};

pub type MouseRegionHandler = Box<dyn FnMut(&TuiMouseEvent) -> Option<TuiMouseEventResult>>;

/// `dispatchMouseEvent` from `tui.ts`: a component's result counts only when it handled, captured
/// or asked for focus; the returned result is marked handled.
fn dispatch_mouse_event(component: &mut dyn Component, event: &TuiMouseEvent) -> Option<TuiMouseEventResult> {
	let result = component.handle_mouse(event)?;
	if !result.handled && !result.capture && !result.focus {
		return None;
	}
	Some(TuiMouseEventResult {
		handled: true,
		..result
	})
}

/// Adds mouse handling to an existing component without changing its rendering.
pub struct MouseRegion {
	child: Box<dyn Component>,
	on_mouse: MouseRegionHandler,
}

impl MouseRegion {
	pub fn new(child: Box<dyn Component>, on_mouse: MouseRegionHandler) -> Self {
		Self { child, on_mouse }
	}

	pub fn child(&self) -> &dyn Component {
		self.child.as_ref()
	}

	pub fn child_mut(&mut self) -> &mut dyn Component {
		self.child.as_mut()
	}
}

impl Component for MouseRegion {
	fn render(&mut self, width: usize) -> Vec<String> {
		self.child.render(width)
	}

	fn handle_mouse(&mut self, event: &TuiMouseEvent) -> Option<TuiMouseEventResult> {
		match dispatch_mouse_event(self.child.as_mut(), event) {
			Some(result) => Some(result),
			None => (self.on_mouse)(event),
		}
	}

	fn handle_input(&mut self, data: &str) {
		self.child.handle_input(data);
	}

	fn captures_viewport_input(&self) -> bool {
		self.child.captures_viewport_input()
	}

	fn invalidate(&mut self) {
		self.child.invalidate();
	}
}

#[cfg(test)]
mod tests {
	use super::*;
	use crate::components::text::Text;
	use crate::tui::{TuiMouseButton, TuiMouseEventType};

	fn event() -> TuiMouseEvent {
		TuiMouseEvent {
			event_type: TuiMouseEventType::Click,
			button: TuiMouseButton::Left,
			x: 0,
			y: 0,
			screen_x: 0,
			screen_y: 0,
			width: 80,
			height: 10,
			shift: false,
			alt: false,
			ctrl: false,
			wheel_delta: None,
			click_count: Some(1),
		}
	}

	#[test]
	fn falls_back_to_the_handler_when_the_child_ignores_the_event() {
		let calls = std::rc::Rc::new(std::cell::Cell::new(0));
		let captured = calls.clone();
		let mut region = MouseRegion::new(
			Box::new(Text::new("target")),
			Box::new(move |_| {
				captured.set(captured.get() + 1);
				Some(TuiMouseEventResult::handled())
			}),
		);
		let result = region.handle_mouse(&event()).expect("handler result");
		assert!(result.handled);
		assert_eq!(calls.get(), 1);
	}

	#[test]
	fn renders_the_child_and_delegates_invalidation() {
		let mut region = MouseRegion::new(Box::new(Text::with_padding("hello", 0, 0)), Box::new(|_| None));
		assert_eq!(region.render(10), vec!["hello     ".to_string()]);
		region.invalidate();
	}
}
