//! Port of `packages/mcp/src/transports/stdio.ts`: a server started as a local process.

use std::collections::HashMap;
use std::process::Stdio;
use std::sync::atomic::{AtomicBool, AtomicI32, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use async_trait::async_trait;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::process::{ChildStdin, Command};
use tokio::sync::{Mutex as AsyncMutex, watch};

use crate::protocol::jsonrpc::{JsonRpcMessage, McpError};

use super::lines::{JsonRpcLineReader, JsonRpcLineReaderOptions};
use super::transport::{
	McpTransport, McpTransportCloseListener, McpTransportErrorListener, McpTransportMessageListener,
	McpTransportSendOptions, Subscription, TransportEvents,
};

const DEFAULT_CLOSE_TIMEOUT_MS: u64 = 2_000;
/// How long a server gets to exit on its own after stdin closes, before it is sent SIGTERM.
const STDIN_CLOSE_GRACE_MS: u64 = 500;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum StderrMode {
	Pipe,
	Inherit,
}

pub struct StdioTransportOptions {
	pub command: String,
	pub args: Vec<String>,
	pub cwd: Option<String>,
	pub env: HashMap<String, String>,
	pub inherit_env: Option<bool>,
	pub stderr: StderrMode,
	pub on_stderr: Option<Arc<dyn Fn(&str) + Send + Sync>>,
	pub max_message_bytes: Option<usize>,
	pub max_stderr_bytes: Option<usize>,
	/// Time to wait for the server to exit after SIGTERM before sending SIGKILL.
	pub close_timeout_ms: Option<u64>,
}

impl StdioTransportOptions {
	pub fn new(command: impl Into<String>) -> Self {
		StdioTransportOptions {
			command: command.into(),
			args: Vec::new(),
			cwd: None,
			env: HashMap::new(),
			inherit_env: None,
			stderr: StderrMode::Pipe,
			on_stderr: None,
			max_message_bytes: None,
			max_stderr_bytes: None,
			close_timeout_ms: None,
		}
	}
}

pub struct StdioTransport {
	pub options: StdioTransportOptions,
	events: Arc<TransportEvents>,
	lines: Arc<Mutex<Option<JsonRpcLineReader>>>,
	stdin: AsyncMutex<Option<ChildStdin>>,
	pid: AtomicI32,
	started: Arc<AtomicBool>,
	closed: Arc<AtomicBool>,
	exit: Mutex<watch::Receiver<bool>>,
	pipes_open: Arc<AtomicUsize>,
}

impl StdioTransport {
	pub fn new(options: StdioTransportOptions) -> Self {
		let events = Arc::new(TransportEvents::default());
		let message_events = Arc::clone(&events);
		let error_events = Arc::clone(&events);
		let lines = JsonRpcLineReader::new(JsonRpcLineReaderOptions {
			max_message_bytes: options.max_message_bytes,
			max_stderr_bytes: options.max_stderr_bytes,
			on_stderr: options.on_stderr.clone(),
			on_message: Arc::new(move |message| message_events.emit_message(message)),
			on_error: Arc::new(move |error| error_events.emit_error(error)),
		});
		let (_, exit) = watch::channel(false);
		StdioTransport {
			options,
			events,
			lines: Arc::new(Mutex::new(Some(lines))),
			stdin: AsyncMutex::new(None),
			pid: AtomicI32::new(0),
			started: Arc::new(AtomicBool::new(false)),
			closed: Arc::new(AtomicBool::new(false)),
			exit: Mutex::new(exit),
			pipes_open: Arc::new(AtomicUsize::new(2)),
		}
	}

	pub fn pid(&self) -> Option<u32> {
		let pid = self.pid.load(Ordering::SeqCst);
		(pid > 0).then_some(pid as u32)
	}

	pub fn stderr(&self) -> String {
		self.lines
			.lock()
			.expect("stdio lines")
			.as_ref()
			.map(JsonRpcLineReader::stderr)
			.unwrap_or_default()
	}

	fn is_closed(&self) -> bool {
		self.closed.load(Ordering::SeqCst)
	}
}

#[async_trait]
impl McpTransport for StdioTransport {
	async fn start(&self) -> Result<(), McpError> {
		if self.started.swap(true, Ordering::SeqCst) {
			return Err(McpError::other("MCP stdio transport already started"));
		}
		if self.is_closed() {
			return Err(McpError::connection_closed("MCP connection closed"));
		}
		let mut command = Command::new(&self.options.command);
		command.args(&self.options.args);
		if let Some(cwd) = &self.options.cwd {
			command.current_dir(cwd);
		}
		if self.options.inherit_env != Some(false) {
			for (key, value) in std::env::vars() {
				command.env(key, value);
			}
		}
		for (key, value) in &self.options.env {
			command.env(key, value);
		}
		command.stdin(Stdio::piped()).stdout(Stdio::piped());
		if self.options.stderr == StderrMode::Inherit {
			command.stderr(Stdio::inherit());
		} else {
			command.stderr(Stdio::piped());
		}
		#[cfg(unix)]
		command.process_group(0);

		let mut child = command.spawn().map_err(|error| McpError::other(error.to_string()))?;
		let pid = child.id().unwrap_or(0);
		self.pid.store(pid as i32, Ordering::SeqCst);
		let stdin = child.stdin.take();
		*self.stdin.lock().await = stdin;
		if let Some(stdout) = child.stdout.take() {
			let lines = Arc::clone(&self.lines);
			let events = Arc::clone(&self.events);
			let pipes = Arc::clone(&self.pipes_open);
			tokio::spawn(async move {
				let mut reader = stdout;
				let mut buffer = vec![0u8; 64 * 1024];
				loop {
					match reader.read(&mut buffer).await {
						Ok(0) => break,
						Ok(read) => {
							if let Some(lines) = lines.lock().expect("stdio lines").as_mut() {
								lines.read_stdout(&buffer[..read]);
							}
						}
						Err(error) => {
							events.emit_error(McpError::other(error.to_string()));
							break;
						}
					}
				}
				pipes.fetch_sub(1, Ordering::SeqCst);
			});
		}
		if let Some(stderr) = child.stderr.take() {
			let lines = Arc::clone(&self.lines);
			let events = Arc::clone(&self.events);
			let pipes = Arc::clone(&self.pipes_open);
			tokio::spawn(async move {
				let mut reader = stderr;
				let mut buffer = vec![0u8; 64 * 1024];
				loop {
					match reader.read(&mut buffer).await {
						Ok(0) => break,
						Ok(read) => {
							if let Some(lines) = lines.lock().expect("stdio lines").as_mut() {
								lines.read_stderr(&buffer[..read]);
							}
						}
						Err(error) => {
							events.emit_error(McpError::other(error.to_string()));
							break;
						}
					}
				}
				pipes.fetch_sub(1, Ordering::SeqCst);
			});
		}
		let (exit_sender, exit_receiver) = watch::channel(false);
		*self.exit.lock().expect("exit") = exit_receiver;
		let events = Arc::clone(&self.events);
		let lines = Arc::clone(&self.lines);
		let closed = Arc::clone(&self.closed);
		let pipes = Arc::clone(&self.pipes_open);
		tokio::spawn(async move {
			let _ = child.wait().await;
			// The program ended. Children that inherited its stdio keep the pipes open; the connection is
			// only lost once they close too.
			let deadline = tokio::time::Instant::now() + Duration::from_secs(30);
			while pipes.load(Ordering::SeqCst) > 0
				&& !closed.load(Ordering::SeqCst)
				&& tokio::time::Instant::now() < deadline
			{
				tokio::time::sleep(Duration::from_millis(5)).await;
			}
			// A server that ended on its own can leave children behind; signal the group.
			if !closed.load(Ordering::SeqCst) && pid > 0 {
				kill_process_tree(pid, Signal::Term);
			}
			if let Some(lines) = lines.lock().expect("stdio lines").as_mut() {
				lines.end();
			}
			let _ = exit_sender.send(true);
			events.emit_close();
		});
		Ok(())
	}

	async fn send(&self, message: JsonRpcMessage, _options: McpTransportSendOptions) -> Result<(), McpError> {
		if !self.started.load(Ordering::SeqCst) || self.is_closed() {
			return Err(McpError::connection_closed("MCP connection closed"));
		}
		let payload = format!("{}\n", serde_json::to_string(&message)?);
		let mut stdin = self.stdin.lock().await;
		let Some(stdin) = stdin.as_mut() else {
			return Err(McpError::connection_closed("MCP connection closed"));
		};
		stdin
			.write_all(payload.as_bytes())
			.await
			.map_err(|error| McpError::other(error.to_string()))?;
		stdin.flush().await.map_err(|error| McpError::other(error.to_string()))
	}

	async fn close(&self) -> Result<(), McpError> {
		if self.closed.swap(true, Ordering::SeqCst) {
			return Ok(());
		}
		let pid = self.pid.load(Ordering::SeqCst);
		if pid <= 0 {
			self.events.emit_close();
			return Ok(());
		}
		// Shutdown per the spec: close stdin and let the server exit, then SIGTERM, then SIGKILL.
		drop(self.stdin.lock().await.take());
		let close_timeout = Duration::from_millis(self.options.close_timeout_ms.unwrap_or(DEFAULT_CLOSE_TIMEOUT_MS));
		let grace = close_timeout.min(Duration::from_millis(STDIN_CLOSE_GRACE_MS));
		if wait_for_pipes(&self.pipes_open, grace).await {
			kill_process_tree(pid as u32, Signal::Term);
			return Ok(());
		}
		kill_process_tree(pid as u32, Signal::Term);
		if wait_for_pipes(&self.pipes_open, close_timeout).await {
			return Ok(());
		}
		kill_process_tree(pid as u32, Signal::Kill);
		let _ = wait_for_pipes(&self.pipes_open, close_timeout).await;
		Ok(())
	}

	fn on_message(&self, listener: McpTransportMessageListener) -> Subscription {
		self.events.on_message(listener)
	}

	fn on_error(&self, listener: McpTransportErrorListener) -> Subscription {
		self.events.on_error(listener)
	}

	fn on_close(&self, listener: McpTransportCloseListener) -> Subscription {
		self.events.on_close(listener)
	}
}

async fn wait_for_pipes(open: &AtomicUsize, timeout: Duration) -> bool {
	let deadline = tokio::time::Instant::now() + timeout;
	while open.load(Ordering::SeqCst) > 0 {
		if tokio::time::Instant::now() >= deadline {
			return false;
		}
		tokio::time::sleep(Duration::from_millis(5)).await;
	}
	true
}

async fn wait_for_exit(exit: &mut watch::Receiver<bool>, timeout: Duration) -> bool {
	let wait = async {
		loop {
			if *exit.borrow() {
				return true;
			}
			if exit.changed().await.is_err() {
				return true;
			}
		}
	};
	tokio::time::timeout(timeout, wait).await.unwrap_or(false)
}

#[derive(Clone, Copy)]
enum Signal {
	Term,
	Kill,
}

fn kill_process_tree(pid: u32, signal: Signal) {
	#[cfg(unix)]
	{
		use nix::sys::signal::{Signal as NixSignal, killpg};
		use nix::unistd::Pid;
		let signal = match signal {
			Signal::Term => NixSignal::SIGTERM,
			Signal::Kill => NixSignal::SIGKILL,
		};
		// Negative pid: the whole group, so wrappers like `npx` do not leave the server behind.
		let _ = killpg(Pid::from_raw(pid as i32), signal);
	}
	#[cfg(not(unix))]
	{
		let _ = (pid, signal);
	}
}
