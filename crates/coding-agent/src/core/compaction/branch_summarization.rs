//! Port of `packages/coding-agent/src/core/compaction/branch-summarization.ts`.
//!
//! When navigating to a different point in the session tree, this generates a
//! summary of the branch being left so context is not lost.

use std::collections::BTreeMap;

use rusty_ai::model_schema::ThinkingLevel;
use rusty_ai::utils::retry::{RetryCallbacks, RetryPolicy};
use rusty_ai::utils::transcript::normalize_context;
use rusty_ai::{
	ContentBlock, Context, Message, MessageContent, Model, Models, ProviderEnv, ProviderHeaders, SimpleStreamOptions,
	StopReason, Usage, UserMessage,
};
use serde_json::Value;

use super::agent_message::{
	AgentMessage, convert_to_llm, create_branch_summary_message, create_compaction_summary_message,
	create_custom_message, message_content_text,
};
use super::compaction::{
	StreamFn, SummarizationClients, complete_summarization, estimate_tokens, get_summarization_failure,
};
use super::utils::{
	FileOperations, SUMMARIZATION_SYSTEM_PROMPT, compute_file_lists, create_file_ops, extract_file_ops_from_message,
	format_file_operations, parse_iso_timestamp_ms, serialize_conversation,
};
use crate::core::session_manager::{SessionEntry, SessionManager};

// ============================================================================
// Types
// ============================================================================

#[derive(Clone, Debug, Default, PartialEq)]
pub struct BranchSummaryResult {
	pub summary: Option<String>,
	pub usage: Option<Usage>,
	pub read_files: Option<Vec<String>>,
	pub modified_files: Option<Vec<String>>,
	pub aborted: Option<bool>,
	pub error: Option<String>,
}

/// Details stored in `BranchSummaryEntry.details` for file tracking.
#[derive(Clone, Debug, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BranchSummaryDetails {
	pub read_files: Vec<String>,
	pub modified_files: Vec<String>,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct BranchPreparation {
	pub messages: Vec<AgentMessage>,
	pub file_ops: FileOperations,
	pub total_tokens: f64,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct CollectEntriesResult {
	pub entries: Vec<SessionEntry>,
	pub common_ancestor_id: Option<String>,
}

/// Options for [`generate_branch_summary`]. The reference passes an options
/// object; Rust keeps the same field names.
pub struct GenerateBranchSummaryOptions<'a> {
	pub model: &'a Model,
	pub api_key: Option<&'a str>,
	pub headers: Option<ProviderHeaders>,
	pub env: Option<ProviderEnv>,
	pub cancel: Option<tokio_util::sync::CancellationToken>,
	pub thinking_level: Option<ThinkingLevel>,
	pub custom_instructions: Option<&'a str>,
	pub replace_instructions: bool,
	pub reserve_tokens: f64,
	pub stream_fn: Option<&'a StreamFn>,
	pub models: Option<&'a Models>,
	pub retry: Option<&'a RetryPolicy>,
	pub callbacks: Option<&'a RetryCallbacks>,
}

impl<'a> GenerateBranchSummaryOptions<'a> {
	pub fn new(model: &'a Model) -> Self {
		Self {
			model,
			api_key: None,
			headers: None,
			env: None,
			cancel: None,
			thinking_level: None,
			custom_instructions: None,
			replace_instructions: false,
			reserve_tokens: 16_384.0,
			stream_fn: None,
			models: None,
			retry: None,
			callbacks: None,
		}
	}
}

// ============================================================================
// Entry Collection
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

/// Collect entries to summarize when navigating from one position to another.
/// Walks from `old_leaf_id` back to the common ancestor with `new_leaf_id`; it
/// does not stop at compaction boundaries.
pub fn collect_entries_for_branch_summary(
	session: &SessionManager,
	old_leaf_id: Option<&str>,
	new_leaf_id: Option<&str>,
) -> CollectEntriesResult {
	let Some(old_leaf_id) = old_leaf_id else {
		return CollectEntriesResult::default();
	};

	let old_path: std::collections::BTreeSet<String> = session
		.get_branch(Some(old_leaf_id))
		.into_iter()
		.filter_map(|entry| entry_id(&entry).map(str::to_owned))
		.collect();
	let new_leaf_path = match new_leaf_id {
		None => Vec::new(),
		Some(id) => session.get_branch(Some(id)),
	};

	let mut common_ancestor_id: Option<String> = None;
	for entry in new_leaf_path.iter().rev() {
		if let Some(id) = entry_id(entry)
			&& old_path.contains(id)
		{
			common_ancestor_id = Some(id.to_string());
			break;
		}
	}

	let mut entries: Vec<SessionEntry> = Vec::new();
	let mut current = Some(old_leaf_id.to_string());
	while let Some(id) = current.clone() {
		if Some(id.as_str()) == common_ancestor_id.as_deref() {
			break;
		}
		let Some(entry) = session.get_entry(&id).cloned() else {
			break;
		};
		current = entry_str(&entry, "parentId").map(str::to_owned);
		entries.push(entry);
	}
	entries.reverse();

	CollectEntriesResult {
		entries,
		common_ancestor_id,
	}
}

