//! Port of `packages/coding-agent/src/core/tools/bash.ts`.
//!
//! Executes through `bash -lc` with combined stdout/stderr, streaming partial
//! updates, an optional timeout, abort support and tail truncation.

use std::process::Stdio;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex as StdMutex};
use std::time::{Duration, Instant};

use serde_json::{Map, Value, json};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::sync::Mutex;

use crate::core::tools::ls::truncation_json;
use crate::core::tools::output_accumulator::{OutputAccumulator, OutputAccumulatorOptions, OutputSnapshot};
use crate::core::tools::tool::{AgentTool, ToolContext, ToolError, ToolFuture, ToolResult, ToolUpdateCallback};
use crate::core::tools::truncate::{DEFAULT_MAX_BYTES, DEFAULT_MAX_LINES, TruncatedBy, format_size};
use crate::utils::output_files::OutputFileResult;

pub const BASH_TOOL_SNIPPET: &str = "Execute bash commands (ls, grep, find, etc.)";
pub const BASH_TOOL_GUIDELINES: &[&str] =
	&["You can inspect RUSTY_* environment variables for current model and session details."];
const MAX_TIMEOUT_MS: f64 = 2_147_483_647.0;
const STRUCTURED_OUTPUT_MAX_BYTES: usize = 1024 * 1024;
const BASH_UPDATE_THROTTLE_MS: u64 = 100;
const POWERSHELL_UTF8_OUTPUT_PREFIX: &str = "try { [Console]::OutputEncoding=[System.Text.Encoding]::UTF8 } catch {}\n";
const WINDOWS_POWERSHELL_EXIT_SUFFIX: &str = "\n;\nif ($?) { exit 0 }\nif (($LASTEXITCODE -eq 0) -and (\"$($Error[0].FullyQualifiedErrorId)\" -like \"NativeCommandError*\")) { exit 0 }\nexit 1";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum ShellKind {
	Bash,
	PowerShell,
}

#[derive(Debug, Clone, Default)]
pub struct BashToolOptions {
	pub command_prefix: Option<String>,
	pub shell_path: Option<String>,
	pub expose_session_environment: Option<bool>,
}

pub fn bash_parameters() -> Value {
	json!({
		"type": "object",
		"properties": {
			"command": { "type": "string", "description": "Shell command to execute" },
			"timeout": { "type": "number", "description": "Timeout in seconds (optional, no default timeout)" }
		},
		"required": ["command"]
	})
}

fn shell_description(shell_name: &str) -> String {
	format!(
		"Execute a {shell_name} command in the current working directory. Returns stdout and stderr. Output is truncated to last {} lines or {}KB (whichever is hit first). If truncated, full output is saved to a temp file. Optionally provide a timeout in seconds.",
		DEFAULT_MAX_LINES,
		DEFAULT_MAX_BYTES / 1024
	)
}

pub fn bash_description() -> String {
	shell_description("bash")
}

pub fn bash_output_schema() -> Value {
	json!({
		"type": "object",
		"required": ["output", "truncated", "exit_code", "wall_time_seconds"],
		"properties": {
			"output": { "type": "string", "description": "Combined stdout and stderr, possibly truncated" },
			"truncated": { "type": "boolean" },
			"full_output_path": { "type": "string", "description": "Full output, when truncated" },
			"full_output_error": { "type": "string", "description": "Why the full output could not be saved, when truncated and saving failed" },
			"exit_code": { "type": "number" },
			"wall_time_seconds": { "type": "number" }
		}
	})
}

fn resolve_timeout_ms(timeout: Option<f64>) -> Result<Option<Duration>, ToolError> {
	let Some(timeout) = timeout else {
		return Ok(None);
	};
	if !timeout.is_finite() || timeout <= 0.0 {
		return Err(ToolError::Message(
			"Invalid timeout: must be a finite number of seconds".into(),
		));
	}
	let timeout_ms = timeout * 1000.0;
	if timeout_ms > MAX_TIMEOUT_MS {
		return Err(ToolError::Message(format!(
			"Invalid timeout: maximum is {} seconds",
			MAX_TIMEOUT_MS / 1000.0
		)));
	}
	Ok(Some(Duration::from_millis(timeout_ms as u64)))
}

