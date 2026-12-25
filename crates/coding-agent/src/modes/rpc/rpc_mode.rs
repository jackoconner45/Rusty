//! Port of `packages/coding-agent/src/modes/rpc/rpc-mode.ts` with extension UI requests and
//! `extension_ui_response` routing.

use std::collections::HashMap;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};

use rusty_agent::types::QueueMode;
use serde_json::{Map, Value, json};
use tokio::io::AsyncBufReadExt;
use tokio::sync::Mutex as AsyncMutex;
use tokio::sync::mpsc::UnboundedSender;

use crate::core::agent_session::{
	AgentSession, AgentSessionEvent, ClearedQueue, ContextUsage, CycleDirection, ExecuteBashOptions,
	ForkableUserMessage, ModelCycleResult, PromptDisposition, PromptOptions, SessionStats, SteerOptions,
	StreamingBehavior as SessionStreamingBehavior,
};
use crate::core::agent_session_runtime::{AgentSessionRuntime, ForkOptions, ForkPosition, NewSessionRuntimeOptions};
use crate::core::bash_executor::BashResult;
use crate::core::compaction::CompactionResult;
use crate::core::output_guard::{flush_raw_stdout, take_over_stdout, write_raw_stdout};
use crate::core::session_manager::{SessionEntry, SessionTreeNode};
use crate::core::source_info::{SourceInfo, SourceOrigin};
use crate::modes::diagnostics_stderr::write_diagnostics_to_stderr;
use crate::modes::json_event::to_json_event;
use crate::modes::rpc::jsonl::serialize_json_line;
use crate::modes::rpc::rpc_types::{
	QueueModeName, RpcCommand, RpcResponse, RpcSessionState, RpcSlashCommand, StreamingBehavior, error_response,
	success_response,
};
use crate::utils::shell::kill_tracked_detached_children;

#[derive(Clone)]
struct RpcState {
	runtime: Arc<AsyncMutex<AgentSessionRuntime>>,
	session: Arc<std::sync::Mutex<AgentSession>>,
	extension_ui: Arc<RpcExtensionUiBridge>,
}

struct RpcExtensionUiBridge {
	pending: std::sync::Mutex<HashMap<String, std::sync::mpsc::Sender<Value>>>,
	next_id: AtomicU64,
}

impl RpcExtensionUiBridge {
	fn new() -> Self {
		Self {
			pending: std::sync::Mutex::new(HashMap::new()),
			next_id: AtomicU64::new(1),
		}
	}

	fn next_id(&self) -> String {
		format!("ext-ui-{}", self.next_id.fetch_add(1, Ordering::SeqCst))
	}

	fn output_request(&self, method: &str, mut fields: serde_json::Map<String, Value>) {
		let id = self.next_id();
		let mut map = serde_json::Map::new();
		map.insert("type".into(), Value::String("extension_ui_request".into()));
		map.insert("id".into(), Value::String(id));
		map.insert("method".into(), Value::String(method.to_string()));
		map.append(&mut fields);
		output_json(&Value::Object(map));
	}

	fn dialog(
		&self,
		method: &str,
		fields: serde_json::Map<String, Value>,
		timeout: Option<u64>,
		default: Value,
		parse: impl FnOnce(&Value) -> Value,
	) -> Value {
		let id = self.next_id();
		let (sender, receiver) = std::sync::mpsc::channel();
		self.pending
			.lock()
			.unwrap_or_else(|poisoned| poisoned.into_inner())
			.insert(id.clone(), sender);
		let mut map = serde_json::Map::new();
		map.insert("type".into(), Value::String("extension_ui_request".into()));
		map.insert("id".into(), Value::String(id.clone()));
		map.insert("method".into(), Value::String(method.to_string()));
		if let Some(timeout) = timeout {
			map.insert("timeout".into(), Value::from(timeout));
		}
		map.extend(fields);
		output_json(&Value::Object(map));
		let response = match timeout {
			Some(timeout) if timeout > 0 => receiver.recv_timeout(std::time::Duration::from_millis(timeout)).ok(),
			_ => receiver.recv().ok(),
		};
		self.pending
			.lock()
			.unwrap_or_else(|poisoned| poisoned.into_inner())
			.remove(&id);
		let response = response.unwrap_or(Value::Bool(false));
		if response.get("cancelled").and_then(Value::as_bool) == Some(true) {
			return default;
		}
		parse(&response)
	}
}

