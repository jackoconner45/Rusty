//! Port of `packages/coding-agent/src/core/diagnostics.ts`.

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResourceCollision {
	/// `extension`, `skill`, `prompt`, or `theme`.
	pub resource_type: String,
	pub name: String,
	pub winner_path: String,
	pub loser_path: String,
	pub winner_source: Option<String>,
	pub loser_source: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DiagnosticType {
	Warning,
	Error,
	Collision,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResourceDiagnostic {
	pub diagnostic_type: DiagnosticType,
	pub message: String,
	pub path: Option<String>,
	pub collision: Option<ResourceCollision>,
}

impl ResourceDiagnostic {
	pub fn warning(message: impl Into<String>, path: Option<String>) -> Self {
		Self {
			diagnostic_type: DiagnosticType::Warning,
			message: message.into(),
			path,
			collision: None,
		}
	}

	pub fn collision(collision: ResourceCollision) -> Self {
		Self {
			diagnostic_type: DiagnosticType::Collision,
			message: format!("name \"{}\" collision", collision.name),
			path: Some(collision.loser_path.clone()),
			collision: Some(collision),
		}
	}
}

/// A startup or runtime diagnostic surfaced to the caller.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AgentSessionRuntimeDiagnostic {
	pub diagnostic_type: String,
	pub message: String,
}
