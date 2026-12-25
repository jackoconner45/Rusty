//! Port of `packages/tui/src/program-status.ts` (OSC 7501).

use crate::utils::replace_control_characters;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ProgramState {
	Idle,
	Working,
	Blocked,
	Done,
	Error,
	Clear,
}

impl ProgramState {
	fn as_str(self) -> &'static str {
		match self {
			ProgramState::Idle => "idle",
			ProgramState::Working => "working",
			ProgramState::Blocked => "blocked",
			ProgramState::Done => "done",
			ProgramState::Error => "error",
			ProgramState::Clear => "clear",
		}
	}
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ProgramKind {
	Permission,
	Question,
	Auth,
}

impl ProgramKind {
	fn as_str(self) -> &'static str {
		match self {
			ProgramKind::Permission => "permission",
			ProgramKind::Question => "question",
			ProgramKind::Auth => "auth",
		}
	}
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProgramStatus {
	pub state: ProgramState,
	pub app: Option<String>,
	pub kind: Option<ProgramKind>,
	pub message: Option<String>,
}

/// Feature detection query. A supporting terminal replies with the same body.
pub const PROGRAM_STATUS_QUERY: &str = "\x1b]7501;?\x1b\\";

/// Whether a sequence is the reply to [`PROGRAM_STATUS_QUERY`].
pub fn is_program_status_reply(sequence: &str) -> bool {
	let Some(rest) = sequence.strip_prefix("\x1b]7501;?") else {
		return false;
	};
	let body = if let Some(body) = rest.strip_suffix("\x1b\\") {
		body
	} else if let Some(body) = rest.strip_suffix('\x07') {
		body
	} else {
		return false;
	};
	!body.chars().any(|c| c == '\x07' || c == '\x1b')
}

const MAX_MESSAGE_BYTES: usize = 2048;

fn truncate_utf8(text: &str, max_bytes: usize) -> String {
	if text.len() <= max_bytes {
		return text.to_string();
	}
	let mut bytes = 0usize;
	let mut end = 0usize;
	for ch in text.chars() {
		let size = ch.len_utf8();
		if bytes + size > max_bytes {
			break;
		}
		bytes += size;
		end += size;
	}
	text[..end].to_string()
}

fn is_valid_app(app: &str) -> bool {
	let len = app.chars().count();
	(1..=32).contains(&len)
		&& app
			.chars()
			.all(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '.' | '+' | '-'))
}

const BASE64: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";

fn base64_encode(bytes: &[u8]) -> String {
	let mut out = String::new();
	for chunk in bytes.chunks(3) {
		let b0 = chunk[0] as u32;
		let b1 = chunk.get(1).copied().unwrap_or(0) as u32;
		let b2 = chunk.get(2).copied().unwrap_or(0) as u32;
		let n = (b0 << 16) | (b1 << 8) | b2;
		out.push(BASE64[(n >> 18) as usize & 63] as char);
		out.push(BASE64[(n >> 12) as usize & 63] as char);
		if chunk.len() > 1 {
			out.push(BASE64[(n >> 6) as usize & 63] as char);
		} else {
			out.push('=');
		}
		if chunk.len() > 2 {
			out.push(BASE64[n as usize & 63] as char);
		} else {
			out.push('=');
		}
	}
	out
}

/// Encode a status report. Control characters in the message become spaces.
pub fn format_program_status(status: &ProgramStatus) -> String {
	let mut pairs: Vec<String> = vec![format!("state={}", status.state.as_str())];
	if let Some(app) = &status.app
		&& is_valid_app(app)
	{
		pairs.push(format!("app={}", app));
	}
	if status.state == ProgramState::Blocked
		&& let Some(kind) = status.kind
	{
		pairs.push(format!("kind={}", kind.as_str()));
	}
	let message = truncate_utf8(
		replace_control_characters(status.message.as_deref().unwrap_or("")).trim(),
		MAX_MESSAGE_BYTES,
	);
	if !message.is_empty() {
		pairs.push(format!("msg={}", base64_encode(message.as_bytes())));
	}
	format!("\x1b]7501;{}\x1b\\", pairs.join(":"))
}

#[cfg(test)]
mod tests {
	use super::*;

	#[test]
	fn formats_working_status() {
		let status = ProgramStatus {
			state: ProgramState::Working,
			app: Some("pi".to_string()),
			kind: None,
			message: Some("thinking".to_string()),
		};
		let sequence = format_program_status(&status);
		assert_eq!(sequence, "\x1b]7501;state=working:app=pi:msg=dGhpbmtpbmc=\x1b\\");
	}

	#[test]
	fn omits_invalid_app_and_adds_kind() {
		let status = ProgramStatus {
			state: ProgramState::Blocked,
			app: Some("bad app".to_string()),
			kind: Some(ProgramKind::Auth),
			message: None,
		};
		assert_eq!(
			format_program_status(&status),
			"\x1b]7501;state=blocked:kind=auth\x1b\\"
		);
	}

	#[test]
	fn detects_reply() {
		assert!(is_program_status_reply("\x1b]7501;?\x1b\\"));
		assert!(is_program_status_reply("\x1b]7501;?\x07"));
		assert!(!is_program_status_reply("\x1b]7501;state=idle\x1b\\"));
	}
}