impl crate::core::extensions::ExtensionUiHost for RpcExtensionUiBridge {
	fn dispatch_ui(&self, _ext_index: usize, method: &str, args: Value) -> Result<Value, String> {
		let timeout = args
			.get("opts")
			.and_then(|opts| opts.get("timeout"))
			.and_then(Value::as_u64);
		match method {
			"select" => {
				let mut fields = serde_json::Map::new();
				fields.insert(
					"title".into(),
					args.get("title").cloned().unwrap_or(Value::String(String::new())),
				);
				fields.insert(
					"options".into(),
					args.get("options").cloned().unwrap_or(Value::Array(Vec::new())),
				);
				Ok(self.dialog("select", fields, timeout, Value::Null, |response| {
					response.get("value").cloned().unwrap_or(Value::Null)
				}))
			}
			"confirm" => {
				let mut fields = serde_json::Map::new();
				fields.insert(
					"title".into(),
					args.get("title").cloned().unwrap_or(Value::String(String::new())),
				);
				fields.insert(
					"message".into(),
					args.get("message").cloned().unwrap_or(Value::String(String::new())),
				);
				Ok(self.dialog("confirm", fields, timeout, Value::Bool(false), |response| {
					response
						.get("confirmed")
						.and_then(Value::as_bool)
						.map(Value::Bool)
						.unwrap_or(Value::Bool(false))
				}))
			}
			"input" => {
				let mut fields = serde_json::Map::new();
				fields.insert(
					"title".into(),
					args.get("title").cloned().unwrap_or(Value::String(String::new())),
				);
				if let Some(placeholder) = args.get("placeholder").filter(|value| !value.is_null()) {
					fields.insert("placeholder".into(), placeholder.clone());
				}
				Ok(self.dialog("input", fields, timeout, Value::Null, |response| {
					response.get("value").cloned().unwrap_or(Value::Null)
				}))
			}
			"editor" => {
				let mut fields = serde_json::Map::new();
				fields.insert(
					"title".into(),
					args.get("title").cloned().unwrap_or(Value::String(String::new())),
				);
				if let Some(prefill) = args.get("prefill").filter(|value| !value.is_null()) {
					fields.insert("prefill".into(), prefill.clone());
				}
				Ok(self.dialog("editor", fields, timeout, Value::Null, |response| {
					response.get("value").cloned().unwrap_or(Value::Null)
				}))
			}
			"notify" => {
				let mut fields = serde_json::Map::new();
				fields.insert(
					"message".into(),
					args.get("message").cloned().unwrap_or(Value::String(String::new())),
				);
				if let Some(notify_type) = args.get("type").and_then(Value::as_str) {
					fields.insert("notifyType".into(), Value::String(notify_type.to_string()));
				}
				self.output_request("notify", fields);
				Ok(Value::Null)
			}
			"setStatus" => {
				let mut fields = serde_json::Map::new();
				fields.insert(
					"statusKey".into(),
					args.get("key").cloned().unwrap_or(Value::String(String::new())),
				);
				fields.insert("statusText".into(), args.get("text").cloned().unwrap_or(Value::Null));
				self.output_request("setStatus", fields);
				Ok(Value::Null)
			}
			"setWidget" => {
				let content = args.get("content");
				if content.is_none() || content.is_some_and(|value| value.is_array() || value.is_null()) {
					let mut fields = serde_json::Map::new();
					fields.insert(
						"widgetKey".into(),
						args.get("key").cloned().unwrap_or(Value::String(String::new())),
					);
					fields.insert("widgetLines".into(), content.cloned().unwrap_or(Value::Null));
					if let Some(placement) = args.get("placement") {
						fields.insert("widgetPlacement".into(), placement.clone());
					}
					self.output_request("setWidget", fields);
				}
				Ok(Value::Null)
			}
			"setTitle" => {
				let mut fields = serde_json::Map::new();
				fields.insert(
					"title".into(),
					args.get("title").cloned().unwrap_or(Value::String(String::new())),
				);
				self.output_request("setTitle", fields);
				Ok(Value::Null)
			}
			"setEditorText" | "pasteToEditor" => {
				let mut fields = serde_json::Map::new();
				fields.insert(
					"text".into(),
					args.get("text").cloned().unwrap_or(Value::String(String::new())),
				);
				self.output_request("set_editor_text", fields);
				Ok(Value::Null)
			}
			"setTheme" => Ok(json!({"success": false, "error": "Theme switching not supported in RPC mode"})),
			"getEditorText" => Ok(Value::String(String::new())),
			"getAllThemes" => Ok(Value::Array(Vec::new())),
			"getTheme" => Ok(Value::Null),
			"getToolsExpanded" => Ok(Value::Bool(false)),
			"getEditorComponent" => Ok(Value::Null),
			"custom" => Ok(Value::Null),
			"onTerminalInput"
			| "setWorkingMessage"
			| "setWorkingVisible"
			| "setWorkingIndicator"
			| "setHiddenThinkingLabel"
			| "setFooter"
			| "setHeader"
			| "addAutocompleteProvider"
			| "setEditorComponent"
			| "setToolsExpanded"
			| "offTerminalInput" => Ok(Value::Null),
			_ => Ok(Value::Null),
		}
	}
}

struct RpcExtensionAction {
	method: String,
	args: Value,
	reply: tokio::sync::oneshot::Sender<Result<Value, String>>,
}

fn install_rpc_extension_host(
	session: &AgentSession,
	extension_ui: &Arc<RpcExtensionUiBridge>,
	action_tx: &tokio::sync::mpsc::UnboundedSender<RpcExtensionAction>,
) {
	session.set_extension_ui_mode(crate::core::extensions::ExtensionUiMode::Rpc, true);
	if let Some(runner) = session.extension_runner() {
		runner.set_ui_host(Some(
			Arc::clone(extension_ui) as Arc<dyn crate::core::extensions::ExtensionUiHost>
		));
	}
	let action_tx = action_tx.clone();
	session.set_extension_runtime_actions(Some(Arc::new(move |method, args| {
		let action_tx = action_tx.clone();
		let method = method.to_string();
		Box::pin(async move {
			let (reply, receiver) = tokio::sync::oneshot::channel();
			action_tx
				.send(RpcExtensionAction { method, args, reply })
				.map_err(|_| "RPC mode is closed".to_string())?;
			receiver
				.await
				.map_err(|_| "Extension runtime action was cancelled".to_string())?
		})
	})));
}

