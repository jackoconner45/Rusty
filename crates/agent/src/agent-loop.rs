//! Port of `packages/agent/src/agent-loop.ts`: the agent loop that works with `AgentMessage` throughout and
//! transforms to `Message` only at the LLM call boundary.

use std::sync::Arc;
use std::time::Instant;

use futures::future::join_all;
use rusty_ai::types::{
	AssistantMessage, ClientAttribution, ClientIdentity, ContentBlock, Context, JsonValue, Message, SystemMessage,
	ToolCall, ToolResultMessage,
};
use rusty_ai::utils::transcript::{
	ToolStateChanges, get_current_tools, get_tool_state_changes, normalize_context, to_tool_declaration,
};
use rusty_schema::value::Value as SchemaValue;
use tokio_util::sync::CancellationToken;

use crate::stream_fn::get_default_stream_fn;
use crate::types::*;

/// Request identity of agent loops: Rusty's attribution with `client: "rusty-agent-core"`.
pub fn default_agent_identity() -> ClientIdentity {
	ClientIdentity {
		attribution: Some(Some(ClientAttribution {
			name: "rusty".into(),
			url: "https://rusty.dev".into(),
			categories: None,
		})),
		client: Some("rusty-agent-core".into()),
		..ClientIdentity::default()
	}
}

static DEFAULT_IDENTITY: std::sync::OnceLock<ClientIdentity> = std::sync::OnceLock::new();

/// The default identity, initialized on first use.
pub fn default_agent_identity_value() -> &'static ClientIdentity {
	DEFAULT_IDENTITY.get_or_init(default_agent_identity)
}

pub type AgentEventSink = Arc<dyn Fn(AgentEvent) -> BoxFuture<()> + Send + Sync>;

/// Start an agent loop with a new prompt message, returning the messages when the run ends.
pub async fn agent_loop(
	prompts: Vec<AgentMessage>,
	context: AgentContext,
	config: AgentLoopConfig,
	signal: Option<CancellationToken>,
	stream_fn: Option<StreamFn>,
) -> Vec<AgentMessage> {
	run_agent_loop(
		prompts,
		context,
		config,
		Arc::new(|_| Box::pin(async {})),
		signal,
		stream_fn,
	)
	.await
}

/// Continue an agent loop from the current context without adding a new message.
pub async fn agent_loop_continue(
	context: AgentContext,
	config: AgentLoopConfig,
	signal: Option<CancellationToken>,
	stream_fn: Option<StreamFn>,
) -> Vec<AgentMessage> {
	run_agent_loop_continue(context, config, Arc::new(|_| Box::pin(async {})), signal, stream_fn).await
}

pub async fn run_agent_loop(
	prompts: Vec<AgentMessage>,
	context: AgentContext,
	config: AgentLoopConfig,
	emit_sink: AgentEventSink,
	signal: Option<CancellationToken>,
	stream_fn: Option<StreamFn>,
) -> Vec<AgentMessage> {
	let initial_messages = declare_tool_changes(&context, prompts);
	let new_messages: Vec<AgentMessage> = initial_messages.clone();
	let mut messages = context.messages.clone();
	messages.extend(initial_messages.iter().cloned());
	let current_context = AgentContext {
		messages,
		tools: context.tools.clone(),
	};

	emit_sink(AgentEvent::AgentStart).await;
	emit_sink(AgentEvent::TurnStart).await;
	for message in &initial_messages {
		emit_sink(AgentEvent::MessageStart {
			message: message.clone(),
		})
		.await;
		emit_sink(AgentEvent::MessageEnd {
			message: message.clone(),
		})
		.await;
	}

	let stream = stream_fn.unwrap_or_else(get_default_stream_fn);
	run_loop(current_context, new_messages, config, signal, emit_sink, stream).await
}

pub async fn run_agent_loop_continue(
	context: AgentContext,
	config: AgentLoopConfig,
	emit_sink: AgentEventSink,
	signal: Option<CancellationToken>,
	stream_fn: Option<StreamFn>,
) -> Vec<AgentMessage> {
	if context.messages.is_empty() {
		panic!("Cannot continue: no messages in context");
	}
	if matches!(context.messages.last(), Some(Message::Assistant(_))) {
		panic!("Cannot continue from message role: assistant");
	}
	let new_messages: Vec<AgentMessage> = Vec::new();

	emit_sink(AgentEvent::AgentStart).await;
	emit_sink(AgentEvent::TurnStart).await;

	let stream = stream_fn.unwrap_or_else(get_default_stream_fn);
	run_loop(context, new_messages, config, signal, emit_sink, stream).await
}

fn is_aborted(signal: &Option<CancellationToken>) -> bool {
	signal.as_ref().is_some_and(CancellationToken::is_cancelled)
}

async fn wait_for_cancel(signal: &Option<CancellationToken>) {
	match signal {
		Some(token) => token.cancelled().await,
		None => std::future::pending().await,
	}
}

