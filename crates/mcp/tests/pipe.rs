// Archived reference crate kept as a workspace member; it is not wired into the Rusty product.
#![allow(warnings, clippy::all)]
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use futures::FutureExt;
use rusty_mcp::McpError;
use rusty_mcp::client::{McpClient, McpClientOptions};
use rusty_mcp::protocol::jsonrpc::JsonRpcMessage;
use rusty_mcp::transports::pipe::{McpPipe, McpPipeHandlers, PipeTransport, PipeTransportOptions};
use rusty_mcp::transports::transport::{McpTransport, McpTransportSendOptions};
use serde_json::json;
use tokio::sync::oneshot;

struct FakeProgram {
	transport: Arc<PipeTransport>,
	calls: Arc<Mutex<Vec<String>>>,
	written: Arc<Mutex<Vec<String>>>,
	messages: Arc<Mutex<Vec<JsonRpcMessage>>>,
	errors: Arc<Mutex<Vec<String>>>,
	closed: Arc<AtomicBool>,
	handlers: Arc<Mutex<Option<McpPipeHandlers>>>,
	exited: Arc<Mutex<Option<oneshot::Sender<Result<(), McpError>>>>>,
}

impl FakeProgram {
	fn stdout(&self, text: &str) {
		let handlers = self.handlers.lock().expect("handlers").clone();
		if let Some(handlers) = handlers {
			(handlers.on_stdout)(text.as_bytes());
		}
	}

	fn stderr(&self, text: &str) {
		let handlers = self.handlers.lock().expect("handlers").clone();
		if let Some(handlers) = handlers {
			(handlers.on_stderr)(text.as_bytes());
		}
	}

	fn exit(&self) {
		if let Some(sender) = self.exited.lock().expect("exited").take() {
			let _ = sender.send(Ok(()));
		}
	}

	fn fail(&self, message: &str) {
		if let Some(sender) = self.exited.lock().expect("exited").take() {
			let _ = sender.send(Err(McpError::other(message)));
		}
	}

	async fn settle(&self) {
		for _ in 0..20 {
			tokio::task::yield_now().await;
			tokio::time::sleep(Duration::from_millis(1)).await;
		}
	}

	fn messages(&self) -> Vec<serde_json::Value> {
		self.messages
			.lock()
			.expect("messages")
			.iter()
			.map(JsonRpcMessage::to_json)
			.collect()
	}

	fn errors(&self) -> Vec<String> {
		self.errors.lock().expect("errors").clone()
	}

	fn calls(&self) -> Vec<String> {
		self.calls.lock().expect("calls").clone()
	}
}

