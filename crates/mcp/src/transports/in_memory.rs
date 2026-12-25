//! Port of `packages/mcp/src/transports/in-memory.ts`: a transport pair for tests and embedders.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, Weak};

use async_trait::async_trait;

use crate::protocol::jsonrpc::{JsonRpcMessage, McpError};

use super::transport::{
	McpTransport, McpTransportCloseListener, McpTransportErrorListener, McpTransportMessageListener,
	McpTransportSendOptions, Subscription, TransportEvents,
};

#[derive(Default)]
pub struct InMemoryTransport {
	events: TransportEvents,
	peer: Mutex<Option<Weak<InMemoryTransport>>>,
	started: AtomicBool,
	closed: AtomicBool,
}

impl InMemoryTransport {
	pub fn new() -> Arc<Self> {
		Arc::new(InMemoryTransport::default())
	}

	pub fn connect_peer(&self, peer: &Arc<InMemoryTransport>) {
		let mut slot = self.peer.lock().expect("in-memory peer");
		if slot.is_some() {
			panic!("In-memory MCP transport already has a peer");
		}
		*slot = Some(Arc::downgrade(peer));
	}

	/// Exposed so tests can simulate transport-level failures.
	pub fn emit_error(&self, error: McpError) {
		self.events.emit_error(error);
	}

	fn deliver(&self, message: JsonRpcMessage) {
		if self.closed.load(Ordering::SeqCst) {
			return;
		}
		self.events.emit_message(message);
	}

	async fn close_inner(&self, notify_peer: bool) -> Result<(), McpError> {
		if self.closed.swap(true, Ordering::SeqCst) {
			return Ok(());
		}
		self.events.emit_close();
		if notify_peer {
			let peer = self
				.peer
				.lock()
				.expect("in-memory peer")
				.as_ref()
				.and_then(Weak::upgrade);
			if let Some(peer) = peer {
				if !peer.closed.swap(true, Ordering::SeqCst) {
					peer.events.emit_close();
				}
			}
		}
		Ok(())
	}
}

#[async_trait]
impl McpTransport for InMemoryTransport {
	async fn start(&self) -> Result<(), McpError> {
		if self.closed.load(Ordering::SeqCst) {
			return Err(McpError::connection_closed("MCP connection closed"));
		}
		self.started.store(true, Ordering::SeqCst);
		Ok(())
	}

	async fn send(&self, message: JsonRpcMessage, _options: McpTransportSendOptions) -> Result<(), McpError> {
		if !self.started.load(Ordering::SeqCst) || self.closed.load(Ordering::SeqCst) {
			return Err(McpError::connection_closed("MCP connection closed"));
		}
		let peer = self
			.peer
			.lock()
			.expect("in-memory peer")
			.as_ref()
			.and_then(Weak::upgrade);
		let Some(peer) = peer else {
			return Err(McpError::connection_closed("In-memory MCP peer is not connected"));
		};
		if !peer.started.load(Ordering::SeqCst) || peer.closed.load(Ordering::SeqCst) {
			return Err(McpError::connection_closed("In-memory MCP peer is not connected"));
		}
		let copy = message.clone();
		tokio::spawn(async move {
			peer.deliver(copy);
		});
		Ok(())
	}

	async fn close(&self) -> Result<(), McpError> {
		self.close_inner(true).await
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

pub fn create_in_memory_transport_pair() -> (Arc<InMemoryTransport>, Arc<InMemoryTransport>) {
	let client = InMemoryTransport::new();
	let server = InMemoryTransport::new();
	client.connect_peer(&server);
	server.connect_peer(&client);
	(client, server)
}
