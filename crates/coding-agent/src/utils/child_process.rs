//! Port of `packages/coding-agent/src/utils/child-process.ts`.

use std::collections::BTreeMap;
use std::io;
use std::process::Stdio;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use tokio::io::AsyncReadExt;

const EXIT_STDIO_GRACE_MS: u64 = 100;

#[derive(Debug, Clone, Default)]
pub struct SpawnProcessOptions {
	pub cwd: Option<String>,
	pub env: Option<BTreeMap<String, String>>,
}

#[derive(Debug, Clone)]
pub struct SpawnSyncReturns<T> {
	pub status: Option<i32>,
	pub stdout: T,
	pub stderr: T,
	pub error: Option<String>,
}

#[cfg(windows)]
fn resolve_windows_command(command: &str) -> Option<std::path::PathBuf> {
	let direct = std::path::PathBuf::from(command);
	if direct.is_file() {
		return Some(direct);
	}
	let has_separator = command.contains('\\') || command.contains('/');
	if has_separator {
		for extension in ["", ".exe", ".cmd", ".bat", ".com"] {
			let candidate = std::path::PathBuf::from(format!("{command}{extension}"));
			if candidate.is_file() {
				return Some(candidate);
			}
		}
		return None;
	}
	let path = std::env::var_os("PATH")?;
	let extensions = std::env::var("PATHEXT").unwrap_or_else(|_| String::from(".COM;.EXE;.BAT;.CMD"));
	let extensions: Vec<String> = std::iter::once(String::new())
		.chain(
			extensions
				.split(';')
				.filter(|value| !value.is_empty())
				.map(str::to_string),
		)
		.collect();
	for directory in std::env::split_paths(&path) {
		for extension in &extensions {
			let candidate = directory.join(format!("{command}{extension}"));
			if candidate.is_file() {
				return Some(candidate);
			}
		}
	}
	None
}

#[cfg(windows)]
fn quote_windows_argument(value: &str) -> String {
	if value.is_empty() {
		return String::from("\"\"");
	}
	if !value.chars().any(|ch| matches!(ch, ' ' | '\t' | '"' | '\n')) {
		return value.to_string();
	}
	format!("\"{}\"", value.replace('"', "\\\""))
}

#[cfg(windows)]
fn windows_spawn_command(command: &str, args: &[String]) -> (String, Vec<String>) {
	let Some(resolved) = resolve_windows_command(command) else {
		return (command.to_string(), args.to_vec());
	};
	if let Ok(bytes) = std::fs::read(&resolved)
		&& bytes.starts_with(b"#!")
		&& let Some(newline) = bytes.iter().position(|byte| *byte == b'\n')
	{
		let line = String::from_utf8_lossy(&bytes[2..newline]);
		let mut parts = line.split_whitespace();
		if let Some(interpreter) = parts.next() {
			let mut spawn_args: Vec<String> = parts.map(str::to_string).collect();
			spawn_args.push(resolved.to_string_lossy().into_owned());
			spawn_args.extend(args.iter().cloned());
			return (interpreter.to_string(), spawn_args);
		}
	}
	let extension = resolved
		.extension()
		.and_then(|extension| extension.to_str())
		.unwrap_or_default()
		.to_ascii_lowercase();
	if extension == "cmd" || extension == "bat" {
		let mut line = quote_windows_argument(&resolved.to_string_lossy());
		for arg in args {
			line.push(' ');
			line.push_str(&quote_windows_argument(arg));
		}
		return (
			String::from("cmd.exe"),
			vec![String::from("/d"), String::from("/s"), String::from("/c"), line],
		);
	}
	(resolved.to_string_lossy().into_owned(), args.to_vec())
}

fn spawn_command(command: &str, args: &[String]) -> (String, Vec<String>) {
	#[cfg(windows)]
	{
		windows_spawn_command(command, args)
	}
	#[cfg(not(windows))]
	{
		(command.to_string(), args.to_vec())
	}
}

/// Spawn an async child with piped stdio.
pub fn spawn_process(
	command: &str,
	args: &[String],
	options: Option<&SpawnProcessOptions>,
) -> io::Result<tokio::process::Child> {
	let (command, args) = spawn_command(command, args);
	let mut builder = tokio::process::Command::new(&command);
	builder
		.args(&args)
		.stdin(Stdio::null())
		.stdout(Stdio::piped())
		.stderr(Stdio::piped());
	if let Some(options) = options {
		if let Some(cwd) = &options.cwd {
			builder.current_dir(cwd);
		}
		if let Some(env) = &options.env {
			builder.env_clear().envs(env);
		}
	}
	builder.spawn()
}

