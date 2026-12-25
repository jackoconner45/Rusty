//! Port of `packages/coding-agent/src/utils/clipboard-command.ts`.

use std::process::Stdio;
use std::time::{Duration, Instant};

use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::process::Command;

#[derive(Debug, Clone, Default)]
pub struct ClipboardCommandOptions {
	pub input: Option<Vec<u8>>,
	pub timeout_ms: Option<u64>,
	pub max_buffer_bytes: Option<usize>,
}

const DEFAULT_TIMEOUT_MS: u64 = 3000;
const DEFAULT_MAX_BUFFER_BYTES: usize = 50 * 1024 * 1024;

/// Run a clipboard helper command; `None` means the command failed or timed out.
pub async fn run_clipboard_command(
	command: &str,
	args: &[&str],
	options: Option<&ClipboardCommandOptions>,
) -> Option<Vec<u8>> {
	let input = options.and_then(|options| options.input.clone());
	let timeout_ms = options
		.and_then(|options| options.timeout_ms)
		.unwrap_or(DEFAULT_TIMEOUT_MS);
	let max_bytes = options
		.and_then(|options| options.max_buffer_bytes)
		.unwrap_or(DEFAULT_MAX_BUFFER_BYTES);

	let mut command_builder = Command::new(command);
	command_builder
		.args(args)
		.current_dir("/")
		.stdin(Stdio::piped())
		.stdout(if input.is_some() { Stdio::null() } else { Stdio::piped() })
		.stderr(Stdio::null());
	#[cfg(unix)]
	{
		command_builder.process_group(0);
	}
	let mut child = command_builder.spawn().ok()?;

	if let Some(mut stdin) = child.stdin.take() {
		if let Some(input) = input {
			// A writer may exit before consuming all input.
			let _ = stdin.write_all(&input).await;
		}
		let _ = stdin.shutdown().await;
		drop(stdin);
	}

	let reader = child.stdout.take().map(|mut stdout| {
		tokio::spawn(async move {
			let mut buffer = Vec::new();
			let mut chunk = [0u8; 8192];
			loop {
				match stdout.read(&mut chunk).await {
					Ok(0) => break,
					Ok(count) => {
						if buffer.len() + count > max_bytes {
							return None;
						}
						buffer.extend_from_slice(&chunk[..count]);
					}
					Err(_) => return None,
				}
			}
			Some(buffer)
		})
	});

	let deadline = Instant::now() + Duration::from_millis(timeout_ms);
	let status = loop {
		match child.try_wait() {
			Ok(Some(status)) => break status,
			Ok(None) => {
				if Instant::now() >= deadline {
					let _ = child.kill().await;
					return None;
				}
				tokio::time::sleep(Duration::from_millis(10)).await;
			}
			Err(_) => {
				let _ = child.kill().await;
				return None;
			}
		}
	};

	if !status.success() {
		return None;
	}
	match reader {
		Some(reader) => {
			let remaining = deadline.saturating_duration_since(Instant::now());
			match tokio::time::timeout(remaining.max(Duration::from_millis(1)), reader).await {
				Ok(Ok(Some(buffer))) => Some(buffer),
				_ => {
					let _ = child.kill().await;
					None
				}
			}
		}
		None => Some(Vec::new()),
	}
}

#[cfg(test)]
mod tests {
	use super::*;

	#[tokio::test]
	async fn captures_successful_stdout_and_rejects_failures() {
		let output = run_clipboard_command("printf", &["hello"], None).await;
		assert_eq!(output, Some(b"hello".to_vec()));

		let output = run_clipboard_command(
			"sh",
			&["-c", "printf ignored"],
			Some(&ClipboardCommandOptions {
				input: Some(b"input".to_vec()),
				timeout_ms: None,
				max_buffer_bytes: None,
			}),
		)
		.await;
		assert_eq!(output, Some(Vec::new()));

		let output = run_clipboard_command("sh", &["-c", "exit 3"], None).await;
		assert_eq!(output, None);
		assert_eq!(
			run_clipboard_command("/nonexistent/rusty-clipboard-command", &[], None).await,
			None
		);
	}

	#[tokio::test]
	async fn enforces_timeout_and_buffer_limit() {
		let output = run_clipboard_command(
			"sleep",
			&["2"],
			Some(&ClipboardCommandOptions {
				input: None,
				timeout_ms: Some(50),
				max_buffer_bytes: None,
			}),
		)
		.await;
		assert_eq!(output, None);

		let output = run_clipboard_command(
			"printf",
			&["abcdef"],
			Some(&ClipboardCommandOptions {
				input: None,
				timeout_ms: None,
				max_buffer_bytes: Some(3),
			}),
		)
		.await;
		assert_eq!(output, None);
	}
}
