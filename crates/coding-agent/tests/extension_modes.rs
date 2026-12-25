use std::fs;
use std::path::PathBuf;
use std::process::Stdio;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use serde_json::{Value, json};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::process::Command;

fn temp_root(label: &str) -> PathBuf {
	let nanos = SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_nanos();
	let dir = std::env::temp_dir().join(format!("rusty-ext-modes-{label}-{nanos}"));
	fs::create_dir_all(&dir).unwrap();
	dir
}

fn prepare_environment(root: &std::path::Path) -> (PathBuf, PathBuf) {
	let home = root.join("home");
	let agent_dir = home.join(".rusty").join("agent");
	let extensions = agent_dir.join("extensions");
	let project = root.join("project");
	fs::create_dir_all(&extensions).unwrap();
	fs::create_dir_all(&project).unwrap();
	fs::write(
		agent_dir.join("models.json"),
		r#"{
  "providers": {
    "mock": {
      "name": "Mock Provider",
      "baseUrl": "http://127.0.0.1:1/v1",
      "api": "openai-completions",
      "apiKey": "$MOCK_API_KEY",
      "models": [
        {
          "id": "mock-model",
          "name": "Mock Model",
          "api": "openai-completions",
          "reasoning": false,
          "input": ["text"],
          "cost": { "input": 0, "output": 0, "cacheRead": 0, "cacheWrite": 0 },
          "contextWindow": 128000,
          "maxTokens": 4096
        }
      ]
    }
  }
}"#,
	)
	.unwrap();
	fs::write(
		extensions.join("modes.js"),
		r#"
export default function(pi) {
  pi.registerCommand("ask", {
    description: "Ask through extension UI",
    handler: async (args, ctx) => {
      const selected = await ctx.ui.select("Pick one", ["one", "two"], { timeout: 5000 });
      const confirmed = await ctx.ui.confirm("Are you sure?", "Really?", { timeout: 5000 });
      const typed = await ctx.ui.input("Type it", "placeholder", { timeout: 5000 });
      const edited = await ctx.ui.editor("Edit it", "prefill");
      ctx.ui.notify("notify-text", "warning");
      ctx.ui.setStatus("ext-key", "ext-status");
      ctx.ui.setWidget("ext-widget", ["widget-line-1", "widget-line-2"], { placement: "belowEditor" });
      ctx.ui.setTitle("ext-title");
      ctx.ui.setEditorText("editor-text");
      await ctx.appendEntry("ask-result", { selected, confirmed, typed, edited, args });
      return { selected, confirmed, typed, edited };
    },
  });
  pi.registerFlag("ext-val", { description: "Extension value flag", type: "string", default: "default-val" });
  pi.registerCommand("promptpath", {
    description: "Record the system prompt docs paths",
    handler: async (args, ctx) => {
      const prompt = ctx.getSystemPrompt();
      ctx.exec("sh", ["-c", "printf '%s' \"$1\" > sysprompt.txt", "sh", prompt]);
      return { length: prompt.length };
    },
  });
  pi.registerCommand("flagcheck", {
    description: "Emit the extension flag value",
    handler: async (args, ctx) => {
      ctx.exec("sh", ["-c", "printf " + pi.getFlag("ext-val") + " > flag.txt"]);
      return { flag: pi.getFlag("ext-val") };
    },
  });
  pi.registerCommand("record", {
    description: "Record an entry",
    handler: async (args, ctx) => {
      await ctx.appendEntry("record", { text: args });
      ctx.exec("sh", ["-c", "printf " + args + " > recorded.txt"]);
      return { recorded: args };
    },
  });
}
"#,
	)
	.unwrap();
	(home, project)
}

