// Archived reference crate kept as a workspace member; it is not wired into the Rusty product.
#![allow(warnings, clippy::all)]
//! Ported behavior of `packages/codemode/test/sandbox.test.ts` and `deterministic.test.ts` for the embedded VM.

use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

use async_trait::async_trait;
use rusty_codemode::runtime::execution::{CodemodeErrorKind, CodemodeToolContext};
use rusty_codemode::{
	CodemodeExecuteOptions, CodemodeOutputItem, CodemodeResult, CodemodeSandboxBaseOptions, CodemodeTool,
	CodemodeToolError, InlineCodemodeSandbox,
};
use serde_json::{Value as JsonValue, json};
use tokio_util::sync::CancellationToken;

struct Tool {
	name: &'static str,
	spread: bool,
	calls: Arc<AtomicUsize>,
	fail: bool,
}

#[async_trait]
impl CodemodeTool for Tool {
	fn name(&self) -> &str {
		self.name
	}
	fn description(&self) -> Option<&str> {
		Some("A test tool")
	}
	fn spread(&self) -> bool {
		self.spread
	}
	fn input_schema(&self) -> Option<&JsonValue> {
		static SCHEMA: std::sync::OnceLock<JsonValue> = std::sync::OnceLock::new();
		Some(SCHEMA.get_or_init(|| json!({ "type": "object", "properties": { "message": { "type": "string" } } })))
	}
	async fn execute(&self, args: JsonValue, _context: CodemodeToolContext) -> Result<JsonValue, CodemodeToolError> {
		self.calls.fetch_add(1, Ordering::SeqCst);
		if self.fail {
			return Err(CodemodeToolError::new("tool failed"));
		}
		Ok(args)
	}
}

fn sandbox(tools: Vec<Arc<dyn CodemodeTool>>, globals: Vec<Arc<dyn CodemodeTool>>) -> InlineCodemodeSandbox {
	InlineCodemodeSandbox::new(CodemodeSandboxBaseOptions {
		tools,
		globals,
		timeout_ms: None,
		memory_limit_bytes: None,
	})
}

fn echo(calls: Arc<AtomicUsize>) -> Arc<dyn CodemodeTool> {
	Arc::new(Tool {
		name: "echo",
		spread: false,
		calls,
		fail: false,
	})
}

#[tokio::test]
async fn returns_a_value_and_collects_output() {
	let result = sandbox(Vec::new(), Vec::new())
		.execute(
			r#"text("hello"); console.log("logged", 2); return 40 + 2;"#,
			&CodemodeExecuteOptions::default(),
		)
		.await;
	match result {
		CodemodeResult::Ok {
			value, output, calls, ..
		} => {
			assert_eq!(value, json!(42));
			assert_eq!(
				output,
				vec![
					CodemodeOutputItem::Text {
						text: "hello".into(),
						console: None
					},
					CodemodeOutputItem::Text {
						text: "logged 2".into(),
						console: Some(true)
					},
				]
			);
			assert!(calls.is_empty());
		}
		other => panic!("expected ok, got {other:?}"),
	}
}

#[tokio::test]
async fn runs_a_tool_call_and_returns_its_value() {
	let calls = Arc::new(AtomicUsize::new(0));
	let result = sandbox(vec![echo(calls.clone())], Vec::new())
		.execute(
			r#"const r = await tools.echo({ message: "hi" }); return r.message;"#,
			&CodemodeExecuteOptions::default(),
		)
		.await;
	match result {
		CodemodeResult::Ok {
			value, calls: recorded, ..
		} => {
			assert_eq!(value, json!("hi"));
			assert_eq!(recorded.len(), 1);
			assert_eq!(recorded[0].name, "echo");
		}
		other => panic!("expected ok, got {other:?}"),
	}
	assert_eq!(calls.load(Ordering::SeqCst), 1);
}

