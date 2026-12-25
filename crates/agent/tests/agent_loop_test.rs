//! Ported from `packages/agent/test/agent-loop.test.ts` and `agent-tool-typebox.test.ts`: the loop's event order,
//! tool lifecycle, hooks, truncation handling and argument validation, driven by the faux provider.

use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use async_trait::async_trait;
use rusty_agent::*;
use rusty_ai::providers::faux::{
	FauxMessageOptions, FauxProviderHandle, FauxProviderOptions, FauxResponseStep, faux_assistant_message,
	faux_provider, faux_text, faux_tool_call,
};
use rusty_ai::types::{
	AssistantMessage, AssistantMessageEvent, ContentBlock, JsonObject, JsonValue, Message, Model, SimpleStreamOptions,
	StopReason, TranscriptContext,
};
use rusty_ai::utils::event_stream::{AssistantMessageEventStream, create_assistant_message_event_stream};
use serde_json::json;
use tokio_util::sync::CancellationToken;

type SeenRequest = Arc<Mutex<Option<(usize, String, Option<rusty_ai::model_schema::ThinkingLevel>)>>>;
type CapturedStream = Arc<Mutex<Option<(usize, Option<String>)>>>;

struct FauxStreamFn {
	handle: Arc<FauxProviderHandle>,
}

#[async_trait]
impl StreamFnTrait for FauxStreamFn {
	async fn stream(
		&self,
		model: Model,
		context: TranscriptContext,
		options: SimpleStreamOptions,
	) -> rusty_ai::utils::event_stream::AssistantMessageEventStream {
		self.handle.stream(&model, context, Some(options))
	}
}

fn faux(options: FauxProviderOptions) -> Arc<FauxProviderHandle> {
	Arc::new(faux_provider(options))
}

fn stream_fn(handle: Arc<FauxProviderHandle>) -> StreamFn {
	Arc::new(FauxStreamFn { handle })
}

fn tool_call(name: &str, arguments: JsonValue) -> ContentBlock {
	let JsonValue::Object(arguments) = arguments else {
		panic!("arguments must be an object");
	};
	faux_tool_call(name, arguments, Some(format!("call-{name}")))
}

fn parameters() -> JsonValue {
	json!({
		"type": "object",
		"properties": { "a": { "type": "number" }, "b": { "type": "number" } },
		"required": ["a", "b"],
		"additionalProperties": false
	})
}

struct CalculateTool {
	calls: Arc<AtomicUsize>,
	delay_ms: u64,
}

#[async_trait]
impl AgentTool for CalculateTool {
	fn name(&self) -> &str {
		"calculate"
	}
	fn label(&self) -> &str {
		"Calculate"
	}
	fn description(&self) -> &str {
		"Add two numbers"
	}
	fn parameters(&self) -> &JsonValue {
		static PARAMETERS: std::sync::OnceLock<JsonValue> = std::sync::OnceLock::new();
		PARAMETERS.get_or_init(parameters)
	}
	async fn execute(
		&self,
		_tool_call_id: &str,
		params: JsonValue,
		_signal: Option<CancellationToken>,
		on_update: AgentToolUpdateCallback,
	) -> AgentToolResult {
		self.calls.fetch_add(1, Ordering::SeqCst);
		if self.delay_ms > 0 {
			tokio::time::sleep(std::time::Duration::from_millis(self.delay_ms)).await;
		}
		let a = params.get("a").and_then(JsonValue::as_f64).unwrap_or(0.0);
		let b = params.get("b").and_then(JsonValue::as_f64).unwrap_or(0.0);
		on_update(AgentToolResult::text("partial")).await;
		AgentToolResult::text(format!("{}", a + b))
	}
}

struct SlowTool;

#[async_trait]
impl AgentTool for SlowTool {
	fn name(&self) -> &str {
		"slow"
	}
	fn label(&self) -> &str {
		"Slow"
	}
	fn description(&self) -> &str {
		"Sleeps"
	}
	fn parameters(&self) -> &JsonValue {
		static PARAMETERS: std::sync::OnceLock<JsonValue> = std::sync::OnceLock::new();
		PARAMETERS.get_or_init(|| json!({ "type": "object", "properties": {}, "additionalProperties": false }))
	}
	async fn execute(
		&self,
		tool_call_id: &str,
		_params: JsonValue,
		_signal: Option<CancellationToken>,
		_on_update: AgentToolUpdateCallback,
	) -> AgentToolResult {
		if tool_call_id.is_empty() {
			tokio::time::sleep(std::time::Duration::from_millis(30)).await;
		}
		AgentToolResult::text("slow")
	}
}

struct Events(Arc<Mutex<Vec<String>>>);

