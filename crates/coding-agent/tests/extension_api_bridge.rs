use std::fs;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::{SystemTime, UNIX_EPOCH};

use rusty_coding_agent::core::extensions::loader::{ExtensionLoadOptions, load_extensions};
use rusty_coding_agent::core::extensions::runner::{ExtensionActionsHost, ExtensionUiHost};
use serde_json::{Value, json};

#[derive(Default)]
struct Recording {
	calls: Vec<(String, Value)>,
	errors: Vec<(String, String, String)>,
}

struct TestActions {
	calls: Arc<Mutex<Recording>>,
}

impl ExtensionActionsHost for TestActions {
	fn context_info(&self, _ext_index: usize) -> Value {
		json!({"cwd": "/tmp/project", "mode": "tui", "hasUI": true, "model": {"provider": "mock", "id": "m1"}})
	}

	fn dispatch_action(&self, _ext_index: usize, method: &str, args: Value) -> Result<Value, String> {
		self.calls
			.lock()
			.unwrap()
			.calls
			.push((method.to_string(), args.clone()));
		match method {
			"sendMessage" | "sendUserMessage" | "appendEntry" | "appendUsage" | "setSessionName" | "setLabel"
			| "setActiveTools" | "setThinkingLevel" | "abort" | "compact" | "waitForIdle" => Ok(Value::Null),
			"getSessionName" => Ok(json!("demo-session")),
			"exec" => Ok(json!({"output": "ok", "exitCode": 0, "cancelled": false, "truncated": false})),
			"getActiveTools" => Ok(json!(["read"])),
			"getAllTools" => Ok(json!([{"name": "read", "description": "Read", "parameters": {}, "sourceInfo": {}}])),
			"getSettings" => Ok(json!({"theme": "dark"})),
			"getCommands" => Ok(json!([{"name": "cmd", "source": "extension"}])),
			"setModel" => Ok(Value::Bool(true)),
			"getThinkingLevel" => Ok(json!("high")),
			"getSystemPrompt" => Ok(json!("system prompt")),
			"getSystemPromptOptions" => Ok(json!({"cwd": "/tmp/project"})),
			"getContextUsage" => Ok(json!({"tokens": 10, "contextWindow": 1000, "percent": 1.0})),
			"isIdle" => Ok(Value::Bool(true)),
			"isProjectTrusted" => Ok(Value::Bool(true)),
			"hasPendingMessages" => Ok(Value::Bool(false)),
			"executeTool" => Ok(json!({
				"toolCall": {"id": "", "name": "read", "arguments": {}},
				"result": {"content": [{"type": "text", "text": "file"}], "details": {}, "isError": false, "terminate": false},
				"isError": false,
			})),
			"newSession" | "fork" | "navigateTree" | "switchSession" | "reload" => Ok(json!({"cancelled": false})),
			"registerProvider" | "unregisterProvider" | "refreshVirtualModels" => Ok(Value::Null),
			"reportError" => Ok(Value::Null),
			"sessionManager.getEntries" => Ok(json!([{"id": "e1", "type": "message"}])),
			"sessionManager.getBranch" => Ok(json!([{"id": "e1", "type": "message"}])),
			"sessionManager.getLeafId" => Ok(json!("e1")),
			"sessionManager.getSessionFile" => Ok(json!("/tmp/session.jsonl")),
			"sessionManager.getSessionId" => Ok(json!("session-1")),
			"sessionManager.getSessionName" => Ok(json!("demo-session")),
			"sessionManager.getCwd" => Ok(json!("/tmp/project")),
			"modelRegistry.getAll" => Ok(json!([{"provider": "mock", "id": "m1"}])),
			"modelRegistry.getAvailable" => Ok(json!([{"provider": "mock", "id": "m1"}])),
			"modelRegistry.getModel" => Ok(json!({"provider": "mock", "id": "m1"})),
			"modelRegistry.getProvider" => Ok(json!({"id": "mock", "name": "Mock"})),
			"modelRegistry.hasConfiguredAuth" => Ok(Value::Bool(true)),
			"modelRegistry.getAllModels" => Ok(json!([{"provider": "mock", "id": "m1"}])),
			other => Err(format!("unsupported test action: {other}")),
		}
	}