pub struct BashTool {
	pub cwd: String,
	name: &'static str,
	label: &'static str,
	description: String,
	shell_kind: ShellKind,
	shell_path: Option<String>,
	command_prefix: Option<String>,
	expose_session_environment: bool,
	temp_file_prefix: &'static str,
}

impl BashTool {
	pub fn new(cwd: impl Into<String>) -> Self {
		Self::with_options(cwd, None)
	}

	pub fn with_options(cwd: impl Into<String>, options: Option<&BashToolOptions>) -> Self {
		let options = options.cloned().unwrap_or_default();
		Self {
			cwd: cwd.into(),
			name: "bash",
			label: "bash",
			description: bash_description(),
			shell_kind: ShellKind::Bash,
			shell_path: options.shell_path,
			command_prefix: options.command_prefix,
			expose_session_environment: options.expose_session_environment.unwrap_or(true),
			temp_file_prefix: "pi-bash",
		}
	}

	pub(crate) fn new_powershell(cwd: impl Into<String>, options: Option<&BashToolOptions>) -> Self {
		let options = options.cloned().unwrap_or_default();
		Self {
			cwd: cwd.into(),
			name: "powershell",
			label: "powershell",
			description: shell_description("PowerShell"),
			shell_kind: ShellKind::PowerShell,
			shell_path: options.shell_path,
			command_prefix: options.command_prefix,
			expose_session_environment: options.expose_session_environment.unwrap_or(true),
			temp_file_prefix: "pi-powershell",
		}
	}

	pub fn expose_session_environment(&self) -> bool {
		self.expose_session_environment
	}
}

fn insert_output_file_details(snapshot: &OutputSnapshot, details: &mut Map<String, Value>) {
	match &snapshot.full_output_file {
		Some(OutputFileResult::Saved { path }) => {
			details.insert("fullOutputPath".into(), Value::String(path.clone()));
		}
		Some(OutputFileResult::Failed { error }) => {
			details.insert("fullOutputError".into(), Value::String(error.clone()));
		}
		None => {}
	}
}

fn partial_update_result(snapshot: &OutputSnapshot) -> ToolResult {
	let mut details = Map::new();
	if snapshot.truncation.truncated {
		details.insert("truncation".into(), truncation_json(&snapshot.truncation));
	}
	insert_output_file_details(snapshot, &mut details);
	let mut result = ToolResult::text(snapshot.content.clone());
	result.details = Value::Object(details);
	result
}

fn format_output(snapshot: &OutputSnapshot, last_line_bytes: usize, empty_text: &str) -> (String, Map<String, Value>) {
	let truncation = &snapshot.truncation;
	let mut text = if snapshot.content.is_empty() {
		empty_text.to_string()
	} else {
		snapshot.content.clone()
	};
	let mut details = Map::new();
	if truncation.truncated {
		details.insert("truncation".into(), truncation_json(truncation));
		insert_output_file_details(snapshot, &mut details);
		let full_output = match &snapshot.full_output_file {
			Some(OutputFileResult::Saved { path }) => format!("Full output: {path}"),
			Some(OutputFileResult::Failed { error }) => format!("Could not save the full output: {error}"),
			None => "Full output: undefined".to_string(),
		};
		let start_line = truncation.total_lines.saturating_sub(truncation.output_lines) + 1;
		let end_line = truncation.total_lines;
		if truncation.last_line_partial {
			let last_line_size = format_size(last_line_bytes);
			text.push_str(&format!(
				"\n\n[Showing last {} of line {} (line is {}). {}]",
				format_size(truncation.output_bytes),
				start_line,
				last_line_size,
				full_output
			));
		} else if truncation.truncated_by == Some(TruncatedBy::Lines) {
			text.push_str(&format!(
				"\n\n[Showing lines {}-{} of {}. {}]",
				start_line, end_line, truncation.total_lines, full_output
			));
		} else {
			text.push_str(&format!(
				"\n\n[Showing lines {}-{} of {} ({} limit). {}]",
				start_line,
				end_line,
				truncation.total_lines,
				format_size(DEFAULT_MAX_BYTES),
				full_output
			));
		}
	}
	(text, details)
}

impl AgentTool for BashTool {
	fn name(&self) -> &str {
		self.name
	}

	fn label(&self) -> &str {
		self.label
	}

	fn description(&self) -> &str {
		&self.description
	}

	fn parameters(&self) -> Value {
		bash_parameters()
	}