#[tokio::test(flavor = "multi_thread")]
async fn rpc_mode_extension_ui_protocol_and_extension_commands() {
	let root = temp_root("rpc");
	let (home, project) = prepare_environment(&root);
	let bin = env!("CARGO_BIN_EXE_rusty");
	let mut child = Command::new(bin)
		.args([
			"--mode",
			"rpc",
			"--offline",
			"--provider",
			"mock",
			"--model",
			"mock-model",
		])
		.current_dir(&project)
		.env("HOME", &home)
		.env("MOCK_API_KEY", "test-key")
		.env("TERM", "dumb")
		.stdin(Stdio::piped())
		.stdout(Stdio::piped())
		.stderr(Stdio::piped())
		.kill_on_drop(true)
		.spawn()
		.expect("spawn rusty rpc");
	let mut stdin = child.stdin.take().unwrap();
	let stdout = child.stdout.take().unwrap();
	let mut lines = BufReader::new(stdout).lines();

	async fn send(stdin: &mut tokio::process::ChildStdin, value: Value) {
		stdin.write_all(format!("{}\n", value).as_bytes()).await.unwrap();
		stdin.flush().await.unwrap();
	}

	send(
		&mut stdin,
		json!({"type": "prompt", "id": "p1", "message": "/ask hello"}),
	)
	.await;

	let mut seen_methods = Vec::<String>::new();
	let mut prompt_responded = false;
	let mut state_responded = false;
	let mut recorded_entries: Vec<Value> = Vec::new();
	let deadline = tokio::time::Instant::now() + Duration::from_secs(20);
	while !state_responded {
		let line = tokio::time::timeout_at(deadline, lines.next_line())
			.await
			.expect("rpc response timeout")
			.expect("stdout closed")
			.expect("stdout line");
		if line.trim().is_empty() {
			continue;
		}
		let value: Value = serde_json::from_str(&line).unwrap_or_else(|error| panic!("invalid json {line}: {error}"));
		match value.get("type").and_then(Value::as_str) {
			Some("extension_ui_request") => {
				let method = value.get("method").and_then(Value::as_str).unwrap_or("").to_string();
				let id = value.get("id").and_then(Value::as_str).unwrap().to_string();
				seen_methods.push(method.clone());
				match method.as_str() {
					"select" => {
						assert_eq!(value["title"], "Pick one");
						assert_eq!(value["options"], json!(["one", "two"]));
						send(
							&mut stdin,
							json!({"type": "extension_ui_response", "id": id, "value": "two"}),
						)
						.await;
					}
					"confirm" => {
						send(
							&mut stdin,
							json!({"type": "extension_ui_response", "id": id, "confirmed": true}),
						)
						.await;
					}
					"input" => {
						send(
							&mut stdin,
							json!({"type": "extension_ui_response", "id": id, "value": "typed"}),
						)
						.await;
					}
					"editor" => {
						send(
							&mut stdin,
							json!({"type": "extension_ui_response", "id": id, "value": "edited"}),
						)
						.await;
					}
					"notify" => {
						assert_eq!(value["message"], "notify-text");
						assert_eq!(value["notifyType"], "warning");
					}
					"setStatus" => {
						assert_eq!(value["statusKey"], "ext-key");
						assert_eq!(value["statusText"], "ext-status");
					}
					"setWidget" => {
						assert_eq!(value["widgetKey"], "ext-widget");
						assert_eq!(value["widgetLines"], json!(["widget-line-1", "widget-line-2"]));
						assert_eq!(value["widgetPlacement"], "belowEditor");
					}
					"setTitle" => assert_eq!(value["title"], "ext-title"),
					"set_editor_text" => assert_eq!(value["text"], "editor-text"),
					other => panic!("unexpected extension ui request {other}"),
				}
			}
			Some("response") => {
				let command = value.get("command").and_then(Value::as_str);
				let id = value.get("id").and_then(Value::as_str);
				if command == Some("prompt") && id == Some("p1") {
					assert_eq!(value["success"], true, "prompt response: {value}");
					assert_eq!(value["data"]["disposition"], "handled");
					prompt_responded = true;
					send(&mut stdin, json!({"type": "get_entries", "id": "s1"})).await;
				} else if command == Some("get_entries") && id == Some("s1") {
					assert_eq!(value["success"], true);
					recorded_entries = value["data"]["entries"].as_array().cloned().unwrap_or_default();
					state_responded = true;
				}
			}
			_ => {}
		}
	}
	assert!(prompt_responded);
	for expected in [
		"select",
		"confirm",
		"input",
		"editor",
		"notify",
		"setStatus",
		"setWidget",
		"setTitle",
		"set_editor_text",
	] {
		assert!(
			seen_methods.iter().any(|method| method == expected),
			"missing extension_ui_request {expected}: {seen_methods:?}"
		);
	}
	// The extension command recorded the dialog answers in the session.
	let ask_entry = recorded_entries
		.iter()
		.find(|entry| entry.get("customType").and_then(Value::as_str) == Some("ask-result"))
		.expect("ask-result entry");
	assert_eq!(ask_entry["data"]["selected"], "two");
	assert_eq!(ask_entry["data"]["confirmed"], true);
	assert_eq!(ask_entry["data"]["typed"], "typed");
	assert_eq!(ask_entry["data"]["edited"], "edited");
	assert_eq!(ask_entry["data"]["args"], "hello");

	drop(stdin);
	let status = tokio::time::timeout(Duration::from_secs(10), child.wait())
		.await
		.expect("rpc exit timeout")
		.expect("rpc wait");
	assert_eq!(status.code(), Some(0));
	fs::remove_dir_all(&root).unwrap();
}