	fn report_error(&self, _ext_index: usize, event: &str, message: &str, _stack: Option<&str>) {
		self.calls
			.lock()
			.unwrap()
			.errors
			.push((event.to_string(), message.to_string(), message.to_string()));
	}
}

struct TestUi {
	calls: Arc<Mutex<Recording>>,
}

impl ExtensionUiHost for TestUi {
	fn dispatch_ui(&self, _ext_index: usize, method: &str, args: Value) -> Result<Value, String> {
		self.calls
			.lock()
			.unwrap()
			.calls
			.push((format!("ui.{method}"), args.clone()));
		match method {
			"select" => Ok(json!("two")),
			"confirm" => Ok(Value::Bool(true)),
			"input" => Ok(json!("typed")),
			"editor" => Ok(json!("edited")),
			"getEditorText" => Ok(json!("editor text")),
			"getAllThemes" => Ok(json!([{"name": "dark", "path": null}])),
			"getTheme" => Ok(json!({"name": "dark"})),
			"setTheme" => Ok(json!({"success": true})),
			"getToolsExpanded" => Ok(Value::Bool(true)),
			"getEditorComponent" => Ok(Value::Null),
			"theme.fg" => Ok(Value::String(format!(
				"<fg:{}>{}",
				args.get("token").and_then(Value::as_str).unwrap_or(""),
				args.get("text").and_then(Value::as_str).unwrap_or("")
			))),
			"theme.bg" => Ok(Value::String(format!(
				"<bg:{}>{}",
				args.get("token").and_then(Value::as_str).unwrap_or(""),
				args.get("text").and_then(Value::as_str).unwrap_or("")
			))),
			"theme.bold" => Ok(Value::String(format!(
				"<b>{}",
				args.get("text").and_then(Value::as_str).unwrap_or("")
			))),
			_ if method.starts_with("theme.") => Ok(args.get("text").cloned().unwrap_or(json!(""))),
			"custom" => Ok(json!("custom-result")),
			_ => Ok(Value::Null),
		}
	}
}

fn temp_root(label: &str) -> PathBuf {
	let nanos = SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_nanos();
	let dir = std::env::temp_dir().join(format!("rusty-bridge-{label}-{nanos}"));
	fs::create_dir_all(&dir).unwrap();
	dir
}