async fn handle_rpc_extension_runtime_action(action: RpcExtensionAction, state: RpcState) {
	let method = action.method;
	let args = action.args;
	let result = async {
		let mut guard = state.runtime.lock().await;
		match method.as_str() {
			"newSession" => {
				let parent_session = args
					.get("options")
					.and_then(|options| options.get("parentSession"))
					.and_then(Value::as_str)
					.map(str::to_string);
				let result = guard
					.new_session(Some(crate::core::agent_session_runtime::NewSessionRuntimeOptions {
						parent_session,
						..Default::default()
					}))
					.await
					.map_err(|error| error.to_string())?;
				Ok(json!({"cancelled": result.cancelled}))
			}
			"fork" => {
				let entry_id = args.get("entryId").and_then(Value::as_str).unwrap_or("");
				let position = args
					.get("options")
					.and_then(|options| options.get("position"))
					.and_then(Value::as_str)
					.map(|value| match value {
						"at" => crate::core::agent_session_runtime::ForkPosition::At,
						_ => crate::core::agent_session_runtime::ForkPosition::Before,
					});
				let result = guard
					.fork(
						entry_id,
						Some(crate::core::agent_session_runtime::ForkOptions {
							position,
							..Default::default()
						}),
					)
					.await
					.map_err(|error| error.to_string())?;
				Ok(json!({"cancelled": result.cancelled, "selectedText": result.selected_text}))
			}
			"navigateTree" => {
				let target_id = args.get("targetId").and_then(Value::as_str).unwrap_or("");
				let result = guard
					.session()
					.navigate_tree(target_id, None)
					.await
					.map_err(|error| error.to_string())?;
				Ok(json!({
					"cancelled": result.cancelled,
					"editorText": result.editor_text,
				}))
			}
			"switchSession" => {
				let session_path = args.get("sessionPath").and_then(Value::as_str).unwrap_or("");
				let result = guard
					.switch_session(session_path, None)
					.await
					.map_err(|error| error.to_string())?;
				Ok(json!({"cancelled": result.cancelled}))
			}
			"reload" => {
				guard.session().reload(None).await.map_err(|error| error.to_string())?;
				Ok(Value::Null)
			}
			other => Err(format!("Unsupported extension runtime action {other}")),
		}
	}
	.await;
	let _ = action.reply.send(result);
}

struct SessionSubscription {
	session: AgentSession,
	id: u64,
}

fn report_runtime_diagnostics(runtime: &mut AgentSessionRuntime) {
	let diagnostics = runtime.take_unreported_diagnostics();
	write_diagnostics_to_stderr(&diagnostics);
}

fn output(value: &impl serde::Serialize) {
	let value = serde_json::to_value(value).unwrap_or(Value::Null);
	write_raw_stdout(&serialize_json_line(&value));
}

fn output_response(response: RpcResponse) {
	output(&response);
}

fn output_json(value: &Value) {
	write_raw_stdout(&serialize_json_line(value));
}

fn current_session(state: &RpcState) -> AgentSession {
	state
		.session
		.lock()
		.unwrap_or_else(|poisoned| poisoned.into_inner())
		.clone()
}

fn subscribe_events(session: &AgentSession) -> u64 {
	session.subscribe(Box::new(move |event: AgentSessionEvent| {
		if let Ok(value) = to_json_event(&event) {
			output_json(&value);
		}
	}))
}

fn queued_disposition_name(disposition: crate::core::agent_session::QueuedInputDisposition) -> &'static str {
	match disposition {
		crate::core::agent_session::QueuedInputDisposition::Handled => "handled",
		crate::core::agent_session::QueuedInputDisposition::Queued => "queued",
	}
}

fn prompt_disposition_name(disposition: PromptDisposition) -> &'static str {
	match disposition {
		PromptDisposition::Handled => "handled",
		PromptDisposition::Queued => "queued",
		PromptDisposition::Started => "started",
	}
}

fn queue_mode_name(mode: QueueMode) -> QueueModeName {
	match mode {
		QueueMode::All => QueueModeName::All,
		QueueMode::OneAtATime => QueueModeName::OneAtATime,
	}
}

fn source_origin_name(origin: SourceOrigin) -> &'static str {
	match origin {
		SourceOrigin::Package => "package",
		SourceOrigin::TopLevel => "top-level",
	}
}

fn source_info_json(info: &SourceInfo) -> Value {
	let mut map = Map::new();
	map.insert("path".to_string(), Value::String(info.path.clone()));
	map.insert("source".to_string(), Value::String(info.source.clone()));
	map.insert("scope".to_string(), Value::String(info.scope.as_str().to_string()));
	map.insert(
		"origin".to_string(),
		Value::String(source_origin_name(info.origin).to_string()),
	);
	if let Some(base_dir) = &info.base_dir {
		map.insert("baseDir".to_string(), Value::String(base_dir.clone()));
	}
	if let Some(changelog_path) = &info.changelog_path {
		map.insert("changelogPath".to_string(), Value::String(changelog_path.clone()));
	}
	Value::Object(map)
}

fn js_number(value: f64) -> Value {
	if value.is_finite() && value.fract() == 0.0 && value.abs() <= i64::MAX as f64 {
		Value::from(value as i64)
	} else {
		Value::from(value)
	}
}

