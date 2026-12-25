//! Deterministic host-controlled runs (`CodemodeSandboxBase.start()` in the reference).
//!
//! A script runs with a virtual clock that only advances when the host delivers a result, randomness seeded from
//! `seed`, and calls answered out of band through [`CodemodeRun::deliver`]. Results are applied strictly in `seq`
//! order. The run executes on its own thread; a tool/global call blocks the script until its result is delivered.
//!
//! Known approximation: the reference reports `onIdle` from inside the VM's job drain, so it knows the script has
//! processed a result. This port reports `onIdle` right after resolving the call.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use std::future::Future;
use std::task::{Context as TaskContext, Poll};

use rquickjs::{Context, Function, Object, Promise, Runtime, Value as JsValue};
use serde_json::Value as JsonValue;
use tokio_util::sync::CancellationToken;

use crate::runtime::execution::{CodemodeError, CodemodeErrorKind, DEFAULT_TIMEOUT_MS};

const DET_SHIM: &str = r#"
(function (host, toolsJson, globalsJson, storeJson) {
	const parse = JSON.parse;
	const stringify = JSON.stringify;
	const store = new Map(Object.entries(parse(storeJson)).map(([key, value]) => [key, parse(value)]));
	const invoke = (isGlobal, name, value) => {
		const json = value === undefined ? undefined : stringify(value);
		const raw = isGlobal ? host.global(name, json) : host.call(name, json);
		const result = parse(raw);
		if (result.ok) return result.value;
		const error = new Error(result.error);
		if (result.properties) for (const key of Object.keys(result.properties)) error[key] = result.properties[key];
		throw error;
	};
	const wrap = (name, spread, isGlobal) => (...args) => invoke(isGlobal, name, spread ? args : args[0]);
	const tools = Object.create(null);
	const allTools = [];
	for (const declaration of parse(toolsJson)) {
		const fn = wrap(declaration.name, false, false);
		if (!(declaration.jsName in tools)) tools[declaration.jsName] = fn;
		tools[declaration.name] = fn;
		allTools.push({ name: declaration.jsName, description: declaration.description });
	}
	for (const declaration of parse(globalsJson)) {
		globalThis[declaration.name] = wrap(declaration.name, declaration.spread, true);
	}
	const format = (value) => {
		if (typeof value === "string") return value;
		try { const json = stringify(value); return json === undefined ? String(value) : json; } catch { return String(value); }
	};
	const emit = (item) => host.output(stringify(item));
	const text = (value) => emit({ type: "text", text: format(value) });
	const consoleObject = {};
	for (const level of ["log", "info", "warn", "error", "debug"]) {
		consoleObject[level] = (...args) => emit({ type: "text", text: args.map(format).join(" "), console: true });
	}
	const image = (value) => {
		let data;
		let mimeType = "";
		if (typeof value === "string") {
			const comma = value.indexOf(",");
			data = comma < 0 ? value : value.slice(comma + 1);
			if (value.startsWith("data:")) { const semi = value.indexOf(";"); mimeType = value.slice(5, semi < 0 ? comma : semi); }
		} else if (value && typeof value === "object" && typeof value.image_url === "string") {
			const comma = value.image_url.indexOf(",");
			data = comma < 0 ? value.image_url : value.image_url.slice(comma + 1);
		} else if (value && typeof value === "object" && typeof value.data === "string") {
			data = value.data;
			mimeType = typeof value.mimeType === "string" ? value.mimeType : "";
		} else {
			throw new TypeError("image expects a data URL, an object with image_url, or an image block");
		}
		emit({ type: "image", data, mimeType });
	};
	const storeFn = (key, value) => {
		if (value === undefined) {
			store.delete(key);
			host.store(key, undefined);
			return;
		}
		const json = stringify(value);
		if (json === undefined) throw new TypeError("store(" + stringify(key) + ") value is not JSON-serializable");
		store.set(key, parse(json));
		host.store(key, json);
	};
	const load = (key) => store.get(key);
	const exit = () => { host.exit(); throw new Error("__CODEMODE_EXIT__"); };
	globalThis.tools = tools;
	globalThis.ALL_TOOLS = allTools;
	globalThis.text = text;
	globalThis.image = image;
	globalThis.console = consoleObject;
	globalThis.store = storeFn;
	globalThis.load = load;
	globalThis.exit = exit;
})
"#;

