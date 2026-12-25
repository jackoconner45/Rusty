//! Port of `packages/tui/src/components/cancellable-loader.ts`.
//!
//! pi exposes an `AbortSignal`; Rusty exposes the shared flag behind it plus the same cancellation
//! key handling, so async work can poll [`CancellableLoader::aborted`] or hold
//! [`CancellableLoader::signal`].

use std::rc::Rc;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use super::loader::{Loader, LoaderIndicatorOptions, LoaderUi};
use crate::keybindings;
use crate::tui::Component;

/// Loader that can be cancelled with Escape.
pub struct CancellableLoader {
	loader: Loader,
	aborted: Arc<AtomicBool>,
	/// Called when the user presses the cancel key.
	pub on_abort: Option<Box<dyn FnMut()>>,
}

impl CancellableLoader {
	pub fn new(
		ui: Option<Rc<dyn LoaderUi>>,
		spinner_color_fn: Box<dyn Fn(&str) -> String>,
		message_color_fn: Box<dyn Fn(&str) -> String>,
		message: &str,
		indicator: Option<LoaderIndicatorOptions>,
	) -> Self {
		Self {
			loader: Loader::new(ui, spinner_color_fn, message_color_fn, message, indicator),
			aborted: Arc::new(AtomicBool::new(false)),
			on_abort: None,
		}
	}

	/// Shared flag that is set when the user cancels (pi's `AbortSignal`).
	pub fn signal(&self) -> Arc<AtomicBool> {
		Arc::clone(&self.aborted)
	}

	/// Whether the loader was aborted.
	pub fn aborted(&self) -> bool {
		self.aborted.load(Ordering::SeqCst)
	}

	pub fn set_message(&mut self, message: &str) {
		self.loader.set_message(message);
	}

	pub fn start(&mut self) {
		self.loader.start();
	}

	pub fn stop(&mut self) {
		self.loader.stop();
	}

	pub fn interval_ms(&self) -> u64 {
		self.loader.interval_ms()
	}

	pub fn is_running(&self) -> bool {
		self.loader.is_running()
	}

	pub fn handle_interval(&mut self) {
		self.loader.handle_interval();
	}

	pub fn set_indicator(&mut self, indicator: Option<LoaderIndicatorOptions>) {
		self.loader.set_indicator(indicator);
	}

	pub fn get_rendered_indicator(&self) -> String {
		self.loader.get_rendered_indicator()
	}

	pub fn dispose(&mut self) {
		self.loader.stop();
	}
}

impl Component for CancellableLoader {
	fn render(&mut self, width: usize) -> Vec<String> {
		self.loader.render(width)
	}

	fn invalidate(&mut self) {
		self.loader.invalidate();
	}

	fn handle_input(&mut self, data: &str) {
		let keybindings = keybindings::get_keybindings();
		if keybindings.matches(data, "tui.select.cancel") {
			self.aborted.store(true, Ordering::SeqCst);
			if let Some(on_abort) = &mut self.on_abort {
				on_abort();
			}
		}
	}
}