// ============================================================================
// Entry to Message Conversion
// ============================================================================

fn get_message_from_entry(entry: &SessionEntry, edit: Option<&SessionEntry>) -> Option<AgentMessage> {
	match entry_type(entry) {
		"message" => {
			let message = AgentMessage::from_json(entry.get("message")?)?;
			if message.role() == "toolResult" {
				return None;
			}
			Some(match edit {
				Some(edit) => super::compaction::project_context_entry(entry, Some(edit))
					.into_iter()
					.next()?,
				None => message,
			})
		}
		"custom_message" => {
			if let Some(edit) = edit {
				return super::compaction::project_context_entry(entry, Some(edit))
					.into_iter()
					.next();
			}
			let content = entry
				.get("content")
				.cloned()
				.and_then(|value| serde_json::from_value::<MessageContent>(value).ok())
				.unwrap_or(MessageContent::Blocks(Vec::new()));
			Some(AgentMessage::Custom(create_custom_message(
				entry_str(entry, "customType").unwrap_or(""),
				content,
				entry.get("display").and_then(Value::as_bool).unwrap_or(false),
				entry.get("details").cloned().filter(|value| !value.is_null()),
				entry_timestamp(entry),
			)))
		}
		"branch_summary" => Some(AgentMessage::BranchSummary(create_branch_summary_message(
			entry_str(entry, "summary").unwrap_or(""),
			entry_str(entry, "fromId").map(str::to_owned),
			entry_timestamp(entry),
		))),
		"compaction" => Some(AgentMessage::CompactionSummary(create_compaction_summary_message(
			entry_str(entry, "summary").unwrap_or(""),
			entry.get("tokensBefore").and_then(Value::as_f64).unwrap_or(0.0),
			entry_timestamp(entry),
		))),
		_ => None,
	}
}

/// Prepare entries for summarization with a token budget.
///
/// Walks entries from newest to oldest, adding messages until the budget is
/// hit. Also collects file operations from tool calls and from earlier
/// branch-summary details (cumulative tracking).
pub fn prepare_branch_entries(entries: &[SessionEntry], token_budget: f64) -> BranchPreparation {
	let mut messages: Vec<AgentMessage> = Vec::new();
	let mut file_ops = create_file_ops();
	let mut total_tokens = 0.0;

	for entry in entries {
		if entry_type(entry) == "branch_summary"
			&& !entry.get("fromHook").and_then(Value::as_bool).unwrap_or(false)
			&& let Some(details) = entry.get("details").and_then(Value::as_object)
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
	}

	let mut edits: BTreeMap<String, SessionEntry> = BTreeMap::new();
	for entry in entries {
		if entry_type(entry) == "context_edit"
			&& let Some(target) = entry_str(entry, "targetId")
		{
			edits.insert(target.to_string(), entry.clone());
		}
	}

	for index in (0..entries.len()).rev() {
		let entry = &entries[index];
		let edit = entry_id(entry).and_then(|id| edits.get(id));
		let Some(message) = get_message_from_entry(entry, edit) else {
			continue;
		};

		extract_file_ops_from_message(&message, &mut file_ops);

		let tokens = estimate_tokens(&message);
		if token_budget > 0.0 && total_tokens + tokens > token_budget {
			if (entry_type(entry) == "compaction" || entry_type(entry) == "branch_summary")
				&& total_tokens < token_budget * 0.9
			{
				messages.insert(0, message);
				total_tokens += tokens;
			}
			break;
		}

		messages.insert(0, message);
		total_tokens += tokens;
	}

	BranchPreparation {
		messages,
		file_ops,
		total_tokens,
	}
}

