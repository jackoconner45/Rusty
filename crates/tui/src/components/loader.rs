//! Port of `packages/tui/src/components/loader.ts`.
//!
//! pi animates the spinner with `setInterval`. Rusty has no per-component timer thread: the host
//! event loop wakes the loader by calling [`Loader::handle_interval`] every [`Loader::interval_ms`]
//! while [`Loader::is_running`] is true, which is the same sequence of `updateDisplay` calls.

use std::rc::Rc;

use super::text::Text;
use crate::tui::Component;

/// The part of pi's `TUI` that a `Loader` uses: request a frame after mutating itself.
pub trait LoaderUi {
	fn request_render(&self);
}

/// Animation settings for the loader indicator.
#[derive(Debug, Clone, Default)]
pub struct LoaderIndicatorOptions {
	/// Animation frames. An empty list hides the indicator.
	pub frames: Option<Vec<String>>,
	/// Frame interval in milliseconds for animated indicators.
	pub interval_ms: Option<u64>,
}

const DEFAULT_FRAMES: [&str; 10] = ["⠋", "⠙", "⠹", "⠸", "⠼", "⠴", "⠦", "⠧", "⠇", "⠏"];
const DEFAULT_INTERVAL_MS: u64 = 80;

fn default_frames() -> Vec<String> {
	DEFAULT_FRAMES.iter().map(|frame| frame.to_string()).collect()
}

/// Loader component that updates with an optional spinning animation.
pub struct Loader {
	text: Text,
	frames: Vec<String>,
	interval_ms: u64,
	current_frame: usize,
	ui: Option<Rc<dyn LoaderUi>>,
	running: bool,
	render_indicator_verbatim: bool,
	spinner_color_fn: Box<dyn Fn(&str) -> String>,
	message_color_fn: Box<dyn Fn(&str) -> String>,
	message: String,
}

impl Loader {
	pub fn new(
		ui: Option<Rc<dyn LoaderUi>>,
		spinner_color_fn: Box<dyn Fn(&str) -> String>,
		message_color_fn: Box<dyn Fn(&str) -> String>,
		message: &str,
		indicator: Option<LoaderIndicatorOptions>,
	) -> Self {
		let mut loader = Self {
			text: Text::with_padding("", 1, 0),
			frames: default_frames(),
			interval_ms: DEFAULT_INTERVAL_MS,
			current_frame: 0,
			ui,
			running: false,
			render_indicator_verbatim: false,
			spinner_color_fn,
			message_color_fn,
			message: message.to_string(),
		};
		loader.set_indicator(indicator);
		loader
	}

	pub fn set_message(&mut self, message: &str) {
		self.message = message.to_string();
		self.update_display();
	}

	pub fn start(&mut self) {
		self.update_display();
		self.restart_animation();
	}

	pub fn stop(&mut self) {
		self.running = false;
	}

	/// Milliseconds between animation frames; the host waits this long before `handle_interval`.
	pub fn interval_ms(&self) -> u64 {
		self.interval_ms
	}

	/// Whether the host should keep driving `handle_interval`.
	pub fn is_running(&self) -> bool {
		self.running
	}

	/// One timer interval elapsed: advance the spinner frame and re-render.
	pub fn handle_interval(&mut self) {
		if !self.running || self.frames.len() <= 1 {
			return;
		}
		self.current_frame = (self.current_frame + 1) % self.frames.len();
		self.update_display();
	}

	pub fn set_indicator(&mut self, indicator: Option<LoaderIndicatorOptions>) {
		self.render_indicator_verbatim = indicator.is_some();
		self.frames = match indicator.as_ref().and_then(|indicator| indicator.frames.clone()) {
			Some(frames) => frames,
			None => default_frames(),
		};
		self.interval_ms = match indicator.as_ref().and_then(|indicator| indicator.interval_ms) {
			Some(interval_ms) if interval_ms > 0 => interval_ms,
			_ => DEFAULT_INTERVAL_MS,
		};
		self.current_frame = 0;
		self.start();
	}

	fn restart_animation(&mut self) {
		self.stop();
		if self.frames.len() <= 1 {
			return;
		}
		self.running = true;
	}

	pub fn get_rendered_indicator(&self) -> String {
		let frame = self.frames.get(self.current_frame).map(String::as_str).unwrap_or("");
		if self.render_indicator_verbatim {
			frame.to_string()
		} else {
			(self.spinner_color_fn)(frame)
		}
	}

	fn update_display(&mut self) {
		let rendered_frame = self.get_rendered_indicator();
		let indicator = if rendered_frame.is_empty() {
			String::new()
		} else {
			format!("{} ", rendered_frame)
		};
		let text = format!("{}{}", indicator, (self.message_color_fn)(&self.message));
		self.text.set_text(text);
		if let Some(ui) = &self.ui {
			ui.request_render();
		}
	}
}

impl Component for Loader {
	fn render(&mut self, width: usize) -> Vec<String> {
		let mut lines = Vec::with_capacity(self.text.render(width).len() + 1);
		lines.push(String::new());
		lines.extend(Component::render(&mut self.text, width));
		lines
	}

	fn invalidate(&mut self) {
		self.text.invalidate();
		self.update_display();
	}
}
