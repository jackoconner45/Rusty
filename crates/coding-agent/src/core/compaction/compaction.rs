//! Port of `packages/coding-agent/src/core/compaction/compaction.ts`.
//!
//! Pure compaction logic. Session I/O stays in the session manager; after
//! compaction the session is reloaded. Session entries are JSON objects because
//! session files are a trust boundary (see `docs/PORT_SPEC.md`), and the
//! projection helpers mirror `session-manager.ts` because the typed
//! message-aware projection is not part of `core/session_manager.rs` yet.

use std::collections::{BTreeMap, BTreeSet};
use std::time::{SystemTime, UNIX_EPOCH};

use rusty_ai::model_schema::{CacheRetention, ThinkingLevel};
use rusty_ai::utils::retry::{RetryCallbacks, RetryPolicy, retry_assistant_call};
use rusty_ai::utils::transcript::{get_current_system_message, normalize_context};
use rusty_ai::utils::uuid::uuidv7;
use rusty_ai::{
	AssistantMessage, ContentBlock, Context, Message, MessageContent, Model, Models, ProviderEnv, ProviderHeaders,
	SimpleStreamOptions, StopReason, StreamOptions, TranscriptContext, Usage, UserMessage,
};
use serde_json::Value;
use thiserror::Error;

use super::agent_message::{
	AgentMessage, assistant_usage, convert_to_llm, create_compaction_summary_message, create_custom_message,
	message_content_text,
};
use super::utils::{
	FileOperations, SUMMARIZATION_SYSTEM_PROMPT, compute_file_lists, create_file_ops, extract_file_ops_from_message,
	format_file_operations, parse_iso_timestamp_ms, serialize_conversation, utf16_len,
};
use crate::core::session_manager::SessionEntry;

/// Stream function used for summarization calls, mirroring `StreamFn` in
/// `pi-agent-core`: it always returns a stream and reports failures as events.
pub type StreamFn =
	dyn Fn(&Model, TranscriptContext, SimpleStreamOptions) -> rusty_ai::AssistantMessageEventStream + Send + Sync;

// ============================================================================
// Errors
// ============================================================================

#[derive(Debug, Error)]
pub enum SummarizationError {
	#[error("{0}")]
	Summarization(String),
	#[error("{0}")]
	TurnPrefix(String),
	#[error("Summarization attempted to call a tool")]
	SummarizationToolCall,
	#[error("Turn prefix summarization attempted to call a tool")]
	TurnPrefixToolCall,
	#[error("First kept entry has no UUID - session may need migration")]
	MissingFirstKeptEntryId,
	#[error("No model registry or stream function was provided for summarization")]
	NoSummarizationClient,
}

// ============================================================================
// File Operation Tracking
// ============================================================================

/// Details stored in `CompactionEntry.details` for file tracking.
#[derive(Clone, Debug, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CompactionDetails {
	pub read_files: Vec<String>,
	pub modified_files: Vec<String>,
}

fn extract_file_operations(
	messages: &[AgentMessage],
	entries: &[SessionEntry],
	prev_compaction_index: isize,
) -> FileOperations {
	let mut file_ops = create_file_ops();

	if prev_compaction_index >= 0
		&& let Some(prev) = entries.get(prev_compaction_index as usize)
		&& !prev.get("fromHook").and_then(Value::as_bool).unwrap_or(false)
		&& let Some(details) = prev.get("details").and_then(Value::as_object)
	{
		if let Some(read_files) = details.get("readFiles").and_then(Value::as_array) {
			for file in read_files.iter().filter_map(Value::as_str) {
				file_ops.read.insert(file.to_owned());
			}
		}
		if let Some(modified_files) = details.get("modifiedFiles").and_then(Value::as_array) {
			for file in modified_files.iter().filter_map(Value::as_str) {
				file_ops.edited.insert(file.to_owned());
			}
		}
	}

	for message in messages {
		extract_file_ops_from_message(message, &mut file_ops);
	}

	file_ops
}

// ============================================================================
// Session entry helpers
// ============================================================================

fn entry_type(entry: &SessionEntry) -> &str {
	entry.get("type").and_then(Value::as_str).unwrap_or("")
}

fn entry_id(entry: &SessionEntry) -> Option<&str> {
	entry.get("id").and_then(Value::as_str)
}

fn entry_str<'a>(entry: &'a SessionEntry, key: &str) -> Option<&'a str> {
	entry.get(key).and_then(Value::as_str)
}

fn entry_timestamp(entry: &SessionEntry) -> i64 {
	entry
		.get("timestamp")
		.and_then(Value::as_str)
		.and_then(parse_iso_timestamp_ms)
		.unwrap_or(0)
}

fn entry_path_messages(entry: &SessionEntry) -> Vec<AgentMessage> {
	let Some(message) = entry.get("message") else {
		return Vec::new();
	};
	AgentMessage::from_json(message).into_iter().collect()
}

// ============================================================================
// Session projection
// ============================================================================

