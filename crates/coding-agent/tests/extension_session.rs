use std::fs;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::{SystemTime, UNIX_EPOCH};

use rusty_ai::model_schema::ModelThinkingLevel;
use rusty_ai::providers::faux::{
	FauxMessageOptions, FauxModelDefinition, FauxProviderOptions, FauxResponseStep, faux_assistant_message,
	faux_provider, faux_text, faux_tool_call,
};
use rusty_ai::types::{Message, MessageContent, ProviderResponse, SimpleStreamOptions, StopReason, TranscriptContext};
use rusty_coding_agent::core::model_runtime::{CreateModelRuntimeOptions, ModelRuntime};
use rusty_coding_agent::core::resource_loader::{DefaultResourceLoader, DefaultResourceLoaderOptions};
use rusty_coding_agent::core::sdk::{CreateAgentSessionOptions, create_agent_session};
use rusty_coding_agent::core::session_manager::SessionManager;
use rusty_coding_agent::core::settings_manager::SettingsManager;
use serde_json::{Value, json};

fn temp_root(label: &str) -> PathBuf {
	let nanos = SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_nanos();
	let dir = std::env::temp_dir().join(format!("rusty-ext-session-{label}-{nanos}"));
	fs::create_dir_all(&dir).unwrap();
	dir
}