/// Main loop logic shared by `agent_loop` and `agent_loop_continue`.
async fn run_loop(
	initial_context: AgentContext,
	mut new_messages: Vec<AgentMessage>,
	initial_config: AgentLoopConfig,
	signal: Option<CancellationToken>,
	emit_sink: AgentEventSink,
	stream_function: StreamFn,
) -> Vec<AgentMessage> {
	let mut current_context = initial_context;
	let mut config = initial_config;
	let mut last_completed_turn: Option<AgentTurnContext> = None;
	let mut explicit_continuation = false;
	// Check for steering messages at start (user may have typed while waiting).
	let mut pending_messages: Vec<AgentMessage> = match &config.get_steering_messages {
		Some(source) => source().await,
		None => Vec::new(),
	};

	'outer: loop {
		let mut has_more_tool_calls = true;

		while has_more_tool_calls || !pending_messages.is_empty() {
			let mut prepared_messages: Vec<AgentMessage> = Vec::new();
			if let Some(turn) = &last_completed_turn {
				if let Some(prepare) = &config.prepare_next_turn
					&& let Some(snapshot) = prepare(turn.clone()).await
				{
					if let Some(context) = snapshot.context {
						current_context = context;
					}
					prepared_messages = snapshot.messages.unwrap_or_default();
					if let Some(model) = snapshot.model {
						config.model = model;
					}
					if let Some(level) = snapshot.thinking_level {
						config.reasoning = if level == ThinkingLevel::Off { None } else { Some(level) };
					}
				}
				// Preparation can be long-running; pick up steering queued while it ran.
				if pending_messages.is_empty()
					&& let Some(source) = &config.get_steering_messages
				{
					pending_messages = source().await;
				}
				emit_sink(AgentEvent::TurnStart).await;
			}

			// Process prepared and queued messages before the next assistant response.
			let mut pending: Vec<AgentMessage> = prepared_messages;
			pending.append(&mut pending_messages);
			for message in declare_tool_changes(&current_context, pending) {
				emit_sink(AgentEvent::MessageStart {
					message: message.clone(),
				})
				.await;
				emit_sink(AgentEvent::MessageEnd {
					message: message.clone(),
				})
				.await;
				current_context.messages.push(message.clone());
				new_messages.push(message);
			}
			pending_messages.clear();

			if let Some(prepare) = &config.prepare_request {
				let update = prepare(
					PrepareRequestContext {
						context: current_context.clone(),
						model: config.model.clone(),
						thinking_level: config.reasoning.unwrap_or(ThinkingLevel::Off),
					},
					signal.clone(),
				)
				.await;
				if let Some(update) = update {
					if let Some(context) = update.context {
						current_context = context;
					}
					if let Some(model) = update.model {
						config.model = model;
					}
					if let Some(level) = update.thinking_level {
						config.reasoning = if level == ThinkingLevel::Off { None } else { Some(level) };
					}
				}
			}

			let message =
				stream_assistant_response(&mut current_context, &config, &signal, &emit_sink, &stream_function).await;
			new_messages.push(Message::Assistant(message.clone()));

			if message.stop_reason == rusty_ai::types::StopReason::Error
				|| message.stop_reason == rusty_ai::types::StopReason::Aborted
			{
				let turn = AgentTurnContext {
					message,
					tool_results: Vec::new(),
					context: current_context.clone(),
					new_messages: new_messages.clone(),
				};
				if let Some(finish) = &config.finish_turn {
					finish(turn.clone(), signal.clone()).await;
				}
				emit_sink(AgentEvent::TurnEnd {
					message: Message::Assistant(turn.message),
					tool_results: Vec::new(),
				})
				.await;
				emit_sink(AgentEvent::AgentEnd {
					messages: new_messages.clone(),
				})
				.await;
				return new_messages;
			}

			let tool_calls: Vec<ToolCall> = message
				.content
				.iter()
				.filter_map(|block| block.as_tool_call().cloned())
				.collect();

			let mut tool_results: Vec<ToolResultMessage> = Vec::new();
			has_more_tool_calls = false;
			if !tool_calls.is_empty() {
				let executed = if message.stop_reason == rusty_ai::types::StopReason::Length {
					fail_tool_calls_from_truncated_message(&tool_calls, &emit_sink).await
				} else {
					execute_tool_calls(&current_context, &message, &config, &signal, &emit_sink).await
				};
				tool_results.extend(executed.messages.clone());
				has_more_tool_calls = !executed.terminate;

				for result in &tool_results {
					current_context.messages.push(Message::ToolResult(result.clone()));
					new_messages.push(Message::ToolResult(result.clone()));
				}
			}

			let turn = AgentTurnContext {
				message: message.clone(),
				tool_results: tool_results.clone(),
				context: current_context.clone(),
				new_messages: new_messages.clone(),
			};
			last_completed_turn = Some(turn.clone());
			let decision = match &config.finish_turn {
				Some(finish) => finish(turn.clone(), signal.clone()).await,
				None => None,
			};
			emit_sink(AgentEvent::TurnEnd {
				message: Message::Assistant(message),
				tool_results,
			})
			.await;

			if decision == Some(AgentTurnDecision::End) {
				emit_sink(AgentEvent::AgentEnd {
					messages: new_messages.clone(),
				})
				.await;
				return new_messages;
			}

			explicit_continuation = decision == Some(AgentTurnDecision::Continue);
			pending_messages = match &config.get_steering_messages {
				Some(source) => source().await,
				None => Vec::new(),
			};
			if has_more_tool_calls || !pending_messages.is_empty() {
				explicit_continuation = false;
			}
		}

		// Agent would stop here. Check for follow-up messages.
		let follow_up_messages = match &config.get_follow_up_messages {
			Some(source) => source().await,
			None => Vec::new(),
		};
		if !follow_up_messages.is_empty() {
			explicit_continuation = false;
			pending_messages = follow_up_messages;
			continue 'outer;
		}

		if explicit_continuation {
			explicit_continuation = false;
			continue 'outer;
		}

		break;
	}

	emit_sink(AgentEvent::AgentEnd {
		messages: new_messages.clone(),
	})
	.await;
	new_messages
}