async fn start_fake(configure: impl FnOnce(&mut PipeTransportOptions)) -> FakeProgram {
	let calls: Arc<Mutex<Vec<String>>> = Arc::new(Mutex::new(Vec::new()));
	let written: Arc<Mutex<Vec<String>>> = Arc::new(Mutex::new(Vec::new()));
	let handlers: Arc<Mutex<Option<McpPipeHandlers>>> = Arc::new(Mutex::new(None));
	let exited: Arc<Mutex<Option<oneshot::Sender<Result<(), McpError>>>>> = Arc::new(Mutex::new(None));
	let open_calls = Arc::clone(&calls);
	let open_written = Arc::clone(&written);
	let open_handlers = Arc::clone(&handlers);
	let open_exited = Arc::clone(&exited);
	let mut options = PipeTransportOptions::new(Arc::new(move |pipe_handlers| {
		let calls = Arc::clone(&open_calls);
		let written = Arc::clone(&open_written);
		let handlers = Arc::clone(&open_handlers);
		let exited = Arc::clone(&open_exited);
		async move {
			*handlers.lock().expect("handlers") = Some(pipe_handlers);
			let (sender, receiver) = oneshot::channel::<Result<(), McpError>>();
			*exited.lock().expect("exited") = Some(sender);
			let write_calls = Arc::clone(&calls);
			let write_written = Arc::clone(&written);
			let close_calls = Arc::clone(&calls);
			let close_exited = Arc::clone(&exited);
			Ok(McpPipe {
				write: Arc::new(move |bytes: &[u8]| {
					write_written
						.lock()
						.expect("written")
						.push(String::from_utf8_lossy(bytes).into_owned());
					let _ = &write_calls;
					Ok(())
				}),
				close_stdin: Arc::new({
					let calls = Arc::clone(&calls);
					move || calls.lock().expect("calls").push("closeStdin".into())
				}),
				close: Arc::new(move || {
					close_calls.lock().expect("calls").push("close".into());
					if let Some(sender) = close_exited.lock().expect("exited").take() {
						let _ = sender.send(Err(McpError::other("aborted")));
					}
				}),
				exited: async move { receiver.await.unwrap_or(Ok(())) }.boxed().shared(),
			})
		}
		.boxed()
	}));
	configure(&mut options);
	let transport = Arc::new(PipeTransport::new(options));
	let messages: Arc<Mutex<Vec<JsonRpcMessage>>> = Arc::new(Mutex::new(Vec::new()));
	let errors: Arc<Mutex<Vec<String>>> = Arc::new(Mutex::new(Vec::new()));
	let closed = Arc::new(AtomicBool::new(false));
	{
		let messages = Arc::clone(&messages);
		let _messages_subscription = transport.on_message(Arc::new(move |message| {
			messages.lock().expect("messages").push(message);
		}));
		// Keep the subscriptions alive for the transport's lifetime by leaking them into the program.
		std::mem::forget(_messages_subscription);
	}
	{
		let errors = Arc::clone(&errors);
		let subscription = transport.on_error(Arc::new(move |error| {
			errors.lock().expect("errors").push(error.to_string());
		}));
		std::mem::forget(subscription);
	}
	{
		let closed = Arc::clone(&closed);
		let subscription = transport.on_close(Arc::new(move || {
			closed.store(true, Ordering::SeqCst);
		}));
		std::mem::forget(subscription);
	}
	transport.start().await.expect("start fake");
	FakeProgram {
		transport,
		calls,
		written,
		messages,
		errors,
		closed,
		handlers,
		exited,
	}
}

fn ping(id: i64) -> JsonRpcMessage {
	rusty_mcp::protocol::jsonrpc::parse_json_rpc_message(&json!({"jsonrpc": "2.0", "id": id, "method": "ping"}))
		.expect("ping")
}

#[tokio::test]
async fn joins_messages_split_across_chunks_and_splits_several_messages_in_one_chunk() {
	let program = start_fake(|_| {}).await;
	let messages = [ping(1), ping(2), ping(3)].map(|message| message.to_json().to_string());
	program.stdout(&messages[0][..10]);
	program.stdout(&format!("{}\n{}", &messages[0][10..], messages[1]));
	program.stdout(&format!("\n{}\n", messages[2]));
	assert_eq!(
		program.messages(),
		vec![ping(1).to_json(), ping(2).to_json(), ping(3).to_json()]
	);
	assert!(program.errors().is_empty());
}

#[tokio::test]
async fn strips_a_trailing_carriage_return_and_skips_blank_lines() {
	let program = start_fake(|_| {}).await;
	program.stdout(&format!("\n\r\n   \n{}\r\n\n", ping(1).to_json()));
	assert_eq!(program.messages(), vec![ping(1).to_json()]);
	assert!(program.errors().is_empty());
}

#[tokio::test]
async fn reports_invalid_messages_and_keeps_reading() {
	let program = start_fake(|_| {}).await;
	program.stdout(&format!("not json\n{{\"jsonrpc\":\"1.0\"}}\n{}\n", ping(1).to_json()));
	assert_eq!(program.messages(), vec![ping(1).to_json()]);
	assert_eq!(program.errors().len(), 2);
}

