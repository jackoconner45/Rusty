//! Port of `packages/coding-agent/src/modes/interactive/components/easter-egg-3d.lazy.ts`.
//!
//! Plays a 3D easter egg (see `easter_egg_3d.rs`). Only fullscreen mode can show it, because it dissolves
//! the rendered screen. The screen is captured before the animation starts.

use std::rc::Rc;

use super::easter_egg_3d::{EasterEgg3d, play_easter_egg_3d};
use crate::modes::interactive::tui_host::TuiHost;
use crate::modes::interactive::tui_renderer::InteractiveTui;

fn play_easter_egg_3d_lazy(tui: &mut InteractiveTui, host: Rc<dyn TuiHost>, egg: EasterEgg3d) -> bool {
	if !tui.is_fullscreen() {
		return false;
	}
	if tui.has_overlay() {
		return true;
	}
	let screen = tui.get_screen_lines();
	play_easter_egg_3d(tui, host, screen, egg)
}

/// Plays the 3D pi logo, lifting off the header logo whose top-left cell is at `column`, `row`.
pub fn play_pi_logo_3d(tui: &mut InteractiveTui, host: Rc<dyn TuiHost>, column: i64, row: i64) {
	let _ = play_easter_egg_3d_lazy(tui, host, EasterEgg3d::PiLogo { column, row });
}

/// Plays the Pi → Radius morph. Its sign-up offer calls `on_login`; without `on_login` it makes no offer.
/// Returns false when it cannot play, also while an overlay is open, so a one-time intro can wait for a later start.
pub fn play_radius_3d(tui: &mut InteractiveTui, host: Rc<dyn TuiHost>, on_login: Option<Box<dyn FnMut()>>) -> bool {
	if tui.has_overlay() {
		return false;
	}
	play_easter_egg_3d_lazy(tui, host, EasterEgg3d::Radius { on_login })
}

/// Plays the 3D Armin. Returns false when it cannot play, so the caller can fall back to the inline version.
pub fn play_armin_3d(tui: &mut InteractiveTui, host: Rc<dyn TuiHost>) -> bool {
	play_easter_egg_3d_lazy(tui, host, EasterEgg3d::Armin)
}