fn write_extension(root: &std::path::Path) -> (PathBuf, PathBuf, PathBuf) {
	let agent_dir = root.join("agent");
	let cwd = root.join("project");
	let dir = agent_dir.join("extensions");
	fs::create_dir_all(&dir).unwrap();
	fs::create_dir_all(&cwd).unwrap();
	let file = dir.join("bridge.js");
	fs::write(
		&file,
		r#"
import { defineTool } from "rusty-coding-agent";
import { Type } from "typebox";

export default async function(pi) {
  await Promise.resolve();
  pi.registerFlag("bridge-flag", { type: "string", default: "yes" });
  pi.registerMarkdownTransformer((markdown, context) => `[${context.messageType}:${context.availableWidth}:${markdown}]`, { messageTypes: ["user", "assistant"] });
  pi.registerMessageRenderer("bridge-msg", (message, options, theme) => ({
    render(width) {
      return [theme.fg("accent", `render:${message.customType}:${options.expanded}:${width}`)];
    },
    handleInput(data) {},
  }));
  pi.registerEntryRenderer("bridge-entry", (entry, options, theme) => ({
    render(width) {
      return [theme.bold(`entry:${entry.customType}:${entry.data.value}`)];
    },
  }));
  pi.registerProvider("test-provider", {
    baseUrl: "http://127.0.0.1:1/v1",
    api: "openai-completions",
    models: [{ id: "m1", name: "M1" }],
  });
  pi.registerVirtualModel({
    provider: "router",
    id: "auto",
    name: "Auto",
    route: async (request) => ({ model: request.model, thinkingLevel: request.thinkingLevel, state: { routed: true } }),
  });
  pi.registerToolRenderer((toolName, next) => {
    if (toolName !== "typed_tool") return next();
    return {
    renderShell: "self",
    renderCall(args, theme, context) {
      return { render(width) { return [theme.fg("accent", `resolve-call:${args.query}:${context.toolCallId}`)]; } };
    },
    renderResult(result, options, theme, context) {
      return { render(width) { return [theme.fg("success", `resolve-result:${options.expanded}:${context.isPartial}`)]; } };
    },
  };
  });
  pi.registerTool(defineTool({
    name: "typed_tool",
    label: "Typed",
    description: "Typed tool",
    parameters: Type.Object({ query: Type.String(), limit: Type.Optional(Type.Number()) }),
    prepareArguments(args) { return { query: String(args.query).toUpperCase() }; },
    execute(toolCallId, params, signal, onUpdate, ctx) {
      return { content: [{ type: "text", text: `exec:${toolCallId}:${params.query}` }], details: { cwd: ctx.cwd } };
    },
    renderCall(args, theme, context) {
      return { render(width) { return [theme.fg("accent", `call:${args.query}:${context.toolCallId}`)]; } };
    },
    renderResult(result, options, theme, context) {
      return { render(width) { return [theme.fg("success", `result:${options.expanded}:${context.isPartial}`)]; } };
    },
  }));
  pi.on("test_run", async (event, ctx) => {
    const piMethods = [
      "isIdle", "isProjectTrusted", "hasPendingMessages", "getContextUsage",
      "getSystemPrompt", "getSystemPromptOptions", "sendMessage", "sendUserMessage",
      "appendEntry", "appendUsage", "setSessionName", "getSessionName", "setLabel",
      "exec", "getActiveTools", "getAllTools", "setActiveTools", "getSettings",
      "getCommands", "setModel", "getThinkingLevel", "setThinkingLevel", "abort",
      "compact", "executeTool", "waitForIdle", "newSession", "fork", "navigateTree",
      "switchSession", "reload",
    ].filter((name) => typeof pi[name] !== "function");
    pi.sendMessage({ customType: "pi-note", content: "x", display: false });
    pi.sendUserMessage("pi-user");
    await pi.appendEntry("pi-entry", { value: 1 });
    pi.appendUsage({ kind: "turn", provider: "mock", model: "m1", usage: { input: 1 } });
    pi.setSessionName("pi-session");
    const piName = pi.getSessionName();
    pi.setLabel("e1", "pi-label");
    const piExec = pi.exec("echo", ["pi"]);
    pi.setActiveTools(["read"]);
    const piActive = pi.getActiveTools();
    const piThinking = pi.getThinkingLevel();
    pi.setThinkingLevel("high");
    const piCommands = pi.getCommands();
    const piSettings = pi.getSettings();
    const piModel = pi.setModel({ provider: "mock", id: "m1" });
    const piTool = await pi.executeTool("read", { path: "x" });
    const piIdle = pi.isIdle();
    const piTrusted = pi.isProjectTrusted();
    const piPending = pi.hasPendingMessages();
    const piUsage = pi.getContextUsage();
    const piPrompt = pi.getSystemPrompt();
    const piPromptOptions = pi.getSystemPromptOptions();
    pi.abort();
    const piCompact = await pi.compact({ customInstructions: "short" });
    const piSessionResult = await pi.newSession({});
    const piFork = await pi.fork("e1", { position: "at" });
    const piTree = await pi.navigateTree("e1", { summarize: true });
    const piSwitch = await pi.switchSession("/tmp/s.jsonl", {});
    const piReload = await pi.reload();
    await pi.waitForIdle();
    const piModelRegistry = pi.modelRegistry.getModel("mock", "m1");
    const piSessionManager = pi.sessionManager.getLeafId();
    const ui = ctx.ui;
    const select = await ui.select("Pick", ["one", "two"], { timeout: 1000 });
    const confirm = await ui.confirm("Sure?", "Really?");
    const input = await ui.input("Name", "placeholder");
    const editor = await ui.editor("Edit", "prefill");
    ui.notify("hello", "info");
    ui.setStatus("bridge", "running");
    ui.setWorkingMessage("working");
    ui.setWorkingVisible(false);
    ui.setWorkingIndicator({ frames: ["a", "b"], intervalMs: 100 });
    ui.setHiddenThinkingLabel("thinking...");
    ui.setWidget("bridge", ["line1"], { placement: "belowEditor" });
    ui.setTitle("title");
    ui.pasteToEditor("paste");
    ui.setEditorText("editor text");
    const editorText = ui.getEditorText();
    ui.setToolsExpanded(false);
    const toolsExpanded = ui.getToolsExpanded();
    const themes = ui.getAllThemes();
    const theme = ui.getTheme("dark");
    const setTheme = ui.setTheme("dark");
    ctx.sendMessage({ customType: "bridge-note", content: "hi", display: true }, { triggerTurn: false });
    ctx.sendUserMessage("hello user", { expandPromptTemplates: false });
    pi.unregisterProvider("test-provider");
    await ctx.appendEntry("bridge-entry", { a: 1 });
    ctx.appendUsage({ kind: "turn", provider: "mock", model: "m1", usage: { input: 1 } });
    ctx.setSessionName("new-name");
    const oldName = ctx.getSessionName();
    ctx.setLabel("e1", "label");
    const execResult = ctx.exec("echo", ["hi"], { cwd: "/tmp" });
    const active = ctx.getActiveTools();
    const all = ctx.getAllTools();
    const settings = ctx.getSettings();
    ctx.setActiveTools(["read"]);
    const commands = ctx.getCommands();
    const modelResult = await ctx.setModel({ provider: "mock", id: "m1" });
    const thinking = ctx.getThinkingLevel();
    ctx.setThinkingLevel("high");
    const systemPrompt = ctx.getSystemPrompt();
    const promptOptions = ctx.getSystemPromptOptions();
    const usage = ctx.getContextUsage();
    const idle = ctx.isIdle();
    const trusted = ctx.isProjectTrusted();
    const pending = ctx.hasPendingMessages();
    const toolResult = await ctx.executeTool("read", { path: "x" });
    await ctx.waitForIdle();
    ctx.abort();
    const compactResult = await ctx.compact({ customInstructions: "short" });
    const sessionResult = await ctx.newSession({ parentSession: "p" });
    const forkResult = await ctx.fork("e1", { position: "at" });
    const treeResult = await ctx.navigateTree("e1", { summarize: true });
    const switchResult = await ctx.switchSession("/tmp/s.jsonl", {});
    const reloadResult = await ctx.reload();
    const entries = ctx.sessionManager.getEntries();
    const leaf = ctx.sessionManager.getLeafId();
    const file = ctx.sessionManager.getSessionFile();
    const sessionId = ctx.sessionManager.getSessionId();
    const name = ctx.sessionManager.getSessionName();
    const cwd = ctx.sessionManager.getCwd();
    const available = ctx.modelRegistry.getAvailable();
    const model = ctx.modelRegistry.getModel("mock", "m1");
    const auth = ctx.modelRegistry.hasConfiguredAuth({ provider: "mock" });
    const flag = pi.getFlag("bridge-flag");
    return {
      select, confirm, input, editor, editorText, toolsExpanded, themes, theme, setTheme,
      oldName, execOutput: execResult.output, execExit: execResult.exitCode, active, allCount: all.length,
      settingsTheme: settings.theme, commandsCount: commands.length, modelResult, thinking, systemPrompt,
      promptCwd: promptOptions.cwd, usageTokens: usage.tokens, idle, trusted, pending,
      toolResultText: toolResult.result.content[0].text, sessionResult, forkResult, treeResult,
      switchResult, reloadResult, entriesCount: entries.length, leaf, file, sessionId, name, cwd,
      availableCount: available.length, modelId: model.id, auth, flag,
      piMethods, piName, piExecOutput: piExec.output, piActive, piThinking,
      piCommandsCount: piCommands.length, piSettingsTheme: piSettings.theme, piModel,
      piToolText: piTool.result.content[0].text, piIdle, piTrusted, piPending,
      piUsageTokens: piUsage.tokens, piPrompt, piPromptCwd: piPromptOptions.cwd,
      piCompact, piSessionResult, piFork, piTree, piSwitch, piReload,
      piModelId: piModelRegistry.id, piLeaf: piSessionManager,
      custom: await (async () => {
        let finish;
        const pending = ui.custom((tui, theme, kb, done) => {
          finish = done;
          return { render() { return ["custom"]; }, handleInput() {} };
        });
        setTimeout(() => finish("custom-result"), 0);
        return await pending;
      })(),
    };
  });
}
"#,
	)
	.unwrap();
	(agent_dir, cwd, file)
}