#[tokio::test]
async fn drops_messages_over_max_message_bytes_complete_or_not() {
	let program = start_fake(|options| options.max_message_bytes = Some(48)).await;
	program.stdout(&format!(
		"{}\n{}\n",
		json!({"jsonrpc": "2.0", "method": "x".repeat(48)}),
		ping(1).to_json()
	));
	program.stdout(&"y".repeat(49));
	program.stdout(&format!("\n{}\n", ping(2).to_json()));
	assert_eq!(program.messages(), vec![ping(1).to_json(), ping(2).to_json()]);
	assert_eq!(
		program.errors(),
		vec![
			"MCP stdio message exceeds 48 bytes".to_owned(),
			"MCP stdio message exceeds 48 bytes".to_owned()
		]
	);
}

#[tokio::test]
async fn keeps_a_bounded_stderr_tail_and_passes_every_chunk_to_on_stderr() {
	let chunks: Arc<Mutex<Vec<String>>> = Arc::new(Mutex::new(Vec::new()));
	let seen = Arc::clone(&chunks);
	let program = start_fake(move |options| {
		options.max_stderr_bytes = Some(8);
		options.on_stderr = Some(Arc::new(move |chunk: &str| {
			seen.lock().expect("chunks").push(chunk.to_owned());
		}));
	})
	.await;
	program.stderr("starting\n");
	program.stderr("ready\n");
	assert_eq!(
		chunks.lock().expect("chunks").clone(),
		vec!["starting\n".to_owned(), "ready\n".to_owned()]
	);
	assert_eq!(program.transport.stderr(), "g\nready\n");
}

#[tokio::test]
async fn writes_each_message_as_one_line() {
	let program = start_fake(|_| {}).await;
	program
		.transport
		.send(ping(1), McpTransportSendOptions::default())
		.await
		.expect("send");
	assert_eq!(
		program.written.lock().expect("written").clone(),
		vec![format!("{}\n", ping(1).to_json())]
	);
}

#[tokio::test]
async fn reports_an_incomplete_message_when_the_program_exits_then_closes() {
	let program = start_fake(|_| {}).await;
	program.stdout("{\"jsonrpc\":\"2.0\"");
	program.exit();
	program.settle().await;
	assert_eq!(
		program.errors(),
		vec!["MCP stdio server closed with an incomplete JSON-RPC message".to_owned()]
	);
	assert!(program.closed.load(Ordering::SeqCst));
}

#[tokio::test]
async fn reports_a_failed_exit_it_did_not_cause_then_closes() {
	let program = start_fake(|_| {}).await;
	program.fail("connection lost");
	program.settle().await;
	assert_eq!(program.errors(), vec!["connection lost".to_owned()]);
	assert!(program.closed.load(Ordering::SeqCst));
}

#[tokio::test]
async fn rejects_send_after_close_and_after_the_program_ended() {
	let closed_by_us = start_fake(|_| {}).await;
	closed_by_us.exit();
	closed_by_us.transport.close().await.expect("close");
	let error = closed_by_us
		.transport
		.send(ping(1), McpTransportSendOptions::default())
		.await
		.expect_err("closed");
	assert!(matches!(error, McpError::ConnectionClosed(_)));

	let ended = start_fake(|_| {}).await;
	ended.exit();
	ended.settle().await;
	let error = ended
		.transport
		.send(ping(1), McpTransportSendOptions::default())
		.await
		.expect_err("ended");
	assert!(matches!(error, McpError::ConnectionClosed(_)));
	assert!(ended.written.lock().expect("written").is_empty());
}

