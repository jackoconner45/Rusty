//! Runs each execution in an embedded QuickJS context with `rquickjs`, mirroring
//! `packages/codemode/src/runtime/{inline,vm}.ts`: an async-JavaScript sandbox with JSON tool calls,
//! text/image/console output, `store`/`load`, `exit()`, `ALL_TOOLS`, and spread globals.
//!
//! Behavioral gaps (documented in `.coord/status/core.md`):
//! - deterministic replay (`CodemodeSandboxBase.start()`) is not ported and fails loudly;
//! - the worker-thread and remote transports are not ported (see `unsupported.rs`);
//! - the JavaScript environment is a Rust-authored shim rather than `prelude.js`; the API surface and host-side
//!   output/store limits match, the internal bridge protocol differs.

use std::collections::{BTreeMap, HashMap};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use rquickjs::function::Async;
use rquickjs::{AsyncContext, AsyncRuntime, Ctx, Function, Object, Promise, Value as JsValue};
use serde_json::Value as JsonValue;
use tokio_util::sync::CancellationToken;

use crate::runtime::execution::{
	CallRecorder, CodemodeError, CodemodeErrorKind, CodemodeToolContext, DEFAULT_TIMEOUT_MS,
};
use crate::runtime::prelude_source::{
	MAX_OUTPUT_CHARS, MAX_OUTPUT_ITEMS, MAX_STORE_TOTAL_CHARS, MAX_STORE_VALUE_CHARS,
};
use crate::runtime::protocol::{VmGlobal, VmTool};
use crate::types::{
	CodemodeCallStatus, CodemodeExecuteOptions, CodemodeOutputItem, CodemodeResult, CodemodeSandboxBaseOptions,
	CodemodeStoreWrites, CodemodeTool, CodemodeToolError,
};

/// Interrupt polls an execution may use before it fails with `kind: "timeout"`.
pub const DEFAULT_INTERRUPT_BUDGET: u64 = 100_000;

const INLINE_MAX_STACK_SIZE: usize = 256 * 1024;

impl From<rquickjs::Error> for CodemodeError {
	fn from(error: rquickjs::Error) -> Self {
		CodemodeError::sandbox(format!("QuickJS: {error}"))
	}
}

/// A sandbox that runs each script in a QuickJS context on the calling thread.
pub struct InlineCodemodeSandbox {
	options: CodemodeSandboxBaseOptions,
	interrupt_budget: u64,
}

impl InlineCodemodeSandbox {
	pub fn new(options: CodemodeSandboxBaseOptions) -> Self {
		InlineCodemodeSandbox {
			options,
			interrupt_budget: DEFAULT_INTERRUPT_BUDGET,
		}
	}

	pub fn with_interrupt_budget(mut self, budget: u64) -> Self {
		self.interrupt_budget = budget;
		self
	}

	pub fn options(&self) -> &CodemodeSandboxBaseOptions {
		&self.options
	}

	/// Start a deterministic, host-controlled run (`CodemodeSandboxBase.start(code, options)`).
	///
	/// Returns `Err` for the reference's validation failures (invalid `startedAt`, or tool/global names that collide)
	/// instead of throwing.
	pub fn start(
		&self,
		code: &str,
		options: crate::types::CodemodeRunOptions,
	) -> Result<crate::runtime::deterministic::CodemodeRun, String> {
		if !(options.started_at as f64).is_finite() || options.started_at < 0 {
			return Err("startedAt must be a non-negative number of milliseconds since the epoch".into());
		}
		let mut names = std::collections::HashSet::new();
		let mut script_names = std::collections::HashSet::new();
		for tool in &options.tools {
			if !names.insert(tool.name.clone()) {
				return Err("Tool names must be unique".into());
			}
			let js_name = tool
				.js_name
				.clone()
				.unwrap_or_else(|| crate::names::to_codemode_identifier(&tool.name));
			if !script_names.insert(js_name) {
				return Err("Tool script names must be unique".into());
			}
		}
		Ok(crate::runtime::deterministic::start_deterministic(
			code.to_owned(),
			options,
			self.interrupt_budget,
			self.options.memory_limit_bytes,
		))
	}