#[tokio::test]
async fn tool_failures_surface_as_script_errors() {
	let calls = Arc::new(AtomicUsize::new(0));
	let tool: Arc<dyn CodemodeTool> = Arc::new(Tool {
		name: "echo",
		spread: false,
		calls,
		fail: true,
	});
	let result = sandbox(vec![tool], Vec::new())
		.execute(
			r#"await tools.echo({ message: "hi" }); return "unreachable";"#,
			&CodemodeExecuteOptions::default(),
		)
		.await;
	match result {
		CodemodeResult::Err { error, calls, .. } => {
			assert_eq!(error.kind, CodemodeErrorKind::Script);
			assert_eq!(error.message, "tool failed");
			assert_eq!(calls[0].status, rusty_codemode::CodemodeCallStatus::Error);
		}
		other => panic!("expected error, got {other:?}"),
	}
}

#[tokio::test]
async fn store_and_load_round_trip() {
	let result = sandbox(Vec::new(), Vec::new())
		.execute(
			r#"store("count", load("count") + 1); return load("count");"#,
			&CodemodeExecuteOptions {
				store: [("count".to_owned(), json!(1))].into_iter().collect(),
				..CodemodeExecuteOptions::default()
			},
		)
		.await;
	match result {
		CodemodeResult::Ok {
			value, store_writes, ..
		} => {
			assert_eq!(value, json!(2));
			assert_eq!(store_writes.set.get("count"), Some(&json!(2)));
		}
		other => panic!("expected ok, got {other:?}"),
	}
}

