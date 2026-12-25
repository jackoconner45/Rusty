//! Port of `packages/tui/src/components/spacer.ts`.

use crate::tui::Component;

/// Spacer component that renders empty lines.
pub struct Spacer {
	lines: f64,
	cached: Vec<String>,
}

impl Spacer {
	pub fn new(lines: f64) -> Self {
		Self {
			lines,
			cached: Vec::new(),
		}
	}

	pub fn set_lines(&mut self, lines: f64) {
		self.lines = lines;
	}
}

impl Default for Spacer {
	fn default() -> Self {
		Self::new(1.0)
	}
}

impl Component for Spacer {
	fn invalidate(&mut self) {}

	fn render(&mut self, _width: usize) -> Vec<String> {
		let count = if self.lines > 0.0 {
			self.lines.ceil() as usize
		} else {
			0
		};
		if self.cached.len() != count {
			self.cached = vec![String::new(); count];
		}
		self.cached.clone()
	}
}

#[cfg(test)]
mod tests {
	use super::*;

	#[test]
	fn row_count() {
		let rows = |lines: f64| Spacer::new(lines).render(10).len();
		assert_eq!(
			[rows(0.0), rows(-1.0), rows(f64::NAN), rows(1.5), rows(2.0)],
			[0, 0, 0, 2, 2]
		);
	}
}
