//! Ports of `packages/coding-agent/test/compaction*.test.ts`,
//! `branch-summarization.test.ts`, and the compaction parts of the
//! session-context tests.

use std::sync::{Arc, Mutex};

use rusty_ai::model_schema::CacheRetention;
use rusty_ai::utils::event_stream::create_assistant_message_event_stream;
use rusty_ai::{
	AssistantMessage, AssistantMessageEvent, ContentBlock, DoneReason, MessageContent, Model, StopReason, TextContent,
	ToolCall, TranscriptContext, Usage,
};
use rusty_coding_agent::core::compaction::{
	AgentMessage, CompactionSettings, DEFAULT_COMPACTION_SETTINGS, StreamFn, SummaryOptions, build_session_context,
	calculate_context_tokens, compact, estimate_context_tokens, find_cut_point, generate_branch_summary,
	generate_summary, generate_summary_with_usage, get_last_assistant_usage, prepare_branch_entries,
	prepare_compaction, serialize_conversation, should_compact,
};
use rusty_coding_agent::core::session_manager::SessionEntry;
use serde_json::{Value, json};

// ============================================================================
// Fixtures
// ============================================================================

#[derive(Default)]
struct EntryBuilder {
	counter: usize,
	last_id: Option<String>,
}

impl EntryBuilder {
	fn new() -> Self {
		Self::default()
	}

	fn next(&mut self) -> String {
		let id = format!("test-id-{}", self.counter);
		self.counter += 1;
		id
	}

	fn message(&mut self, message: Value) -> SessionEntry {
		let id = self.next();
		let entry = json!({
			"type": "message",
			"id": id,
			"parentId": self.last_id,
			"timestamp": "2025-01-01T00:00:00.000Z",
			"message": message,
		});
		self.last_id = Some(id);
		entry.as_object().unwrap().clone()
	}

	fn user(&mut self, text: &str) -> SessionEntry {
		self.message(json!({"role": "user", "content": text, "timestamp": 0}))
	}

	fn assistant(&mut self, text: &str, usage: Option<Value>) -> SessionEntry {
		self.message(assistant_message(text, usage))
	}

	fn custom_message(&mut self, content: &str) -> SessionEntry {
		let id = self.next();
		let entry = json!({
			"type": "custom_message",
			"id": id,
			"parentId": self.last_id,
			"timestamp": "2025-01-01T00:00:00.000Z",
			"customType": "test",
			"content": content,
			"display": true,
		});
		self.last_id = Some(id);
		entry.as_object().unwrap().clone()
	}

	fn compaction(&mut self, summary: &str, first_kept_entry_id: &str) -> SessionEntry {
		let id = self.next();
		let entry = json!({
			"type": "compaction",
			"id": id,
			"parentId": self.last_id,
			"timestamp": "2025-01-01T00:00:00.000Z",
			"summary": summary,
			"firstKeptEntryId": first_kept_entry_id,
			"tokensBefore": 10000,
		});
		self.last_id = Some(id);
		entry.as_object().unwrap().clone()
	}

	fn model_change(&mut self, provider: &str, model_id: &str) -> SessionEntry {
		let id = self.next();
		let entry = json!({
			"type": "model_change",
			"id": id,
			"parentId": self.last_id,
			"timestamp": "2025-01-01T00:00:00.000Z",
			"provider": provider,
			"modelId": model_id,
		});
		self.last_id = Some(id);
		entry.as_object().unwrap().clone()
	}

	fn thinking_level(&mut self, level: &str) -> SessionEntry {
		let id = self.next();
		let entry = json!({
			"type": "thinking_level_change",
			"id": id,
			"parentId": self.last_id,
			"timestamp": "2025-01-01T00:00:00.000Z",
			"thinkingLevel": level,
		});
		self.last_id = Some(id);
		entry.as_object().unwrap().clone()
	}
}

fn usage(input: f64, output: f64, cache_read: f64, cache_write: f64) -> Usage {
	Usage {
		input,
		output,
		cache_read,
		cache_write,
		total_tokens: input + output + cache_read + cache_write,
		..Usage::zero()
	}
}

fn usage_json(input: f64, output: f64, cache_read: f64, cache_write: f64) -> Value {
	json!({
		"input": input,
		"output": output,
		"cacheRead": cache_read,
		"cacheWrite": cache_write,
		"totalTokens": input + output + cache_read + cache_write,
		"cost": {"input": 0, "output": 0, "cacheRead": 0, "cacheWrite": 0, "total": 0},
	})
}

fn assistant_message(text: &str, usage: Option<Value>) -> Value {
	json!({
		"role": "assistant",
		"content": [{"type": "text", "text": text}],
		"usage": usage.unwrap_or_else(|| usage_json(100.0, 50.0, 0.0, 0.0)),
		"stopReason": "stop",
		"timestamp": 0,
		"api": "anthropic-messages",
		"provider": "anthropic",
		"model": "claude-sonnet-4-5",
	})
}

fn test_model(reasoning: bool) -> Model {
	Model {
		id: if reasoning { "reasoning-model" } else { "test-model" }.to_string(),
		name: "Test Model".to_string(),
		api: "anthropic-messages".to_string(),
		provider: "anthropic".to_string(),
		base_url: "https://api.anthropic.com".to_string(),
		reasoning,
		context_window: 200_000.0,
		max_tokens: 8192.0,
		..Model::default()
	}
}

fn summary_response(content: Vec<ContentBlock>, stop_reason: StopReason) -> AssistantMessage {
	AssistantMessage {
		content,
		api: "anthropic-messages".to_string(),
		provider: "anthropic".to_string(),
		model: "claude-sonnet-4-5".to_string(),
		usage: usage(10.0, 10.0, 0.0, 0.0),
		stop_reason,
		..AssistantMessage::default()
	}
}

