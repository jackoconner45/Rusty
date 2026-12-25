//! Port of `packages/coding-agent/src/core/defaults.ts`.

use rusty_ai::model_schema::ModelThinkingLevel as ThinkingLevel;

pub const DEFAULT_THINKING_LEVEL: ThinkingLevel = ThinkingLevel::Medium;

pub const THINKING_LEVEL_OPTIONS: [ThinkingLevel; 7] = [
	ThinkingLevel::Off,
	ThinkingLevel::Minimal,
	ThinkingLevel::Low,
	ThinkingLevel::Medium,
	ThinkingLevel::High,
	ThinkingLevel::Xhigh,
	ThinkingLevel::Max,
];

#[cfg(test)]
mod tests {
	use super::*;

	#[test]
	fn defaults_to_medium() {
		assert_eq!(DEFAULT_THINKING_LEVEL, ThinkingLevel::Medium);
		assert_eq!(THINKING_LEVEL_OPTIONS.len(), 7);
	}
}
