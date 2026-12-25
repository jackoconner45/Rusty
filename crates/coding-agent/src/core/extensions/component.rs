//! Rust `Component` wrapper around a JS extension component.

use std::sync::Arc;

use rusty_tui::tui::Component;

use super::runtime::ActorHandle;

/// A TUI component defined by extension JavaScript (`render(width)` / `handleInput(data)`).
pub struct JsComponent {
	actor: Arc<ActorHandle>,
	component_id: u64,
	disposed: bool,
	cached_lines: Vec<String>,
}

impl JsComponent {
	pub(crate) fn new(actor: Arc<ActorHandle>, component_id: u64) -> Self {
		Self {
			actor,
			component_id,
			disposed: false,
			cached_lines: Vec::new(),
		}
	}
}

impl Component for JsComponent {
	fn render(&mut self, width: usize) -> Vec<String> {
		match self
			.actor
			.render_component_timeout(self.component_id, width, std::time::Duration::from_millis(10))
		{
			Some(Ok(lines)) => {
				self.cached_lines = lines.clone();
				lines
			}
			Some(Err(error)) => {
				let line = format!("[extension component error: {error}]");
				self.cached_lines = vec![line.clone()];
				vec![line]
			}
			None => self.cached_lines.clone(),
		}
	}

	fn handle_input(&mut self, data: &str) {
		let _ = self.actor.handle_component_input(self.component_id, data);
	}
}

impl Drop for JsComponent {
	fn drop(&mut self) {
		if !self.disposed {
			self.disposed = true;
			self.actor.dispose_component(self.component_id);
		}
	}
}