#[tokio::test(flavor = "multi_thread")]
async fn bridge_exercises_api_methods_callbacks_renderers_and_events() {
	let root = temp_root("all");
	let (agent_dir, cwd, _file) = write_extension(&root);
	let result = load_extensions(ExtensionLoadOptions {
		cwd: cwd.to_string_lossy().into_owned(),
		agent_dir: agent_dir.to_string_lossy().into_owned(),
		extension_paths: Vec::new(),
		no_extensions: false,
		project_trusted: true,
		global_extension_entries: Vec::new(),
		project_extension_entries: Vec::new(),
	});
	assert!(result.errors.is_empty(), "errors: {:#?}", result.errors);
	let runner = result.runner().expect("runner");
	let recording = Arc::new(Mutex::new(Recording::default()));
	runner.set_actions_host(Some(Arc::new(TestActions {
		calls: Arc::clone(&recording),
	})));
	runner.set_ui_host(Some(Arc::new(TestUi {
		calls: Arc::clone(&recording),
	})));

	rusty_coding_agent::modes::interactive::theme::theme::init_theme(None, false);
	// Tool schema normalization + prepareArguments callback.
	let tools = runner.build_tool_definitions();
	let tool = tools.iter().find(|tool| tool.name == "typed_tool").expect("tool");
	let schema = &tool.parameters;
	assert_eq!(schema["type"], "object");
	let required = schema["required"].as_array().unwrap();
	assert!(required.iter().any(|value| value == "query"));
	assert!(!required.iter().any(|value| value == "limit"));
	assert!(!serde_json::to_string(schema).unwrap().contains("__optional"));
	let prepared = (tool.prepare_arguments.clone().unwrap())(json!({"query": "abc"}));
	assert_eq!(prepared["query"], "ABC");
	let tool_result = (tool.execute)(
		"call-9",
		prepared,
		rusty_coding_agent::core::tools::tool::ToolContext::new("/tmp/project"),
		None,
		None,
	)
	.await
	.expect("tool execute");
	assert!(!tool_result.is_error);
	assert_eq!(tool_result.details["cwd"], "/tmp/project");

	// Tool renderCall/renderResult callbacks return JS components.
	let theme = rusty_coding_agent::modes::interactive::theme::theme::theme();
	let mut render_context = rusty_coding_agent::core::tools::renderers::types::ToolRenderContext::new(
		json!({"query": "abc"}),
		"/tmp/project",
	);
	render_context.tool_call_id = "call-9".to_string();
	let mut call_component = (tool.render_call.clone().unwrap())(&json!({"query":"abc"}), &theme, &mut render_context);
	let lines = call_component.render(40);
	assert!(!lines.is_empty(), "tool renderCall lines");
	let mut result_component = (tool.render_result.clone().unwrap())(
		&rusty_coding_agent::core::tools::tool::ToolResult::text("x"),
		&rusty_coding_agent::core::tools::renderers::types::ToolRenderResultOptions {
			expanded: true,
			is_partial: false,
		},
		&theme,
		&mut render_context,
	);
	assert!(!result_component.render(40).is_empty());

	// Markdown transformers.
	let transformers = runner.markdown_transformers_for_message_type("user");
	assert_eq!(transformers.len(), 1);
	let md = transformers[0](
		"hello",
		&rusty_coding_agent::modes::interactive::components::markdown_transform::MarkdownTransformContext {
			message_type: "user",
			is_streaming: false,
			available_width: 42,
			message_id: None,
			timestamp: None,
		},
	);
	assert_eq!(md.as_deref(), Some("[user:42:hello]"));

	// Tool renderer resolver wraps the base renderers.
	let resolved = runner
		.resolve_tool_renderers("typed_tool", None)
		.expect("resolved renderers");
	assert_eq!(
		resolved.render_shell,
		Some(rusty_coding_agent::core::tools::renderers::types::RenderShell::SelfRenderer)
	);
	let mut resolved_call =
		(resolved.render_call.clone().unwrap())(&json!({"query":"abc"}), &theme, &mut render_context);
	assert_eq!(resolved_call.render(40), vec!["<fg:accent>resolve-call:abc:call-9"]);
	let mut resolved_result = (resolved.render_result.clone().unwrap())(
		&rusty_coding_agent::core::tools::tool::ToolResult::text("x"),
		&rusty_coding_agent::core::tools::renderers::types::ToolRenderResultOptions {
			expanded: true,
			is_partial: false,
		},
		&theme,
		&mut render_context,
	);
	assert_eq!(
		resolved_result.render(40),
		vec!["<fg:success>resolve-result:true:false"]
	);

	// Message and entry renderer callbacks return components.
	let renderers = runner.message_renderer_functions();
	let renderer = renderers.get("bridge-msg").expect("message renderer");
	let message = rusty_coding_agent::core::messages::CustomMessage {
		role: "custom".into(),
		custom_type: "bridge-msg".into(),
		content: json!("body"),
		display: true,
		details: None,
		timestamp: 0,
	};
	let mut component = renderer(
		&message,
		rusty_coding_agent::modes::interactive::components::custom_message::MessageRenderOptions {
			expanded: true,
			output_pad: 1,
			key_text: |key| key.to_string(),
			key_hint: |key, _| key.to_string(),
		},
	)
	.expect("message component");
	assert_eq!(component.render(30), vec!["<fg:accent>render:bridge-msg:true:30"]);
	let entry_renderers = runner.entry_renderer_functions();
	let entry_renderer = entry_renderers.get("bridge-entry").expect("entry renderer");
	let entry = rusty_coding_agent::modes::interactive::components::custom_entry::CustomEntry {
		custom_type: "bridge-entry".into(),
		data: Some(json!({"value": 7})),
	};
	let mut entry_component = entry_renderer(
		&entry,
		rusty_coding_agent::modes::interactive::components::custom_entry::EntryRenderOptions {
			expanded: false,
			key_text: |key| key.to_string(),
			key_hint: |key, _| key.to_string(),
		},
	)
	.expect("entry component");
	assert_eq!(entry_component.render(30), vec!["<b>entry:bridge-entry:7"]);

	// Provider and virtual model registrations.
	assert!(
		runner
			.providers()
			.iter()
			.any(|provider| provider.name == "test-provider")
	);
	let vm_registration = runner
		.virtual_models()
		.into_iter()
		.find(|model| model.id == "auto")
		.expect("virtual model");
	let definition = runner
		.virtual_model_definition(&vm_registration)
		.expect("virtual model definition");
	let route_model = rusty_ai::types::Model {
		id: "m1".into(),
		name: "M1".into(),
		api: "openai-completions".into(),
		provider: "mock".into(),
		base_url: "http://127.0.0.1:1/v1".into(),
		..Default::default()
	};
	let route = (definition.route)(rusty_coding_agent::core::virtual_models::ModelRouteRequest {
		model: route_model,
		thinking_level: rusty_ai::model_schema::ModelThinkingLevel::High,
		reason: rusty_coding_agent::core::virtual_models::ModelRouteReason::User,
		previous: None,
		failed: None,
		state: None,
		messages: Vec::new(),
		signal: None,
	})
	.await;
	assert_eq!(route.state, Some(json!({"routed": true})));

	let dispatch = runner.emit_event(&json!({"type": "test_run"})).await.expect("dispatch");
	assert_eq!(dispatch.results.len(), 1);
	let value = &dispatch.results[0]["result"];
	assert_eq!(value["select"], "two");
	assert_eq!(value["confirm"], true);
	assert_eq!(value["input"], "typed");
	assert_eq!(value["editor"], "edited");
	assert_eq!(value["editorText"], "editor text");
	assert_eq!(value["toolsExpanded"], true);
	assert_eq!(value["themes"][0]["name"], "dark");
	assert_eq!(value["setTheme"]["success"], true);
	assert_eq!(value["oldName"], "demo-session");
	assert_eq!(value["execOutput"], "ok");
	assert_eq!(value["execExit"], 0);
	assert_eq!(value["active"][0], "read");
	assert_eq!(value["allCount"], 1);
	assert_eq!(value["settingsTheme"], "dark");
	assert_eq!(value["commandsCount"], 1);
	assert_eq!(value["modelResult"], true);
	assert_eq!(value["thinking"], "high");
	assert_eq!(value["systemPrompt"], "system prompt");
	assert_eq!(value["promptCwd"], "/tmp/project");
	assert_eq!(value["usageTokens"], 10);
	assert_eq!(value["idle"], true);
	assert_eq!(value["trusted"], true);
	assert_eq!(value["pending"], false);
	assert_eq!(value["toolResultText"], "file");
	assert_eq!(value["sessionResult"]["cancelled"], false);
	assert_eq!(value["forkResult"]["cancelled"], false);
	assert_eq!(value["treeResult"]["cancelled"], false);
	assert_eq!(value["switchResult"]["cancelled"], false);
	assert_eq!(value["reloadResult"]["cancelled"], false);
	assert_eq!(value["entriesCount"], 1);
	assert_eq!(value["leaf"], "e1");
	assert_eq!(value["file"], "/tmp/session.jsonl");
	assert_eq!(value["sessionId"], "session-1");
	assert_eq!(value["name"], "demo-session");
	assert_eq!(value["cwd"], "/tmp/project");
	assert_eq!(value["availableCount"], 1);
	assert_eq!(value["modelId"], "m1");
	assert_eq!(value["auth"], true);
	assert_eq!(value["flag"], "yes");
	assert_eq!(value["custom"], "custom-result");
	assert_eq!(value["piMethods"], json!([]));
	assert_eq!(value["piName"], "demo-session");
	assert_eq!(value["piExecOutput"], "ok");
	assert_eq!(value["piActive"][0], "read");
	assert_eq!(value["piThinking"], "high");
	assert_eq!(value["piCommandsCount"], 1);
	assert_eq!(value["piSettingsTheme"], "dark");
	assert_eq!(value["piModel"], true);
	assert_eq!(value["piToolText"], "file");
	assert_eq!(value["piIdle"], true);
	assert_eq!(value["piTrusted"], true);
	assert_eq!(value["piPending"], false);
	assert_eq!(value["piUsageTokens"], 10);
	assert_eq!(value["piPrompt"], "system prompt");
	assert_eq!(value["piPromptCwd"], "/tmp/project");
	assert_eq!(value["piCompact"], Value::Null);
	assert_eq!(value["piSessionResult"]["cancelled"], false);
	assert_eq!(value["piFork"]["cancelled"], false);
	assert_eq!(value["piTree"]["cancelled"], false);
	assert_eq!(value["piSwitch"]["cancelled"], false);
	assert_eq!(value["piReload"]["cancelled"], false);
	assert_eq!(value["piModelId"], "m1");
	assert_eq!(value["piLeaf"], "e1");

	let calls = recording.lock().unwrap().calls.clone();
	for method in [
		"sendMessage",
		"sendUserMessage",
		"appendEntry",
		"appendUsage",
		"setSessionName",
		"setLabel",
		"exec",
		"setActiveTools",
		"setModel",
		"setThinkingLevel",
		"abort",
		"compact",
		"executeTool",
		"isIdle",
		"newSession",
		"fork",
		"navigateTree",
		"switchSession",
		"reload",
		"ui.select",
		"ui.confirm",
		"ui.input",
		"ui.editor",
		"ui.notify",
		"ui.setStatus",
		"ui.setWidget",
		"ui.setTitle",
		"ui.setEditorText",
		"ui.getEditorText",
		"ui.setToolsExpanded",
		"ui.getAllThemes",
		"ui.getTheme",
		"ui.setTheme",
		"ui.custom",
	] {
		assert!(
			calls.iter().any(|(name, _)| name == method),
			"missing host call {method}"
		);
	}
	drop(runner);
	drop(result);
	fs::remove_dir_all(&root).unwrap();
}