fn text_response(text: &str) -> AssistantMessage {
	summary_response(
		vec![ContentBlock::Text(TextContent {
			text: text.to_string(),
			text_signature: None,
		})],
		StopReason::Stop,
	)
}

type CapturedOptions = Arc<
	Mutex<
		Vec<(
			Option<rusty_ai::model_schema::ThinkingLevel>,
			Option<rusty_ai::ToolChoice>,
			Option<CacheRetention>,
			Option<String>,
		)>,
	>,
>;

fn streaming_fn(
	response: AssistantMessage,
	captured: Option<CapturedOptions>,
) -> impl Fn(&Model, TranscriptContext, rusty_ai::SimpleStreamOptions) -> rusty_ai::AssistantMessageEventStream {
	move |_model, _context, options| {
		if let Some(captured) = &captured {
			captured.lock().unwrap().push((
				options.reasoning,
				options.tool_choice,
				options.stream.cache_retention,
				options.stream.session_id.clone(),
			));
		}
		let (mut sender, stream) = create_assistant_message_event_stream();
		let reason = match response.stop_reason {
			StopReason::Length => DoneReason::Length,
			StopReason::ToolUse => DoneReason::ToolUse,
			_ => DoneReason::Stop,
		};
		sender.push(AssistantMessageEvent::Done {
			reason,
			message: response.clone(),
		});
		stream
	}
}

fn extract_text(messages: &[AgentMessage]) -> String {
	messages
		.iter()
		.map(|message| match message {
			AgentMessage::User(user) => match &user.content {
				MessageContent::Text(text) => text.clone(),
				MessageContent::Blocks(blocks) => blocks
					.iter()
					.filter_map(|block| match block {
						ContentBlock::Text(value) => Some(value.text.clone()),
						_ => None,
					})
					.collect::<Vec<_>>()
					.join(" "),
			},
			AgentMessage::Assistant(assistant) => assistant
				.content
				.iter()
				.filter_map(|block| match block {
					ContentBlock::Text(value) => Some(value.text.clone()),
					_ => None,
				})
				.collect::<Vec<_>>()
				.join(" "),
			AgentMessage::BranchSummary(value) => value.summary.clone(),
			AgentMessage::CompactionSummary(value) => value.summary.clone(),
			AgentMessage::Custom(value) => match &value.content {
				MessageContent::Text(text) => text.clone(),
				MessageContent::Blocks(blocks) => blocks
					.iter()
					.filter_map(|block| match block {
						ContentBlock::Text(value) => Some(value.text.clone()),
						_ => None,
					})
					.collect::<Vec<_>>()
					.join(" "),
			},
			AgentMessage::ToolResult(result) => result
				.content
				.iter()
				.filter_map(|block| match block {
					ContentBlock::Text(value) => Some(value.text.clone()),
					_ => None,
				})
				.collect::<Vec<_>>()
				.join(" "),
			AgentMessage::BashExecution(value) => format!("{}\n{}", value.command, value.output),
			AgentMessage::System(_) => String::new(),
		})
		.collect::<Vec<_>>()
		.join("\n")
}

// ============================================================================
// Token calculation
// ============================================================================

#[test]
fn calculates_context_tokens_from_usage() {
	assert_eq!(calculate_context_tokens(&usage(1000.0, 500.0, 200.0, 100.0)), 1800.0);
	assert_eq!(calculate_context_tokens(&usage(0.0, 0.0, 0.0, 0.0)), 0.0);
}

#[test]
fn finds_last_non_aborted_assistant_usage() {
	let mut builder = EntryBuilder::new();
	let entries = vec![
		builder.user("Hello"),
		builder.assistant("Hi", Some(usage_json(100.0, 50.0, 0.0, 0.0))),
		builder.user("How are you?"),
		builder.assistant("Good", Some(usage_json(200.0, 100.0, 0.0, 0.0))),
	];
	assert_eq!(get_last_assistant_usage(&entries).unwrap().input, 200.0);
}

#[test]
fn skips_aborted_and_zero_usage() {
	let mut builder = EntryBuilder::new();
	let mut aborted = assistant_message("Aborted", Some(usage_json(300.0, 150.0, 0.0, 0.0)));
	aborted["stopReason"] = json!("aborted");
	let entries = vec![
		builder.user("Hello"),
		builder.assistant("Hi", Some(usage_json(100.0, 50.0, 0.0, 0.0))),
		builder.user("How are you?"),
		builder.message(aborted),
		builder.user("continue"),
		builder.assistant("Partial", Some(usage_json(0.0, 0.0, 0.0, 0.0))),
	];
	assert_eq!(get_last_assistant_usage(&entries).unwrap().input, 100.0);

	let mut only_user = EntryBuilder::new();
	assert!(get_last_assistant_usage(&[only_user.user("Hello")]).is_none());
}

#[test]
fn estimates_context_tokens_from_anchor() {
	let mut builder = EntryBuilder::new();
	let entries = [
		builder.user("Hello"),
		builder.assistant("Hi", Some(usage_json(100.0, 50.0, 0.0, 0.0))),
		builder.user("continue"),
		builder.assistant("Partial thinking", Some(usage_json(0.0, 0.0, 0.0, 0.0))),
	];
	let messages: Vec<AgentMessage> = entries
		.iter()
		.filter_map(|entry| entry.get("message").and_then(AgentMessage::from_json))
		.collect();
	let estimate = estimate_context_tokens(&messages);
	assert_eq!(estimate.usage_tokens, 150.0);
	assert_eq!(estimate.last_usage_index, Some(1));
	assert!(estimate.trailing_tokens > 0.0);
	assert_eq!(estimate.tokens, 150.0 + estimate.trailing_tokens);
}