	fn output_schema(&self) -> Option<Value> {
		Some(bash_output_schema())
	}

	fn execute(
		&self,
		_tool_call_id: &str,
		params: Value,
		ctx: ToolContext,
		on_update: Option<ToolUpdateCallback>,
	) -> ToolFuture<'_, Result<ToolResult, ToolError>> {
		let cwd = if ctx.cwd.is_empty() {
			self.cwd.clone()
		} else {
			ctx.cwd.clone()
		};
		Box::pin(async move {
			let command = params
				.get("command")
				.and_then(Value::as_str)
				.ok_or_else(|| ToolError::message("command is required"))?
				.to_string();
			let timeout = resolve_timeout_ms(params.get("timeout").and_then(Value::as_f64))?;
			ctx.throw_if_aborted()?;
			if !std::path::Path::new(&cwd).exists() {
				return Err(ToolError::Message(format!(
					"Working directory does not exist: {cwd}\nCannot execute bash commands."
				)));
			}

			if let Some(on_update) = &on_update {
				on_update(ToolResult::default());
			}

			let started = Instant::now();
			let shell = match self.shell_kind {
				ShellKind::Bash => crate::utils::shell::get_shell_config(self.shell_path.as_deref()),
				ShellKind::PowerShell => crate::utils::shell::get_power_shell_config(),
			}
			.map_err(ToolError::Message)?;
			let mut resolved_command = match &self.command_prefix {
				Some(prefix) if !prefix.is_empty() => format!("{prefix}\n{command}"),
				_ => command.clone(),
			};
			if self.shell_kind == ShellKind::PowerShell {
				let basename = shell.shell.rsplit(['\\', '/']).next().unwrap_or("").to_lowercase();
				let suffix = if basename == "powershell.exe" && !resolved_command.ends_with('`') {
					WINDOWS_POWERSHELL_EXIT_SUFFIX
				} else {
					""
				};
				resolved_command = format!("{POWERSHELL_UTF8_OUTPUT_PREFIX}{resolved_command}{suffix}");
			}
			let mut env = crate::utils::shell::get_shell_env();
			if self.shell_kind == ShellKind::PowerShell
				&& !env
					.iter()
					.any(|(name, _)| name.eq_ignore_ascii_case("POWERSHELL_TELEMETRY_OPTOUT"))
			{
				env.push(("POWERSHELL_TELEMETRY_OPTOUT".to_string(), "1".to_string()));
			}
			if shell.command_transport == crate::utils::shell::CommandTransport::Env {
				env.retain(|(name, _)| name != crate::utils::shell::SHELL_COMMAND_ENV_VAR);
				env.push((
					crate::utils::shell::SHELL_COMMAND_ENV_VAR.to_string(),
					resolved_command.clone(),
				));
			}
			let mut process = tokio::process::Command::new(&shell.shell);
			process.args(&shell.args);
			if shell.command_transport == crate::utils::shell::CommandTransport::Argv {
				process.arg(&resolved_command);
			}
			process
				.current_dir(&cwd)
				.stdout(Stdio::piped())
				.stderr(Stdio::piped())
				.stdin(
					if shell.command_transport == crate::utils::shell::CommandTransport::Stdin {
						Stdio::piped()
					} else {
						Stdio::null()
					},
				);
			process.env_clear().envs(env);
			let mut child = process.spawn().map_err(|error| ToolError::Message(error.to_string()))?;
			if shell.command_transport == crate::utils::shell::CommandTransport::Stdin
				&& let Some(mut stdin) = child.stdin.take()
			{
				let write_ok = stdin.write_all(resolved_command.as_bytes()).await.is_ok();
				let _ = stdin.shutdown().await;
				if !write_ok {
					let _ = child.start_kill();
					let _ = child.wait().await;
					return Err(ToolError::Message("Failed to write command to shell stdin".to_string()));
				}
			}

			let output = Arc::new(Mutex::new(OutputAccumulator::new(OutputAccumulatorOptions {
				temp_file_prefix: Some(self.temp_file_prefix.to_string()),
				..Default::default()
			})));
			let update_dirty = Arc::new(AtomicBool::new(false));
			let last_data_at = Arc::new(StdMutex::new(None::<Instant>));
			let mut readers = Vec::new();
			if let Some(mut stdout) = child.stdout.take() {
				let output = Arc::clone(&output);
				let update_dirty = Arc::clone(&update_dirty);
				let last_data_at = Arc::clone(&last_data_at);
				readers.push(tokio::spawn(async move {
					let mut chunk = [0u8; 8192];
					loop {
						match stdout.read(&mut chunk).await {
							Ok(0) | Err(_) => break,
							Ok(read) => {
								output.lock().await.append(&chunk[..read]);
								*last_data_at.lock().unwrap_or_else(|poisoned| poisoned.into_inner()) =
									Some(Instant::now());
								update_dirty.store(true, Ordering::SeqCst);
							}
						}
					}
				}));
			}
			if let Some(mut stderr) = child.stderr.take() {
				let output = Arc::clone(&output);
				let update_dirty = Arc::clone(&update_dirty);
				let last_data_at = Arc::clone(&last_data_at);
				readers.push(tokio::spawn(async move {
					let mut chunk = [0u8; 8192];
					loop {
						match stderr.read(&mut chunk).await {
							Ok(0) | Err(_) => break,
							Ok(read) => {
								output.lock().await.append(&chunk[..read]);
								*last_data_at.lock().unwrap_or_else(|poisoned| poisoned.into_inner()) =
									Some(Instant::now());
								update_dirty.store(true, Ordering::SeqCst);
							}
						}
					}
				}));
			}

			enum Outcome {
				Exited(std::process::ExitStatus),
				Aborted,
				TimedOut,
			}
			let deadline = timeout.map(|limit| Instant::now() + limit);
			let mut last_update_at: Option<Instant> = None;
			let outcome = {
				let mut interval = tokio::time::interval(Duration::from_millis(10));
				interval.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
				let mut wait_future = Box::pin(child.wait());
				loop {
					tokio::select! {
						status = &mut wait_future => {
							break Outcome::Exited(status.map_err(|error| ToolError::Message(error.to_string()))?);
						}
						_ = interval.tick() => {
							if let Some(deadline) = deadline && Instant::now() >= deadline {
								break Outcome::TimedOut;
							}
							let throttled = last_update_at
								.map(|at| at.elapsed() >= Duration::from_millis(BASH_UPDATE_THROTTLE_MS))
								.unwrap_or(true);
							if throttled && update_dirty.swap(false, Ordering::SeqCst) {
								let update = {
									let mut accumulator = output.lock().await;
									let snapshot = accumulator.snapshot(true);
									partial_update_result(&snapshot)
								};
								if let Some(on_update) = &on_update {
									on_update(update);
								}
								last_update_at = Some(Instant::now());
							}
						}
						_ = async {
							match &ctx.signal {
								Some(token) => token.cancelled().await,
								None => std::future::pending::<()>().await,
							}
						} => {
							break Outcome::Aborted;
						}
					}
				}
			};

			if !matches!(outcome, Outcome::Exited(_)) {
				let _ = child.start_kill();
				let _ = child.wait().await;
			}
			crate::utils::child_process::wait_for_readers_with_grace(readers, Instant::now(), &last_data_at).await;

			let final_update = {
				let mut accumulator = output.lock().await;
				accumulator.finish();
				if update_dirty.swap(false, Ordering::SeqCst) {
					let snapshot = accumulator.snapshot(true);
					Some(partial_update_result(&snapshot))
				} else {
					None
				}
			};
			if let Some(update) = final_update
				&& let Some(on_update) = &on_update
			{
				on_update(update);
			}

			let (output_text, empty_text, details, full_output, snapshot_file) = {
				let mut accumulator = output.lock().await;
				accumulator.close_temp_file();
				let snapshot = accumulator.snapshot(true);
				let last_line_bytes = accumulator.get_last_line_bytes();
				let (output_text, details) = format_output(&snapshot, last_line_bytes, "(no output)");
				let (empty_text, _) = format_output(&snapshot, last_line_bytes, "");
				let full_output = accumulator.read_full_output(STRUCTURED_OUTPUT_MAX_BYTES);
				(output_text, empty_text, details, full_output, snapshot.full_output_file)
			};
			let wall_time_seconds = (started.elapsed().as_secs_f64() * 100.0).round() / 10.0;

			match outcome {
				Outcome::Aborted => Err(ToolError::Message(append_status(&empty_text, "Command aborted"))),
				Outcome::TimedOut => {
					let seconds = timeout.map(|limit| limit.as_secs_f64()).unwrap_or(0.0);
					Err(ToolError::Message(append_status(
						&empty_text,
						&format!("Command timed out after {seconds} seconds"),
					)))
				}
				Outcome::Exited(status) => {
					let Some(code) = status.code() else {
						return Err(ToolError::Message(append_status(
							&empty_text,
							"Command terminated without an exit code",
						)));
					};
					let mut structured = Map::new();
					structured.insert("output".into(), Value::String(full_output.content));
					structured.insert("truncated".into(), Value::Bool(full_output.truncated));
					if full_output.truncated {
						match &snapshot_file {
							Some(OutputFileResult::Saved { path }) => {
								structured.insert("full_output_path".into(), Value::String(path.clone()));
							}
							Some(OutputFileResult::Failed { error }) => {
								structured.insert("full_output_error".into(), Value::String(error.clone()));
							}
							None => {}
						}
					}
					structured.insert("exit_code".into(), Value::from(code));
					structured.insert(
						"wall_time_seconds".into(),
						serde_json::Number::from_f64(wall_time_seconds)
							.map(Value::Number)
							.unwrap_or(Value::Null),
					);
					let mut result = ToolResult::text(if code != 0 {
						append_status(&output_text, &format!("Command exited with code {code}"))
					} else {
						output_text
					});
					if code != 0 {
						result.is_error = true;
					}
					result.structured_content = Some(Value::Object(structured));
					if !details.is_empty() {
						result.details = Value::Object(details);
					}
					Ok(result)
				}
			}
		})
	}
}