#[tokio::test(flavor = "multi_thread")]
async fn print_and_json_modes_load_extensions_and_run_extension_commands() {
	let root = temp_root("printjson");
	let (home, project) = prepare_environment(&root);
	let bin = env!("CARGO_BIN_EXE_rusty");
	let session_dir = root.join("sessions");
	fs::create_dir_all(&session_dir).unwrap();

	for (label, extra_args) in [
		("print", vec!["-p".to_string()]),
		("json", vec!["--mode".to_string(), "json".to_string(), "-p".to_string()]),
	] {
		let mut clean_args: Vec<String> = Vec::new();
		clean_args.extend([
			"--offline".into(),
			"--provider".into(),
			"mock".into(),
			"--model".into(),
			"mock-model".into(),
		]);
		clean_args.extend(extra_args.iter().cloned());
		clean_args.extend([
			"--session-dir".into(),
			session_dir.to_string_lossy().into_owned(),
			format!("/record {label}"),
		]);
		let output = Command::new(bin)
			.args(&clean_args)
			.current_dir(&project)
			.env("HOME", &home)
			.env("MOCK_API_KEY", "test-key")
			.env("TERM", "dumb")
			.output()
			.await
			.unwrap_or_else(|error| panic!("spawn {label}: {error}"));
		let stdout = String::from_utf8_lossy(&output.stdout);
		let stderr = String::from_utf8_lossy(&output.stderr);
		assert!(output.status.success(), "{label} mode failed: {stderr}\n{stdout}");
		if label == "json" {
			assert!(
				stdout.contains("\"customType\":\"record\"") && stdout.contains(&format!("\"text\":\"{label}\"")),
				"json mode missing extension entry event: {stdout}"
			);
		}
		// Both modes actually ran the extension command (observable side effect in project cwd).
		let marker = fs::read_to_string(project.join("recorded.txt"))
			.unwrap_or_else(|error| panic!("{label} mode did not run extension command: {error}"));
		assert_eq!(marker, label, "{label} mode marker");
	}
	fs::remove_dir_all(&root).unwrap();
}

#[tokio::test(flavor = "multi_thread")]
async fn cli_help_lists_extension_flags_and_extension_flag_is_applied() {
	let root = temp_root("cliflags");
	let (home, project) = prepare_environment(&root);
	let bin = env!("CARGO_BIN_EXE_rusty");
	let output = Command::new(bin)
		.args(["--help", "--offline"])
		.current_dir(&project)
		.env("HOME", &home)
		.env("MOCK_API_KEY", "test-key")
		.env("TERM", "dumb")
		.output()
		.await
		.expect("run help");
	assert!(
		output.status.success(),
		"help failed: {}",
		String::from_utf8_lossy(&output.stderr)
	);
	let help = String::from_utf8_lossy(&output.stdout);
	assert!(help.contains("--extension, -e <path>"), "help: {help}");
	assert!(help.contains("--no-extensions, -ne"), "help: {help}");
	assert!(help.contains("Extension CLI Flags:"), "help: {help}");
	assert!(help.contains("--ext-val <value>"), "help: {help}");
	assert!(help.contains("Extension value flag"), "help: {help}");

	let output = Command::new(bin)
		.args([
			"--offline",
			"--provider",
			"mock",
			"--model",
			"mock-model",
			"-p",
			"--ext-val=from-cli",
			"/flagcheck",
		])
		.current_dir(&project)
		.env("HOME", &home)
		.env("MOCK_API_KEY", "test-key")
		.env("TERM", "dumb")
		.output()
		.await
		.expect("run flagcheck");
	assert!(
		output.status.success(),
		"flagcheck failed: {}",
		String::from_utf8_lossy(&output.stderr)
	);
	assert_eq!(fs::read_to_string(project.join("flag.txt")).unwrap(), "from-cli");
	fs::remove_dir_all(&root).unwrap();
}