/// Declare tool loadout changes to the model.
fn declare_tool_changes(context: &AgentContext, pending_messages: Vec<AgentMessage>) -> Vec<AgentMessage> {
	let system_index = pending_messages
		.iter()
		.rposition(|message| matches!(message, Message::System(_)));
	let pending_system = system_index.and_then(|index| match &pending_messages[index] {
		Message::System(system) => Some(system.clone()),
		_ => None,
	});
	let baseline: Vec<AgentMessage> = match (&pending_system, system_index) {
		(Some(pending), Some(index)) => pending_messages
			.iter()
			.enumerate()
			.map(|(i, message)| {
				if i == index {
					Message::System(with_tool_changes(pending, &no_changes()))
				} else {
					message.clone()
				}
			})
			.collect(),
		_ => pending_messages.clone(),
	};
	let mut all_messages = context.messages.clone();
	all_messages.extend(baseline.iter().cloned());
	let current: Vec<rusty_ai::types::Tool> = context.tools.iter().map(to_declaration).collect();
	let changes = get_tool_state_changes(&get_current_tools(&all_messages), &current);
	let unchanged = changes.tools_added.is_empty() && changes.tools_removed.is_empty();

	if let (Some(pending), Some(index)) = (&pending_system, system_index) {
		let declares_none = pending.tools_added.as_ref().is_none_or(|tools| tools.is_empty())
			&& pending.tools_removed.as_ref().is_none_or(|tools| tools.is_empty());
		if unchanged && declares_none {
			return pending_messages;
		}
		return baseline
			.into_iter()
			.enumerate()
			.map(|(i, message)| {
				if i == index {
					Message::System(with_tool_changes(pending, &changes))
				} else {
					message
				}
			})
			.collect();
	}
	if unchanged {
		return pending_messages;
	}
	let update = with_tool_changes(
		&SystemMessage {
			content: rusty_ai::types::MessageContent::Text(String::new()),
			timestamp: now_ms(),
			..SystemMessage::default()
		},
		&changes,
	);
	let insert_index = pending_messages
		.iter()
		.position(|message| !matches!(message, Message::System(_)))
		.unwrap_or(pending_messages.len());
	let mut result = pending_messages;
	result.insert(insert_index, Message::System(update));
	result
}

fn no_changes() -> ToolStateChanges {
	ToolStateChanges {
		tools_added: Vec::new(),
		tools_removed: Vec::new(),
	}
}

/// Copy a system message with its tool fields replaced by `changes`; empty lists omit the field.
fn with_tool_changes(message: &SystemMessage, changes: &ToolStateChanges) -> SystemMessage {
	let mut copy = message.clone();
	copy.tools_added = (!changes.tools_added.is_empty()).then(|| changes.tools_added.clone());
	copy.tools_removed = (!changes.tools_removed.is_empty()).then(|| changes.tools_removed.clone());
	copy
}

/// The `Tool` declaration of an agent tool, as the transcript announces it.
pub fn to_declaration(tool: &Arc<dyn AgentTool>) -> rusty_ai::types::Tool {
	let mut declaration = rusty_ai::types::Tool {
		name: tool.name().to_owned(),
		description: tool.description().to_owned(),
		parameters: tool.parameters().clone(),
		constrained_sampling: tool.constrained_sampling(),
	};
	declaration = to_tool_declaration(&declaration);
	declaration
}