use crate::runtime::protocol::{VmGlobal, VmTool};
use crate::types::{
	CodemodeDeclaredGlobal, CodemodeDeclaredTool, CodemodeHostCall, CodemodeOutcome, CodemodeResult,
	CodemodeRunOptions, CodemodeStoreWrites, HostCallTarget,
};

struct Delivery {
	seq: u64,
	now: f64,
	id: u64,
	outcome: CodemodeOutcome,
}

struct Hub {
	next: u64,
	early: BTreeMap<u64, Delivery>,
	pending: HashMap<u64, std::sync::mpsc::Sender<CodemodeOutcome>>,
	outcomes: HashMap<u64, CodemodeOutcome>,
	clock: Arc<Mutex<f64>>,
	issued: Arc<AtomicU64>,
	on_idle: Option<Arc<dyn Fn(u64, u64) + Send + Sync>>,
}

impl Hub {
	fn resolve(&mut self, delivery: Delivery) {
		{
			let mut clock = self.clock.lock().expect("clock");
			*clock = clock.max(delivery.now);
		}
		match self.pending.remove(&delivery.id) {
			Some(sender) => {
				let _ = sender.send(delivery.outcome);
			}
			None => {
				self.outcomes.insert(delivery.id, delivery.outcome);
			}
		}
		if let Some(on_idle) = &self.on_idle {
			on_idle(delivery.seq, self.issued.load(Ordering::SeqCst));
		}
	}

	fn apply(&mut self, delivery: Delivery) {
		self.resolve(delivery);
		self.next += 1;
		while let Some(early) = self.early.remove(&self.next) {
			self.resolve(early);
			self.next += 1;
		}
	}
}

fn wait_for(hub: &Arc<Mutex<Hub>>, id: u64, deadline: Instant) -> CodemodeOutcome {
	let (sender, receiver) = std::sync::mpsc::channel();
	{
		let mut hub = hub.lock().expect("hub");
		if let Some(outcome) = hub.outcomes.remove(&id) {
			return outcome;
		}
		hub.pending.insert(id, sender);
	}
	let remaining = deadline.saturating_duration_since(Instant::now());
	match receiver.recv_timeout(remaining) {
		Ok(outcome) => outcome,
		Err(_) => CodemodeOutcome::Err {
			message: "The host did not answer the call in time".into(),
			properties: None,
		},
	}
}

/// A running host-controlled execution.
pub struct CodemodeRun {
	result: Option<tokio::sync::oneshot::Receiver<CodemodeResult>>,
	hub: Arc<Mutex<Hub>>,
	finished: Arc<AtomicBool>,
	seen: Arc<Mutex<HashSet<u64>>>,
}

impl CodemodeRun {
	/// Whether the run has its outcome; calls can no longer be answered.
	pub fn finished(&self) -> bool {
		self.finished.load(Ordering::SeqCst)
	}

	/// Answer call `id` as result number `seq`, processed when the VM's clock reads `now`.
	pub fn deliver(&self, seq: u64, now: f64, id: u64, outcome: CodemodeOutcome) -> Result<(), String> {
		if self.finished() {
			return Err("The run has finished".into());
		}
		if !now.is_finite() {
			return Err("deliver() now must be finite".into());
		}
		if seq == 0 {
			return Err("deliver() seq starts at 1".into());
		}
		{
			let mut seen = self.seen.lock().expect("seen");
			if !seen.insert(seq) {
				return Err(format!("Result sequence number {seq} was used before"));
			}
		}
		eprintln!("DET deliver {seq} {id}");
		let mut hub = self.hub.lock().expect("hub");
		if seq == hub.next {
			hub.apply(Delivery { seq, now, id, outcome });
		} else {
			hub.early.insert(seq, Delivery { seq, now, id, outcome });
		}
		Ok(())
	}