impl Events {
	fn sink(&self) -> AgentEventSink {
		let events = self.0.clone();
		Arc::new(move |event| {
			let events = events.clone();
			Box::pin(async move {
				let name = match &event {
					AgentEvent::AgentStart => "agent_start".to_owned(),
					AgentEvent::AgentEnd { .. } => "agent_end".to_owned(),
					AgentEvent::TurnStart => "turn_start".to_owned(),
					AgentEvent::TurnEnd { .. } => "turn_end".to_owned(),
					AgentEvent::MessageStart { message } => format!("message_start:{}", role(message)),
					AgentEvent::MessageUpdate { .. } => "message_update".to_owned(),
					AgentEvent::MessageEnd { message } => format!("message_end:{}", role(message)),
					AgentEvent::ToolExecutionStart { tool_name, .. } => format!("tool_start:{tool_name}"),
					AgentEvent::ToolExecutionUpdate { .. } => "tool_update".to_owned(),
					AgentEvent::ToolExecutionEnd {
						tool_name, is_error, ..
					} => {
						format!("tool_end:{tool_name}:{is_error}")
					}
				};
				events.lock().expect("events").push(name);
			})
		})
	}
}

fn role(message: &Message) -> &'static str {
	match message {
		Message::System(_) => "system",
		Message::User(_) => "user",
		Message::Assistant(_) => "assistant",
		Message::ToolResult(_) => "toolResult",
	}
}

fn user_prompt(text: &str) -> Message {
	Message::User(rusty_ai::types::UserMessage {
		role: "user".into(),
		content: rusty_ai::types::MessageContent::Text(text.into()),
		timestamp: 1,
	})
}

fn config(handle: &FauxProviderHandle) -> AgentLoopConfig {
	AgentLoopConfig {
		model: handle.get_model(),
		..AgentLoopConfig::default()
	}
}

fn base_context(tools: Vec<Arc<dyn AgentTool>>) -> AgentContext {
	AgentContext {
		messages: vec![Message::System(rusty_ai::types::SystemMessage {
			content: rusty_ai::types::MessageContent::Text("You are helpful".into()),
			timestamp: 1,
			..Default::default()
		})],
		tools,
	}
}

async fn run(
	handle: Arc<FauxProviderHandle>,
	tools: Vec<Arc<dyn AgentTool>>,
	prompts: Vec<Message>,
	config: AgentLoopConfig,
) -> (Vec<Message>, Vec<String>) {
	let events = Events(Arc::new(Mutex::new(Vec::new())));
	let messages = run_agent_loop(
		prompts,
		base_context(tools),
		config,
		events.sink(),
		None,
		Some(stream_fn(handle)),
	)
	.await;
	let names = events.0.lock().expect("events").clone();
	(messages, names)
}

#[tokio::test]
async fn runs_a_tool_call_and_feeds_the_result_back() {
	let handle = faux(FauxProviderOptions::default());
	handle.set_responses(vec![
		FauxResponseStep::Message(faux_assistant_message(
			vec![tool_call("calculate", json!({ "a": 2, "b": 3 }))],
			FauxMessageOptions {
				stop_reason: Some(StopReason::ToolUse),
				..FauxMessageOptions::default()
			},
		)),
		FauxResponseStep::Message(faux_assistant_message(
			vec![faux_text("The answer is 5")],
			FauxMessageOptions::default(),
		)),
	]);
	let calls = Arc::new(AtomicUsize::new(0));
	let tools: Vec<Arc<dyn AgentTool>> = vec![Arc::new(CalculateTool {
		calls: calls.clone(),
		delay_ms: 0,
	})];
	let (messages, events) = run(handle.clone(), tools, vec![user_prompt("add 2 and 3")], config(&handle)).await;

	let roles: Vec<&str> = messages.iter().map(role).collect();
	assert_eq!(roles, vec!["system", "user", "assistant", "toolResult", "assistant"]);
	assert_eq!(calls.load(Ordering::SeqCst), 1);
	let result = messages
		.iter()
		.find_map(|message| match message {
			Message::ToolResult(result) => Some(result),
			_ => None,
		})
		.expect("tool result");
	assert!(!result.is_error);
	assert_eq!(
		result.content,
		vec![ContentBlock::Text(rusty_ai::types::TextContent {
			text: "5".into(),
			text_signature: None
		})]
	);
	assert_eq!(events.first().map(String::as_str), Some("agent_start"));
	assert_eq!(events.last().map(String::as_str), Some("agent_end"));
	for wanted in [
		"turn_start",
		"message_start:system",
		"message_start:user",
		"message_start:assistant",
		"tool_start:calculate",
		"tool_update",
		"tool_end:calculate:false",
		"message_start:toolResult",
		"turn_end",
	] {
		assert!(
			events.iter().any(|event| event == wanted),
			"missing {wanted} in {events:?}"
		);
	}
	assert_eq!(events.iter().filter(|event| *event == "turn_start").count(), 2);
	assert_eq!(events.iter().filter(|event| *event == "agent_end").count(), 1);
}

