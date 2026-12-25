//! Port of `packages/coding-agent/src/core/output-guard.ts`.
//!
//! Takes over process stdout for protocol modes by moving the real stdout to a
//! duplicate descriptor, then pointing fd 1 at stderr. Raw writes go to the
//! saved descriptor; other output (including `println!`) lands on stderr.

#![allow(unsafe_code)]

use std::io::{self, Write};
use std::sync::Mutex;
use std::time::Duration;

static STDOUT_TAKEOVER_STATE: Mutex<Option<i32>> = Mutex::new(None);

const RAW_STDOUT_RETRY_DELAY_MS: u64 = 10;

fn raw_stdout_fd() -> Option<i32> {
	*STDOUT_TAKEOVER_STATE
		.lock()
		.unwrap_or_else(|poisoned| poisoned.into_inner())
}

fn write_raw_stdout_chunk(text: &str) -> io::Result<()> {
	if text.is_empty() {
		return Ok(());
	}

	let Some(fd) = raw_stdout_fd() else {
		let mut stdout = io::stdout().lock();
		stdout.write_all(text.as_bytes())?;
		return stdout.flush();
	};

	let mut bytes = text.as_bytes();
	while !bytes.is_empty() {
		let written = unsafe { libc::write(fd, bytes.as_ptr().cast(), bytes.len() as _) };
		if written < 0 {
			let error = io::Error::last_os_error();
			match error.raw_os_error() {
				Some(code) if code == libc::EINTR => continue,
				Some(code) if code == libc::ENOBUFS || code == libc::EAGAIN || code == libc::EWOULDBLOCK => {
					std::thread::sleep(Duration::from_millis(RAW_STDOUT_RETRY_DELAY_MS));
					continue;
				}
				_ => return Err(error),
			}
		} else if written == 0 {
			return Err(io::Error::new(io::ErrorKind::WriteZero, "failed to write raw stdout"));
		} else {
			bytes = &bytes[written as usize..];
		}
	}
	Ok(())
}

/// Redirect normal stdout writes to stderr while saving the real stdout for raw writes.
pub fn take_over_stdout() {
	let mut state = STDOUT_TAKEOVER_STATE
		.lock()
		.unwrap_or_else(|poisoned| poisoned.into_inner());
	if state.is_some() {
		return;
	}
	let _ = io::stdout().flush();
	let raw_fd = unsafe { libc::dup(1) };
	if raw_fd < 0 {
		return;
	}
	if unsafe { libc::dup2(2, 1) } < 0 {
		unsafe { libc::close(raw_fd) };
		return;
	}
	*state = Some(raw_fd);
}

/// Restore normal stdout after [`take_over_stdout`].
pub fn restore_stdout() {
	let mut state = STDOUT_TAKEOVER_STATE
		.lock()
		.unwrap_or_else(|poisoned| poisoned.into_inner());
	let Some(raw_fd) = state.take() else {
		return;
	};
	let _ = io::stdout().flush();
	unsafe {
		libc::dup2(raw_fd, 1);
		libc::close(raw_fd);
	}
}

pub fn is_stdout_taken_over() -> bool {
	raw_stdout_fd().is_some()
}

/// Write raw protocol bytes to the saved stdout descriptor, retrying transient backpressure.
pub fn write_raw_stdout(text: &str) {
	if text.is_empty() {
		return;
	}
	if write_raw_stdout_chunk(text).is_err() {
		std::process::exit(1);
	}
}

/// All raw writes are synchronous, so there is no pending write tail to wait for.
pub async fn wait_for_raw_stdout_backpressure() {}

/// Flush pending output. Raw writes are unbuffered; flush Rust's stdout buffer.
pub async fn flush_raw_stdout() {
	let _ = io::stdout().flush();
	let _ = write_raw_stdout_chunk("");
}

#[cfg(test)]
mod tests {
	use super::*;

	#[test]
	fn restore_without_takeover_is_noop_and_empty_raw_write_is_ignored() {
		restore_stdout();
		write_raw_stdout("");
		assert!(!is_stdout_taken_over());
	}
}
