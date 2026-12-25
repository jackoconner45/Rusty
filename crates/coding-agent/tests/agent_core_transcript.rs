//! Faux-provider transcript smoke test for the coding-agent SDK/runtime: tool execution,
//! session JSONL persistence, settings writes, and HTML export.

use std::fs;
use std::sync::{Arc, Mutex};
use std::time::{SystemTime, UNIX_EPOCH};

use rusty_ai::model_schema::ModelThinkingLevel;
use rusty_ai::providers::faux::{
	FauxMessageOptions, FauxModelDefinition, FauxProviderOptions, FauxResponseStep, faux_assistant_message,
	faux_provider, faux_text, faux_tool_call,
};
use rusty_ai::types::StopReason;
use rusty_coding_agent::core::agent_session::{AgentSessionEvent, PromptOptions};
use rusty_coding_agent::core::compaction::AgentMessage;
use rusty_coding_agent::core::model_runtime::{CreateModelRuntimeOptions, ModelRuntime};
use rusty_coding_agent::core::sdk::{CreateAgentSessionOptions, create_agent_session};
use rusty_coding_agent::core::settings_manager::SettingsManager;
use serde_json::Value;

fn temp_dir(name: &str) -> std::path::PathBuf {
	let nanos = SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_nanos();
	let dir = std::env::temp_dir().join(format!("rusty-agent-core-{name}-{}-{nanos}", std::process::id()));
	let _ = fs::remove_dir_all(&dir);
	fs::create_dir_all(&dir).unwrap();
	dir
}

fn text_of_message(message: &AgentMessage) -> String {
	let content = match message {
		AgentMessage::System(message) => serde_json::to_value(&message.content).unwrap_or(Value::Null),
		AgentMessage::User(message) => serde_json::to_value(&message.content).unwrap_or(Value::Null),
		AgentMessage::Assistant(message) => serde_json::to_value(&message.content).unwrap_or(Value::Null),
		AgentMessage::ToolResult(message) => serde_json::to_value(&message.content).unwrap_or(Value::Null),
		_ => return String::new(),
	};
	match content {
		Value::String(text) => text,
		Value::Array(blocks) => blocks
			.iter()
			.filter(|block| block.get("type").and_then(Value::as_str) == Some("text"))
			.filter_map(|block| block.get("text").and_then(Value::as_str))
			.collect::<Vec<_>>()
			.join(""),
		_ => String::new(),
	}
}