#[tokio::test]
async fn coerces_tool_call_arguments_before_execution() {
	let handle = faux(FauxProviderOptions::default());
	handle.set_responses(vec![
		FauxResponseStep::Message(faux_assistant_message(
			vec![tool_call("calculate", json!({ "a": "2", "b": "3" }))],
			FauxMessageOptions {
				stop_reason: Some(StopReason::ToolUse),
				..FauxMessageOptions::default()
			},
		)),
		FauxResponseStep::Message(faux_assistant_message(
			vec![faux_text("done")],
			FauxMessageOptions::default(),
		)),
	]);
	let calls = Arc::new(AtomicUsize::new(0));
	let tools: Vec<Arc<dyn AgentTool>> = vec![Arc::new(CalculateTool {
		calls: calls.clone(),
		delay_ms: 0,
	})];
	let (messages, _) = run(handle.clone(), tools, vec![user_prompt("add")], config(&handle)).await;
	let result = messages
		.iter()
		.find_map(|message| match message {
			Message::ToolResult(result) => Some(result),
			_ => None,
		})
		.expect("tool result");
	assert_eq!(result.content[0].as_text().map(|text| text.text.as_str()), Some("5"));
}

#[tokio::test]
async fn reports_an_unknown_tool() {
	let handle = faux(FauxProviderOptions::default());
	handle.set_responses(vec![
		FauxResponseStep::Message(faux_assistant_message(
			vec![tool_call("missing", json!({}))],
			FauxMessageOptions {
				stop_reason: Some(StopReason::ToolUse),
				..FauxMessageOptions::default()
			},
		)),
		FauxResponseStep::Message(faux_assistant_message(
			vec![faux_text("ok")],
			FauxMessageOptions::default(),
		)),
	]);
	let (messages, _) = run(handle.clone(), Vec::new(), vec![user_prompt("x")], config(&handle)).await;
	let result = messages
		.iter()
		.find_map(|message| match message {
			Message::ToolResult(result) => Some(result),
			_ => None,
		})
		.expect("tool result");
	assert!(result.is_error);
	assert_eq!(
		result.content[0].as_text().map(|text| text.text.as_str()),
		Some("Tool missing not found")
	);
}

#[tokio::test]
async fn before_tool_call_blocks_execution() {
	let handle = faux(FauxProviderOptions::default());
	handle.set_responses(vec![
		FauxResponseStep::Message(faux_assistant_message(
			vec![tool_call("calculate", json!({ "a": 1, "b": 2 }))],
			FauxMessageOptions {
				stop_reason: Some(StopReason::ToolUse),
				..FauxMessageOptions::default()
			},
		)),
		FauxResponseStep::Message(faux_assistant_message(
			vec![faux_text("ok")],
			FauxMessageOptions::default(),
		)),
	]);
	let calls = Arc::new(AtomicUsize::new(0));
	let tools: Vec<Arc<dyn AgentTool>> = vec![Arc::new(CalculateTool {
		calls: calls.clone(),
		delay_ms: 0,
	})];
	let mut config = config(&handle);
	config.before_tool_call = Some(Arc::new(|_context, _signal| {
		Box::pin(async move {
			Some(BeforeToolCallResult {
				block: Some(true),
				reason: Some("denied by test".into()),
				terminate: None,
			})
		})
	}));
	let (messages, _) = run(handle.clone(), tools, vec![user_prompt("x")], config).await;
	assert_eq!(calls.load(Ordering::SeqCst), 0);
	let result = messages
		.iter()
		.find_map(|message| match message {
			Message::ToolResult(result) => Some(result),
			_ => None,
		})
		.expect("tool result");
	assert!(result.is_error);
	assert_eq!(
		result.content[0].as_text().map(|text| text.text.as_str()),
		Some("denied by test")
	);
}

#[tokio::test]
async fn after_tool_call_overrides_the_result() {
	let handle = faux(FauxProviderOptions::default());
	handle.set_responses(vec![
		FauxResponseStep::Message(faux_assistant_message(
			vec![tool_call("calculate", json!({ "a": 1, "b": 2 }))],
			FauxMessageOptions {
				stop_reason: Some(StopReason::ToolUse),
				..FauxMessageOptions::default()
			},
		)),
		FauxResponseStep::Message(faux_assistant_message(
			vec![faux_text("ok")],
			FauxMessageOptions::default(),
		)),
	]);
	let calls = Arc::new(AtomicUsize::new(0));
	let tools: Vec<Arc<dyn AgentTool>> = vec![Arc::new(CalculateTool {
		calls: calls.clone(),
		delay_ms: 0,
	})];
	let mut config = config(&handle);
	config.after_tool_call = Some(Arc::new(|_context, _signal| {
		Box::pin(async move {
			Some(AfterToolCallResult {
				content: Some(vec![ContentBlock::Text(rusty_ai::types::TextContent {
					text: "overridden".into(),
					text_signature: None,
				})]),
				..AfterToolCallResult::default()
			})
		})
	}));
	let (messages, _) = run(handle.clone(), tools, vec![user_prompt("x")], config).await;
	let result = messages
		.iter()
		.find_map(|message| match message {
			Message::ToolResult(result) => Some(result),
			_ => None,
		})
		.expect("tool result");
	assert_eq!(
		result.content[0].as_text().map(|text| text.text.as_str()),
		Some("overridden")
	);
}

