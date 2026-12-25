//! Port of `packages/coding-agent/src/modes/interactive/components/dynamic-border.ts`.

use rusty_tui::tui::Component;

use crate::modes::interactive::theme::theme::theme;

pub type BorderColorFn = Box<dyn Fn(&str) -> String>;

/// Border component that spans the viewport width.
pub struct DynamicBorder {
	color: BorderColorFn,
}

impl DynamicBorder {
	pub fn new(color: Option<BorderColorFn>) -> Self {
		Self {
			color: color.unwrap_or_else(|| Box::new(|text| theme().fg("border", text))),
		}
	}
}

impl Default for DynamicBorder {
	fn default() -> Self {
		Self::new(None)
	}
}

impl Component for DynamicBorder {
	fn render(&mut self, width: usize) -> Vec<String> {
		vec![(self.color)(&"─".repeat(width.max(1)))]
	}
}
