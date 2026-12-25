//! Port of `packages/mcp/src/transports/pipe.ts`: MCP's stdio transport over a program that
//! something else runs.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use async_trait::async_trait;
use futures::future::{BoxFuture, Shared};

use crate::protocol::jsonrpc::{JsonRpcMessage, McpError};

use super::lines::{JsonRpcLineReader, JsonRpcLineReaderOptions};
use super::transport::{
	McpTransport, McpTransportCloseListener, McpTransportErrorListener, McpTransportMessageListener,
	McpTransportSendOptions, Subscription, TransportEvents,
};

const DEFAULT_CLOSE_TIMEOUT_MS: u64 = 2_000;

/// A running program's stdio, as `@earendil-works/pi-env`'s `RemoteProcess` provides it.
#[derive(Clone)]
pub struct McpPipe {
	pub write: Arc<dyn Fn(&[u8]) -> Result<(), McpError> + Send + Sync>,
	pub close_stdin: Arc<dyn Fn() + Send + Sync>,
	/// Kill the program (and what it started).
	pub close: Arc<dyn Fn() + Send + Sync>,
	/// Settles when the program has ended, whatever the reason.
	pub exited: Shared<BoxFuture<'static, Result<(), McpError>>>,
}

impl McpPipe {
	pub fn write_line(&self, text: &str) -> Result<(), McpError> {
		(self.write)(text.as_bytes())
	}
}

/// Handlers `PipeTransportOptions.open` connects to the program's output.
#[derive(Clone)]
pub struct McpPipeHandlers {
	pub on_stdout: Arc<dyn Fn(&[u8]) + Send + Sync>,
	pub on_stderr: Arc<dyn Fn(&[u8]) + Send + Sync>,
}

pub type PipeOpen = Arc<dyn Fn(McpPipeHandlers) -> BoxFuture<'static, Result<McpPipe, McpError>> + Send + Sync>;

pub struct PipeTransportOptions {
	/// Start the program; `on_stdout`/`on_stderr` receive its output from then on.
	pub open: PipeOpen,
	pub max_message_bytes: Option<usize>,
	pub max_stderr_bytes: Option<usize>,
	pub on_stderr: Option<Arc<dyn Fn(&str) + Send + Sync>>,
	/// After closing stdin, how long the program may take to exit before `close()` kills it.
	pub close_timeout_ms: Option<u64>,
}

impl PipeTransportOptions {
	pub fn new(open: PipeOpen) -> Self {
		PipeTransportOptions {
			open,
			max_message_bytes: None,
			max_stderr_bytes: None,
			on_stderr: None,
			close_timeout_ms: None,
		}
	}
}

/// MCP's stdio transport over a program that something else runs, for example on another machine.
pub struct PipeTransport {
	pub options: PipeTransportOptions,
	events: Arc<TransportEvents>,
	lines: Arc<Mutex<Option<JsonRpcLineReader>>>,
	pipe: Mutex<Option<McpPipe>>,
	started: Arc<AtomicBool>,
	closed: Arc<AtomicBool>,
	ended: Arc<AtomicBool>,
}

impl PipeTransport {
	pub fn new(options: PipeTransportOptions) -> Self {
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
		PipeTransport {
			options,
			events,
			lines: Arc::new(Mutex::new(Some(lines))),
			pipe: Mutex::new(None),
			started: Arc::new(AtomicBool::new(false)),
			closed: Arc::new(AtomicBool::new(false)),
			ended: Arc::new(AtomicBool::new(false)),
		}
	}

	/// The last `max_stderr_bytes` (default 64 KiB) of the program's stderr.
	pub fn stderr(&self) -> String {
		self.lines
			.lock()
			.expect("pipe lines")
			.as_ref()
			.map(JsonRpcLineReader::stderr)
			.unwrap_or_default()
	}

	fn is_closed(&self) -> bool {
		self.closed.load(Ordering::SeqCst)
	}
}

#[async_trait]
impl McpTransport for PipeTransport {
	async fn start(&self) -> Result<(), McpError> {
		if self.started.swap(true, Ordering::SeqCst) {
			return Err(McpError::other("MCP pipe transport already started"));
		}
		if self.is_closed() {
			return Err(McpError::connection_closed("MCP connection closed"));
		}
		let handlers = McpPipeHandlers {
			on_stdout: {
				let lines = Arc::clone(&self.lines);
				Arc::new(move |bytes: &[u8]| {
					if let Some(lines) = lines.lock().expect("pipe lines").as_mut() {
						lines.read_stdout(bytes);
					}
				})
			},
			on_stderr: {
				let lines = Arc::clone(&self.lines);
				Arc::new(move |bytes: &[u8]| {
					if let Some(lines) = lines.lock().expect("pipe lines").as_mut() {
						lines.read_stderr(bytes);
					}
				})
			},
		};
		let pipe = (self.options.open)(handlers).await?;
		if self.is_closed() {
			// close() ran while the program was starting and found nothing to shut down.
			(pipe.close)();
			return Err(McpError::connection_closed("MCP connection closed"));
		}
		*self.pipe.lock().expect("pipe") = Some(pipe.clone());
		let events = Arc::clone(&self.events);
		let lines = Arc::clone(&self.lines);
		let closed = Arc::clone(&self.closed);
		let ended = Arc::clone(&self.ended);
		let exited = pipe.exited.clone();
		tokio::spawn(async move {
			if let Err(error) = exited.await {
				if !closed.load(Ordering::SeqCst) {
					events.emit_error(error);
				}
			}
			ended.store(true, Ordering::SeqCst);
			if let Some(lines) = lines.lock().expect("pipe lines").as_mut() {
				lines.end();
			}
			events.emit_close();
		});
		Ok(())
	}

	async fn send(&self, message: JsonRpcMessage, _options: McpTransportSendOptions) -> Result<(), McpError> {
		let pipe = self.pipe.lock().expect("pipe").clone();
		let Some(pipe) = pipe else {
			return Err(McpError::connection_closed("MCP connection closed"));
		};
		if self.is_closed() || self.ended.load(Ordering::SeqCst) {
			return Err(McpError::connection_closed("MCP connection closed"));
		}
		pipe.write_line(&format!("{}\n", serde_json::to_string(&message)?))
	}

	async fn close(&self) -> Result<(), McpError> {
		if self.closed.swap(true, Ordering::SeqCst) {
			return Ok(());
		}
		let pipe = self.pipe.lock().expect("pipe").clone();
		let Some(pipe) = pipe else {
			self.events.emit_close();
			return Ok(());
		};
		if self.ended.load(Ordering::SeqCst) {
			self.events.emit_close();
			return Ok(());
		}
		// Shutdown per the spec: close stdin and let the program exit, then kill it.
		(pipe.close_stdin)();
		let timeout = Duration::from_millis(self.options.close_timeout_ms.unwrap_or(DEFAULT_CLOSE_TIMEOUT_MS));
		if tokio::time::timeout(timeout, pipe.exited.clone()).await.is_ok() {
			self.events.emit_close();
			return Ok(());
		}
		(pipe.close)();
		let _ = pipe.exited.clone().await;
		self.events.emit_close();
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
