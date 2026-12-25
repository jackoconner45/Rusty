//! Port of `packages/ai/src/utils/diagnostics.ts`.

use std::time::{SystemTime, UNIX_EPOCH};

use crate::types::{AssistantMessage, AssistantMessageDiagnostic, DiagnosticErrorInfo, JsonObject};

pub fn now_ms() -> i64 {
	SystemTime::now()
		.duration_since(UNIX_EPOCH)
		.map(|value| value.as_millis() as i64)
		.unwrap_or(0)
}

pub fn format_thrown_value(error: &dyn std::error::Error) -> String {
	let message = error.to_string();
	if message.is_empty() {
		String::from("Error")
	} else {
		message
	}
}

pub fn extract_diagnostic_error(error: &dyn std::error::Error) -> DiagnosticErrorInfo {
	DiagnosticErrorInfo {
		name: None,
		message: format_thrown_value(error),
		stack: None,
		code: None,
	}
}

pub fn create_assistant_message_diagnostic(
	diagnostic_type: impl Into<String>,
	error: &dyn std::error::Error,
	details: Option<JsonObject>,
) -> AssistantMessageDiagnostic {
	AssistantMessageDiagnostic {
		diagnostic_type: diagnostic_type.into(),
		timestamp: now_ms(),
		error: Some(extract_diagnostic_error(error)),
		details,
	}
}

pub fn append_assistant_message_diagnostic(message: &mut AssistantMessage, diagnostic: AssistantMessageDiagnostic) {
	message.diagnostics.get_or_insert_with(Vec::new).push(diagnostic);
}