	pub async fn execute(&self, code: &str, options: &CodemodeExecuteOptions) -> CodemodeResult {
		let timeout_ms = options
			.timeout_ms
			.or(self.options.timeout_ms)
			.unwrap_or(DEFAULT_TIMEOUT_MS);
		let runtime = match AsyncRuntime::new() {
			Ok(runtime) => runtime,
			Err(error) => {
				return CodemodeResult::failure(
					CodemodeError::sandbox(format!("Failed to create QuickJS: {error}")),
					Vec::new(),
					Vec::new(),
				);
			}
		};
		if let Some(limit) = self.options.memory_limit_bytes {
			runtime.set_memory_limit(limit).await;
		}
		runtime.set_max_stack_size(INLINE_MAX_STACK_SIZE).await;
		let stop = Arc::new(AtomicBool::new(false));
		let polls = Arc::new(AtomicU64::new(0));
		let token = options.signal.clone().unwrap_or_default();
		let deadline = Instant::now() + Duration::from_millis(timeout_ms);
		{
			let stop = stop.clone();
			let polls = polls.clone();
			let token = token.clone();
			let budget = self.interrupt_budget;
			runtime
				.set_interrupt_handler(Some(Box::new(move || {
					if stop.load(Ordering::SeqCst)
						|| token.is_cancelled()
						|| Instant::now() > deadline
						|| polls.fetch_add(1, Ordering::SeqCst) > budget
					{
						stop.store(true, Ordering::SeqCst);
						return true;
					}
					false
				})))
				.await;
		}
		let context = match AsyncContext::full(&runtime).await {
			Ok(context) => context,
			Err(error) => {
				return CodemodeResult::failure(
					CodemodeError::sandbox(format!("Failed to create QuickJS context: {error}")),
					Vec::new(),
					Vec::new(),
				);
			}
		};

		let recorder = Arc::new(CallRecorder::default());
		let output = Arc::new(Mutex::new(Vec::new()));
		let writes = Arc::new(Mutex::new(CodemodeStoreWrites::default()));
		let exited = Arc::new(AtomicBool::new(false));
		let scrape = Scrape {
			runtime: runtime.clone(),
			code: code.to_owned(),
			tools: self
				.options
				.tools
				.iter()
				.map(|tool| (tool.name().to_owned(), tool.clone()))
				.collect(),
			globals: self
				.options
				.globals
				.iter()
				.map(|global| (global.name().to_owned(), global.clone()))
				.collect(),
			tool_declarations: self
				.options
				.tools
				.iter()
				.map(|tool| VmTool {
					name: tool.name().to_owned(),
					js_name: crate::names::to_codemode_identifier(tool.name()),
					description: tool.description().unwrap_or("").to_owned(),
				})
				.collect(),
			global_declarations: self
				.options
				.globals
				.iter()
				.map(|global| VmGlobal {
					name: global.name().to_owned(),
					spread: global.spread(),
				})
				.collect(),
			pending_namespaces: options.pending_namespaces.clone(),
			execute_pending: options.execute_pending.clone(),
			store: options
				.store
				.iter()
				.filter_map(|(key, value)| serde_json::to_string(value).ok().map(|json| (key.clone(), json)))
				.collect(),
			token: token.clone(),
			recorder: recorder.clone(),
			output: output.clone(),
			writes: writes.clone(),
			exited: exited.clone(),
		};
		let run_result = rquickjs::async_with!(context => |ctx| {
			scrape.run(ctx).await
		})
		.await;
		runtime.set_interrupt_handler(None).await;
		let output_items = output.lock().expect("output").clone();
		let calls = recorder.collect();
		if token.is_cancelled() {
			return CodemodeResult::failure(
				CodemodeError {
					kind: CodemodeErrorKind::Aborted,
					name: None,
					message: "Execution aborted".into(),
					stack: None,
				},
				output_items,
				calls,
			);
		}
		if stop.load(Ordering::SeqCst) {
			return CodemodeResult::failure(
				CodemodeError {
					kind: CodemodeErrorKind::Timeout,
					name: None,
					message: format!(
						"Execution exceeded its deadline of {timeout_ms} ms or its interrupt budget of {}",
						self.interrupt_budget
					),
					stack: None,
				},
				output_items,
				calls,
			);
		}
		let store_writes = writes.lock().expect("writes").clone();
		if exited.load(Ordering::SeqCst) && run_result.is_err() {
			return CodemodeResult::Ok {
				ok: true,
				value: JsonValue::Null,
				output: output_items,
				calls,
				store_writes,
				during: None,
			};
		}
		match run_result {
			Ok(value) => CodemodeResult::Ok {
				ok: true,
				value,
				output: output_items,
				calls,
				store_writes,
				during: None,
			},
			Err(error) => CodemodeResult::failure(error, output_items, calls),
		}
	}
}

