//! Port of `packages/coding-agent/src/cli/project-trust.ts`.
//!
//! The context exposes starter UI methods backed by the startup TUI, and also acts as the
//! ExtensionUiHost for `project_trust` extension handlers.

use std::sync::{Arc, Mutex};

use crate::core::extensions::ExtensionUiHost;
use rusty_tui::program_status::ProgramKind;
use serde_json::Value;

use crate::cli::startup_ui::{show_startup_input, show_startup_selector};
use crate::core::project_trust::AppMode;
use crate::core::settings_manager::SettingsManager;

#[derive(Clone)]
pub struct ProjectTrustContext {
	pub cwd: String,
	pub mode: AppMode,
	pub has_ui: bool,
	pub settings_manager: Arc<Mutex<SettingsManager>>,
}

pub struct CreateProjectTrustContextOptions {
	pub cwd: String,
	pub mode: AppMode,
	pub settings_manager: Arc<Mutex<SettingsManager>>,
	pub has_ui: bool,
}

pub fn create_project_trust_context(options: CreateProjectTrustContextOptions) -> ProjectTrustContext {
	ProjectTrustContext {
		cwd: options.cwd,
		mode: options.mode,
		has_ui: options.has_ui,
		settings_manager: options.settings_manager,
	}
}

impl ProjectTrustContext {
	/// Ask the user to choose one option. Returns `None` outside interactive mode or without UI.
	pub async fn select(&self, title: &str, options: &[String], blocked_kind: Option<ProgramKind>) -> Option<String> {
		if !self.has_ui || self.mode != AppMode::Interactive {
			return None;
		}
		let values = options
			.iter()
			.map(|option| (option.clone(), option.clone()))
			.collect::<Vec<_>>();
		show_startup_selector(
			&self.settings_manager,
			title,
			values,
			blocked_kind.unwrap_or(ProgramKind::Question),
		)
		.await
	}

	/// Ask a yes/no question. Returns `None` for cancel; callers fall back to false.
	pub async fn confirm(&self, title: &str, message: &str, blocked_kind: Option<ProgramKind>) -> Option<bool> {
		if !self.has_ui || self.mode != AppMode::Interactive {
			return None;
		}
		show_startup_selector(
			&self.settings_manager,
			&format!("{title}\n{message}"),
			vec![("Yes".to_string(), true), ("No".to_string(), false)],
			blocked_kind.unwrap_or(ProgramKind::Permission),
		)
		.await
	}

	pub async fn input(
		&self,
		title: &str,
		placeholder: Option<&str>,
		blocked_kind: Option<ProgramKind>,
	) -> Option<String> {
		if !self.has_ui || self.mode != AppMode::Interactive {
			return None;
		}
		show_startup_input(
			&self.settings_manager,
			title,
			placeholder,
			blocked_kind.unwrap_or(ProgramKind::Question),
		)
		.await
	}

	pub fn notify(&self, message: &str, _kind: &str) {
		if self.mode != AppMode::Interactive {
			eprintln!("{message}");
		}
	}
}

/// Sync UI host for extension `project_trust` handlers backed by the startup TUI context.
pub struct ExtensionProjectTrustUiHost {
	context: ProjectTrustContext,
	handle: tokio::runtime::Handle,
}

impl ExtensionProjectTrustUiHost {
	pub fn new(context: ProjectTrustContext, handle: tokio::runtime::Handle) -> Self {
		Self { context, handle }
	}
}

impl ExtensionUiHost for ExtensionProjectTrustUiHost {
	fn dispatch_ui(&self, _ext_index: usize, method: &str, args: Value) -> Result<Value, String> {
		match method {
			"select" => {
				let title = args.get("title").and_then(Value::as_str).unwrap_or("");
				let options = args
					.get("options")
					.and_then(Value::as_array)
					.map(|items| {
						items
							.iter()
							.filter_map(Value::as_str)
							.map(str::to_string)
							.collect::<Vec<_>>()
					})
					.unwrap_or_default();
				Ok(self
					.handle
					.block_on(self.context.select(title, &options, Some(ProgramKind::Permission)))
					.map(Value::String)
					.unwrap_or(Value::Null))
			}
			"confirm" => {
				let title = args.get("title").and_then(Value::as_str).unwrap_or("");
				let message = args.get("message").and_then(Value::as_str).unwrap_or("");
				Ok(Value::Bool(
					self.handle
						.block_on(self.context.confirm(title, message, Some(ProgramKind::Permission)))
						.unwrap_or(false),
				))
			}
			"input" => {
				let title = args.get("title").and_then(Value::as_str).unwrap_or("");
				let placeholder = args.get("placeholder").and_then(Value::as_str);
				Ok(self
					.handle
					.block_on(self.context.input(title, placeholder, Some(ProgramKind::Question)))
					.map(Value::String)
					.unwrap_or(Value::Null))
			}
			"notify" => {
				let message = args.get("message").and_then(Value::as_str).unwrap_or("");
				let kind = args.get("type").and_then(Value::as_str).unwrap_or("info");
				self.context.notify(message, kind);
				Ok(Value::Null)
			}
			"theme.fg"
			| "theme.bg"
			| "theme.bold"
			| "theme.italic"
			| "theme.underline"
			| "theme.dim"
			| "theme.strikethrough" => Ok(Value::String(
				args.get("text").and_then(Value::as_str).unwrap_or("").to_string(),
			)),
			_ => Ok(Value::Null),
		}
	}
}