/// Stream an assistant response from the LLM.
async fn stream_assistant_response(
	context: &mut AgentContext,
	config: &AgentLoopConfig,
	signal: &Option<CancellationToken>,
	emit_sink: &AgentEventSink,
	stream_function: &StreamFn,
) -> AssistantMessage {
	let mut messages = context.messages.clone();
	if let Some(transform) = &config.transform_context {
		messages = transform(messages, signal.clone()).await;
	}
	let llm_messages = (config.convert_to_llm)(messages).await;

	let llm_context = normalize_context(&Context {
		messages: llm_messages,
		system_prompt: None,
		tools: None,
	});

	let resolved_api_key = match &config.get_api_key {
		Some(get_api_key) => get_api_key(config.model.provider.clone())
			.await
			.or_else(|| config.api_key.clone()),
		None => config.api_key.clone(),
	};

	let mut options = stream_options(config, resolved_api_key);
	options.stream.cancel = signal.clone();
	options.stream.identity = rusty_ai::utils::identity::merge_client_identity(&[
		Some(default_agent_identity_value()),
		config.identity.as_ref(),
	]);

	let mut response = stream_function.stream(config.model.clone(), llm_context, options).await;

	let mut partial_message: Option<AssistantMessage> = None;
	let mut added_partial = false;
	let mut aborted = false;

	loop {
		if is_aborted(signal) {
			aborted = true;
			break;
		}
		let mut next_event = None;
		if signal.is_some() {
			tokio::select! {
				biased;
				_ = wait_for_cancel(signal) => {
					aborted = true;
				}
				event = response.next() => {
					next_event = event;
				}
			}
		} else {
			next_event = response.next().await;
		}
		if aborted {
			break;
		}
		let Some(event) = next_event else {
			break;
		};
		match &event {
			rusty_ai::types::AssistantMessageEvent::Start { partial } => {
				partial_message = Some(partial.clone());
				context.messages.push(Message::Assistant(partial.clone()));
				added_partial = true;
				emit_sink(AgentEvent::MessageStart {
					message: Message::Assistant(partial.clone()),
				})
				.await;
			}
			rusty_ai::types::AssistantMessageEvent::TextStart { partial, .. }
			| rusty_ai::types::AssistantMessageEvent::TextDelta { partial, .. }
			| rusty_ai::types::AssistantMessageEvent::TextEnd { partial, .. }
			| rusty_ai::types::AssistantMessageEvent::ThinkingStart { partial, .. }
			| rusty_ai::types::AssistantMessageEvent::ThinkingDelta { partial, .. }
			| rusty_ai::types::AssistantMessageEvent::ThinkingEnd { partial, .. }
			| rusty_ai::types::AssistantMessageEvent::ToolcallStart { partial, .. }
			| rusty_ai::types::AssistantMessageEvent::ToolcallDelta { partial, .. }
			| rusty_ai::types::AssistantMessageEvent::ToolcallEnd { partial, .. } => {
				if partial_message.is_some() {
					partial_message = Some(partial.clone());
					if let Some(last) = context.messages.last_mut() {
						*last = Message::Assistant(partial.clone());
					}
					emit_sink(AgentEvent::MessageUpdate {
						message: Message::Assistant(partial.clone()),
						assistant_message_event: event.clone(),
					})
					.await;
				}
			}
			rusty_ai::types::AssistantMessageEvent::Done { .. }
			| rusty_ai::types::AssistantMessageEvent::Error { .. } => break,
		}
	}

	// Record the requested level, whichever stream function answered.
	let mut final_message = if aborted {
		let mut message = partial_message.clone().unwrap_or_else(|| AssistantMessage {
			content: Vec::new(),
			api: config.model.api.clone(),
			provider: config.model.provider.clone(),
			model: config.model.id.clone(),
			usage: rusty_ai::types::Usage::zero(),
			stop_reason: rusty_ai::types::StopReason::Pending,
			error_message: None,
			timestamp: rusty_ai::utils::diagnostics::now_ms(),
			..AssistantMessage::default()
		});
		message.stop_reason = rusty_ai::types::StopReason::Aborted;
		message.error_message = Some("Request was aborted".to_string());
		message.timestamp = rusty_ai::utils::diagnostics::now_ms();
		message
	} else {
		response.result().await
	};
	final_message.thinking_level = Some(requested_thinking_level(config));
	if added_partial {
		if let Some(last) = context.messages.last_mut() {
			*last = Message::Assistant(final_message.clone());
		}
	} else {
		context.messages.push(Message::Assistant(final_message.clone()));
		emit_sink(AgentEvent::MessageStart {
			message: Message::Assistant(final_message.clone()),
		})
		.await;
	}
	emit_sink(AgentEvent::MessageEnd {
		message: Message::Assistant(final_message.clone()),
	})
	.await;
	final_message
}

/// Fail all tool calls from an assistant message truncated by the output token limit.
async fn fail_tool_calls_from_truncated_message(
	tool_calls: &[ToolCall],
	emit_sink: &AgentEventSink,
) -> ExecutedToolCallBatch {
	let mut messages = Vec::new();
	for tool_call in tool_calls {
		emit_sink(AgentEvent::ToolExecutionStart {
			tool_call_id: tool_call.id.clone(),
			tool_name: tool_call.name.clone(),
			args: JsonValue::Object(tool_call.arguments.clone()),
		})
		.await;
		let finalized = FinalizedToolCallOutcome {
			tool_call: tool_call.clone(),
			result: create_error_tool_result(format!(
				"Tool call \"{}\" was not executed: the response hit the output token limit, so its arguments may be truncated. Re-issue the tool call with complete arguments.",
				tool_call.name
			)),
			is_error: true,
			duration_ms: None,
		};
		emit_tool_execution_end(&finalized, emit_sink).await;
		let message = create_tool_result_message(&finalized);
		emit_tool_result_message(&message, emit_sink).await;
		messages.push(message);
	}
	ExecutedToolCallBatch {
		messages,
		terminate: false,
	}
}

struct ExecutedToolCallBatch {
	messages: Vec<ToolResultMessage>,
	terminate: bool,
}

#[derive(Clone)]
struct PreparedToolCall {
	tool_call: ToolCall,
	tool: Arc<dyn AgentTool>,
	args: JsonValue,
}

struct ImmediateToolCallOutcome {
	result: AgentToolResult,
	is_error: bool,
}

struct ExecutedToolCallOutcome {
	result: AgentToolResult,
	is_error: bool,
	duration_ms: i64,
}

#[derive(Clone, Debug)]
pub struct FinalizedToolCallOutcome {
	pub tool_call: ToolCall,
	pub result: AgentToolResult,
	pub is_error: bool,
	pub duration_ms: Option<i64>,
}

