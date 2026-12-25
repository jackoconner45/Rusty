//! Port of `packages/coding-agent/src/core/key-id-schema.ts`.
//!
//! The reference derives the base-key alternation from the TUI's `Key` enum.
//! This port uses the same named keys the TUI accepts.

pub const NAMED_KEYS: &[&str] = &[
	"escape",
	"enter",
	"tab",
	"backspace",
	"delete",
	"insert",
	"home",
	"end",
	"pageup",
	"pagedown",
	"up",
	"down",
	"left",
	"right",
	"space",
	"f1",
	"f2",
	"f3",
	"f4",
	"f5",
	"f6",
	"f7",
	"f8",
	"f9",
	"f10",
	"f11",
	"f12",
];

/// Validate a key identifier such as `ctrl+c` or `shift+ctrl+p`.
pub fn is_valid_key_id(value: &str) -> bool {
	let mut rest = value;
	let mut modifiers = Vec::new();
	while let Some((modifier, remainder)) = rest.split_once('+')
		&& matches!(modifier, "ctrl" | "shift" | "alt" | "super")
	{
		if modifiers.contains(&modifier) || modifiers.len() >= 4 {
			return false;
		}
		modifiers.push(modifier);
		rest = remainder;
	}
	if rest.is_empty() || rest.contains('+') {
		return false;
	}
	if rest.len() == 1
		&& rest
			.chars()
			.next()
			.is_some_and(|ch| ch.is_ascii_lowercase() || ch.is_ascii_digit())
	{
		return true;
	}
	NAMED_KEYS.contains(&rest)
}

/// A keybinding is one key or an array of keys.
pub fn is_valid_keybinding_value(value: &serde_json::Value) -> bool {
	match value {
		serde_json::Value::String(key) => is_valid_key_id(key),
		serde_json::Value::Array(keys) => {
			!keys.is_empty() && keys.iter().all(|key| key.as_str().is_some_and(is_valid_key_id))
		}
		_ => false,
	}
}

#[cfg(test)]
mod tests {
	use super::*;

	#[test]
	fn accepts_single_and_modified_keys() {
		assert!(is_valid_key_id("escape"));
		assert!(is_valid_key_id("ctrl+c"));
		assert!(is_valid_key_id("shift+ctrl+p"));
		assert!(is_valid_key_id("alt+p"));
	}

	#[test]
	fn rejects_bad_keys() {
		assert!(!is_valid_key_id(""));
		assert!(!is_valid_key_id("ctrl+ctrl+c"));
		assert!(!is_valid_key_id("hyper+c"));
		assert!(!is_valid_key_id("ctrl+"));
		assert!(!is_valid_key_id("unknown-key"));
	}

	#[test]
	fn validates_binding_values() {
		assert!(is_valid_keybinding_value(&serde_json::json!("ctrl+c")));
		assert!(is_valid_keybinding_value(&serde_json::json!(["ctrl+c", "escape"])));
		assert!(!is_valid_keybinding_value(&serde_json::json!([])));
		assert!(!is_valid_keybinding_value(&serde_json::json!(1)));
	}
}
