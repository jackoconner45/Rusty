//! Port of `packages/coding-agent/src/modes/interactive/components/extension-input.ts` (inert).

use std::cell::RefCell;
use std::rc::Rc;

use rusty_tui::components::input::Input;
use rusty_tui::components::text::Text;
use rusty_tui::tui::Component;

use super::countdown_timer::CountdownTimer;
use super::dynamic_border::DynamicBorder;
use super::keybinding_hints::{get_keybindings, key_hint};
use crate::modes::interactive::theme::theme::theme;
use crate::modes::interactive::tui_host::TuiHost;

pub struct ExtensionInputOptions {
	pub ui: Option<Rc<dyn TuiHost>>,
	pub timeout: Option<u64>,
	pub initial_value: Option<String>,
	pub description: Option<String>,
}

pub struct ExtensionInputComponent {
	input: Input,
	on_submit: Box<dyn FnMut(String)>,
	on_cancel: Rc<RefCell<Box<dyn FnMut()>>>,
	title: Rc<RefCell<String>>,
	countdown: Option<CountdownTimer>,
	description: Option<String>,
	focused: bool,
}

impl ExtensionInputComponent {
	pub fn new(
		title: &str,
		_placeholder: Option<&str>,
		on_submit: Box<dyn FnMut(String)>,
		on_cancel: Box<dyn FnMut()>,
		opts: Option<ExtensionInputOptions>,
	) -> Self {
		let opts = opts.unwrap_or(ExtensionInputOptions {
			ui: None,
			timeout: None,
			initial_value: None,
			description: None,
		});
		let base_title = title.to_string();
		let title_state = Rc::new(RefCell::new(theme().fg("accent", title)));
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
						*title_for_tick.borrow_mut() = theme().fg("accent", &format!("{base_for_tick} ({seconds}s)"));
					}),
					Box::new(move || (cancel_for_expire.borrow_mut())()),
				))
			} else {
				None
			};
		let mut input = Input::default();
		if let Some(initial_value) = opts.initial_value {
			input.set_value(initial_value);
		}
		Self {
			input,
			on_submit,
			on_cancel,
			title: title_state,
			countdown,
			description: opts.description,
			focused: false,
		}
	}

	pub fn focused(&self) -> bool {
		self.focused
	}

	pub fn set_focused(&mut self, focused: bool) {
		self.focused = focused;
		self.input.focused = focused;
	}

	pub fn dispose(&self) {
		if let Some(countdown) = &self.countdown {
			countdown.dispose();
		}
	}
}

impl Component for ExtensionInputComponent {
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
		lines.extend(self.input.render(width));
		lines.push(String::new());
		lines.extend(
			Text::with_padding(
				format!(
					"{}  {}",
					key_hint("tui.select.confirm", "submit"),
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
		if keybindings.matches(key_data, "tui.select.confirm") || key_data == "\n" {
			(self.on_submit)(self.input.get_value().to_string());
		} else if keybindings.matches(key_data, "tui.select.cancel") {
			(self.on_cancel.borrow_mut())();
		} else {
			self.input.handle_input(key_data);
		}
	}

	fn invalidate(&mut self) {
		self.input.invalidate();
	}

	fn is_focusable(&self) -> bool {
		true
	}

	fn set_focused(&mut self, focused: bool) {
		self.focused = focused;
		self.input.focused = focused;
	}

	fn focused(&self) -> bool {
		self.focused
	}

	fn captures_viewport_input(&self) -> bool {
		true
	}
}
