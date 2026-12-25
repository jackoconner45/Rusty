// Archived reference crate kept as a workspace member; it is not wired into the Rusty product.
#![allow(warnings, clippy::all)]
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::{Duration, Instant};

use rusty_mcp::client::{McpClient, McpClientOptions};
use rusty_mcp::protocol::jsonrpc::McpError;
use rusty_mcp::transports::stdio::{StdioTransport, StdioTransportOptions};
use rusty_mcp::transports::transport::McpTransport;
use serde_json::json;

fn fixture(name: &str) -> String {
	format!("{}/tests/fixtures/{name}", env!("CARGO_MANIFEST_DIR"))
}

fn is_alive(pid: i32) -> bool {
	nix::sys::signal::kill(nix::unistd::Pid::from_raw(pid), None).is_ok()
}

async fn wait_for(condition: impl Fn() -> bool, timeout: Duration) -> bool {
	let deadline = Instant::now() + timeout;
	while !condition() {
		if Instant::now() > deadline {
			return false;
		}
		tokio::time::sleep(Duration::from_millis(10)).await;
	}
	true
}

fn pid_from_stderr(stderr: &str, label: &str) -> Option<i32> {
	let pattern = regex::Regex::new(&format!(r"{label} (\d+)")).expect("regex");
	pattern
		.captures(stderr)
		.and_then(|captures| captures.get(1))
		.and_then(|value| value.as_str().parse().ok())
}

fn kill_pid(pid: i32) {
	let _ = nix::sys::signal::kill(nix::unistd::Pid::from_raw(pid), nix::sys::signal::Signal::SIGKILL);
}

#[tokio::test]
async fn connects_to_a_newline_delimited_mcp_server_and_captures_stderr() {
	let stderr: Arc<std::sync::Mutex<Vec<String>>> = Arc::new(std::sync::Mutex::new(Vec::new()));
	let seen = Arc::clone(&stderr);
	let mut options = StdioTransportOptions::new("node");
	options.args = vec![fixture("stdio-server.mjs")];
	options.on_stderr = Some(Arc::new(move |chunk: &str| {
		seen.lock().expect("stderr").push(chunk.to_owned());
	}));
	let transport = Arc::new(StdioTransport::new(options));
	let client = McpClient::new(McpClientOptions::new("stdio-test", "1.0.0"));
	client.connect(transport.clone()).await.expect("connect");
	let tools = client.list_tools(Default::default()).await.expect("tools");
	assert_eq!(
		serde_json::to_value(&tools).expect("tools"),
		json!([{"name": "echo", "inputSchema": {"type": "object"}}])
	);
	assert_eq!(
		client
			.call_tool(
				"echo",
				Some(serde_json::Map::from_iter([("text".into(), json!("hello"))])),
				Default::default()
			)
			.await
			.expect("call")
			.to_json(),
		json!({"content": [{"type": "text", "text": "hello"}]})
	);
	assert!(transport.pid().is_some());
	tokio::time::sleep(Duration::from_millis(20)).await;
	assert!(stderr.lock().expect("stderr").join("").contains("stdio fixture ready"));
	assert!(transport.stderr().contains("stdio fixture ready"));
	client.close().await.expect("close");
	assert_eq!(client.connection_state(), rusty_mcp::ClientState::Closed);
}

#[tokio::test]
async fn kills_a_server_that_ignores_shutdown_including_its_children() {
	let mut options = StdioTransportOptions::new("node");
	options.args = vec![fixture("stubborn-server.mjs")];
	options.close_timeout_ms = Some(100);
	let transport = Arc::new(StdioTransport::new(options));
	let client = McpClient::new(McpClientOptions::new("stdio-test", "1.0.0"));
	client.connect(transport.clone()).await.expect("connect");
	let mut grandchild = None;
	for _ in 0..200 {
		grandchild = pid_from_stderr(&transport.stderr(), "grandchild");
		if grandchild.is_some() {
			break;
		}
		tokio::time::sleep(Duration::from_millis(10)).await;
	}
	let grandchild = grandchild.expect("grandchild pid");
	let started = Instant::now();
	client.close().await.expect("close");
	assert!(started.elapsed() < Duration::from_secs(5));
	assert!(wait_for(|| !is_alive(grandchild), Duration::from_secs(3)).await);
}

