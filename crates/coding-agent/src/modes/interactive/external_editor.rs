//! Port of `packages/coding-agent/src/modes/interactive/external-editor.ts`.

use std::path::PathBuf;
use std::process::{Command, Stdio};
use std::time::{SystemTime, UNIX_EPOCH};

use crate::modes::interactive::tui_host::TuiHost;

pub struct ExternalEditorOptions {
	pub command: String,
	pub content: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ExternalEditorResult {
	Complete { content: String },
	Failed { message: String },
}

/// Leave the transcript in terminal scrollback while the external editor owns the terminal.
pub fn stop_for_external_editor(ui: &dyn TuiHost) {
	ui.prepare_external_editor();
}

/// Synchronous editor launch used by interactive widgets (the editor owns the terminal while open).
pub fn edit_in_external_editor_sync(options: ExternalEditorOptions) -> ExternalEditorResult {
	let directory = std::env::temp_dir().join(format!(
		"pi-editor-{}-{}",
		std::process::id(),
		SystemTime::now()
			.duration_since(UNIX_EPOCH)
			.map(|duration| duration.as_nanos())
			.unwrap_or(0)
	));
	if let Err(error) = std::fs::create_dir_all(&directory) {
		return ExternalEditorResult::Failed {
			message: format!("External editor failed: {error}; prompt unchanged"),
		};
	}
	let file_path: PathBuf = directory.join("prompt.md");
	let result = (|| -> Result<ExternalEditorResult, String> {
		std::fs::write(&file_path, &options.content).map_err(|error| error.to_string())?;
		println!("Launching external editor: {}", options.command);
		println!("Pi will resume when the editor exits.");
		let parts: Vec<&str> = options.command.split(' ').collect();
		let Some(editor) = parts.first() else {
			return Ok(ExternalEditorResult::Failed {
				message: format!("Failed to launch external editor: {}", options.command),
			});
		};
		let status = match Command::new(editor)
			.args(&parts[1..])
			.arg(&file_path)
			.stdin(Stdio::inherit())
			.stdout(Stdio::inherit())
			.stderr(Stdio::inherit())
			.status()
		{
			Ok(status) => status,
			Err(_) => {
				return Ok(ExternalEditorResult::Failed {
					message: format!("Failed to launch external editor: {}", options.command),
				});
			}
		};
		if !status.success() {
			let detail = match status.code() {
				Some(code) => format!("code {code}"),
				None => "signal".to_string(),
			};
			return Ok(ExternalEditorResult::Failed {
				message: format!("External editor exited with {detail}; prompt unchanged"),
			});
		}
		let content = std::fs::read_to_string(&file_path).map_err(|error| error.to_string())?;
		let content = content.strip_prefix('\u{feff}').unwrap_or(&content);
		let content = content.strip_suffix('\n').unwrap_or(content);
		Ok(ExternalEditorResult::Complete {
			content: content.to_string(),
		})
	})();
	let cleaned = match result {
		Ok(result) => result,
		Err(error) => ExternalEditorResult::Failed {
			message: format!("External editor failed: {error}; prompt unchanged"),
		},
	};
	let _ = std::fs::remove_dir_all(&directory);
	cleaned
}

pub async fn edit_in_external_editor(options: ExternalEditorOptions) -> ExternalEditorResult {
	edit_in_external_editor_sync(options)
}
