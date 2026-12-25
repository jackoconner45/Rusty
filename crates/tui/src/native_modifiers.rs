//! Port of `packages/tui/src/native-modifiers.ts`.

use crate::native_platform::{ModifierKey, get_native_platform_helper};

pub use crate::native_platform::ModifierKey as NativeModifierKey;

pub fn is_native_modifier_pressed(key: ModifierKey) -> bool {
	match get_native_platform_helper() {
		Some(helper) => helper.is_modifier_pressed(key),
		None => false,
	}
}
