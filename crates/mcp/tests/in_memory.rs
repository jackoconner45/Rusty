// Archived reference crate kept as a workspace member; it is not wired into the Rusty product.
#![allow(warnings, clippy::all)]
use std::sync::{Arc, Mutex};
use std::time::Duration;

use rusty_mcp::protocol::jsonrpc::{JsonRpcMessage, McpError};
use rusty_mcp::testing::{InMemoryTransport, create_in_memory_transport_pair};
use rusty_mcp::transports::transport::{McpTransport, McpTransportSendOptions};
use serde_json::json;

#[tokio::test]
async fn delivers_messages_to_the_peer_and_forgets_the_peer_when_it_closes() {
	let (client, server) = create_in_memory_transport_pair();
	let received: Arc<Mutex<Vec<JsonRpcMessage>>> = Arc::new(Mutex::new(Vec::new()));
	let seen = Arc::clone(&received);
	let _subscription = server.on_message(Arc::new(move |message| {
		seen.lock().expect("received").push(message);
	}));
	let closed = Arc::new(Mutex::new(0));
	let closes = Arc::clone(&closed);
	let _close_subscription = client.on_close(Arc::new(move || {
		*closes.lock().expect("closed") += 1;
	}));
	client.start().await.expect("start");
	server.start().await.expect("start");
	client
		.send(
			rusty_mcp::protocol::jsonrpc::parse_json_rpc_message(&json!({"jsonrpc": "2.0", "id": 1, "method": "x"}))
				.expect("message"),
			McpTransportSendOptions::default(),
		)
		.await
		.expect("send");
	assert!(wait_until(|| received.lock().expect("received").len() == 1).await);
	server.close().await.expect("close");
	assert!(wait_until(|| *closed.lock().expect("closed") == 1).await);
	let error = client
		.send(
			rusty_mcp::protocol::jsonrpc::parse_json_rpc_message(&json!({"jsonrpc": "2.0", "id": 2, "method": "x"}))
				.expect("message"),
			McpTransportSendOptions::default(),
		)
		.await
		.expect_err("closed peer");
	assert!(matches!(error, McpError::ConnectionClosed(_)));
}

async fn wait_until(condition: impl Fn() -> bool) -> bool {
	for _ in 0..200 {
		if condition() {
			return true;
		}
		tokio::time::sleep(Duration::from_millis(5)).await;
	}
	false
}

#[allow(dead_code)]
fn transports(_: &Arc<InMemoryTransport>) {}