	/// The run's result.
	pub async fn result(mut self) -> CodemodeResult {
		match self.result.take() {
			Some(receiver) => receiver.await.unwrap_or_else(|_| {
				CodemodeResult::failure(
					CodemodeError::sandbox("The deterministic run ended without a result"),
					Vec::new(),
					Vec::new(),
				)
			}),
			None => CodemodeResult::failure(
				CodemodeError::sandbox("The deterministic run has no result"),
				Vec::new(),
				Vec::new(),
			),
		}
	}
}

/// Start a deterministic run.
pub fn start_deterministic(
	code: String,
	options: CodemodeRunOptions,
	interrupt_budget: u64,
	memory_limit: Option<usize>,
) -> CodemodeRun {
	let finished = Arc::new(AtomicBool::new(false));
	let seen = Arc::new(Mutex::new(HashSet::new()));
	let (result_tx, result_rx) = tokio::sync::oneshot::channel();
	let clock = Arc::new(Mutex::new(options.started_at as f64));
	let issued = Arc::new(AtomicU64::new(0));
	let hub = Arc::new(Mutex::new(Hub {
		next: 1,
		early: BTreeMap::new(),
		pending: HashMap::new(),
		outcomes: HashMap::new(),
		clock: clock.clone(),
		issued: issued.clone(),
		on_idle: options.on_idle.clone(),
	}));
	let hub_task = hub.clone();
	let finished_task = finished.clone();
	let timeout_ms = options.timeout_ms.unwrap_or(DEFAULT_TIMEOUT_MS);
	let token = options.signal.clone().unwrap_or_default();
	let on_started = options.on_started.clone();
	let on_call = options.on_call.clone();
	let started_at = options.started_at;
	let seed = options.seed;
	let tools = options.tools.clone();
	let globals = options.globals.clone();
	let pending_namespaces = options.pending_namespaces.clone();
	let store = options
		.store
		.iter()
		.filter_map(|(key, value)| serde_json::to_string(value).ok().map(|json| (key.clone(), json)))
		.collect::<BTreeMap<_, _>>();

	std::thread::spawn(move || {
		let result = run(
			&code,
			tools,
			globals,
			pending_namespaces,
			store,
			started_at,
			seed,
			timeout_ms,
			interrupt_budget,
			memory_limit,
			token,
			clock,
			issued,
			hub_task,
			on_started,
			on_call,
		);
		eprintln!("DET thread done: {result:?}");
		finished_task.store(true, Ordering::SeqCst);
		let _ = result_tx.send(result);
	});

	CodemodeRun {
		result: Some(result_rx),
		hub,
		finished,
		seen,
	}
}