#[tokio::test]
async fn closes_stdin_and_does_not_kill_a_program_that_exits_in_time() {
	let program = start_fake(|_| {}).await;
	let transport = Arc::clone(&program.transport);
	let closing = tokio::spawn(async move { transport.close().await });
	tokio::time::sleep(Duration::from_millis(10)).await;
	assert_eq!(program.calls(), vec!["closeStdin".to_owned()]);
	let error = program
		.transport
		.send(ping(1), McpTransportSendOptions::default())
		.await
		.expect_err("closing");
	assert!(matches!(error, McpError::ConnectionClosed(_)));
	assert!(program.written.lock().expect("written").is_empty());
	program.exit();
	closing.await.expect("join").expect("close");
	assert_eq!(program.calls(), vec!["closeStdin".to_owned()]);
	assert!(program.closed.load(Ordering::SeqCst));
	assert!(program.errors().is_empty());
}

#[tokio::test]
async fn shuts_down_once_when_closed_twice() {
	let program = start_fake(|_| {}).await;
	let first = program.transport.close();
	let second = program.transport.close();
	program.exit();
	let _ = tokio::join!(first, second);
	program.transport.close().await.expect("close");
	assert_eq!(program.calls(), vec!["closeStdin".to_owned()]);
	assert!(program.closed.load(Ordering::SeqCst));
}

#[tokio::test]
async fn kills_a_program_only_after_close_timeout() {
	let program = start_fake(|options| options.close_timeout_ms = Some(100)).await;
	let transport = Arc::clone(&program.transport);
	let closing = tokio::spawn(async move { transport.close().await });
	tokio::time::sleep(Duration::from_millis(50)).await;
	assert_eq!(program.calls(), vec!["closeStdin".to_owned()]);
	closing.await.expect("join").expect("close");
	assert_eq!(program.calls(), vec!["closeStdin".to_owned(), "close".to_owned()]);
	assert!(program.closed.load(Ordering::SeqCst));
	assert!(program.errors().is_empty());
}

#[tokio::test]
async fn rejects_start_when_open_rejects() {
	let transport = PipeTransport::new(PipeTransportOptions::new(Arc::new(|_handlers| {
		async move { Err(McpError::other("not_supported")) }.boxed()
	})));
	let error = transport.start().await.expect_err("fails");
	assert_eq!(error.to_string(), "not_supported");
}

#[tokio::test]
async fn kills_a_program_that_finished_starting_after_close() {
	let opened: Arc<Mutex<Option<oneshot::Sender<McpPipe>>>> = Arc::new(Mutex::new(None));
	let opened_sender = Arc::clone(&opened);
	let transport = Arc::new(PipeTransport::new(PipeTransportOptions::new(Arc::new(
		move |_handlers| {
			let opened = Arc::clone(&opened_sender);
			async move {
				let (sender, receiver) = oneshot::channel();
				*opened.lock().expect("opened") = Some(sender);
				receiver.await.map_err(|_| McpError::other("closed"))
			}
			.boxed()
		},
	))));
	let starting = {
		let transport = Arc::clone(&transport);
		tokio::spawn(async move { transport.start().await })
	};
	tokio::time::sleep(Duration::from_millis(10)).await;
	transport.close().await.expect("close");
	let exited: Arc<Mutex<Option<oneshot::Sender<Result<(), McpError>>>>> = Arc::new(Mutex::new(None));
	let killed = Arc::new(AtomicBool::new(false));
	let (exit_sender, exit_receiver) = oneshot::channel::<Result<(), McpError>>();
	*exited.lock().expect("exited") = Some(exit_sender);
	let kill_flag = Arc::clone(&killed);
	let exit_flag = Arc::clone(&exited);
	let pipe = McpPipe {
		write: Arc::new(|_| Ok(())),
		close_stdin: Arc::new(|| {}),
		close: Arc::new(move || {
			kill_flag.store(true, Ordering::SeqCst);
			if let Some(sender) = exit_flag.lock().expect("exited").take() {
				let _ = sender.send(Err(McpError::other("aborted")));
			}
		}),
		exited: async move { exit_receiver.await.unwrap_or(Ok(())) }.boxed().shared(),
	};
	let _ = opened.lock().expect("opened").take().expect("open pending").send(pipe);
	let error = starting.await.expect("join").expect_err("starts after close");
	assert!(matches!(error, McpError::ConnectionClosed(_)));
	assert!(killed.load(Ordering::SeqCst));
}

