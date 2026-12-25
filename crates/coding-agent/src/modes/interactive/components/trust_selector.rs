//! Port of `packages/coding-agent/src/modes/interactive/components/trust-selector.ts`.

use rusty_tui::components::spacer::Spacer;
use rusty_tui::components::text::Text as TuiText;
use rusty_tui::tui::Container as TuiContainer;
use rusty_tui::tui::{Component, TuiMouseEvent, TuiMouseEventResult};

use super::dynamic_border::DynamicBorder;
use super::keybinding_hints::{key_hint, raw_key_hint};
use crate::core::trust::{ProjectTrustOption, ProjectTrustStoreEntry, ProjectTrustUpdate, get_project_trust_options};
use crate::modes::interactive::theme::theme::theme;

pub struct TrustSelection {
	pub trusted: bool,
	pub updates: Vec<ProjectTrustUpdate>,
}

pub struct TrustSelectorOptions {
	pub cwd: String,
	pub saved_decision: Option<ProjectTrustStoreEntry>,
	pub project_trusted: bool,
	pub on_select: Box<dyn FnMut(TrustSelection)>,
	pub on_cancel: Box<dyn FnMut()>,
}

fn format_decision(trust_path: Option<&str>, decision: Option<&ProjectTrustStoreEntry>) -> String {
	let Some(decision) = decision else {
		return "none".to_owned();
	};
	let label = if decision.decision { "trusted" } else { "untrusted" };
	match trust_path {
		Some(path) if path != decision.path => format!("{label} (inherited from {})", decision.path),
		_ => format!("{label} ({})", decision.path),
	}
}

pub struct TrustSelectorComponent {
	inner: TuiContainer,
	selected_index: usize,
	trust_options: Vec<ProjectTrustOption>,
	saved_decision: Option<ProjectTrustStoreEntry>,
	project_trusted: bool,
	on_select: Box<dyn FnMut(TrustSelection)>,
	on_cancel: Box<dyn FnMut()>,
	cwd: String,
}

impl TrustSelectorComponent {
	pub fn new(options: TrustSelectorOptions) -> Self {
		let trust_options = get_project_trust_options(&options.cwd, false);
		let selected_index = trust_options
			.iter()
			.position(|option| {
				option.saved_path.is_some()
					&& options.saved_decision.as_ref().is_some_and(|decision| {
						decision.decision == option.trusted
							&& option.saved_path.as_deref() == Some(decision.path.as_str())
					})
			})
			.unwrap_or(0);
		let mut component = Self {
			inner: TuiContainer::new(),
			selected_index,
			trust_options,
			saved_decision: options.saved_decision,
			project_trusted: options.project_trusted,
			on_select: options.on_select,
			on_cancel: options.on_cancel,
			cwd: options.cwd,
		};
		component.rebuild();
		component
	}

	fn is_saved_option(&self, option: &ProjectTrustOption) -> bool {
		option.saved_path.is_some()
			&& self.saved_decision.as_ref().is_some_and(|decision| {
				decision.decision == option.trusted && option.saved_path.as_deref() == Some(decision.path.as_str())
			})
	}

	fn rebuild(&mut self) {
		self.inner.clear();
		let saved_path = self
			.trust_options
			.first()
			.and_then(|option| option.saved_path.as_deref());
		self.inner.add_child(Box::new(DynamicBorder::default()));
		self.inner.add_child(Box::new(Spacer::new(1.0)));
		self.inner.add_child(Box::new(TuiText::with_padding(
			theme().fg("accent", &theme().bold("Project trust")),
			1,
			0,
		)));
		self.inner
			.add_child(Box::new(TuiText::with_padding(theme().fg("muted", &self.cwd), 1, 0)));
		self.inner.add_child(Box::new(Spacer::new(1.0)));
		self.inner.add_child(Box::new(TuiText::with_padding(
			theme().fg(
				"muted",
				&format!(
					"Saved decision: {}",
					format_decision(saved_path, self.saved_decision.as_ref())
				),
			),
			1,
			0,
		)));
		self.inner.add_child(Box::new(TuiText::with_padding(
			theme().fg(
				"muted",
				&format!(
					"Current session: {}",
					if self.project_trusted { "trusted" } else { "untrusted" }
				),
			),
			1,
			0,
		)));
		self.inner.add_child(Box::new(Spacer::new(1.0)));
		let options = self.trust_options.clone();
		for (index, option) in options.iter().enumerate() {
			let selected = index == self.selected_index;
			let current = self.is_saved_option(option);
			let current_marker = if current {
				theme().fg("accent", "✓ ")
			} else {
				"  ".to_owned()
			};
			let prefix = if selected {
				theme().fg("accent", "→ ")
			} else {
				"  ".to_owned()
			};
			let label = if selected {
				theme().fg("accent", &option.label)
			} else {
				theme().fg("text", &option.label)
			};
			self.inner.add_child(Box::new(TuiText::with_padding(
				format!("{prefix}{current_marker}{label}"),
				1,
				0,
			)));
		}
		self.inner.add_child(Box::new(Spacer::new(1.0)));
		self.inner.add_child(Box::new(TuiText::with_padding(
			format!(
				"{}  {}  {}",
				raw_key_hint("↑↓", "navigate"),
				key_hint("tui.select.confirm", "save"),
				key_hint("tui.select.cancel", "cancel")
			),
			1,
			0,
		)));
		self.inner.add_child(Box::new(Spacer::new(1.0)));
		self.inner.add_child(Box::new(DynamicBorder::default()));
	}
}

impl Component for TrustSelectorComponent {
	fn render(&mut self, width: usize) -> Vec<String> {
		self.inner.render(width)
	}

	fn invalidate(&mut self) {
		self.inner.invalidate();
	}

	fn handle_input(&mut self, key_data: &str) {
		let keybindings = rusty_tui::keybindings::get_keybindings();
		if keybindings.matches(key_data, "tui.select.up") || key_data == "k" {
			self.selected_index = self.selected_index.saturating_sub(1);
			self.rebuild();
		} else if keybindings.matches(key_data, "tui.select.down") || key_data == "j" {
			if !self.trust_options.is_empty() {
				self.selected_index = (self.selected_index + 1).min(self.trust_options.len() - 1);
			}
			self.rebuild();
		} else if keybindings.matches(key_data, "tui.select.confirm") || key_data == "\n" {
			if let Some(selected) = self.trust_options.get(self.selected_index).cloned() {
				(self.on_select)(TrustSelection {
					trusted: selected.trusted,
					updates: selected.updates,
				});
			}
		} else if keybindings.matches(key_data, "tui.select.cancel") {
			(self.on_cancel)();
		}
	}

	fn handle_mouse(&mut self, event: &TuiMouseEvent) -> Option<TuiMouseEventResult> {
		self.inner.handle_mouse(event)
	}
}