enum Preparation {
	Prepared(PreparedToolCall),
	Immediate(ImmediateToolCallOutcome),
}

/// Execute tool calls from an assistant message.
async fn execute_tool_calls(
	current_context: &AgentContext,
	assistant_message: &AssistantMessage,
	config: &AgentLoopConfig,
	signal: &Option<CancellationToken>,
	emit_sink: &AgentEventSink,
) -> ExecutedToolCallBatch {
	let tool_calls: Vec<ToolCall> = assistant_message
		.content
		.iter()
		.filter_map(|block| block.as_tool_call().cloned())
		.collect();
	let has_sequential_tool_call = tool_calls.iter().any(|call| {
		current_context
			.tools
			.iter()
			.find(|tool| tool.name() == call.name)
			.and_then(|tool| tool.execution_mode())
			== Some(ToolExecutionMode::Sequential)
	});
	if config.tool_execution == ToolExecutionMode::Sequential || has_sequential_tool_call {
		execute_tool_calls_sequential(
			current_context,
			assistant_message,
			tool_calls,
			config,
			signal,
			emit_sink,
		)
		.await
	} else {
		execute_tool_calls_parallel(
			current_context,
			assistant_message,
			tool_calls,
			config,
			signal,
			emit_sink,
		)
		.await
	}
}

async fn execute_tool_calls_sequential(
	current_context: &AgentContext,
	assistant_message: &AssistantMessage,
	tool_calls: Vec<ToolCall>,
	config: &AgentLoopConfig,
	signal: &Option<CancellationToken>,
	emit_sink: &AgentEventSink,
) -> ExecutedToolCallBatch {
	let mut finalized_calls: Vec<FinalizedToolCallOutcome> = Vec::new();
	let mut messages: Vec<ToolResultMessage> = Vec::new();

	for tool_call in tool_calls {
		emit_sink(AgentEvent::ToolExecutionStart {
			tool_call_id: tool_call.id.clone(),
			tool_name: tool_call.name.clone(),
			args: JsonValue::Object(tool_call.arguments.clone()),
		})
		.await;

		let preparation = prepare_tool_call(current_context, assistant_message, &tool_call, config, signal).await;
		let finalized = match preparation {
			Preparation::Immediate(immediate) => FinalizedToolCallOutcome {
				tool_call: tool_call.clone(),
				result: immediate.result,
				is_error: immediate.is_error,
				duration_ms: None,
			},
			Preparation::Prepared(prepared) => {
				let on_update = tool_update_sink(&tool_call, emit_sink);
				let executed = execute_prepared_tool_call(&prepared, signal, on_update).await;
				finalize_executed_tool_call(current_context, assistant_message, &prepared, executed, config, signal)
					.await
			}
		};

		emit_tool_execution_end(&finalized, emit_sink).await;
		let message = create_tool_result_message(&finalized);
		emit_tool_result_message(&message, emit_sink).await;
		finalized_calls.push(finalized);
		messages.push(message);
	}

	ExecutedToolCallBatch {
		terminate: should_terminate_tool_batch(&finalized_calls),
		messages,
	}
}

async fn execute_tool_calls_parallel(
	current_context: &AgentContext,
	assistant_message: &AssistantMessage,
	tool_calls: Vec<ToolCall>,
	config: &AgentLoopConfig,
	signal: &Option<CancellationToken>,
	emit_sink: &AgentEventSink,
) -> ExecutedToolCallBatch {
	let mut slots: Vec<Option<FinalizedToolCallOutcome>> = vec![None; tool_calls.len()];
	let mut tasks: Vec<(usize, BoxFuture<FinalizedToolCallOutcome>)> = Vec::new();

	for (index, tool_call) in tool_calls.into_iter().enumerate() {
		emit_sink(AgentEvent::ToolExecutionStart {
			tool_call_id: tool_call.id.clone(),
			tool_name: tool_call.name.clone(),
			args: JsonValue::Object(tool_call.arguments.clone()),
		})
		.await;

		let preparation = prepare_tool_call(current_context, assistant_message, &tool_call, config, signal).await;
		match preparation {
			Preparation::Immediate(immediate_outcome) => {
				let finalized = FinalizedToolCallOutcome {
					tool_call: tool_call.clone(),
					result: immediate_outcome.result,
					is_error: immediate_outcome.is_error,
					duration_ms: None,
				};
				emit_tool_execution_end(&finalized, emit_sink).await;
				slots[index] = Some(finalized);
			}
			Preparation::Prepared(prepared) => {
				let context = current_context.clone();
				let assistant = assistant_message.clone();
				let config = config.clone();
				let signal = signal.clone();
				let sink = emit_sink.clone();
				tasks.push((
					index,
					Box::pin(async move {
						if is_aborted(&signal) {
							let finalized = FinalizedToolCallOutcome {
								tool_call: prepared.tool_call.clone(),
								result: create_error_tool_result("Operation aborted"),
								is_error: true,
								duration_ms: None,
							};
							emit_tool_execution_end(&finalized, &sink).await;
							return finalized;
						}
						let on_update = tool_update_sink(&prepared.tool_call, &sink);
						let executed = execute_prepared_tool_call(&prepared, &signal, on_update).await;
						let finalized =
							finalize_executed_tool_call(&context, &assistant, &prepared, executed, &config, &signal)
								.await;
						emit_tool_execution_end(&finalized, &sink).await;
						finalized
					}),
				));
			}
		}
	}

	let joined = join_all(
		tasks
			.into_iter()
			.map(|(index, task)| async move { (index, task.await) }),
	)
	.await;
	for (index, finalized) in joined {
		slots[index] = Some(finalized);
	}

	let finalized_calls: Vec<FinalizedToolCallOutcome> = slots.into_iter().flatten().collect();
	let mut messages: Vec<ToolResultMessage> = Vec::new();
	for finalized in &finalized_calls {
		let message = create_tool_result_message(finalized);
		emit_tool_result_message(&message, emit_sink).await;
		messages.push(message);
	}

	ExecutedToolCallBatch {
		terminate: should_terminate_tool_batch(&finalized_calls),
		messages,
	}
}

