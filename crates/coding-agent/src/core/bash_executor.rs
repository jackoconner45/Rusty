//! Port of `packages/coding-agent/src/core/bash-executor.ts`.

use std::io::Read;
use std::process::{Command, Stdio};
use std::time::Duration;

use tokio_util::sync::CancellationToken;

use crate::core::tools::truncate::{DEFAULT_MAX_BYTES, TruncationOptions, truncate_tail};
use crate::utils::ansi::{split_incomplete_ansi_suffix, strip_ansi};
use crate::utils::output_files::{OutputFileResult, OutputFileStream};
use crate::utils::shell::{get_shell_config, sanitize_binary_output};

/// Executes a bash command with streaming output.
pub trait BashOperations {
	/// Run `command` in `cwd`, passing output bytes to `on_data`. Returns the exit code.
	fn exec(
		&self,
		command: &str,
		cwd: &str,
		on_data: &mut dyn FnMut(&[u8]),
		cancel: &CancellationToken,
	) -> Result<i32, String>;
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct BashResult {
	pub output: String,
	pub exit_code: Option<i32>,
	pub cancelled: bool,
	pub truncated: bool,
	pub full_output_path: Option<String>,
	pub full_output_error: Option<String>,
}

/// Local shell execution used by interactive and RPC modes.
#[derive(Debug, Clone, Default)]
pub struct LocalBashOperations;

impl BashOperations for LocalBashOperations {
	fn exec(
		&self,
		command: &str,
		cwd: &str,
		on_data: &mut dyn FnMut(&[u8]),
		cancel: &CancellationToken,
	) -> Result<i32, String> {
		let shell = get_shell_config(None)?;
		let mut child = Command::new(&shell.shell)
			.args(&shell.args)
			.arg(command)
			.current_dir(cwd)
			.stdin(Stdio::null())
			.stdout(Stdio::piped())
			.stderr(Stdio::piped())
			.spawn()
			.map_err(|error| error.to_string())?;
		let mut stdout = child.stdout.take().ok_or("missing stdout")?;
		let mut stderr = child.stderr.take().ok_or("missing stderr")?;
		let stdout_thread = std::thread::spawn(move || {
			let mut buffer = [0u8; 4096];
			let mut chunks = Vec::new();
			while let Ok(read) = stdout.read(&mut buffer) {
				if read == 0 {
					break;
				}
				chunks.push(buffer[..read].to_vec());
			}
			chunks
		});
		let stderr_thread = std::thread::spawn(move || {
			let mut buffer = [0u8; 4096];
			while let Ok(read) = stderr.read(&mut buffer) {
				if read == 0 {
					break;
				}
			}
		});
		let status = loop {
			if cancel.is_cancelled() {
				let _ = child.kill();
				let _ = child.wait();
				let _ = stderr_thread.join();
				let chunks = stdout_thread.join().unwrap_or_default();
				for chunk in chunks {
					on_data(&chunk);
				}
				return Err("aborted".into());
			}
			match child.try_wait() {
				Ok(Some(status)) => break status,
				Ok(None) => std::thread::sleep(Duration::from_millis(10)),
				Err(error) => return Err(error.to_string()),
			}
		};
		let chunks = stdout_thread.join().unwrap_or_default();
		for chunk in chunks {
			on_data(&chunk);
		}
		let _ = stderr_thread.join();
		Ok(status.code().unwrap_or(1))
	}
}

/// Execute a bash command, sanitizing, truncating, and optionally streaming output.
pub fn execute_bash_with_operations(
	command: &str,
	cwd: &str,
	operations: &dyn BashOperations,
	cancel: &CancellationToken,
	mut on_chunk: Option<&mut dyn FnMut(&str)>,
) -> Result<BashResult, String> {
	let mut pending_ansi = String::new();

	struct OutputBuffer {
		chunks: Vec<String>,
		output_bytes: usize,
		discarded_output: bool,
		total_bytes: usize,
		temp_file: Option<OutputFileStream>,
	}

	impl OutputBuffer {
		fn append(&mut self, text: &str, on_chunk: &mut Option<&mut dyn FnMut(&str)>) {
			let text: String = sanitize_binary_output(&strip_ansi(text)).replace('\r', "");
			if text.is_empty() {
				return;
			}
			if self.total_bytes > DEFAULT_MAX_BYTES {
				if self.temp_file.is_none() {
					let mut file = OutputFileStream::create("pi-bash", ".log");
					for chunk in &self.chunks {
						file.write(chunk.as_bytes());
					}
					self.temp_file = Some(file);
				}
				if let Some(file) = self.temp_file.as_mut() {
					file.write(text.as_bytes());
				}
			}
			self.chunks.push(text.clone());
			self.output_bytes += text.len();
			while self.output_bytes > DEFAULT_MAX_BYTES * 2 && self.chunks.len() > 1 {
				let removed = self.chunks.remove(0);
				self.output_bytes -= removed.len();
				self.discarded_output = true;
			}
			if let Some(callback) = on_chunk.as_mut() {
				callback(&text);
			}
		}

		fn ensure_temp_file(&mut self) {
			if self.temp_file.is_none() {
				let mut file = OutputFileStream::create("pi-bash", ".log");
				for chunk in &self.chunks {
					file.write(chunk.as_bytes());
				}
				self.temp_file = Some(file);
			}
		}
	}

	let mut buffer = OutputBuffer {
		chunks: Vec::new(),
		output_bytes: 0,
		discarded_output: false,
		total_bytes: 0,
		temp_file: None,
	};
	let mut on_data = |data: &[u8]| {
		buffer.total_bytes += data.len();
		let decoded = String::from_utf8_lossy(data).into_owned();
		let (complete, pending) = split_incomplete_ansi_suffix(&format!("{pending_ansi}{decoded}"));
		pending_ansi = pending;
		buffer.append(&complete, &mut on_chunk);
	};
	let exec_result = operations.exec(command, cwd, &mut on_data, cancel);
	let cancelled = cancel.is_cancelled();
	let rest = std::mem::take(&mut pending_ansi);
	buffer.append(&rest, &mut on_chunk);

	let exit_code = match exec_result {
		Ok(code) => Some(code),
		Err(error) => {
			if !cancelled {
				if let Some(file) = buffer.temp_file.as_mut() {
					file.close();
				}
				return Err(error);
			}
			None
		}
	};

	let full_output = buffer.chunks.join("");
	let truncation = truncate_tail(
		&full_output,
		TruncationOptions {
			max_lines: None,
			max_bytes: Some(DEFAULT_MAX_BYTES),
		},
	);
	if truncation.truncated {
		buffer.ensure_temp_file();
	}
	let saved = buffer.temp_file.as_mut().map(OutputFileStream::close);
	let truncated = buffer.discarded_output || truncation.truncated;
	let (full_output_path, full_output_error) = match &saved {
		Some(OutputFileResult::Saved { path }) => (Some(path.clone()), None),
		Some(OutputFileResult::Failed { error }) if truncated => (None, Some(error.clone())),
		_ => (None, None),
	};
	Ok(BashResult {
		output: if truncation.truncated {
			truncation.content
		} else {
			full_output
		},
		exit_code: if cancelled { None } else { exit_code },
		cancelled,
		truncated,
		full_output_path,
		full_output_error,
	})
}

#[cfg(test)]
mod tests {
	use super::*;

	struct FakeOperations;

	impl BashOperations for FakeOperations {
		fn exec(
			&self,
			_command: &str,
			_cwd: &str,
			on_data: &mut dyn FnMut(&[u8]),
			_cancel: &CancellationToken,
		) -> Result<i32, String> {
			on_data(b"hello \x1b[31mworld\x1b[0m\r\n");
			Ok(0)
		}
	}

	#[test]
	fn sanitizes_streamed_output() {
		let cancel = CancellationToken::new();
		let result = execute_bash_with_operations("x", "/tmp", &FakeOperations, &cancel, None).unwrap();
		assert_eq!(result.output, "hello world\n");
		assert_eq!(result.exit_code, Some(0));
		assert!(!result.truncated);
	}

	#[test]
	fn local_operations_run_commands() {
		let cancel = CancellationToken::new();
		let result = execute_bash_with_operations("printf ok", "/tmp", &LocalBashOperations, &cancel, None).unwrap();
		assert_eq!(result.output, "ok");
		assert_eq!(result.exit_code, Some(0));
	}
}