#[test]
fn does_not_count_excluded_bash_output() {
	let mut builder = EntryBuilder::new();
	let anchor = [
		builder.user("Hello"),
		builder.assistant("Hi", Some(usage_json(100.0, 50.0, 0.0, 0.0))),
	];
	let bash = |exclude: bool| {
		AgentMessage::BashExecution(
			serde_json::from_value(json!({
				"role": "bashExecution",
				"command": "git diff",
				"output": "x".repeat(800),
				"exitCode": 0,
				"cancelled": false,
				"truncated": false,
				"timestamp": 0,
				"excludeFromContext": exclude,
			}))
			.unwrap(),
		)
	};
	let mut messages: Vec<AgentMessage> = anchor
		.iter()
		.filter_map(|entry| entry.get("message").and_then(AgentMessage::from_json))
		.collect();
	messages.push(bash(true));
	assert_eq!(estimate_context_tokens(&messages).trailing_tokens, 0.0);
	messages.pop();
	messages.push(bash(false));
	assert_eq!(estimate_context_tokens(&messages).trailing_tokens, 202.0);
}

#[test]
fn triggers_compaction_over_threshold() {
	let settings = CompactionSettings {
		enabled: true,
		reserve_tokens: 10_000.0,
		keep_recent_tokens: 20_000.0,
	};
	assert!(should_compact(95_000.0, 100_000.0, &settings));
	assert!(!should_compact(89_000.0, 100_000.0, &settings));
	let disabled = CompactionSettings {
		enabled: false,
		..settings
	};
	assert!(!should_compact(95_000.0, 100_000.0, &disabled));
}

// ============================================================================
// Cut points
// ============================================================================

#[test]
fn returns_start_index_when_no_valid_cut_points() {
	let mut builder = EntryBuilder::new();
	let entries = vec![builder.assistant("a", None)];
	assert_eq!(
		find_cut_point(&entries, 0, entries.len(), 1000.0).first_kept_entry_index,
		0
	);
}

#[test]
fn handles_large_sessions_like_the_reference_fixture() {
	let mut builder = EntryBuilder::new();
	let mut entries = Vec::new();
	for index in 0..150 {
		entries.push(builder.user(&format!("User {index}")));
		entries.push(builder.assistant(&format!("Assistant {index}"), None));
	}
	assert!(entries.len() > 100);
	let result = find_cut_point(
		&entries,
		0,
		entries.len(),
		DEFAULT_COMPACTION_SETTINGS.keep_recent_tokens,
	);
	let cut = entries[result.first_kept_entry_index]
		.get("message")
		.and_then(Value::as_object)
		.unwrap();
	let role = cut.get("role").and_then(Value::as_str).unwrap();
	assert!(role == "user" || role == "assistant");
	let loaded = build_session_context(&entries);
	assert!(loaded.messages.len() > 100);
	assert!(loaded.model.is_some());
}

#[test]
fn finds_cut_point_and_split_turns() {
	let mut builder = EntryBuilder::new();
	let entries = vec![
		builder.user("Turn 1"),
		builder.assistant("A1", Some(usage_json(0.0, 100.0, 1000.0, 0.0))),
		builder.user("Turn 2"),
		builder.assistant("A2-1", Some(usage_json(0.0, 100.0, 5000.0, 0.0))),
		builder.assistant("A2-2", Some(usage_json(0.0, 100.0, 8000.0, 0.0))),
		builder.assistant("A2-3", Some(usage_json(0.0, 100.0, 10000.0, 0.0))),
	];
	let result = find_cut_point(&entries, 0, entries.len(), 3000.0);
	let cut_message = entries[result.first_kept_entry_index]
		.get("message")
		.and_then(Value::as_object)
		.unwrap();
	if cut_message.get("role").and_then(Value::as_str) == Some("assistant") {
		assert!(result.is_split_turn);
		assert_eq!(result.turn_start_index, Some(2));
	}
}

#[test]
fn budgets_custom_message_entries() {
	let mut builder = EntryBuilder::new();
	let entries = vec![
		builder.user("hi"),
		builder.assistant("hello", None),
		builder.custom_message(&"x".repeat(4000)),
		builder.assistant("ok", None),
	];
	let tiny = find_cut_point(&entries, 0, entries.len(), 1.0);
	assert_eq!(tiny.first_kept_entry_index, 3);
	assert!(tiny.is_split_turn);
	assert_eq!(tiny.turn_start_index, Some(2));

	let fits = find_cut_point(&entries, 0, entries.len(), 2.0);
	assert_eq!(fits.first_kept_entry_index, 2);
	assert!(!fits.is_split_turn);
	assert_eq!(fits.turn_start_index, None);
}

#[test]
fn falls_back_before_oversized_trailing_tool_results() {
	let mut builder = EntryBuilder::new();
	let old_user = builder.user("old history");
	let old_assistant = builder.assistant("old answer", None);
	let current_user = builder.user("read the large file");
	let tool_call = builder.message(json!({
		"role": "assistant",
		"content": [{"type": "toolCall", "id": "call-1", "name": "read", "arguments": {"path": "big.txt"}}],
		"usage": usage_json(0.0, 0.0, 0.0, 0.0),
		"stopReason": "toolUse",
		"timestamp": 0,
		"api": "anthropic-messages",
		"provider": "anthropic",
		"model": "claude-sonnet-4-5",
	}));
	let tool_result = builder.message(json!({
		"role": "toolResult",
		"toolCallId": "call-1",
		"toolName": "read",
		"content": [{"type": "text", "text": "x".repeat(8000)}],
		"isError": false,
		"timestamp": 0,
	}));
	let entries = vec![
		old_user.clone(),
		old_assistant.clone(),
		current_user.clone(),
		tool_call.clone(),
		tool_result,
	];
	let result = find_cut_point(&entries, 0, entries.len(), 1000.0);
	assert_eq!(result.first_kept_entry_index, 3);
	assert_eq!(result.turn_start_index, Some(2));
	assert!(result.is_split_turn);

	let settings = CompactionSettings {
		keep_recent_tokens: 1000.0,
		..DEFAULT_COMPACTION_SETTINGS
	};
	let preparation = prepare_compaction(&entries, &settings).expect("preparation");
	assert_eq!(
		preparation.first_kept_entry_id,
		tool_call.get("id").unwrap().as_str().unwrap()
	);
	assert_eq!(preparation.messages_to_summarize.len(), 2);
	assert_eq!(preparation.turn_prefix_messages.len(), 1);
	assert_eq!(
		extract_text(&preparation.messages_to_summarize),
		"old history\nold answer"
	);
	assert_eq!(extract_text(&preparation.turn_prefix_messages), "read the large file");
}