fn should_terminate_tool_batch(finalized_calls: &[FinalizedToolCallOutcome]) -> bool {
	!finalized_calls.is_empty() && finalized_calls.iter().all(|call| call.result.terminate == Some(true))
}

/// The `beforeToolCall` and `afterToolCall` hooks of `AgentLoopConfig`, and its `missingToolError`.
#[derive(Clone, Default)]
pub struct ToolCallHooks {
	pub before_tool_call: Option<BeforeToolCall>,
	pub after_tool_call: Option<AfterToolCall>,
	pub missing_tool_error: Option<MissingToolError>,
}

impl From<&AgentLoopConfig> for ToolCallHooks {
	fn from(config: &AgentLoopConfig) -> Self {
		ToolCallHooks {
			before_tool_call: config.before_tool_call.clone(),
			after_tool_call: config.after_tool_call.clone(),
			missing_tool_error: config.missing_tool_error.clone(),
		}
	}
}

async fn prepare_tool_call(
	current_context: &AgentContext,
	assistant_message: &AssistantMessage,
	tool_call: &ToolCall,
	config: &impl ToolCallHooksSource,
	signal: &Option<CancellationToken>,
) -> Preparation {
	prepare_tool_call_with(
		&current_context.tools,
		current_context,
		assistant_message,
		tool_call,
		config,
		signal,
	)
	.await
}

/// Anything that exposes tool-call hooks: the loop config and `RunToolCallOptions`.
pub trait ToolCallHooksSource {
	fn before_tool_call(&self) -> Option<&BeforeToolCall>;
	fn after_tool_call(&self) -> Option<&AfterToolCall>;
	fn missing_tool_error(&self) -> Option<&MissingToolError>;
}

impl ToolCallHooksSource for AgentLoopConfig {
	fn before_tool_call(&self) -> Option<&BeforeToolCall> {
		self.before_tool_call.as_ref()
	}
	fn after_tool_call(&self) -> Option<&AfterToolCall> {
		self.after_tool_call.as_ref()
	}
	fn missing_tool_error(&self) -> Option<&MissingToolError> {
		self.missing_tool_error.as_ref()
	}
}

impl ToolCallHooksSource for ToolCallHooks {
	fn before_tool_call(&self) -> Option<&BeforeToolCall> {
		self.before_tool_call.as_ref()
	}
	fn after_tool_call(&self) -> Option<&AfterToolCall> {
		self.after_tool_call.as_ref()
	}
	fn missing_tool_error(&self) -> Option<&MissingToolError> {
		self.missing_tool_error.as_ref()
	}
}

async fn prepare_tool_call_with(
	tools: &[Arc<dyn AgentTool>],
	current_context: &AgentContext,
	assistant_message: &AssistantMessage,
	tool_call: &ToolCall,
	config: &impl ToolCallHooksSource,
	signal: &Option<CancellationToken>,
) -> Preparation {
	if is_aborted(signal) {
		return Preparation::Immediate(ImmediateToolCallOutcome {
			result: create_error_tool_result("Operation aborted"),
			is_error: true,
		});
	}
	let Some(tool) = tools.iter().find(|tool| tool.name() == tool_call.name) else {
		let text = config
			.missing_tool_error()
			.and_then(|hook| hook(tool_call))
			.unwrap_or_else(|| format!("Tool {} not found", tool_call.name));
		return Preparation::Immediate(ImmediateToolCallOutcome {
			result: create_error_tool_result(text),
			is_error: true,
		});
	};

	let prepared_arguments = tool.prepare_arguments(&tool_call.arguments);
	let prepared_call = if prepared_arguments == tool_call.arguments {
		tool_call.clone()
	} else {
		let mut prepared = tool_call.clone();
		prepared.arguments = prepared_arguments;
		prepared
	};

	let validated = match validate_tool_arguments(tool, &prepared_call) {
		Ok(args) => args,
		Err(message) => {
			return Preparation::Immediate(ImmediateToolCallOutcome {
				result: create_error_tool_result(message),
				is_error: true,
			});
		}
	};

	if let Some(before) = config.before_tool_call() {
		let outcome = before(
			BeforeToolCallContext {
				assistant_message: assistant_message.clone(),
				tool_call: tool_call.clone(),
				args: validated.clone(),
				context: current_context.clone(),
			},
			signal.clone(),
		)
		.await;
		if is_aborted(signal) {
			return Preparation::Immediate(ImmediateToolCallOutcome {
				result: create_error_tool_result("Operation aborted"),
				is_error: true,
			});
		}
		if let Some(outcome) = outcome
			&& outcome.block == Some(true)
		{
			let mut result =
				create_error_tool_result(outcome.reason.unwrap_or_else(|| "Tool execution was blocked".into()));
			if outcome.terminate == Some(true) {
				result.terminate = Some(true);
			}
			return Preparation::Immediate(ImmediateToolCallOutcome { result, is_error: true });
		}
	}

	Preparation::Prepared(PreparedToolCall {
		tool_call: prepared_call,
		tool: tool.clone(),
		args: validated,
	})
}