#[tokio::test]
async fn fails_tool_calls_from_a_truncated_message() {
	let handle = faux(FauxProviderOptions::default());
	handle.set_responses(vec![FauxResponseStep::Message(faux_assistant_message(
		vec![tool_call("calculate", json!({ "a": 1, "b": 2 }))],
		FauxMessageOptions {
			stop_reason: Some(StopReason::Length),
			..FauxMessageOptions::default()
		},
	))]);
	let calls = Arc::new(AtomicUsize::new(0));
	let tools: Vec<Arc<dyn AgentTool>> = vec![Arc::new(CalculateTool {
		calls: calls.clone(),
		delay_ms: 0,
	})];
	let (messages, _) = run(handle.clone(), tools, vec![user_prompt("x")], config(&handle)).await;
	assert_eq!(calls.load(Ordering::SeqCst), 0);
	let result = messages
		.iter()
		.find_map(|message| match message {
			Message::ToolResult(result) => Some(result),
			_ => None,
		})
		.expect("tool result");
	assert!(result.is_error);
	let text = result.content[0].as_text().expect("text").text.clone();
	assert!(text.contains("output token limit"), "{text}");
}

#[tokio::test]
async fn keeps_tool_results_in_assistant_source_order_when_parallel() {
	let handle = faux(FauxProviderOptions::default());
	handle.set_responses(vec![
		FauxResponseStep::Message(faux_assistant_message(
			vec![
				tool_call("slow", json!({})),
				tool_call("calculate", json!({ "a": 1, "b": 1 })),
			],
			FauxMessageOptions {
				stop_reason: Some(StopReason::ToolUse),
				..FauxMessageOptions::default()
			},
		)),
		FauxResponseStep::Message(faux_assistant_message(
			vec![faux_text("ok")],
			FauxMessageOptions::default(),
		)),
	]);
	let calls = Arc::new(AtomicUsize::new(0));
	let tools: Vec<Arc<dyn AgentTool>> = vec![
		Arc::new(SlowTool),
		Arc::new(CalculateTool {
			calls: calls.clone(),
			delay_ms: 20,
		}),
	];
	let (messages, _) = run(handle.clone(), tools, vec![user_prompt("x")], config(&handle)).await;
	let tool_results: Vec<&str> = messages
		.iter()
		.filter_map(|message| match message {
			Message::ToolResult(result) => Some(result.tool_name.as_str()),
			_ => None,
		})
		.collect();
	assert_eq!(tool_results, vec!["slow", "calculate"]);
}

#[tokio::test]
async fn validation_reports_dotted_paths() {
	let tool = Arc::new(CalculateTool {
		calls: Arc::new(AtomicUsize::new(0)),
		delay_ms: 0,
	}) as Arc<dyn AgentTool>;
	let mut arguments = JsonObject::new();
	arguments.insert("a".into(), json!("x"));
	arguments.insert("b".into(), json!(2));
	let call = rusty_ai::types::ToolCall {
		id: "1".into(),
		name: "calculate".into(),
		arguments,
		thought_signature: None,
		namespace: None,
		arguments_error: None,
	};
	let error = validate_tool_arguments(&tool, &call).expect_err("invalid");
	assert!(
		error.starts_with("Validation failed for tool \"calculate\":"),
		"{error}"
	);
	assert!(error.contains("  - a: expected number, got string"), "{error}");
}

#[tokio::test]
async fn agent_prompt_runs_to_completion_and_records_state() {
	let handle = faux(FauxProviderOptions::default());
	handle.set_responses(vec![FauxResponseStep::Message(faux_assistant_message(
		vec![faux_text("hello")],
		FauxMessageOptions::default(),
	))]);
	let agent = Agent::new(AgentOptions {
		initial_state: Some(AgentInitialState {
			system_prompt: Some("You are helpful".into()),
			model: Some(handle.get_model()),
			..AgentInitialState::default()
		}),
		stream_fn: Some(stream_fn(handle.clone())),
		..AgentOptions::default()
	});
	agent.prompt_text("hi", Vec::new()).await.expect("prompt");
	let state = agent.state();
	assert!(!state.is_streaming);
	assert_eq!(state.messages.len(), 3);
	assert!(matches!(state.messages[0], Message::System(_)));
	assert!(matches!(state.messages[1], Message::User(_)));
	let Message::Assistant(assistant) = &state.messages[2] else {
		panic!("expected assistant");
	};
	assert_eq!(
		assistant.content[0].as_text().map(|text| text.text.as_str()),
		Some("hello")
	);
	assert!(state.error_message.is_none());
}

#[tokio::test]
async fn agent_reports_continue_without_messages() {
	let handle = faux(FauxProviderOptions::default());
	let agent = Agent::new(AgentOptions {
		stream_fn: Some(stream_fn(handle.clone())),
		..AgentOptions::default()
	});
	let error = agent.continue_().await.expect_err("should fail");
	assert_eq!(error.to_string(), "No messages to continue from");
}

