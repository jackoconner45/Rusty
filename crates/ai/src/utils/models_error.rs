//! Port of `packages/ai/src/utils/models-error.ts`.

use crate::utils::diagnostics::format_thrown_value;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ModelsErrorCode {
	ModelSource,
	ModelValidation,
	Provider,
	Stream,
	Auth,
	OAuth,
}

#[derive(Clone, Debug, PartialEq, thiserror::Error)]
#[error("{message}")]
pub struct ModelsError {
	pub code: ModelsErrorCode,
	pub message: String,
}

impl ModelsError {
	pub fn new(code: ModelsErrorCode, message: impl Into<String>, cause: Option<&dyn std::error::Error>) -> Self {
		let message = message.into();
		Self {
			code,
			message: with_cause_detail(&message, cause),
		}
	}
}

fn with_cause_detail(message: &str, cause: Option<&dyn std::error::Error>) -> String {
	let Some(cause) = cause else {
		return message.to_string();
	};
	let detail = format_thrown_value(cause);
	let detail = detail.trim();
	if detail.is_empty() || message.contains(detail) {
		return message.to_string();
	}
	format!("{message}: {detail}")
}
