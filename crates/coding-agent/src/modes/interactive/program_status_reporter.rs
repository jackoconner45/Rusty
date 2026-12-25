//! Port of `packages/coding-agent/src/modes/interactive/program-status-reporter.ts`.

use std::rc::Rc;

use rusty_tui::program_status::{ProgramKind, ProgramState, ProgramStatus};

use crate::config::APP_NAME;
use crate::core::agent_session::{AgentSessionEvent, CompactionReason, SessionMessage};
use crate::modes::interactive::tui_host::TuiHost;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BlockedStatus {
	pub kind: ProgramKind,
	pub message: String,
}

pub fn dialog_blocked_status(kind: ProgramKind, title: &str) -> BlockedStatus {
	let message = title
		.split('\n')
		.next()
		.unwrap_or("")
		.trim_end_matches('\r')
		.to_string();
	BlockedStatus { kind, message }
}

fn first_line(text: Option<&str>) -> String {
	let line = text
		.unwrap_or("")
		.split('\n')
		.next()
		.unwrap_or("")
		.trim_end_matches('\r')
		.trim();
	if line.is_empty() {
		"Error".to_string()
	} else {
		line.to_string()
	}
}

pub struct ProgramStatusReporter {
	ui: Rc<dyn TuiHost>,
	get_session_name: Box<dyn Fn() -> Option<String>>,
	run_active: bool,
	compacting: bool,
	run_result: ProgramStatus,
	resting_status: ProgramStatus,
	blocked: Vec<(String, BlockedStatus)>,
	last_report: Option<String>,
}

fn status(state: ProgramState) -> ProgramStatus {
	ProgramStatus {
		state,
		app: None,
		kind: None,
		message: None,
	}
}

impl ProgramStatusReporter {
	pub fn new(ui: Rc<dyn TuiHost>, get_session_name: Box<dyn Fn() -> Option<String>>) -> Self {
		Self {
			ui,
			get_session_name,
			run_active: false,
			compacting: false,
			run_result: status(ProgramState::Done),
			resting_status: status(ProgramState::Idle),
			blocked: Vec::new(),
			last_report: None,
		}
	}

	pub fn handle_event(&mut self, event: &AgentSessionEvent) {
		match event {
			AgentSessionEvent::AgentStart => {
				self.run_active = true;
				self.run_result = status(ProgramState::Done);
			}
			AgentSessionEvent::MessageEnd { message } => {
				let SessionMessage::Assistant(assistant) = message else {
					return;
				};
				self.run_result = if assistant.stop_reason == rusty_ai::StopReason::Error {
					ProgramStatus {
						state: ProgramState::Error,
						app: None,
						kind: None,
						message: Some(first_line(assistant.error_message.as_deref())),
					}
				} else {
					status(ProgramState::Done)
				};
			}
			AgentSessionEvent::CompactionStart { .. } => {
				self.compacting = true;
			}
			AgentSessionEvent::CompactionEnd {
				reason,
				aborted,
				error_message,
				..
			} => {
				self.compacting = false;
				if self.run_active {
					if *aborted {
						self.run_result = status(ProgramState::Idle);
					} else if let Some(error_message) = error_message {
						self.run_result = ProgramStatus {
							state: ProgramState::Error,
							app: None,
							kind: None,
							message: Some(first_line(Some(error_message))),
						};
					}
				} else if *aborted {
					self.resting_status = status(ProgramState::Idle);
				} else if *reason == CompactionReason::Manual {
					self.resting_status = if let Some(error_message) = error_message {
						ProgramStatus {
							state: ProgramState::Error,
							app: None,
							kind: None,
							message: Some(first_line(Some(error_message))),
						}
					} else {
						status(ProgramState::Done)
					};
				}
			}
			AgentSessionEvent::AgentSettled { aborted } => {
				self.run_active = false;
				self.resting_status = if *aborted {
					status(ProgramState::Idle)
				} else {
					self.run_result.clone()
				};
			}
			AgentSessionEvent::SessionInfoChanged { .. } => {}
			_ => return,
		}
		self.report();
	}

	pub fn set_blocked(&mut self, source: &str, status: Option<BlockedStatus>) {
		self.blocked.retain(|(key, _)| key != source);
		if let Some(status) = status {
			self.blocked.push((source.to_string(), status));
		}
		self.report();
	}

	pub fn reset(&mut self) {
		self.run_active = false;
		self.compacting = false;
		self.run_result = status(ProgramState::Done);
		self.resting_status = status(ProgramState::Idle);
		self.report();
	}

	pub fn report(&mut self) {
		let status = self.current_status();
		let key = format!("{status:?}");
		if self.last_report.as_deref() == Some(key.as_str()) {
			return;
		}
		self.last_report = Some(key);
		self.ui.set_program_status(status);
	}

	fn current_status(&self) -> ProgramStatus {
		if let Some((_, blocked)) = self.blocked.last() {
			return ProgramStatus {
				state: ProgramState::Blocked,
				app: Some(APP_NAME.to_string()),
				kind: Some(blocked.kind),
				message: Some(blocked.message.clone()),
			};
		}
		if self.compacting {
			return ProgramStatus {
				state: ProgramState::Working,
				app: Some(APP_NAME.to_string()),
				kind: None,
				message: Some("Compacting context".to_string()),
			};
		}
		let mut status = if self.run_active {
			status(ProgramState::Working)
		} else {
			self.resting_status.clone()
		};
		status.app = Some(APP_NAME.to_string());
		if matches!(status.state, ProgramState::Working | ProgramState::Done) {
			status.message = (self.get_session_name)();
		}
		status
	}
}