#[tokio::test]
async fn run_tool_call_applies_the_same_lifecycle() {
	let calls = Arc::new(AtomicUsize::new(0));
	let tool: Arc<dyn AgentTool> = Arc::new(CalculateTool {
		calls: calls.clone(),
		delay_ms: 0,
	});
	let mut arguments = JsonObject::new();
	arguments.insert("a".into(), json!("4"));
	arguments.insert("b".into(), json!(1));
	let call = rusty_ai::types::ToolCall {
		id: "call".into(),
		name: "calculate".into(),
		arguments,
		thought_signature: None,
		namespace: None,
		arguments_error: None,
	};
	let assistant = faux_assistant_message(Vec::new(), FauxMessageOptions::default());
	let outcome = run_tool_call(
		&call,
		&RunToolCallOptions {
			before_tool_call: None,
			after_tool_call: None,
			missing_tool_error: None,
			tools: vec![tool],
			assistant_message: assistant,
			context: base_context(Vec::new()),
			signal: None,
			on_update: None,
		},
	)
	.await;
	assert!(!outcome.is_error);
	assert_eq!(
		outcome.result.content[0].as_text().map(|text| text.text.as_str()),
		Some("5")
	);
	assert_eq!(calls.load(Ordering::SeqCst), 1);
}

struct HangingStreamFn;

#[async_trait]
impl StreamFnTrait for HangingStreamFn {
	async fn stream(
		&self,
		model: Model,
		_context: TranscriptContext,
		_options: SimpleStreamOptions,
	) -> AssistantMessageEventStream {
		let (mut sender, stream) = create_assistant_message_event_stream();
		let partial = AssistantMessage {
			api: model.api.clone(),
			provider: model.provider.clone(),
			model: model.id.clone(),
			stop_reason: StopReason::Pending,
			timestamp: 1,
			..AssistantMessage::default()
		};
		sender.push(AssistantMessageEvent::Start { partial });
		tokio::spawn(async move {
			let _sender = sender;
			std::future::pending::<()>().await;
		});
		stream
	}
}

#[tokio::test]
async fn aborts_hung_stream_when_signal_cancels() {
	let model = Model {
		id: "m".into(),
		provider: "p".into(),
		api: "openai-completions".into(),
		..Model::default()
	};
	let signal = CancellationToken::new();
	let canceller = signal.clone();
	tokio::spawn(async move {
		tokio::time::sleep(std::time::Duration::from_millis(30)).await;
		canceller.cancel();
	});
	let events = Events(Arc::new(Mutex::new(Vec::new())));
	let messages = tokio::time::timeout(
		std::time::Duration::from_secs(2),
		run_agent_loop(
			vec![user_prompt("hi")],
			base_context(Vec::new()),
			AgentLoopConfig {
				model,
				..AgentLoopConfig::default()
			},
			events.sink(),
			Some(signal),
			Some(Arc::new(HangingStreamFn)),
		),
	)
	.await
	.expect("cancelled stream returns promptly");
	let assistant = messages
		.iter()
		.rev()
		.find_map(|message| match message {
			Message::Assistant(assistant) => Some(assistant),
			_ => None,
		})
		.expect("assistant message");
	assert_eq!(assistant.stop_reason, StopReason::Aborted);
	assert_eq!(assistant.error_message.as_deref(), Some("Request was aborted"));
	let names = events.0.lock().expect("events").clone();
	assert!(names.contains(&"message_end:assistant".to_string()));
}

#[tokio::test]
async fn aborted_signal_skips_tool_execution() {
	let calls = Arc::new(AtomicUsize::new(0));
	let tool: Arc<dyn AgentTool> = Arc::new(CalculateTool {
		calls: calls.clone(),
		delay_ms: 0,
	});
	let mut arguments = JsonObject::new();
	arguments.insert("a".into(), json!(1));
	arguments.insert("b".into(), json!(2));
	let call = rusty_ai::types::ToolCall {
		id: "call".into(),
		name: "calculate".into(),
		arguments,
		thought_signature: None,
		namespace: None,
		arguments_error: None,
	};
	let signal = CancellationToken::new();
	signal.cancel();
	let outcome = run_tool_call(
		&call,
		&RunToolCallOptions {
			before_tool_call: None,
			after_tool_call: None,
			missing_tool_error: None,
			tools: vec![tool],
			assistant_message: faux_assistant_message(Vec::new(), FauxMessageOptions::default()),
			context: base_context(Vec::new()),
			signal: Some(signal),
			on_update: None,
		},
	)
	.await;
	assert!(outcome.is_error);
	assert_eq!(
		outcome.result.content[0].as_text().map(|text| text.text.as_str()),
		Some("Operation aborted")
	);
	assert_eq!(calls.load(Ordering::SeqCst), 0);
}

