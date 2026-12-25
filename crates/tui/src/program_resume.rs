//! Port of `packages/tui/src/program-resume.ts` (OSC 7577).

use std::collections::HashMap;

use sha2::{Digest, Sha256};

use crate::terminal_image::base64_encode;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProgramResumeCommand {
	pub argv: Vec<String>,
	pub cwd: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProgramResumeSender {
	pub token: String,
	pub pid: i64,
	pub time: i64,
}

pub const PROGRAM_RESUME_TOKEN_ENV: &str = "OSC7577_TOKEN";

const MAX_SEQUENCE_BYTES: usize = 2048;
const MAX_ARGV_ELEMENTS: usize = 64;

/// Remove the token from the environment map and return it.
pub fn take_program_resume_token(env: &mut HashMap<String, String>) -> Option<String> {
	let token = env.remove(PROGRAM_RESUME_TOKEN_ENV)?;
	if token.is_empty() { None } else { Some(token) }
}

fn is_control_char(ch: char) -> bool {
	let code = ch as u32;
	code <= 0x1f || (0x7f..=0x9f).contains(&code)
}

fn is_reportable_text(text: &str) -> bool {
	!text.chars().any(is_control_char)
}

fn is_absolute(path: &str) -> bool {
	path.starts_with('/') || path.starts_with('\\') || (path.len() > 1 && path.as_bytes()[1] == b':')
}

fn is_reportable_command(command: &ProgramResumeCommand) -> bool {
	if command.argv.is_empty() || command.argv.len() > MAX_ARGV_ELEMENTS {
		return false;
	}
	let program = &command.argv[0];
	let is_bare_name =
		!program.is_empty() && !program.starts_with('-') && !program.contains('/') && !program.contains('\\');
	if !is_bare_name && !is_absolute(program) {
		return false;
	}
	if let Some(cwd) = &command.cwd
		&& !(is_absolute(cwd) && is_reportable_text(cwd))
	{
		return false;
	}
	command.argv.iter().all(|arg| is_reportable_text(arg))
}

fn encode_text(text: &str) -> String {
	base64_encode(text.as_bytes())
}

fn sha256_hex(input: &str) -> String {
	let digest = Sha256::digest(input.as_bytes());
	let mut out = String::with_capacity(64);
	for byte in digest {
		out.push_str(&format!("{:02x}", byte));
	}
	out
}

fn format_report(pairs: &[String], sender: &ProgramResumeSender) -> String {
	let body = format!("pid={}:time={}:{}", sender.pid, sender.time, pairs.join(":"));
	let mac = sha256_hex(&format!("{}:{}", body, sender.token));
	format!("\x1b]7577;{}:mac={}\x1b\\", body, mac)
}

/// Encode a report of `command`, or `None` when the protocol cannot carry it.
pub fn format_program_resume(command: &ProgramResumeCommand, sender: &ProgramResumeSender) -> Option<String> {
	if !is_reportable_command(command) {
		return None;
	}
	let mut pairs = vec![format!(
		"argv={}",
		command
			.argv
			.iter()
			.map(|arg| encode_text(arg))
			.collect::<Vec<_>>()
			.join(",")
	)];
	if let Some(cwd) = &command.cwd {
		pairs.push(format!("cwd={}", encode_text(cwd)));
	}
	let sequence = format_report(&pairs, sender);
	if sequence.len() <= MAX_SEQUENCE_BYTES {
		Some(sequence)
	} else {
		None
	}
}

/// Encode a report that removes the sender's command.
pub fn format_program_resume_clear(sender: &ProgramResumeSender) -> String {
	format_report(&["clear=1".to_string()], sender)
}

#[cfg(test)]
mod tests {
	use super::*;

	#[test]
	fn rejects_relative_program() {
		let command = ProgramResumeCommand {
			argv: vec!["./run".to_string()],
			cwd: None,
		};
		let sender = ProgramResumeSender {
			token: "t".to_string(),
			pid: 1,
			time: 2,
		};
		assert!(format_program_resume(&command, &sender).is_none());
	}

	#[test]
	fn formats_reports() {
		let command = ProgramResumeCommand {
			argv: vec!["pi".to_string(), "--continue".to_string()],
			cwd: Some("/tmp".to_string()),
		};
		let sender = ProgramResumeSender {
			token: "secret".to_string(),
			pid: 42,
			time: 100,
		};
		let sequence = format_program_resume(&command, &sender).unwrap();
		assert!(sequence.starts_with("\x1b]7577;pid=42:time=100:argv="));
		assert!(sequence.contains(":mac="));
		assert!(sequence.ends_with("\x1b\\"));
	}

	#[test]
	fn token_taken_once() {
		let mut env = HashMap::new();
		env.insert(PROGRAM_RESUME_TOKEN_ENV.to_string(), "abc".to_string());
		assert_eq!(take_program_resume_token(&mut env), Some("abc".to_string()));
		assert_eq!(take_program_resume_token(&mut env), None);
	}

	#[test]
	fn clear_report() {
		let sender = ProgramResumeSender {
			token: "t".to_string(),
			pid: 7,
			time: 9,
		};
		let sequence = format_program_resume_clear(&sender);
		assert!(sequence.starts_with("\x1b]7577;pid=7:time=9:clear=1:mac="));
		assert!(sequence.ends_with("\x1b\\"));
	}
}
