//! Port of `packages/coding-agent/src/modes/rpc/rpc-client.ts`.
//!
//! Spawns the `rusty` binary directly in RPC mode and exposes typed command
//! methods over JSONL stdin/stdout.

use std::collections::{BTreeMap, HashMap};
use std::path::PathBuf;
use std::process::Stdio;
use std::sync::{Arc, Mutex, Weak};
use std::time::Duration;

use rusty_ai::model_schema::ModelThinkingLevel;
use rusty_ai::types::{ImageContent, Model, Usage};
use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::process::{ChildStdin, Command};
use tokio::sync::{oneshot, watch};
use tokio::task::JoinHandle;

use crate::core::agent_session::{
	ClearedQueue, ContextUsage, ForkableUserMessage, ModelCycleResult, PromptDisposition, QueuedInputDisposition,
	SessionStats, TokenTotals,
};
use crate::core::bash_executor::BashResult;
use crate::core::compaction::{AgentMessage, CompactionResult};
use crate::core::session_manager::{SessionEntry, SessionTreeNode};
use crate::modes::rpc::jsonl::serialize_json_line;
use crate::modes::rpc::rpc_types::{
	QueueModeName, RpcCommand, RpcResponse, RpcSessionState, RpcSlashCommand, StreamingBehavior,
};

const REQUEST_TIMEOUT: Duration = Duration::from_secs(30);
const DEFAULT_EVENT_TIMEOUT_MS: u64 = 60_000;
const STOP_TERM_GRACE: Duration = Duration::from_secs(1);
const START_SETTLE: Duration = Duration::from_millis(100);