const EXTENSION_JS: &str = r#"
export default function(pi) {
  const seen = [];
  pi.registerCommand("seen", { handler: () => seen });
  pi.on("session_start", async (event, ctx) => {
    await ctx.appendEntry("session-entry", { reason: event.reason });
    ctx.appendUsage({ kind: "session", provider: "faux", model: "faux-1", usage: { input: 2 } });
    ctx.setSessionName("Ext Session");
    const entries = ctx.sessionManager.getEntries();
    if (entries.length > 0) ctx.setLabel(entries[0].id, "first");
    const execResult = ctx.exec("printf", ["from-host"]);
    ctx.sendMessage({ customType: "ext-note", content: "hello", display: true }, { triggerTurn: false });
    seen.push({ type: "session_start", exec: execResult.output, name: ctx.getSessionName(), flag: pi.getFlag("ext-flag") });
  });
  pi.on("before_agent_start", (event) => {
    seen.push({ type: "before_agent_start", messageType: event.messageType, prompt: event.prompt, hasMessage: !!event.message });
    return {
      systemPrompt: "EXTENSION PROMPT",
      message: { customType: "before-note", content: "bonus", display: true },
    };
  });
  pi.on("input", (event) => {
    seen.push({ type: "input", text: event.text, source: event.source });
    if (event.text === "original prompt") return { action: "transform", text: "transformed prompt" };
    return { action: "continue" };
  });
  pi.on("context", (event) => {
    seen.push({ type: "context", count: event.messages.length });
    const messages = event.messages.map((message) => {
      if (message.role === "user" && Array.isArray(message.content)) {
        return {
          ...message,
          content: message.content.map((block) =>
            block && block.type === "text" ? { ...block, text: block.text + " [ctx]" } : block,
          ),
        };
      }
      return message;
    });
    return { messages };
  });
  pi.on("context_with_system", (event) => {
    seen.push({ type: "context_with_system", count: event.messages.length });
  });
  pi.on("tool_call", (event) => {
    seen.push({ type: "tool_call", toolName: event.toolName, command: event.input.command });
    if (event.toolName === "bash") event.input.command = "printf modified";
  });
  pi.on("tool_result", (event) => {
    seen.push({ type: "tool_result", toolName: event.toolName });
    const text = (event.content ?? []).map((block) => block.text ?? "").join("");
    return { content: [{ type: "text", text: "PATCHED:" + text }], isError: false };
  });
  pi.on("before_provider_request", (event) => {
    seen.push("before_provider_request");
    return { ...event.payload, injected: true };
  });
  pi.on("before_provider_headers", (event) => {
    seen.push("before_provider_headers");
    event.headers["x-ext"] = "1";
    event.headers["x-delete"] = null;
  });
  pi.on("after_provider_response", async (event, ctx) => {
    seen.push({ type: "after_provider_response", status: event.status });
    await ctx.appendEntry("response-entry", { status: event.status });
  });
  pi.on("provider_stream_event", async (event, ctx) => {
    seen.push({ type: "provider_stream_event", provider: event.provider, data: event.data });
    await ctx.appendEntry("stream-entry", { provider: event.provider });
  });
  pi.on("agent_start", async (event, ctx) => {
    seen.push({ type: "agent_start" });
    await ctx.appendEntry("agent-start-entry", {});
  });
  pi.on("agent_end", (event) => seen.push({ type: "agent_end", count: event.messages.length }));
  pi.on("turn_start", (event) => seen.push({ type: "turn_start", turnIndex: event.turnIndex }));
  pi.on("turn_end", (event) => {
    seen.push({ type: "turn_end", turnIndex: event.turnIndex, outcome: event.outcome });
    return { entries: [{ type: "custom", customType: "turn-boundary", data: { turnIndex: event.turnIndex } }] };
  });
  pi.on("agent_before_settle", (event) => {
    seen.push({ type: "agent_before_settle", outcome: event.outcome });
    return { entries: [{ type: "custom", customType: "settle-boundary", data: {} }] };
  });
  pi.on("session_before_tree", (event) => {
    seen.push({ type: "session_before_tree", targetId: event.preparation.targetId });
    if (event.preparation.label !== "allow") return { cancel: true };
  });
  pi.on("session_tree", (event) => seen.push({ type: "session_tree", newLeafId: event.newLeafId, oldLeafId: event.oldLeafId }));
  pi.on("ui_prompt_start", (event) => seen.push({ type: "ui_prompt_start", kind: event.kind }));
  pi.on("ui_prompt_end", (event) => seen.push({ type: "ui_prompt_end", kind: event.kind }));
  pi.registerCommand("askui", {
    handler: async (args, ctx) => {
      await ctx.ui.select("Pick", ["A"]);
    },
  });
  pi.registerCommand("sendtrigger", {
    handler: async (args, ctx) => {
      pi.sendMessage({ customType: "trigger-note", content: "trigger prompt", display: true }, { triggerTurn: true });
      await ctx.waitForIdle();
      await ctx.appendEntry("trigger-done", {});
    },
  });
  pi.on("message_start", () => seen.push({ type: "message_start" }));
  pi.on("message_update", () => seen.push({ type: "message_update" }));
  pi.on("message_end", () => seen.push({ type: "message_end" }));
  pi.on("tool_execution_start", () => seen.push({ type: "tool_execution_start" }));
  pi.on("tool_execution_update", () => seen.push({ type: "tool_execution_update" }));
  pi.on("tool_execution_end", () => seen.push({ type: "tool_execution_end" }));
  pi.on("agent_settled", async (event, ctx) => {
    seen.push({ type: "agent_settled", aborted: event.aborted });
    await ctx.appendEntry("settled-entry", {});
  });
  pi.on("session_before_compact", (event) => {
    seen.push({ type: "session_before_compact", reason: event.reason });
    return {
      compaction: {
        summary: "EXT SUMMARY",
        firstKeptEntryId: event.preparation.firstKeptEntryId,
        tokensBefore: event.preparation.tokensBefore,
        details: { from: "ext" },
      },
    };
  });
  pi.on("session_compact", async (event, ctx) => {
    seen.push({
      type: "session_compact",
      summary: event.compactionEntry.summary,
      fromExtension: event.fromExtension,
      reason: event.reason,
    });
    await ctx.appendEntry("compact-seen", { summary: event.compactionEntry.summary });
  });
  pi.on("user_bash", (event) => {
    seen.push({ type: "user_bash", command: event.command });
    return { result: { output: "stub-bash", exitCode: 0, cancelled: false, truncated: false } };
  });
  pi.registerTool({
    name: "ext_tool",
    label: "Ext Tool",
    description: "Extension tool",
    parameters: { type: "object", properties: { value: { type: "string" } }, required: ["value"] },
    execute: async (toolCallId, params) => ({
      content: [{ type: "text", text: "ext:" + params.value }],
      details: {},
    }),
  });
  pi.registerFlag("ext-flag", { type: "string", default: "on" });
}
"#;