#[tokio::test]
async fn stream_proxy_reconstructs_partial_messages() {
	use std::collections::HashMap;

	use rusty_agent::proxy::{ProxyAssistantMessageEvent, process_proxy_event};
	use rusty_ai::utils::streaming_json::ToolCallArgumentsStream;

	let model = Model {
		id: "m".into(),
		provider: "p".into(),
		api: "a".into(),
		..Model::default()
	};
	let mut partial = AssistantMessage {
		api: model.api.clone(),
		provider: model.provider.clone(),
		model: model.id.clone(),
		stop_reason: StopReason::Pending,
		timestamp: 1,
		..AssistantMessage::default()
	};
	let mut tool_arguments: HashMap<usize, ToolCallArgumentsStream> = HashMap::new();
	assert!(process_proxy_event(ProxyAssistantMessageEvent::Start, &mut partial, &mut tool_arguments).is_some());
	process_proxy_event(
		ProxyAssistantMessageEvent::TextStart { content_index: 0 },
		&mut partial,
		&mut tool_arguments,
	);
	process_proxy_event(
		ProxyAssistantMessageEvent::TextDelta {
			content_index: 0,
			delta: "hello".into(),
		},
		&mut partial,
		&mut tool_arguments,
	);
	let event = process_proxy_event(
		ProxyAssistantMessageEvent::Done {
			reason: rusty_agent::proxy::ProxyDoneReason::Stop,
			usage: rusty_ai::types::Usage::zero(),
			provider_thinking_level: None,
		},
		&mut partial,
		&mut tool_arguments,
	);
	assert!(matches!(
		event,
		Some(rusty_ai::types::AssistantMessageEvent::Done { .. })
	));
	assert_eq!(partial.stop_reason, StopReason::Stop);
	assert_eq!(
		partial.content[0].as_text().map(|text| text.text.as_str()),
		Some("hello")
	);
}

fn text_response(text: &str) -> FauxResponseStep {
	FauxResponseStep::Message(faux_assistant_message(
		vec![faux_text(text)],
		FauxMessageOptions::default(),
	))
}

#[tokio::test]
async fn drains_steering_messages_before_the_first_request() {
	let handle = faux(FauxProviderOptions::default());
	handle.set_responses(vec![text_response("first")]);
	let mut config = config(&handle);
	config.get_steering_messages = Some(Arc::new({
		let delivered = Arc::new(std::sync::atomic::AtomicBool::new(false));
		move || {
			let delivered = delivered.clone();
			Box::pin(async move {
				if delivered.swap(true, Ordering::SeqCst) {
					Vec::new()
				} else {
					vec![user_prompt("steer")]
				}
			})
		}
	}));
	let (messages, _) = run(handle.clone(), Vec::new(), vec![user_prompt("start")], config).await;
	let users: Vec<&str> = messages
		.iter()
		.filter_map(|message| match message {
			Message::User(user) => user.content.as_str(),
			_ => None,
		})
		.collect();
	assert_eq!(users, vec!["start", "steer"]);
}

#[tokio::test]
async fn follows_up_after_the_agent_would_stop() {
	let handle = faux(FauxProviderOptions::default());
	handle.set_responses(vec![text_response("first"), text_response("second")]);
	let mut config = config(&handle);
	config.get_follow_up_messages = Some(Arc::new({
		let delivered = Arc::new(std::sync::atomic::AtomicBool::new(false));
		move || {
			let delivered = delivered.clone();
			Box::pin(async move {
				if delivered.swap(true, Ordering::SeqCst) {
					Vec::new()
				} else {
					vec![user_prompt("follow up")]
				}
			})
		}
	}));
	let (messages, _) = run(handle.clone(), Vec::new(), vec![user_prompt("start")], config).await;
	let assistants = messages
		.iter()
		.filter(|message| matches!(message, Message::Assistant(_)))
		.count();
	assert_eq!(assistants, 2);
	assert_eq!(handle.state().call_count, 2);
}

#[tokio::test]
async fn a_finished_turn_can_end_the_run() {
	let handle = faux(FauxProviderOptions::default());
	handle.set_responses(vec![text_response("first"), text_response("second")]);
	let mut config = config(&handle);
	config.finish_turn = Some(Arc::new(|_turn, _signal| {
		Box::pin(async move { Some(AgentTurnDecision::End) })
	}));
	let (messages, events) = run(handle.clone(), Vec::new(), vec![user_prompt("start")], config).await;
	assert_eq!(
		messages.iter().filter(|m| matches!(m, Message::Assistant(_))).count(),
		1
	);
	assert_eq!(events.last().map(String::as_str), Some("agent_end"));
	assert_eq!(handle.state().call_count, 1);
}

#[tokio::test]
async fn a_finished_turn_can_continue_for_one_more_request() {
	let handle = faux(FauxProviderOptions::default());
	handle.set_responses(vec![
		text_response("first"),
		text_response("second"),
		text_response("third"),
	]);
	let mut config = config(&handle);
	let calls = Arc::new(AtomicUsize::new(0));
	let calls_for_hook = calls.clone();
	config.finish_turn = Some(Arc::new(move |_turn, _signal| {
		let call = calls_for_hook.fetch_add(1, Ordering::SeqCst);
		Box::pin(async move {
			if call == 0 {
				Some(AgentTurnDecision::Continue)
			} else {
				None
			}
		})
	}));
	let (messages, _) = run(handle.clone(), Vec::new(), vec![user_prompt("start")], config).await;
	assert_eq!(
		messages.iter().filter(|m| matches!(m, Message::Assistant(_))).count(),
		2
	);
	assert_eq!(handle.state().call_count, 2);
}