#[test]
fn keeps_everything_when_budget_is_large() {
	let mut builder = EntryBuilder::new();
	let entries = vec![
		builder.user("1"),
		builder.assistant("a", Some(usage_json(0.0, 50.0, 500.0, 0.0))),
		builder.user("2"),
		builder.assistant("b", Some(usage_json(0.0, 50.0, 1000.0, 0.0))),
	];
	assert_eq!(
		find_cut_point(&entries, 0, entries.len(), 50_000.0).first_kept_entry_index,
		0
	);
}

// ============================================================================
// Session projection
// ============================================================================

#[test]
fn builds_session_context_with_compactions() {
	let mut builder = EntryBuilder::new();
	let u1 = builder.user("1");
	let a1 = builder.assistant("a", None);
	let u2 = builder.user("2");
	let a2 = builder.assistant("b", None);
	let compaction = builder.compaction("Summary of 1,a,2,b", u2.get("id").unwrap().as_str().unwrap());
	let u3 = builder.user("3");
	let a3 = builder.assistant("c", None);
	let entries = vec![u1, a1, u2, a2, compaction, u3, a3];
	let loaded = build_session_context(&entries);
	assert_eq!(loaded.messages.len(), 5);
	assert_eq!(loaded.messages[0].role(), "compactionSummary");
	assert!(extract_text(&loaded.messages[0..1]).contains("Summary of 1,a,2,b"));
	assert_eq!(loaded.thinking_level, "off");
	assert_eq!(loaded.model.unwrap().model_id, "claude-sonnet-4-5");
}

#[test]
fn uses_only_latest_compaction() {
	let mut builder = EntryBuilder::new();
	let u1 = builder.user("1");
	let a1 = builder.assistant("a", None);
	let compact1 = builder.compaction("First summary", u1.get("id").unwrap().as_str().unwrap());
	let u2 = builder.user("2");
	let b = builder.assistant("b", None);
	let u3 = builder.user("3");
	let c = builder.assistant("c", None);
	let compact2 = builder.compaction("Second summary", u3.get("id").unwrap().as_str().unwrap());
	let u4 = builder.user("4");
	let d = builder.assistant("d", None);
	let entries = vec![u1, a1, compact1, u2, b, u3, c, compact2, u4, d];
	let loaded = build_session_context(&entries);
	assert_eq!(loaded.messages.len(), 5);
	assert!(extract_text(&loaded.messages[0..1]).contains("Second summary"));
}

#[test]
fn keeps_all_messages_when_first_kept_is_first_entry() {
	let mut builder = EntryBuilder::new();
	let u1 = builder.user("1");
	let a1 = builder.assistant("a", None);
	let compact1 = builder.compaction("First summary", u1.get("id").unwrap().as_str().unwrap());
	let u2 = builder.user("2");
	let b = builder.assistant("b", None);
	let entries = vec![u1, a1, compact1, u2, b];
	assert_eq!(build_session_context(&entries).messages.len(), 5);
}

#[test]
fn tracks_model_and_thinking_level_changes() {
	let mut builder = EntryBuilder::new();
	let entries = vec![
		builder.user("1"),
		builder.model_change("openai", "gpt-4"),
		builder.assistant("a", None),
		builder.thinking_level("high"),
	];
	let loaded = build_session_context(&entries);
	assert_eq!(loaded.model.unwrap().model_id, "claude-sonnet-4-5");
	assert_eq!(loaded.thinking_level, "high");
}

// ============================================================================
// prepareCompaction
// ============================================================================

#[test]
fn does_not_treat_system_messages_as_history() {
	let mut builder = EntryBuilder::new();
	let system = builder.message(json!({
		"role": "system",
		"content": "",
		"sections": {"preamble": "current prompt"},
		"timestamp": 0,
	}));
	let user = builder.user("one long turn");
	let assistant = builder.assistant("assistant suffix", None);
	let settings = CompactionSettings {
		keep_recent_tokens: 1.0,
		..DEFAULT_COMPACTION_SETTINGS
	};
	let preparation = prepare_compaction(&[system, user, assistant.clone()], &settings).expect("preparation");
	assert_eq!(
		preparation.first_kept_entry_id,
		assistant.get("id").unwrap().as_str().unwrap()
	);
	assert!(preparation.is_split_turn);
	assert!(preparation.messages_to_summarize.is_empty());
	assert_eq!(extract_text(&preparation.turn_prefix_messages), "one long turn");
}

#[test]
fn skips_repeated_compaction_when_kept_messages_fit() {
	let mut builder = EntryBuilder::new();
	let u1 = builder.user("user msg 1 (summarized by compaction1)");
	let a1 = builder.assistant("assistant msg 1", None);
	let u2 = builder.user("user msg 2 - kept by compaction1");
	let a2 = builder.assistant("assistant msg 2", None);
	let u3 = builder.user("user msg 3 - kept by compaction1");
	let a3 = builder.assistant("assistant msg 3", Some(usage_json(5000.0, 1000.0, 0.0, 0.0)));
	let compaction1 = builder.compaction("First summary", u2.get("id").unwrap().as_str().unwrap());
	let u4 = builder.user("user msg 4 (new after compaction1)");
	let a4 = builder.assistant("assistant msg 4", Some(usage_json(8000.0, 2000.0, 0.0, 0.0)));
	let path = vec![u1, a1, u2, a2, u3, a3, compaction1, u4, a4];
	assert!(prepare_compaction(&path, &DEFAULT_COMPACTION_SETTINGS).is_none());
}