#[allow(clippy::too_many_arguments)]
fn run(
	code: &str,
	tools: Vec<CodemodeDeclaredTool>,
	globals: Vec<CodemodeDeclaredGlobal>,
	pending_namespaces: Vec<String>,
	store: BTreeMap<String, String>,
	started_at: i64,
	seed: u32,
	timeout_ms: u64,
	interrupt_budget: u64,
	memory_limit: Option<usize>,
	token: CancellationToken,
	clock: Arc<Mutex<f64>>,
	issued: Arc<AtomicU64>,
	hub: Arc<Mutex<Hub>>,
	on_started: Option<Arc<dyn Fn(String) + Send + Sync>>,
	on_call: Arc<dyn Fn(CodemodeHostCall) + Send + Sync>,
) -> CodemodeResult {
	let runtime = match Runtime::new() {
		Ok(runtime) => runtime,
		Err(error) => {
			return CodemodeResult::failure(
				CodemodeError::sandbox(format!("Failed to create QuickJS: {error}")),
				Vec::new(),
				Vec::new(),
			);
		}
	};
	if let Some(limit) = memory_limit {
		runtime.set_memory_limit(limit);
	}
	runtime.set_max_stack_size(256 * 1024);
	let deadline = Instant::now() + Duration::from_millis(timeout_ms);
	let stop = Arc::new(AtomicBool::new(false));
	let polls = Arc::new(AtomicU64::new(0));
	{
		let stop = stop.clone();
		let polls = polls.clone();
		let token = token.clone();
		runtime.set_interrupt_handler(Some(Box::new(move || {
			if stop.load(Ordering::SeqCst)
				|| token.is_cancelled()
				|| Instant::now() > deadline
				|| polls.fetch_add(1, Ordering::SeqCst) > interrupt_budget
			{
				stop.store(true, Ordering::SeqCst);
				return true;
			}
			false
		})));
	}
	if let Some(on_started) = &on_started {
		on_started(format!(
			"rusty-codemode rquickjs, prelude rusty-shim, deterministic 1, stack inline, heap {}, budget {}",
			memory_limit.map_or("none".to_owned(), |limit| limit.to_string()),
			interrupt_budget
		));
	}

	let tool_declarations: Vec<VmTool> = tools
		.iter()
		.map(|tool| VmTool {
			name: tool.name.clone(),
			js_name: tool
				.js_name
				.clone()
				.unwrap_or_else(|| crate::names::to_codemode_identifier(&tool.name)),
			description: tool.description.clone().unwrap_or_default(),
		})
		.collect();
	let global_declarations: Vec<VmGlobal> = globals
		.iter()
		.map(|global| VmGlobal {
			name: global.name.clone(),
			spread: global.spread.unwrap_or(false),
		})
		.collect();
	let tools_json = serde_json::to_string(&tool_declarations).unwrap_or_else(|_| "[]".into());
	let globals_json = serde_json::to_string(&global_declarations).unwrap_or_else(|_| "[]".into());
	let store_json = serde_json::to_string(&store).unwrap_or_else(|_| "{}".into());
	let known_tools: HashSet<String> = tools.iter().map(|tool| tool.name.clone()).collect();
	let known_globals: HashSet<String> = globals.iter().map(|global| global.name.clone()).collect();
	let output = Arc::new(Mutex::new(Vec::new()));
	let writes = Arc::new(Mutex::new(CodemodeStoreWrites::default()));
	let exit = Arc::new(AtomicBool::new(false));
	let runtime_ref = runtime.clone();
	let call_clock = clock.clone();
	let call_issued = issued.clone();
	let call_hub = hub.clone();
	let call_on_call = on_call.clone();
	let call_pending = pending_namespaces.clone();
	let call_deadline = deadline;

	let wait_stop = stop.clone();
	let context = match Context::full(&runtime) {
		Ok(context) => context,
		Err(error) => {
			return CodemodeResult::failure(
				CodemodeError::sandbox(format!("Failed to create QuickJS context: {error}")),
				Vec::new(),
				Vec::new(),
			);
		}
	};
	let run_result: Result<JsonValue, CodemodeError> = context.with(|ctx| {
		let host = Object::new(ctx.clone())?;
		host.set(
			"call",
			Function::new(ctx.clone(), {
				let known_tools = known_tools.clone();
				let pending = call_pending.clone();
				let issued = call_issued.clone();
				let on_call = call_on_call.clone();
				let hub = call_hub.clone();
				move |name: String, args_json: Option<String>| -> String {
					if !known_tools.contains(&name) && crate::names::pending_namespace_of(&name, &pending).is_none() {
						return error_payload(&format!("Tool {name} not found"), None);
					}
					let id = issued.fetch_add(1, Ordering::SeqCst) + 1;
					let args = args_json
						.and_then(|json| serde_json::from_str::<JsonValue>(&json).ok())
						.unwrap_or(JsonValue::Null);
					on_call(CodemodeHostCall {
						id,
						target: HostCallTarget::Tool,
						name,
						args,
					});
					let outcome = wait_for(&hub, id, call_deadline);
					eprintln!("GOT OUTCOME {id}");
					outcome_payload(outcome)
				}
			}),
		)?;
		host.set(
			"global",
			Function::new(ctx.clone(), {
				let known_globals = known_globals.clone();
				let issued = issued.clone();
				let on_call = on_call.clone();
				let hub = hub.clone();
				move |name: String, args_json: Option<String>| -> String {
					if !known_globals.contains(&name) {
						return error_payload(&format!("Global {name} not found"), None);
					}
					let id = issued.fetch_add(1, Ordering::SeqCst) + 1;
					let args = args_json
						.and_then(|json| serde_json::from_str::<JsonValue>(&json).ok())
						.unwrap_or(JsonValue::Null);
					on_call(CodemodeHostCall {
						id,
						target: HostCallTarget::Global,
						name,
						args,
					});
					let outcome = wait_for(&hub, id, deadline);
					outcome_payload(outcome)
				}
			}),
		)?;
		host.set(
			"output",
			Function::new(ctx.clone(), {
				let output = output.clone();
				move |item: String| {
					if let Ok(value) = serde_json::from_str::<JsonValue>(&item)
						&& let Ok(parsed) = serde_json::from_value::<crate::types::CodemodeOutputItem>(value)
					{
						output.lock().expect("output").push(parsed);
					}
				}
			}),
		)?;
		host.set(
			"store",
			Function::new(ctx.clone(), {
				let writes = writes.clone();
				move |key: String, json: Option<String>| match json {
					None => writes.lock().expect("writes").delete.push(key),
					Some(json) => {
						if let Ok(value) = serde_json::from_str::<JsonValue>(&json) {
							writes.lock().expect("writes").set.insert(key, value);
						}
					}
				}
			}),
		)?;
		host.set(
			"exit",
			Function::new(ctx.clone(), {
				let exit = exit.clone();
				move || exit.store(true, Ordering::SeqCst)
			}),
		)?;

		let shim: Function = ctx.eval(DET_SHIM)?;
		shim.call::<_, ()>((host, tools_json, globals_json, store_json))?;
		let now_fn = Function::new(ctx.clone(), move || *call_clock.lock().expect("clock"));
		ctx.globals().set("__codemode_now", now_fn)?;
		let clock_setup = format!(
			r#"(function () {{
				const now = () => __codemode_now();
				try {{
					const RealDate = Date;
					globalThis.Date = new Proxy(RealDate, {{
						get(target, property) {{
							if (property === "now") return () => now();
							return Reflect.get(target, property);
						}},
						construct(target, args) {{ return new target(...args); }},
					}});
				}} catch (error) {{}}
				try {{
					let state = {seed} >>> 0;
					const random = () => {{
						state = (state + 0x6D2B79F5) >>> 0;
						let value = Math.imul(state ^ (state >>> 15), 1 | state);
						value = (value + Math.imul(value ^ (value >>> 7), 61 | value)) ^ value;
						return ((value ^ (value >>> 14)) >>> 0) / 4294967296;
					}};
					const RealMath = Math;
					globalThis.Math = new Proxy(RealMath, {{
						get(target, property) {{
							if (property === "random") return random;
							return Reflect.get(target, property);
						}},
					}});
				}} catch (error) {{}}
				try {{
					if (typeof performance === "object") performance.now = () => now() - {started_at};
				}} catch (error) {{}}
			}})();"#
		);
		if let Err(error) = ctx.eval::<(), _>(clock_setup.as_bytes()) {
			return Err(crate::runtime::inline::js_error(&ctx, error));
		}
		let wrapped = format!("(async () => {{\n{code}\n}})");
		let script: Function = match ctx.eval(wrapped.as_bytes()) {
			Ok(script) => script,
			Err(error) => return Err(crate::runtime::inline::js_error(&ctx, error)),
		};
		let promise: Promise = match script.call(()) {
			Ok(promise) => promise,
			Err(error) => return Err(crate::runtime::inline::js_error(&ctx, error)),
		};
		eprintln!("BEFORE BLOCK_ON");
		let mut future = Box::pin(promise.into_future::<JsValue>());
		let waker = futures::task::noop_waker();
		let mut task_context = TaskContext::from_waker(&waker);
		let value = loop {
			while ctx.execute_pending_job() {}
			match future.as_mut().poll(&mut task_context) {
				Poll::Ready(Ok(value)) => break value,
				Poll::Ready(Err(error)) => return Err(crate::runtime::inline::js_error(&ctx, error)),
				Poll::Pending => {
					if wait_stop.load(Ordering::SeqCst) || Instant::now() > deadline {
						return Err(CodemodeError::sandbox(format!(
							"Execution exceeded its deadline of {timeout_ms} ms"
						)));
					}
					std::thread::sleep(Duration::from_millis(1));
				}
			}
		};
		let _ = &runtime_ref;
		if exit.load(Ordering::SeqCst) {
			return Ok(JsonValue::Null);
		}
		let stringify: Function = ctx.eval("(v) => JSON.stringify(v)")?;
		let json: Option<String> = stringify.call((value,))?;
		Ok(match json {
			Some(json) => serde_json::from_str(&json).unwrap_or(JsonValue::Null),
			None => JsonValue::Null,
		})
	});
	runtime.set_interrupt_handler(None);

	eprintln!("AFTER SCRIPT {run_result:?}");
	let output_items = output.lock().expect("output").clone();
	let store_writes = writes.lock().expect("writes").clone();
	if token.is_cancelled() || stop.load(Ordering::SeqCst) && run_result.is_err() {
		let aborted = token.is_cancelled();
		return CodemodeResult::Err {
			ok: false,
			error: CodemodeError {
				kind: if aborted {
					CodemodeErrorKind::Aborted
				} else {
					CodemodeErrorKind::Timeout
				},
				name: None,
				message: if aborted {
					"Execution aborted".into()
				} else {
					format!("Execution exceeded its deadline of {timeout_ms} ms")
				},
				stack: None,
			},
			output: output_items,
			calls: Vec::new(),
			during: None,
		};
	}
	match run_result {
		Ok(value) => CodemodeResult::Ok {
			ok: true,
			value,
			output: output_items,
			calls: Vec::new(),
			store_writes,
			during: Some(crate::types::CodemodeDuring {
				seq: hub.lock().expect("hub").next.saturating_sub(1),
				issued: issued.load(Ordering::SeqCst),
			}),
		},
		Err(error) => CodemodeResult::failure(error, output_items, Vec::new()),
	}
}

fn error_payload(message: &str, properties: Option<&serde_json::Map<String, JsonValue>>) -> String {
	format!(
		"{{\"ok\":false,\"error\":{},\"properties\":{}}}",
		serde_json::to_string(message).unwrap_or_else(|_| "\"error\"".into()),
		properties
			.and_then(|properties| serde_json::to_string(properties).ok())
			.unwrap_or_else(|| "null".into())
	)
}

fn outcome_payload(outcome: CodemodeOutcome) -> String {
	match outcome {
		CodemodeOutcome::Ok { value } => format!(
			"{{\"ok\":true,\"value\":{}}}",
			serde_json::to_string(&value).unwrap_or_else(|_| "null".into())
		),
		CodemodeOutcome::Err { message, properties } => error_payload(&message, properties.as_ref()),
	}
}
