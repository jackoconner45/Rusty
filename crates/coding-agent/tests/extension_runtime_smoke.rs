use std::fs;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::{SystemTime, UNIX_EPOCH};

use rusty_ai::types::ContentBlock;
use rusty_coding_agent::core::extensions::loader::{ExtensionLoadOptions, load_extensions};
use rusty_coding_agent::core::extensions::runner::ExtensionActionsHost;
use rusty_coding_agent::core::tools::tool::ToolContext;
use serde_json::{Value, json};

struct TestHost;

impl ExtensionActionsHost for TestHost {
	fn context_info(&self, _ext_index: usize) -> Value {
		json!({"cwd": "/tmp", "mode": "print", "hasUI": false})
	}

	fn dispatch_action(&self, _ext_index: usize, method: &str, args: Value) -> Result<Value, String> {
		match method {
			"appendEntry" => Ok(json!({"ok": true, "customType": args.get("customType")})),
			"exec" => Ok(json!({
				"output": "hello", "exitCode": 0, "cancelled": false, "truncated": false,
				"command": args.get("command").cloned().unwrap_or(Value::Null),
			})),
			"getActiveTools" => Ok(json!(["read"])),
			"getSettings" => Ok(json!({"theme": "dark"})),
			_ => Err(format!("unsupported test action: {method}")),
		}
	}
}

fn temp_dir(label: &str) -> PathBuf {
	let nanos = SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_nanos();
	let dir = std::env::temp_dir().join(format!("rusty-ext-{label}-{nanos}"));
	fs::create_dir_all(&dir).unwrap();
	dir
}

#[test]
fn loads_javascript_extension_registers_api_surfaces_and_dispatches_events() {
	let root = temp_dir("smoke");
	let agent_dir = root.join("agent");
	let extensions_dir = agent_dir.join("extensions");
	let cwd = root.join("project");
	fs::create_dir_all(&extensions_dir).unwrap();
	fs::create_dir_all(&cwd).unwrap();
	let extension = extensions_dir.join("smoke.js");
	fs::write(
		&extension,
		r#"
import { defineTool, keyText } from "rusty-coding-agent";

export default async function(pi) {
	pi.registerFlag("smoke-flag", { description: "smoke", type: "string", default: "on" });
	pi.registerCommand("smoke", {
		description: "smoke command",
		handler: async (args, ctx) => {
			ctx.ui.notify("running " + args, "info");
			return { args, flag: pi.getFlag("smoke-flag") };
		},
	});
	pi.registerShortcut("ctrl+shift+s", {
		description: "smoke shortcut",
		handler: async (ctx) => {
			return { cwd: ctx.cwd, key: keyText("app.interrupt") };
		},
	});
	pi.registerTool(defineTool({
		name: "smoke_tool",
		label: "Smoke Tool",
		description: "Returns input",
		promptSnippet: "Run smoke",
		parameters: { type: "object", properties: { input: { type: "string" } }, required: ["input"] },
		execute: async (toolCallId, params, signal, onUpdate, ctx) => {
			onUpdate?.({ content: [{ type: "text", text: "partial" }], details: {} });
			const result = await ctx.exec("echo", [params.input]);
			return {
				content: [{ type: "text", text: "tool:" + params.input + ":" + result.output }],
				details: { flag: pi.getFlag("smoke-flag"), cwd: ctx.cwd },
			};
		},
	}));
	pi.on("session_start", async (event, ctx) => {
		ctx.ui.setStatus("smoke", "started");
		await ctx.sendMessage({ customType: "smoke-note", content: "hello", display: true });
	});
	pi.on("tool_call", async (event, ctx) => {
		if (event.input.block === true) {
			return { block: true, reason: "blocked by smoke" };
		}
		event.input.touched = true;
	});
}
"#,
	)
	.unwrap();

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
	runner.set_actions_host(Some(Arc::new(TestHost)));
	assert_eq!(runner.extensions().len(), 1);
	assert_eq!(runner.get_flag_value("smoke-flag"), Some(Value::String("on".into())));
	assert!(runner.command_names().contains(&"smoke".to_string()));
	assert!(runner.get_shortcut("ctrl+shift+s").is_some());
	assert_eq!(runner.tools().len(), 1);

	let tools = runner.build_tool_definitions();
	assert_eq!(tools[0].name, "smoke_tool");
	let result = futures::executor::block_on((tools[0].execute)(
		"call-1",
		json!({"input": "x"}),
		ToolContext::new("/tmp"),
		None,
		None,
	));
	let result = result.expect("tool ok");
	assert!(!result.is_error);
	let text = result
		.content
		.iter()
		.filter_map(|block| match block {
			ContentBlock::Text(text) => Some(text.text.clone()),
			_ => None,
		})
		.collect::<Vec<_>>()
		.join("");
	assert_eq!(text, "tool:x:hello");
	assert_eq!(result.details["flag"], "on");

	let event = runner
		.emit_event_blocking(
			&json!({"type": "tool_call", "toolName": "smoke_tool", "toolCallId": "c1", "input": {"x": 1}}),
		)
		.expect("event");
	assert_eq!(event.event["input"]["touched"], true);

	let blocked = runner
		.emit_event_blocking(
			&json!({"type": "tool_call", "toolName": "smoke_tool", "toolCallId": "c2", "input": {"block": true}}),
		)
		.expect("event");
	assert_eq!(blocked.results[0]["result"]["block"], true);

	let command_result =
		futures::executor::block_on(runner.execute_command("smoke", "arg1", runner.context_info())).expect("command");
	assert_eq!(command_result["args"], "arg1");
	assert_eq!(command_result["flag"], "on");

	let shortcut_result =
		futures::executor::block_on(runner.execute_shortcut("ctrl+shift+s", runner.context_info())).expect("shortcut");
	assert_eq!(shortcut_result["cwd"], "/tmp");
	assert!(!shortcut_result["key"].as_str().unwrap().is_empty());

	fs::remove_dir_all(&root).unwrap();
}
