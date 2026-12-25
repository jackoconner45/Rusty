//! Port of `packages/coding-agent/src/modes/interactive/components/bash-execution.ts`.

use std::rc::Rc;

use rusty_tui::components::loader::{Loader, LoaderIndicatorOptions, LoaderUi};
use rusty_tui::components::text::Text;
use rusty_tui::tui::Component;

use super::dynamic_border::DynamicBorder;
use super::keybinding_hints::{key_hint, key_text};
use super::visual_truncate::{VisualKeep, truncate_to_visual_lines};
use crate::core::messages::bash_truncation_note;
use crate::core::tools::truncate::{
	DEFAULT_MAX_BYTES, DEFAULT_MAX_LINES, TruncationOptions, TruncationResult, truncate_tail,
};
use crate::modes::interactive::theme::theme::theme;
use crate::modes::interactive::tui_host::TuiHost;
use crate::utils::ansi::strip_ansi;

const PREVIEW_LINES: usize = 20;

struct LoaderUiAdapter(Rc<dyn TuiHost>);
impl LoaderUi for LoaderUiAdapter {
	fn request_render(&self) {
		self.0.request_render();
	}
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum BashStatus {
	Running,
	Complete,
	Cancelled,
	Error,
}

pub struct BashExecutionComponent {
	command: String,
	output_lines: Vec<String>,
	status: BashStatus,
	exit_code: Option<i32>,
	loader: Loader,
	truncation_result: Option<TruncationResult>,
	full_output_path: Option<String>,
	full_output_error: Option<String>,
	expanded: bool,
	color_key: &'static str,
	output_pad: usize,
}

impl BashExecutionComponent {
	pub fn new(command: &str, ui: Rc<dyn TuiHost>, exclude_from_context: bool, output_pad: usize) -> Self {
		let color_key = if exclude_from_context { "dim" } else { "bashMode" };
		let message = format!("Running... ({} to cancel)", key_text("app.interrupt"));
		let ui_adapter: Rc<dyn LoaderUi> = Rc::new(LoaderUiAdapter(ui));
		let loader = Loader::new(
			Some(ui_adapter),
			Box::new(move |spinner| theme().fg(color_key, spinner)),
			Box::new(|text| theme().fg("muted", text)),
			&message,
			None::<LoaderIndicatorOptions>,
		);
		Self {
			command: command.to_string(),
			output_lines: Vec::new(),
			status: BashStatus::Running,
			exit_code: None,
			loader,
			truncation_result: None,
			full_output_path: None,
			full_output_error: None,
			expanded: false,
			color_key,
			output_pad,
		}
	}

	pub fn set_expanded(&mut self, expanded: bool) {
		self.expanded = expanded;
	}

	pub fn set_output_pad(&mut self, output_pad: usize) {
		self.output_pad = output_pad;
	}

	pub fn append_output(&mut self, chunk: &str) {
		let clean = strip_ansi(chunk).replace("\r\n", "\n").replace('\r', "\n");
		let new_lines: Vec<&str> = clean.split('\n').collect();
		if !self.output_lines.is_empty() && !new_lines.is_empty() {
			let last = self.output_lines.len() - 1;
			self.output_lines[last].push_str(new_lines[0]);
			self.output_lines
				.extend(new_lines[1..].iter().map(|line| (*line).to_string()));
		} else {
			self.output_lines
				.extend(new_lines.iter().map(|line| (*line).to_string()));
		}
	}

	pub fn set_complete(
		&mut self,
		exit_code: Option<i32>,
		cancelled: bool,
		truncation_result: Option<TruncationResult>,
		full_output_path: Option<String>,
		full_output_error: Option<String>,
	) {
		self.exit_code = exit_code;
		self.status = if cancelled {
			BashStatus::Cancelled
		} else if exit_code.is_some_and(|code| code != 0) {
			BashStatus::Error
		} else {
			BashStatus::Complete
		};
		self.truncation_result = truncation_result;
		self.full_output_path = full_output_path;
		self.full_output_error = full_output_error;
		self.loader.stop();
	}

