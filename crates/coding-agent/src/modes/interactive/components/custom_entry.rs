//! Port of `packages/coding-agent/src/modes/interactive/components/custom-entry.ts` (inert extension surface).

use std::panic::{AssertUnwindSafe, catch_unwind};
use std::rc::Rc;

use rusty_tui::components::Box as TuiBox;
use rusty_tui::components::text::Text;
use rusty_tui::tui::{Component, Container, TuiMouseEvent, TuiMouseEventResult};
use serde_json::Value;

use super::keybinding_hints::{key_hint, key_text};
use crate::modes::interactive::theme::theme::theme;

#[derive(Clone, Debug, Default, PartialEq)]
pub struct CustomEntry {
	pub custom_type: String,
	pub data: Option<Value>,
}

#[derive(Clone, Copy)]
pub struct EntryRenderOptions {
	pub expanded: bool,
	pub key_text: fn(&str) -> String,
	pub key_hint: fn(&str, &str) -> String,
}

pub type EntryRenderer = Rc<dyn Fn(&CustomEntry, EntryRenderOptions) -> Option<Box<dyn Component>>>;

pub struct CustomEntryComponent {
	entry: CustomEntry,
	renderer: EntryRenderer,
	has_content: bool,
	inner: Container,
	expanded: bool,
	output_pad: usize,
}

impl CustomEntryComponent {
	pub fn new(entry: CustomEntry, renderer: EntryRenderer, output_pad: usize) -> Self {
		let mut component = Self {
			entry,
			renderer,
			has_content: false,
			inner: Container::new(),
			expanded: false,
			output_pad,
		};
		component.rebuild();
		component
	}

	pub fn has_content(&self) -> bool {
		self.has_content
	}

	pub fn set_expanded(&mut self, expanded: bool) {
		if self.expanded != expanded {
			self.expanded = expanded;
			self.rebuild();
		}
	}

	pub fn set_output_pad(&mut self, output_pad: usize) {
		self.output_pad = output_pad;
		self.rebuild();
	}

	fn rebuild(&mut self) {
		self.inner.clear();
		self.has_content = false;
		let options = EntryRenderOptions {
			expanded: self.expanded,
			key_text,
			key_hint,
		};
		let result = catch_unwind(AssertUnwindSafe(|| (self.renderer)(&self.entry, options)));
		let component = match result {
			Ok(component) => component,
			Err(payload) => {
				let message = payload
					.downcast_ref::<String>()
					.cloned()
					.or_else(|| payload.downcast_ref::<&str>().map(|s| (*s).to_string()))
					.unwrap_or_else(|| "Unknown error".to_string());
				let mut box_component =
					TuiBox::with_bg(self.output_pad, 1, Box::new(|text| theme().bg("customMessageBg", text)));
				box_component.add_child(Box::new(Text::with_padding(
					theme().fg(
						"error",
						&format!("[{}] renderer failed: {message}", self.entry.custom_type),
					),
					0,
					0,
				)));
				Some(Box::new(box_component) as Box<dyn Component>)
			}
		};
		if let Some(component) = component {
			self.inner
				.add_child(Box::new(rusty_tui::components::spacer::Spacer::new(1.0)));
			self.inner.add_child(component);
			self.has_content = true;
		}
	}
}

impl Component for CustomEntryComponent {
	fn render(&mut self, width: usize) -> Vec<String> {
		self.inner.render(width)
	}
	fn invalidate(&mut self) {
		self.inner.invalidate();
		self.rebuild();
	}
	fn handle_input(&mut self, data: &str) {
		self.inner.handle_input(data);
	}
	fn handle_mouse(&mut self, event: &TuiMouseEvent) -> Option<TuiMouseEventResult> {
		self.inner.handle_mouse(event)
	}
}
