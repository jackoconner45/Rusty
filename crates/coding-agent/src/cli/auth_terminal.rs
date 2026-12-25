//! Port of `packages/coding-agent/src/cli/auth-terminal.ts`.

// Raw terminal mode needs libc termios; the same boundary as the TUI terminal.
#![allow(unsafe_code)]

use std::io::{self, IsTerminal, Write};
use std::sync::Arc;

use async_trait::async_trait;
use tokio_util::sync::CancellationToken;

use crate::utils::open_browser::open_browser;
use crate::utils::terminal_question::question_terminal;

/// Output shared by the terminal authentication commands.
pub trait AuthOutput {
	fn write(&self, line: &str);
	fn error(&self, line: &str);
}

/// Line-based terminal I/O for `auth login`. Prompts reject when `signal` aborts.
#[async_trait]
pub trait LoginTerminal: AuthOutput + Send + Sync {
	/// Whether stdin and stdout are a terminal; login prompts need one.
	fn interactive(&self) -> bool;
	async fn question(&self, message: &str, signal: &CancellationToken) -> Result<String, String>;
	/// Read a line without echoing it.
	async fn secret(&self, message: &str, signal: &CancellationToken) -> Result<String, String>;
	fn open_url(&self, url: &str);
}

#[cfg(unix)]
struct RawModeGuard {
	saved: Option<libc::termios>,
}

#[cfg(unix)]
impl RawModeGuard {
	fn enable() -> Self {
		unsafe {
			let mut term: libc::termios = std::mem::zeroed();
			if libc::tcgetattr(libc::STDIN_FILENO, &mut term) != 0 {
				return Self { saved: None };
			}
			let saved = term;
			libc::cfmakeraw(&mut term);
			if libc::tcsetattr(libc::STDIN_FILENO, libc::TCSANOW, &term) != 0 {
				return Self { saved: None };
			}
			Self { saved: Some(saved) }
		}
	}
}

#[cfg(unix)]
impl Drop for RawModeGuard {
	fn drop(&mut self) {
		if let Some(saved) = &self.saved {
			unsafe {
				libc::tcsetattr(libc::STDIN_FILENO, libc::TCSANOW, saved);
			}
		}
	}
}

#[cfg(not(unix))]
struct RawModeGuard;

#[cfg(not(unix))]
impl RawModeGuard {
	fn enable() -> Self {
		Self
	}
}

/// Terminal I/O on stdin and stdout. `on_interrupt` runs on Ctrl+C or EOF in a question, or Ctrl+C in a secret.
pub struct ProcessLoginTerminal {
	on_interrupt: Arc<dyn Fn() + Send + Sync>,
}

impl ProcessLoginTerminal {
	fn new(on_interrupt: Arc<dyn Fn() + Send + Sync>) -> Self {
		Self { on_interrupt }
	}
}

/// Create a terminal backed by process stdin/stdout.
pub fn create_process_login_terminal<F>(on_interrupt: F) -> ProcessLoginTerminal
where
	F: Fn() + Send + Sync + 'static,
{
	ProcessLoginTerminal::new(Arc::new(on_interrupt))
}

impl AuthOutput for ProcessLoginTerminal {
	fn write(&self, line: &str) {
		let mut stdout = io::stdout();
		let _ = writeln!(stdout, "{line}");
		let _ = stdout.flush();
	}

	fn error(&self, line: &str) {
		let mut stderr = io::stderr();
		let _ = writeln!(stderr, "{line}");
		let _ = stderr.flush();
	}
}

#[async_trait]
impl LoginTerminal for ProcessLoginTerminal {
	fn interactive(&self) -> bool {
		io::stdin().is_terminal() && io::stdout().is_terminal()
	}

	async fn question(&self, message: &str, signal: &CancellationToken) -> Result<String, String> {
		let mut output = tokio::io::stdout();
		let on_interrupt = Arc::clone(&self.on_interrupt);
		let mut callback = move || on_interrupt();
		question_terminal(message, &mut output, Some(signal), Some(&mut callback))
			.await
			.map_err(|error| error.to_string())
	}

	async fn secret(&self, message: &str, signal: &CancellationToken) -> Result<String, String> {
		if signal.is_cancelled() {
			return Err("Login cancelled".to_string());
		}
		let guard = RawModeGuard::enable();
		let mut stdout = io::stdout();
		let _ = stdout.write_all(message.as_bytes());
		let _ = stdout.flush();
		let newline = || {
			let mut stdout = io::stdout();
			let _ = stdout.write_all(b"\n");
			let _ = stdout.flush();
		};

		let mut stdin = tokio::io::stdin();
		let mut value = String::new();
		let mut buffer = [0u8; 1024];
		loop {
			let read = tokio::select! {
				result = tokio::io::AsyncReadExt::read(&mut stdin, &mut buffer) => Some(result),
				() = signal.cancelled() => None,
			};
			let Some(read) = read else {
				newline();
				drop(guard);
				return Err("Login cancelled".to_string());
			};
			match read {
				Ok(0) => {
					newline();
					drop(guard);
					(self.on_interrupt)();
					return Err("Login cancelled".to_string());
				}
				Ok(count) => {
					let chunk = String::from_utf8_lossy(&buffer[..count]);
					// Ignore escape sequences such as arrow keys.
					if chunk.starts_with('\u{1b}') {
						continue;
					}
					for ch in chunk.chars() {
						if ch == '\r' || ch == '\n' {
							newline();
							drop(guard);
							return Ok(value);
						}
						if ch == '\u{3}' {
							newline();
							drop(guard);
							(self.on_interrupt)();
							return Err("Login cancelled".to_string());
						}
						if ch == '\u{7f}' || ch == '\u{8}' {
							value.pop();
						} else if ch >= ' ' {
							value.push(ch);
						}
					}
				}
				Err(_) => {
					newline();
					drop(guard);
					return Err("Login cancelled".to_string());
				}
			}
		}
	}

	fn open_url(&self, url: &str) {
		open_browser(url);
	}
}
