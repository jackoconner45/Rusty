//! Port of `packages/tui/src/components/truncated-text.ts`.

use crate::tui::Component;
use crate::utils::{truncate_to_width, visible_width};

/// Text component that truncates to fit viewport width.
pub struct TruncatedText {
	text: String,
	padding_x: usize,
	padding_y: usize,
}

impl TruncatedText {
	pub fn new(text: impl Into<String>) -> Self {
		Self {
			text: text.into(),
			padding_x: 0,
			padding_y: 0,
		}
	}

	pub fn with_padding(text: impl Into<String>, padding_x: usize, padding_y: usize) -> Self {
		Self {
			text: text.into(),
			padding_x,
			padding_y,
		}
	}
}

impl Component for TruncatedText {
	fn invalidate(&mut self) {}

	fn set_text_content(&mut self, text: &str) {
		self.text = text.to_string();
	}

	fn render(&mut self, width: usize) -> Vec<String> {
		let mut result: Vec<String> = Vec::new();
		let empty_line = " ".repeat(width);

		for _ in 0..self.padding_y {
			result.push(empty_line.clone());
		}

		let available_width = 1.max(width.saturating_sub(self.padding_x * 2));

		let single_line_text = match self.text.find('\n') {
			Some(index) => &self.text[..index],
			None => &self.text,
		};

		let display_text = truncate_to_width(single_line_text, available_width, "...", false);
		let left_padding = " ".repeat(self.padding_x);
		let right_padding = " ".repeat(self.padding_x);
		let line_with_padding = format!("{}{}{}", left_padding, display_text, right_padding);
		let line_visible_width = visible_width(&line_with_padding);
		let padding_needed = width.saturating_sub(line_visible_width);
		result.push(format!("{}{}", line_with_padding, " ".repeat(padding_needed)));

		for _ in 0..self.padding_y {
			result.push(empty_line.clone());
		}

		result
	}
}

#[cfg(test)]
mod tests {
	use super::*;

	#[test]
	fn pads_to_exact_width() {
		let mut text = TruncatedText::with_padding("Hello world", 1, 0);
		let lines = text.render(50);
		assert_eq!(lines.len(), 1);
		assert_eq!(visible_width(&lines[0]), 50);
	}

	#[test]
	fn vertical_padding() {
		let mut text = TruncatedText::with_padding("Hello", 0, 2);
		let lines = text.render(40);
		assert_eq!(lines.len(), 5);
		for line in &lines {
			assert_eq!(visible_width(line), 40);
		}
	}

	#[test]
	fn truncates_first_line_only() {
		let mut text = TruncatedText::with_padding("First line\nSecond line", 1, 0);
		let lines = text.render(40);
		assert_eq!(lines.len(), 1);
		let stripped = crate::utils::strip_terminal_sequences(&lines[0]);
		assert!(stripped.contains("First line"));
		assert!(!stripped.contains("Second line"));
	}
}