fn compaction_result_json(result: &CompactionResult) -> Value {
	let mut map = Map::new();
	map.insert("summary".to_string(), Value::String(result.summary.clone()));
	map.insert(
		"firstKeptEntryId".to_string(),
		Value::String(result.first_kept_entry_id.clone()),
	);
	map.insert("tokensBefore".to_string(), js_number(result.tokens_before));
	if let Some(estimated) = result.estimated_tokens_after {
		map.insert("estimatedTokensAfter".to_string(), js_number(estimated));
	}
	if let Some(usage) = &result.usage {
		map.insert("usage".to_string(), serde_json::to_value(usage).unwrap_or(Value::Null));
	}
	if let Some(details) = &result.details {
		map.insert("details".to_string(), details.clone());
	}
	Value::Object(map)
}

fn bash_result_json(result: &BashResult) -> Value {
	let mut map = Map::new();
	map.insert("output".to_string(), Value::String(result.output.clone()));
	if let Some(exit_code) = result.exit_code {
		map.insert("exitCode".to_string(), Value::from(exit_code));
	}
	map.insert("cancelled".to_string(), Value::Bool(result.cancelled));
	map.insert("truncated".to_string(), Value::Bool(result.truncated));
	if let Some(path) = &result.full_output_path {
		map.insert("fullOutputPath".to_string(), Value::String(path.clone()));
	}
	if let Some(error) = &result.full_output_error {
		map.insert("fullOutputError".to_string(), Value::String(error.clone()));
	}
	Value::Object(map)
}

fn context_usage_json(usage: &ContextUsage) -> Value {
	json!({
		"tokens": usage.tokens.map(js_number).unwrap_or(Value::Null),
		"contextWindow": js_number(usage.context_window),
		"percent": usage.percent.map(js_number).unwrap_or(Value::Null),
	})
}

fn session_stats_json(stats: &SessionStats) -> Value {
	let mut map = Map::new();
	if let Some(session_file) = &stats.session_file {
		map.insert("sessionFile".to_string(), Value::String(session_file.clone()));
	}
	map.insert("sessionId".to_string(), Value::String(stats.session_id.clone()));
	map.insert("userMessages".to_string(), Value::from(stats.user_messages));
	map.insert("assistantMessages".to_string(), Value::from(stats.assistant_messages));
	map.insert("toolCalls".to_string(), Value::from(stats.tool_calls));
	map.insert("toolResults".to_string(), Value::from(stats.tool_results));
	map.insert("totalMessages".to_string(), Value::from(stats.total_messages));
	map.insert(
		"tokens".to_string(),
		json!({
			"input": js_number(stats.tokens.input),
			"output": js_number(stats.tokens.output),
			"cacheRead": js_number(stats.tokens.cache_read),
			"cacheWrite": js_number(stats.tokens.cache_write),
			"total": js_number(stats.tokens.total),
		}),
	);
	map.insert("cost".to_string(), js_number(stats.cost));
	if let Some(context_usage) = &stats.context_usage {
		map.insert("contextUsage".to_string(), context_usage_json(context_usage));
	}
	Value::Object(map)
}

fn model_cycle_json(result: &ModelCycleResult) -> Value {
	let mut map = Map::new();
	map.insert(
		"model".to_string(),
		serde_json::to_value(&result.model).unwrap_or(Value::Null),
	);
	map.insert(
		"thinkingLevel".to_string(),
		serde_json::to_value(result.thinking_level).unwrap_or(Value::Null),
	);
	map.insert("isScoped".to_string(), Value::Bool(result.is_scoped));
	Value::Object(map)
}

fn tree_node_json(node: &SessionTreeNode) -> Value {
	let mut map = Map::new();
	map.insert("entry".to_string(), Value::Object(node.entry.clone()));
	map.insert(
		"children".to_string(),
		Value::Array(node.children.iter().map(tree_node_json).collect()),
	);
	if let Some(label) = &node.label {
		map.insert("label".to_string(), Value::String(label.clone()));
	}
	if let Some(timestamp) = &node.label_timestamp {
		map.insert("labelTimestamp".to_string(), Value::String(timestamp.clone()));
	}
	Value::Object(map)
}

fn forkable_message_json(message: &ForkableUserMessage) -> Value {
	json!({"entryId": message.entry_id, "text": message.text})
}

fn session_state_json(session: &AgentSession) -> Value {
	let state = RpcSessionState {
		model: session.model(),
		thinking_level: session.thinking_level(),
		is_streaming: session.is_streaming(),
		is_compacting: session.is_compacting(),
		steering_mode: queue_mode_name(session.steering_mode()),
		follow_up_mode: queue_mode_name(session.follow_up_mode()),
		session_file: session.session_file(),
		session_id: session.session_id(),
		session_name: session.session_name(),
		auto_compaction_enabled: session.auto_compaction_enabled(),
		message_count: session.messages().len(),
		pending_message_count: session.pending_message_count(),
	};
	serde_json::to_value(state).unwrap_or(Value::Null)
}

fn cleared_queue_json(queue: &ClearedQueue) -> Value {
	json!({"steering": queue.steering, "followUp": queue.follow_up})
}

fn slash_commands_json(session: &AgentSession) -> Value {
	let mut commands: Vec<RpcSlashCommand> = Vec::new();
	if let Some(runner) = session.extension_runner() {
		for command in runner.commands() {
			commands.push(RpcSlashCommand {
				name: command.name.clone(),
				description: command.description.clone(),
				source: "extension".to_string(),
				source_info: source_info_json(&command.source_info),
			});
		}
	}
	{
		let loader = session
			.resource_loader
			.lock()
			.unwrap_or_else(|poisoned| poisoned.into_inner());
		for template in loader.get_prompts().prompts {
			commands.push(RpcSlashCommand {
				name: template.name.clone(),
				description: Some(template.description.clone()),
				source: "prompt".to_string(),
				source_info: source_info_json(&template.source_info),
			});
		}
		for skill in loader.get_skills().skills {
			commands.push(RpcSlashCommand {
				name: format!("skill:{}", skill.name),
				description: Some(skill.description.clone()),
				source: "skill".to_string(),
				source_info: source_info_json(&skill.source_info),
			});
		}
	}
	serde_json::to_value(commands).unwrap_or(Value::Array(Vec::new()))
}

