//! Port of `packages/tui/src/kill-ring.ts`.

/// Ring buffer for Emacs-style kill/yank operations.
#[derive(Default)]
pub struct KillRing {
	ring: Vec<String>,
}

impl KillRing {
	pub fn new() -> Self {
		Self { ring: Vec::new() }
	}

	/// Add killed text. When accumulating, merge into the most recent entry (prepend or append).
	pub fn push(&mut self, text: &str, prepend: bool, accumulate: bool) {
		if text.is_empty() {
			return;
		}
		if accumulate && !self.ring.is_empty() {
			let last = self.ring.pop().unwrap();
			self.ring.push(if prepend {
				format!("{}{}", text, last)
			} else {
				format!("{}{}", last, text)
			});
		} else {
			self.ring.push(text.to_string());
		}
	}

	/// Most recent entry without modifying the ring.
	pub fn peek(&self) -> Option<&str> {
		self.ring.last().map(|s| s.as_str())
	}

	/// Move the last entry to the front (for yank-pop cycling).
	pub fn rotate(&mut self) {
		if self.ring.len() > 1 {
			let last = self.ring.pop().unwrap();
			self.ring.insert(0, last);
		}
	}

	pub fn len(&self) -> usize {
		self.ring.len()
	}

	pub fn is_empty(&self) -> bool {
		self.ring.is_empty()
	}
}

#[cfg(test)]
mod tests {
	use super::*;

	#[test]
	fn accumulates_and_rotates() {
		let mut ring = KillRing::new();
		ring.push("word", true, false);
		ring.push(" ", false, true);
		assert_eq!(ring.peek(), Some("word "));
		ring.push("next", false, false);
		assert_eq!(ring.len(), 2);
		ring.rotate();
		assert_eq!(ring.peek(), Some("word "));
		assert_eq!(ring.len(), 2);
	}
}