#[test]
fn re_summarizes_previously_kept_messages_when_window_moves() {
	let mut builder = EntryBuilder::new();
	let u1 = builder.user(&"user msg 1 (summarized by compaction1)".repeat(4));
	let a1 = builder.assistant(&"assistant msg 1".repeat(4), None);
	let u2 = builder.user(&"user msg 2 - kept by compaction1 ".repeat(12));
	let a2 = builder.assistant(&"assistant msg 2 ".repeat(12), None);
	let u3 = builder.user(&"user msg 3 - kept by compaction1 ".repeat(12));
	let a3 = builder.assistant(
		&"assistant msg 3 ".repeat(12),
		Some(usage_json(5000.0, 1000.0, 0.0, 0.0)),
	);
	let compaction1 = builder.compaction("First summary", u2.get("id").unwrap().as_str().unwrap());
	let u4 = builder.user(&"user msg 4 (new after compaction1) ".repeat(12));
	let a4 = builder.assistant(
		&"assistant msg 4 ".repeat(12),
		Some(usage_json(8000.0, 2000.0, 0.0, 0.0)),
	);
	let settings = CompactionSettings {
		keep_recent_tokens: 100.0,
		..DEFAULT_COMPACTION_SETTINGS
	};
	let preparation =
		prepare_compaction(&[u1, a1, u2, a2, u3, a3, compaction1, u4, a4], &settings).expect("preparation");
	let summarized = extract_text(&preparation.messages_to_summarize);
	assert!(summarized.contains("user msg 2 - kept by compaction1"));
	assert!(summarized.contains("user msg 3 - kept by compaction1"));
	assert!(!summarized.contains("First summary"));
	assert_eq!(preparation.previous_summary.as_deref(), Some("First summary"));
}

// ============================================================================
// Serialization and file operations
// ============================================================================

fn tool_result_message(content: &str) -> rusty_ai::Message {
	rusty_ai::Message::ToolResult(rusty_ai::ToolResultMessage {
		role: "toolResult".to_string(),
		tool_call_id: "tc1".to_string(),
		tool_name: "read".to_string(),
		content: vec![ContentBlock::text(content)],
		..Default::default()
	})
}

#[test]
fn serializes_conversation_truncating_long_tool_results() {
	let long = "x".repeat(5000);
	let result = serialize_conversation(&[tool_result_message(&long)]);
	assert!(result.contains("[Tool result]:"));
	assert!(result.contains("[... 3000 more characters truncated]"));
	assert!(!result.contains(&"x".repeat(3000)));
	assert!(result.contains(&"x".repeat(2000)));

	let short = "x".repeat(1500);
	assert_eq!(
		serialize_conversation(&[tool_result_message(&short)]),
		format!("[Tool result]: {short}")
	);
}

#[test]
fn does_not_truncate_assistant_or_user_messages() {
	let long_text = "y".repeat(5000);
	let user = rusty_ai::Message::User(rusty_ai::UserMessage {
		role: "user".to_string(),
		content: MessageContent::Blocks(vec![ContentBlock::text(long_text.clone())]),
		timestamp: 0,
	});
	let assistant = rusty_ai::Message::Assistant(AssistantMessage {
		content: vec![ContentBlock::text(long_text.clone())],
		api: "anthropic".to_string(),
		provider: "anthropic".to_string(),
		model: "test".to_string(),
		stop_reason: StopReason::Stop,
		..AssistantMessage::default()
	});
	let result = serialize_conversation(&[user, assistant]);
	assert!(!result.contains("truncated"));
	assert!(result.contains(&long_text));
}

#[test]
fn omits_thinking_from_serialized_conversation() {
	let message = rusty_ai::Message::Assistant(AssistantMessage {
		content: vec![
			ContentBlock::Thinking(rusty_ai::ThinkingContent {
				thinking: "private reasoning".to_string(),
				thinking_signature: Some("sig".to_string()),
				redacted: None,
			}),
			ContentBlock::text("visible reply"),
			ContentBlock::ToolCall(ToolCall {
				id: "tc1".to_string(),
				name: "read".to_string(),
				arguments: [("path".to_string(), json!("a.ts"))].into_iter().collect(),
				..Default::default()
			}),
		],
		api: "anthropic".to_string(),
		provider: "anthropic".to_string(),
		model: "test".to_string(),
		stop_reason: StopReason::ToolUse,
		..AssistantMessage::default()
	});
	let result = serialize_conversation(&[message]);
	assert_eq!(
		result,
		"[Assistant]: visible reply\n\n[Assistant tool calls]: read(path=\"a.ts\")"
	);
}

#[test]
fn extracts_nested_file_operations() {
	let result: rusty_ai::ToolResultMessage = serde_json::from_value(json!({
		"role": "toolResult",
		"toolCallId": "codemode-1",
		"toolName": "codemode",
		"content": [],
		"isError": false,
		"timestamp": 0,
		"nestedCalls": {
			"calls": [
				{"id": "codemode-1/1", "name": "read", "arguments": {"path": "a.ts"}, "status": "ok"},
				{"id": "codemode-1/2", "name": "edit", "arguments": {"path": "b.ts", "edits": []}, "status": "ok"},
				{"id": "codemode-1/3", "name": "write", "argumentsBytes": 40000, "status": "ok"}
			],
			"complete": false
		}
	}))
	.unwrap();
	let message = AgentMessage::ToolResult(result);
	let mut file_ops = rusty_coding_agent::core::compaction::create_file_ops();
	rusty_coding_agent::core::compaction::extract_file_ops_from_message(&message, &mut file_ops);
	let (read_files, modified_files) = rusty_coding_agent::core::compaction::compute_file_lists(&file_ops);
	assert_eq!(read_files, vec!["a.ts"]);
	assert_eq!(modified_files, vec!["b.ts"]);
}