async fn handle_command(command: RpcCommand, state: RpcState) -> Result<Option<RpcResponse>, String> {
	let id = command.id().map(str::to_string);
	let command_name = command.command_type();
	match command {
		RpcCommand::Prompt {
			id,
			message,
			images,
			streaming_behavior,
		} => {
			let session = current_session(&state);
			let preflight_succeeded = Arc::new(AtomicBool::new(false));
			let preflight_flag = Arc::clone(&preflight_succeeded);
			let response_id = id.clone();
			let preflight = Box::new(move |disposition: PromptDisposition| {
				preflight_flag.store(true, Ordering::SeqCst);
				output_response(success_response(
					response_id.clone(),
					"prompt",
					Some(json!({"disposition": prompt_disposition_name(disposition)})),
				));
			});
			let options = PromptOptions {
				images: images.unwrap_or_default(),
				streaming_behavior: streaming_behavior.map(|behavior| match behavior {
					StreamingBehavior::Steer => SessionStreamingBehavior::Steer,
					StreamingBehavior::FollowUp => SessionStreamingBehavior::FollowUp,
				}),
				source: Some("rpc".to_string()),
				preflight_result: Some(preflight),
				expand_prompt_templates: None,
			};
			tokio::task::spawn_local(async move {
				if let Err(error) = session.prompt(&message, Some(options)).await
					&& !preflight_succeeded.load(Ordering::SeqCst)
				{
					output_response(error_response("prompt", id, error));
				}
			});
			Ok(None)
		}
		RpcCommand::Steer { id: _, message, images } => {
			let session = current_session(&state);
			let disposition = session
				.steer(
					&message,
					images,
					Some(SteerOptions {
						source: Some("rpc".to_string()),
					}),
				)
				.await?;
			Ok(Some(success_response(
				id,
				command_name,
				Some(json!({"disposition": queued_disposition_name(disposition)})),
			)))
		}
		RpcCommand::FollowUp { id: _, message, images } => {
			let session = current_session(&state);
			let disposition = session
				.follow_up(
					&message,
					images,
					Some(SteerOptions {
						source: Some("rpc".to_string()),
					}),
				)
				.await?;
			Ok(Some(success_response(
				id,
				command_name,
				Some(json!({"disposition": queued_disposition_name(disposition)})),
			)))
		}
		RpcCommand::Abort { id: _ } => {
			let session = current_session(&state);
			session.abort().await?;
			Ok(Some(success_response(id, command_name, None)))
		}
		RpcCommand::ClearQueue { id: _ } => {
			let session = current_session(&state);
			Ok(Some(success_response(
				id,
				command_name,
				Some(cleared_queue_json(&session.clear_queue())),
			)))
		}
		RpcCommand::NewSession { id: _, parent_session } => {
			let mut runtime = state.runtime.lock().await;
			let result = runtime
				.new_session(Some(NewSessionRuntimeOptions {
					parent_session: parent_session.filter(|value| !value.is_empty()),
					..Default::default()
				}))
				.await
				.map_err(|error| error.to_string())?;
			report_runtime_diagnostics(&mut runtime);
			Ok(Some(success_response(
				id,
				command_name,
				Some(json!({"cancelled": result.cancelled})),
			)))
		}
		RpcCommand::GetState { id: _ } => {
			let session = current_session(&state);
			Ok(Some(success_response(
				id,
				command_name,
				Some(session_state_json(&session)),
			)))
		}
		RpcCommand::SetModel {
			id: _,
			provider,
			model_id,
		} => {
			let session = current_session(&state);
			let models = session.model_runtime.get_available_snapshot();
			let Some(model) = models
				.into_iter()
				.find(|model| model.provider == provider && model.id == model_id)
			else {
				return Err(format!("Model not found: {provider}/{model_id}"));
			};
			session.set_model(model.clone(), None).await?;
			Ok(Some(success_response(
				id,
				command_name,
				Some(serde_json::to_value(model).unwrap_or(Value::Null)),
			)))
		}
		RpcCommand::CycleModel { id: _ } => {
			let session = current_session(&state);
			let result = session.cycle_model(CycleDirection::Forward, None).await?;
			Ok(Some(success_response(
				id,
				command_name,
				Some(match &result {
					Some(result) => model_cycle_json(result),
					None => Value::Null,
				}),
			)))
		}
		RpcCommand::GetAvailableModels { id: _ } => {
			let session = current_session(&state);
			let models = session.model_runtime.get_available_snapshot();
			Ok(Some(success_response(
				id,
				command_name,
				Some(json!({"models": serde_json::to_value(models).unwrap_or(Value::Null)})),
			)))
		}
		RpcCommand::SetThinkingLevel { id: _, level } => {
			let session = current_session(&state);
			session.set_thinking_level(level, None);
			Ok(Some(success_response(id, command_name, None)))
		}
		RpcCommand::CycleThinkingLevel { id: _ } => {
			let session = current_session(&state);
			let level = session.cycle_thinking_level(None);
			Ok(Some(success_response(
				id,
				command_name,
				Some(match level {
					Some(level) => json!({"level": serde_json::to_value(level).unwrap_or(Value::Null)}),
					None => Value::Null,
				}),
			)))
		}
		RpcCommand::GetAvailableThinkingLevels { id: _ } => {
			let session = current_session(&state);
			let levels = session.get_available_thinking_levels();
			Ok(Some(success_response(
				id,
				command_name,
				Some(
					json!({"levels": levels.iter().map(|level| serde_json::to_value(level).unwrap_or(Value::Null)).collect::<Vec<_>>()}),
				),
			)))
		}
		RpcCommand::SetSteeringMode { id: _, mode } => {
			let session = current_session(&state);
			session.set_steering_mode(match mode {
				QueueModeName::All => QueueMode::All,
				QueueModeName::OneAtATime => QueueMode::OneAtATime,
			});
			Ok(Some(success_response(id, command_name, None)))
		}
		RpcCommand::SetFollowUpMode { id: _, mode } => {
			let session = current_session(&state);
			session.set_follow_up_mode(match mode {
				QueueModeName::All => QueueMode::All,
				QueueModeName::OneAtATime => QueueMode::OneAtATime,
			});
			Ok(Some(success_response(id, command_name, None)))
		}
		RpcCommand::Compact {
			id: _,
			custom_instructions,
		} => {
			let session = current_session(&state);
			let result = session.compact(custom_instructions.as_deref()).await?;
			Ok(Some(success_response(
				id,
				command_name,
				Some(compaction_result_json(&result)),
			)))
		}
		RpcCommand::SetAutoCompaction { id: _, enabled } => {
			let session = current_session(&state);
			session.set_auto_compaction_enabled(enabled);
			Ok(Some(success_response(id, command_name, None)))
		}
		RpcCommand::SetAutoRetry { id: _, enabled } => {
			let session = current_session(&state);
			session.set_auto_retry_enabled(enabled);
			Ok(Some(success_response(id, command_name, None)))
		}
		RpcCommand::AbortRetry { id: _ } => {
			let session = current_session(&state);
			session.abort_retry();
			Ok(Some(success_response(id, command_name, None)))
		}
		RpcCommand::Bash {
			id: command_id,
			command,
			exclude_from_context,
		} => {
			let session = current_session(&state);
			let result = session.execute_bash(
				&command,
				None,
				Some(ExecuteBashOptions {
					exclude_from_context: exclude_from_context.unwrap_or(false),
					id: command_id,
					operations: None,
				}),
			)?;
			Ok(Some(success_response(
				id,
				command_name,
				Some(bash_result_json(&result)),
			)))
		}
		RpcCommand::AbortBash { id: _ } => {
			let session = current_session(&state);
			session.abort_bash();
			Ok(Some(success_response(id, command_name, None)))
		}
		RpcCommand::GetSessionStats { id: _ } => {
			let session = current_session(&state);
			let stats = session.get_session_stats();
			Ok(Some(success_response(
				id,
				command_name,
				Some(session_stats_json(&stats)),
			)))
		}
		RpcCommand::ExportHtml { id: _, output_path } => {
			let session = current_session(&state);
			let path = session.export_to_html(output_path.as_deref(), None).await?;
			Ok(Some(success_response(id, command_name, Some(json!({"path": path})))))
		}
		RpcCommand::SwitchSession { id: _, session_path } => {
			let mut runtime = state.runtime.lock().await;
			let result = runtime
				.switch_session(&session_path, None)
				.await
				.map_err(|error| error.to_string())?;
			report_runtime_diagnostics(&mut runtime);
			Ok(Some(success_response(
				id,
				command_name,
				Some(json!({"cancelled": result.cancelled})),
			)))
		}
		RpcCommand::Fork { id: _, entry_id } => {
			let mut runtime = state.runtime.lock().await;
			let result = runtime.fork(&entry_id, None).await.map_err(|error| error.to_string())?;
			report_runtime_diagnostics(&mut runtime);
			let mut map = Map::new();
			if let Some(text) = result.selected_text {
				map.insert("text".to_string(), Value::String(text));
			}
			map.insert("cancelled".to_string(), Value::Bool(result.cancelled));
			Ok(Some(success_response(id, command_name, Some(Value::Object(map)))))
		}
		RpcCommand::Clone { id: _ } => {
			let session = current_session(&state);
			let leaf_id = session
				.session_manager
				.lock()
				.unwrap_or_else(|poisoned| poisoned.into_inner())
				.get_leaf_id()
				.map(str::to_string);
			let Some(leaf_id) = leaf_id else {
				return Err("Cannot clone session: no current entry selected".to_string());
			};
			let mut runtime = state.runtime.lock().await;
			let result = runtime
				.fork(
					&leaf_id,
					Some(ForkOptions {
						position: Some(ForkPosition::At),
						with_session: None,
					}),
				)
				.await
				.map_err(|error| error.to_string())?;
			report_runtime_diagnostics(&mut runtime);
			Ok(Some(success_response(
				id,
				command_name,
				Some(json!({"cancelled": result.cancelled})),
			)))
		}
		RpcCommand::GetForkMessages { id: _ } => {
			let session = current_session(&state);
			let messages = session.get_user_messages_for_forking();
			Ok(Some(success_response(
				id,
				command_name,
				Some(json!({"messages": messages.iter().map(forkable_message_json).collect::<Vec<_>>()})),
			)))
		}
		RpcCommand::GetEntries { id: _, since } => {
			let session = current_session(&state);
			let manager = session
				.session_manager
				.lock()
				.unwrap_or_else(|poisoned| poisoned.into_inner());
			let mut entries: Vec<SessionEntry> = manager.get_entries().to_vec();
			if let Some(since) = since {
				let Some(index) = entries
					.iter()
					.position(|entry| entry.get("id").and_then(Value::as_str) == Some(since.as_str()))
				else {
					return Err(format!("Entry not found: {since}"));
				};
				entries = entries[index + 1..].to_vec();
			}
			let leaf_id = manager
				.get_leaf_id()
				.map(|id| Value::String(id.to_string()))
				.unwrap_or(Value::Null);
			Ok(Some(success_response(
				id,
				command_name,
				Some(json!({
					"entries": entries.into_iter().map(Value::Object).collect::<Vec<_>>(),
					"leafId": leaf_id,
				})),
			)))
		}
		RpcCommand::GetTree { id: _ } => {
			let session = current_session(&state);
			let manager = session
				.session_manager
				.lock()
				.unwrap_or_else(|poisoned| poisoned.into_inner());
			let tree = manager.get_tree();
			let leaf_id = manager
				.get_leaf_id()
				.map(|id| Value::String(id.to_string()))
				.unwrap_or(Value::Null);
			Ok(Some(success_response(
				id,
				command_name,
				Some(json!({
					"tree": tree.iter().map(tree_node_json).collect::<Vec<_>>(),
					"leafId": leaf_id,
				})),
			)))
		}
		RpcCommand::GetLastAssistantText { id: _ } => {
			let session = current_session(&state);
			let data = match session.get_last_assistant_text() {
				Some(text) => json!({"text": text}),
				None => json!({}),
			};
			Ok(Some(success_response(id, command_name, Some(data))))
		}
		RpcCommand::SetSessionName { id: _, name } => {
			let session = current_session(&state);
			let name = name.trim();
			if name.is_empty() {
				return Err("Session name cannot be empty".to_string());
			}
			session.set_session_name(name);
			Ok(Some(success_response(id, command_name, None)))
		}
		RpcCommand::GetMessages { id: _ } => {
			let session = current_session(&state);
			let messages = session.messages();
			Ok(Some(success_response(
				id,
				command_name,
				Some(json!({"messages": serde_json::to_value(messages).unwrap_or(Value::Null)})),
			)))
		}
		RpcCommand::GetCommands { id: _ } => {
			let session = current_session(&state);
			Ok(Some(success_response(
				id,
				command_name,
				Some(json!({"commands": slash_commands_json(&session)})),
			)))
		}
	}
}