#[tokio::test(flavor = "multi_thread")]
async fn session_extension_events_host_actions_tools_providers_and_compaction() {
	let root = temp_root("full");
	let cwd = root.join("project");
	let agent_dir = root.join("agent");
	let extensions_dir = agent_dir.join("extensions");
	fs::create_dir_all(&cwd).unwrap();
	fs::create_dir_all(&extensions_dir).unwrap();
	fs::write(extensions_dir.join("events.js"), EXTENSION_JS).unwrap();

	let settings = Arc::new(Mutex::new(SettingsManager::in_memory(
		serde_json::json!({"compaction": {"enabled": true, "reserveTokens": 1, "keepRecentTokens": 1}})
			.as_object()
			.unwrap()
			.clone(),
		true,
	)));
	let mut loader = DefaultResourceLoader::new(DefaultResourceLoaderOptions {
		cwd: cwd.to_string_lossy().into_owned(),
		agent_dir: agent_dir.to_string_lossy().into_owned(),
		settings_manager: Some(Arc::clone(&settings)),
		no_skills: true,
		no_prompt_templates: true,
		no_themes: true,
		no_context_files: true,
		..Default::default()
	});
	loader.reload_sync();
	assert!(loader.extension_runner().is_some(), "extension loaded");
	let loader = Arc::new(Mutex::new(loader));

	let handle = faux_provider(FauxProviderOptions {
		models: Some(vec![FauxModelDefinition {
			id: "faux-1".to_string(),
			name: Some("Faux Model".to_string()),
			..Default::default()
		}]),
		..Default::default()
	});
	let arguments = json!({"command": "printf original"});
	let captured: Arc<Mutex<Option<SimpleStreamOptions>>> = Arc::new(Mutex::new(None));
	let captured_context: Arc<Mutex<Option<TranscriptContext>>> = Arc::new(Mutex::new(None));
	let captured_options = Arc::clone(&captured);
	let captured_context_for_factory = Arc::clone(&captured_context);
	handle.set_responses(vec![
		FauxResponseStep::Factory(Arc::new(move |context, options, _state, _model| {
			*captured_context_for_factory.lock().unwrap() = Some(context);
			*captured_options.lock().unwrap() = options;
			let arguments = arguments.clone();
			Box::pin(async move {
				faux_assistant_message(
					vec![faux_tool_call(
						"bash",
						arguments.as_object().cloned().unwrap(),
						Some("call-1".to_string()),
					)],
					FauxMessageOptions {
						stop_reason: Some(StopReason::ToolUse),
						response_id: Some("resp-1".to_string()),
						timestamp: Some(0),
						..Default::default()
					},
				)
			})
		})),
		FauxResponseStep::Message(faux_assistant_message(
			vec![faux_text("done")],
			FauxMessageOptions {
				stop_reason: Some(StopReason::Stop),
				response_id: Some("resp-2".to_string()),
				timestamp: Some(1),
				..Default::default()
			},
		)),
		FauxResponseStep::Message(faux_assistant_message(
			vec![faux_text("triggered done")],
			FauxMessageOptions {
				stop_reason: Some(StopReason::Stop),
				response_id: Some("resp-3".to_string()),
				timestamp: Some(2),
				..Default::default()
			},
		)),
	]);
	let model = handle.get_model();
	let runtime = Arc::new(
		ModelRuntime::create(CreateModelRuntimeOptions {
			auth_path: Some(agent_dir.join("auth.json").to_string_lossy().into_owned()),
			models_path: Some(Some(agent_dir.join("models.json").to_string_lossy().into_owned())),
			models_store_path: Some(agent_dir.join("models-store.json").to_string_lossy().into_owned()),
			allow_model_network: Some(false),
			refresh_on_create: Some(false),
			..Default::default()
		})
		.await,
	);
	runtime.register_native_provider(Arc::new(handle.provider())).unwrap();
	runtime.set_runtime_api_key("faux", "test-key", None).await.unwrap();

	let created = create_agent_session(CreateAgentSessionOptions {
		cwd: Some(cwd.to_string_lossy().into_owned()),
		agent_dir: Some(agent_dir.to_string_lossy().into_owned()),
		model_runtime: Some(Arc::clone(&runtime)),
		model: Some(model.clone()),
		thinking_level: Some(ModelThinkingLevel::Off),
		resource_loader: Some(Arc::clone(&loader)),
		session_manager: Some(SessionManager::in_memory(&cwd.to_string_lossy()).unwrap()),
		settings_manager: Some(Arc::clone(&settings)),
		tools: Some(vec!["bash".into()]),
		..Default::default()
	})
	.await
	.expect("session creates");
	let session = created.session.clone();
	let runner = created.extensions_result.runner().expect("session extension runner");
	session.set_extension_ui_mode(
		rusty_coding_agent::core::extensions::ExtensionUiMode::Interactive,
		false,
	);

	// session_start action methods use the real session host.
	runner
		.emit_event(&json!({"type": "session_start", "reason": "startup"}))
		.await
		.expect("session_start dispatch");
	let entries = session.session_manager.lock().unwrap().get_entries();
	assert!(
		entries.iter().any(|entry| entry.get("type") == Some(&json!("custom"))
			&& entry.get("customType") == Some(&json!("session-entry")))
	);
	assert!(entries.iter().any(|entry| entry.get("type") == Some(&json!("usage"))));
	assert!(
		entries
			.iter()
			.any(|entry| entry.get("type") == Some(&json!("custom_message"))
				&& entry.get("customType") == Some(&json!("ext-note")))
	);
	assert_eq!(session.session_name().as_deref(), Some("Ext Session"));
	let first_id = entries[0].get("id").and_then(Value::as_str).unwrap().to_string();
	assert!(
		session
			.session_manager
			.lock()
			.unwrap()
			.get_label(&first_id)
			.is_some_and(|label| label == "first")
	);

	// Interactive prompt hooks: input transform, context transform, system prompt override,
	// tool_call input mutation + tool_result content replacement, turn/message/tool events.
	session.prompt("original prompt", None).await.expect("prompt completes");

	let context = captured_context.lock().unwrap().take().expect("faux context captured");
	let context_json = serde_json::to_string(&context.messages).unwrap_or_default();
	assert!(
		context_json.contains("EXTENSION PROMPT"),
		"system prompt was not applied: {}",
		context_json.chars().take(2000).collect::<String>()
	);
	let user_text = context
		.messages
		.iter()
		.filter_map(|message| match message {
			Message::User(user) => Some(match &user.content {
				MessageContent::Text(text) => text.clone(),
				MessageContent::Blocks(blocks) => blocks
					.iter()
					.filter_map(|block| match block {
						rusty_ai::ContentBlock::Text(text) => Some(text.text.clone()),
						_ => None,
					})
					.collect::<Vec<_>>()
					.join(""),
			}),
			_ => None,
		})
		.find(|text| text.contains("transformed prompt"))
		.expect("transformed user message");
	assert!(user_text.contains("[ctx]"), "context hook applied: {user_text}");
	let tool_result_message = session
		.messages()
		.into_iter()
		.find_map(|message| match message {
			rusty_coding_agent::core::compaction::AgentMessage::ToolResult(result) => Some(result),
			_ => None,
		})
		.expect("tool result");
	let tool_text = serde_json::to_string(&tool_result_message.content).unwrap();
	assert!(tool_text.contains("PATCHED:modified"), "tool result was {tool_text}");
	let entries_after = session.session_manager.lock().unwrap().get_entries();
	assert!(
		entries_after
			.iter()
			.any(|entry| entry.get("customType") == Some(&json!("before-note")))
	);

	// Provider hooks installed on the stream options.
	let options = captured.lock().unwrap().take().expect("stream options captured");
	let on_payload = options.stream.on_payload.clone().expect("on_payload");
	let payload = on_payload(json!({"original": true}), model.clone()).await.unwrap();
	assert_eq!(payload.unwrap()["injected"], true);
	let headers = options.stream.headers.clone().expect("transformed headers");
	assert_eq!(
		headers.get("x-ext").and_then(|value| value.clone()).as_deref(),
		Some("1"),
		"headers: {headers:?}"
	);
	assert_eq!(headers.get("x-delete"), Some(&None), "headers: {headers:?}");
	let on_response = options.stream.on_response.clone().expect("on_response");
	on_response(
		ProviderResponse {
			status: 201,
			headers: Default::default(),
		},
		model.clone(),
	)
	.await
	.unwrap();
	let on_stream_event = options
		.stream
		.on_provider_stream_event
		.clone()
		.expect("on_provider_stream_event");
	on_stream_event(json!({"kind": "delta", "text": "x"}), model.clone())
		.await
		.unwrap();

	// user_bash stub result.
	let bash = session.execute_bash("printf original", None, None).expect("bash");
	assert_eq!(bash.output, "stub-bash");

	// Compaction extension hook supplies the summary and receives session_compact.
	let result = session.compact(None).await.expect("compact succeeds");
	assert_eq!(result.summary, "EXT SUMMARY");
	let last = session
		.session_manager
		.lock()
		.unwrap()
		.get_entries()
		.last()
		.cloned()
		.unwrap();
	assert_eq!(last.get("customType"), Some(&json!("compact-seen")));

	let seen = runner
		.execute_command("seen", "", runner.context_info())
		.await
		.expect("seen command");
	let types = seen
		.as_array()
		.unwrap()
		.iter()
		.filter_map(|entry| entry.get("type").and_then(Value::as_str).map(str::to_string))
		.collect::<Vec<_>>();
	for expected in [
		"session_start",
		"before_agent_start",
		"input",
		"context",
		"context_with_system",
		"tool_call",
		"tool_result",
		"agent_start",
		"agent_end",
		"turn_start",
		"turn_end",
		"agent_before_settle",
		"message_start",
		"message_update",
		"message_end",
		"tool_execution_start",
		"tool_execution_end",
		"agent_settled",
		"after_provider_response",
		"provider_stream_event",
		"session_before_compact",
		"session_compact",
		"user_bash",
	] {
		assert!(
			types.iter().any(|kind| kind == expected),
			"missing event {expected}; seen={types:?}"
		);
	}
	let session_start = seen
		.as_array()
		.unwrap()
		.iter()
		.find(|entry| entry.get("type") == Some(&json!("session_start")))
		.unwrap();
	assert_eq!(session_start["exec"], "from-host");
	assert_eq!(session_start["flag"], "on");
	let before = seen
		.as_array()
		.unwrap()
		.iter()
		.find(|entry| entry.get("type") == Some(&json!("before_agent_start")))
		.unwrap();
	assert_eq!(before["prompt"], "transformed prompt");
	assert_eq!(before["messageType"], "user");
	let input_seen = seen
		.as_array()
		.unwrap()
		.iter()
		.find(|entry| entry.get("type") == Some(&json!("input")))
		.unwrap();
	assert_eq!(input_seen["text"], "original prompt");
	let compact_seen = seen
		.as_array()
		.unwrap()
		.iter()
		.find(|entry| entry.get("type") == Some(&json!("session_compact")))
		.unwrap();
	assert_eq!(compact_seen["summary"], "EXT SUMMARY");
	assert_eq!(compact_seen["fromExtension"], true);
	assert_eq!(compact_seen["reason"], "manual");
	let entries_after_prompt = session.session_manager.lock().unwrap().get_entries();
	assert!(
		entries_after_prompt
			.iter()
			.any(|entry| entry.get("customType") == Some(&json!("turn-boundary"))),
		"turn_end boundary entries were not persisted"
	);
	assert!(
		entries_after_prompt
			.iter()
			.any(|entry| entry.get("customType") == Some(&json!("settle-boundary"))),
		"agent_before_settle boundary entries were not persisted"
	);
	let branch = session.session_manager.lock().unwrap().get_branch(None);
	let user_entry_id = branch
		.iter()
		.find(|entry| {
			entry.get("type") == Some(&json!("message"))
				&& entry.get("message").and_then(|message| message.get("role")) == Some(&json!("user"))
		})
		.and_then(|entry| entry.get("id"))
		.and_then(Value::as_str)
		.unwrap()
		.to_string();
	let cancelled = session.navigate_tree(&user_entry_id, None).await.expect("cancel tree");
	assert!(cancelled.cancelled);
	let allowed = session
		.navigate_tree(
			&user_entry_id,
			Some(rusty_coding_agent::core::agent_session::NavigateTreeOptions {
				label: Some("allow".to_string()),
				..Default::default()
			}),
		)
		.await
		.expect("allow tree");
	assert!(!allowed.cancelled);
	let seen_tree = runner.execute_command("seen", "", runner.context_info()).await.unwrap();
	let tree_types = seen_tree
		.as_array()
		.unwrap()
		.iter()
		.filter_map(|entry| entry.get("type").and_then(Value::as_str).map(str::to_string))
		.collect::<Vec<_>>();
	assert!(tree_types.iter().any(|kind| kind == "session_before_tree"));
	assert!(tree_types.iter().any(|kind| kind == "session_tree"));

	runner
		.execute_command("askui", "", runner.context_info())
		.await
		.unwrap();
	runner
		.execute_command("sendtrigger", "", runner.context_info())
		.await
		.unwrap();
	let seen_trigger = runner.execute_command("seen", "", runner.context_info()).await.unwrap();
	let trigger_types = seen_trigger
		.as_array()
		.unwrap()
		.iter()
		.filter_map(|entry| entry.get("type").and_then(Value::as_str).map(str::to_string))
		.collect::<Vec<_>>();
	assert!(trigger_types.iter().any(|kind| kind == "ui_prompt_start"));
	assert!(trigger_types.iter().any(|kind| kind == "ui_prompt_end"));
	let custom_start = seen_trigger
		.as_array()
		.unwrap()
		.iter()
		.find(|entry| {
			entry.get("type") == Some(&json!("before_agent_start"))
				&& entry.get("messageType") == Some(&json!("custom"))
		})
		.expect("custom trigger before_agent_start");
	assert_eq!(custom_start["hasMessage"], true);
	let trigger_entries = session.session_manager.lock().unwrap().get_entries();
	assert!(
		trigger_entries
			.iter()
			.any(|entry| entry.get("customType") == Some(&json!("trigger-note")))
	);
	assert!(
		trigger_entries
			.iter()
			.any(|entry| entry.get("customType") == Some(&json!("trigger-done")))
	);

	drop(runner);
	drop(session);
	drop(created);
	drop(loader);
	fs::remove_dir_all(&root).unwrap();
}