/// One projected session entry: the raw append-only entry and its model-visible
/// messages after context edits.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct ProjectedSessionEntry {
	pub source_entry: SessionEntry,
	pub messages: Vec<AgentMessage>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct SessionModel {
	pub provider: String,
	pub model_id: String,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct SessionProjection {
	pub entries: Vec<ProjectedSessionEntry>,
	pub messages: Vec<AgentMessage>,
	pub thinking_level: String,
	pub model: Option<SessionModel>,
}

/// Build the active, compaction-aware session entry list.
pub fn build_context_entries(entries: &[SessionEntry]) -> Vec<SessionEntry> {
	let mut compaction_index: Option<usize> = None;
	for (index, entry) in entries.iter().enumerate() {
		if entry_type(entry) == "compaction" {
			compaction_index = Some(index);
		}
	}
	let Some(compaction_index) = compaction_index else {
		return entries.to_vec();
	};

	let compaction = &entries[compaction_index];
	let first_kept = entry_str(compaction, "firstKeptEntryId");
	let mut context_entries: Vec<SessionEntry> = vec![compaction.clone()];
	let mut found_first_kept = false;
	for entry in &entries[..compaction_index] {
		if Some(entry_id(entry).unwrap_or("")) == first_kept {
			found_first_kept = true;
		}
		let is_system = entry_type(entry) == "message"
			&& entry
				.get("message")
				.and_then(Value::as_object)
				.and_then(|message| message.get("role"))
				.and_then(Value::as_str)
				== Some("system");
		if found_first_kept && !is_system {
			context_entries.push(entry.clone());
		}
	}
	context_entries.extend_from_slice(&entries[compaction_index + 1..]);
	context_entries
}

/// Project one entry into model-visible messages.
pub fn session_entry_to_context_messages(entry: &SessionEntry) -> Vec<AgentMessage> {
	match entry_type(entry) {
		"message" => entry_path_messages(entry),
		"custom_message" => {
			let content = entry
				.get("content")
				.cloned()
				.and_then(|value| serde_json::from_value::<MessageContent>(value).ok())
				.unwrap_or(MessageContent::Blocks(Vec::new()));
			vec![AgentMessage::Custom(create_custom_message(
				entry_str(entry, "customType").unwrap_or(""),
				content,
				entry.get("display").and_then(Value::as_bool).unwrap_or(false),
				entry.get("details").cloned().filter(|value| !value.is_null()),
				entry_timestamp(entry),
			))]
		}
		"branch_summary" => {
			let summary = entry_str(entry, "summary").unwrap_or("");
			if summary.is_empty() {
				return Vec::new();
			}
			vec![AgentMessage::BranchSummary(
				super::agent_message::create_branch_summary_message(
					summary,
					entry_str(entry, "fromId").map(str::to_owned),
					entry_timestamp(entry),
				),
			)]
		}
		"compaction" => {
			let summary = create_compaction_summary_message(
				entry_str(entry, "summary").unwrap_or(""),
				entry.get("tokensBefore").and_then(Value::as_f64).unwrap_or(0.0),
				entry_timestamp(entry),
			);
			match entry.get("systemMessage") {
				Some(system_message) if !system_message.is_null() => match AgentMessage::from_json(system_message) {
					Some(AgentMessage::System(system)) => {
						vec![AgentMessage::System(system), AgentMessage::CompactionSummary(summary)]
					}
					_ => vec![AgentMessage::CompactionSummary(summary)],
				},
				_ => vec![AgentMessage::CompactionSummary(summary)],
			}
		}
		_ => Vec::new(),
	}
}

/// Apply a context edit to a projected entry's messages.
pub fn project_context_entry(entry: &SessionEntry, edit: Option<&SessionEntry>) -> Vec<AgentMessage> {
	let messages = session_entry_to_context_messages(entry);
	let Some(edit) = edit else {
		return messages;
	};
	match edit.get("replacement") {
		None | Some(Value::Null) => Vec::new(),
		Some(replacement) => {
			let replacement_content = replacement.get("content").cloned().unwrap_or(Value::Null);
			messages
				.into_iter()
				.map(|message| apply_replacement(message, &replacement_content))
				.collect()
		}
	}
}

fn apply_replacement(message: AgentMessage, replacement_content: &Value) -> AgentMessage {
	let content = || match replacement_content {
		Value::Null => MessageContent::Blocks(Vec::new()),
		Value::String(text) => MessageContent::Text(text.clone()),
		value => serde_json::from_value::<MessageContent>(value.clone()).unwrap_or(MessageContent::Blocks(Vec::new())),
	};
	let blocks = || match replacement_content {
		Value::String(text) => vec![ContentBlock::text(text)],
		value => match serde_json::from_value::<MessageContent>(value.clone()) {
			Ok(MessageContent::Blocks(blocks)) => blocks,
			Ok(MessageContent::Text(text)) => vec![ContentBlock::text(text)],
			Err(_) => Vec::new(),
		},
	};
	match message {
		AgentMessage::User(mut value) => {
			value.content = content();
			AgentMessage::User(value)
		}
		AgentMessage::Assistant(mut value) => {
			value.content = blocks();
			AgentMessage::Assistant(value)
		}
		AgentMessage::ToolResult(mut value) => {
			value.content = blocks();
			AgentMessage::ToolResult(value)
		}
		AgentMessage::Custom(mut value) => {
			value.content = content();
			AgentMessage::Custom(value)
		}
		other => other,
	}
}

fn get_session_context_settings(path: &[SessionEntry]) -> (String, Option<SessionModel>) {
	let mut thinking_level = "off".to_string();
	let mut model: Option<SessionModel> = None;
	for entry in path {
		match entry_type(entry) {
			"thinking_level_change" => {
				if let Some(level) = entry_str(entry, "thinkingLevel") {
					thinking_level = level.to_string();
				}
			}
			"model_change" => {
				model = Some(SessionModel {
					provider: entry_str(entry, "provider").unwrap_or("").to_string(),
					model_id: entry_str(entry, "modelId").unwrap_or("").to_string(),
				});
			}
			"message" => {
				if let Some(message) = entry.get("message").and_then(Value::as_object)
					&& message.get("role").and_then(Value::as_str) == Some("assistant")
				{
					model = Some(SessionModel {
						provider: message
							.get("provider")
							.and_then(Value::as_str)
							.unwrap_or("")
							.to_string(),
						model_id: message.get("model").and_then(Value::as_str).unwrap_or("").to_string(),
					});
				}
			}
			_ => {}
		}
	}
	(thinking_level, model)
}

/// Build provenance-preserving, compaction-aware model context.
pub fn build_session_projection(entries: &[SessionEntry]) -> SessionProjection {
	let (thinking_level, model) = get_session_context_settings(entries);
	let context_entries = build_context_entries(entries);
	let mut edits: BTreeMap<String, SessionEntry> = BTreeMap::new();
	for entry in &context_entries {
		if entry_type(entry) == "context_edit"
			&& let Some(target) = entry_str(entry, "targetId")
		{
			edits.insert(target.to_string(), entry.clone());
		}
	}
	let mut projected_entries: Vec<ProjectedSessionEntry> = Vec::with_capacity(context_entries.len());
	for (index, source_entry) in context_entries.into_iter().enumerate() {
		let messages = if entry_type(&source_entry) == "compaction" && index > 0 {
			Vec::new()
		} else {
			let edit = entry_id(&source_entry).and_then(|id| edits.get(id));
			project_context_entry(&source_entry, edit)
		};
		projected_entries.push(ProjectedSessionEntry { source_entry, messages });
	}
	let messages = projected_entries
		.iter()
		.flat_map(|entry| entry.messages.clone())
		.collect();
	SessionProjection {
		entries: projected_entries,
		messages,
		thinking_level,
		model,
	}
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct SessionContext {
	pub messages: Vec<AgentMessage>,
	pub thinking_level: String,
	pub model: Option<SessionModel>,
}

pub fn build_session_context(entries: &[SessionEntry]) -> SessionContext {
	let projection = build_session_projection(entries);
	SessionContext {
		messages: projection.messages,
		thinking_level: projection.thinking_level,
		model: projection.model,
	}
}

fn get_messages_from_projected_entry_for_compaction(entry: &ProjectedSessionEntry) -> Vec<AgentMessage> {
	if entry_type(&entry.source_entry) == "compaction" {
		return Vec::new();
	}
	entry
		.messages
		.iter()
		.filter(|message| message.role() != "system")
		.cloned()
		.collect()
}

// ============================================================================
// Types
// ============================================================================

#[derive(Clone, Debug, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CompactionSettings {
	pub enabled: bool,
	#[serde(with = "rusty_ai::utils::js_number")]
	pub reserve_tokens: f64,
	#[serde(with = "rusty_ai::utils::js_number")]
	pub keep_recent_tokens: f64,
}

impl Default for CompactionSettings {
	fn default() -> Self {
		Self {
			enabled: true,
			reserve_tokens: 16384.0,
			keep_recent_tokens: 20000.0,
		}
	}
}

pub const DEFAULT_COMPACTION_SETTINGS: CompactionSettings = CompactionSettings {
	enabled: true,
	reserve_tokens: 16384.0,
	keep_recent_tokens: 20000.0,
};

/// Result from [`compact`]; the session manager adds uuid/parentUuid when saving.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct CompactionResult {
	pub summary: String,
	pub first_kept_entry_id: String,
	pub tokens_before: f64,
	pub estimated_tokens_after: Option<f64>,
	pub usage: Option<Usage>,
	pub details: Option<Value>,
}

