//! Port of `packages/coding-agent/src/modes/interactive/components/themed-text.ts`.

use rusty_tui::components::text::Text;
use rusty_tui::tui::Component;

/// Text whose content applies theme colors, rebuilt from `build` after every invalidation.
pub struct ThemedText {
	text: Text,
	build: Box<dyn Fn() -> String>,
	stale: bool,
}

impl ThemedText {
	pub fn new(build: Box<dyn Fn() -> String>, padding_x: usize, padding_y: usize) -> Self {
		Self {
			text: Text::with_padding("", padding_x, padding_y),
			build,
			stale: true,
		}
	}
}

impl Component for ThemedText {
	fn invalidate(&mut self) {
		self.text.invalidate();
		self.stale = true;
	}

	fn render(&mut self, width: usize) -> Vec<String> {
		if self.stale {
			self.stale = false;
			self.text.set_text((self.build)());
		}
		self.text.render(width)
	}

	fn handle_mouse(&mut self, event: &rusty_tui::tui::TuiMouseEvent) -> Option<rusty_tui::tui::TuiMouseEventResult> {
		self.text.handle_mouse(event)
	}

	fn handle_input(&mut self, data: &str) {
		self.text.handle_input(data);
	}
}
