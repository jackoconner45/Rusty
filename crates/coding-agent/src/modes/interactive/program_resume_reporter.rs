//! Port of `packages/coding-agent/src/modes/interactive/program-resume-reporter.ts`.

use std::rc::Rc;
use std::time::{SystemTime, UNIX_EPOCH};

use rusty_tui::program_resume::{
	ProgramResumeCommand, ProgramResumeSender, format_program_resume, format_program_resume_clear,
};

use crate::modes::interactive::tui_host::TuiHost;

pub struct ProgramResumeReporter {
	token: String,
	ui: Rc<dyn TuiHost>,
	get_resume_command: Box<dyn Fn() -> Option<ProgramResumeCommand>>,
	reported: Option<String>,
}

impl ProgramResumeReporter {
	pub fn new(
		token: String,
		ui: Rc<dyn TuiHost>,
		get_resume_command: Box<dyn Fn() -> Option<ProgramResumeCommand>>,
	) -> Self {
		Self {
			token,
			ui,
			get_resume_command,
			reported: None,
		}
	}

	fn command_key(command: &ProgramResumeCommand) -> String {
		format!("{command:?}")
	}

	pub fn report(&mut self) {
		let command = (self.get_resume_command)();
		let differs = match &command {
			Some(command) => self.reported.as_deref() != Some(Self::command_key(command).as_str()),
			None => self.reported.is_some(),
		};
		if differs {
			self.send(command);
		}
	}

	pub fn report_if_none(&mut self) {
		if self.reported.is_none() {
			self.report();
		}
	}

	pub fn report_again(&mut self) {
		let command = (self.get_resume_command)();
		if command.is_some() || self.reported.is_some() {
			self.send(command);
		}
	}

	pub fn clear(&mut self) {
		if self.reported.is_some() {
			self.send(None);
		}
	}

	fn send(&mut self, command: Option<ProgramResumeCommand>) {
		let time = SystemTime::now()
			.duration_since(UNIX_EPOCH)
			.map(|duration| duration.as_secs() as i64)
			.unwrap_or(0);
		let sender = ProgramResumeSender {
			token: self.token.clone(),
			pid: std::process::id() as i64,
			time,
		};
		let sequence = match command
			.as_ref()
			.and_then(|command| format_program_resume(command, &sender))
		{
			Some(sequence) => sequence,
			None => format_program_resume_clear(&sender),
		};
		self.reported = command.as_ref().map(Self::command_key);
		self.ui.terminal_write(&sequence);
	}
}