#[tokio::test(flavor = "multi_thread")]
async fn services_register_extension_providers_virtual_models_and_flags() {
	use rusty_coding_agent::core::agent_session_services::{
		CreateAgentSessionServicesOptions, create_agent_session_services,
	};

	let root = temp_root("services");
	let cwd = root.join("project");
	let agent_dir = root.join("agent");
	let extensions_dir = agent_dir.join("extensions");
	fs::create_dir_all(&cwd).unwrap();
	fs::create_dir_all(&extensions_dir).unwrap();
	fs::write(
		extensions_dir.join("services.js"),
		r#"
export default function(pi) {
  pi.registerFlag("svc-flag", { description: "service flag", type: "string", default: "default" });
  pi.registerProvider("ext-provider", {
    name: "Extension Provider",
    baseUrl: "http://127.0.0.1:1/v1",
    api: "openai-completions",
    models: [{
      id: "ext-model",
      name: "Ext Model",
      api: "openai-completions",
      reasoning: false,
      input: ["text"],
      cost: { input: 0, output: 0, cacheRead: 0, cacheWrite: 0 },
      contextWindow: 128000,
      maxTokens: 4096,
    }],
  });
  pi.registerVirtualModel({
    provider: "ext-provider",
    id: "ext-virtual",
    name: "Ext Virtual",
    route: async (request) => ({ model: request.model, thinkingLevel: request.thinkingLevel }),
  });
}
"#,
	)
	.unwrap();
	let runtime = Arc::new(
		ModelRuntime::create(CreateModelRuntimeOptions {
			auth_path: Some(agent_dir.join("auth.json").to_string_lossy().into_owned()),
			models_path: Some(Some(agent_dir.join("models.json").to_string_lossy().into_owned())),
			models_store_path: Some(agent_dir.join("models-store.json").to_string_lossy().into_owned()),
			allow_model_network: Some(false),
			refresh_on_create: Some(false),
			..Default::default()
		})
		.await,
	);
	let services = create_agent_session_services(CreateAgentSessionServicesOptions {
		cwd: cwd.to_string_lossy().into_owned(),
		agent_dir: Some(agent_dir.to_string_lossy().into_owned()),
		model_runtime: Some(Arc::clone(&runtime)),
		extension_flag_values: vec![("svc-flag".to_string(), json!("from-cli"))],
		..Default::default()
	})
	.await;
	assert!(
		!services
			.diagnostics
			.iter()
			.any(|diagnostic| diagnostic.diagnostic_type == "error"),
		"diagnostics: {:#?}",
		services.diagnostics
	);
	assert!(
		runtime
			.get_registered_provider_ids()
			.contains(&"ext-provider".to_string())
	);
	let config = runtime
		.get_registered_provider_config("ext-provider")
		.expect("registered provider config");
	assert_eq!(config.name.as_deref(), Some("Extension Provider"));
	assert!(config.models.as_ref().is_some_and(|models| models.len() == 1));
	assert!(runtime.get_model("ext-provider", "ext-model").is_some());
	assert!(runtime.get_model("ext-provider", "ext-virtual").is_some());
	let runner = services.extensions_result.runner().expect("runner");
	assert_eq!(runner.get_flag_value("svc-flag"), Some(json!("from-cli")));
	drop(runner);
	drop(services);
	fs::remove_dir_all(&root).unwrap();
}
