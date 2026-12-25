//! Port of `packages/coding-agent/src/modes/interactive/components/auth-url.ts`.

use std::rc::Rc;

use rusty_tui::components::text::Text;
use rusty_tui::terminal_image::hyperlink;
use rusty_tui::tui::Component;

use super::keybinding_hints::key_hint;
use crate::modes::interactive::theme::theme::theme;
use crate::modes::interactive::tui_host::TuiHost;
use crate::utils::clipboard::copy_to_clipboard;

/// A sign-in URL with a click hint and a copy hint. Hosts call `copy()` when `app.message.copy`
/// is pressed.
pub struct AuthUrlComponent {
	pub url: String,
	ui: Rc<dyn TuiHost>,
	top_text: Text,
	hint_text: Text,
}

impl AuthUrlComponent {
	pub fn new(ui: Rc<dyn TuiHost>, url: impl Into<String>) -> Self {
		let url = url.into();
		let theme = theme();
		let top_text = Text::with_padding(theme.fg("accent", &hyperlink(&url, &url)), 1, 0);
		let mut component = Self {
			url,
			ui,
			top_text,
			hint_text: Text::with_padding("", 1, 0),
		};
		let copy_hint = key_hint("app.message.copy", "to copy");
		component.set_hint(&copy_hint);
		component
	}

	fn set_hint(&mut self, suffix: &str) {
		let click_hint = if cfg!(target_os = "macos") {
			"Cmd+click to open"
		} else {
			"Ctrl+click to open"
		};
		let theme = theme();
		let text = format!(
			"{} {} {}",
			theme.fg("dim", &hyperlink(click_hint, &self.url)),
			theme.fg("dim", "•"),
			suffix
		);
		self.hint_text.set_text(text);
		self.ui.request_render();
	}

	pub async fn copy(&mut self) {
		match copy_to_clipboard(&self.url).await {
			Ok(()) => {
				let suffix = theme().fg("success", "Copied URL to clipboard");
				self.set_hint(&suffix);
			}
			Err(error) => {
				let suffix = theme().fg("error", &error);
				self.set_hint(&suffix);
			}
		}
	}
}

impl Component for AuthUrlComponent {
	fn render(&mut self, width: usize) -> Vec<String> {
		let mut lines = self.top_text.render(width);
		lines.extend(self.hint_text.render(width));
		lines
	}

	fn invalidate(&mut self) {
		self.top_text.invalidate();
		self.hint_text.invalidate();
	}
}