// ============================================================================
// Token calculation
// ============================================================================

/// Total context tokens from usage: the native `totalTokens` field when
/// available, otherwise the component sum.
pub fn calculate_context_tokens(usage: &Usage) -> f64 {
	if usage.total_tokens != 0.0 {
		return usage.total_tokens;
	}
	usage.input + usage.output + usage.cache_read + usage.cache_write
}

fn get_assistant_usage(message: &AgentMessage) -> Option<&Usage> {
	match message {
		AgentMessage::Assistant(assistant) => assistant_usage(assistant),
		_ => None,
	}
}

/// Find the last valid assistant message usage from session entries.
pub fn get_last_assistant_usage(entries: &[SessionEntry]) -> Option<Usage> {
	for entry in entries.iter().rev() {
		if entry_type(entry) != "message" {
			continue;
		}
		let Some(message) = entry.get("message").and_then(AgentMessage::from_json) else {
			continue;
		};
		if let Some(usage) = get_assistant_usage(&message) {
			return Some(usage.clone());
		}
	}
	None
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct ContextUsageEstimate {
	pub tokens: f64,
	pub usage_tokens: f64,
	pub trailing_tokens: f64,
	pub last_usage_index: Option<usize>,
}

fn get_last_assistant_usage_info(messages: &[AgentMessage]) -> Option<(&Usage, usize)> {
	for (index, message) in messages.iter().enumerate().rev() {
		if let Some(usage) = get_assistant_usage(message) {
			return Some((usage, index));
		}
	}
	None
}

/// Estimate context tokens from messages, anchoring on the last assistant usage.
pub fn estimate_context_tokens(messages: &[AgentMessage]) -> ContextUsageEstimate {
	let Some((usage, index)) = get_last_assistant_usage_info(messages) else {
		let estimated: f64 = messages.iter().map(estimate_tokens).sum();
		return ContextUsageEstimate {
			tokens: estimated,
			usage_tokens: 0.0,
			trailing_tokens: estimated,
			last_usage_index: None,
		};
	};

	let usage_tokens = calculate_context_tokens(usage);
	let trailing_tokens: f64 = messages[index + 1..].iter().map(estimate_tokens).sum();
	ContextUsageEstimate {
		tokens: usage_tokens + trailing_tokens,
		usage_tokens,
		trailing_tokens,
		last_usage_index: Some(index),
	}
}

/// Estimate projected context without trusting usage captured before a later
/// edit or compaction.
pub fn estimate_projected_context_tokens(
	projection: &SessionProjection,
	branch_entries: &[SessionEntry],
) -> ContextUsageEstimate {
	let estimate = estimate_context_tokens(&projection.messages);
	if let Some(last_usage_index) = estimate.last_usage_index {
		let mut projected_message_index = 0;
		let mut usage_entry_id: Option<String> = None;
		for entry in &projection.entries {
			let next_message_index = projected_message_index + entry.messages.len();
			if last_usage_index < next_message_index {
				usage_entry_id = entry_id(&entry.source_entry).map(str::to_owned);
				break;
			}
			projected_message_index = next_message_index;
		}

		let usage_entry_index = usage_entry_id
			.and_then(|id| {
				branch_entries
					.iter()
					.position(|entry| entry_id(entry) == Some(id.as_str()))
			})
			.map(|index| index as isize)
			.unwrap_or(-1);
		let mut latest_invalidating: isize = -1;
		for index in (0..branch_entries.len()).rev() {
			let entry = &branch_entries[index];
			if entry_type(entry) == "context_edit" || entry_type(entry) == "compaction" {
				latest_invalidating = index as isize;
				break;
			}
		}
		if usage_entry_index > latest_invalidating {
			return estimate;
		}
	}

	let llm_messages = convert_to_llm(&projection.messages);
	let current_system = get_current_system_message(&llm_messages);
	let mut tokens = 0.0;
	if let Some(system) = current_system {
		tokens += estimate_tokens(&AgentMessage::System(system));
	}
	for message in &projection.messages {
		if message.role() != "system" {
			tokens += estimate_tokens(message);
		}
	}
	ContextUsageEstimate {
		tokens,
		usage_tokens: 0.0,
		trailing_tokens: tokens,
		last_usage_index: None,
	}
}

/// Whether compaction should trigger based on context usage.
pub fn should_compact(context_tokens: f64, context_window: f64, settings: &CompactionSettings) -> bool {
	if !settings.enabled {
		return false;
	}
	context_tokens > context_window - settings.reserve_tokens
}

// ============================================================================
// Cut point detection
// ============================================================================

const ESTIMATED_IMAGE_CHARS: usize = 4800;

fn estimate_text_and_image_content_chars(content: &MessageContent) -> usize {
	match content {
		MessageContent::Text(text) => utf16_len(text),
		MessageContent::Blocks(blocks) => blocks
			.iter()
			.map(|block| match block {
				ContentBlock::Text(value) => utf16_len(&value.text),
				ContentBlock::Image(_) => ESTIMATED_IMAGE_CHARS,
				_ => 0,
			})
			.sum(),
	}
}

/// Estimate token count for a message using the chars/4 heuristic. This is
/// conservative (it overestimates tokens).
pub fn estimate_tokens(message: &AgentMessage) -> f64 {
	let chars = match message {
		AgentMessage::System(system) => {
			let mut chars = estimate_text_and_image_content_chars(&system.content);
			if let Some(sections) = &system.sections {
				for section in sections.values().flatten() {
					chars += utf16_len(section);
				}
			}
			if let Some(tools) = &system.tools_added {
				chars += serde_json::to_string(tools).map(|text| utf16_len(&text)).unwrap_or(0);
			}
			chars
		}
		AgentMessage::User(user) => estimate_text_and_image_content_chars(&user.content),
		AgentMessage::Assistant(assistant) => assistant
			.content
			.iter()
			.map(|block| match block {
				ContentBlock::Text(value) => utf16_len(&value.text),
				ContentBlock::Thinking(value) => utf16_len(&value.thinking),
				ContentBlock::ToolCall(value) => {
					utf16_len(&value.name)
						+ serde_json::to_string(&value.arguments)
							.map(|text| utf16_len(&text))
							.unwrap_or(0)
				}
				ContentBlock::Image(_) => 0,
			})
			.sum(),
		AgentMessage::Custom(custom) => estimate_text_and_image_content_chars(&custom.content),
		AgentMessage::ToolResult(result) => {
			estimate_text_and_image_content_chars(&MessageContent::Blocks(result.content.clone()))
		}
		AgentMessage::BashExecution(bash) => {
			if bash.is_excluded_from_context() {
				return 0.0;
			}
			utf16_len(&bash.command) + utf16_len(&bash.output)
		}
		AgentMessage::BranchSummary(summary) => utf16_len(&summary.summary),
		AgentMessage::CompactionSummary(summary) => utf16_len(&summary.summary),
	};
	(chars as f64 / 4.0).ceil()
}

fn is_cut_point_message(message: &AgentMessage) -> bool {
	matches!(
		message.role(),
		"user" | "assistant" | "bashExecution" | "custom" | "branchSummary" | "compactionSummary"
	)
}

fn is_turn_start_message(message: &AgentMessage) -> bool {
	matches!(
		message.role(),
		"user" | "bashExecution" | "custom" | "branchSummary" | "compactionSummary"
	)
}

fn is_turn_start_entry(entry: &SessionEntry) -> bool {
	if entry_type(entry) == "compaction" {
		return false;
	}
	session_entry_to_context_messages(entry)
		.iter()
		.any(is_turn_start_message)
}

fn find_valid_cut_points(entries: &[SessionEntry], start_index: usize, end_index: usize) -> Vec<usize> {
	let mut cut_points = Vec::new();
	for (index, entry) in entries.iter().enumerate().take(end_index).skip(start_index) {
		if entry_type(entry) == "compaction" {
			continue;
		}
		if session_entry_to_context_messages(entry)
			.iter()
			.any(is_cut_point_message)
		{
			cut_points.push(index);
		}
	}
	cut_points
}

/// Find the context-visible user-role message that starts the turn containing
/// `entry_index`. Returns `None` when no turn start exists in range.
pub fn find_turn_start_index(entries: &[SessionEntry], entry_index: usize, start_index: usize) -> Option<usize> {
	(start_index..=entry_index)
		.rev()
		.find(|&index| is_turn_start_entry(&entries[index]))
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct CutPointResult {
	/// Index of the first entry to keep.
	pub first_kept_entry_index: usize,
	/// Index of the user message that starts the turn being split.
	pub turn_start_index: Option<usize>,
	/// Whether this cut splits a turn.
	pub is_split_turn: bool,
}

/// Find the cut point that keeps approximately `keep_recent_tokens`.
pub fn find_cut_point(
	entries: &[SessionEntry],
	start_index: usize,
	end_index: usize,
	keep_recent_tokens: f64,
) -> CutPointResult {
	let cut_points = find_valid_cut_points(entries, start_index, end_index);
	if cut_points.is_empty() {
		return CutPointResult {
			first_kept_entry_index: start_index,
			turn_start_index: None,
			is_split_turn: false,
		};
	}

	let mut accumulated_tokens = 0.0;
	let mut cut_index = cut_points[0];
	for index in (start_index..end_index).rev() {
		let entry = &entries[index];
		let message_tokens: f64 = session_entry_to_context_messages(entry)
			.iter()
			.map(estimate_tokens)
			.sum();
		if message_tokens == 0.0 {
			continue;
		}
		accumulated_tokens += message_tokens;
		if accumulated_tokens >= keep_recent_tokens {
			cut_index = cut_points
				.iter()
				.copied()
				.find(|candidate| *candidate >= index)
				.unwrap_or(*cut_points.last().unwrap());
			break;
		}
	}

	while cut_index > start_index {
		let previous = &entries[cut_index - 1];
		if entry_type(previous) == "compaction" || !session_entry_to_context_messages(previous).is_empty() {
			break;
		}
		cut_index -= 1;
	}

	let starts_turn = is_turn_start_entry(&entries[cut_index]);
	let turn_start_index = if starts_turn {
		None
	} else {
		find_turn_start_index(entries, cut_index, start_index)
	};
	CutPointResult {
		first_kept_entry_index: cut_index,
		turn_start_index,
		is_split_turn: !starts_turn && turn_start_index.is_some(),
	}
}

// ============================================================================
// Summarization prompts
// ============================================================================

const SUMMARIZATION_PROMPT: &str = r#"The messages above are a conversation to summarize. Create a structured context checkpoint summary that another LLM will use to continue the work.

Use this EXACT format:

## Goal
[What is the user trying to accomplish? Can be multiple items if the session covers different tasks.]

## Constraints & Preferences
- [Any constraints, preferences, or requirements mentioned by user]
- [Or "(none)" if none were mentioned]

## Progress
### Done
- [x] [Completed tasks/changes]

### In Progress
- [ ] [Current work]

### Blocked
- [Issues preventing progress, if any]

## Key Decisions
- **[Decision]**: [Brief rationale]

## Next Steps
1. [Ordered list of what should happen next]

## Critical Context
- [Any data, examples, or references needed to continue]
- [Or "(none)" if not applicable]

Keep each section concise. Preserve exact file paths, function names, and error messages."#;

const UPDATE_SUMMARIZATION_INSTRUCTIONS: &str = r#"Update the existing structured summary with new information. RULES:
- PRESERVE all existing information from the previous summary
- ADD new progress, decisions, and context from the new messages
- UPDATE the Progress section: move items from "In Progress" to "Done" when completed
- UPDATE "Next Steps" based on what was accomplished
- PRESERVE exact file paths, function names, and error messages
- If something is no longer relevant, you may remove it

Use this EXACT format:

## Goal
[Preserve existing goals, add new ones if the task expanded]

## Constraints & Preferences
- [Preserve existing, add new ones discovered]

## Progress
### Done
- [x] [Include previously done items AND newly completed items]

### In Progress
- [ ] [Current work - update based on progress]

### Blocked
- [Current blockers - remove if resolved]

## Key Decisions
- **[Decision]**: [Brief rationale] (preserve all previous, add new)

## Next Steps
1. [Update based on current state]

## Critical Context
- [Preserve important context, add new if needed]

Keep each section concise. Preserve exact file paths, function names, and error messages."#;

const UPDATE_SUMMARIZATION_PROMPT: &str = "The messages above are NEW conversation messages to incorporate into the existing summary provided in <previous-summary> tags.\n\n";

/// Error message when a summarization response cannot safely be persisted.
pub fn get_summarization_failure(response: &AssistantMessage, label: &str) -> Option<String> {
	if response.stop_reason == StopReason::Error {
		return Some(format!(
			"{label} failed: {}",
			response
				.error_message
				.as_deref()
				.filter(|message| !message.is_empty())
				.unwrap_or("Unknown error")
		));
	}
	if response.stop_reason == StopReason::Length {
		return Some(format!(
			"{label} failed: generation hit the token cap and the summary is incomplete"
		));
	}
	None
}

pub(crate) fn now_ms() -> i64 {
	SystemTime::now()
		.duration_since(UNIX_EPOCH)
		.map(|duration| duration.as_millis() as i64)
		.unwrap_or(0)
}

fn create_summarization_options(
	model: &Model,
	api_key: Option<&str>,
	headers: Option<ProviderHeaders>,
	env: Option<ProviderEnv>,
	cancel: Option<tokio_util::sync::CancellationToken>,
	thinking_level: Option<ThinkingLevel>,
	session_id: Option<&str>,
) -> SimpleStreamOptions {
	let mut options = SimpleStreamOptions {
		stream: StreamOptions {
			api_key: api_key.map(str::to_owned),
			headers,
			env,
			cancel,
			session_id: session_id.map(str::to_owned),
			..StreamOptions::default()
		},
		..SimpleStreamOptions::default()
	};
	if model.reasoning && thinking_level.is_some() {
		options.reasoning = thinking_level;
	}
	options
}

/// Extra collaborators for a summarization call. The reference reads the global
/// provider registry through `completeSimple`; Rusty requires the caller to pass
/// the registry or a stream function.
#[derive(Default)]
pub struct SummarizationClients<'a> {
	pub models: Option<&'a Models>,
	pub stream_fn: Option<&'a StreamFn>,
	pub retry: Option<&'a RetryPolicy>,
	pub callbacks: Option<&'a RetryCallbacks>,
}

/// Shared choke point for every compaction/branch-summary summarization call.
/// Wraps the single LLM call in [`retry_assistant_call`] so transient stream
/// drops honor the configured retry policy.
pub async fn complete_summarization(
	model: &Model,
	context: TranscriptContext,
	options: SimpleStreamOptions,
	clients: SummarizationClients<'_>,
) -> AssistantMessage {
	let mut request_options = options;
	request_options.stream.cache_retention = Some(CacheRetention::None);
	if request_options.stream.session_id.is_none() {
		request_options.stream.session_id = Some(uuidv7(Some(now_ms())));
	}

	let produce = || {
		let model = model.clone();
		let context = context.clone();
		let options = request_options.clone();
		async move {
			if let Some(stream_fn) = clients.stream_fn {
				return stream_fn(&model, context, options).result().await;
			}
			if let Some(models) = clients.models {
				let context = Context {
					system_prompt: None,
					messages: context.messages,
					tools: None,
				};
				return models.complete_simple(&model, context, Some(options)).await;
			}
			AssistantMessage {
				content: Vec::new(),
				api: model.api.clone(),
				provider: model.provider.clone(),
				model: model.id.clone(),
				usage: Usage::zero(),
				stop_reason: StopReason::Error,
				error_message: Some("No model registry or stream function was provided for summarization".to_string()),
				timestamp: now_ms(),
				..AssistantMessage::default()
			}
		}
	};
	retry_assistant_call(
		produce,
		clients.retry,
		request_options.stream.cancel.as_ref(),
		clients.callbacks,
	)
	.await
}

fn build_summarization_context(prompt_text: &str) -> TranscriptContext {
	let context = Context {
		system_prompt: Some(SUMMARIZATION_SYSTEM_PROMPT.to_string()),
		messages: vec![Message::User(UserMessage {
			role: "user".to_string(),
			content: MessageContent::Blocks(vec![ContentBlock::text(prompt_text)]),
			timestamp: now_ms(),
		})],
		tools: None,
	};
	normalize_context(&context)
}

/// Options for [`generate_summary`] / [`generate_summary_with_usage`] / [`compact`].
#[derive(Default)]
pub struct SummaryOptions<'a> {
	pub api_key: Option<&'a str>,
	pub headers: Option<ProviderHeaders>,
	pub cancel: Option<tokio_util::sync::CancellationToken>,
	pub custom_instructions: Option<&'a str>,
	pub previous_summary: Option<&'a str>,
	pub thinking_level: Option<ThinkingLevel>,
	pub env: Option<ProviderEnv>,
	pub session_id: Option<&'a str>,
	pub clients: SummarizationClients<'a>,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct SummaryWithUsage {
	pub text: String,
	pub usage: Usage,
}