async fn handle_input_line(line: &str, state: RpcState) {
	let value: Value = match serde_json::from_str(line) {
		Ok(value) => value,
		Err(error) => {
			output_response(error_response(
				"parse",
				None,
				format!("Failed to parse command: {error}"),
			));
			return;
		}
	};
	if value.get("type").and_then(Value::as_str) == Some("extension_ui_response") {
		let id = value.get("id").and_then(Value::as_str).map(str::to_string);
		if let Some(id) = id
			&& let Some(sender) = state
				.extension_ui
				.pending
				.lock()
				.unwrap_or_else(|poisoned| poisoned.into_inner())
				.remove(&id)
		{
			let _ = sender.send(value);
		}
		return;
	}
	let type_name = value.get("type").and_then(Value::as_str).unwrap_or("").to_string();
	let id = value.get("id").and_then(Value::as_str).map(str::to_string);
	let command: RpcCommand = match serde_json::from_value(value) {
		Ok(command) => command,
		Err(_) => {
			output_response(error_response(
				type_name.clone(),
				id,
				format!("Unknown command: {type_name}"),
			));
			return;
		}
	};
	let command_id = command.id().map(str::to_string);
	let command_name = command.command_type();
	match handle_command(command, state).await {
		Ok(Some(response)) => output_response(response),
		Ok(None) => {}
		Err(error) => output_response(error_response(command_name, command_id, error)),
	}
}