// ============================================================================
// Summary Generation
// ============================================================================

const BRANCH_SUMMARY_PREAMBLE: &str =
	"The user explored a different conversation branch before returning here.\nSummary of that exploration:\n\n";

const BRANCH_SUMMARY_PROMPT: &str = r#"Create a structured summary of this conversation branch for context when returning later.

Use this EXACT format:

## Goal
[What was the user trying to accomplish in this branch?]

## Constraints & Preferences
- [Any constraints, preferences, or requirements mentioned]
- [Or "(none)" if none were mentioned]

## Progress
### Done
- [x] [Completed tasks/changes]

### In Progress
- [ ] [Work that was started but not finished]

### Blocked
- [Issues preventing progress, if any]

## Key Decisions
- **[Decision]**: [Brief rationale]

## Next Steps
1. [What should happen next to continue this work]

Keep each section concise. Preserve exact file paths, function names, and error messages."#;

/// Generate a summary of abandoned branch entries.
pub async fn generate_branch_summary(
	entries: &[SessionEntry],
	options: GenerateBranchSummaryOptions<'_>,
) -> BranchSummaryResult {
	let model = options.model;
	let context_window = if model.context_window != 0.0 {
		model.context_window
	} else {
		128_000.0
	};
	let token_budget = context_window - options.reserve_tokens;

	let BranchPreparation { messages, file_ops, .. } = prepare_branch_entries(entries, token_budget);
	if messages.is_empty() {
		return BranchSummaryResult {
			summary: Some("No content to summarize".to_string()),
			..BranchSummaryResult::default()
		};
	}

	let llm_messages = convert_to_llm(&messages);
	let conversation_text = serialize_conversation(&llm_messages);

	let instructions = match (options.replace_instructions, options.custom_instructions) {
		(true, Some(custom)) => custom.to_string(),
		(false, Some(custom)) => format!("{BRANCH_SUMMARY_PROMPT}\n\nAdditional focus: {custom}"),
		_ => BRANCH_SUMMARY_PROMPT.to_string(),
	};
	let prompt_text = format!("<conversation>\n{conversation_text}\n</conversation>\n\n{instructions}");

	let context = normalize_context(&Context {
		system_prompt: Some(SUMMARIZATION_SYSTEM_PROMPT.to_string()),
		messages: vec![Message::User(UserMessage {
			role: "user".to_string(),
			content: MessageContent::Blocks(vec![ContentBlock::text(prompt_text)]),
			timestamp: super::compaction::now_ms(),
		})],
		tools: None,
	});

	let mut request_options = SimpleStreamOptions::default();
	request_options.stream.api_key = options.api_key.map(str::to_owned);
	request_options.stream.headers = options.headers.clone();
	request_options.stream.env = options.env.clone();
	request_options.stream.cancel = options.cancel.clone();
	if model.reasoning && options.thinking_level.is_some() {
		request_options.reasoning = options.thinking_level;
	}

	let response = complete_summarization(
		model,
		context,
		request_options,
		SummarizationClients {
			models: options.models,
			stream_fn: options.stream_fn,
			retry: options.retry,
			callbacks: options.callbacks,
		},
	)
	.await;

	if response.stop_reason == StopReason::Aborted {
		return BranchSummaryResult {
			aborted: Some(true),
			..BranchSummaryResult::default()
		};
	}
	if let Some(failure) = get_summarization_failure(&response, "Branch summarization") {
		return BranchSummaryResult {
			error: Some(failure),
			..BranchSummaryResult::default()
		};
	}
	if response
		.content
		.iter()
		.any(|block| matches!(block, ContentBlock::ToolCall(_)))
	{
		return BranchSummaryResult {
			error: Some("Branch summarization attempted to call a tool".to_string()),
			..BranchSummaryResult::default()
		};
	}

	let mut summary = message_content_text(&MessageContent::Blocks(response.content.clone()));
	summary = format!("{BRANCH_SUMMARY_PREAMBLE}{summary}");

	let (read_files, modified_files) = compute_file_lists(&file_ops);
	summary.push_str(&format_file_operations(&read_files, &modified_files));

	BranchSummaryResult {
		summary: Some(if summary.is_empty() {
			"No summary generated".to_string()
		} else {
			summary
		}),
		usage: Some(response.usage),
		read_files: Some(read_files),
		modified_files: Some(modified_files),
		aborted: None,
		error: None,
	}
}