#[tokio::test]
async fn prepare_request_can_replace_the_context_and_model() {
	let handle = faux(FauxProviderOptions::default());
	let replacement = rusty_ai::types::Model {
		id: "replacement".into(),
		name: "replacement".into(),
		..handle.get_model()
	};
	let seen: SeenRequest = Arc::new(Mutex::new(None));
	let seen_for_factory = seen.clone();
	let replacement_for_config = replacement.clone();
	handle.set_responses(vec![rusty_ai::providers::faux::faux_response(
		move |context, options, _state, model| {
			let seen = seen_for_factory.clone();
			Box::pin(async move {
				let users: Vec<&str> = context
					.messages
					.iter()
					.filter_map(|message| match message {
						Message::User(user) => user.content.as_str(),
						_ => None,
					})
					.collect();
				*seen.lock().expect("seen") = Some((
					context.messages.len(),
					model.id.clone(),
					options.and_then(|options| options.reasoning),
				));
				assert_eq!(users, vec!["start", "injected by prepareRequest"]);
				faux_assistant_message(vec![faux_text("ok")], FauxMessageOptions::default())
			})
		},
	)]);
	let mut config = config(&handle);
	config.prepare_request = Some(Arc::new(move |request, _signal| {
		let replacement = replacement_for_config.clone();
		Box::pin(async move {
			let mut context = request.context;
			context.messages.push(user_prompt("injected by prepareRequest"));
			Some(AgentRequestUpdate {
				context: Some(context),
				model: Some(replacement),
				thinking_level: Some(ThinkingLevel::High),
			})
		})
	}));
	let (messages, _) = run(handle.clone(), Vec::new(), vec![user_prompt("start")], config).await;
	// The injected context message serves the request but is not a newly produced message.
	assert!(!messages.iter().any(
		|message| matches!(message, Message::User(user) if user.content.as_str() == Some("injected by prepareRequest"))
	));
	let (count, model_id, reasoning) = seen.lock().expect("seen").clone().expect("seen");
	// System prompt, the prompt, and the injected message.
	assert_eq!(count, 3);
	assert_eq!(model_id, "replacement");
	assert_eq!(reasoning, Some(rusty_ai::model_schema::ThinkingLevel::High));
}

#[tokio::test]
async fn transform_context_and_get_api_key_reach_the_stream() {
	let handle = faux(FauxProviderOptions::default());
	let captured: CapturedStream = Arc::new(Mutex::new(None));
	let captured_for_factory = captured.clone();
	handle.set_responses(vec![rusty_ai::providers::faux::faux_response(
		move |context, options, _state, _model| {
			let captured = captured_for_factory.clone();
			Box::pin(async move {
				*captured.lock().expect("captured") = Some((
					context.messages.len(),
					options.and_then(|options| options.stream.api_key),
				));
				faux_assistant_message(vec![faux_text("ok")], FauxMessageOptions::default())
			})
		},
	)]);
	let mut config = config(&handle);
	config.transform_context = Some(Arc::new(|mut messages, _signal| {
		Box::pin(async move {
			messages.push(user_prompt("transformed"));
			messages
		})
	}));
	config.get_api_key = Some(Arc::new(|_provider| Box::pin(async move { Some("secret".into()) })));
	run(handle.clone(), Vec::new(), vec![user_prompt("start")], config).await;
	let captured = captured.lock().expect("captured").clone().expect("captured");
	assert_eq!(captured.1.as_deref(), Some("secret"));
	assert_eq!(captured.0, 3);
}

#[tokio::test]
async fn missing_tool_error_overrides_the_default_text() {
	let handle = faux(FauxProviderOptions::default());
	handle.set_responses(vec![
		FauxResponseStep::Message(faux_assistant_message(
			vec![tool_call("missing", json!({}))],
			FauxMessageOptions {
				stop_reason: Some(StopReason::ToolUse),
				..FauxMessageOptions::default()
			},
		)),
		text_response("done"),
	]);
	let mut config = config(&handle);
	config.missing_tool_error = Some(Arc::new(|_call| Some("ask the host for this tool".into())));
	let (messages, _) = run(handle.clone(), Vec::new(), vec![user_prompt("x")], config).await;
	let result = messages
		.iter()
		.find_map(|message| match message {
			Message::ToolResult(result) => Some(result),
			_ => None,
		})
		.expect("tool result");
	assert_eq!(
		result.content[0].as_text().map(|text| text.text.as_str()),
		Some("ask the host for this tool")
	);
}