fn append_status(text: &str, status: &str) -> String {
	if text.is_empty() {
		status.to_string()
	} else {
		format!("{text}\n\n{status}")
	}
}

#[cfg(test)]
mod tests {
	use super::*;

	fn text_of(result: &ToolResult) -> String {
		result
			.content
			.first()
			.and_then(|b| b.as_text())
			.map(|t| t.text.clone())
			.unwrap_or_default()
	}

	#[tokio::test]
	async fn runs_command_and_reports_exit() {
		let tool = BashTool::new(std::env::temp_dir().to_string_lossy().into_owned());
		let result = tool
			.execute(
				"1",
				json!({ "command": "echo hello" }),
				ToolContext::new(std::env::temp_dir().to_string_lossy().into_owned()),
				None,
			)
			.await
			.unwrap();
		assert_eq!(text_of(&result).trim(), "hello");
	}

	#[tokio::test]
	async fn nonzero_exit_is_error_result() {
		let tool = BashTool::new(std::env::temp_dir().to_string_lossy().into_owned());
		let result = tool
			.execute(
				"1",
				json!({ "command": "exit 3" }),
				ToolContext::new(std::env::temp_dir().to_string_lossy().into_owned()),
				None,
			)
			.await
			.unwrap();
		assert!(result.is_error);
		assert!(text_of(&result).contains("Command exited with code 3"));
	}