/// Generate a summary of the conversation using the LLM.
pub async fn generate_summary(
	messages: &[AgentMessage],
	model: &Model,
	options: SummaryOptions<'_>,
) -> Result<String, SummarizationError> {
	Ok(generate_summary_with_usage(messages, model, options).await?.text)
}

/// Generate or update a conversation summary and return its provider usage.
pub async fn generate_summary_with_usage(
	messages: &[AgentMessage],
	model: &Model,
	options: SummaryOptions<'_>,
) -> Result<SummaryWithUsage, SummarizationError> {
	let mut base_prompt = if options.previous_summary.is_some() {
		format!("{UPDATE_SUMMARIZATION_PROMPT}{UPDATE_SUMMARIZATION_INSTRUCTIONS}")
	} else {
		SUMMARIZATION_PROMPT.to_string()
	};
	if let Some(custom) = options.custom_instructions {
		base_prompt = format!("{base_prompt}\n\nAdditional focus: {custom}");
	}

	let llm_messages = convert_to_llm(messages);
	let conversation_text = serialize_conversation(&llm_messages);

	let mut prompt_text = format!("<conversation>\n{conversation_text}\n</conversation>\n\n");
	if let Some(previous_summary) = options.previous_summary {
		prompt_text.push_str(&format!(
			"<previous-summary>\n{previous_summary}\n</previous-summary>\n\n"
		));
	}
	prompt_text.push_str(&base_prompt);

	let completion_options = create_summarization_options(
		model,
		options.api_key,
		options.headers.clone(),
		options.env.clone(),
		options.cancel.clone(),
		options.thinking_level,
		options.session_id,
	);

	let response = complete_summarization(
		model,
		build_summarization_context(&prompt_text),
		completion_options,
		options.clients,
	)
	.await;

	if let Some(failure) = get_summarization_failure(&response, "Summarization") {
		return Err(SummarizationError::Summarization(failure));
	}
	if response
		.content
		.iter()
		.any(|block| matches!(block, ContentBlock::ToolCall(_)))
	{
		return Err(SummarizationError::SummarizationToolCall);
	}

	let text = message_content_text(&MessageContent::Blocks(response.content.clone()));
	Ok(SummaryWithUsage {
		text,
		usage: response.usage,
	})
}

