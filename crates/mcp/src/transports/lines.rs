//! Port of `packages/mcp/src/transports/lines.ts`: newline-delimited JSON-RPC framing over stdout,
//! and a bounded stderr tail.

use std::sync::Arc;

use crate::protocol::jsonrpc::{JsonRpcMessage, McpError, parse_json_rpc_message};

pub const DEFAULT_MAX_STDERR_BYTES: usize = 64 * 1024;

pub type MessageCallback = Arc<dyn Fn(JsonRpcMessage) + Send + Sync>;
pub type ErrorCallback = Arc<dyn Fn(McpError) + Send + Sync>;
pub type StderrCallback = Arc<dyn Fn(&str) + Send + Sync>;

pub struct JsonRpcLineReaderOptions {
	pub max_message_bytes: Option<usize>,
	pub max_stderr_bytes: Option<usize>,
	/// Every stderr chunk, decoded as UTF-8.
	pub on_stderr: Option<StderrCallback>,
	pub on_message: MessageCallback,
	pub on_error: ErrorCallback,
}

/// Reads a program's output as MCP's stdio framing: newline-delimited JSON-RPC messages on stdout, and
/// a bounded tail of stderr for diagnostics.
pub struct JsonRpcLineReader {
	options: JsonRpcLineReaderOptions,
	/// The bytes of the incomplete message received so far.
	stdout_chunks: Vec<Vec<u8>>,
	stdout_pending_bytes: usize,
	stderr_buffer: Vec<u8>,
}

impl JsonRpcLineReader {
	pub fn new(options: JsonRpcLineReaderOptions) -> Self {
		JsonRpcLineReader {
			options,
			stdout_chunks: Vec::new(),
			stdout_pending_bytes: 0,
			stderr_buffer: Vec::new(),
		}
	}

	/// The last `max_stderr_bytes` of stderr.
	pub fn stderr(&self) -> String {
		String::from_utf8_lossy(&self.stderr_buffer).into_owned()
	}

	/// Takes the next stdout bytes and reports every complete message, or the error parsing it.
	pub fn read_stdout(&mut self, chunk: &[u8]) {
		let data = chunk;
		let max_message_bytes = self
			.options
			.max_message_bytes
			.unwrap_or(super::transport::DEFAULT_MAX_MESSAGE_BYTES);
		let mut start = 0;
		loop {
			let newline = data[start..].iter().position(|byte| *byte == 0x0a);
			let Some(newline) = newline else {
				if start < data.len() {
					self.stdout_chunks.push(data[start..].to_vec());
					self.stdout_pending_bytes += data.len() - start;
				}
				if self.stdout_pending_bytes > max_message_bytes {
					self.stdout_chunks.clear();
					self.stdout_pending_bytes = 0;
					(self.options.on_error)(McpError::other(format!(
						"MCP stdio message exceeds {max_message_bytes} bytes"
					)));
				}
				return;
			};
			let newline = start + newline;
			let mut line = data[start..newline].to_vec();
			if !self.stdout_chunks.is_empty() {
				let mut joined = Vec::with_capacity(self.stdout_pending_bytes + line.len());
				for pending in self.stdout_chunks.drain(..).collect::<Vec<_>>() {
					joined.extend_from_slice(&pending);
				}
				joined.extend_from_slice(&line);
				line = joined;
				self.stdout_pending_bytes = 0;
			}
			start = newline + 1;
			if line.len() > max_message_bytes {
				(self.options.on_error)(McpError::other(format!(
					"MCP stdio message exceeds {max_message_bytes} bytes"
				)));
				continue;
			}
			let mut text = String::from_utf8_lossy(&line).into_owned();
			if text.ends_with('\r') {
				text.pop();
			}
			if text.trim().is_empty() {
				continue;
			}
			match serde_json::from_str::<serde_json::Value>(&text)
				.map_err(McpError::from)
				.and_then(|value| parse_json_rpc_message(&value))
			{
				Ok(message) => (self.options.on_message)(message),
				Err(error) => (self.options.on_error)(error),
			}
		}
	}

	/// Takes the next stderr bytes into the tail and passes them to `on_stderr`.
	pub fn read_stderr(&mut self, chunk: &[u8]) {
		let max_stderr_bytes = self.options.max_stderr_bytes.unwrap_or(DEFAULT_MAX_STDERR_BYTES);
		self.stderr_buffer.extend_from_slice(chunk);
		if self.stderr_buffer.len() > max_stderr_bytes {
			let excess = self.stderr_buffer.len() - max_stderr_bytes;
			self.stderr_buffer.drain(..excess);
		}
		if let Some(on_stderr) = &self.options.on_stderr {
			on_stderr(&String::from_utf8_lossy(chunk));
		}
	}

	/// Ends stdout: a message without its newline is reported as an error and dropped.
	pub fn end(&mut self) {
		let pending: Vec<u8> = self.stdout_chunks.concat();
		if !String::from_utf8_lossy(&pending).trim().is_empty() {
			(self.options.on_error)(McpError::other(
				"MCP stdio server closed with an incomplete JSON-RPC message",
			));
		}
		self.stdout_chunks.clear();
		self.stdout_pending_bytes = 0;
	}
}