#[tokio::test(flavor = "multi_thread")]
async fn fresh_home_startup_seeds_docs_and_examples_and_system_prompt_points_there() {
	let root = temp_root("docsseed");
	let home = root.join("home");
	let project = root.join("project");
	fs::create_dir_all(&home).unwrap();
	fs::create_dir_all(&project).unwrap();
	let agent_dir = home.join(".rusty/agent");
	fs::create_dir_all(agent_dir.join("extensions")).unwrap();
	fs::create_dir_all(agent_dir.join("docs")).unwrap();
	fs::write(agent_dir.join("docs/user-note.md"), "user note").unwrap();
	let bin = env!("CARGO_BIN_EXE_rusty");
	let output = Command::new(bin)
		.args(["--version"])
		.current_dir(&project)
		.env("HOME", &home)
		.env("TERM", "dumb")
		.output()
		.await
		.expect("run version");
	assert!(output.status.success());
	let docs_dir = agent_dir.join("docs");
	let extensions_doc = docs_dir.join("extensions.md");
	assert!(extensions_doc.is_file(), "extensions.md not seeded");
	let doc = fs::read_to_string(&extensions_doc).unwrap();
	assert!(doc.contains("QuickJS"));
	assert!(doc.contains("registerTool"));
	assert!(doc.contains("session_before_compact"));
	assert!(doc.contains("rpc-extension-ui.md"));
	let rpc_doc = docs_dir.join("rpc-extension-ui.md");
	assert!(rpc_doc.is_file());
	assert!(docs_dir.join("themes.md").is_file());
	assert!(docs_dir.join("tui.md").is_file());
	assert_eq!(fs::read_to_string(docs_dir.join("user-note.md")).unwrap(), "user note");
	let hello_js = agent_dir.join("examples/extensions/hello.js");
	assert!(hello_js.is_file(), "examples not seeded");
	let hello = fs::read_to_string(&hello_js).unwrap();
	assert!(hello.contains("registerTool"));
	assert!(agent_dir.join("examples/extensions/permission-gate.js").is_file());

	// A same-version startup preserves user edits; an older version marker refreshes bundled files.
	fs::write(&extensions_doc, "edited by user").unwrap();
	let _ = Command::new(bin)
		.args(["--version"])
		.current_dir(&project)
		.env("HOME", &home)
		.env("TERM", "dumb")
		.output()
		.await
		.unwrap();
	assert_eq!(fs::read_to_string(&extensions_doc).unwrap(), "edited by user");
	fs::write(docs_dir.join(".bundled-version"), "0.0.0-old").unwrap();
	let _ = Command::new(bin)
		.args(["--version"])
		.current_dir(&project)
		.env("HOME", &home)
		.env("TERM", "dumb")
		.output()
		.await
		.unwrap();
	assert!(fs::read_to_string(&extensions_doc).unwrap().contains("QuickJS"));
	assert_eq!(fs::read_to_string(docs_dir.join("user-note.md")).unwrap(), "user note");

	// System prompt points the agent at the seeded docs and examples paths, and the extension
	// command can be run in print mode to read its own system prompt.
	fs::write(
		agent_dir.join("models.json"),
		r#"{"providers":{"mock":{"name":"Mock Provider","baseUrl":"http://127.0.0.1:1/v1","api":"openai-completions","apiKey":"$MOCK_API_KEY","models":[{"id":"mock-model","name":"Mock Model","api":"openai-completions","reasoning":false,"input":["text"],"cost":{"input":0,"output":0,"cacheRead":0,"cacheWrite":0},"contextWindow":128000,"maxTokens":4096}]}}}"#,
	)
	.unwrap();
	fs::write(
		agent_dir.join("extensions/modes.js"),
		r#"
export default function(pi) {
  pi.registerCommand("promptpath", {
    description: "Record the system prompt docs paths",
    handler: async (args, ctx) => {
      const prompt = ctx.getSystemPrompt();
      ctx.exec("sh", ["-c", "printf '%s' \"$1\" > sysprompt.txt", "sh", prompt]);
    },
  });
}
"#,
	)
	.unwrap();
	let output = Command::new(bin)
		.args([
			"--offline",
			"--provider",
			"mock",
			"--model",
			"mock-model",
			"-p",
			"/promptpath",
		])
		.current_dir(&project)
		.env("HOME", &home)
		.env("MOCK_API_KEY", "test-key")
		.env("TERM", "dumb")
		.output()
		.await
		.expect("run promptpath");
	assert!(output.status.success(), "{}", String::from_utf8_lossy(&output.stderr));
	let prompt = fs::read_to_string(project.join("sysprompt.txt")).unwrap();
	assert!(
		prompt.contains(&format!("Additional docs: {}", docs_dir.to_string_lossy())),
		"prompt missing docs path: {prompt}"
	);
	assert!(
		prompt.contains(&format!("Examples: {}", agent_dir.join("examples").to_string_lossy())),
		"prompt missing examples path: {prompt}"
	);
	assert!(prompt.contains("docs/extensions.md"));
	assert!(prompt.contains("examples/extensions/"));

	// Seeded example is a valid .js extension that registers its tool.
	let loaded = rusty_coding_agent::core::extensions::loader::load_extensions(
		rusty_coding_agent::core::extensions::ExtensionLoadOptions {
			cwd: project.to_string_lossy().into_owned(),
			agent_dir: agent_dir.to_string_lossy().into_owned(),
			extension_paths: vec![hello_js.to_string_lossy().into_owned()],
			no_extensions: true,
			project_trusted: true,
			global_extension_entries: Vec::new(),
			project_extension_entries: Vec::new(),
		},
	);
	assert!(loaded.errors.is_empty(), "errors: {:#?}", loaded.errors);
	let runner = loaded.runner().expect("runner");
	assert!(runner.tools().iter().any(|tool| tool.name == "hello"));
	drop(runner);
	drop(loaded);
	fs::remove_dir_all(&root).unwrap();
}