// ============================================================================
// Compaction Preparation (for extensions)
// ============================================================================

pub struct CompactionPreparation {
	pub first_kept_entry_id: String,
	pub messages_to_summarize: Vec<AgentMessage>,
	pub turn_prefix_messages: Vec<AgentMessage>,
	pub is_split_turn: bool,
	pub tokens_before: f64,
	pub previous_summary: Option<String>,
	pub file_ops: FileOperations,
	pub settings: CompactionSettings,
}

fn is_projected_turn_start(entry: &ProjectedSessionEntry) -> bool {
	if entry_type(&entry.source_entry) == "compaction" {
		return false;
	}
	entry.messages.iter().any(is_turn_start_message)
}

fn find_projected_turn_start_index(
	entries: &[ProjectedSessionEntry],
	entry_index: usize,
	start_index: usize,
) -> Option<usize> {
	(start_index..=entry_index)
		.rev()
		.find(|&index| is_projected_turn_start(&entries[index]))
}

fn find_projected_cut_point(
	entries: &[ProjectedSessionEntry],
	start_index: usize,
	end_index: usize,
	keep_recent_tokens: f64,
) -> CutPointResult {
	let mut cut_points: Vec<usize> = Vec::new();
	for (index, entry) in entries.iter().enumerate().take(end_index).skip(start_index) {
		if entry_type(&entry.source_entry) != "compaction" && entry.messages.iter().any(is_cut_point_message) {
			cut_points.push(index);
		}
	}
	if cut_points.is_empty() {
		return CutPointResult {
			first_kept_entry_index: start_index,
			turn_start_index: None,
			is_split_turn: false,
		};
	}

	let mut accumulated_tokens = 0.0;
	let mut exceeded_budget = false;
	let mut cut_index = cut_points[0];
	for index in (start_index..end_index).rev() {
		let message_tokens: f64 = entries[index].messages.iter().map(estimate_tokens).sum();
		if message_tokens == 0.0 {
			continue;
		}
		accumulated_tokens += message_tokens;
		if accumulated_tokens >= keep_recent_tokens {
			exceeded_budget = true;
			cut_index = cut_points
				.iter()
				.copied()
				.find(|candidate| *candidate >= index)
				.unwrap_or(*cut_points.last().unwrap());
			break;
		}
	}

	let suffix = &entries[cut_index + 1..end_index];
	let is_intrinsically_visible = |entry: &ProjectedSessionEntry| {
		entry_type(&entry.source_entry) != "context_edit"
			&& !session_entry_to_context_messages(&entry.source_entry).is_empty()
	};
	let is_omitted = |entry: &ProjectedSessionEntry| is_intrinsically_visible(entry) && entry.messages.is_empty();
	let omitted_suffix_ids: BTreeSet<&str> = suffix
		.iter()
		.filter(|entry| is_omitted(entry))
		.filter_map(|entry| entry_id(&entry.source_entry))
		.collect();
	let has_external_replacement = suffix.iter().any(|entry| {
		entry_type(&entry.source_entry) == "context_edit"
			&& !entry
				.source_entry
				.get("replacement")
				.map(Value::is_null)
				.unwrap_or(true)
			&& entry_str(&entry.source_entry, "targetId").is_some_and(|target| !omitted_suffix_ids.contains(target))
	});
	let is_recovery_omission_suffix = exceeded_budget
		&& !has_external_replacement
		&& suffix.iter().any(|entry| {
			entry_type(&entry.source_entry) == "message"
				&& entry
					.source_entry
					.get("message")
					.and_then(Value::as_object)
					.and_then(|message| message.get("role"))
					.and_then(Value::as_str)
					== Some("assistant")
				&& is_omitted(entry)
		}) && suffix.iter().all(|entry| {
		entry_type(&entry.source_entry) != "compaction" && (!is_intrinsically_visible(entry) || is_omitted(entry))
	});
	if is_recovery_omission_suffix {
		cut_index += 1;
	}

	while cut_index > start_index {
		let previous = &entries[cut_index - 1];
		if entry_type(&previous.source_entry) == "compaction" || !previous.messages.is_empty() {
			break;
		}
		cut_index -= 1;
	}

	let starts_turn = is_projected_turn_start(&entries[cut_index]);
	let turn_start_index = if starts_turn {
		None
	} else {
		find_projected_turn_start_index(entries, cut_index, start_index)
	};
	CutPointResult {
		first_kept_entry_index: cut_index,
		turn_start_index,
		is_split_turn: !starts_turn && turn_start_index.is_some(),
	}
}

