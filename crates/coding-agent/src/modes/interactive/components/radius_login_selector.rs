//! Port of `packages/coding-agent/src/modes/interactive/components/radius-login-selector.ts`.

use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::time::Instant;

use rusty_tui::components::text::Text;
use rusty_tui::tui::{Component, TuiMouseEvent, TuiMouseEventResult};

use super::extension_selector::{ExtensionSelectorComponent, ExtensionSelectorOptions};
use super::provider_brand::{radius_shimmer, start_brand_animation};
use crate::modes::interactive::theme::theme::theme;
use crate::modes::interactive::tui_host::TuiHost;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RadiusOption {
	pub label: String,
	pub text: String,
}

fn stop_timer(host: &Rc<dyn TuiHost>, slot: &Rc<RefCell<Option<u64>>>, animating: &Rc<Cell<bool>>) {
	if let Some(id) = slot.borrow_mut().take() {
		host.clear_interval(id);
	}
	animating.set(false);
}

pub struct RadiusLoginMenuComponent {
	inner: ExtensionSelectorComponent,
	radius_option: RadiusOption,
	animation_start: Instant,
	host: Rc<dyn TuiHost>,
	timer: Rc<RefCell<Option<u64>>>,
	animating: Rc<Cell<bool>>,
}

impl RadiusLoginMenuComponent {
	pub fn dispose(&mut self) {
		stop_timer(&self.host, &self.timer, &self.animating);
		self.inner.dispose();
	}
}

impl Component for RadiusLoginMenuComponent {
	fn render(&mut self, width: usize) -> Vec<String> {
		let mut lines = Component::render(&mut self.inner, width);
		let th = theme();
		let plain_selected = format!(
			"{}{}",
			th.fg("accent", "→ "),
			th.fg("accent", &self.radius_option.label)
		);
		let selected_line = Text::with_padding(plain_selected, 1, 0)
			.render(width)
			.into_iter()
			.next();
		let Some(selected_line) = selected_line else {
			self.animating.set(false);
			return lines;
		};
		let index = lines.iter().position(|line| *line == selected_line);
		self.animating.set(index.is_some());
		if let Some(index) = index {
			let elapsed_ms = self.animation_start.elapsed().as_secs_f64() * 1000.0;
			let suffix = self
				.radius_option
				.label
				.strip_prefix(&self.radius_option.text)
				.unwrap_or(&self.radius_option.label);
			let animated = format!(
				"{}{}{}",
				th.fg("accent", "→ "),
				radius_shimmer(&self.radius_option.text, elapsed_ms),
				suffix
			);
			if let Some(line) = Text::with_padding(animated, 1, 0).render(width).into_iter().next() {
				lines[index] = line;
			}
		}
		lines
	}

	fn handle_input(&mut self, data: &str) {
		Component::handle_input(&mut self.inner, data);
	}

	fn handle_mouse(&mut self, event: &TuiMouseEvent) -> Option<TuiMouseEventResult> {
		Component::handle_mouse(&mut self.inner, event)
	}

	fn invalidate(&mut self) {
		Component::invalidate(&mut self.inner);
	}
}

impl Drop for RadiusLoginMenuComponent {
	fn drop(&mut self) {
		stop_timer(&self.host, &self.timer, &self.animating);
		self.inner.dispose();
	}
}

pub fn create_login_menu_selector(
	ui: Rc<dyn TuiHost>,
	title: &str,
	options: Vec<String>,
	radius_option: RadiusOption,
	on_select: Box<dyn FnMut(String)>,
	on_cancel: Box<dyn FnMut()>,
) -> RadiusLoginMenuComponent {
	let timer: Rc<RefCell<Option<u64>>> = Rc::new(RefCell::new(None));
	let animating = Rc::new(Cell::new(false));
	let mut on_select = on_select;
	let mut on_cancel = on_cancel;
	let select_host = Rc::clone(&ui);
	let select_timer = Rc::clone(&timer);
	let select_animating = Rc::clone(&animating);
	let wrapped_select = Box::new(move |option: String| {
		stop_timer(&select_host, &select_timer, &select_animating);
		on_select(option);
	});
	let cancel_host = Rc::clone(&ui);
	let cancel_timer = Rc::clone(&timer);
	let cancel_animating = Rc::clone(&animating);
	let wrapped_cancel = Box::new(move || {
		stop_timer(&cancel_host, &cancel_timer, &cancel_animating);
		on_cancel();
	});
	let inner = ExtensionSelectorComponent::new(
		title,
		options,
		wrapped_select,
		wrapped_cancel,
		Some(ExtensionSelectorOptions {
			ui: Some(Rc::clone(&ui)),
			timeout: None,
			on_toggle_tools_expanded: None,
			description: None,
		}),
	);
	let timer_id = start_brand_animation(Rc::clone(&ui), Rc::clone(&animating));
	*timer.borrow_mut() = timer_id;
	RadiusLoginMenuComponent {
		inner,
		radius_option,
		animation_start: Instant::now(),
		host: ui,
		timer,
		animating,
	}
}