#[tokio::test]
async fn sequential_mode_finishes_each_call_before_starting_the_next() {
	let handle = faux(FauxProviderOptions::default());
	handle.set_responses(vec![
		FauxResponseStep::Message(faux_assistant_message(
			vec![
				tool_call("calculate", json!({ "a": 1, "b": 1 })),
				tool_call("calculate", json!({ "a": 2, "b": 2 })),
			],
			FauxMessageOptions {
				stop_reason: Some(StopReason::ToolUse),
				..FauxMessageOptions::default()
			},
		)),
		text_response("done"),
	]);
	let calls = Arc::new(AtomicUsize::new(0));
	let tools: Vec<Arc<dyn AgentTool>> = vec![Arc::new(CalculateTool {
		calls: calls.clone(),
		delay_ms: 0,
	})];
	let mut config = config(&handle);
	config.tool_execution = ToolExecutionMode::Sequential;
	let (_, events) = run(handle.clone(), tools, vec![user_prompt("x")], config).await;
	let tool_events: Vec<&str> = events
		.iter()
		.filter(|event| event.starts_with("tool_"))
		.map(String::as_str)
		.collect();
	assert_eq!(
		tool_events,
		vec![
			"tool_start:calculate",
			"tool_update",
			"tool_end:calculate:false",
			"tool_start:calculate",
			"tool_update",
			"tool_end:calculate:false"
		]
	);
}

struct HookCapturingStream {
	seen: Arc<Mutex<Vec<rusty_ai::types::StreamOptions>>>,
}

#[async_trait]
impl StreamFnTrait for HookCapturingStream {
	async fn stream(
		&self,
		model: Model,
		_context: TranscriptContext,
		options: SimpleStreamOptions,
	) -> AssistantMessageEventStream {
		self.seen.lock().unwrap().push(options.stream.clone());
		let (mut sender, stream) = create_assistant_message_event_stream();
		let message = AssistantMessage {
			role: String::from("assistant"),
			content: vec![ContentBlock::Text(rusty_ai::types::TextContent {
				text: String::from("ok"),
				text_signature: None,
			})],
			api: model.api.clone(),
			provider: model.provider.clone(),
			model: model.id.clone(),
			usage: rusty_ai::types::Usage::zero(),
			stop_reason: StopReason::Stop,
			timestamp: 1,
			..AssistantMessage::default()
		};
		sender.push(AssistantMessageEvent::Start {
			partial: message.clone(),
		});
		sender.push(AssistantMessageEvent::Done {
			reason: rusty_ai::types::DoneReason::Stop,
			message: message.clone(),
		});
		sender.end(Some(message));
		stream
	}
}

#[tokio::test]
async fn agent_forwards_provider_hooks_to_stream_function() {
	let seen = Arc::new(Mutex::new(Vec::new()));
	let payload_calls = Arc::new(AtomicUsize::new(0));
	let response_calls = Arc::new(AtomicUsize::new(0));
	let stream_event_calls = Arc::new(AtomicUsize::new(0));
	let payload_counter = Arc::clone(&payload_calls);
	let response_counter = Arc::clone(&response_calls);
	let event_counter = Arc::clone(&stream_event_calls);
	let model = Model {
		id: String::from("m"),
		name: String::from("m"),
		api: String::from("openai-completions"),
		provider: String::from("openai"),
		base_url: String::from("https://example.test"),
		..Model::default()
	};
	let agent = Agent::new(AgentOptions {
		initial_state: Some(AgentInitialState {
			model: Some(model.clone()),
			..AgentInitialState::default()
		}),
		stream_fn: Some(Arc::new(HookCapturingStream {
			seen: Arc::clone(&seen),
		})),
		on_payload: Some(rusty_ai::hooks::payload_hook(move |payload, _model| {
			payload_counter.fetch_add(1, Ordering::SeqCst);
			Some(payload)
		})),
		on_response: Some(rusty_ai::hooks::response_hook(move |_response, _model| {
			response_counter.fetch_add(1, Ordering::SeqCst);
		})),
		on_provider_stream_event: Some(rusty_ai::hooks::provider_stream_event_hook(move |_event, _model| {
			event_counter.fetch_add(1, Ordering::SeqCst);
		})),
		..AgentOptions::default()
	});
	agent.prompt_text("hi", Vec::new()).await.expect("prompt");
	let options = {
		let seen = seen.lock().unwrap();
		assert_eq!(seen.len(), 1);
		seen[0].clone()
	};
	assert!(options.on_payload.is_some());
	assert!(options.on_response.is_some());
	assert!(options.on_provider_stream_event.is_some());
	// Invoking the captured hooks forwards to the agent-provided callbacks.
	(options.on_payload.as_ref().unwrap())(json!({"model":"x"}), model.clone())
		.await
		.unwrap();
	(options.on_response.as_ref().unwrap())(
		rusty_ai::types::ProviderResponse {
			status: 200,
			headers: Default::default(),
		},
		model.clone(),
	)
	.await
	.unwrap();
	(options.on_provider_stream_event.as_ref().unwrap())(json!({"type":"response.created"}), model.clone())
		.await
		.unwrap();
	assert_eq!(payload_calls.load(Ordering::SeqCst), 1);
	assert_eq!(response_calls.load(Ordering::SeqCst), 1);
	assert_eq!(stream_event_calls.load(Ordering::SeqCst), 1);
}
