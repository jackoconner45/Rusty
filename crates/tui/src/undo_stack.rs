//! Port of `packages/tui/src/undo-stack.ts`.

/// Most undo steps kept: far more than an editing session reaches, but a bound on memory.
pub const UNDO_STACK_LIMIT: usize = 1000;

/// Generic undo stack with clone-on-push semantics.
pub struct UndoStack<S> {
	stack: Vec<S>,
}

impl<S> Default for UndoStack<S> {
	fn default() -> Self {
		Self { stack: Vec::new() }
	}
}

impl<S> UndoStack<S> {
	pub fn new() -> Self {
		Self { stack: Vec::new() }
	}

	/// Push a clone of the given state, dropping the oldest snapshot when full.
	pub fn push(&mut self, state: &S)
	where
		S: Clone,
	{
		if self.stack.len() >= UNDO_STACK_LIMIT {
			self.stack.remove(0);
		}
		self.stack.push(state.clone());
	}

	/// Pop and return the most recent snapshot, or `None` if empty.
	pub fn pop(&mut self) -> Option<S> {
		self.stack.pop()
	}

	/// Remove all snapshots.
	pub fn clear(&mut self) {
		self.stack.clear();
	}

	pub fn len(&self) -> usize {
		self.stack.len()
	}

	pub fn is_empty(&self) -> bool {
		self.stack.is_empty()
	}
}

#[cfg(test)]
mod tests {
	use super::*;

	#[test]
	fn returns_detached_snapshots_most_recent_first() {
		let mut stack: UndoStack<Vec<String>> = UndoStack::new();
		stack.push(&vec!["a".to_string()]);
		stack.push(&vec!["a".to_string(), "b".to_string()]);
		assert_eq!(stack.pop(), Some(vec!["a".to_string(), "b".to_string()]));
		assert_eq!(stack.pop(), Some(vec!["a".to_string()]));
		assert_eq!(stack.pop(), None);
	}

	#[test]
	fn keeps_at_most_the_limit() {
		let mut stack: UndoStack<usize> = UndoStack::new();
		for step in 0..UNDO_STACK_LIMIT + 5 {
			stack.push(&step);
		}
		assert_eq!(stack.len(), UNDO_STACK_LIMIT);
		assert_eq!(stack.pop(), Some(UNDO_STACK_LIMIT + 4));
		let mut oldest = None;
		while let Some(snapshot) = stack.pop() {
			oldest = Some(snapshot);
		}
		assert_eq!(oldest, Some(5));
	}
}