// ============================================================================
// Summarization options
// ============================================================================

#[tokio::test]
async fn passes_thinking_level_only_for_reasoning_models() {
	let captured: CapturedOptions = Arc::new(Mutex::new(Vec::new()));
	let stream_fn = streaming_fn(text_response("summary"), Some(captured.clone()));
	let stream_fn_ref: &StreamFn = &stream_fn;
	let reasoning_model = test_model(true);
	let plain_model = test_model(false);
	let messages = vec![AgentMessage::User(rusty_ai::UserMessage {
		role: "user".to_string(),
		content: MessageContent::Text("Summarize this.".to_string()),
		timestamp: 0,
	})];

	for (model, level) in [
		(&reasoning_model, Some(rusty_ai::model_schema::ThinkingLevel::Xhigh)),
		(&reasoning_model, None),
		(&plain_model, Some(rusty_ai::model_schema::ThinkingLevel::High)),
	] {
		generate_summary(
			&messages,
			model,
			SummaryOptions {
				api_key: Some("test-key"),
				thinking_level: level,
				clients: rusty_coding_agent::core::compaction::SummarizationClients {
					stream_fn: Some(stream_fn_ref),
					..Default::default()
				},
				..Default::default()
			},
		)
		.await
		.unwrap();
	}
	let seen = captured.lock().unwrap();
	assert_eq!(seen.len(), 3);
	assert_eq!(seen[0].0, Some(rusty_ai::model_schema::ThinkingLevel::Xhigh));
	assert_eq!(seen[1].0, None);
	assert_eq!(seen[2].0, None);
	assert_eq!(seen[2].1, None);
}

#[tokio::test]
async fn uses_fresh_routing_sessions_without_prompt_caching() {
	let captured: CapturedOptions = Arc::new(Mutex::new(Vec::new()));
	let stream_fn = streaming_fn(text_response("summary"), Some(captured.clone()));
	let stream_fn_ref: &StreamFn = &stream_fn;
	let model = test_model(false);
	let messages = vec![AgentMessage::User(rusty_ai::UserMessage {
		role: "user".to_string(),
		content: MessageContent::Text("Summarize this.".to_string()),
		timestamp: 0,
	})];
	for _ in 0..2 {
		generate_summary(
			&messages,
			&model,
			SummaryOptions {
				api_key: Some("test-key"),
				clients: rusty_coding_agent::core::compaction::SummarizationClients {
					stream_fn: Some(stream_fn_ref),
					..Default::default()
				},
				..Default::default()
			},
		)
		.await
		.unwrap();
	}
	let seen = captured.lock().unwrap();
	assert_eq!(seen.len(), 2);
	assert!(seen.iter().all(|entry| entry.2 == Some(CacheRetention::None)));
	assert_ne!(seen[0].3, seen[1].3);
}

#[tokio::test]
async fn honors_caller_supplied_routing_session() {
	let captured: CapturedOptions = Arc::new(Mutex::new(Vec::new()));
	let stream_fn = streaming_fn(text_response("summary"), Some(captured.clone()));
	let stream_fn_ref: &StreamFn = &stream_fn;
	let model = test_model(false);
	let context = rusty_ai::utils::transcript::normalize_context(&rusty_ai::Context {
		system_prompt: Some("Summarize".to_string()),
		messages: Vec::new(),
		tools: None,
	});
	let mut options = rusty_ai::SimpleStreamOptions::default();
	options.stream.session_id = Some("current-routing-session".to_string());
	options.stream.cache_retention = Some(CacheRetention::Long);
	options.tool_choice = Some(rusty_ai::ToolChoice::Auto);
	rusty_coding_agent::core::compaction::complete_summarization(
		&model,
		context,
		options,
		rusty_coding_agent::core::compaction::SummarizationClients {
			stream_fn: Some(stream_fn_ref),
			..Default::default()
		},
	)
	.await;
	let seen = captured.lock().unwrap();
	assert_eq!(seen[0].3.as_deref(), Some("current-routing-session"));
	assert_eq!(seen[0].2, Some(CacheRetention::None));
	assert_eq!(seen[0].1, Some(rusty_ai::ToolChoice::Auto));
}

#[tokio::test]
async fn rejects_tool_calls_from_conversation_summaries() {
	let response = summary_response(
		vec![ContentBlock::ToolCall(ToolCall {
			id: "tool-call-1".to_string(),
			name: "read".to_string(),
			arguments: [("path".to_string(), json!("README.md"))].into_iter().collect(),
			..Default::default()
		})],
		StopReason::ToolUse,
	);
	let stream_fn = streaming_fn(response, None);
	let stream_fn_ref: &StreamFn = &stream_fn;
	let messages = vec![AgentMessage::User(rusty_ai::UserMessage {
		role: "user".to_string(),
		content: MessageContent::Text("Summarize this.".to_string()),
		timestamp: 0,
	})];
	let error = generate_summary_with_usage(
		&messages,
		&test_model(false),
		SummaryOptions {
			clients: rusty_coding_agent::core::compaction::SummarizationClients {
				stream_fn: Some(stream_fn_ref),
				..Default::default()
			},
			..Default::default()
		},
	)
	.await
	.unwrap_err();
	assert_eq!(error.to_string(), "Summarization attempted to call a tool");
}

