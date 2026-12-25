//! Port of `packages/coding-agent/src/modes/interactive/components/extension-selector.ts` (inert).

use std::cell::RefCell;
use std::rc::Rc;

use rusty_tui::components::text::Text;
use rusty_tui::tui::Component;

use super::countdown_timer::CountdownTimer;
use super::dynamic_border::DynamicBorder;
use super::keybinding_hints::{get_keybindings, key_hint, raw_key_hint};
use crate::modes::interactive::theme::theme::theme;
use crate::modes::interactive::tui_host::TuiHost;

pub struct ExtensionSelectorOptions {
	pub ui: Option<Rc<dyn TuiHost>>,
	pub timeout: Option<u64>,
	pub on_toggle_tools_expanded: Option<Box<dyn FnMut()>>,
	pub description: Option<String>,
}

pub struct ExtensionSelectorComponent {
	options: Vec<String>,
	selected_index: usize,
	on_select: Box<dyn FnMut(String)>,
	on_cancel: Rc<RefCell<Box<dyn FnMut()>>>,
	title: Rc<RefCell<String>>,
	countdown: Option<CountdownTimer>,
	on_toggle_tools_expanded: Option<Box<dyn FnMut()>>,
	description: Option<String>,
}

impl ExtensionSelectorComponent {
	pub fn new(
		title: &str,
		options: Vec<String>,
		on_select: Box<dyn FnMut(String)>,
		on_cancel: Box<dyn FnMut()>,
		opts: Option<ExtensionSelectorOptions>,
	) -> Self {
		let opts = opts.unwrap_or(ExtensionSelectorOptions {
			ui: None,
			timeout: None,
			on_toggle_tools_expanded: None,
			description: None,
		});
		let base_title = title.to_string();
		let title_state = Rc::new(RefCell::new(theme().fg("accent", &theme().bold(title))));
		let on_cancel = Rc::new(RefCell::new(on_cancel));
		let countdown =
			if let (Some(timeout), Some(ui)) = (opts.timeout.filter(|timeout| *timeout > 0), opts.ui.clone()) {
				let title_for_tick = Rc::clone(&title_state);
				let base_for_tick = base_title;
				let cancel_for_expire = Rc::clone(&on_cancel);
				Some(CountdownTimer::new(
					timeout,
					Some(ui),
					Box::new(move |seconds| {
						*title_for_tick.borrow_mut() =
							theme().fg("accent", &theme().bold(&format!("{base_for_tick} ({seconds}s)")));
					}),
					Box::new(move || (cancel_for_expire.borrow_mut())()),
				))
			} else {
				None
			};
		Self {
			options,
			selected_index: 0,
			on_select,
			on_cancel,
			title: title_state,
			countdown,
			on_toggle_tools_expanded: opts.on_toggle_tools_expanded,
			description: opts.description,
		}
	}

	pub fn dispose(&self) {
		if let Some(countdown) = &self.countdown {
			countdown.dispose();
		}
	}
}

impl Component for ExtensionSelectorComponent {
	fn render(&mut self, width: usize) -> Vec<String> {
		let th = theme();
		let mut lines = DynamicBorder::default().render(width);
		lines.push(String::new());
		lines.extend(Text::with_padding(self.title.borrow().clone(), 1, 0).render(width));
		if let Some(description) = &self.description {
			lines.push(String::new());
			lines.extend(Text::with_padding(th.fg("text", description), 1, 0).render(width));
		}
		lines.push(String::new());
		let max_visible = 10usize;
		let start_index = self
			.selected_index
			.saturating_sub(max_visible / 2)
			.min(self.options.len().saturating_sub(max_visible));
		let end_index = (start_index + max_visible).min(self.options.len());
		for index in start_index..end_index {
			let line = if index == self.selected_index {
				format!("{}{}", th.fg("accent", "→ "), th.fg("accent", &self.options[index]))
			} else {
				format!("  {}", th.fg("text", &self.options[index]))
			};
			lines.extend(Text::with_padding(line, 1, 0).render(width));
		}
		if start_index > 0 || end_index < self.options.len() {
			lines.extend(
				Text::with_padding(
					th.fg(
						"muted",
						&format!("  ({}/{})", self.selected_index + 1, self.options.len()),
					),
					0,
					0,
				)
				.render(width),
			);
		}
		lines.push(String::new());
		lines.extend(
			Text::with_padding(
				format!(
					"{}  {}  {}",
					raw_key_hint("↑↓", "navigate"),
					key_hint("tui.select.confirm", "select"),
					key_hint("tui.select.cancel", "cancel")
				),
				1,
				0,
			)
			.render(width),
		);
		lines.push(String::new());
		lines.extend(DynamicBorder::default().render(width));
		lines
	}

	fn handle_input(&mut self, key_data: &str) {
		let keybindings = get_keybindings();
		if keybindings.matches(key_data, "app.tools.expand") {
			if let Some(callback) = &mut self.on_toggle_tools_expanded {
				callback();
			}
		} else if keybindings.matches(key_data, "tui.select.up") || key_data == "k" {
			self.selected_index = self.selected_index.saturating_sub(1);
		} else if keybindings.matches(key_data, "tui.select.down") || key_data == "j" {
			if !self.options.is_empty() {
				self.selected_index = (self.selected_index + 1).min(self.options.len() - 1);
			}
		} else if keybindings.matches(key_data, "tui.select.confirm") || key_data == "\n" {
			if let Some(selected) = self.options.get(self.selected_index).cloned() {
				(self.on_select)(selected);
			}
		} else if keybindings.matches(key_data, "tui.select.cancel") {
			(self.on_cancel.borrow_mut())();
		}
	}

	fn invalidate(&mut self) {}
}

#[cfg(test)]
mod tests {
	use super::*;

	#[test]
	fn navigates_and_selects() {
		crate::modes::interactive::theme::theme::init_theme(Some("dark"), false);
		let selected = Rc::new(RefCell::new(Vec::new()));
		let selected_cb = Rc::clone(&selected);
		let cancelled = Rc::new(RefCell::new(false));
		let cancelled_cb = Rc::clone(&cancelled);
		let mut selector = ExtensionSelectorComponent::new(
			"Pick",
			vec!["alpha".into(), "beta".into()],
			Box::new(move |option| selected_cb.borrow_mut().push(option)),
			Box::new(move || *cancelled_cb.borrow_mut() = true),
			None,
		);
		selector.handle_input("\x1b[B");
		selector.handle_input("\r");
		assert_eq!(&*selected.borrow(), &[String::from("beta")]);
		selector.handle_input("\x1b");
		assert!(*cancelled.borrow());
	}
}