#[derive(Default)]
struct ShutdownState {
	started: bool,
	code: Option<i32>,
	skip_flush: bool,
}

#[cfg(unix)]
fn spawn_rpc_signal_task(
	sender: UnboundedSender<()>,
	shutdown: Arc<std::sync::Mutex<ShutdownState>>,
) -> Option<tokio::task::JoinHandle<()>> {
	use tokio::signal::unix::{Signal, SignalKind, signal};

	let terminate: Option<Signal> = signal(SignalKind::terminate()).ok();
	let hangup: Option<Signal> = signal(SignalKind::hangup()).ok();
	if terminate.is_none() && hangup.is_none() {
		return None;
	}
	Some(tokio::spawn(async move {
		let mut terminate = terminate;
		let mut hangup = hangup;
		let mut signal_count = 0usize;
		loop {
			let code = tokio::select! {
				_ = async {
					match terminate.as_mut() {
						Some(signal) => {
							signal.recv().await;
						}
						None => std::future::pending::<()>().await,
					}
				} => 143,
				_ = async {
					match hangup.as_mut() {
						Some(signal) => {
							signal.recv().await;
						}
						None => std::future::pending::<()>().await,
					}
				} => 129,
			};
			signal_count += 1;
			kill_tracked_detached_children();
			let mut state = shutdown.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
			if !state.started {
				state.started = true;
				state.code = Some(code);
				state.skip_flush = code == 143;
				drop(state);
				let _ = sender.send(());
			} else if signal_count > 1 {
				drop(state);
				// A repeated signal during shutdown exits at once with that signal's code.
				std::process::exit(code);
			}
		}
	}))
}