pub fn prepare_compaction(
	path_entries: &[SessionEntry],
	settings: &CompactionSettings,
) -> Option<CompactionPreparation> {
	if path_entries
		.last()
		.is_some_and(|entry| entry_type(entry) == "compaction")
	{
		return None;
	}

	let projection = build_session_projection(path_entries);
	let projected_entries = &projection.entries;
	let source_entries: Vec<SessionEntry> = projected_entries
		.iter()
		.map(|entry| entry.source_entry.clone())
		.collect();
	let prev_compaction_index = projected_entries
		.iter()
		.position(|entry| entry_type(&entry.source_entry) == "compaction" && !entry.messages.is_empty())
		.map(|index| index as isize)
		.unwrap_or(-1);

	let mut previous_summary: Option<String> = None;
	let mut boundary_start = 0;
	if prev_compaction_index >= 0 {
		previous_summary = projected_entries[prev_compaction_index as usize]
			.source_entry
			.get("summary")
			.and_then(Value::as_str)
			.map(str::to_owned);
		boundary_start = prev_compaction_index as usize + 1;
	}
	let boundary_end = projected_entries.len();
	let tokens_before = estimate_projected_context_tokens(&projection, path_entries).tokens;
	let cut_point = find_projected_cut_point(
		projected_entries,
		boundary_start,
		boundary_end,
		settings.keep_recent_tokens,
	);

	let first_kept_entry = projected_entries
		.get(cut_point.first_kept_entry_index)?
		.source_entry
		.clone();
	let first_kept_entry_id = entry_id(&first_kept_entry)?.to_string();
	let history_end = if cut_point.is_split_turn {
		cut_point.turn_start_index?
	} else {
		cut_point.first_kept_entry_index
	};

	let messages_to_summarize: Vec<AgentMessage> = projected_entries[boundary_start..history_end]
		.iter()
		.flat_map(get_messages_from_projected_entry_for_compaction)
		.collect();
	let turn_prefix_messages: Vec<AgentMessage> = if cut_point.is_split_turn {
		let turn_start = cut_point.turn_start_index?;
		projected_entries[turn_start..cut_point.first_kept_entry_index]
			.iter()
			.flat_map(get_messages_from_projected_entry_for_compaction)
			.collect()
	} else {
		Vec::new()
	};

	if messages_to_summarize.is_empty() && turn_prefix_messages.is_empty() {
		return None;
	}

	let mut file_ops = extract_file_operations(&messages_to_summarize, &source_entries, prev_compaction_index);
	if cut_point.is_split_turn {
		for message in &turn_prefix_messages {
			extract_file_ops_from_message(message, &mut file_ops);
		}
	}

	Some(CompactionPreparation {
		first_kept_entry_id,
		messages_to_summarize,
		turn_prefix_messages,
		is_split_turn: cut_point.is_split_turn,
		tokens_before,
		previous_summary,
		file_ops,
		settings: settings.clone(),
	})
}