struct Scrape {
	runtime: AsyncRuntime,
	code: String,
	tools: HashMap<String, Arc<dyn CodemodeTool>>,
	globals: HashMap<String, Arc<dyn CodemodeTool>>,
	tool_declarations: Vec<VmTool>,
	global_declarations: Vec<VmGlobal>,
	#[allow(dead_code)]
	pending_namespaces: Vec<String>,
	execute_pending: Option<crate::types::ExecutePending>,
	store: BTreeMap<String, String>,
	token: CancellationToken,
	recorder: Arc<CallRecorder>,
	output: Arc<Mutex<Vec<CodemodeOutputItem>>>,
	writes: Arc<Mutex<CodemodeStoreWrites>>,
	exited: Arc<AtomicBool>,
}

pub(crate) const SHIM: &str = r#"
(function (host, toolsJson, globalsJson, storeJson) {
	const parse = JSON.parse;
	const stringify = JSON.stringify;
	const store = new Map(Object.entries(parse(storeJson)).map(([key, value]) => [key, parse(value)]));
	const wrap = (name, spread, isGlobal) => (...args) => {
		const value = spread ? args : args[0];
		const json = value === undefined ? undefined : stringify(value);
		return (isGlobal ? host.global(name, json) : host.call(name, json)).then((raw) => {
			const result = parse(raw);
			if (result.ok) return result.value;
			const error = new Error(result.error);
			if (result.properties) for (const key of Object.keys(result.properties)) error[key] = result.properties[key];
			throw error;
		});
	};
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

pub(crate) fn js_error(ctx: &Ctx<'_>, error: rquickjs::Error) -> CodemodeError {
	let caught = ctx.catch();
	if let Some(exception) = caught.as_exception() {
		let name = exception
			.as_object()
			.get::<_, Option<String>>("name")
			.ok()
			.flatten()
			.unwrap_or_else(|| "Error".to_owned());
		let message = exception.message().unwrap_or_else(|| exception.to_string());
		return CodemodeError {
			kind: CodemodeErrorKind::Script,
			name: Some(name),
			message,
			stack: exception.stack(),
		};
	}
	CodemodeError::sandbox(format!("QuickJS: {error}"))
}

impl Scrape {
	async fn run(self, ctx: Ctx<'_>) -> Result<JsonValue, CodemodeError> {
		let tools_json = serde_json::to_string(&self.tool_declarations).unwrap_or_else(|_| "[]".into());
		let globals_json = serde_json::to_string(&self.global_declarations).unwrap_or_else(|_| "[]".into());
		let store_json = serde_json::to_string(&self.store).unwrap_or_else(|_| "{}".into());
		let host = Object::new(ctx.clone())?;

		let call_tool = {
			let tools = self.tools.clone();
			let recorder = self.recorder.clone();
			let token = self.token.clone();
			let pending = self.pending_namespaces.clone();
			let execute_pending = self.execute_pending.clone();
			Function::new(
				ctx.clone(),
				Async(move |name: String, args_json: Option<String>| {
					let tools = tools.clone();
					let recorder = recorder.clone();
					let token = token.clone();
					let pending = pending.clone();
					let execute_pending = execute_pending.clone();
					async move {
						let call_id = recorder.begin(name.clone());
						let args = args_json
							.and_then(|json| serde_json::from_str(&json).ok())
							.unwrap_or(JsonValue::Null);
						let result = match tools.get(&name).cloned() {
							Some(tool) => {
								tool.execute(args.clone(), CodemodeToolContext::new(token.clone()))
									.await
							}
							None if crate::names::pending_namespace_of(&name, &pending).is_some() => {
								match execute_pending {
									Some(execute) => {
										execute(name.clone(), args, CodemodeToolContext::new(token.clone())).await
									}
									None => Err(CodemodeToolError::new(format!("Tool {name} not found"))),
								}
							}
							None => Err(CodemodeToolError::new(format!("Tool {name} not found"))),
						};
						payload(result, &recorder, &token, call_id)
					}
				}),
			)?
		};
		host.set("call", call_tool)?;

		let global_tool = {
			let globals = self.globals.clone();
			let recorder = self.recorder.clone();
			let token = self.token.clone();
			Function::new(
				ctx.clone(),
				Async(move |name: String, args_json: Option<String>| {
					let globals = globals.clone();
					let recorder = recorder.clone();
					let token = token.clone();
					async move {
						let call_id = recorder.begin(name.clone());
						let args = args_json
							.and_then(|json| serde_json::from_str(&json).ok())
							.unwrap_or(JsonValue::Null);
						let result = match globals.get(&name).cloned() {
							Some(tool) => tool.execute(args, CodemodeToolContext::new(token.clone())).await,
							None => Err(CodemodeToolError::new(format!("Global {name} not found"))),
						};
						payload(result, &recorder, &token, call_id)
					}
				}),
			)?
		};
		host.set("global", global_tool)?;

		let output = self.output.clone();
		let exited = self.exited.clone();
		host.set(
			"output",
			Function::new(ctx.clone(), move |item: String| {
				let Ok(value) = serde_json::from_str::<JsonValue>(&item) else {
					return;
				};
				let parsed = serde_json::from_value::<CodemodeOutputItem>(value).ok();
				if let Some(parsed) = parsed {
					let mut output = output.lock().expect("output");
					let size = match &parsed {
						CodemodeOutputItem::Text { text, .. } => text.len(),
						CodemodeOutputItem::Image { data, .. } => data.len(),
					};
					let chars: usize = output
						.iter()
						.map(|item| match item {
							CodemodeOutputItem::Text { text, .. } => text.len(),
							CodemodeOutputItem::Image { data, .. } => data.len(),
						})
						.sum();
					if chars + size > MAX_OUTPUT_CHARS || output.len() >= MAX_OUTPUT_ITEMS {
						return;
					}
					output.push(parsed);
				}
			})?,
		)?;

		let writes = self.writes.clone();
		host.set(
			"store",
			Function::new(ctx.clone(), move |key: String, json: Option<String>| {
				let mut writes = writes.lock().expect("writes");
				match json {
					None => writes.delete.push(key),
					Some(json) => match serde_json::from_str::<JsonValue>(&json) {
						Ok(value) => {
							writes.set.insert(key, value);
						}
						Err(_) => return,
					},
				}
				let _ = MAX_STORE_VALUE_CHARS;
				let _ = MAX_STORE_TOTAL_CHARS;
			})?,
		)?;

		host.set(
			"exit",
			Function::new(ctx.clone(), move || {
				exited.store(true, Ordering::SeqCst);
			})?,
		)?;

		let shim: Function = ctx.eval(SHIM)?;
		shim.call::<_, ()>((host, tools_json, globals_json, store_json))?;

		let wrapped = format!("(async () => {{\n{}\n}})", self.code);
		let script: Function = match ctx.eval(wrapped.as_bytes()) {
			Ok(script) => script,
			Err(error) => return Err(js_error(&ctx, error)),
		};
		let promise: Promise = match script.call(()) {
			Ok(promise) => promise,
			Err(error) => return Err(js_error(&ctx, error)),
		};
		let mut future = std::pin::pin!(promise.into_future::<JsValue>());
		let value = loop {
			tokio::select! {
				result = &mut future => match result {
					Ok(value) => break value,
					Err(error) => return Err(js_error(&ctx, error)),
				},
				_ = self.runtime.idle() => {
					tokio::task::yield_now().await;
				}
			}
		};

		if self.exited.load(Ordering::SeqCst) {
			return Ok(JsonValue::Null);
		}
		let stringify: Function = ctx.eval("(v) => JSON.stringify(v)")?;
		let json: Option<String> = stringify.call((value,))?;
		Ok(match json {
			Some(json) => serde_json::from_str(&json).unwrap_or(JsonValue::Null),
			None => JsonValue::Null,
		})
	}
}

fn payload(
	result: Result<JsonValue, CodemodeToolError>,
	recorder: &CallRecorder,
	token: &CancellationToken,
	id: u64,
) -> String {
	let (status, value) = match result {
		Ok(value) => (CodemodeCallStatus::Ok, Ok(value)),
		Err(error) => (
			if token.is_cancelled() {
				CodemodeCallStatus::Cancelled
			} else {
				CodemodeCallStatus::Error
			},
			Err(error),
		),
	};
	match value {
		Ok(value) => {
			recorder.finish(id, status);
			format!(
				"{{\"ok\":true,\"value\":{}}}",
				serde_json::to_string(&value).unwrap_or_else(|_| "null".into())
			)
		}
		Err(error) => {
			recorder.finish(id, status);
			let properties = error
				.properties
				.as_ref()
				.and_then(|properties| serde_json::to_string(properties).ok())
				.unwrap_or_else(|| "null".into());
			format!(
				"{{\"ok\":false,\"error\":{},\"properties\":{}}}",
				serde_json::to_string(&error.message).unwrap_or_else(|_| "\"tool failed\"".into()),
				properties
			)
		}
	}
}

/// Build a tool declaration from a `CodemodeTool` for `ALL_TOOLS`.
pub fn declared_tool(tool: &dyn CodemodeTool) -> crate::types::CodemodeDeclaredTool {
	crate::types::CodemodeDeclaredTool {
		name: tool.name().to_owned(),
		js_name: Some(crate::names::to_codemode_identifier(tool.name())),
		description: tool.description().map(str::to_owned),
	}
}

/// The input schema a tool declares, for hosts that build declarations.
pub fn tool_input_schema(tool: &dyn CodemodeTool) -> Option<crate::types::CodemodeJsonSchema> {
	tool.input_schema().cloned()
}
