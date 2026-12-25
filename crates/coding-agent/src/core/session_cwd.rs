//! Port of `packages/coding-agent/src/core/session-cwd.ts`.

use std::path::Path;

use crate::core::session_manager::SessionManager;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SessionCwdIssue {
	pub session_file: Option<String>,
	pub session_cwd: String,
	pub fallback_cwd: String,
}

pub trait SessionCwdSource {
	fn get_cwd(&self) -> &str;
	fn get_session_file(&self) -> Option<String>;
}

impl SessionCwdSource for SessionManager {
	fn get_cwd(&self) -> &str {
		SessionManager::get_cwd(self)
	}

	fn get_session_file(&self) -> Option<String> {
		SessionManager::get_session_file(self).map(|path| path.to_string_lossy().into_owned())
	}
}

pub fn get_missing_session_cwd_issue(
	session_manager: &impl SessionCwdSource,
	fallback_cwd: &str,
) -> Option<SessionCwdIssue> {
	let session_file = session_manager.get_session_file()?;
	let session_cwd = session_manager.get_cwd();
	if session_cwd.is_empty() || Path::new(session_cwd).exists() {
		return None;
	}
	Some(SessionCwdIssue {
		session_file: Some(session_file),
		session_cwd: session_cwd.to_string(),
		fallback_cwd: fallback_cwd.to_string(),
	})
}

pub fn format_missing_session_cwd_error(issue: &SessionCwdIssue) -> String {
	let session_file = issue
		.session_file
		.as_ref()
		.map(|file| format!("\nSession file: {file}"))
		.unwrap_or_default();
	format!(
		"Stored session working directory does not exist: {}{session_file}\nCurrent working directory: {}",
		issue.session_cwd, issue.fallback_cwd
	)
}

pub fn format_missing_session_cwd_prompt(issue: &SessionCwdIssue) -> String {
	format!("Session cwd does not exist: {}", issue.session_cwd)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MissingSessionCwdChoice {
	Continue,
	Fork,
}

/// Prompt options for a missing session cwd; `None` cancels.
pub fn get_missing_session_cwd_options(issue: &SessionCwdIssue) -> Vec<(String, Option<MissingSessionCwdChoice>)> {
	vec![
		(
			format!("Continue in {} (asks again next time)", issue.fallback_cwd),
			Some(MissingSessionCwdChoice::Continue),
		),
		(
			format!("Fork into {} (new session ID, original kept)", issue.fallback_cwd),
			Some(MissingSessionCwdChoice::Fork),
		),
		("Cancel".to_string(), None),
	]
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MissingSessionCwdError {
	pub issue: SessionCwdIssue,
}

impl std::fmt::Display for MissingSessionCwdError {
	fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
		formatter.write_str(&format_missing_session_cwd_error(&self.issue))
	}
}

impl std::error::Error for MissingSessionCwdError {}

pub fn assert_session_cwd_exists(
	session_manager: &impl SessionCwdSource,
	fallback_cwd: &str,
) -> Result<(), MissingSessionCwdError> {
	match get_missing_session_cwd_issue(session_manager, fallback_cwd) {
		Some(issue) => Err(MissingSessionCwdError { issue }),
		None => Ok(()),
	}
}

#[cfg(test)]
mod tests {
	use super::*;

	struct FakeSession {
		cwd: String,
		file: Option<String>,
	}

	impl SessionCwdSource for FakeSession {
		fn get_cwd(&self) -> &str {
			&self.cwd
		}

		fn get_session_file(&self) -> Option<String> {
			self.file.clone()
		}
	}

	#[test]
	fn missing_cwd_reports_issue() {
		let session = FakeSession {
			cwd: "/definitely/missing/rusty-cwd".into(),
			file: Some("/sessions/a.jsonl".into()),
		};
		let issue = get_missing_session_cwd_issue(&session, "/tmp").unwrap();
		assert_eq!(issue.session_cwd, "/definitely/missing/rusty-cwd");
		assert!(format_missing_session_cwd_error(&issue).contains("Session file: /sessions/a.jsonl"));
		assert!(assert_session_cwd_exists(&session, "/tmp").is_err());
	}

	#[test]
	fn existing_cwd_is_fine() {
		let session = FakeSession {
			cwd: "/tmp".into(),
			file: Some("/sessions/a.jsonl".into()),
		};
		assert!(get_missing_session_cwd_issue(&session, "/tmp").is_none());
	}
}