// ============================================================================
// Main compaction function
// ============================================================================

const TURN_PREFIX_SUMMARIZATION_PROMPT: &str = r#"The messages above are earlier context from an ongoing conversation. Later messages are stored separately and do not need to be reconstructed.

Create a concise checkpoint of the user's request and the progress shown above. This checkpoint will be placed before the later messages so the conversation can continue with the necessary context.

## Original Request
[What did the user ask for?]

## Progress So Far
- [Key decisions and work completed in these messages]

## Context Needed to Continue
- [Information from these messages needed to understand the later work]

Only summarize information explicitly present above. Do not infer or recreate later messages."#;

/// Generate summaries for compaction using prepared data.
pub async fn compact(
	preparation: &CompactionPreparation,
	model: &Model,
	options: SummaryOptions<'_>,
) -> Result<CompactionResult, SummarizationError> {
	let CompactionPreparation {
		first_kept_entry_id,
		messages_to_summarize,
		turn_prefix_messages,
		is_split_turn,
		tokens_before,
		previous_summary,
		file_ops,
		..
	} = preparation;

	let (summary, summary_usage) = if *is_split_turn && !turn_prefix_messages.is_empty() {
		let mut history_text = previous_summary
			.clone()
			.unwrap_or_else(|| "No prior history.".to_string());
		let mut history_usage: Option<Usage> = None;
		if !messages_to_summarize.is_empty() {
			let history_result = generate_summary_with_usage(
				messages_to_summarize,
				model,
				SummaryOptions {
					custom_instructions: options.custom_instructions,
					previous_summary: previous_summary.as_deref(),
					thinking_level: options.thinking_level,
					session_id: options.session_id,
					api_key: options.api_key,
					headers: options.headers.clone(),
					cancel: options.cancel.clone(),
					env: options.env.clone(),
					clients: SummarizationClients {
						models: options.clients.models,
						stream_fn: options.clients.stream_fn,
						retry: options.clients.retry,
						callbacks: options.clients.callbacks,
					},
				},
			)
			.await?;
			history_text = history_result.text;
			history_usage = Some(history_result.usage);
		}
		let turn_prefix_result = generate_turn_prefix_summary(turn_prefix_messages, model, &options).await?;
		let summary = format!(
			"{history_text}\n\n---\n\n**Turn Context (split turn):**\n\n{}",
			turn_prefix_result.text
		);
		let usage = match history_usage {
			Some(history) => combine_usage(&history, &turn_prefix_result.usage),
			None => turn_prefix_result.usage,
		};
		(summary, usage)
	} else {
		let result = generate_summary_with_usage(
			messages_to_summarize,
			model,
			SummaryOptions {
				custom_instructions: options.custom_instructions,
				previous_summary: previous_summary.as_deref(),
				thinking_level: options.thinking_level,
				session_id: options.session_id,
				api_key: options.api_key,
				headers: options.headers.clone(),
				cancel: options.cancel.clone(),
				env: options.env.clone(),
				clients: SummarizationClients {
					models: options.clients.models,
					stream_fn: options.clients.stream_fn,
					retry: options.clients.retry,
					callbacks: options.clients.callbacks,
				},
			},
		)
		.await?;
		(result.text, result.usage)
	};

	let (read_files, modified_files) = compute_file_lists(file_ops);
	let mut summary = summary;
	summary.push_str(&format_file_operations(&read_files, &modified_files));

	if first_kept_entry_id.is_empty() {
		return Err(SummarizationError::MissingFirstKeptEntryId);
	}

	Ok(CompactionResult {
		summary,
		first_kept_entry_id: first_kept_entry_id.clone(),
		tokens_before: *tokens_before,
		usage: Some(summary_usage),
		details: Some(
			serde_json::to_value(CompactionDetails {
				read_files,
				modified_files,
			})
			.unwrap_or(Value::Null),
		),
		..CompactionResult::default()
	})
}