#[tokio::test]
async fn split_turn_preserves_previous_summary_without_empty_history_request() {
	let stream_fn = streaming_fn(text_response("turn prefix"), None);
	let stream_fn_ref: &StreamFn = &stream_fn;
	let messages = vec![AgentMessage::User(rusty_ai::UserMessage {
		role: "user".to_string(),
		content: MessageContent::Text("Summarize this.".to_string()),
		timestamp: 0,
	})];
	let preparation = rusty_coding_agent::core::compaction::CompactionPreparation {
		first_kept_entry_id: "entry-keep".to_string(),
		messages_to_summarize: Vec::new(),
		turn_prefix_messages: messages,
		is_split_turn: true,
		tokens_before: 100.0,
		previous_summary: Some("previous checkpoint".to_string()),
		file_ops: rusty_coding_agent::core::compaction::create_file_ops(),
		settings: CompactionSettings {
			enabled: true,
			reserve_tokens: 2000.0,
			keep_recent_tokens: 20.0,
		},
	};

	let result = compact(
		&preparation,
		&test_model(false),
		SummaryOptions {
			api_key: Some("test-key"),
			clients: rusty_coding_agent::core::compaction::SummarizationClients {
				stream_fn: Some(stream_fn_ref),
				..Default::default()
			},
			..Default::default()
		},
	)
	.await
	.unwrap();
	assert!(result.summary.contains("previous checkpoint"));
	assert!(result.summary.contains("turn prefix"));
}

fn split_turn_preparation(
	turn_prefix: Vec<AgentMessage>,
) -> rusty_coding_agent::core::compaction::CompactionPreparation {
	rusty_coding_agent::core::compaction::CompactionPreparation {
		first_kept_entry_id: "entry-keep".to_string(),
		messages_to_summarize: Vec::new(),
		turn_prefix_messages: turn_prefix,
		is_split_turn: true,
		tokens_before: 100.0,
		previous_summary: Some("previous checkpoint".to_string()),
		file_ops: rusty_coding_agent::core::compaction::create_file_ops(),
		settings: CompactionSettings {
			enabled: true,
			reserve_tokens: 2000.0,
			keep_recent_tokens: 20.0,
		},
	}
}

fn summarize_message() -> AgentMessage {
	AgentMessage::User(rusty_ai::UserMessage {
		role: "user".to_string(),
		content: MessageContent::Text("Summarize this.".to_string()),
		timestamp: 0,
	})
}

#[tokio::test]
async fn applies_custom_instructions_to_turn_prefix_summary() {
	let captured_prompts: Arc<Mutex<Vec<String>>> = Arc::new(Mutex::new(Vec::new()));
	let prompts = captured_prompts.clone();
	let stream_fn = move |_model: &Model, context: TranscriptContext, _options: rusty_ai::SimpleStreamOptions| {
		prompts
			.lock()
			.unwrap()
			.push(serde_json::to_string(&context.messages).unwrap());
		let (mut sender, stream) = create_assistant_message_event_stream();
		sender.push(AssistantMessageEvent::Done {
			reason: DoneReason::Stop,
			message: text_response("turn prefix"),
		});
		stream
	};
	let stream_fn_ref: &StreamFn = &stream_fn;
	let preparation = split_turn_preparation(vec![summarize_message()]);
	compact(
		&preparation,
		&test_model(false),
		SummaryOptions {
			custom_instructions: Some("keep migration decisions"),
			clients: rusty_coding_agent::core::compaction::SummarizationClients {
				stream_fn: Some(stream_fn_ref),
				..Default::default()
			},
			..Default::default()
		},
	)
	.await
	.unwrap();
	let prompts = captured_prompts.lock().unwrap();
	assert_eq!(prompts.len(), 1);
	assert!(prompts[0].contains("Additional focus: keep migration decisions"));
}

#[tokio::test]
async fn rejects_tool_calls_from_split_turn_summaries() {
	let response = summary_response(
		vec![ContentBlock::ToolCall(ToolCall {
			id: "tool-call-1".to_string(),
			name: "read".to_string(),
			arguments: [("path".to_string(), json!("README.md"))].into_iter().collect(),
			..Default::default()
		})],
		StopReason::ToolUse,
	);
	let stream_fn = streaming_fn(response, None);
	let stream_fn_ref: &StreamFn = &stream_fn;
	let preparation = split_turn_preparation(vec![summarize_message()]);
	let error = compact(
		&preparation,
		&test_model(false),
		SummaryOptions {
			clients: rusty_coding_agent::core::compaction::SummarizationClients {
				stream_fn: Some(stream_fn_ref),
				..Default::default()
			},
			..Default::default()
		},
	)
	.await
	.unwrap_err();
	assert_eq!(error.to_string(), "Turn prefix summarization attempted to call a tool");
}

#[tokio::test]
async fn rejects_length_limited_summaries() {
	let mut response = text_response("partial");
	response.stop_reason = StopReason::Length;
	let stream_fn = streaming_fn(response, None);
	let stream_fn_ref: &StreamFn = &stream_fn;
	let messages = vec![AgentMessage::User(rusty_ai::UserMessage {
		role: "user".to_string(),
		content: MessageContent::Text("Summarize this.".to_string()),
		timestamp: 0,
	})];
	let error = generate_summary_with_usage(
		&messages,
		&test_model(false),
		SummaryOptions {
			clients: rusty_coding_agent::core::compaction::SummarizationClients {
				stream_fn: Some(stream_fn_ref),
				..Default::default()
			},
			..Default::default()
		},
	)
	.await
	.unwrap_err();
	assert_eq!(
		error.to_string(),
		"Summarization failed: generation hit the token cap and the summary is incomplete"
	);
}

// ============================================================================
// Branch summarization
// ============================================================================

fn branch_entries() -> Vec<SessionEntry> {
	vec![
		json!({
			"type": "message",
			"id": "branch-user",
			"parentId": null,
			"timestamp": "1970-01-01T00:00:00.001Z",
			"message": {"role": "user", "content": "Abandoned request", "timestamp": 1},
		})
		.as_object()
		.unwrap()
		.clone(),
	]
}