#[tokio::test]
async fn exit_finishes_with_undefined() {
	let result = sandbox(Vec::new(), Vec::new())
		.execute(r#"exit(); return "unreachable";"#, &CodemodeExecuteOptions::default())
		.await;
	match result {
		CodemodeResult::Ok { value, .. } => assert_eq!(value, JsonValue::Null),
		other => panic!("expected ok, got {other:?}"),
	}
}

#[tokio::test]
async fn globals_are_callable_and_spread() {
	let calls = Arc::new(AtomicUsize::new(0));
	let global: Arc<dyn CodemodeTool> = Arc::new(Tool {
		name: "greet",
		spread: true,
		calls: calls.clone(),
		fail: false,
	});
	let result = sandbox(Vec::new(), vec![global])
		.execute(r#"return await greet("bob");"#, &CodemodeExecuteOptions::default())
		.await;
	match result {
		CodemodeResult::Ok { value, .. } => assert_eq!(value, json!(["bob"])),
		other => panic!("expected ok, got {other:?}"),
	}
	assert_eq!(calls.load(Ordering::SeqCst), 1);
}

#[tokio::test]
async fn a_cancelled_signal_reports_aborted() {
	let token = CancellationToken::new();
	token.cancel();
	let result = sandbox(Vec::new(), Vec::new())
		.execute(
			"return 1;",
			&CodemodeExecuteOptions {
				signal: Some(token),
				..CodemodeExecuteOptions::default()
			},
		)
		.await;
	match result {
		CodemodeResult::Err { error, .. } => assert_eq!(error.kind, CodemodeErrorKind::Aborted),
		other => panic!("expected abort, got {other:?}"),
	}
}

#[tokio::test]
async fn a_runaway_script_times_out() {
	let result = sandbox(Vec::new(), Vec::new())
		.execute(
			"while (true) {}",
			&CodemodeExecuteOptions {
				timeout_ms: Some(100),
				..CodemodeExecuteOptions::default()
			},
		)
		.await;
	match result {
		CodemodeResult::Err { error, .. } => {
			assert_eq!(error.kind, CodemodeErrorKind::Timeout, "{error:?}");
		}
		other => panic!("expected timeout, got {other:?}"),
	}
}

#[tokio::test]
async fn a_syntax_error_is_a_script_error() {
	let result = sandbox(Vec::new(), Vec::new())
		.execute("return (;", &CodemodeExecuteOptions::default())
		.await;
	match result {
		CodemodeResult::Err { error, .. } => assert_eq!(error.kind, CodemodeErrorKind::Script),
		other => panic!("expected script error, got {other:?}"),
	}
}

#[tokio::test]
async fn deterministic_runs_deliver_calls_in_order_with_a_virtual_clock() {
	let (calls_tx, calls_rx) = std::sync::mpsc::channel();
	let idles = Arc::new(std::sync::Mutex::new(Vec::<(u64, u64)>::new()));
	let idles_for_hook = idles.clone();
	let started = Arc::new(std::sync::Mutex::new(None::<String>));
	let started_for_hook = started.clone();
	let run = sandbox(Vec::new(), Vec::new())
		.start(
			r#"const first = await tools.echo({ n: 1 }); const now = Date.now(); return { first, now };"#,
			rusty_codemode::CodemodeRunOptions {
				started_at: 1_000,
				seed: 7,
				tools: vec![rusty_codemode::CodemodeDeclaredTool {
					name: "echo".into(),
					js_name: None,
					description: None,
				}],
				globals: Vec::new(),
				pending_namespaces: Vec::new(),
				store: Default::default(),
				signal: None,
				timeout_ms: Some(5_000),
				on_started: Some(Arc::new(move |fingerprint| {
					*started_for_hook.lock().expect("started") = Some(fingerprint);
				})),
				on_call: Arc::new(move |call| {
					calls_tx.send(call).expect("call");
				}),
				on_idle: Some(Arc::new(move |seq, issued| {
					idles_for_hook.lock().expect("idles").push((seq, issued));
				})),
			},
		)
		.expect("start");

	let call = calls_rx
		.recv_timeout(std::time::Duration::from_secs(5))
		.expect("a call");
	assert_eq!(call.id, 1);
	assert_eq!(call.name, "echo");
	assert_eq!(call.args, json!({ "n": 1 }));
	assert!(
		started
			.lock()
			.expect("started")
			.as_deref()
			.is_some_and(|text| text.contains("deterministic"))
	);
	assert!(calls_rx.try_recv().is_err());

	run.deliver(
		1,
		2_000.0,
		call.id,
		rusty_codemode::CodemodeOutcome::Ok { value: json!("ok") },
	)
	.expect("deliver");
	assert!(
		run.deliver(1, 2_000.0, 99, rusty_codemode::CodemodeOutcome::Ok { value: json!(0) })
			.is_err()
	);
	let result = run.result().await;
	match result {
		CodemodeResult::Ok { value, .. } => {
			assert_eq!(value["first"], json!("ok"));
			assert_eq!(value["now"], json!(2000));
		}
		other => panic!("expected ok, got {other:?}"),
	}
	assert_eq!(idles.lock().expect("idles").first().copied(), Some((1, 1)));
}

#[tokio::test]
async fn deterministic_runs_report_call_errors_to_the_script() {
	let (calls_tx, calls_rx) = std::sync::mpsc::channel();
	let run = sandbox(Vec::new(), Vec::new())
		.start(
			r#"try { await tools.echo({}); return "no"; } catch (error) { return error.message; }"#,
			rusty_codemode::CodemodeRunOptions {
				started_at: 0,
				seed: 1,
				tools: vec![rusty_codemode::CodemodeDeclaredTool {
					name: "echo".into(),
					js_name: None,
					description: None,
				}],
				globals: Vec::new(),
				pending_namespaces: Vec::new(),
				store: Default::default(),
				signal: None,
				timeout_ms: Some(5_000),
				on_started: None,
				on_call: Arc::new(move |call| {
					let _ = calls_tx.send(call);
				}),
				on_idle: None,
			},
		)
		.expect("start");
	let call = calls_rx
		.recv_timeout(std::time::Duration::from_secs(5))
		.expect("a call");
	run.deliver(
		1,
		1.0,
		call.id,
		rusty_codemode::CodemodeOutcome::Err {
			message: "delivered failure".into(),
			properties: None,
		},
	)
	.expect("deliver");
	match run.result().await {
		CodemodeResult::Ok { value, .. } => assert_eq!(value, json!("delivered failure")),
		other => panic!("expected ok, got {other:?}"),
	}
}