fn tmux_available() -> bool {
	std::process::Command::new("tmux").arg("-V").output().is_ok()
}

fn capture(socket: &str, session: &str) -> String {
	let output = std::process::Command::new("tmux")
		.args(["-L", socket, "capture-pane", "-t", session, "-p"])
		.output()
		.expect("tmux capture");
	String::from_utf8_lossy(&output.stdout).into_owned()
}

fn wait_for(socket: &str, session: &str, needle: &str) {
	let deadline = std::time::Instant::now() + Duration::from_secs(15);
	loop {
		let text = capture(socket, session);
		if text.contains(needle) {
			return;
		}
		if std::time::Instant::now() >= deadline {
			panic!("timed out waiting for {needle:?}; last capture:\n{text}");
		}
		std::thread::sleep(Duration::from_millis(50));
	}
}

fn send_keys(socket: &str, session: &str, args: &[&str]) {
	let status = std::process::Command::new("tmux")
		.args(["-L", socket, "send-keys", "-t", session])
		.args(args)
		.status()
		.expect("tmux send-keys");
	assert!(status.success());
}

#[test]
fn interactive_mode_extension_widgets_status_dialogs_commands_and_shortcuts() {
	if !tmux_available() {
		return;
	}
	let root = temp_root("tmux");
	let (home, project) = prepare_environment(&root);
	fs::write(
		home.join(".rusty/agent/extensions/modes.js"),
		r#"
export default function(pi) {
  pi.on("session_start", (event, ctx) => {
    ctx.ui.setWidget("start-widget", ["startup-widget-line"], { placement: "belowEditor" });
    ctx.ui.setStatus("start-key", "startup-status");
    ctx.ui.setHeader((tui, theme) => ({ render(width) { return ["CUSTOM_HEADER_LINE"]; } }));
    ctx.ui.setFooter((tui, theme, footerData) => ({ render(width) { return ["CUSTOM_FOOTER_LINE", ...Object.values(footerData.getExtensionStatuses())]; } }));
    ctx.ui.onTerminalInput((data) => {
      if (data === "q") {
        ctx.ui.setStatus("terminal-key", "terminal-consumed");
        return { consume: true };
      }
    });
    ctx.ui.addAutocompleteProvider((current) => ({
      triggerCharacters: ['#'],
      getSuggestions(lines, cursorLine, cursorCol, options) {
        const before = (lines[cursorLine] ?? "").slice(0, cursorCol);
        if (before.endsWith('#')) return { items: [{ value: '#42', label: '#42', description: 'Issue 42' }], prefix: '#' };
        return null;
      },
      applyCompletion(lines, cursorLine, cursorCol, item, prefix) {
        return current.applyCompletion(lines, cursorLine, cursorCol, item, prefix);
      },
    }));
  });
  pi.registerShortcut("ctrl+y", {
    description: "Extension shortcut",
    handler: (ctx) => {
      ctx.ui.setStatus("shortcut-key", "shortcut-fired");
    },
  });
  pi.registerCommand("custom", {
    description: "Custom component",
    handler: async (args, ctx) => {
      const result = await ctx.ui.custom((tui, theme, kb, done) => ({
        render(width) { return ["CUSTOM_COMPONENT_LINE"]; },
        handleInput(data) { if (data === "\r" || data === "\n") done("CUSTOM_DONE"); },
      }));
      ctx.ui.setStatus("custom-result", "result:" + result);
    },
  });
  pi.registerCommand("customoverlay", {
    description: "Custom overlay component",
    handler: async (args, ctx) => {
      const result = await ctx.ui.custom((tui, theme, kb, done) => ({
        render(width) { return ["CUSTOM_OVERLAY_LINE"]; },
        handleInput(data) { if (data === "\r" || data === "\n") done("OVERLAY_DONE"); },
      }), { overlay: true, overlayOptions: { anchor: "center", width: 40 } });
      ctx.ui.setStatus("custom-overlay-result", "result:" + result);
    },
  });
  pi.registerCommand("editorcheck", {
    description: "Set and inspect custom editor",
    handler: async (args, ctx) => {
      const factory = (tui, theme, kb) => ({
        render(width) { return ["CUSTOM_EDITOR_LINE"]; },
        handleInput() {},
        invalidate() {},
      });
      ctx.ui.setEditorComponent(factory);
      ctx.ui.notify("editor-get:" + (ctx.ui.getEditorComponent() === factory), "info");
    },
  });
  pi.registerCommand("ask", {
    description: "Ask dialog",
    handler: async (args, ctx) => {
      const selected = await ctx.ui.select("Pick Color", ["red", "blue"], { timeout: 10000 });
      const typed = await ctx.ui.input("Your Name", "placeholder", { timeout: 10000 });
      ctx.ui.setWidget("result-widget", ["result:" + selected + ":" + typed], { placement: "belowEditor" });
      ctx.ui.setStatus("result-key", "got-" + selected);
      ctx.ui.notify("command done", "info");
      await ctx.appendEntry("tui-result", { selected, typed });
    },
  });
}
"#,
	)
	.unwrap();
	fs::write(
		home.join(".rusty/agent/settings.json"),
		r#"{"defaultProjectTrust":"always"}"#,
	)
	.unwrap();
	let socket = format!("rusty-ext-test-{}", std::process::id());
	let session = "extension-test";
	let script = root.join("run.sh");
	fs::write(
		&script,
		format!(
			"#!/bin/sh\ncd {}\nexec env -i PATH={} HOME={} TERM=xterm-256color COLORTERM=truecolor SHELL=/bin/bash MOCK_API_KEY=test-key {} --offline --provider mock --model mock-model\n",
			shell_quote(&project.to_string_lossy()),
			shell_quote(&std::env::var("PATH").unwrap_or_default()),
			shell_quote(&home.to_string_lossy()),
			shell_quote(env!("CARGO_BIN_EXE_rusty")),
		),
	)
	.unwrap();
	#[cfg(unix)]
	{
		use std::os::unix::fs::PermissionsExt;
		let mut permissions = fs::metadata(&script).unwrap().permissions();
		permissions.set_mode(0o755);
		fs::set_permissions(&script, permissions).unwrap();
	}
	let status = std::process::Command::new("tmux")
		.args([
			"-L",
			&socket,
			"new-session",
			"-d",
			"-s",
			session,
			"-x",
			"100",
			"-y",
			"30",
			&script.to_string_lossy(),
		])
		.status()
		.expect("tmux new-session");
	assert!(status.success());
	wait_for(&socket, session, "startup-widget-line");
	wait_for(&socket, session, "startup-status");
	wait_for(&socket, session, "CUSTOM_HEADER_LINE");
	wait_for(&socket, session, "CUSTOM_FOOTER_LINE");
	send_keys(&socket, session, &["-l", "/ask"]);
	send_keys(&socket, session, &["Enter"]);
	wait_for(&socket, session, "Pick Color");
	wait_for(&socket, session, "red");
	send_keys(&socket, session, &["Enter"]);
	wait_for(&socket, session, "Your Name");
	send_keys(&socket, session, &["-l", "Alice"]);
	send_keys(&socket, session, &["Enter"]);
	wait_for(&socket, session, "result:red:Alice");
	wait_for(&socket, session, "got-red");
	wait_for(&socket, session, "command done");
	send_keys(&socket, session, &["C-y"]);
	wait_for(&socket, session, "shortcut-fired");
	send_keys(&socket, session, &["-l", "q"]);
	wait_for(&socket, session, "terminal-consumed");
	send_keys(&socket, session, &["-l", "/custom"]);
	send_keys(&socket, session, &["Enter"]);
	wait_for(&socket, session, "CUSTOM_COMPONENT_LINE");
	send_keys(&socket, session, &["Enter"]);
	wait_for(&socket, session, "result:CUSTOM_DONE");
	send_keys(&socket, session, &["-l", "/customoverlay"]);
	send_keys(&socket, session, &["Enter"]);
	wait_for(&socket, session, "CUSTOM_OVERLAY_LINE");
	send_keys(&socket, session, &["Enter"]);
	wait_for(&socket, session, "result:OVERLAY_DONE");
	send_keys(&socket, session, &["-l", "/editorcheck"]);
	send_keys(&socket, session, &["Enter"]);
	wait_for(&socket, session, "editor-get:true");
	wait_for(&socket, session, "CUSTOM_EDITOR_LINE");
	let _ = std::process::Command::new("tmux")
		.args(["-L", &socket, "kill-server"])
		.status();
	fs::remove_dir_all(&root).unwrap();
}

