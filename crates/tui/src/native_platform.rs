//! Port of `packages/tui/src/native-platform.ts`.
//!
//! The reference loads prebuilt Node addons for clipboard and modifier queries. This port provides
//! native platform helpers directly (Win32 console/VK state; macOS CoreGraphics key state), while
//! clipboard operations are implemented by the coding-agent platform command paths.

#![allow(unsafe_code)]

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ModifierKey {
	Shift,
	Command,
	Control,
	Option,
}

pub trait NativePlatformHelper {
	fn enable_virtual_terminal_input(&self) -> bool {
		false
	}

	fn is_modifier_pressed(&self, _key: ModifierKey) -> bool {
		false
	}
}

/// Clipboard interface. Async operations are surfaced by downstream crates; unavailable here.
pub trait NativeClipboard {}

#[cfg(windows)]
struct WindowsPlatformHelper;

#[cfg(windows)]
impl NativePlatformHelper for WindowsPlatformHelper {
	fn enable_virtual_terminal_input(&self) -> bool {
		const STD_INPUT_HANDLE: u32 = -10i32 as u32;
		const ENABLE_VIRTUAL_TERMINAL_INPUT: u32 = 0x0200;
		#[link(name = "kernel32")]
		unsafe extern "system" {
			fn GetStdHandle(n_std_handle: u32) -> *mut std::ffi::c_void;
			fn GetConsoleMode(h_console_output: *mut std::ffi::c_void, lp_mode: *mut u32) -> i32;
			fn SetConsoleMode(h_console_handle: *mut std::ffi::c_void, dw_mode: u32) -> i32;
		}
		unsafe {
			let handle = GetStdHandle(STD_INPUT_HANDLE);
			if handle.is_null() {
				return false;
			}
			let mut mode = 0u32;
			if GetConsoleMode(handle, &mut mode) == 0 {
				return false;
			}
			SetConsoleMode(handle, mode | ENABLE_VIRTUAL_TERMINAL_INPUT) != 0
		}
	}

	fn is_modifier_pressed(&self, key: ModifierKey) -> bool {
		#[link(name = "user32")]
		unsafe extern "system" {
			fn GetAsyncKeyState(v_key: i32) -> i16;
		}
		let virtual_key = match key {
			ModifierKey::Shift => 0x10,
			ModifierKey::Control => 0x11,
			ModifierKey::Option => 0x12,
			ModifierKey::Command => 0x5b,
		};
		unsafe { (GetAsyncKeyState(virtual_key) as u16 & 0x8000) != 0 }
	}
}

#[cfg(target_os = "macos")]
struct MacPlatformHelper;

#[cfg(target_os = "macos")]
impl NativePlatformHelper for MacPlatformHelper {
	fn is_modifier_pressed(&self, key: ModifierKey) -> bool {
		#[link(name = "ApplicationServices", kind = "framework")]
		unsafe extern "C" {
			fn CGEventSourceKeyState(state: i32, key: u16) -> bool;
		}
		let keycode = match key {
			ModifierKey::Command => 0x37,
			ModifierKey::Shift => 0x38,
			ModifierKey::Option => 0x3a,
			ModifierKey::Control => 0x3b,
		};
		// kCGEventSourceStateHIDSystemState = 1
		unsafe { CGEventSourceKeyState(1, keycode) }
	}
}

pub fn get_native_platform_helper() -> Option<Box<dyn NativePlatformHelper>> {
	#[cfg(windows)]
	{
		return Some(Box::new(WindowsPlatformHelper));
	}
	#[cfg(target_os = "macos")]
	{
		return Some(Box::new(MacPlatformHelper));
	}
	#[cfg(not(any(windows, target_os = "macos")))]
	{
		None
	}
}

pub fn get_native_clipboard() -> Option<Box<dyn NativeClipboard>> {
	None
}