#[cfg(not(unix))]
fn spawn_rpc_signal_task(
	_sender: UnboundedSender<()>,
	_shutdown: Arc<std::sync::Mutex<ShutdownState>>,
) -> Option<tokio::task::JoinHandle<()>> {
	None
}

/// Run RPC mode until stdin closes or a termination signal arrives.
pub async fn run_rpc_mode(runtime: AgentSessionRuntime) -> i32 {
	take_over_stdout();
	let initial_session = runtime.session().clone();
	let subscription = Arc::new(std::sync::Mutex::new(Some(SessionSubscription {
		session: initial_session.clone(),
		id: subscribe_events(&initial_session),
	})));
	let session_slot = Arc::new(std::sync::Mutex::new(initial_session.clone()));
	#[allow(clippy::arc_with_non_send_sync)]
	let runtime = Arc::new(AsyncMutex::new(runtime));
	let extension_ui = Arc::new(RpcExtensionUiBridge::new());
	let (action_tx, mut action_rx) = tokio::sync::mpsc::unbounded_channel::<RpcExtensionAction>();
	let subscription_for_rebind = Arc::clone(&subscription);
	let session_for_rebind = Arc::clone(&session_slot);
	let ui_for_rebind = Arc::clone(&extension_ui);
	let actions_for_rebind = action_tx.clone();
	{
		let mut guard = runtime.lock().await;
		guard.set_rebind_session(Some(Arc::new(move |new_session| {
			let subscription = Arc::clone(&subscription_for_rebind);
			let session_slot = Arc::clone(&session_for_rebind);
			let extension_ui = Arc::clone(&ui_for_rebind);
			let action_tx = actions_for_rebind.clone();
			Box::pin(async move {
				if let Some(previous) = subscription
					.lock()
					.unwrap_or_else(|poisoned| poisoned.into_inner())
					.take()
				{
					previous.session.unsubscribe(previous.id);
				}
				let id = subscribe_events(&new_session);
				install_rpc_extension_host(&new_session, &extension_ui, &action_tx);
				*subscription.lock().unwrap_or_else(|poisoned| poisoned.into_inner()) = Some(SessionSubscription {
					session: new_session.clone(),
					id,
				});
				*session_slot.lock().unwrap_or_else(|poisoned| poisoned.into_inner()) = new_session;
				Ok(())
			})
		})));
	}
	// RPC state is shared only by LocalSet tasks (and the rebind callback alias is Arc-based).
	#[allow(clippy::arc_with_non_send_sync)]
	let state = RpcState {
		runtime: Arc::clone(&runtime),
		session: session_slot,
		extension_ui: Arc::clone(&extension_ui),
	};
	install_rpc_extension_host(&initial_session, &extension_ui, &action_tx);
	if let Some(runner) = initial_session.extension_runner() {
		if runner.has_handlers("session_start") {
			let runner = Arc::clone(&runner);
			tokio::task::spawn_local(async move {
				let _ = runner
					.emit_event(&json!({"type": "session_start", "reason": "startup"}))
					.await;
			});
		}
		if runner.has_handlers("resources_discover") {
			let runner = Arc::clone(&runner);
			let cwd = initial_session.cwd();
			let session = initial_session.clone();
			tokio::task::spawn_local(async move {
				let resources = runner.discover_resources(&cwd, "startup").await;
				if !resources.is_empty() {
					let _ = session.apply_discovered_resources(resources);
				}
			});
		}
	}

	let shutdown = Arc::new(std::sync::Mutex::new(ShutdownState::default()));
	let (signal_sender, mut signal_receiver) = tokio::sync::mpsc::unbounded_channel::<()>();
	let _signal_sender = signal_sender.clone();
	let signal_task = spawn_rpc_signal_task(signal_sender, Arc::clone(&shutdown));

	let mut reader = tokio::io::BufReader::new(tokio::io::stdin()).lines();
	loop {
		tokio::select! {
			next = reader.next_line() => match next {
				Ok(Some(line)) => {
					let state = state.clone();
					tokio::task::spawn_local(async move {
						handle_input_line(&line, state).await;
					});
				}
				Ok(None) | Err(_) => {
					let mut shutdown_state = shutdown.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
					if !shutdown_state.started {
						shutdown_state.started = true;
						shutdown_state.code = Some(0);
					}
					break;
				}
			},
			action = action_rx.recv() => {
				if let Some(action) = action {
					let state = state.clone();
					tokio::task::spawn_local(async move {
						handle_rpc_extension_runtime_action(action, state).await;
					});
				}
			}
			_ = signal_receiver.recv() => break,
		}
	}
	drop(reader);

	let (exit_code, skip_flush) = {
		let state = shutdown.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
		(state.code.unwrap_or(0), state.skip_flush)
	};
	if let Some(subscription) = subscription
		.lock()
		.unwrap_or_else(|poisoned| poisoned.into_inner())
		.take()
	{
		subscription.session.unsubscribe(subscription.id);
	}
	{
		let mut runtime = state.runtime.lock().await;
		runtime.dispose().await;
	}
	kill_tracked_detached_children();
	if !skip_flush {
		flush_raw_stdout().await;
	}
	if let Some(task) = signal_task {
		task.abort();
	}
	exit_code
}
