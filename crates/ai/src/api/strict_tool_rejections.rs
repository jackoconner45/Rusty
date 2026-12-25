//! Port of `packages/ai/src/api/strict-tool-rejections.ts`.

#![allow(
	clippy::collapsible_if,
	clippy::type_complexity,
	clippy::extend_with_drain,
	clippy::large_enum_variant,
	clippy::manual_map,
	clippy::unnecessary_filter_map
)]

use std::collections::VecDeque;
use std::sync::{Mutex, OnceLock};

use crate::session_resources::register_session_resource_cleanup;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StrictToolRejectionReason {
	StrictToolLimitsExceeded,
	StrictToolSchemaUnsupported,
	SchemaEnforcementFailed,
}

impl StrictToolRejectionReason {
	pub fn as_str(self) -> &'static str {
		match self {
			StrictToolRejectionReason::StrictToolLimitsExceeded => "strict_tool_limits_exceeded",
			StrictToolRejectionReason::StrictToolSchemaUnsupported => "strict_tool_schema_unsupported",
			StrictToolRejectionReason::SchemaEnforcementFailed => "schema_enforcement_failed",
		}
	}
}

const STRICT_TOOL_LIMIT_ERROR_MESSAGES: [&str; 3] = [
	"The compiled grammar is too large",
	"Too many strict tools (",
	"Schemas contains too many parameters with union types (",
];

const STRICT_TOOL_SCHEMA_ERROR_MESSAGE: &str = "is not supported, because it is not a JSON Schema keyword";

pub fn strict_tool_rejection_reason(message: &str) -> Option<StrictToolRejectionReason> {
	if STRICT_TOOL_LIMIT_ERROR_MESSAGES
		.iter()
		.any(|limit| message.contains(limit))
	{
		return Some(StrictToolRejectionReason::StrictToolLimitsExceeded);
	}
	if message.contains(STRICT_TOOL_SCHEMA_ERROR_MESSAGE) {
		return Some(StrictToolRejectionReason::StrictToolSchemaUnsupported);
	}
	None
}

const MAX_SESSIONS_WITH_REJECTED_STRICT_TOOLS: usize = 10_000;

fn sessions() -> &'static Mutex<VecDeque<String>> {
	static SESSIONS: OnceLock<Mutex<VecDeque<String>>> = OnceLock::new();
	SESSIONS.get_or_init(|| Mutex::new(VecDeque::new()))
}

pub fn mark_strict_tools_rejected(session_id: Option<&str>) {
	let Some(session_id) = session_id else { return };
	let mut sessions = sessions().lock().unwrap_or_else(|poisoned| poisoned.into_inner());
	if !sessions.iter().any(|session| session == session_id) {
		sessions.push_back(session_id.to_string());
	}
	while sessions.len() > MAX_SESSIONS_WITH_REJECTED_STRICT_TOOLS {
		sessions.pop_front();
	}
}

pub fn have_strict_tools_been_rejected(session_id: Option<&str>) -> bool {
	let Some(session_id) = session_id else { return false };
	sessions()
		.lock()
		.unwrap_or_else(|poisoned| poisoned.into_inner())
		.iter()
		.any(|session| session == session_id)
}

fn cleanup(session_id: Option<&str>) {
	let mut sessions = sessions().lock().unwrap_or_else(|poisoned| poisoned.into_inner());
	match session_id {
		Some(session_id) => sessions.retain(|session| session != session_id),
		None => sessions.clear(),
	}
}

fn register() {
	static REGISTERED: OnceLock<()> = OnceLock::new();
	REGISTERED.get_or_init(|| {
		let _ = register_session_resource_cleanup(std::sync::Arc::new(cleanup));
	});
}

/// Registers this module's cleanup hook once.
pub fn init() {
	register();
}