	pub fn get_output(&self) -> String {
		self.output_lines.join("\n")
	}

	pub fn get_command(&self) -> String {
		self.command.clone()
	}

	pub fn handle_interval(&mut self) {
		self.loader.handle_interval();
	}

	pub fn interval_ms(&self) -> u64 {
		self.loader.interval_ms()
	}

	pub fn is_running(&self) -> bool {
		self.status == BashStatus::Running
	}
}

impl Component for BashExecutionComponent {
	fn render(&mut self, width: usize) -> Vec<String> {
		let th = theme();
		let color_key = self.color_key;
		let mut top = DynamicBorder::new(Some(Box::new(move |text| theme().fg(color_key, text))));
		let mut bottom = DynamicBorder::new(Some(Box::new(move |text| theme().fg(color_key, text))));
		let mut lines = vec![String::new()];
		lines.extend(top.render(width));

		let full_output = self.output_lines.join("\n");
		let context_truncation = truncate_tail(
			&full_output,
			TruncationOptions {
				max_lines: Some(DEFAULT_MAX_LINES),
				max_bytes: Some(DEFAULT_MAX_BYTES),
			},
		);
		let available_lines: Vec<&str> = if context_truncation.content.is_empty() {
			Vec::new()
		} else {
			context_truncation.content.split('\n').collect()
		};
		let preview_start = available_lines.len().saturating_sub(PREVIEW_LINES);
		let preview_lines = &available_lines[preview_start..];
		let hidden_line_count = available_lines.len().saturating_sub(preview_lines.len());

		lines.extend(
			Text::with_padding(
				th.fg(self.color_key, &th.bold(&format!("$ {}", self.command))),
				self.output_pad,
				0,
			)
			.render(width),
		);
		if !available_lines.is_empty() {
			if self.expanded {
				let display_text = available_lines
					.iter()
					.map(|line| th.fg("muted", line))
					.collect::<Vec<_>>()
					.join("\n");
				lines.extend(Text::with_padding(format!("\n{display_text}"), self.output_pad, 0).render(width));
			} else {
				let styled_output = preview_lines
					.iter()
					.map(|line| th.fg("muted", line))
					.collect::<Vec<_>>()
					.join("\n");
				let styled_input = format!("\n{styled_output}");
				let preview =
					truncate_to_visual_lines(&styled_input, PREVIEW_LINES, width, self.output_pad, VisualKeep::End);
				lines.extend(preview.visual_lines);
			}
		}
		if self.status == BashStatus::Running {
			lines.extend(self.loader.render(width));
		} else {
			let mut status_parts = Vec::new();
			if hidden_line_count > 0 {
				if self.expanded {
					status_parts.push(format!(
						"{}{}{}",
						th.fg("muted", "("),
						key_hint("app.tools.expand", "to collapse"),
						th.fg("muted", ")")
					));
				} else {
					status_parts.push(format!(
						"{}{}{}",
						th.fg("muted", &format!("... {hidden_line_count} more lines (")),
						key_hint("app.tools.expand", "to expand"),
						th.fg("muted", ")")
					));
				}
			}
			if self.status == BashStatus::Cancelled {
				status_parts.push(th.fg("warning", "(cancelled)"));
			} else if self.status == BashStatus::Error {
				let code = self.exit_code.unwrap_or_default();
				status_parts.push(th.fg("error", &format!("(exit {code})")));
			}
			let was_truncated =
				self.truncation_result.as_ref().is_some_and(|r| r.truncated) || context_truncation.truncated;
			if was_truncated {
				status_parts.push(th.fg(
					"warning",
					&bash_truncation_note(self.full_output_path.as_deref(), self.full_output_error.as_deref()),
				));
			}
			if !status_parts.is_empty() {
				lines.extend(
					Text::with_padding(format!("\n{}", status_parts.join("\n")), self.output_pad, 0).render(width),
				);
			}
		}
		lines.extend(bottom.render(width));
		lines
	}

	fn invalidate(&mut self) {
		self.loader.invalidate();
	}
}