/// Spawn a child synchronously and collect stdout/stderr bytes.
///
/// Spawn errors are returned in the result's `error` field (like Node's
/// `spawnSync`), not as an `Err`.
pub fn spawn_process_sync(
	command: &str,
	args: &[String],
	options: Option<&SpawnProcessOptions>,
) -> SpawnSyncReturns<Vec<u8>> {
	let (command, args) = spawn_command(command, args);
	let mut builder = std::process::Command::new(&command);
	builder
		.args(&args)
		.stdin(Stdio::null())
		.stdout(Stdio::piped())
		.stderr(Stdio::piped());
	if let Some(options) = options {
		if let Some(cwd) = &options.cwd {
			builder.current_dir(cwd);
		}
		if let Some(env) = &options.env {
			builder.env_clear().envs(env);
		}
	}
	match builder.output() {
		Ok(output) => SpawnSyncReturns {
			status: output.status.code(),
			stdout: output.stdout,
			stderr: output.stderr,
			error: None,
		},
		Err(error) => SpawnSyncReturns {
			status: None,
			stdout: Vec::new(),
			stderr: Vec::new(),
			error: Some(error.to_string()),
		},
	}
}

async fn drain_child_pipe<R>(mut reader: R, activity: Arc<Mutex<Option<Instant>>>)
where
	R: tokio::io::AsyncRead + Unpin + Send + 'static,
{
	let mut chunk = [0u8; 8192];
	loop {
		match reader.read(&mut chunk).await {
			Ok(0) | Err(_) => break,
			Ok(_) => {
				*activity.lock().unwrap_or_else(|poisoned| poisoned.into_inner()) = Some(Instant::now());
			}
		}
	}
}

pub(crate) async fn wait_for_readers_with_grace(
	mut readers: Vec<tokio::task::JoinHandle<()>>,
	exit_at: Instant,
	activity: &Arc<Mutex<Option<Instant>>>,
) {
	let grace = Duration::from_millis(EXIT_STDIO_GRACE_MS);
	loop {
		let mut all_done = true;
		for reader in &mut readers {
			if reader.is_finished() {
				let handle = std::mem::replace(reader, tokio::spawn(async {}));
				let _ = handle.await;
			} else {
				all_done = false;
			}
		}
		if all_done {
			break;
		}
		let last = activity
			.lock()
			.unwrap_or_else(|poisoned| poisoned.into_inner())
			.unwrap_or(exit_at)
			.max(exit_at);
		if last.elapsed() >= grace {
			break;
		}
		tokio::time::sleep(Duration::from_millis(5)).await;
	}
	for reader in readers {
		reader.abort();
	}
}

/// Wait for a child to terminate and return its exit code (`None` for a signal).
///
/// Pipes are drained until they close or fall idle for 100ms after exit, so a detached
/// descendant holding an inherited handle cannot keep the wait open indefinitely.
pub async fn wait_for_child_process(child: &mut tokio::process::Child) -> io::Result<Option<i32>> {
	let activity = Arc::new(Mutex::new(None::<Instant>));
	let mut readers = Vec::new();
	if let Some(stdout) = child.stdout.take() {
		let activity = Arc::clone(&activity);
		readers.push(tokio::spawn(drain_child_pipe(stdout, activity)));
	}
	if let Some(stderr) = child.stderr.take() {
		let activity = Arc::clone(&activity);
		readers.push(tokio::spawn(drain_child_pipe(stderr, activity)));
	}
	let status = child.wait().await?;
	wait_for_readers_with_grace(readers, Instant::now(), &activity).await;
	Ok(status.code())
}

#[cfg(test)]
mod tests {
	use super::*;

	#[test]
	fn sync_spawn_reports_output_status_and_spawn_error() {
		let args = vec!["-c".to_string(), "printf hi; printf err >&2; exit 3".to_string()];
		let result = spawn_process_sync("sh", &args, None);
		assert_eq!(result.status, Some(3));
		assert_eq!(result.stdout, b"hi");
		assert_eq!(result.stderr, b"err");
		assert!(result.error.is_none());
		let missing = spawn_process_sync("rusty-no-such-command", &[], None);
		assert_eq!(missing.status, None);
		assert!(missing.error.is_some());
	}

	#[tokio::test]
	async fn async_spawn_waits_for_exit_code() {
		let args = vec!["-c".to_string(), "exit 7".to_string()];
		let mut child = spawn_process("sh", &args, None).unwrap();
		assert_eq!(wait_for_child_process(&mut child).await.unwrap(), Some(7));
	}

	#[tokio::test]
	async fn wait_returns_after_idle_grace_with_inherited_pipes() {
		let args = vec!["-c".to_string(), "sleep 1 & exit 0".to_string()];
		let mut child = spawn_process("sh", &args, None).unwrap();
		let started = std::time::Instant::now();
		let code = wait_for_child_process(&mut child).await.unwrap();
		assert_eq!(code, Some(0));
		assert!(started.elapsed() < std::time::Duration::from_millis(600));
	}

	#[tokio::test]
	async fn wait_keeps_draining_output_written_after_exit() {
		let args = vec!["-c".to_string(), "(sleep 0.05; echo late) & exit 0".to_string()];
		let mut child = spawn_process("sh", &args, None).unwrap();
		let started = std::time::Instant::now();
		let code = wait_for_child_process(&mut child).await.unwrap();
		assert_eq!(code, Some(0));
		assert!(started.elapsed() >= std::time::Duration::from_millis(35));
	}
}
