//! Port of `packages/tui/src/components/alt-screen-flash.ts`.

use std::time::{Duration, Instant};

use crate::tui::Component;
use crate::utils::truncate_to_width;

const DEFAULT_DURATION_MS: u64 = 1000;

struct FlashEntry {
	message: String,
	expires: Instant,
}

/// Transient messages composited by the alternate-screen renderer.
pub struct AltScreenFlashContainer {
	entries: Vec<FlashEntry>,
}

impl Default for AltScreenFlashContainer {
	fn default() -> Self {
		Self::new()
	}
}

impl AltScreenFlashContainer {
	pub fn new() -> Self {
		Self { entries: Vec::new() }
	}

	pub fn flash(&mut self, message: impl Into<String>, duration_ms: u64) {
		self.entries.push(FlashEntry {
			message: message.into(),
			expires: Instant::now() + Duration::from_millis(duration_ms),
		});
	}

	pub fn flash_default(&mut self, message: impl Into<String>) {
		self.flash(message, DEFAULT_DURATION_MS);
	}

	pub fn dispose(&mut self) {
		self.entries.clear();
	}
}

impl Component for AltScreenFlashContainer {
	fn invalidate(&mut self) {}

	fn render(&mut self, width: usize) -> Vec<String> {
		let now = Instant::now();
		self.entries.retain(|entry| entry.expires > now);
		self.entries
			.iter()
			.map(|entry| {
				let message = truncate_to_width(&format!(" {} ", entry.message), width, "", false);
				format!("\x1b[7m{}\x1b[27m", message)
			})
			.collect()
	}
}

#[cfg(test)]
mod tests {
	use super::*;

	#[test]
	fn renders_flash_then_expires() {
		let mut flash = AltScreenFlashContainer::new();
		flash.flash("saved", 1000);
		let lines = flash.render(20);
		assert_eq!(lines.len(), 1);
		assert!(lines[0].starts_with("\x1b[7m"));
		flash.dispose();
		assert!(flash.render(20).is_empty());
	}
}