fn node_fixture(name: &str) -> String {
	format!("{}/tests/fixtures/{name}", env!("CARGO_MANIFEST_DIR"))
}

fn spawn_pipe(
	argv: Vec<String>,
	handlers: McpPipeHandlers,
) -> futures::future::BoxFuture<'static, Result<McpPipe, McpError>> {
	async move {
		let mut command = std::process::Command::new(&argv[0]);
		command
			.args(&argv[1..])
			.stdin(std::process::Stdio::piped())
			.stdout(std::process::Stdio::piped())
			.stderr(std::process::Stdio::piped());
		let mut child = command.spawn().map_err(|error| McpError::other(error.to_string()))?;
		let pid = child.id();
		let mut stdout = child.stdout.take().expect("stdout");
		let mut stderr = child.stderr.take().expect("stderr");
		let stdin: Arc<Mutex<Option<std::process::ChildStdin>>> = Arc::new(Mutex::new(child.stdin.take()));
		let stdout_handlers = handlers.clone();
		std::thread::spawn(move || {
			use std::io::Read;
			let mut buffer = vec![0u8; 4096];
			while let Ok(read) = stdout.read(&mut buffer) {
				if read == 0 {
					break;
				}
				(stdout_handlers.on_stdout)(&buffer[..read]);
			}
		});
		let stderr_handlers = handlers.clone();
		std::thread::spawn(move || {
			use std::io::Read;
			let mut buffer = vec![0u8; 4096];
			while let Ok(read) = stderr.read(&mut buffer) {
				if read == 0 {
					break;
				}
				(stderr_handlers.on_stderr)(&buffer[..read]);
			}
		});
		let (exit_sender, exit_receiver) = oneshot::channel::<Result<(), McpError>>();
		std::thread::spawn(move || {
			let _ = child.wait();
			let _ = exit_sender.send(Ok(()));
		});
		let write_stdin = Arc::clone(&stdin);
		let close_stdin = Arc::clone(&stdin);
		Ok(McpPipe {
			write: Arc::new(move |bytes: &[u8]| {
				use std::io::Write;
				let mut stdin = write_stdin.lock().expect("stdin");
				match stdin.as_mut() {
					Some(stdin) => stdin
						.write_all(bytes)
						.map_err(|error| McpError::other(error.to_string())),
					None => Err(McpError::connection_closed("MCP connection closed")),
				}
			}),
			close_stdin: Arc::new(move || {
				close_stdin.lock().expect("stdin").take();
			}),
			close: Arc::new(move || {
				let _ = nix::sys::signal::kill(
					nix::unistd::Pid::from_raw(pid as i32),
					nix::sys::signal::Signal::SIGKILL,
				);
			}),
			exited: async move { exit_receiver.await.unwrap_or(Ok(())) }.boxed().shared(),
		})
	}
	.boxed()
}

#[tokio::test]
async fn runs_initialize_tools_list_and_tools_call_over_a_real_program() {
	let transport = Arc::new(PipeTransport::new(PipeTransportOptions::new(Arc::new(|handlers| {
		spawn_pipe(vec!["node".into(), node_fixture("stdio-server.mjs")], handlers)
	}))));
	let client = McpClient::new(McpClientOptions::new("pipe-test", "1.0.0"));
	let result = client.connect(transport.clone()).await.expect("connect");
	assert_eq!(result.server_info.name, "stdio-fixture");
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
	for _ in 0..200 {
		if transport.stderr().contains("stdio fixture ready") {
			break;
		}
		tokio::time::sleep(Duration::from_millis(10)).await;
	}
	assert!(transport.stderr().contains("stdio fixture ready"));
	client.close().await.expect("close");
	assert_eq!(client.connection_state(), rusty_mcp::ClientState::Closed);
}