#[derive(Clone, Debug, Default)]
pub struct RpcClientOptions {
	/// Path to the CLI binary (default: the current executable).
	pub cli_path: Option<PathBuf>,
	/// Working directory for the agent.
	pub cwd: Option<PathBuf>,
	/// Extra environment variables (merged over the inherited environment).
	pub env: Option<BTreeMap<String, String>>,
	/// Provider to use.
	pub provider: Option<String>,
	/// Model ID to use.
	pub model: Option<String>,
	/// Additional CLI arguments.
	pub args: Vec<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RpcCancelledResult {
	pub cancelled: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct RpcExportHtmlResult {
	pub path: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct RpcForkResult {
	#[serde(default)]
	pub text: String,
	pub cancelled: bool,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RpcEntriesResult {
	pub entries: Vec<SessionEntry>,
	pub leaf_id: Option<String>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct RpcTreeResult {
	pub tree: Vec<SessionTreeNode>,
	pub leaf_id: Option<String>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum StopSignal {
	Term,
	Kill,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct ProcessExitInfo {
	code: Option<i32>,
	signal: Option<i32>,
}

/// Listener invoked for each event received from the RPC child process.
pub type RpcEventListener = Arc<dyn Fn(Value) + Send + Sync>;
type EventListener = RpcEventListener;

/// Model descriptor returned by `get_available_models` (the reference projects `Model` to these fields).
pub type ModelInfo = Model;

#[derive(Default)]
struct RpcClientState {
	started: bool,
	generation: u64,
	pending: HashMap<String, oneshot::Sender<Result<RpcResponse, String>>>,
	listeners: Vec<(u64, EventListener)>,
	next_listener_id: u64,
	next_request_id: u64,
	stderr: String,
	exit_error: Option<String>,
}

pub struct RpcClient {
	options: RpcClientOptions,
	state: Arc<Mutex<RpcClientState>>,
	stdin: Arc<tokio::sync::Mutex<Option<ChildStdin>>>,
	pid: Option<u32>,
	exit_rx: Option<watch::Receiver<Option<ProcessExitInfo>>>,
	stdout_task: Option<JoinHandle<()>>,
	stderr_task: Option<JoinHandle<()>>,
	exit_task: Option<JoinHandle<()>>,
}

impl Default for RpcClient {
	fn default() -> Self {
		Self::new(RpcClientOptions::default())
	}
}

struct EventCollection {
	rx: oneshot::Receiver<()>,
	events: Arc<Mutex<Vec<Value>>>,
	unsubscribe: Box<dyn Fn() + Send + Sync>,
	deadline: tokio::time::Instant,
	timeout_prefix: &'static str,
}

impl EventCollection {
	fn unsubscribe(&self) {
		(self.unsubscribe)();
	}
}

fn signal_name(signal: i32) -> String {
	match signal {
		2 => String::from("SIGINT"),
		3 => String::from("SIGQUIT"),
		4 => String::from("SIGILL"),
		6 => String::from("SIGABRT"),
		8 => String::from("SIGFPE"),
		9 => String::from("SIGKILL"),
		11 => String::from("SIGSEGV"),
		13 => String::from("SIGPIPE"),
		14 => String::from("SIGALRM"),
		15 => String::from("SIGTERM"),
		other => format!("SIG{other}"),
	}
}

fn create_process_exit_error(code: Option<i32>, signal: Option<i32>, stderr: &str) -> String {
	let code = code
		.map(|code| code.to_string())
		.unwrap_or_else(|| String::from("null"));
	let signal = signal.map(signal_name).unwrap_or_else(|| String::from("null"));
	format!("Agent process exited (code={code} signal={signal}). Stderr: {stderr}")
}

fn exit_info_from_status(status: Result<std::process::ExitStatus, std::io::Error>) -> ProcessExitInfo {
	let Ok(status) = status else {
		return ProcessExitInfo {
			code: None,
			signal: None,
		};
	};
	let code = status.code();
	#[cfg(unix)]
	let signal = {
		use std::os::unix::process::ExitStatusExt;
		status.signal()
	};
	#[cfg(not(unix))]
	let signal = None;
	ProcessExitInfo { code, signal }
}

fn signal_process(pid: u32, signal: StopSignal) {
	if cfg!(windows) {
		let mut command = std::process::Command::new("taskkill");
		command.args(["/PID", &pid.to_string()]);
		if signal == StopSignal::Kill {
			command.arg("/F");
		}
		let _ = command
			.stdin(Stdio::null())
			.stdout(Stdio::null())
			.stderr(Stdio::null())
			.status();
		return;
	}
	let flag = match signal {
		StopSignal::Term => "-TERM",
		StopSignal::Kill => "-KILL",
	};
	let _ = std::process::Command::new("kill")
		.args([flag, &pid.to_string()])
		.stdin(Stdio::null())
		.stdout(Stdio::null())
		.stderr(Stdio::null())
		.status();
}

fn dispatch_line(state: &Arc<Mutex<RpcClientState>>, line: &str) {
	let Ok(value) = serde_json::from_str::<Value>(line) else {
		return;
	};
	if value.get("type").and_then(Value::as_str) == Some("response")
		&& let Some(id) = value.get("id").and_then(Value::as_str)
	{
		let sender = {
			let mut state = state.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
			state.pending.remove(id)
		};
		if let Some(sender) = sender {
			let result =
				serde_json::from_value::<RpcResponse>(value).map_err(|error| format!("Invalid response: {error}"));
			let _ = sender.send(result);
			return;
		}
	}
	let listeners: Vec<EventListener> = {
		let state = state.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
		state
			.listeners
			.iter()
			.map(|(_, listener)| Arc::clone(listener))
			.collect()
	};
	for listener in listeners {
		listener(value.clone());
	}
}

fn as_object<'a>(value: &'a Value, command: &str) -> Result<&'a serde_json::Map<String, Value>, String> {
	value
		.as_object()
		.ok_or_else(|| format!("Invalid {command} response: expected object"))
}

fn parse_prompt_disposition(value: &str) -> Result<PromptDisposition, String> {
	match value {
		"handled" => Ok(PromptDisposition::Handled),
		"queued" => Ok(PromptDisposition::Queued),
		"started" => Ok(PromptDisposition::Started),
		other => Err(format!("Unknown prompt disposition: {other}")),
	}
}

fn parse_queued_disposition(value: &str) -> Result<QueuedInputDisposition, String> {
	match value {
		"handled" => Ok(QueuedInputDisposition::Handled),
		"queued" => Ok(QueuedInputDisposition::Queued),
		other => Err(format!("Unknown queued disposition: {other}")),
	}
}

fn parse_compaction_result(value: &Value) -> Result<CompactionResult, String> {
	let object = as_object(value, "compact")?;
	let usage = match object.get("usage").filter(|value| !value.is_null()) {
		Some(usage) => Some(
			serde_json::from_value::<Usage>(usage.clone())
				.map_err(|error| format!("Invalid compact usage: {error}"))?,
		),
		None => None,
	};
	Ok(CompactionResult {
		summary: object
			.get("summary")
			.and_then(Value::as_str)
			.unwrap_or_default()
			.to_string(),
		first_kept_entry_id: object
			.get("firstKeptEntryId")
			.and_then(Value::as_str)
			.unwrap_or_default()
			.to_string(),
		tokens_before: object.get("tokensBefore").and_then(Value::as_f64).unwrap_or(0.0),
		estimated_tokens_after: object.get("estimatedTokensAfter").and_then(Value::as_f64),
		usage,
		details: object.get("details").filter(|value| !value.is_null()).cloned(),
	})
}

fn parse_bash_result(value: &Value) -> Result<BashResult, String> {
	let object = as_object(value, "bash")?;
	Ok(BashResult {
		output: object
			.get("output")
			.and_then(Value::as_str)
			.unwrap_or_default()
			.to_string(),
		exit_code: object.get("exitCode").and_then(Value::as_i64).map(|code| code as i32),
		cancelled: object.get("cancelled").and_then(Value::as_bool).unwrap_or(false),
		truncated: object.get("truncated").and_then(Value::as_bool).unwrap_or(false),
		full_output_path: object.get("fullOutputPath").and_then(Value::as_str).map(str::to_string),
		full_output_error: object
			.get("fullOutputError")
			.and_then(Value::as_str)
			.map(str::to_string),
	})
}

fn parse_session_stats(value: &Value) -> Result<SessionStats, String> {
	let object = as_object(value, "get_session_stats")?;
	let tokens_object = object
		.get("tokens")
		.and_then(Value::as_object)
		.cloned()
		.unwrap_or_default();
	let number = |map: &serde_json::Map<String, Value>, key: &str| map.get(key).and_then(Value::as_f64).unwrap_or(0.0);
	let tokens = TokenTotals {
		input: number(&tokens_object, "input"),
		output: number(&tokens_object, "output"),
		cache_read: number(&tokens_object, "cacheRead"),
		cache_write: number(&tokens_object, "cacheWrite"),
		total: number(&tokens_object, "total"),
	};
	let context_usage = object
		.get("contextUsage")
		.and_then(Value::as_object)
		.map(|context| ContextUsage {
			tokens: context.get("tokens").and_then(Value::as_f64),
			context_window: context.get("contextWindow").and_then(Value::as_f64).unwrap_or(0.0),
			percent: context.get("percent").and_then(Value::as_f64),
		});
	Ok(SessionStats {
		session_file: object.get("sessionFile").and_then(Value::as_str).map(str::to_string),
		session_id: object
			.get("sessionId")
			.and_then(Value::as_str)
			.unwrap_or_default()
			.to_string(),
		user_messages: object.get("userMessages").and_then(Value::as_u64).unwrap_or(0) as usize,
		assistant_messages: object.get("assistantMessages").and_then(Value::as_u64).unwrap_or(0) as usize,
		tool_calls: object.get("toolCalls").and_then(Value::as_u64).unwrap_or(0) as usize,
		tool_results: object.get("toolResults").and_then(Value::as_u64).unwrap_or(0) as usize,
		total_messages: object.get("totalMessages").and_then(Value::as_u64).unwrap_or(0) as usize,
		tokens,
		cost: object.get("cost").and_then(Value::as_f64).unwrap_or(0.0),
		context_usage,
	})
}

fn parse_session_tree_node(value: &Value) -> Result<SessionTreeNode, String> {
	let object = as_object(value, "get_tree")?;
	let entry = object
		.get("entry")
		.and_then(Value::as_object)
		.cloned()
		.unwrap_or_default();
	let children = match object.get("children").and_then(Value::as_array) {
		Some(children) => children
			.iter()
			.map(parse_session_tree_node)
			.collect::<Result<Vec<_>, _>>()?,
		None => Vec::new(),
	};
	Ok(SessionTreeNode {
		entry,
		children,
		label: object.get("label").and_then(Value::as_str).map(str::to_string),
		label_timestamp: object.get("labelTimestamp").and_then(Value::as_str).map(str::to_string),
	})
}

#[derive(Deserialize)]
struct DispositionData {
	disposition: String,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct ClearQueueData {
	steering: Vec<String>,
	follow_up: Vec<String>,
}

#[derive(Deserialize)]
struct ModelsData {
	models: Vec<Model>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct ModelCycleData {
	model: Model,
	thinking_level: ModelThinkingLevel,
	is_scoped: bool,
}

#[derive(Deserialize)]
struct CycleThinkingData {
	level: ModelThinkingLevel,
}

#[derive(Deserialize)]
struct LevelsData {
	levels: Vec<ModelThinkingLevel>,
}

#[derive(Deserialize)]
struct ForkMessagesData {
	messages: Vec<ForkMessageData>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct ForkMessageData {
	entry_id: String,
	text: String,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct TreeDataRaw {
	tree: Vec<Value>,
	leaf_id: Option<String>,
}

#[derive(Deserialize)]
struct LastAssistantTextData {
	text: Option<String>,
}

#[derive(Deserialize)]
struct MessagesData {
	messages: Vec<AgentMessage>,
}

#[derive(Deserialize)]
struct CommandsData {
	commands: Vec<RpcSlashCommand>,
}

impl RpcClient {
	pub fn new(options: RpcClientOptions) -> Self {
		Self {
			options,
			state: Arc::new(Mutex::new(RpcClientState::default())),
			stdin: Arc::new(tokio::sync::Mutex::new(None)),
			pid: None,
			exit_rx: None,
			stdout_task: None,
			stderr_task: None,
			exit_task: None,
		}
	}

	fn lock_state(&self) -> std::sync::MutexGuard<'_, RpcClientState> {
		self.state.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
	}

	/// Start the RPC agent process.
	pub async fn start(&mut self) -> Result<(), String> {
		if self.lock_state().started {
			return Err(String::from("Client already started"));
		}

		let cli_path = match &self.options.cli_path {
			Some(path) => path.clone(),
			None => {
				std::env::current_exe().map_err(|error| format!("Failed to resolve current executable: {error}"))?
			}
		};
		let mut command = Command::new(cli_path);
		command.args(["--mode", "rpc"]);
		if let Some(provider) = &self.options.provider {
			command.args(["--provider", provider]);
		}
		if let Some(model) = &self.options.model {
			command.args(["--model", model]);
		}
		command.args(&self.options.args);
		if let Some(cwd) = &self.options.cwd {
			command.current_dir(cwd);
		}
		if let Some(env) = &self.options.env {
			command.envs(env);
		}
		command
			.stdin(Stdio::piped())
			.stdout(Stdio::piped())
			.stderr(Stdio::piped());

		let mut child = command.spawn().map_err(|error| {
			let stderr = self.lock_state().stderr.clone();
			format!("Agent process error: {error}. Stderr: {stderr}")
		})?;
		let stdin = child
			.stdin
			.take()
			.ok_or_else(|| String::from("Failed to capture agent process stdin"))?;
		let stdout = child
			.stdout
			.take()
			.ok_or_else(|| String::from("Failed to capture agent process stdout"))?;
		let stderr = child
			.stderr
			.take()
			.ok_or_else(|| String::from("Failed to capture agent process stderr"))?;

		let pid = child.id();
		let generation = {
			let mut state = self.lock_state();
			state.started = true;
			state.generation = state.generation.wrapping_add(1);
			state.exit_error = None;
			state.generation
		};
		self.pid = pid;
		*self.stdin.lock().await = Some(stdin);

		let (exit_tx, exit_rx) = watch::channel(None::<ProcessExitInfo>);
		self.exit_rx = Some(exit_rx.clone());

		let stdout_state = Arc::clone(&self.state);
		self.stdout_task = Some(tokio::spawn(async move {
			let mut reader = BufReader::new(stdout);
			let mut line = String::new();
			loop {
				line.clear();
				match reader.read_line(&mut line).await {
					Ok(0) => break,
					Ok(_) => {
						let trimmed = line.strip_suffix('\n').unwrap_or(&line);
						let trimmed = trimmed.strip_suffix('\r').unwrap_or(trimmed);
						dispatch_line(&stdout_state, trimmed);
					}
					Err(_) => break,
				}
			}
		}));

		let stderr_state = Arc::clone(&self.state);
		self.stderr_task = Some(tokio::spawn(async move {
			let mut reader = stderr;
			let mut buffer = [0u8; 4096];
			let mut process_stderr = tokio::io::stderr();
			loop {
				match reader.read(&mut buffer).await {
					Ok(0) => break,
					Ok(read) => {
						let chunk = &buffer[..read];
						{
							let mut state = stderr_state.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
							state.stderr.push_str(&String::from_utf8_lossy(chunk));
						}
						let _ = process_stderr.write_all(chunk).await;
						let _ = process_stderr.flush().await;
					}
					Err(_) => break,
				}
			}
		}));

		let exit_state = Arc::clone(&self.state);
		self.exit_task = Some(tokio::spawn(async move {
			let result = child.wait().await;
			let exit = exit_info_from_status(result);
			let pending = {
				let mut state = exit_state.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
				let mut pending = Vec::new();
				if state.generation == generation && state.started {
					let error = create_process_exit_error(exit.code, exit.signal, &state.stderr);
					state.exit_error = Some(error.clone());
					let entries = std::mem::take(&mut state.pending);
					pending = entries.into_values().map(|sender| (sender, error.clone())).collect();
				}
				pending
			};
			for (sender, error) in pending {
				let _ = sender.send(Err(error));
			}
			let _ = exit_tx.send(Some(exit));
		}));

		tokio::time::sleep(START_SETTLE).await;
		let exited = self.exit_rx.as_ref().and_then(|receiver| *receiver.borrow());
		if let Some(exit) = exited {
			let state = self.lock_state();
			let error = state
				.exit_error
				.clone()
				.unwrap_or_else(|| create_process_exit_error(exit.code, exit.signal, &state.stderr));
			return Err(error);
		}
		Ok(())
	}

	/// Stop the RPC agent process (SIGTERM, then SIGKILL after one second).
	pub async fn stop(&mut self) {
		if !self.lock_state().started && self.pid.is_none() {
			return;
		}
		if let Some(task) = self.stdout_task.take() {
			task.abort();
		}
		let already_exited = self
			.exit_rx
			.as_ref()
			.is_some_and(|receiver| receiver.borrow().is_some());
		if !already_exited {
			if let Some(pid) = self.pid {
				signal_process(pid, StopSignal::Term);
			}
			if let Some(receiver) = self.exit_rx.as_ref() {
				let mut receiver = receiver.clone();
				let wait = async {
					loop {
						if receiver.borrow().is_some() {
							break;
						}
						if receiver.changed().await.is_err() {
							break;
						}
					}
				};
				if tokio::time::timeout(STOP_TERM_GRACE, wait).await.is_err()
					&& let Some(pid) = self.pid
				{
					signal_process(pid, StopSignal::Kill);
				}
			}
		}
		{
			let mut stdin = self.stdin.lock().await;
			stdin.take();
		}
		{
			let mut state = self.lock_state();
			state.started = false;
			state.generation = state.generation.wrapping_add(1);
			state.pending.clear();
		}
		self.pid = None;
		self.exit_rx = None;
	}

	/// Subscribe to agent events; returns an unsubscribe function.
	pub fn on_event(&self, listener: impl Fn(Value) + Send + Sync + 'static) -> Box<dyn Fn() + Send + Sync> {
		let id = {
			let mut state = self.lock_state();
			let id = state.next_listener_id;
			state.next_listener_id = state.next_listener_id.wrapping_add(1);
			let listener: EventListener = Arc::new(listener);
			state.listeners.push((id, listener));
			id
		};
		let weak: Weak<Mutex<RpcClientState>> = Arc::downgrade(&self.state);
		Box::new(move || {
			if let Some(state) = weak.upgrade() {
				let mut state = state.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
				state.listeners.retain(|(listener_id, _)| *listener_id != id);
			}
		})
	}

	/// Get collected stderr output.
	pub fn get_stderr(&self) -> String {
		self.lock_state().stderr.clone()
	}

	fn success_data(response: RpcResponse) -> Result<Option<Value>, String> {
		if !response.success {
			return Err(response.error.unwrap_or_default());
		}
		Ok(response.data)
	}

	fn ensure_void(response: RpcResponse) -> Result<(), String> {
		Self::success_data(response).map(|_| ())
	}

	fn get_response_value(&self, response: RpcResponse) -> Result<Option<Value>, String> {
		Self::success_data(response)
	}

	fn get_data<T: DeserializeOwned>(&self, response: RpcResponse) -> Result<T, String> {
		let command = response.command.clone();
		let data = Self::success_data(response)?.ok_or_else(|| format!("Missing response data for {command}"))?;
		serde_json::from_value(data).map_err(|error| format!("Invalid response data for {command}: {error}"))
	}

	async fn send_command(&self, command: RpcCommand) -> Result<RpcResponse, String> {
		let command_type = command.command_type().to_string();
		let exited = self.exit_rx.as_ref().and_then(|receiver| *receiver.borrow());
		{
			let mut state = self.lock_state();
			if !state.started {
				return Err(String::from("Client not started"));
			}
			if let Some(error) = &state.exit_error {
				return Err(error.clone());
			}
			if let Some(exit) = exited {
				let error = create_process_exit_error(exit.code, exit.signal, &state.stderr);
				state.exit_error = Some(error.clone());
				return Err(error);
			}
		}
		if self.stdin.lock().await.is_none() {
			let stderr = self.lock_state().stderr.clone();
			let error = format!("Agent process stdin is not writable. Stderr: {stderr}");
			self.lock_state().exit_error = Some(error.clone());
			return Err(error);
		}

		let mut value = serde_json::to_value(&command).map_err(|error| error.to_string())?;
		let (id, receiver) = {
			let mut state = self.lock_state();
			if !state.started {
				return Err(String::from("Client not started"));
			}
			if let Some(error) = &state.exit_error {
				return Err(error.clone());
			}
			state.next_request_id = state.next_request_id.wrapping_add(1);
			let id = format!("req_{}", state.next_request_id);
			let (sender, receiver) = oneshot::channel();
			state.pending.insert(id.clone(), sender);
			(id, receiver)
		};
		let Some(object) = value.as_object_mut() else {
			return Err(String::from("Command did not serialize to an object"));
		};
		object.insert(String::from("id"), Value::String(id.clone()));
		let line = serialize_json_line(&value);
		let write_result = {
			let mut stdin = self.stdin.lock().await;
			match stdin.as_mut() {
				Some(stdin) => stdin.write_all(line.as_bytes()).await,
				None => Err(std::io::Error::new(
					std::io::ErrorKind::NotConnected,
					"stdin not available",
				)),
			}
		};
		if let Err(error) = write_result {
			let mut state = self.lock_state();
			state.pending.remove(&id);
			let stderr = state.stderr.clone();
			let message = format!("Agent process stdin error: {error}. Stderr: {stderr}");
			if state.exit_error.is_none() {
				state.exit_error = Some(message.clone());
			}
			return Err(message);
		}

		match tokio::time::timeout(REQUEST_TIMEOUT, receiver).await {
			Ok(Ok(result)) => result,
			Ok(Err(_)) => {
				let stderr = self.lock_state().stderr.clone();
				Err(format!(
					"Agent process closed while waiting for response to {command_type}. Stderr: {stderr}"
				))
			}
			Err(_) => {
				let mut state = self.lock_state();
				state.pending.remove(&id);
				let stderr = state.stderr.clone();
				Err(format!(
					"Timeout waiting for response to {command_type}. Stderr: {stderr}"
				))
			}
		}
	}

	/// Send a prompt to the agent.
	pub async fn prompt(
		&self,
		message: &str,
		images: Option<Vec<ImageContent>>,
		streaming_behavior: Option<StreamingBehavior>,
	) -> Result<PromptDisposition, String> {
		let response = self
			.send_command(RpcCommand::Prompt {
				id: None,
				message: message.to_string(),
				images,
				streaming_behavior,
			})
			.await?;
		let data: DispositionData = self.get_data(response)?;
		parse_prompt_disposition(&data.disposition)
	}

	/// Queue a steering message.
	pub async fn steer(
		&self,
		message: &str,
		images: Option<Vec<ImageContent>>,
	) -> Result<QueuedInputDisposition, String> {
		let response = self
			.send_command(RpcCommand::Steer {
				id: None,
				message: message.to_string(),
				images,
			})
			.await?;
		let data: DispositionData = self.get_data(response)?;
		parse_queued_disposition(&data.disposition)
	}

	/// Queue a follow-up message.
	pub async fn follow_up(
		&self,
		message: &str,
		images: Option<Vec<ImageContent>>,
	) -> Result<QueuedInputDisposition, String> {
		let response = self
			.send_command(RpcCommand::FollowUp {
				id: None,
				message: message.to_string(),
				images,
			})
			.await?;
		let data: DispositionData = self.get_data(response)?;
		parse_queued_disposition(&data.disposition)
	}

	/// Abort current operation.
	pub async fn abort(&self) -> Result<(), String> {
		let response = self.send_command(RpcCommand::Abort { id: None }).await?;
		Self::ensure_void(response)
	}

	/// Clear queued steering and follow-up messages.
	pub async fn clear_queue(&self) -> Result<ClearedQueue, String> {
		let response = self.send_command(RpcCommand::ClearQueue { id: None }).await?;
		let data: ClearQueueData = self.get_data(response)?;
		Ok(ClearedQueue {
			steering: data.steering,
			follow_up: data.follow_up,
		})
	}

	/// Start a new session, optionally with parent tracking.
	pub async fn new_session(&self, parent_session: Option<&str>) -> Result<RpcCancelledResult, String> {
		let response = self
			.send_command(RpcCommand::NewSession {
				id: None,
				parent_session: parent_session.map(str::to_string),
			})
			.await?;
		self.get_data(response)
	}

	pub async fn get_state(&self) -> Result<RpcSessionState, String> {
		let response = self.send_command(RpcCommand::GetState { id: None }).await?;
		self.get_data(response)
	}

	pub async fn set_model(&self, provider: &str, model_id: &str) -> Result<Model, String> {
		let response = self
			.send_command(RpcCommand::SetModel {
				id: None,
				provider: provider.to_string(),
				model_id: model_id.to_string(),
			})
			.await?;
		self.get_data(response)
	}

	pub async fn cycle_model(&self) -> Result<Option<ModelCycleResult>, String> {
		let response = self.send_command(RpcCommand::CycleModel { id: None }).await?;
		let value = self.get_response_value(response)?;
		match value {
			None | Some(Value::Null) => Ok(None),
			Some(value) => {
				let data: ModelCycleData =
					serde_json::from_value(value).map_err(|error| format!("Invalid cycle_model response: {error}"))?;
				Ok(Some(ModelCycleResult {
					model: data.model,
					thinking_level: data.thinking_level,
					is_scoped: data.is_scoped,
				}))
			}
		}
	}

	pub async fn get_available_models(&self) -> Result<Vec<Model>, String> {
		let response = self.send_command(RpcCommand::GetAvailableModels { id: None }).await?;
		let data: ModelsData = self.get_data(response)?;
		Ok(data.models)
	}

	pub async fn set_thinking_level(&self, level: ModelThinkingLevel) -> Result<(), String> {
		let response = self
			.send_command(RpcCommand::SetThinkingLevel { id: None, level })
			.await?;
		Self::ensure_void(response)
	}

	pub async fn cycle_thinking_level(&self) -> Result<Option<ModelThinkingLevel>, String> {
		let response = self.send_command(RpcCommand::CycleThinkingLevel { id: None }).await?;
		let value = self.get_response_value(response)?;
		match value {
			None | Some(Value::Null) => Ok(None),
			Some(value) => {
				let data: CycleThinkingData = serde_json::from_value(value)
					.map_err(|error| format!("Invalid cycle_thinking_level response: {error}"))?;
				Ok(Some(data.level))
			}
		}
	}

	pub async fn get_available_thinking_levels(&self) -> Result<Vec<ModelThinkingLevel>, String> {
		let response = self
			.send_command(RpcCommand::GetAvailableThinkingLevels { id: None })
			.await?;
		let data: LevelsData = self.get_data(response)?;
		Ok(data.levels)
	}

	pub async fn set_steering_mode(&self, mode: QueueModeName) -> Result<(), String> {
		let response = self
			.send_command(RpcCommand::SetSteeringMode { id: None, mode })
			.await?;
		Self::ensure_void(response)
	}

	pub async fn set_follow_up_mode(&self, mode: QueueModeName) -> Result<(), String> {
		let response = self
			.send_command(RpcCommand::SetFollowUpMode { id: None, mode })
			.await?;
		Self::ensure_void(response)
	}

	pub async fn compact(&self, custom_instructions: Option<&str>) -> Result<CompactionResult, String> {
		let response = self
			.send_command(RpcCommand::Compact {
				id: None,
				custom_instructions: custom_instructions.map(str::to_string),
			})
			.await?;
		let value = self
			.get_response_value(response)?
			.ok_or_else(|| String::from("Missing response data for compact"))?;
		parse_compaction_result(&value)
	}

	pub async fn set_auto_compaction(&self, enabled: bool) -> Result<(), String> {
		let response = self
			.send_command(RpcCommand::SetAutoCompaction { id: None, enabled })
			.await?;
		Self::ensure_void(response)
	}

	pub async fn set_auto_retry(&self, enabled: bool) -> Result<(), String> {
		let response = self
			.send_command(RpcCommand::SetAutoRetry { id: None, enabled })
			.await?;
		Self::ensure_void(response)
	}

	pub async fn abort_retry(&self) -> Result<(), String> {
		let response = self.send_command(RpcCommand::AbortRetry { id: None }).await?;
		Self::ensure_void(response)
	}

	pub async fn bash(&self, command: &str) -> Result<BashResult, String> {
		let response = self
			.send_command(RpcCommand::Bash {
				id: None,
				command: command.to_string(),
				exclude_from_context: None,
			})
			.await?;
		let value = self
			.get_response_value(response)?
			.ok_or_else(|| String::from("Missing response data for bash"))?;
		parse_bash_result(&value)
	}

	pub async fn abort_bash(&self) -> Result<(), String> {
		let response = self.send_command(RpcCommand::AbortBash { id: None }).await?;
		Self::ensure_void(response)
	}

	pub async fn get_session_stats(&self) -> Result<SessionStats, String> {
		let response = self.send_command(RpcCommand::GetSessionStats { id: None }).await?;
		let value = self
			.get_response_value(response)?
			.ok_or_else(|| String::from("Missing response data for get_session_stats"))?;
		parse_session_stats(&value)
	}

	pub async fn export_html(&self, output_path: Option<&str>) -> Result<RpcExportHtmlResult, String> {
		let response = self
			.send_command(RpcCommand::ExportHtml {
				id: None,
				output_path: output_path.map(str::to_string),
			})
			.await?;
		self.get_data(response)
	}

	pub async fn switch_session(&self, session_path: &str) -> Result<RpcCancelledResult, String> {
		let response = self
			.send_command(RpcCommand::SwitchSession {
				id: None,
				session_path: session_path.to_string(),
			})
			.await?;
		self.get_data(response)
	}

	pub async fn fork(&self, entry_id: &str) -> Result<RpcForkResult, String> {
		let response = self
			.send_command(RpcCommand::Fork {
				id: None,
				entry_id: entry_id.to_string(),
			})
			.await?;
		self.get_data(response)
	}

	pub async fn clone(&self) -> Result<RpcCancelledResult, String> {
		let response = self.send_command(RpcCommand::Clone { id: None }).await?;
		self.get_data(response)
	}

	pub async fn get_fork_messages(&self) -> Result<Vec<ForkableUserMessage>, String> {
		let response = self.send_command(RpcCommand::GetForkMessages { id: None }).await?;
		let data: ForkMessagesData = self.get_data(response)?;
		Ok(data
			.messages
			.into_iter()
			.map(|message| ForkableUserMessage {
				entry_id: message.entry_id,
				text: message.text,
			})
			.collect())
	}

	pub async fn get_entries(&self, since: Option<&str>) -> Result<RpcEntriesResult, String> {
		let response = self
			.send_command(RpcCommand::GetEntries {
				id: None,
				since: since.map(str::to_string),
			})
			.await?;
		self.get_data(response)
	}

	pub async fn get_tree(&self) -> Result<RpcTreeResult, String> {
		let response = self.send_command(RpcCommand::GetTree { id: None }).await?;
		let data: TreeDataRaw = self.get_data(response)?;
		let tree = data
			.tree
			.iter()
			.map(parse_session_tree_node)
			.collect::<Result<Vec<_>, _>>()?;
		Ok(RpcTreeResult {
			tree,
			leaf_id: data.leaf_id,
		})
	}

	pub async fn get_last_assistant_text(&self) -> Result<Option<String>, String> {
		let response = self.send_command(RpcCommand::GetLastAssistantText { id: None }).await?;
		let data: LastAssistantTextData = self.get_data(response)?;
		Ok(data.text)
	}

	pub async fn set_session_name(&self, name: &str) -> Result<(), String> {
		let response = self
			.send_command(RpcCommand::SetSessionName {
				id: None,
				name: name.to_string(),
			})
			.await?;
		Self::ensure_void(response)
	}

	pub async fn get_messages(&self) -> Result<Vec<AgentMessage>, String> {
		let response = self.send_command(RpcCommand::GetMessages { id: None }).await?;
		let data: MessagesData = self.get_data(response)?;
		Ok(data.messages)
	}

	pub async fn get_commands(&self) -> Result<Vec<RpcSlashCommand>, String> {
		let response = self.send_command(RpcCommand::GetCommands { id: None }).await?;
		let data: CommandsData = self.get_data(response)?;
		Ok(data.commands)
	}

	fn begin_event_collection(&self, timeout_ms: Option<u64>, timeout_prefix: &'static str) -> EventCollection {
		let duration = Duration::from_millis(timeout_ms.unwrap_or(DEFAULT_EVENT_TIMEOUT_MS));
		let deadline = tokio::time::Instant::now() + duration;
		let events = Arc::new(Mutex::new(Vec::new()));
		let (sender, rx) = oneshot::channel();
		let sender = Arc::new(Mutex::new(Some(sender)));
		let id = {
			let mut state = self.lock_state();
			let id = state.next_listener_id;
			state.next_listener_id = state.next_listener_id.wrapping_add(1);
			id
		};
		let listener_events = Arc::clone(&events);
		let listener_sender = Arc::clone(&sender);
		let state_weak = Arc::downgrade(&self.state);
		let listener: EventListener = Arc::new(move |event: Value| {
			let settled = event.get("type").and_then(Value::as_str) == Some("agent_settled");
			listener_events
				.lock()
				.unwrap_or_else(|poisoned| poisoned.into_inner())
				.push(event);
			if settled {
				if let Some(sender) = listener_sender
					.lock()
					.unwrap_or_else(|poisoned| poisoned.into_inner())
					.take()
				{
					let _ = sender.send(());
				}
				if let Some(state) = state_weak.upgrade() {
					let mut state = state.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
					state.listeners.retain(|(listener_id, _)| *listener_id != id);
				}
			}
		});
		self.lock_state().listeners.push((id, listener));
		let weak = Arc::downgrade(&self.state);
		let unsubscribe: Box<dyn Fn() + Send + Sync> = Box::new(move || {
			if let Some(state) = weak.upgrade() {
				let mut state = state.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
				state.listeners.retain(|(listener_id, _)| *listener_id != id);
			}
		});
		EventCollection {
			rx,
			events,
			unsubscribe,
			deadline,
			timeout_prefix,
		}
	}

	async fn finish_event_collection(&self, collection: EventCollection) -> Result<Vec<Value>, String> {
		let EventCollection {
			rx,
			events,
			unsubscribe,
			deadline,
			timeout_prefix,
		} = collection;
		let result = tokio::time::timeout_at(deadline, rx).await;
		(unsubscribe)();
		match result {
			Ok(Ok(())) => Ok(events.lock().unwrap_or_else(|poisoned| poisoned.into_inner()).clone()),
			Ok(Err(_)) | Err(_) => Err(format!("{timeout_prefix} Stderr: {}", self.get_stderr())),
		}
	}

	/// Wait for the agent to become idle (an `agent_settled` event).
	pub async fn wait_for_idle(&self, timeout_ms: Option<u64>) -> Result<(), String> {
		let collection = self.begin_event_collection(timeout_ms, "Timeout waiting for agent to become idle.");
		self.finish_event_collection(collection).await.map(|_| ())
	}

	/// Collect events until the agent becomes idle.
	pub async fn collect_events(&self, timeout_ms: Option<u64>) -> Result<Vec<Value>, String> {
		let collection = self.begin_event_collection(timeout_ms, "Timeout collecting events.");
		self.finish_event_collection(collection).await
	}

	/// Send a prompt and wait for completion, returning all events.
	pub async fn prompt_and_wait(
		&self,
		message: &str,
		images: Option<Vec<ImageContent>>,
		timeout_ms: Option<u64>,
	) -> Result<Vec<Value>, String> {
		let collection = self.begin_event_collection(timeout_ms, "Timeout collecting events.");
		if let Err(error) = self.prompt(message, images, None).await {
			collection.unsubscribe();
			return Err(error);
		}
		self.finish_event_collection(collection).await
	}
}

#[cfg(test)]
mod tests {
	use super::*;
	use crate::modes::rpc::rpc_types::error_response;

	#[tokio::test]
	async fn dispatches_responses_by_id_out_of_order() {
		let client = RpcClient::default();
		let (sender1, receiver1) = oneshot::channel();
		let (sender2, receiver2) = oneshot::channel();
		{
			let mut state = client.lock_state();
			state.started = true;
			state.pending.insert(String::from("req_1"), sender1);
			state.pending.insert(String::from("req_2"), sender2);
		}

		dispatch_line(
			&client.state,
			r#"{"type":"response","id":"req_2","command":"get_commands","success":true,"data":{"commands":[]}}"#,
		);
		dispatch_line(
			&client.state,
			r#"{"type":"response","id":"req_1","command":"abort","success":false,"error":"boom"}"#,
		);

		let response2 = receiver2.await.unwrap().unwrap();
		assert!(response2.success);
		assert_eq!(response2.id.as_deref(), Some("req_2"));
		let response1 = receiver1.await.unwrap().unwrap();
		assert!(!response1.success);
		assert_eq!(response1.error.as_deref(), Some("boom"));
		assert!(client.lock_state().pending.is_empty());
	}

	#[tokio::test]
	async fn event_listeners_ignore_non_json_and_unsubscribe() {
		let client = RpcClient::default();
		let seen = Arc::new(Mutex::new(Vec::new()));
		let seen_listener = Arc::clone(&seen);
		let unsubscribe = client.on_event(move |event| {
			seen_listener
				.lock()
				.unwrap_or_else(|poisoned| poisoned.into_inner())
				.push(event);
		});

		dispatch_line(&client.state, r#"{"type":"agent_settled"}"#);
		dispatch_line(&client.state, "not json");
		dispatch_line(&client.state, r#"{"type":"other","value":1}"#);
		assert_eq!(seen.lock().unwrap().len(), 2);
		assert_eq!(seen.lock().unwrap()[1]["value"], 1);

		unsubscribe();
		dispatch_line(&client.state, r#"{"type":"after"}"#);
		assert_eq!(seen.lock().unwrap().len(), 2);
	}

	#[test]
	fn response_errors_and_data_parsing() {
		let client = RpcClient::default();
		let response = error_response("get_state", Some(String::from("req_1")), "boom");
		let error = client.get_data::<Value>(response).unwrap_err();
		assert_eq!(error, "boom");

		let success = RpcResponse {
			id: Some(String::from("req_2")),
			response_type: String::from("response"),
			command: String::from("get_last_assistant_text"),
			success: true,
			data: Some(serde_json::json!({"text": "hello"})),
			error: None,
		};
		let data: LastAssistantTextData = client.get_data(success).unwrap();
		assert_eq!(data.text.as_deref(), Some("hello"));

		let invalid = RpcResponse {
			id: None,
			response_type: String::from("response"),
			command: String::from("get_state"),
			success: true,
			data: Some(serde_json::json!(42)),
			error: None,
		};
		assert!(client.get_data::<RpcSessionState>(invalid).is_err());
	}

	#[test]
	fn rejects_dispatched_malformed_response() {
		let client = RpcClient::default();
		let (sender, receiver) = oneshot::channel();
		client.lock_state().pending.insert(String::from("req_1"), sender);
		dispatch_line(&client.state, r#"{"type":"response","id":"req_1","success":true}"#);
		let result = receiver.blocking_recv().unwrap();
		assert!(result.is_err());
		assert!(result.unwrap_err().contains("Invalid response"));
	}
}
