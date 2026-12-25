//! Port of `packages/coding-agent/src/modes/interactive/components/provider-brand.ts`.

use std::cell::Cell;
use std::rc::Rc;

use rusty_tui::colors::{Color, ColorMixSpace, foreground_ansi, mix_colors, parse_color};

use crate::core::radius::RADIUS_PROVIDER_ID;
use crate::modes::interactive::theme::theme::{TerminalTheme, theme};
use crate::modes::interactive::tui_host::TuiHost;

/// Colors `text` for animation time `elapsed_ms`.
pub type ProviderBrandStyle = fn(&str, f64) -> String;

/// The animated style of a provider's name, if it has one.
pub fn get_provider_brand_style(provider_id: &str) -> Option<ProviderBrandStyle> {
	if provider_id == RADIUS_PROVIDER_ID {
		return Some(radius_shimmer);
	}
	if provider_id == "openrouter" {
		return Some(open_router_glow);
	}
	None
}

const RADIUS_HEX_COLORS: [&str; 4] = ["#4d9abf", "#83ccd2", "#f1be57", "#f09082"];
const CHARS_PER_COLOR: usize = 4;
const CHARS_PER_SECOND: f64 = 10.0;

fn parse_hex(color: &str) -> Color {
	parse_color(color).expect("valid brand color")
}

/// Colors `text` with the Radius logo colors flowing left to right.
pub fn radius_shimmer(text: &str, elapsed_ms: f64) -> String {
	let colors: Vec<Color> = RADIUS_HEX_COLORS.iter().map(|color| parse_hex(color)).collect();
	let mode = theme().get_color_mode();
	let cycle = (colors.len() * CHARS_PER_COLOR) as f64;
	let offset = (elapsed_ms / 1000.0) * CHARS_PER_SECOND;
	let mut result = String::new();
	for (index, character) in text.chars().enumerate() {
		let position = (((index as f64 - offset) % cycle) + cycle) % cycle;
		let band = (position / CHARS_PER_COLOR as f64).floor() as usize;
		let t = position / CHARS_PER_COLOR as f64 - band as f64;
		let amount = t * t * (3.0 - 2.0 * t);
		let from = colors[band.min(colors.len() - 1)];
		let to = colors[(band + 1) % colors.len()];
		result.push_str(&foreground_ansi(
			mix_colors(from, to, amount, ColorMixSpace::Srgb),
			mode,
		));
		result.push(character);
	}
	result.push_str("\x1b[39m");
	result
}

const OPENROUTER_DARK: (&str, &str) = ("#c6f243", "#efffb0");
const OPENROUTER_LIGHT: (&str, &str) = ("#5d32e1", "#8f6bff");
const GLOW_PERIOD_MS: f64 = 2400.0;

/// Colors `text` in OpenRouter's brand color, slowly brightening and dimming.
pub fn open_router_glow(text: &str, elapsed_ms: f64) -> String {
	let theme = theme();
	let (base_hex, peak_hex) = match theme.appearance() {
		TerminalTheme::Dark => OPENROUTER_DARK,
		TerminalTheme::Light => OPENROUTER_LIGHT,
	};
	let base = parse_hex(base_hex);
	let peak = parse_hex(peak_hex);
	let amount = (1.0 - (2.0 * std::f64::consts::PI * elapsed_ms / GLOW_PERIOD_MS).cos()) / 2.0;
	let color = mix_colors(base, peak, amount, ColorMixSpace::Oklch);
	format!("{}{text}\x1b[39m", foreground_ansi(color, theme.get_color_mode()))
}

pub const ANIMATION_FRAME_MS: u64 = 50;

/// Re-renders the host every animation frame while `is_animating` holds; returns the timer id.
pub fn start_brand_animation(host: Rc<dyn TuiHost>, is_animating: Rc<Cell<bool>>) -> Option<u64> {
	let render_host = Rc::clone(&host);
	host.set_interval(
		ANIMATION_FRAME_MS,
		Box::new(move || {
			if is_animating.get() {
				render_host.request_render();
			}
		}),
	)
}

#[cfg(test)]
mod tests {
	use std::cell::{Cell, RefCell};
	use std::rc::Rc;

	use super::*;

	type Interval = (u64, Box<dyn FnMut()>);

	#[derive(Default)]
	struct TestHost {
		renders: Cell<usize>,
		interval: RefCell<Option<Interval>>,
		cleared: Cell<Option<u64>>,
	}

	impl TuiHost for TestHost {
		fn request_render(&self) {
			self.renders.set(self.renders.get() + 1);
		}

		fn set_interval(&self, interval_ms: u64, callback: Box<dyn FnMut()>) -> Option<u64> {
			*self.interval.borrow_mut() = Some((interval_ms, callback));
			Some(7)
		}

		fn clear_interval(&self, id: u64) {
			self.cleared.set(Some(id));
		}
	}

	#[test]
	fn brand_animation_ticks_only_while_animating() {
		let host = Rc::new(TestHost::default());
		let trait_host: Rc<dyn TuiHost> = host.clone();
		let animating = Rc::new(Cell::new(false));
		let timer = start_brand_animation(trait_host, Rc::clone(&animating));
		assert_eq!(timer, Some(7));
		let mut callback = {
			let mut interval = host.interval.borrow_mut();
			let (interval_ms, callback) = interval.take().expect("timer registered");
			assert_eq!(interval_ms, ANIMATION_FRAME_MS);
			callback
		};
		callback();
		assert_eq!(host.renders.get(), 0);
		animating.set(true);
		callback();
		assert_eq!(host.renders.get(), 1);
	}
}
