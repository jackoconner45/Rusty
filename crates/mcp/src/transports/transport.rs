//! Port of `packages/mcp/src/transports/transport.ts`: the transport interface and listener bookkeeping.

use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use async_trait::async_trait;
use tokio_util::sync::CancellationToken;

use crate::protocol::jsonrpc::{JsonRpcMessage, McpError};

pub const DEFAULT_MAX_MESSAGE_BYTES: usize = 16 * 1024 * 1024;

pub type McpTransportMessageListener = Arc<dyn Fn(JsonRpcMessage) + Send + Sync>;
pub type McpTransportErrorListener = Arc<dyn Fn(McpError) + Send + Sync>;
pub type McpTransportCloseListener = Arc<dyn Fn() + Send + Sync>;

/// Options of one `send`.
#[derive(Clone, Default)]
pub struct McpTransportSendOptions {
	/// Aborted once the sender no longer waits for a reply. A transport must not dispatch after that.
	pub signal: Option<CancellationToken>,
	/// HTTP headers for this message (`Mcp-Param-*` of MCP 2026-07-28).
	pub headers: Option<Vec<(String, String)>>,
}

/// Removes a listener when dropped.
pub struct Subscription {
	remover: Option<Box<dyn FnOnce() + Send + Sync>>,
}

impl Subscription {
	pub fn empty() -> Self {
		Subscription { remover: None }
	}
}

impl Drop for Subscription {
	fn drop(&mut self) {
		if let Some(remover) = self.remover.take() {
			remover();
		}
	}
}

#[async_trait]
pub trait McpTransport: Send + Sync {
	async fn start(&self) -> Result<(), McpError>;
	async fn send(&self, message: JsonRpcMessage, options: McpTransportSendOptions) -> Result<(), McpError>;
	async fn close(&self) -> Result<(), McpError>;
	fn on_message(&self, listener: McpTransportMessageListener) -> Subscription;
	fn on_error(&self, listener: McpTransportErrorListener) -> Subscription;
	fn on_close(&self, listener: McpTransportCloseListener) -> Subscription;
	/// Whether the transport sends `McpTransportSendOptions.headers` (HTTP transports).
	fn sends_headers(&self) -> bool {
		false
	}
	/// The negotiated protocol version, for transports that send it with every message.
	fn set_protocol_version(&self, _version: &str) {}
}

/// Listener bookkeeping shared by transports. `emit_close` fires at most once per transport.
#[derive(Default)]
pub struct TransportEvents {
	next_id: AtomicUsize,
	messages: Arc<Mutex<Vec<(usize, McpTransportMessageListener)>>>,
	errors: Arc<Mutex<Vec<(usize, McpTransportErrorListener)>>>,
	closes: Arc<Mutex<Vec<(usize, McpTransportCloseListener)>>>,
	close_emitted: AtomicBool,
}

impl TransportEvents {
	fn subscribe<T: Send + Sync + ?Sized + 'static>(
		list: &Arc<Mutex<Vec<(usize, Arc<T>)>>>,
		next_id: &AtomicUsize,
		listener: Arc<T>,
	) -> Subscription {
		let id = next_id.fetch_add(1, Ordering::Relaxed);
		list.lock().expect("transport listeners").push((id, listener));
		let list = Arc::clone(list);
		Subscription {
			remover: Some(Box::new(move || {
				list.lock()
					.expect("transport listeners")
					.retain(|(entry, _)| *entry != id);
			})),
		}
	}

	fn snapshot<T: Send + Sync + ?Sized + 'static>(list: &Arc<Mutex<Vec<(usize, Arc<T>)>>>) -> Vec<Arc<T>> {
		list.lock()
			.expect("transport listeners")
			.iter()
			.map(|(_, listener)| Arc::clone(listener))
			.collect()
	}

	pub fn on_message(&self, listener: McpTransportMessageListener) -> Subscription {
		Self::subscribe(&self.messages, &self.next_id, listener)
	}

	pub fn on_error(&self, listener: McpTransportErrorListener) -> Subscription {
		Self::subscribe(&self.errors, &self.next_id, listener)
	}

	pub fn on_close(&self, listener: McpTransportCloseListener) -> Subscription {
		Self::subscribe(&self.closes, &self.next_id, listener)
	}

	pub fn emit_message(&self, message: JsonRpcMessage) {
		for listener in Self::snapshot(&self.messages) {
			listener(message.clone());
		}
	}

	pub fn emit_error(&self, error: McpError) {
		for listener in Self::snapshot(&self.errors) {
			listener(error.clone());
		}
	}

	pub fn emit_close(&self) {
		if self.close_emitted.swap(true, Ordering::SeqCst) {
			return;
		}
		for listener in Self::snapshot(&self.closes) {
			listener();
		}
	}
}