#[tokio::test]
async fn branch_summary_does_not_override_tool_choice() {
	let captured: CapturedOptions = Arc::new(Mutex::new(Vec::new()));
	let stream_fn = streaming_fn(text_response("summary"), Some(captured.clone()));
	let stream_fn_ref: &StreamFn = &stream_fn;
	let model = test_model(false);
	let mut options = rusty_coding_agent::core::compaction::GenerateBranchSummaryOptions::new(&model);
	options.stream_fn = Some(stream_fn_ref);
	let result = generate_branch_summary(&branch_entries(), options).await;
	assert!(result.error.is_none());
	let seen = captured.lock().unwrap();
	assert_eq!(seen[0].1, None);
	assert_eq!(
		result.summary.as_deref(),
		Some(
			"The user explored a different conversation branch before returning here.\nSummary of that exploration:\n\nsummary"
		)
	);
}

#[tokio::test]
async fn branch_summary_passes_thinking_level_only_for_reasoning_models() {
	let captured: CapturedOptions = Arc::new(Mutex::new(Vec::new()));
	let stream_fn = streaming_fn(text_response("summary"), Some(captured.clone()));
	let stream_fn_ref: &StreamFn = &stream_fn;
	let reasoning_model = test_model(true);
	for level in [Some(rusty_ai::model_schema::ThinkingLevel::Xhigh), None] {
		let mut options = rusty_coding_agent::core::compaction::GenerateBranchSummaryOptions::new(&reasoning_model);
		options.stream_fn = Some(stream_fn_ref);
		options.thinking_level = level;
		generate_branch_summary(&branch_entries(), options).await;
	}
	let model = test_model(false);
	let mut options = rusty_coding_agent::core::compaction::GenerateBranchSummaryOptions::new(&model);
	options.stream_fn = Some(stream_fn_ref);
	options.thinking_level = Some(rusty_ai::model_schema::ThinkingLevel::High);
	generate_branch_summary(&branch_entries(), options).await;
	let seen = captured.lock().unwrap();
	assert_eq!(seen[0].0, Some(rusty_ai::model_schema::ThinkingLevel::Xhigh));
	assert_eq!(seen[1].0, None);
	assert_eq!(seen[2].0, None);
}

#[tokio::test]
async fn branch_summary_rejects_tool_calls_and_length() {
	let tool_call_response = summary_response(
		vec![ContentBlock::ToolCall(ToolCall {
			id: "tool-call-1".to_string(),
			name: "read".to_string(),
			arguments: [("path".to_string(), json!("README.md"))].into_iter().collect(),
			..Default::default()
		})],
		StopReason::ToolUse,
	);
	let stream_fn = streaming_fn(tool_call_response, None);
	let stream_fn_ref: &StreamFn = &stream_fn;
	let model = test_model(false);
	let mut options = rusty_coding_agent::core::compaction::GenerateBranchSummaryOptions::new(&model);
	options.stream_fn = Some(stream_fn_ref);
	let result = generate_branch_summary(&branch_entries(), options).await;
	assert_eq!(
		result.error.as_deref(),
		Some("Branch summarization attempted to call a tool")
	);

	let mut length_response = text_response("partial");
	length_response.stop_reason = StopReason::Length;
	let stream_fn = streaming_fn(length_response, None);
	let stream_fn_ref: &StreamFn = &stream_fn;
	let model = test_model(false);
	let mut options = rusty_coding_agent::core::compaction::GenerateBranchSummaryOptions::new(&model);
	options.stream_fn = Some(stream_fn_ref);
	let result = generate_branch_summary(&branch_entries(), options).await;
	assert_eq!(
		result.error.as_deref(),
		Some("Branch summarization failed: generation hit the token cap and the summary is incomplete")
	);
}

#[test]
fn branch_preparation_applies_context_edits() {
	let branch: Vec<SessionEntry> = vec![
		json!({"type": "message", "id": "u1", "parentId": null, "timestamp": "1970-01-01T00:00:00.001Z", "message": {"role": "user", "content": "Investigate login", "timestamp": 1}}),
		json!({"type": "message", "id": "failed", "parentId": "u1", "timestamp": "1970-01-01T00:00:00.002Z", "message": {"role": "assistant", "content": [{"type": "text", "text": "FAILED_ATTEMPT"}], "api": "anthropic-messages", "provider": "anthropic", "model": "test", "stopReason": "error", "errorMessage": "lost", "timestamp": 2}}),
		json!({"type": "context_edit", "id": "e1", "parentId": "failed", "timestamp": "1970-01-01T00:00:00.003Z", "targetId": "failed", "replacement": null}),
		json!({"type": "message", "id": "ok", "parentId": "e1", "timestamp": "1970-01-01T00:00:00.004Z", "message": {"role": "assistant", "content": [{"type": "text", "text": "ORIGINAL_TEXT"}], "api": "anthropic-messages", "provider": "anthropic", "model": "test", "stopReason": "stop", "timestamp": 3}}),
		json!({"type": "context_edit", "id": "e2", "parentId": "ok", "timestamp": "1970-01-01T00:00:00.005Z", "targetId": "ok", "replacement": {"content": "REPLACED_TEXT"}}),
	]
	.into_iter()
	.map(|value| value.as_object().unwrap().clone())
	.collect();
	let preparation = prepare_branch_entries(&branch, 0.0);
	let serialized = serde_json::to_string(&preparation.messages).unwrap();
	assert!(serialized.contains("Investigate login"));
	assert!(!serialized.contains("FAILED_ATTEMPT"));
	assert!(!serialized.contains("ORIGINAL_TEXT"));
	assert!(serialized.contains("REPLACED_TEXT"));
}