fn tool_update_sink(tool_call: &ToolCall, emit_sink: &AgentEventSink) -> AgentToolUpdateCallback {
	let tool_call = tool_call.clone();
	let sink = emit_sink.clone();
	Arc::new(move |partial_result| {
		let tool_call = tool_call.clone();
		let sink = sink.clone();
		Box::pin(async move {
			sink(AgentEvent::ToolExecutionUpdate {
				tool_call_id: tool_call.id.clone(),
				tool_name: tool_call.name.clone(),
				args: JsonValue::Object(tool_call.arguments.clone()),
				partial_result,
			})
			.await;
		})
	})
}

/// Options for [`run_tool_call`].
pub struct RunToolCallOptions {
	pub before_tool_call: Option<BeforeToolCall>,
	pub after_tool_call: Option<AfterToolCall>,
	pub missing_tool_error: Option<MissingToolError>,
	pub tools: Vec<Arc<dyn AgentTool>>,
	pub assistant_message: AssistantMessage,
	pub context: AgentContext,
	pub signal: Option<CancellationToken>,
	pub on_update: Option<AgentToolUpdateCallback>,
}

impl ToolCallHooksSource for RunToolCallOptions {
	fn before_tool_call(&self) -> Option<&BeforeToolCall> {
		self.before_tool_call.as_ref()
	}
	fn after_tool_call(&self) -> Option<&AfterToolCall> {
		self.after_tool_call.as_ref()
	}
	fn missing_tool_error(&self) -> Option<&MissingToolError> {
		self.missing_tool_error.as_ref()
	}
}

/// Run one tool call through the same steps as a model-issued call: preparation, validation, hooks, execution.
pub async fn run_tool_call(tool_call: &ToolCall, options: &RunToolCallOptions) -> AgentToolCallOutcome {
	let preparation = prepare_tool_call_with(
		&options.tools,
		&options.context,
		&options.assistant_message,
		tool_call,
		options,
		&options.signal,
	)
	.await;
	match preparation {
		Preparation::Immediate(immediate) => AgentToolCallOutcome {
			tool_call: tool_call.clone(),
			result: immediate.result,
			is_error: immediate.is_error,
			duration_ms: None,
		},
		Preparation::Prepared(prepared) => {
			let on_update = options
				.on_update
				.clone()
				.unwrap_or_else(|| Arc::new(|_| Box::pin(async {})));
			let executed = execute_prepared_tool_call(&prepared, &options.signal, on_update).await;
			let finalized = finalize_executed_tool_call(
				&options.context,
				&options.assistant_message,
				&prepared,
				executed,
				options,
				&options.signal,
			)
			.await;
			AgentToolCallOutcome {
				tool_call: finalized.tool_call,
				result: finalized.result,
				is_error: finalized.is_error,
				duration_ms: finalized.duration_ms,
			}
		}
	}
}

async fn execute_prepared_tool_call(
	prepared: &PreparedToolCall,
	signal: &Option<CancellationToken>,
	on_update: AgentToolUpdateCallback,
) -> ExecutedToolCallOutcome {
	let started_at = Instant::now();
	let elapsed = || started_at.elapsed().as_millis() as i64;
	let updates = Arc::new(std::sync::Mutex::new(Vec::<BoxFuture<()>>::new()));
	let accepting_updates = Arc::new(std::sync::atomic::AtomicBool::new(true));
	let update_sink: AgentToolUpdateCallback = {
		let accepting_updates = accepting_updates.clone();
		let updates = updates.clone();
		let on_update = on_update.clone();
		Arc::new(move |partial| {
			if !accepting_updates.load(std::sync::atomic::Ordering::SeqCst) {
				return Box::pin(async {});
			}
			updates.lock().expect("updates").push(on_update(partial.clone()));
			Box::pin(async {})
		})
	};
	let result = prepared
		.tool
		.execute(
			&prepared.tool_call.id,
			prepared.args.clone(),
			signal.clone(),
			update_sink,
		)
		.await;
	let duration_ms = elapsed();
	accepting_updates.store(false, std::sync::atomic::Ordering::SeqCst);
	let pending: Vec<BoxFuture<()>> = std::mem::take(&mut *updates.lock().expect("updates"));
	for update in pending {
		update.await;
	}
	ExecutedToolCallOutcome {
		is_error: result.is_error == Some(true),
		result,
		duration_ms,
	}
}