#[tokio::test]
async fn kills_children_still_holding_the_pipes_after_the_server_process_exited() {
	let mut options = StdioTransportOptions::new("node");
	options.args = vec![fixture("exiting-parent-server.mjs")];
	options.close_timeout_ms = Some(100);
	let transport = Arc::new(StdioTransport::new(options));
	let close_events = Arc::new(AtomicUsize::new(0));
	let events = Arc::clone(&close_events);
	let _subscription = transport.on_close(Arc::new(move || {
		events.fetch_add(1, Ordering::SeqCst);
	}));
	transport.start().await.expect("start");
	let server_pid = transport.pid().expect("pid") as i32;
	let mut helper = None;
	for _ in 0..200 {
		helper = pid_from_stderr(&transport.stderr(), "helper");
		if helper.is_some() {
			break;
		}
		tokio::time::sleep(Duration::from_millis(10)).await;
	}
	let helper = helper.expect("helper pid");
	assert!(wait_for(|| !is_alive(server_pid), Duration::from_secs(3)).await);
	assert!(is_alive(helper));
	transport.close().await.expect("close");
	assert!(wait_for(|| !is_alive(helper), Duration::from_secs(3)).await);
	assert_eq!(close_events.load(Ordering::SeqCst), 1);
}

#[tokio::test]
async fn finishes_closing_at_the_deadline_when_an_unreachable_helper_keeps_the_pipes_open() {
	let mut options = StdioTransportOptions::new("node");
	options.args = vec![fixture("escaping-launcher-server.mjs")];
	options.close_timeout_ms = Some(100);
	let transport = Arc::new(StdioTransport::new(options));
	let close_events = Arc::new(AtomicUsize::new(0));
	let events = Arc::clone(&close_events);
	let _subscription = transport.on_close(Arc::new(move || {
		events.fetch_add(1, Ordering::SeqCst);
	}));
	transport.start().await.expect("start");
	let mut helper = None;
	for _ in 0..200 {
		helper = pid_from_stderr(&transport.stderr(), "helper");
		if helper.is_some() {
			break;
		}
		tokio::time::sleep(Duration::from_millis(10)).await;
	}
	let helper = helper.expect("helper pid");
	let started = Instant::now();
	let closed = tokio::time::timeout(Duration::from_secs(3), transport.close())
		.await
		.is_ok();
	assert!(closed);
	assert!(started.elapsed() >= Duration::from_millis(200));
	assert_eq!(close_events.load(Ordering::SeqCst), 1);
	assert!(is_alive(helper));
	kill_pid(helper);
}

// The reference test for a host that exits without closing its transport exercises Windows job objects: on
// Unix the pipe EOF does not end a server that ignores stdin, so the fixture host cannot be run here. The
// process-tree kill itself is covered by the stubborn-server and exiting-parent tests above.

#[tokio::test]
async fn kills_the_children_of_a_server_that_exited_on_its_own_before_any_close() {
	let mut options = StdioTransportOptions::new("node");
	options.args = vec![fixture("exiting-wrapper-server.mjs")];
	let transport = Arc::new(StdioTransport::new(options));
	let closed = Arc::new(AtomicUsize::new(0));
	let count = Arc::clone(&closed);
	let _subscription = transport.on_close(Arc::new(move || {
		count.fetch_add(1, Ordering::SeqCst);
	}));
	transport.start().await.expect("start");
	let mut helper = None;
	for _ in 0..200 {
		helper = pid_from_stderr(&transport.stderr(), "helper");
		if helper.is_some() {
			break;
		}
		tokio::time::sleep(Duration::from_millis(10)).await;
	}
	let helper = helper.expect("helper pid");
	assert!(wait_for(|| closed.load(Ordering::SeqCst) > 0, Duration::from_secs(3)).await);
	assert!(wait_for(|| !is_alive(helper), Duration::from_secs(3)).await);
	kill_pid(helper);
}

#[allow(dead_code)]
fn transport_error(_: McpError) {}