	#[tokio::test]
	async fn rejects_invalid_timeout() {
		let tool = BashTool::new(std::env::temp_dir().to_string_lossy().into_owned());
		let error = tool
			.execute(
				"1",
				json!({ "command": "true", "timeout": -1 }),
				ToolContext::new(std::env::temp_dir().to_string_lossy().into_owned()),
				None,
			)
			.await
			.unwrap_err();
		assert!(error.to_string().contains("Invalid timeout"));
	}

	#[tokio::test]
	async fn streams_initial_and_final_partial_updates() {
		let tool = BashTool::new(std::env::temp_dir().to_string_lossy().into_owned());
		let updates = Arc::new(std::sync::Mutex::new(Vec::<ToolResult>::new()));
		let updates_cb = Arc::clone(&updates);
		let callback: ToolUpdateCallback = Box::new(move |result| {
			updates_cb.lock().unwrap().push(result);
		});
		let result = tool
			.execute(
				"1",
				json!({ "command": "printf hi" }),
				ToolContext::new(std::env::temp_dir().to_string_lossy().into_owned()),
				Some(callback),
			)
			.await
			.unwrap();
		assert_eq!(text_of(&result), "hi");
		let updates = updates.lock().unwrap();
		assert_eq!(updates.len(), 2);
		assert!(updates[0].content.is_empty());
		assert_eq!(text_of(&updates[1]), "hi");
		assert_eq!(updates[1].details, Value::Object(Map::new()));
	}
}
