//! Port of `packages/coding-agent/src/modes/interactive/components/status-indicator.ts`.

use std::cell::RefCell;
use std::rc::Rc;

use rusty_tui::components::loader::{Loader, LoaderIndicatorOptions, LoaderUi};
use rusty_tui::tui::Component;
use rusty_tui::utils::truncate_to_width;

use super::countdown_timer::CountdownTimer;
use super::keybinding_hints::key_text;
use crate::modes::interactive::theme::theme::theme;
use crate::modes::interactive::tui_host::TuiHost;

type ColorFn = Rc<dyn Fn(&str) -> String>;

struct LoaderUiAdapter(Rc<dyn TuiHost>);
impl LoaderUi for LoaderUiAdapter {
	fn request_render(&self) {
		self.0.request_render();
	}
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum StatusIndicatorKind {
	Working,
	Retry,
	Compaction,
	BranchSummary,
}

pub struct StatusIndicator {
	pub kind: StatusIndicatorKind,
	loader: Rc<RefCell<Loader>>,
	countdown: Option<CountdownTimer>,
}

impl StatusIndicator {
	pub fn new(
		kind: StatusIndicatorKind,
		ui: Rc<dyn TuiHost>,
		spinner_color_fn: Box<dyn Fn(&str) -> String>,
		message_color_fn: Box<dyn Fn(&str) -> String>,
		message: &str,
		indicator: Option<LoaderIndicatorOptions>,
	) -> Self {
		let loader_ui: Rc<dyn LoaderUi> = Rc::new(LoaderUiAdapter(ui));
		let loader = Loader::new(Some(loader_ui), spinner_color_fn, message_color_fn, message, indicator);
		Self {
			kind,
			loader: Rc::new(RefCell::new(loader)),
			countdown: None,
		}
	}

	pub fn render_in_border(&mut self, width: usize) -> String {
		let lines = self.loader.borrow_mut().render(width + 2);
		let line = lines.get(1).cloned().unwrap_or_default();
		let trimmed = line.trim_end();
		let text = if let Some(rest) = trimmed.strip_prefix(' ') {
			rest.trim_end()
		} else {
			trimmed
		};
		truncate_to_width(text, width, "", false)
	}

	pub fn render_spinner_in_border(&self, width: usize) -> String {
		let indicator = self.loader.borrow().get_rendered_indicator();
		truncate_to_width(&indicator, width, "", false)
	}

	pub fn set_message(&self, message: &str) {
		self.loader.borrow_mut().set_message(message);
	}

	pub fn dispose(&self) {
		if let Some(countdown) = &self.countdown {
			countdown.dispose();
		}
		self.loader.borrow_mut().stop();
	}

	pub fn interval_ms(&self) -> u64 {
		self.loader.borrow().interval_ms()
	}

	pub fn is_running(&self) -> bool {
		self.loader.borrow().is_running()
	}

	pub fn handle_interval(&self) {
		self.loader.borrow_mut().handle_interval();
	}
}

impl Component for StatusIndicator {
	fn render(&mut self, width: usize) -> Vec<String> {
		self.loader.borrow_mut().render(width)
	}

	fn invalidate(&mut self) {
		self.loader.borrow_mut().invalidate();
	}
}

pub struct WorkingStatusIndicator;

impl WorkingStatusIndicator {
	#[allow(clippy::new_ret_no_self)]
	pub fn new(
		ui: Rc<dyn TuiHost>,
		message: &str,
		indicator: Option<LoaderIndicatorOptions>,
		color_fn: Option<ColorFn>,
	) -> StatusIndicator {
		let color_fn = color_fn.unwrap_or_else(|| Rc::new(|text: &str| theme().fg("accent", text)));
		let message_fn = Rc::clone(&color_fn);
		StatusIndicator::new(
			StatusIndicatorKind::Working,
			ui,
			Box::new(move |text| color_fn(text)),
			Box::new(move |text| message_fn(text)),
			message,
			indicator,
		)
	}
}

pub struct RetryStatusIndicator;

impl RetryStatusIndicator {
	#[allow(clippy::new_ret_no_self)]
	pub fn new(ui: Rc<dyn TuiHost>, attempt: i32, max_attempts: i32, delay_ms: i64) -> StatusIndicator {
		let retry_message = move |seconds: i32| {
			format!(
				"Retrying ({attempt}/{max_attempts}) in {seconds}s... ({} to cancel)",
				key_text("app.interrupt")
			)
		};
		let initial = retry_message((delay_ms as f64 / 1000.0).ceil() as i32);
		let mut indicator = StatusIndicator::new(
			StatusIndicatorKind::Retry,
			Rc::clone(&ui),
			Box::new(|spinner| theme().fg("warning", spinner)),
			Box::new(|text| theme().fg("muted", text)),
			&initial,
			None,
		);
		let loader = Rc::clone(&indicator.loader);
		let countdown = CountdownTimer::new(
			delay_ms.max(0) as u64,
			Some(ui),
			Box::new(move |seconds| {
				loader.borrow_mut().set_message(&retry_message(seconds as i32));
			}),
			Box::new(|| {}),
		);
		indicator.countdown = Some(countdown);
		indicator
	}
}

pub type CompactionStatusReason = crate::core::agent_session::CompactionReason;

pub struct CompactionStatusIndicator;

impl CompactionStatusIndicator {
	#[allow(clippy::new_ret_no_self)]
	pub fn new(ui: Rc<dyn TuiHost>, reason: CompactionStatusReason, color_fn: Option<ColorFn>) -> StatusIndicator {
		let cancel_hint = format!("({} to cancel)", key_text("app.interrupt"));
		let label = match reason {
			CompactionStatusReason::Manual => format!("Compacting context... {cancel_hint}"),
			CompactionStatusReason::Overflow => format!("Context overflow detected, Auto-compacting... {cancel_hint}"),
			CompactionStatusReason::Threshold => format!("Auto-compacting... {cancel_hint}"),
		};
		let spinner_fn = color_fn
			.clone()
			.unwrap_or_else(|| Rc::new(|text: &str| theme().fg("accent", text)));
		let message_fn = color_fn.unwrap_or_else(|| Rc::new(|text: &str| theme().fg("muted", text)));
		StatusIndicator::new(
			StatusIndicatorKind::Compaction,
			ui,
			Box::new(move |text| spinner_fn(text)),
			Box::new(move |text| message_fn(text)),
			&label,
			None,
		)
	}
}

pub struct BranchSummaryStatusIndicator;

impl BranchSummaryStatusIndicator {
	#[allow(clippy::new_ret_no_self)]
	pub fn new(ui: Rc<dyn TuiHost>) -> StatusIndicator {
		let message = format!("Summarizing branch... ({} to cancel)", key_text("app.interrupt"));
		StatusIndicator::new(
			StatusIndicatorKind::BranchSummary,
			ui,
			Box::new(|spinner| theme().fg("accent", spinner)),
			Box::new(|text| theme().fg("muted", text)),
			&message,
			None,
		)
	}
}

#[derive(Clone, Default)]
pub struct IdleStatus;

impl Component for IdleStatus {
	fn render(&mut self, width: usize) -> Vec<String> {
		let empty_line = " ".repeat(width);
		vec![empty_line.clone(), empty_line]
	}

	fn invalidate(&mut self) {}
}