async fn finalize_executed_tool_call(
	current_context: &AgentContext,
	assistant_message: &AssistantMessage,
	prepared: &PreparedToolCall,
	executed: ExecutedToolCallOutcome,
	config: &impl ToolCallHooksSource,
	signal: &Option<CancellationToken>,
) -> FinalizedToolCallOutcome {
	let mut result = executed.result;
	let mut is_error = executed.is_error;

	if let Some(after) = config.after_tool_call() {
		let outcome = after(
			AfterToolCallContext {
				assistant_message: assistant_message.clone(),
				tool_call: prepared.tool_call.clone(),
				args: prepared.args.clone(),
				result: result.clone(),
				is_error,
				context: current_context.clone(),
			},
			signal.clone(),
		)
		.await;
		if let Some(after_result) = outcome {
			// Structured content not replaced along with the content may no longer match it.
			let structured_content = after_result.structured_content.clone().or_else(|| {
				after_result
					.content
					.is_none()
					.then(|| result.structured_content.clone())
					.flatten()
			});
			if let Some(content) = after_result.content {
				result.content = content;
			}
			if let Some(details) = after_result.details {
				result.details = Some(details);
			}
			if let Some(usage) = after_result.usage {
				result.usage = Some(usage);
			}
			if let Some(terminate) = after_result.terminate {
				result.terminate = Some(terminate);
			}
			result.structured_content = structured_content;
			if let Some(error) = after_result.is_error {
				is_error = error;
			}
		}
	}

	FinalizedToolCallOutcome {
		tool_call: prepared.tool_call.clone(),
		result,
		is_error,
		duration_ms: Some(executed.duration_ms),
	}
}

fn create_error_tool_result(message: impl Into<String>) -> AgentToolResult {
	AgentToolResult {
		content: vec![ContentBlock::Text(text_content(message))],
		details: Some(JsonValue::Object(Default::default())),
		..AgentToolResult::default()
	}
}

async fn emit_tool_execution_end(finalized: &FinalizedToolCallOutcome, emit_sink: &AgentEventSink) {
	emit_sink(AgentEvent::ToolExecutionEnd {
		tool_call_id: finalized.tool_call.id.clone(),
		tool_name: finalized.tool_call.name.clone(),
		result: finalized.result.clone(),
		is_error: finalized.is_error,
		duration_ms: finalized.duration_ms,
	})
	.await;
}

fn create_tool_result_message(finalized: &FinalizedToolCallOutcome) -> ToolResultMessage {
	ToolResultMessage {
		role: "toolResult".into(),
		tool_call_id: finalized.tool_call.id.clone(),
		tool_name: finalized.tool_call.name.clone(),
		content: finalized.result.content.clone(),
		details: finalized.result.details.clone(),
		usage: finalized.result.usage.clone(),
		nested_calls: None,
		is_error: finalized.is_error,
		timestamp: now_ms(),
		duration_ms: finalized.duration_ms,
	}
}

async fn emit_tool_result_message(message: &ToolResultMessage, emit_sink: &AgentEventSink) {
	emit_sink(AgentEvent::MessageStart {
		message: Message::ToolResult(message.clone()),
	})
	.await;
	emit_sink(AgentEvent::MessageEnd {
		message: Message::ToolResult(message.clone()),
	})
	.await;
}

/// Milliseconds since the Unix epoch.
pub fn now_ms() -> i64 {
	std::time::SystemTime::now()
		.duration_since(std::time::UNIX_EPOCH)
		.map(|duration| duration.as_millis() as i64)
		.unwrap_or(0)
}

/// A pi-schema error path (a JSON Pointer) as the dotted path the model sees.
pub fn format_validation_path(pointer: &str) -> String {
	if pointer.is_empty() {
		return "root".into();
	}
	pointer[1..]
		.split('/')
		.map(|segment| segment.replace("~1", "/").replace("~0", "~"))
		.collect::<Vec<_>>()
		.join(".")
}

/// Validate (and coerce) tool-call arguments against the tool's JSON Schema.
pub fn validate_tool_arguments(tool: &Arc<dyn AgentTool>, tool_call: &ToolCall) -> Result<JsonValue, String> {
	if let Some(error) = &tool_call.arguments_error {
		return Err(format!("Invalid arguments for tool \"{}\": {error}", tool_call.name));
	}
	// A copy, so tools that modify their arguments never modify the tool call in the transcript.
	let arguments = JsonValue::Object(tool_call.arguments.clone());
	let options = rusty_schema::CompileOptions::default()
		.formats(rusty_schema::formats())
		.unresolved_refs(rusty_schema::UnresolvedRefs::Reject);
	let validator = match rusty_schema::compile_coercing(tool.parameters(), options) {
		Ok(validator) => validator,
		Err(error) => return Err(error.to_string()),
	};
	let parsed = validator.parse(&SchemaValue::from(&arguments));
	match parsed {
		rusty_schema::ParseResult::Ok { value } => Ok(value.to_json()),
		rusty_schema::ParseResult::Err { errors } => {
			let formatted = errors
				.iter()
				.map(|error| format!("  - {}: {}", format_validation_path(&error.path), error.message))
				.collect::<Vec<_>>()
				.join("\n");
			Err(format!(
				"Validation failed for tool \"{}\":\n{}\n\nReceived arguments:\n{}",
				tool_call.name,
				formatted,
				serde_json::to_string_pretty(&arguments).unwrap_or_default()
			))
		}
	}
}
