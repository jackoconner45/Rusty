//! Port of `packages/coding-agent/src/modes/interactive/components/first-time-setup.ts`.

use rusty_tui::components::spacer::Spacer;
use rusty_tui::components::text::Text as TuiText;
use rusty_tui::tui::{Component, Container, TuiMouseEvent, TuiMouseEventResult};

use super::dynamic_border::DynamicBorder;
use super::keybinding_hints::{key_hint, raw_key_hint};
use super::rust_logo::{rust_logo_lines, rust_wordmark, supports_rust_logo};
use crate::config::{APP_NAME, APP_TITLE};
use crate::modes::interactive::theme::theme::theme;

pub struct FirstTimeSetupResult {
	pub share_analytics: bool,
}

pub struct FirstTimeSetupOptions {
	pub on_submit: Box<dyn FnMut(FirstTimeSetupResult)>,
	pub on_cancel: Box<dyn FnMut()>,
}

pub const FIRST_TIME_SETUP_QUESTION: &str = "Opt-in to anonymous usage data sharing?";

const ANALYTICS_OPTIONS: &[(bool, &str)] = &[(true, "Share anonymous usage data"), (false, "Don't share")];

pub struct FirstTimeSetupComponent {
	inner: Container,
	analytics_index: usize,
	options: FirstTimeSetupOptions,
}

impl FirstTimeSetupComponent {
	pub fn new(options: FirstTimeSetupOptions) -> Self {
		let mut component = Self {
			inner: Container::new(),
			analytics_index: 0,
			options,
		};
		component.rebuild();
		component
	}

	fn rebuild(&mut self) {
		self.inner.clear();
		self.inner.add_child(Box::new(DynamicBorder::default()));
		self.inner.add_child(Box::new(Spacer::new(1.0)));
		let logo = if supports_rust_logo() {
			rust_logo_lines().join("\n")
		} else {
			rust_wordmark()
		};
		self.inner.add_child(Box::new(TuiText::with_padding(logo, 1, 0)));
		self.inner.add_child(Box::new(Spacer::new(1.0)));
		self.inner.add_child(Box::new(TuiText::with_padding(
			theme().fg(
				"accent",
				&theme().bold(&format!("Welcome to {APP_NAME}, the minimal coding agent.")),
			),
			1,
			0,
		)));
		self.inner.add_child(Box::new(Spacer::new(1.0)));
		self.inner.add_child(Box::new(TuiText::with_padding(
			theme().fg("text", FIRST_TIME_SETUP_QUESTION),
			1,
			0,
		)));
		self.inner.add_child(Box::new(TuiText::with_padding(
			theme().fg(
				"muted",
				&format!(
					"Opting in stores a tracking identifier in settings.json and enables anonymous\nusage analytics. This helps us to better debug, reproduce, and resolve issues\nand bugs within {APP_TITLE}. You can observe what is shared using /privacy and make\nchanges anytime in settings.json."
				),
			),
			1,
			0,
		)));
		self.inner.add_child(Box::new(Spacer::new(1.0)));
		for (index, (_, label)) in ANALYTICS_OPTIONS.iter().enumerate() {
			let selected = index == self.analytics_index;
			let prefix = if selected {
				theme().fg("accent", "→ ")
			} else {
				"  ".to_owned()
			};
			let text = if selected {
				theme().fg("accent", label)
			} else {
				theme().fg("text", label)
			};
			self.inner
				.add_child(Box::new(TuiText::with_padding(format!("{prefix}{text}"), 1, 0)));
		}
		self.inner.add_child(Box::new(Spacer::new(1.0)));
		self.inner.add_child(Box::new(TuiText::with_padding(
			format!(
				"{}  {}  {}",
				raw_key_hint("↑↓", "navigate"),
				key_hint("tui.select.confirm", "finish"),
				key_hint("tui.select.cancel", "skip setup")
			),
			1,
			0,
		)));
		self.inner.add_child(Box::new(Spacer::new(1.0)));
		self.inner.add_child(Box::new(DynamicBorder::default()));
	}

	fn move_selection(&mut self, delta: isize) {
		let next = self.analytics_index as isize + delta;
		self.analytics_index = next.clamp(0, ANALYTICS_OPTIONS.len() as isize - 1) as usize;
		self.rebuild();
	}
}

impl Component for FirstTimeSetupComponent {
	fn render(&mut self, width: usize) -> Vec<String> {
		self.inner.render(width)
	}

	fn invalidate(&mut self) {
		self.rebuild();
		self.inner.invalidate();
	}

	fn handle_input(&mut self, key_data: &str) {
		let keybindings = rusty_tui::keybindings::get_keybindings();
		if keybindings.matches(key_data, "tui.select.up") || key_data == "k" {
			self.move_selection(-1);
		} else if keybindings.matches(key_data, "tui.select.down") || key_data == "j" {
			self.move_selection(1);
		} else if keybindings.matches(key_data, "tui.select.confirm") || key_data == "\n" {
			let (share_analytics, _) = ANALYTICS_OPTIONS[self.analytics_index];
			(self.options.on_submit)(FirstTimeSetupResult { share_analytics });
		} else if keybindings.matches(key_data, "tui.select.cancel") {
			(self.options.on_cancel)();
		}
	}

	fn handle_mouse(&mut self, event: &TuiMouseEvent) -> Option<TuiMouseEventResult> {
		self.inner.handle_mouse(event)
	}
}