async fn generate_turn_prefix_summary(
	messages: &[AgentMessage],
	model: &Model,
	options: &SummaryOptions<'_>,
) -> Result<SummaryWithUsage, SummarizationError> {
	let llm_messages = convert_to_llm(messages);
	let conversation_text = serialize_conversation(&llm_messages);
	let mut prompt_text =
		format!("# Conversation\n{conversation_text}\n\n# Instructions\n{TURN_PREFIX_SUMMARIZATION_PROMPT}");
	if let Some(custom) = options.custom_instructions {
		prompt_text = format!("{prompt_text}\n\nAdditional focus: {custom}");
	}

	let response = complete_summarization(
		model,
		build_summarization_context(&prompt_text),
		create_summarization_options(
			model,
			options.api_key,
			options.headers.clone(),
			options.env.clone(),
			options.cancel.clone(),
			options.thinking_level,
			options.session_id,
		),
		SummarizationClients {
			models: options.clients.models,
			stream_fn: options.clients.stream_fn,
			retry: options.clients.retry,
			callbacks: options.clients.callbacks,
		},
	)
	.await;

	if let Some(failure) = get_summarization_failure(&response, "Turn prefix summarization") {
		return Err(SummarizationError::TurnPrefix(failure));
	}
	if response
		.content
		.iter()
		.any(|block| matches!(block, ContentBlock::ToolCall(_)))
	{
		return Err(SummarizationError::TurnPrefixToolCall);
	}

	Ok(SummaryWithUsage {
		text: message_content_text(&MessageContent::Blocks(response.content.clone())),
		usage: response.usage,
	})
}

fn combine_usage(first: &Usage, second: &Usage) -> Usage {
	Usage {
		input: first.input + second.input,
		output: first.output + second.output,
		cache_read: first.cache_read + second.cache_read,
		cache_write: first.cache_write + second.cache_write,
		cache_write1h: match (first.cache_write1h, second.cache_write1h) {
			(None, None) => None,
			(left, right) => Some(left.unwrap_or(0.0) + right.unwrap_or(0.0)),
		},
		reasoning: match (first.reasoning, second.reasoning) {
			(None, None) => None,
			(left, right) => Some(left.unwrap_or(0.0) + right.unwrap_or(0.0)),
		},
		image_output: match (first.image_output, second.image_output) {
			(None, None) => None,
			(left, right) => Some(left.unwrap_or(0.0) + right.unwrap_or(0.0)),
		},
		total_tokens: first.total_tokens + second.total_tokens,
		cost: rusty_ai::UsageCost {
			input: first.cost.input + second.cost.input,
			output: first.cost.output + second.cost.output,
			cache_read: first.cost.cache_read + second.cost.cache_read,
			cache_write: first.cost.cache_write + second.cost.cache_write,
			total: first.cost.total + second.cost.total,
			total_from_provider: match (first.cost.total_from_provider, second.cost.total_from_provider) {
				(Some(true), Some(true)) => Some(true),
				_ => None,
			},
		},
	}
}