fn basic_mock_models(agent_dir: &std::path::Path) {
	fs::create_dir_all(agent_dir).unwrap();
	fs::write(
		agent_dir.join("models.json"),
		r#"{"providers":{"mock":{"name":"Mock Provider","baseUrl":"http://127.0.0.1:1/v1","api":"openai-completions","apiKey":"$MOCK_API_KEY","models":[{"id":"mock-model","name":"Mock Model","api":"openai-completions","reasoning":false,"input":["text"],"cost":{"input":0,"output":0,"cacheRead":0,"cacheWrite":0},"contextWindow":128000,"maxTokens":4096}]}}}"#,
	)
	.unwrap();
}

#[tokio::test(flavor = "multi_thread")]
async fn project_trust_event_can_grant_trust_and_load_project_extensions() {
	let root = temp_root("trust");
	let home = root.join("home");
	let agent_dir = home.join(".rusty/agent");
	let extensions = agent_dir.join("extensions");
	let project = root.join("project");
	fs::create_dir_all(&extensions).unwrap();
	fs::create_dir_all(project.join(".rusty/extensions")).unwrap();
	fs::create_dir_all(project.join(".rusty")).unwrap();
	fs::write(project.join(".rusty/settings.json"), "{}").unwrap();
	basic_mock_models(&agent_dir);
	fs::write(agent_dir.join("settings.json"), r#"{"defaultProjectTrust":"never"}"#).unwrap();
	fs::write(
		extensions.join("trust.js"),
		r#"export default function(pi) { pi.on("project_trust", (event) => { globalThis.__trust_seen = event.cwd; return { trusted: "yes", remember: true }; }); }"#,
	)
	.unwrap();
	fs::write(
		project.join(".rusty/extensions/project.js"),
		r#"export default function(pi) { pi.registerCommand("projcmd", { handler: (args, ctx) => { ctx.exec("sh", ["-c", "printf trusted > trusted.txt"]); } }); }"#,
	)
	.unwrap();
	let bin = env!("CARGO_BIN_EXE_rusty");
	let output = Command::new(bin)
		.args([
			"--offline",
			"--provider",
			"mock",
			"--model",
			"mock-model",
			"-p",
			"/projcmd",
		])
		.current_dir(&project)
		.env("HOME", &home)
		.env("MOCK_API_KEY", "test-key")
		.env("TERM", "dumb")
		.output()
		.await
		.expect("run project trust extension");
	assert!(output.status.success(), "{}", String::from_utf8_lossy(&output.stderr));
	assert_eq!(fs::read_to_string(project.join("trusted.txt")).unwrap(), "trusted");
	let trust = fs::read_to_string(agent_dir.join("trust.json")).unwrap();
	assert!(trust.contains("true"), "trust store: {trust}");

	// A project_trust handler returning "no" prevents project extensions from loading.
	let deny_project = root.join("deny");
	fs::create_dir_all(deny_project.join(".rusty/extensions")).unwrap();
	fs::write(deny_project.join(".rusty/settings.json"), "{}").unwrap();
	fs::remove_file(extensions.join("trust.js")).unwrap();
	fs::write(
		extensions.join("deny.js"),
		r#"export default function(pi) { pi.on("project_trust", () => ({ trusted: "no", remember: true })); }"#,
	)
	.unwrap();
	fs::write(
		deny_project.join(".rusty/extensions/project.js"),
		r#"export default function(pi) { pi.registerCommand("deniedcmd", { handler: (args, ctx) => { ctx.exec("sh", ["-c", "printf denied > denied.txt"]); } }); }"#,
	)
	.unwrap();
	let output = Command::new(bin)
		.args([
			"--offline",
			"--provider",
			"mock",
			"--model",
			"mock-model",
			"-p",
			"/deniedcmd",
		])
		.current_dir(&deny_project)
		.env("HOME", &home)
		.env("MOCK_API_KEY", "test-key")
		.env("TERM", "dumb")
		.output()
		.await
		.expect("run deny trust extension");
	let _ = output;
	assert!(!deny_project.join("denied.txt").exists());
	let trust = fs::read_to_string(agent_dir.join("trust.json")).unwrap();
	assert!(trust.contains("false"), "trust store: {trust}");
	fs::remove_dir_all(&root).unwrap();
}

#[tokio::test(flavor = "multi_thread")]
async fn resources_discover_paths_reach_system_prompt_in_print_mode() {
	let root = temp_root("resources");
	let home = root.join("home");
	let agent_dir = home.join(".rusty/agent");
	let extensions = agent_dir.join("extensions");
	let project = root.join("project");
	let skill_dir = root.join("dynamic-skill");
	fs::create_dir_all(&extensions).unwrap();
	fs::create_dir_all(&project).unwrap();
	fs::create_dir_all(&skill_dir).unwrap();
	basic_mock_models(&agent_dir);
	fs::write(
		skill_dir.join("SKILL.md"),
		"---\nname: dynamic-integration\ndescription: Integration dynamic skill\n---\nUse me.\n",
	)
	.unwrap();
	let skill_file = skill_dir.join("SKILL.md");
	fs::write(
		extensions.join("resources.js"),
		format!(
			r#"export default function(pi) {{
  pi.on("resources_discover", () => ({{ skillPaths: [{}] }}));
  pi.registerCommand("promptdump", {{
    handler: (args, ctx) => {{
      ctx.exec("sh", ["-c", "printf '%s' \"$1\" > prompt.txt", "sh", ctx.getSystemPrompt()]);
    }},
  }});
}}
"#,
			serde_json::to_string(&skill_file.to_string_lossy().into_owned()).unwrap()
		),
	)
	.unwrap();
	let bin = env!("CARGO_BIN_EXE_rusty");
	let output = Command::new(bin)
		.args([
			"--offline",
			"--provider",
			"mock",
			"--model",
			"mock-model",
			"-p",
			"/promptdump",
		])
		.current_dir(&project)
		.env("HOME", &home)
		.env("MOCK_API_KEY", "test-key")
		.env("TERM", "dumb")
		.output()
		.await
		.expect("run resources discover integration");
	assert!(output.status.success(), "{}", String::from_utf8_lossy(&output.stderr));
	let prompt = fs::read_to_string(project.join("prompt.txt")).unwrap();
	assert!(
		prompt.contains("dynamic-integration"),
		"prompt missing discovered skill: {prompt}"
	);
	fs::remove_dir_all(&root).unwrap();
}

fn shell_quote(value: &str) -> String {
	format!("'{}'", value.replace('\'', "'\\''"))
}