#[tokio::test]
async fn sdk_tool_roundtrip_session_settings_and_export() {
	let dir = temp_dir("sdk");
	let cwd = dir.join("project");
	let agent_dir = dir.join("agent");
	fs::create_dir_all(&cwd).unwrap();
	fs::create_dir_all(&agent_dir).unwrap();

	let handle = faux_provider(FauxProviderOptions {
		models: Some(vec![FauxModelDefinition {
			id: "faux-1".to_string(),
			name: Some("Faux Model".to_string()),
			..Default::default()
		}]),
		..Default::default()
	});
	let arguments = serde_json::json!({"command": "printf hi"})
		.as_object()
		.cloned()
		.unwrap();
	handle.set_responses(vec![
		FauxResponseStep::Message(faux_assistant_message(
			vec![faux_tool_call("bash", arguments, Some("call-1".to_string()))],
			FauxMessageOptions {
				stop_reason: Some(StopReason::ToolUse),
				response_id: Some("resp-1".to_string()),
				timestamp: Some(0),
				..Default::default()
			},
		)),
		FauxResponseStep::Message(faux_assistant_message(
			vec![faux_text("done")],
			FauxMessageOptions {
				stop_reason: Some(StopReason::Stop),
				response_id: Some("resp-2".to_string()),
				timestamp: Some(1),
				..Default::default()
			},
		)),
	]);
	let model = handle.get_model();
	assert_eq!(model.provider, "faux");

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
		model: Some(model),
		thinking_level: Some(ModelThinkingLevel::Off),
		..Default::default()
	})
	.await
	.expect("session creates");
	let mut session = created.session;
	let events: Arc<Mutex<Vec<AgentSessionEvent>>> = Arc::new(Mutex::new(Vec::new()));
	let events_for_listener = Arc::clone(&events);
	session.subscribe(Box::new(move |event| {
		events_for_listener
			.lock()
			.unwrap_or_else(|poisoned| poisoned.into_inner())
			.push(event);
	}));

	session
		.prompt("please run", Some(PromptOptions::default()))
		.await
		.expect("prompt completes");
	session.wait_for_idle().await;

	let events = events.lock().unwrap_or_else(|poisoned| poisoned.into_inner()).clone();
	let has_tool_start = events
		.iter()
		.any(|event| matches!(event, AgentSessionEvent::ToolExecutionStart { tool_name, .. } if tool_name == "bash"));
	let has_tool_end = events.iter().any(|event| {
		matches!(
			event,
			AgentSessionEvent::ToolExecutionEnd { tool_name, is_error: false, .. } if tool_name == "bash"
		)
	});
	assert!(has_tool_start, "tool execution start event");
	assert!(has_tool_end, "tool execution end event");

	let messages = session.messages();
	let conversational: Vec<&AgentMessage> = messages
		.iter()
		.filter(|message| !matches!(message, AgentMessage::System(_)))
		.collect();
	assert!(matches!(conversational.first(), Some(AgentMessage::User(_))));
	let tool_result = messages.iter().find_map(|message| match message {
		AgentMessage::ToolResult(result) => Some(result),
		_ => None,
	});
	let tool_result = tool_result.expect("tool result message");
	assert_eq!(tool_result.tool_name, "bash");
	assert!(text_of_message(&AgentMessage::ToolResult(tool_result.clone())).contains("hi"));
	let final_assistant = messages
		.iter()
		.rev()
		.find_map(|message| match message {
			AgentMessage::Assistant(assistant) => Some(assistant),
			_ => None,
		})
		.expect("assistant message");
	assert_eq!(
		text_of_message(&AgentMessage::Assistant(final_assistant.clone())),
		"done"
	);

	let session_file = session.session_file().expect("session file persisted");
	let content = fs::read_to_string(&session_file).unwrap();
	let entries: Vec<Value> = content
		.lines()
		.filter(|line| !line.trim().is_empty())
		.map(|line| serde_json::from_str(line).unwrap())
		.collect();
	assert_eq!(entries[0]["type"], "session");
	assert_eq!(entries[0]["version"], 3);
	assert_eq!(entries[0]["id"], session.session_id());
	let message_entries: Vec<&Value> = entries.iter().filter(|entry| entry["type"] == "message").collect();
	assert!(message_entries.len() >= 4);
	let non_system_entries: Vec<&Value> = message_entries
		.iter()
		.copied()
		.filter(|entry| entry["message"]["role"] != "system")
		.collect();
	assert_eq!(non_system_entries[0]["message"]["role"], "user");
	assert_eq!(non_system_entries[1]["message"]["role"], "assistant");
	assert_eq!(non_system_entries[2]["message"]["role"], "toolResult");
	assert_eq!(non_system_entries[3]["message"]["role"], "assistant");

	{
		let mut settings = session
			.settings_manager
			.lock()
			.unwrap_or_else(|poisoned| poisoned.into_inner());
		settings.set_default_model_and_provider("faux", "faux-1");
		settings.set_thinking_level(ModelThinkingLevel::High);
		futures::executor::block_on(settings.flush());
	}
	let settings_file = agent_dir.join("settings.json");
	let parsed: Value = serde_json::from_str(&fs::read_to_string(&settings_file).unwrap()).unwrap();
	assert_eq!(parsed["defaultProvider"], "faux");
	assert_eq!(parsed["defaultModel"], "faux-1");
	assert_eq!(parsed["defaultThinkingLevel"], "high");
	let reloaded = SettingsManager::create(&cwd.to_string_lossy(), &agent_dir.to_string_lossy(), true);
	assert_eq!(reloaded.get_default_provider().as_deref(), Some("faux"));
	assert_eq!(reloaded.get_default_model().as_deref(), Some("faux-1"));

	let html_path = dir.join("session.html");
	session
		.export_to_html(Some(&html_path.to_string_lossy()), None)
		.await
		.expect("export html");
	let html = fs::read_to_string(&html_path).unwrap();
	assert!(html.contains("<!DOCTYPE html>"));
	assert!(html.contains("done"));

	session.dispose();
	let _ = fs::remove_dir_all(&dir);
}
