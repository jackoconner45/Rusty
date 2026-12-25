//! Port of `packages/coding-agent/src/core/agent-session.ts` (core, non-extension surface).
//!
//! The reference class is shared by interactive, print, and RPC modes. This port wires the
//! existing Rust core modules (session/settings/resource loaders, model runtime, built-in tools,
//! compaction, bash execution, export, and usage totals) around `rusty-agent`'s `Agent`.
//!
//! Runtime `.js` extensions are bound through `core::extensions`; `has_extension_handlers` reports
//! whether any extension hooks are installed.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{SystemTime, UNIX_EPOCH};

use regex::Regex;
use rusty_agent::Agent;
use rusty_agent::types::{
	AgentContext, AgentEvent, AgentRequestUpdate, AgentState, AgentTool as RustyAgentTool,
	AgentToolResult as RustyAgentToolResult, AgentToolUpdateCallback, BoxFuture, PrepareRequest, PrepareRequestContext,
	QueueMode,
};
use rusty_ai::model_schema::{ModelThinkingLevel, ThinkingLevel};
use rusty_ai::models::{clamp_thinking_level, get_supported_thinking_levels, models_are_equal};
use rusty_ai::types::{
	AssistantMessage, AssistantMessageEvent, ContentBlock, ImageContent, Message as RustyMessage, MessageContent,
	Model, StopReason, SystemMessage, ToolResultMessage, Usage, UserMessage,
};
use rusty_ai::utils::text::content_text;
use rusty_ai::utils::transcript::get_current_system_message;
use serde_json::{Map, Value, json};
use tokio_util::sync::CancellationToken;

use crate::config::APP_NAME;
use crate::core::auth_guidance::{format_no_api_key_found_message, format_no_model_selected_message};
use crate::core::bash_executor::{BashOperations, BashResult, execute_bash_with_operations};
use crate::core::cache_warmer::{CacheWarmer, CacheWarmingStatus};
use crate::core::compaction::{
	self, AgentMessage, BranchSummaryResult, CompactionResult, CompactionSettings, GenerateBranchSummaryOptions,
	SummarizationClients, SummaryOptions, calculate_context_tokens, collect_entries_for_branch_summary,
	compact as compact_messages, estimate_context_tokens, estimate_projected_context_tokens, estimate_tokens,
	generate_branch_summary, prepare_compaction, should_compact,
};
use crate::core::defaults::{DEFAULT_THINKING_LEVEL, THINKING_LEVEL_OPTIONS};
use crate::core::export_html::{ExportTool, SessionData, generate_html as generate_export_html};
use crate::core::model_runtime::{ModelRuntime, ResolveModelOptions};
use crate::core::prompt_templates::{PromptTemplate, expand_prompt_template};
use crate::core::radius::RadiusBillingState;
use crate::core::resource_loader::{DefaultResourceLoader, DefaultResourceLoaderOptions};
use crate::core::session_export::export_session_to_jsonl;
use crate::core::session_manager::{SessionEntry, SessionManager, get_latest_compaction_entry};
use crate::core::settings_manager::{DEFAULT_TOOL_NAMES, SettingsManager};
use crate::core::settings_schema::CacheWarmingMode;
use crate::core::skills::Skill;
use crate::core::source_info::{
	BUILTIN_PATH_PREFIX, SourceInfo, SyntheticSourceInfoOptions, create_synthetic_source_info,
};
use crate::core::system_prompt::{
	BuildSystemPromptOptions, ContextFile as PromptContextFile, SystemPromptModel, build_system_prompt,
	build_system_prompt_state, diff_system_prompt_sections,
};
use crate::core::tools::tool_definition_wrapper::{ToolDefinition, create_tool_definition_from_agent_tool};
use crate::core::tools::{
	AgentTool as CodingAgentTool, BashTool, EditTool, FindTool, GrepTool, LsTool, ToolContext,
	ToolResult as CodingToolResult, ToolUpdateCallback, WriteTool,
};
use crate::core::usage_totals::{UsageTotals, add_usage_to_totals, create_usage_totals};
use crate::core::virtual_models::{ModelRouteReason, find_latest_response, is_virtual_model};
use crate::modes::interactive::theme::theme::get_theme_by_name;
use crate::utils::frontmatter::strip_frontmatter;
use crate::utils::shell::get_shell_config;
use crate::utils::time::parse_iso_ms;
use rusty_ai::utils::overflow::{is_context_overflow, is_recoverable_length};
use rusty_ai::utils::retry::{is_retryable_assistant_error, retry_delay_ms};

/// Coding-agent agent message union (LLM messages plus custom roles).
pub type SessionMessage = AgentMessage;

// ============================================================================
// Public types
// ============================================================================

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ParsedSkillBlock {
	pub name: String,
	pub location: String,
	pub content: String,
	pub user_message: Option<String>,
}

static SKILL_BLOCK_RE: std::sync::LazyLock<Regex> = std::sync::LazyLock::new(|| {
	Regex::new(r#"(?s)^<skill name="([^"]+)" location="([^"]+)">\n([\s\S]*?)\n</skill>(?:\n\n([\s\S]+))?$"#).unwrap()
});

pub fn parse_skill_block(text: &str) -> Option<ParsedSkillBlock> {
	let captures = SKILL_BLOCK_RE.captures(text)?;
	let user_message = captures
		.get(4)
		.map(|capture| capture.as_str().trim().to_string())
		.filter(|text| !text.is_empty());
	Some(ParsedSkillBlock {
		name: captures.get(1)?.as_str().to_string(),
		location: captures.get(2)?.as_str().to_string(),
		content: captures.get(3)?.as_str().to_string(),
		user_message,
	})
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CompactionReason {
	Manual,
	Threshold,
	Overflow,
}

impl CompactionReason {
	pub fn as_str(self) -> &'static str {
		match self {
			Self::Manual => "manual",
			Self::Threshold => "threshold",
			Self::Overflow => "overflow",
		}
	}
}

#[allow(clippy::large_enum_variant)] // Mirrors the reference event union; boxing variants changes the public API.
#[derive(Clone, Debug)]
pub enum AgentSessionEvent {
	AgentStart,
	AgentEnd {
		messages: Vec<AgentMessage>,
		will_retry: bool,
	},
	TurnStart,
	TurnEnd {
		message: AgentMessage,
		tool_results: Vec<ToolResultMessage>,
	},
	MessageStart {
		message: AgentMessage,
	},
	MessageUpdate {
		message: AgentMessage,
		assistant_message_event: AssistantMessageEvent,
	},
	MessageEnd {
		message: AgentMessage,
	},
	ToolExecutionStart {
		tool_call_id: String,
		tool_name: String,
		args: Value,
		parent_tool_call_id: Option<String>,
	},
	ToolExecutionUpdate {
		tool_call_id: String,
		tool_name: String,
		args: Value,
		partial_result: CodingToolResult,
		parent_tool_call_id: Option<String>,
	},
	ToolExecutionEnd {
		tool_call_id: String,
		tool_name: String,
		result: CodingToolResult,
		is_error: bool,
		duration_ms: Option<i64>,
		parent_tool_call_id: Option<String>,
	},
	AgentSettled {
		aborted: bool,
	},
	QueueUpdate {
		steering: Vec<String>,
		follow_up: Vec<String>,
	},
	CompactionStart {
		reason: CompactionReason,
	},
	EntryAppended {
		entry: SessionEntry,
	},
	SessionInfoChanged {
		name: Option<String>,
	},
	ThinkingLevelChanged {
		level: ModelThinkingLevel,
	},
	CompactionEnd {
		reason: CompactionReason,
		result: Option<CompactionResult>,
		aborted: bool,
		will_retry: bool,
		error_message: Option<String>,
	},
	AutoRetryStart {
		attempt: i32,
		max_attempts: i32,
		delay_ms: i64,
		error_message: String,
	},
	AutoRetryEnd {
		success: bool,
		attempt: i32,
		final_error: Option<String>,
	},
	SummarizationRetryScheduled {
		attempt: i32,
		max_attempts: i32,
		delay_ms: i64,
		error_message: String,
	},
	SummarizationRetryAttemptStart {
		source: String,
		reason: Option<CompactionReason>,
	},
	SummarizationRetryFinished,
	BashExecutionUpdate {
		id: Option<String>,
		delta: String,
	},
}

pub type AgentSessionEventListener = Box<dyn FnMut(AgentSessionEvent) + Send + 'static>;

#[derive(Clone, Debug)]
pub struct ScopedModel {
	pub model: Model,
	pub thinking_level: Option<ModelThinkingLevel>,
}

#[derive(Clone, Debug)]
pub struct RoutedModel {
	pub model: Model,
	pub thinking_level: Option<ModelThinkingLevel>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum StreamingBehavior {
	Steer,
	FollowUp,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum QueuedInputDisposition {
	Handled,
	Queued,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PromptDisposition {
	Handled,
	Queued,
	Started,
}

#[derive(Default)]
pub struct PromptOptions {
	pub expand_prompt_templates: Option<bool>,
	pub images: Vec<ImageContent>,
	pub streaming_behavior: Option<StreamingBehavior>,
	pub source: Option<String>,
	pub preflight_result: Option<Box<dyn FnMut(PromptDisposition) + Send>>,
}

#[derive(Clone, Copy, Debug, Default)]
pub struct ModelMutationOptions {
	pub persist: bool,
}

#[derive(Clone, Debug, PartialEq)]
pub struct ModelCycleResult {
	pub model: Model,
	pub thinking_level: ModelThinkingLevel,
	pub is_scoped: bool,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct TokenTotals {
	pub input: f64,
	pub output: f64,
	pub cache_read: f64,
	pub cache_write: f64,
	pub total: f64,
}

#[derive(Clone, Debug, PartialEq)]
pub struct ContextUsage {
	pub tokens: Option<f64>,
	pub context_window: f64,
	pub percent: Option<f64>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct SessionStats {
	pub session_file: Option<String>,
	pub session_id: String,
	pub user_messages: usize,
	pub assistant_messages: usize,
	pub tool_calls: usize,
	pub tool_results: usize,
	pub total_messages: usize,
	pub tokens: TokenTotals,
	pub cost: f64,
	pub context_usage: Option<ContextUsage>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct TreeNavigationTarget {
	pub new_leaf_id: Option<String>,
	pub editor_text: Option<String>,
}

pub fn resolve_tree_navigation_target(entry: &SessionEntry) -> TreeNavigationTarget {
	let entry_type = entry.get("type").and_then(Value::as_str).unwrap_or("");
	if entry_type == "message"
		&& let Some(message) = entry.get("message").and_then(Value::as_object)
		&& message.get("role").and_then(Value::as_str) == Some("user")
	{
		let content = message
			.get("content")
			.map(|value| content_text_value(value, ""))
			.unwrap_or_default();
		return TreeNavigationTarget {
			new_leaf_id: entry.get("parentId").and_then(Value::as_str).map(str::to_string),
			editor_text: Some(content),
		};
	}
	if entry_type == "custom_message" {
		let content = entry
			.get("content")
			.map(|value| content_text_value(value, ""))
			.unwrap_or_default();
		return TreeNavigationTarget {
			new_leaf_id: entry.get("parentId").and_then(Value::as_str).map(str::to_string),
			editor_text: Some(content),
		};
	}
	TreeNavigationTarget {
		new_leaf_id: entry.get("id").and_then(Value::as_str).map(str::to_string),
		editor_text: None,
	}
}

#[derive(Clone, Debug, Default)]
pub struct NavigateTreeOptions {
	pub summarize: bool,
	pub custom_instructions: Option<String>,
	pub replace_instructions: bool,
	pub label: Option<String>,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct NavigateTreeResult {
	pub editor_text: Option<String>,
	pub cancelled: bool,
	pub aborted: Option<bool>,
	pub summary_entry: Option<SessionEntry>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct ForkableUserMessage {
	pub entry_id: String,
	pub text: String,
}

#[derive(Clone, Debug)]
pub struct ToolInfo {
	pub name: String,
	pub description: String,
	pub parameters: Value,
	pub output_schema: Option<Value>,
	pub prompt_guidelines: Vec<String>,
	pub source_info: SourceInfo,
}

#[derive(Clone, Debug, Default)]
pub struct ExportHtmlOptions {
	pub theme_name: Option<String>,
}

#[derive(Clone, Debug, Default)]
pub struct BugReportSummaryOptions {
	pub hint: Option<String>,
	pub signal: Option<CancellationToken>,
}

#[derive(Clone, Debug, Default)]
pub struct ClearedQueue {
	pub steering: Vec<String>,
	pub follow_up: Vec<String>,
}

#[derive(Default)]
pub struct ReloadOptions {
	pub before_session_start: Option<Box<dyn FnMut() + Send>>,
}

#[derive(Default)]
pub struct ExecuteBashOptions {
	pub exclude_from_context: bool,
	pub id: Option<String>,
	pub operations: Option<Arc<dyn BashOperations>>,
}

#[derive(Clone, Debug)]
pub enum UserMessageContent {
	Text(String),
	Parts(Vec<ContentBlock>),
}

impl From<&str> for UserMessageContent {
	fn from(value: &str) -> Self {
		Self::Text(value.to_string())
	}
}
impl From<String> for UserMessageContent {
	fn from(value: String) -> Self {
		Self::Text(value)
	}
}
impl From<Vec<ContentBlock>> for UserMessageContent {
	fn from(value: Vec<ContentBlock>) -> Self {
		Self::Parts(value)
	}
}

#[derive(Clone, Debug, Default)]
pub struct SendUserMessageOptions {
	pub deliver_as: Option<StreamingBehavior>,
	pub expand_prompt_templates: Option<bool>,
}

#[derive(Clone, Debug, Default)]
pub struct SteerOptions {
	pub source: Option<String>,
}

/// Minimal inert session context passed to replacement-session callbacks in the no-extension port.
#[derive(Clone)]
pub struct ReplacedSessionContext {
	pub session: AgentSession,
}

impl ReplacedSessionContext {
	pub async fn send_user_message(
		&self,
		content: UserMessageContent,
		options: Option<SendUserMessageOptions>,
	) -> Result<(), String> {
		self.session.send_user_message(content, options).await
	}

	pub fn session_manager(&self) -> Arc<Mutex<SessionManager>> {
		Arc::clone(&self.session.session_manager)
	}

	pub fn cwd(&self) -> String {
		self.session.cwd()
	}

	pub fn is_idle(&self) -> bool {
		self.session.is_idle()
	}

	pub fn get_context_usage(&self) -> Option<ContextUsage> {
		self.session.get_context_usage()
	}

	pub fn get_system_prompt(&self) -> String {
		self.session.system_prompt()
	}

	pub async fn wait_for_idle(&self) {
		self.session.wait_for_idle().await;
	}

	pub async fn abort(&self) -> Result<(), String> {
		self.session.abort().await
	}
}

pub struct AgentSessionConfig {
	pub agent: Agent,
	pub session_manager: Arc<Mutex<SessionManager>>,
	pub settings_manager: Arc<Mutex<SettingsManager>>,
	pub cwd: String,
	pub scoped_models: Vec<ScopedModel>,
	pub resource_loader: Arc<Mutex<DefaultResourceLoader>>,
	pub custom_tools: Vec<ToolDefinition>,
	pub model_runtime: Arc<ModelRuntime>,
	pub cache_warmer: Option<CacheWarmer>,
	pub initial_active_tool_names: Option<Vec<String>>,
	pub uses_default_tools: bool,
	pub default_tool_modifiers: Vec<String>,
	pub allowed_tool_names: Option<Vec<String>>,
	pub excluded_tool_names: Option<Vec<String>>,
	pub base_tools_override: Option<HashMap<String, Arc<dyn CodingAgentTool>>>,
	pub extension_runner: Option<Arc<crate::core::extensions::ExtensionRunner>>,
	pub extension_runner_slot: Option<Arc<Mutex<Option<Arc<crate::core::extensions::ExtensionRunner>>>>>,
}

// ============================================================================
// Helpers
// ============================================================================

fn now_ms() -> i64 {
	SystemTime::now()
		.duration_since(UNIX_EPOCH)
		.map(|duration| duration.as_millis() as i64)
		.unwrap_or(0)
}

fn content_text_value(value: &Value, separator: &str) -> String {
	match value {
		Value::String(text) => text.clone(),
		Value::Array(blocks) => blocks
			.iter()
			.filter_map(|block| block.as_object())
			.filter(|object| object.get("type").and_then(Value::as_str) == Some("text"))
			.filter_map(|object| object.get("text").and_then(Value::as_str))
			.collect::<Vec<_>>()
			.join(separator),
		_ => String::new(),
	}
}

fn rusty_message_text(message: &RustyMessage) -> String {
	match message {
		RustyMessage::System(system) => content_text(&system.content, ""),
		RustyMessage::User(user) => content_text(&user.content, ""),
		RustyMessage::Assistant(assistant) => content_text(&MessageContent::Blocks(assistant.content.clone()), ""),
		RustyMessage::ToolResult(result) => content_text(&MessageContent::Blocks(result.content.clone()), ""),
	}
}

pub(crate) fn parse_boundary_dispatch(dispatch: &crate::core::extensions::EventDispatch) -> (Vec<Value>, bool) {
	let mut entries = Vec::new();
	let mut should_continue = false;
	for item in &dispatch.results {
		let Some(result) = item.get("result") else { continue };
		if let Some(value) = result.get("entries").and_then(Value::as_array) {
			entries = value.clone();
		}
		if let Some(value) = result.get("continue").and_then(Value::as_bool) {
			should_continue = value;
		}
	}
	(entries, should_continue)
}

pub(crate) fn append_boundary_entries_to_manager(
	manager: &Arc<Mutex<SessionManager>>,
	entries: &[Value],
) -> Vec<SessionEntry> {
	let mut appended = Vec::new();
	for draft in entries {
		let entry_type = draft.get("type").and_then(Value::as_str).unwrap_or("");
		let entry_id = {
			let mut manager = manager.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
			match entry_type {
				"custom" => {
					let custom_type = draft.get("customType").and_then(Value::as_str).unwrap_or("custom");
					let data = draft.get("data").cloned().filter(|value| !value.is_null());
					manager.append_custom_entry(custom_type, data)
				}
				"custom_message" => {
					let custom_type = draft.get("customType").and_then(Value::as_str).unwrap_or("custom");
					let content = draft.get("content").cloned().unwrap_or_else(|| json!([]));
					let display = draft.get("display").and_then(Value::as_bool).unwrap_or(true);
					let details = draft.get("details").cloned().filter(|value| !value.is_null());
					manager.append_custom_message_entry(custom_type, content, display, details)
				}
				"context_edit" => {
					let target_id = draft.get("targetId").and_then(Value::as_str).unwrap_or("");
					let replacement = draft.get("replacement").cloned().unwrap_or(Value::Null);
					manager.append_context_edit(target_id, replacement)
				}
				"compaction" => {
					let summary = draft.get("summary").and_then(Value::as_str).unwrap_or("");
					let first_kept = draft.get("firstKeptEntryId").and_then(Value::as_str);
					let tokens_before = draft.get("tokensBefore").and_then(Value::as_f64).unwrap_or(0.0);
					let details = draft.get("details").cloned().filter(|value| !value.is_null());
					let usage = draft.get("usage").cloned();
					manager.append_compaction(summary, first_kept, tokens_before, details, Some(true), usage)
				}
				_ => Err(format!("Unsupported boundary entry type: {entry_type}")),
			}
		};
		if let Ok(id) = entry_id {
			let entry = manager
				.lock()
				.unwrap_or_else(|poisoned| poisoned.into_inner())
				.get_entry(&id)
				.cloned();
			if let Some(entry) = entry {
				appended.push(entry);
			}
		}
	}
	appended
}

fn custom_content_text(content: &Value) -> String {
	match content {
		Value::String(text) => text.clone(),
		Value::Array(blocks) => blocks
			.iter()
			.filter_map(|block| block.get("text").and_then(Value::as_str).or_else(|| block.as_str()))
			.collect::<Vec<_>>()
			.join("\n"),
		other => other.as_str().unwrap_or("").to_string(),
	}
}

pub(crate) fn coding_message_from_rusty(message: &RustyMessage) -> AgentMessage {
	match message {
		RustyMessage::System(value) => AgentMessage::System(value.clone()),
		RustyMessage::User(value) => AgentMessage::User(value.clone()),
		RustyMessage::Assistant(value) => AgentMessage::Assistant(value.clone()),
		RustyMessage::ToolResult(value) => AgentMessage::ToolResult(value.clone()),
	}
}

pub(crate) fn coding_messages_to_llm(messages: &[AgentMessage]) -> Vec<RustyMessage> {
	let mut result = Vec::new();
	for message in messages {
		result.extend(compaction::convert_to_llm(std::slice::from_ref(message)));
	}
	result
}

fn tool_result_from_agent(result: RustyAgentToolResult) -> CodingToolResult {
	CodingToolResult {
		content: result.content,
		details: result.details.unwrap_or(Value::Null),
		structured_content: result.structured_content,
		usage: result.usage,
		is_error: result.is_error.unwrap_or(false),
		terminate: result.terminate.unwrap_or(false),
	}
}

fn agent_result_from_tool(result: CodingToolResult) -> RustyAgentToolResult {
	RustyAgentToolResult {
		content: result.content,
		details: match result.details {
			Value::Null => None,
			details => Some(details),
		},
		structured_content: result.structured_content,
		usage: result.usage,
		is_error: Some(result.is_error),
		terminate: result.terminate.then_some(true),
	}
}

fn thinking_level_name(level: ModelThinkingLevel) -> &'static str {
	match level {
		ModelThinkingLevel::Off => "off",
		ModelThinkingLevel::Minimal => "minimal",
		ModelThinkingLevel::Low => "low",
		ModelThinkingLevel::Medium => "medium",
		ModelThinkingLevel::High => "high",
		ModelThinkingLevel::Xhigh => "xhigh",
		ModelThinkingLevel::Max => "max",
	}
}

fn tool_pattern_matches(pattern: &str, name: &str) -> bool {
	if pattern == "*" {
		return true;
	}
	let parts: Vec<&str> = pattern.split('*').collect();
	if parts.len() == 1 {
		return pattern == name;
	}
	let mut remaining = name;
	for (index, part) in parts.iter().enumerate() {
		if part.is_empty() {
			continue;
		}
		if index == 0 {
			if !remaining.starts_with(part) {
				return false;
			}
			remaining = &remaining[part.len()..];
		} else if index == parts.len() - 1 {
			if !remaining.ends_with(part) {
				return false;
			}
		} else if let Some(position) = remaining.find(part) {
			remaining = &remaining[position + part.len()..];
		} else {
			return false;
		}
	}
	true
}

fn name_matches_patterns(patterns: &[String], name: &str) -> bool {
	patterns.iter().any(|pattern| tool_pattern_matches(pattern, name))
}

fn is_tool_allowed(allowed: &Option<Vec<String>>, excluded: &Option<Vec<String>>, name: &str) -> bool {
	if let Some(excluded) = excluded
		&& name_matches_patterns(excluded, name)
	{
		return false;
	}
	match allowed {
		Some(allowed) => name_matches_patterns(allowed, name),
		None => true,
	}
}

fn runtime_stream_fn(runtime: Arc<ModelRuntime>) -> Arc<compaction::StreamFn> {
	Arc::new(
		move |model: &Model,
		      context: rusty_ai::types::TranscriptContext,
		      options: rusty_ai::types::SimpleStreamOptions| {
			let context = rusty_ai::types::Context {
				messages: context.messages,
				system_prompt: None,
				tools: None,
			};
			runtime.stream_simple(model, context, Some(options))
		},
	)
}

fn compaction_settings_from(settings: crate::core::settings_manager::CompactionSettings) -> CompactionSettings {
	CompactionSettings {
		enabled: settings.enabled,
		reserve_tokens: settings.reserve_tokens as f64,
		keep_recent_tokens: settings.keep_recent_tokens as f64,
	}
}

fn emit_listeners(listeners: &Arc<Mutex<Vec<(u64, AgentSessionEventListener)>>>, event: AgentSessionEvent) {
	let mut guard = listeners.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
	for (_, listener) in guard.iter_mut() {
		listener(event.clone());
	}
}

struct ConfiguredLocalBashOperations {
	shell_path: Option<String>,
}

impl BashOperations for ConfiguredLocalBashOperations {
	fn exec(
		&self,
		command: &str,
		cwd: &str,
		on_data: &mut dyn FnMut(&[u8]),
		cancel: &CancellationToken,
	) -> Result<i32, String> {
		let shell = get_shell_config(self.shell_path.as_deref())?;
		let mut child = Command::new(&shell.shell)
			.args(&shell.args)
			.arg(command)
			.current_dir(cwd)
			.stdin(Stdio::null())
			.stdout(Stdio::piped())
			.stderr(Stdio::piped())
			.spawn()
			.map_err(|error| error.to_string())?;
		let mut stdout = child.stdout.take().ok_or("missing stdout")?;
		let mut stderr = child.stderr.take().ok_or("missing stderr")?;
		let stdout_thread = std::thread::spawn(move || {
			let mut buffer = [0u8; 4096];
			let mut chunks = Vec::new();
			while let Ok(read) = stdout.read(&mut buffer) {
				if read == 0 {
					break;
				}
				chunks.push(buffer[..read].to_vec());
			}
			chunks
		});
		let stderr_thread = std::thread::spawn(move || {
			let mut buffer = [0u8; 4096];
			let mut chunks = Vec::new();
			while let Ok(read) = stderr.read(&mut buffer) {
				if read == 0 {
					break;
				}
				chunks.push(buffer[..read].to_vec());
			}
			chunks
		});
		let status = loop {
			if cancel.is_cancelled() {
				let _ = child.kill();
				let _ = child.wait();
				for chunk in stdout_thread.join().unwrap_or_default() {
					on_data(&chunk);
				}
				for chunk in stderr_thread.join().unwrap_or_default() {
					on_data(&chunk);
				}
				return Err("aborted".into());
			}
			match child.try_wait() {
				Ok(Some(status)) => break status,
				Ok(None) => std::thread::sleep(std::time::Duration::from_millis(10)),
				Err(error) => return Err(error.to_string()),
			}
		};
		for chunk in stdout_thread.join().unwrap_or_default() {
			on_data(&chunk);
		}
		for chunk in stderr_thread.join().unwrap_or_default() {
			on_data(&chunk);
		}
		Ok(status.code().unwrap_or(1))
	}
}

// Adapter from coding-agent tool definitions to the agent loop's AgentTool trait.
struct SessionAgentTool {
	definition: ToolDefinition,
	cwd: String,
	agent: Agent,
	extension_runner: Option<Arc<crate::core::extensions::ExtensionRunner>>,
}

#[async_trait::async_trait]
impl RustyAgentTool for SessionAgentTool {
	fn name(&self) -> &str {
		&self.definition.name
	}
	fn label(&self) -> &str {
		&self.definition.label
	}
	fn description(&self) -> &str {
		&self.definition.description
	}
	fn parameters(&self) -> &Value {
		&self.definition.parameters
	}
	fn output_schema(&self) -> Option<&Value> {
		self.definition.output_schema.as_ref()
	}
	fn constrained_sampling(&self) -> Option<rusty_ai::types::ConstrainedSamplingConfig> {
		self.definition.constrained_sampling.clone()
	}
	fn prepare_arguments(&self, args: &serde_json::Map<String, Value>) -> serde_json::Map<String, Value> {
		match &self.definition.prepare_arguments {
			Some(prepare) => prepare(Value::Object(args.clone()))
				.as_object()
				.cloned()
				.unwrap_or_else(|| args.clone()),
			None => args.clone(),
		}
	}
	async fn execute(
		&self,
		tool_call_id: &str,
		params: Value,
		signal: Option<CancellationToken>,
		on_update: AgentToolUpdateCallback,
	) -> RustyAgentToolResult {
		let mut params = params;
		if let Some(runner) = self.extension_runner.clone()
			&& runner.has_handlers("tool_call")
		{
			let event = json!({
				"type": "tool_call",
				"toolCallId": tool_call_id,
				"toolName": self.definition.name,
				"input": params.clone(),
			});
			match runner.emit_event(&event).await {
				Ok(dispatch) => {
					if let Some(input) = dispatch.event.get("input") {
						params = input.clone();
					}
					for result in dispatch.results {
						let result = result.get("result").cloned().unwrap_or(Value::Null);
						if result.get("block").and_then(Value::as_bool) == Some(true) {
							let reason = result
								.get("reason")
								.and_then(Value::as_str)
								.unwrap_or("Tool call blocked by extension")
								.to_string();
							let terminate = result.get("terminate").and_then(Value::as_bool).unwrap_or(false);
							return RustyAgentToolResult {
								content: vec![ContentBlock::text(reason)],
								details: None,
								structured_content: None,
								usage: None,
								is_error: Some(true),
								terminate: terminate.then_some(true),
							};
						}
					}
				}
				Err(error) => runner.report_error(0, "tool_call", &error, None),
			}
		}
		let update_callback: Option<ToolUpdateCallback> = Some(Box::new(move |update: CodingToolResult| {
			let on_update = on_update.clone();
			let converted = agent_result_from_tool(update);
			let future = on_update(converted);
			let _detached = tokio::spawn(future);
		}));
		let execute = self.definition.execute.clone();
		let context = ToolContext {
			cwd: self.cwd.clone(),
			signal,
			model: Some(self.agent.state().model),
		};
		let input_for_result = params.clone();
		let mut result = match execute(tool_call_id, params, context, update_callback, None).await {
			Ok(result) => result,
			Err(error) => CodingToolResult::error(error.to_string()),
		};
		if let Some(runner) = self.extension_runner.clone()
			&& runner.has_handlers("tool_result")
		{
			let mut event = json!({
				"type": "tool_result",
				"toolCallId": tool_call_id,
				"toolName": self.definition.name,
				"input": input_for_result,
				"content": result.content,
				"details": result.details,
				"structuredContent": result.structured_content,
				"isError": result.is_error,
				"usage": result.usage,
			});
			match runner.emit_event(&event).await {
				Ok(dispatch) => {
					event = dispatch.event;
					// Apply handler return values in order; the dispatch event is the shared mutation target.
					for result_entry in dispatch.results {
						let Some(update) = result_entry.get("result").and_then(Value::as_object) else {
							continue;
						};
						for key in ["content", "details", "structuredContent", "isError", "usage"] {
							if let Some(value) = update.get(key) {
								if key == "content" && !update.contains_key("structuredContent") {
									event.as_object_mut().map(|object| object.remove("structuredContent"));
								}
								if let Some(object) = event.as_object_mut() {
									object.insert(key.to_string(), value.clone());
								}
							}
						}
					}
				}
				Err(error) => runner.report_error(0, "tool_result", &error, None),
			}
			if let Some(content) = event.get("content")
				&& let Ok(blocks) = serde_json::from_value::<Vec<ContentBlock>>(content.clone())
			{
				result.content = blocks;
			}
			if let Some(details) = event.get("details") {
				result.details = details.clone();
			}
			result.structured_content = event.get("structuredContent").cloned().filter(|value| !value.is_null());
			result.is_error = event.get("isError").and_then(Value::as_bool).unwrap_or(result.is_error);
			if let Some(usage) = event.get("usage") {
				result.usage = serde_json::from_value(usage.clone()).ok();
			}
		}
		agent_result_from_tool(result)
	}
}

struct ToolEntry {
	definition: ToolDefinition,
	source_info: SourceInfo,
}

struct Inner {
	messages: Vec<AgentMessage>,
	scoped_models: Vec<ScopedModel>,
	cwd: String,
	tool_registry: HashMap<String, ToolEntry>,
	active_tool_names: Vec<String>,
	base_system_prompt_options: BuildSystemPromptOptions,
	run_system_prompt_options: Option<BuildSystemPromptOptions>,
	allowed_tool_names: Option<Vec<String>>,
	excluded_tool_names: Option<Vec<String>>,
	uses_default_tools: bool,
	default_tool_modifiers: Vec<String>,
	pending_tool_names: HashSet<String>,
	restored_tool_names: HashSet<String>,
	cache_warmer: Option<CacheWarmer>,
	is_streaming: bool,
	abort_requested: bool,
	retry_attempt: i32,
	compaction_cancel: Option<CancellationToken>,
	auto_compaction_cancel: Option<CancellationToken>,
	branch_summary_cancel: Option<CancellationToken>,
	overflow_recovery_attempted: bool,
	retry_cancel: Option<CancellationToken>,
	bash_cancels: Vec<CancellationToken>,
	pending_bash_messages: Vec<Value>,
	pending_custom_messages: Vec<Value>,
	pending_next_turn_messages: Vec<Value>,
	pending_custom_start: Option<Value>,
	pending_trigger_turns: usize,
	extension_runner: Option<Arc<crate::core::extensions::ExtensionRunner>>,
	steering_messages: Vec<String>,
	follow_up_messages: Vec<String>,
	last_assistant_message: Option<AssistantMessage>,
	turn_index: i64,
}

fn builtin_source_info(name: &str) -> SourceInfo {
	create_synthetic_source_info(
		&format!("{BUILTIN_PATH_PREFIX}{name}"),
		SyntheticSourceInfoOptions {
			source: "builtin".to_string(),
			scope: None,
			origin: None,
			base_dir: None,
			changelog_path: None,
		},
	)
}

fn create_builtin_tools(cwd: &str, auto_resize_images: bool) -> HashMap<String, ToolEntry> {
	let mut entries = HashMap::new();
	let read_options = crate::core::tools::ReadToolOptions {
		auto_resize_images: Some(auto_resize_images),
		resize_options: None,
	};
	let tools: Vec<Arc<dyn CodingAgentTool>> = vec![
		crate::core::tools::create_read_tool(cwd, Some(&read_options)),
		Arc::new(BashTool::new(cwd)),
		Arc::new(EditTool::new(cwd)),
		Arc::new(WriteTool::new(cwd)),
		Arc::new(GrepTool::new(cwd)),
		Arc::new(FindTool::new(cwd)),
		Arc::new(LsTool::new(cwd)),
	];
	for tool in tools {
		let mut definition = create_tool_definition_from_agent_tool(tool);
		let (snippet, guidelines): (&str, &[&str]) = match definition.name.as_str() {
			"read" => (
				crate::core::tools::read::READ_TOOL_SNIPPET,
				crate::core::tools::read::READ_TOOL_GUIDELINES,
			),
			"bash" => (
				crate::core::tools::bash::BASH_TOOL_SNIPPET,
				crate::core::tools::bash::BASH_TOOL_GUIDELINES,
			),
			"edit" => (
				crate::core::tools::edit::EDIT_TOOL_SNIPPET,
				crate::core::tools::edit::EDIT_TOOL_GUIDELINES,
			),
			"write" => (
				crate::core::tools::write::WRITE_TOOL_SNIPPET,
				crate::core::tools::write::WRITE_TOOL_GUIDELINES,
			),
			"grep" => (crate::core::tools::grep::GREP_TOOL_SNIPPET, &[]),
			"find" => (crate::core::tools::find::FIND_TOOL_SNIPPET, &[]),
			"ls" => (crate::core::tools::ls::LS_TOOL_SNIPPET, &[]),
			_ => ("", &[]),
		};
		if !snippet.is_empty() {
			definition.prompt_snippet = Some(snippet.to_string());
		}
		definition.prompt_guidelines = guidelines.iter().map(|line| (*line).to_string()).collect();
		definition.constrained_sampling = crate::core::tools::default_constrained_sampling(&definition.name);
		let name = definition.name.clone();
		entries.insert(
			name.clone(),
			ToolEntry {
				definition,
				source_info: builtin_source_info(&name),
			},
		);
	}
	entries
}

type RuntimeActionHandler = Arc<dyn Fn(&str, Value) -> BoxFuture<Result<Value, String>> + Send + Sync>;

/// Full agent session shared by all run modes.
#[derive(Clone)]
pub struct AgentSession {
	pub agent: Agent,
	pub session_manager: Arc<Mutex<SessionManager>>,
	pub settings_manager: Arc<Mutex<SettingsManager>>,
	pub resource_loader: Arc<Mutex<DefaultResourceLoader>>,
	pub model_runtime: Arc<ModelRuntime>,
	pub billing_state: Arc<Mutex<RadiusBillingState>>,
	extension_runner_slot: Arc<Mutex<Option<Arc<crate::core::extensions::ExtensionRunner>>>>,
	extension_context_mode: Arc<Mutex<(crate::core::extensions::ExtensionUiMode, bool)>>,
	extension_runtime_actions: Arc<Mutex<Option<RuntimeActionHandler>>>,
	inner: Arc<Mutex<Inner>>,
	listeners: Arc<Mutex<Vec<(u64, AgentSessionEventListener)>>>,
	next_listener_id: Arc<AtomicU64>,
	agent_listener_id: u64,
}

impl AgentSession {
	pub fn new(config: AgentSessionConfig) -> Self {
		let session_manager = config.session_manager;
		let settings_manager = config.settings_manager;
		let resource_loader = config.resource_loader;
		let model_runtime = config.model_runtime;
		let agent = config.agent;
		let cwd = config.cwd.clone();
		let extension_runner = config.extension_runner;
		let extension_runner_slot = config
			.extension_runner_slot
			.unwrap_or_else(|| Arc::new(Mutex::new(extension_runner.clone())));

		let auto_resize_images = settings_manager
			.lock()
			.unwrap_or_else(|poisoned| poisoned.into_inner())
			.get_image_auto_resize();
		let mut registry = create_builtin_tools(&cwd, auto_resize_images);
		if let Some(overrides) = config.base_tools_override {
			for (name, tool) in overrides {
				let definition = create_tool_definition_from_agent_tool(tool);
				registry.insert(
					name.clone(),
					ToolEntry {
						definition,
						source_info: builtin_source_info(&name),
					},
				);
			}
		}
		let custom_source = create_synthetic_source_info(
			"custom",
			SyntheticSourceInfoOptions {
				source: "custom".to_string(),
				scope: None,
				origin: None,
				base_dir: None,
				changelog_path: None,
			},
		);
		for definition in config.custom_tools {
			registry.insert(
				definition.name.clone(),
				ToolEntry {
					definition,
					source_info: custom_source.clone(),
				},
			);
		}
		if let Some(runner) = &extension_runner {
			let infos = runner.tools();
			let definitions = runner.build_tool_definitions();
			for (info, definition) in infos.into_iter().zip(definitions) {
				registry.insert(
					definition.name.clone(),
					ToolEntry {
						definition,
						source_info: info.source_info.clone(),
					},
				);
			}
		}

		let session_id = session_manager
			.lock()
			.unwrap_or_else(|poisoned| poisoned.into_inner())
			.get_session_id()
			.to_string();
		agent.set_session_id(Some(session_id));

		// Project the canonical session messages and the live executable tools into every request,
		// matching the reference's agent request projection.
		let prepare_agent = agent.clone();
		let prepare_session_manager = Arc::clone(&session_manager);
		let prepare_runner_slot = Arc::clone(&extension_runner_slot);
		let prepare_request: PrepareRequest = Arc::new(
			move |_request: PrepareRequestContext, _signal: Option<CancellationToken>| {
				let agent = prepare_agent.clone();
				let session_manager = Arc::clone(&prepare_session_manager);
				let runner_slot = Arc::clone(&prepare_runner_slot);
				Box::pin(async move {
					let projection = session_manager
						.lock()
						.unwrap_or_else(|poisoned| poisoned.into_inner())
						.build_session_projection();
					let mut projection_messages = projection.messages;
					let runner = runner_slot
						.lock()
						.unwrap_or_else(|poisoned| poisoned.into_inner())
						.clone();
					if let Some(runner) = runner {
						if runner.has_handlers("context") {
							let system_messages = projection_messages
								.iter()
								.filter(|message| matches!(message, AgentMessage::System(_)))
								.cloned()
								.collect::<Vec<_>>();
							let visible_messages = projection_messages
								.iter()
								.filter(|message| !matches!(message, AgentMessage::System(_)))
								.cloned()
								.collect::<Vec<_>>();
							if let Ok(event_messages) = serde_json::to_value(&visible_messages) {
								let event = json!({"type": "context", "messages": event_messages});
								if let Ok(dispatch) = runner.emit_event(&event).await
									&& let Some(updated) = dispatch.event.get("messages")
									&& let Ok(mut parsed) = serde_json::from_value::<Vec<AgentMessage>>(updated.clone())
								{
									let mut combined = system_messages;
									combined.append(&mut parsed);
									projection_messages = combined;
								}
							}
						}
						if runner.has_handlers("context_with_system")
							&& let Ok(event_messages) = serde_json::to_value(&projection_messages)
						{
							let event = json!({"type": "context_with_system", "messages": event_messages});
							if let Ok(dispatch) = runner.emit_event(&event).await
								&& let Some(updated) = dispatch.event.get("messages")
								&& let Ok(parsed) = serde_json::from_value::<Vec<AgentMessage>>(updated.clone())
							{
								projection_messages = parsed;
							}
						}
					}
					let context = AgentContext {
						messages: coding_messages_to_llm(&projection_messages),
						tools: agent.state().tools,
					};
					Some(AgentRequestUpdate {
						context: Some(context),
						model: None,
						thinking_level: None,
					})
				})
			},
		);
		agent.set_prepare_request(Some(prepare_request));

		let mut inner = Inner {
			messages: Vec::new(),
			scoped_models: config.scoped_models,
			cwd,
			tool_registry: registry,
			active_tool_names: Vec::new(),
			base_system_prompt_options: BuildSystemPromptOptions::default(),
			run_system_prompt_options: None,
			allowed_tool_names: config.allowed_tool_names,
			excluded_tool_names: config.excluded_tool_names,
			uses_default_tools: config.uses_default_tools,
			default_tool_modifiers: config.default_tool_modifiers,
			pending_tool_names: HashSet::new(),
			restored_tool_names: HashSet::new(),
			cache_warmer: config.cache_warmer,
			is_streaming: false,
			abort_requested: false,
			retry_attempt: 0,
			compaction_cancel: None,
			auto_compaction_cancel: None,
			branch_summary_cancel: None,
			overflow_recovery_attempted: false,
			retry_cancel: None,
			bash_cancels: Vec::new(),
			pending_bash_messages: Vec::new(),
			pending_custom_messages: Vec::new(),
			pending_next_turn_messages: Vec::new(),
			pending_custom_start: None,
			pending_trigger_turns: 0,
			extension_runner: extension_runner.clone(),
			steering_messages: Vec::new(),
			follow_up_messages: Vec::new(),
			last_assistant_message: None,
			turn_index: 0,
		};

		// Restore messages. Prefer the session projection when the agent has no transcript yet
		// (or only the synthetic system message).
		let agent_messages: Vec<AgentMessage> = agent.state().messages.iter().map(coding_message_from_rusty).collect();
		let projection = session_manager
			.lock()
			.unwrap_or_else(|poisoned| poisoned.into_inner())
			.build_session_projection();
		let messages = if agent_messages.is_empty()
			|| (agent_messages.len() == 1
				&& matches!(agent_messages.first(), Some(AgentMessage::System(_)))
				&& !projection.messages.is_empty())
		{
			agent.set_messages(coding_messages_to_llm(&projection.messages));
			projection.messages
		} else {
			agent_messages
		};
		inner.messages = messages;

		let mut initial_tools = config
			.initial_active_tool_names
			.unwrap_or_else(|| DEFAULT_TOOL_NAMES.iter().map(|name| name.to_string()).collect());
		if let Some(runner) = &extension_runner {
			for tool in runner.tools() {
				let exposure_default_active =
					matches!(tool.exposure.as_deref(), None | Some("direct") | Some("model-only"));
				let default_active = tool.default_active.unwrap_or(exposure_default_active);
				if !default_active {
					continue;
				}
				let allowed = is_tool_allowed(&inner.allowed_tool_names, &inner.excluded_tool_names, &tool.name);
				if allowed && !initial_tools.contains(&tool.name) {
					initial_tools.push(tool.name.clone());
				}
			}
		}
		let initial_tools: Vec<String> = initial_tools
			.into_iter()
			.filter(|name| {
				inner.tool_registry.contains_key(name)
					&& is_tool_allowed(&inner.allowed_tool_names, &inner.excluded_tool_names, name)
			})
			.collect();
		apply_tool_loadout(&mut inner, &agent, &initial_tools);
		rebuild_base_system_prompt(&mut inner, &resource_loader, &agent);
		if inner.uses_default_tools {
			restore_tools_from_transcript(&mut inner, &agent, &session_manager, &resource_loader);
		}

		let inner = Arc::new(Mutex::new(inner));
		let extension_context_mode = Arc::new(Mutex::new((crate::core::extensions::ExtensionUiMode::Print, false)));
		let extension_runtime_actions: Arc<Mutex<Option<RuntimeActionHandler>>> = Arc::new(Mutex::new(None));
		let listeners: Arc<Mutex<Vec<(u64, AgentSessionEventListener)>>> = Arc::new(Mutex::new(Vec::new()));
		let next_listener_id = Arc::new(AtomicU64::new(1));

		// Optional cache-warmer warmed callback emits entry_appended.
		let cache_warmer = {
			let guard = inner.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
			guard.cache_warmer.clone()
		};
		if let Some(cache_warmer) = cache_warmer {
			let listeners_for_warm = Arc::clone(&listeners);
			cache_warmer.set_on_warmed(Some(Arc::new(move |entry: &SessionEntry| {
				emit_listeners(
					&listeners_for_warm,
					AgentSessionEvent::EntryAppended { entry: entry.clone() },
				);
			})));
			let mut guard = inner.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
			guard.cache_warmer = Some(cache_warmer);
		}

		let handler_inner = Arc::clone(&inner);
		let handler_session_manager = Arc::clone(&session_manager);
		let handler_listeners = Arc::clone(&listeners);
		let handler_extension_runner = extension_runner.clone();
		let agent_listener_id = agent.subscribe(Arc::new(move |event: AgentEvent, _signal: CancellationToken| {
			let inner = Arc::clone(&handler_inner);
			let session_manager = Arc::clone(&handler_session_manager);
			let listeners = Arc::clone(&handler_listeners);
			let extension_runner = handler_extension_runner.clone();
			let future: BoxFuture<()> = Box::pin(async move {
				handle_agent_event(inner, session_manager, listeners, extension_runner, event).await;
			});
			future
		}));

		let session = Self {
			agent,
			session_manager,
			settings_manager,
			resource_loader,
			model_runtime,
			billing_state: Arc::new(Mutex::new(RadiusBillingState::default())),
			extension_runner_slot,
			extension_context_mode,
			extension_runtime_actions,
			inner,
			listeners,
			next_listener_id,
			agent_listener_id,
		};
		session.install_extension_host();
		session
	}

	fn install_extension_host(&self) {
		let Some(runner) = self.extension_runner() else {
			return;
		};
		let host = Arc::new(SessionExtensionHost::new(self));
		runner.set_actions_host(Some(host));
	}

	pub async fn emit_session_shutdown(&self, reason: &str, target_session_file: Option<&str>) {
		let Some(runner) = self.extension_runner() else {
			return;
		};
		if !runner.has_handlers("session_shutdown") {
			return;
		}
		let event = json!({
			"type": "session_shutdown",
			"reason": reason,
			"targetSessionFile": target_session_file,
		});
		if let Err(error) = runner.emit_event(&event).await {
			runner.report_error(0, "session_shutdown", &error, None);
		}
	}

	pub fn set_extension_ui_mode(&self, mode: crate::core::extensions::ExtensionUiMode, has_ui: bool) {
		if let Ok(mut guard) = self.extension_context_mode.lock() {
			*guard = (mode, has_ui);
		}
	}

	pub fn set_extension_runtime_actions(&self, handler: Option<RuntimeActionHandler>) {
		if let Ok(mut guard) = self.extension_runtime_actions.lock() {
			*guard = handler;
		}
	}

	pub fn apply_discovered_resources(
		&self,
		resources: crate::core::extensions::DiscoveredResources,
	) -> Result<(), String> {
		{
			let mut loader = self
				.resource_loader
				.lock()
				.unwrap_or_else(|poisoned| poisoned.into_inner());
			loader.apply_discovered_resource_paths(&resources);
		}
		let mut inner = self.inner.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
		rebuild_base_system_prompt(&mut inner, &self.resource_loader, &self.agent);
		Ok(())
	}

	pub fn session_manager_handle(&self) -> Arc<Mutex<SessionManager>> {
		Arc::clone(&self.session_manager)
	}

	pub fn settings_manager_handle(&self) -> Arc<Mutex<SettingsManager>> {
		Arc::clone(&self.settings_manager)
	}

	// =========================================================================
	// Event subscription and lifecycle
	// =========================================================================

	pub fn subscribe(&self, listener: AgentSessionEventListener) -> u64 {
		let id = self.next_listener_id.fetch_add(1, Ordering::SeqCst);
		self.listeners
			.lock()
			.unwrap_or_else(|poisoned| poisoned.into_inner())
			.push((id, listener));
		id
	}

	pub fn unsubscribe(&self, id: u64) {
		self.listeners
			.lock()
			.unwrap_or_else(|poisoned| poisoned.into_inner())
			.retain(|(listener_id, _)| *listener_id != id);
	}

	fn emit(&self, event: AgentSessionEvent) {
		emit_listeners(&self.listeners, event);
	}

	fn disconnect_from_agent(&mut self) {
		self.agent.unsubscribe(self.agent_listener_id);
	}

	pub fn dispose(&mut self) {
		if let Some(runner) = self.extension_runner() {
			runner.set_actions_host(None);
		}
		self.abort_retry();
		self.abort_compaction();
		self.abort_branch_summary();
		self.abort_bash();
		self.agent.abort();
		self.disconnect_from_agent();
		self.listeners
			.lock()
			.unwrap_or_else(|poisoned| poisoned.into_inner())
			.clear();
		let cache_warmer = self
			.inner
			.lock()
			.unwrap_or_else(|poisoned| poisoned.into_inner())
			.cache_warmer
			.clone();
		if let Some(cache_warmer) = cache_warmer {
			cache_warmer.set_on_warmed(None);
			cache_warmer.cancel();
		}
	}

	/// Refresh the finalized transcript from the canonical session projection.
	pub fn refresh_context(&self) {
		let projection = self
			.session_manager
			.lock()
			.unwrap_or_else(|poisoned| poisoned.into_inner())
			.build_session_projection();
		self.agent.set_messages(coding_messages_to_llm(&projection.messages));
		self.inner
			.lock()
			.unwrap_or_else(|poisoned| poisoned.into_inner())
			.messages = projection.messages;
	}

	// =========================================================================
	// Read-only state
	// =========================================================================

	pub fn state(&self) -> AgentState {
		self.agent.state()
	}

	pub fn cache_warming_status(&self) -> Option<CacheWarmingStatus> {
		self.inner
			.lock()
			.unwrap_or_else(|poisoned| poisoned.into_inner())
			.cache_warmer
			.as_ref()
			.map(CacheWarmer::status)
	}

	pub fn set_cache_warming_mode(&self, mode: CacheWarmingMode) {
		self.settings_manager
			.lock()
			.unwrap_or_else(|poisoned| poisoned.into_inner())
			.set_cache_warming_mode(mode);
		let cache_warmer = {
			let guard = self.inner.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
			guard.cache_warmer.clone()
		};
		if let Some(cache_warmer) = cache_warmer {
			cache_warmer.on_mode_changed();
		}
	}

	pub fn model(&self) -> Option<Model> {
		// The agent always carries a model object; without a configured model it is the reference
		// `DEFAULT_MODEL` placeholder (`unknown`/`unknown`).
		Some(self.agent.state().model)
	}

	pub fn thinking_level(&self) -> ModelThinkingLevel {
		self.agent.state().thinking_level
	}

	pub fn routed_model(&self) -> Option<RoutedModel> {
		let model = self.model()?;
		if !is_virtual_model(&model) {
			return None;
		}
		let messages = self
			.inner
			.lock()
			.unwrap_or_else(|poisoned| poisoned.into_inner())
			.messages
			.clone();
		let latest = find_latest_response(&messages)?;
		let physical = self.model_runtime.get_physical_model(&latest.provider, &latest.model)?;
		Some(RoutedModel {
			model: physical,
			thinking_level: latest.thinking_level,
		})
	}

	pub fn is_streaming(&self) -> bool {
		self.inner
			.lock()
			.unwrap_or_else(|poisoned| poisoned.into_inner())
			.is_streaming
	}

	pub fn is_compacting(&self) -> bool {
		let inner = self.inner.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
		inner.compaction_cancel.is_some()
			|| inner.auto_compaction_cancel.is_some()
			|| inner.branch_summary_cancel.is_some()
	}

	pub fn is_idle(&self) -> bool {
		let pending_trigger = self
			.inner
			.lock()
			.unwrap_or_else(|poisoned| poisoned.into_inner())
			.pending_trigger_turns;
		pending_trigger == 0 && !self.is_streaming() && !self.is_compacting()
	}

	pub fn prompt_model(&self) -> SystemPromptModel {
		let model = self.agent.state().model;
		SystemPromptModel {
			id: model.id,
			name: model.name,
			provider: model.provider,
		}
	}

	fn base_prompt_options(&self) -> BuildSystemPromptOptions {
		let mut options = {
			let inner = self.inner.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
			inner
				.run_system_prompt_options
				.clone()
				.or_else(|| Some(inner.base_system_prompt_options.clone()))
				.unwrap_or_default()
		};
		options.model = Some(self.prompt_model());
		options
	}

	pub fn system_prompt(&self) -> String {
		build_system_prompt(self.base_prompt_options())
	}

	/// Diff the desired system prompt sections against the transcript's current system message.
	fn prepare_prompt_and_tool_loadout(&self, current_messages: &[RustyMessage]) -> Option<SystemMessage> {
		let mut options = self.base_prompt_options();
		options.selected_tools = Some(self.get_active_tool_names());
		let state = build_system_prompt_state(options.clone());
		let message = if let Some(sections) = state.sections {
			let previous = get_current_system_message(current_messages)
				.and_then(|message| message.sections)
				.unwrap_or_default();
			let patch = diff_system_prompt_sections(&previous, &sections)?;
			SystemMessage {
				role: "system".into(),
				content: MessageContent::Text(String::new()),
				sections: Some(patch),
				tools_added: None,
				tools_removed: None,
				timestamp: now_ms(),
			}
		} else {
			let already_same = get_current_system_message(current_messages).is_some_and(|message| {
				matches!(&message.content, MessageContent::Text(text) if text == &state.content)
					&& message.sections.is_none()
			});
			if already_same {
				None?
			}
			SystemMessage {
				role: "system".into(),
				content: MessageContent::Text(state.content),
				sections: None,
				tools_added: None,
				tools_removed: None,
				timestamp: now_ms(),
			}
		};
		{
			let mut inner = self.inner.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
			inner.run_system_prompt_options = Some(options);
		}
		Some(message)
	}

	pub fn retry_attempt(&self) -> i32 {
		self.inner
			.lock()
			.unwrap_or_else(|poisoned| poisoned.into_inner())
			.retry_attempt
	}

	pub fn get_active_tool_names(&self) -> Vec<String> {
		self.inner
			.lock()
			.unwrap_or_else(|poisoned| poisoned.into_inner())
			.active_tool_names
			.clone()
	}

	pub fn get_callable_tool_names(&self) -> Vec<String> {
		self.get_active_tool_names()
	}

	pub fn get_all_tools(&self) -> Vec<ToolInfo> {
		let inner = self.inner.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
		inner
			.tool_registry
			.values()
			.map(|entry| ToolInfo {
				name: entry.definition.name.clone(),
				description: entry.definition.description.clone(),
				parameters: entry.definition.parameters.clone(),
				output_schema: entry.definition.output_schema.clone(),
				prompt_guidelines: entry.definition.prompt_guidelines.clone(),
				source_info: entry.source_info.clone(),
			})
			.collect()
	}

	pub fn get_tool_definition(&self, name: &str) -> Option<ToolDefinition> {
		self.inner
			.lock()
			.unwrap_or_else(|poisoned| poisoned.into_inner())
			.tool_registry
			.get(name)
			.map(|entry| entry.definition.clone())
	}

	pub fn set_active_tools_by_name(&self, tool_names: Vec<String>) {
		let mut inner = self.inner.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
		let previous = inner.active_tool_names.clone();
		apply_tool_loadout(&mut inner, &self.agent, &tool_names);
		rebuild_base_system_prompt(&mut inner, &self.resource_loader, &self.agent);
		let active: HashSet<String> = inner.active_tool_names.iter().cloned().collect();
		if previous
			.iter()
			.any(|name| !active.contains(name) && inner.restored_tool_names.contains(name))
		{
			inner.pending_tool_names.clear();
		}
	}

	pub fn messages(&self) -> Vec<AgentMessage> {
		self.inner
			.lock()
			.unwrap_or_else(|poisoned| poisoned.into_inner())
			.messages
			.clone()
	}

	pub fn steering_mode(&self) -> QueueMode {
		self.agent.steering_mode()
	}

	pub fn follow_up_mode(&self) -> QueueMode {
		self.agent.follow_up_mode()
	}

	pub fn session_file(&self) -> Option<String> {
		self.session_manager
			.lock()
			.unwrap_or_else(|poisoned| poisoned.into_inner())
			.get_session_file()
			.map(|path| path.to_string_lossy().into_owned())
	}

	pub fn session_id(&self) -> String {
		self.session_manager
			.lock()
			.unwrap_or_else(|poisoned| poisoned.into_inner())
			.get_session_id()
			.to_string()
	}

	pub fn session_name(&self) -> Option<String> {
		self.session_manager
			.lock()
			.unwrap_or_else(|poisoned| poisoned.into_inner())
			.get_session_name()
	}

	pub fn get_scoped_models(&self) -> Vec<ScopedModel> {
		self.inner
			.lock()
			.unwrap_or_else(|poisoned| poisoned.into_inner())
			.scoped_models
			.clone()
	}

	pub fn set_scoped_models(&self, scoped_models: Vec<ScopedModel>) {
		self.inner
			.lock()
			.unwrap_or_else(|poisoned| poisoned.into_inner())
			.scoped_models = scoped_models;
	}

	pub fn get_prompt_templates(&self) -> Vec<PromptTemplate> {
		self.resource_loader
			.lock()
			.unwrap_or_else(|poisoned| poisoned.into_inner())
			.get_prompts()
			.prompts
			.clone()
	}

	pub fn get_steering_messages(&self) -> Vec<String> {
		self.inner
			.lock()
			.unwrap_or_else(|poisoned| poisoned.into_inner())
			.steering_messages
			.clone()
	}

	pub fn get_follow_up_messages(&self) -> Vec<String> {
		self.inner
			.lock()
			.unwrap_or_else(|poisoned| poisoned.into_inner())
			.follow_up_messages
			.clone()
	}

	pub fn pending_message_count(&self) -> usize {
		let inner = self.inner.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
		inner.steering_messages.len() + inner.follow_up_messages.len()
	}

	pub fn clear_queue(&self) -> ClearedQueue {
		let (steering, follow_up) = {
			let mut inner = self.inner.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
			let steering = std::mem::take(&mut inner.steering_messages);
			let follow_up = std::mem::take(&mut inner.follow_up_messages);
			(steering, follow_up)
		};
		self.agent.clear_all_queues();
		self.emit_queue_update();
		ClearedQueue { steering, follow_up }
	}

	fn emit_queue_update(&self) {
		let (steering, follow_up) = {
			let inner = self.inner.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
			(inner.steering_messages.clone(), inner.follow_up_messages.clone())
		};
		self.emit(AgentSessionEvent::QueueUpdate { steering, follow_up });
	}

	pub fn has_extension_handlers(&self, event_type: &str) -> bool {
		self.extension_runner()
			.is_some_and(|runner| runner.has_handlers(event_type))
	}

	pub fn extension_runner(&self) -> Option<Arc<crate::core::extensions::ExtensionRunner>> {
		self.extension_runner_slot.lock().ok().and_then(|slot| slot.clone())
	}

	pub(crate) fn append_custom_entry_direct(&self, custom_type: &str, data: Option<Value>) -> Result<String, String> {
		let entry_id = {
			let mut manager = self
				.session_manager
				.lock()
				.unwrap_or_else(|poisoned| poisoned.into_inner());
			manager.append_custom_entry(custom_type, data)?
		};
		let entry = self
			.session_manager
			.lock()
			.unwrap_or_else(|poisoned| poisoned.into_inner())
			.get_entry(&entry_id)
			.cloned();
		if let Some(entry) = entry {
			self.emit(AgentSessionEvent::EntryAppended { entry });
		}
		Ok(entry_id)
	}

	pub(crate) fn append_usage_entry_direct(
		&self,
		kind: &str,
		provider: &str,
		model: &str,
		usage: Value,
		note: Option<&str>,
	) -> Result<String, String> {
		let entry_id = {
			let mut manager = self
				.session_manager
				.lock()
				.unwrap_or_else(|poisoned| poisoned.into_inner());
			manager.append_usage(kind, provider, model, usage, note)?
		};
		let entry = self
			.session_manager
			.lock()
			.unwrap_or_else(|poisoned| poisoned.into_inner())
			.get_entry(&entry_id)
			.cloned();
		if let Some(entry) = entry {
			self.emit(AgentSessionEvent::EntryAppended { entry });
		}
		Ok(entry_id)
	}

	pub(crate) fn set_entry_label_direct(&self, target_id: &str, label: Option<&str>) -> Result<String, String> {
		let entry_id = {
			let mut manager = self
				.session_manager
				.lock()
				.unwrap_or_else(|poisoned| poisoned.into_inner());
			manager.append_label(target_id, label)?
		};
		let entry = self
			.session_manager
			.lock()
			.unwrap_or_else(|poisoned| poisoned.into_inner())
			.get_entry(&entry_id)
			.cloned();
		if let Some(entry) = entry {
			self.emit(AgentSessionEvent::EntryAppended { entry });
		}
		Ok(entry_id)
	}

	fn apply_boundary_entries(&self, entries: &[Value]) {
		if entries.is_empty() {
			return;
		}
		let appended = append_boundary_entries_to_manager(&self.session_manager, entries);
		self.refresh_context();
		for entry in appended {
			self.emit(AgentSessionEvent::EntryAppended { entry });
		}
	}

	async fn emit_agent_before_settle(&self, outcome: &str) -> bool {
		let Some(runner) = self.extension_runner() else {
			return false;
		};
		if !runner.has_handlers("agent_before_settle") {
			return false;
		}
		let event = json!({
			"type": "agent_before_settle",
			"outcome": outcome,
			"entries": [],
			"continue": false,
		});
		match runner.emit_event(&event).await {
			Ok(dispatch) => {
				let (entries, should_continue) = parse_boundary_dispatch(&dispatch);
				self.apply_boundary_entries(&entries);
				should_continue
			}
			Err(error) => {
				runner.report_error(0, "agent_before_settle", &error, None);
				false
			}
		}
	}

	pub(crate) fn append_custom_message_direct(
		&self,
		custom_type: &str,
		content: Value,
		display: bool,
		details: Option<Value>,
	) -> Result<String, String> {
		let entry_id = {
			let mut manager = self
				.session_manager
				.lock()
				.unwrap_or_else(|poisoned| poisoned.into_inner());
			manager.append_custom_message_entry(custom_type, content, display, details)?
		};
		self.refresh_context();
		let entry = self
			.session_manager
			.lock()
			.unwrap_or_else(|poisoned| poisoned.into_inner())
			.get_entry(&entry_id)
			.cloned();
		if let Some(entry) = entry {
			self.emit(AgentSessionEvent::EntryAppended { entry });
		}
		Ok(entry_id)
	}

	pub fn cwd(&self) -> String {
		self.inner
			.lock()
			.unwrap_or_else(|poisoned| poisoned.into_inner())
			.cwd
			.clone()
	}

	pub fn create_replaced_session_context(&self) -> ReplacedSessionContext {
		ReplacedSessionContext { session: self.clone() }
	}
}

fn apply_tool_loadout(inner: &mut Inner, agent: &Agent, tool_names: &[String]) {
	let requested: HashSet<String> = tool_names.iter().cloned().collect();
	let mut kept: Vec<String> = inner
		.active_tool_names
		.iter()
		.filter(|name| requested.contains(*name))
		.cloned()
		.collect();
	for name in tool_names {
		if !kept.contains(name) {
			kept.push(name.clone());
		}
	}
	let active: Vec<String> = kept
		.into_iter()
		.filter(|name| {
			inner.tool_registry.contains_key(name)
				&& is_tool_allowed(&inner.allowed_tool_names, &inner.excluded_tool_names, name)
		})
		.collect();
	let tools: Vec<Arc<dyn RustyAgentTool>> = active
		.iter()
		.filter_map(|name| inner.tool_registry.get(name))
		.map(|entry| {
			Arc::new(SessionAgentTool {
				definition: entry.definition.clone(),
				cwd: inner.cwd.clone(),
				agent: agent.clone(),
				extension_runner: inner.extension_runner.clone(),
			}) as Arc<dyn RustyAgentTool>
		})
		.collect();
	agent.set_tools(tools);
	inner.active_tool_names = active;
}

fn rebuild_base_system_prompt(inner: &mut Inner, resource_loader: &Arc<Mutex<DefaultResourceLoader>>, agent: &Agent) {
	let loader = resource_loader.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
	let loader_system = loader.get_system_prompt();
	let append = loader.get_append_system_prompt().join("\n\n");
	let skills: Vec<Skill> = loader.get_skills().skills;
	let context_files: Vec<PromptContextFile> = loader
		.get_agents_files()
		.into_iter()
		.map(|file| PromptContextFile {
			path: file.path,
			content: file.content,
		})
		.collect();
	let mut tool_snippets = BTreeMap::new();
	let mut tool_guidelines = BTreeMap::new();
	for entry in inner.tool_registry.values() {
		if let Some(snippet) = &entry.definition.prompt_snippet {
			tool_snippets.insert(entry.definition.name.clone(), snippet.clone());
		}
		if !entry.definition.prompt_guidelines.is_empty() {
			tool_guidelines.insert(
				entry.definition.name.clone(),
				entry.definition.prompt_guidelines.clone(),
			);
		}
	}
	let tools: Vec<String> = inner
		.active_tool_names
		.iter()
		.filter(|name| inner.tool_registry.contains_key(*name))
		.cloned()
		.collect();
	let model = agent.state().model;
	inner.base_system_prompt_options = BuildSystemPromptOptions {
		custom_prompt: loader_system,
		append_system_prompt: if append.is_empty() { None } else { Some(append) },
		selected_tools: Some(tools),
		tool_snippets: Some(tool_snippets),
		tool_guidelines: Some(tool_guidelines),
		model: Some(SystemPromptModel {
			id: model.id,
			name: model.name,
			provider: model.provider,
		}),
		cwd: inner.cwd.clone(),
		context_files: Some(context_files),
		skills: Some(skills),
		..Default::default()
	};
}

fn restore_tools_from_transcript(
	inner: &mut Inner,
	agent: &Agent,
	session_manager: &Arc<Mutex<SessionManager>>,
	resource_loader: &Arc<Mutex<DefaultResourceLoader>>,
) {
	let entries = session_manager
		.lock()
		.unwrap_or_else(|poisoned| poisoned.into_inner())
		.get_branch(None);
	let mut names: Vec<String> = Vec::new();
	let mut seen_system = false;
	for entry in &entries {
		if entry.get("type").and_then(Value::as_str) != Some("message") {
			continue;
		}
		let Some(message) = entry.get("message").and_then(Value::as_object) else {
			continue;
		};
		if message.get("role").and_then(Value::as_str) != Some("system") {
			continue;
		}
		seen_system = true;
		if let Some(removed) = message.get("toolsRemoved").and_then(Value::as_array) {
			for tool in removed {
				if let Some(name) = tool.as_object().and_then(|obj| obj.get("name")).and_then(Value::as_str)
					&& let Some(index) = names.iter().position(|existing| existing == name)
				{
					names.remove(index);
				}
			}
		}
		if let Some(added) = message.get("toolsAdded").and_then(Value::as_array) {
			for tool in added {
				if let Some(name) = tool.as_object().and_then(|obj| obj.get("name")).and_then(Value::as_str)
					&& !names.iter().any(|existing| existing == name)
				{
					names.push(name.to_string());
				}
			}
		}
	}
	if !seen_system {
		return;
	}
	names = crate::core::settings_manager::apply_tool_modifiers(&names, &inner.default_tool_modifiers);
	inner.pending_tool_names = names
		.iter()
		.filter(|name| is_tool_allowed(&inner.allowed_tool_names, &inner.excluded_tool_names, name))
		.cloned()
		.collect();
	inner.restored_tool_names = names.clone().into_iter().collect();
	apply_tool_loadout(inner, agent, &names);
	rebuild_base_system_prompt(inner, resource_loader, agent);
}

fn convert_agent_event(event: &AgentEvent, coding_message: Option<AgentMessage>) -> AgentSessionEvent {
	match event {
		AgentEvent::AgentStart => AgentSessionEvent::AgentStart,
		AgentEvent::AgentEnd { messages } => AgentSessionEvent::AgentEnd {
			messages: messages.iter().map(coding_message_from_rusty).collect(),
			will_retry: false,
		},
		AgentEvent::TurnStart => AgentSessionEvent::TurnStart,
		AgentEvent::TurnEnd { message, tool_results } => AgentSessionEvent::TurnEnd {
			message: coding_message.unwrap_or_else(|| coding_message_from_rusty(message)),
			tool_results: tool_results.clone(),
		},
		AgentEvent::MessageStart { message } => AgentSessionEvent::MessageStart {
			message: coding_message.unwrap_or_else(|| coding_message_from_rusty(message)),
		},
		AgentEvent::MessageUpdate {
			message,
			assistant_message_event,
		} => AgentSessionEvent::MessageUpdate {
			message: coding_message_from_rusty(message),
			assistant_message_event: assistant_message_event.clone(),
		},
		AgentEvent::MessageEnd { message } => AgentSessionEvent::MessageEnd {
			message: coding_message.unwrap_or_else(|| coding_message_from_rusty(message)),
		},
		AgentEvent::ToolExecutionStart {
			tool_call_id,
			tool_name,
			args,
		} => AgentSessionEvent::ToolExecutionStart {
			tool_call_id: tool_call_id.clone(),
			tool_name: tool_name.clone(),
			args: args.clone(),
			parent_tool_call_id: None,
		},
		AgentEvent::ToolExecutionUpdate {
			tool_call_id,
			tool_name,
			args,
			partial_result,
		} => AgentSessionEvent::ToolExecutionUpdate {
			tool_call_id: tool_call_id.clone(),
			tool_name: tool_name.clone(),
			args: args.clone(),
			partial_result: tool_result_from_agent(partial_result.clone()),
			parent_tool_call_id: None,
		},
		AgentEvent::ToolExecutionEnd {
			tool_call_id,
			tool_name,
			result,
			is_error,
			duration_ms,
		} => AgentSessionEvent::ToolExecutionEnd {
			tool_call_id: tool_call_id.clone(),
			tool_name: tool_name.clone(),
			result: tool_result_from_agent(result.clone()),
			is_error: *is_error,
			duration_ms: *duration_ms,
			parent_tool_call_id: None,
		},
	}
}

async fn handle_agent_event(
	inner: Arc<Mutex<Inner>>,
	session_manager: Arc<Mutex<SessionManager>>,
	listeners: Arc<Mutex<Vec<(u64, AgentSessionEventListener)>>>,
	extension_runner: Option<Arc<crate::core::extensions::ExtensionRunner>>,
	event: AgentEvent,
) {
	let mut queue_update = false;
	let mut coding_for_end: Option<AgentMessage> = None;
	let mut persisted_value: Option<Value> = None;
	let mut extra_events: Vec<AgentSessionEvent> = Vec::new();

	match &event {
		AgentEvent::MessageStart { message } => {
			if matches!(message, RustyMessage::User(_)) {
				let text = rusty_message_text(message);
				let mut guard = inner.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
				if let Some(index) = guard.steering_messages.iter().position(|entry| *entry == text) {
					guard.steering_messages.remove(index);
					queue_update = true;
				} else if let Some(index) = guard.follow_up_messages.iter().position(|entry| *entry == text) {
					guard.follow_up_messages.remove(index);
					queue_update = true;
				}
			}
		}
		AgentEvent::MessageEnd { message } => {
			let coding = coding_message_from_rusty(message);
			let value = serde_json::to_value(&coding).unwrap_or(Value::Null);
			{
				let mut guard = inner.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
				guard.messages.push(coding.clone());
				if let AgentMessage::Assistant(assistant) = &coding {
					guard.last_assistant_message = Some(assistant.clone());
					if assistant.stop_reason != StopReason::Error && guard.retry_attempt > 0 {
						let attempt = guard.retry_attempt;
						guard.retry_attempt = 0;
						extra_events.push(AgentSessionEvent::AutoRetryEnd {
							success: true,
							attempt,
							final_error: None,
						});
					}
					if !matches!(assistant.stop_reason, StopReason::Error | StopReason::Length) {
						guard.overflow_recovery_attempted = false;
					}
				}
			}
			coding_for_end = Some(coding);
			persisted_value = Some(value);
		}
		AgentEvent::TurnEnd { .. } => {
			// no extension pending custom messages in this port
		}
		_ => {}
	}

	if queue_update {
		let (steering, follow_up) = {
			let guard = inner.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
			(guard.steering_messages.clone(), guard.follow_up_messages.clone())
		};
		emit_listeners(&listeners, AgentSessionEvent::QueueUpdate { steering, follow_up });
	}

	let turn_index = {
		let mut guard = inner.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
		if matches!(event, AgentEvent::TurnStart) {
			guard.turn_index += 1;
		}
		guard.turn_index
	};
	if let Some(runner) = &extension_runner {
		let replaced = if matches!(event, AgentEvent::TurnEnd { .. }) {
			None
		} else {
			emit_extension_agent_event(runner, &event, turn_index).await
		};
		if let Some(replacement) = replaced
			&& let Some(value) = event_message_for_extension(&event)
			&& replacement.get("role") == value.get("role")
			&& let Ok(coding) = serde_json::from_value::<AgentMessage>(replacement.clone())
		{
			coding_for_end = Some(coding.clone());
			persisted_value = Some(replacement);
			let mut guard = inner.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
			if let Some(last) = guard.messages.last_mut() {
				*last = coding;
			}
		}
	}

	let coding_for_event = coding_for_end.clone();
	let converted = convert_agent_event(&event, coding_for_event);
	emit_listeners(&listeners, converted);
	for extra in extra_events {
		emit_listeners(&listeners, extra);
	}

	if let Some(value) = persisted_value {
		let mut manager = session_manager.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
		if manager.append_message(value).is_ok() {
			// Session persistence is silent on message_end; entries are surfaced by callers.
		}
	}
}

fn agent_tool_result_json(result: &rusty_agent::types::AgentToolResult) -> Value {
	serde_json::json!({
		"content": result.content,
		"details": result.details.clone().unwrap_or(Value::Null),
		"structuredContent": result.structured_content,
		"usage": result.usage,
		"isError": result.is_error.unwrap_or(false),
		"terminate": result.terminate.unwrap_or(false),
	})
}

async fn emit_extension_agent_event(
	runner: &crate::core::extensions::ExtensionRunner,
	event: &AgentEvent,
	turn_index: i64,
) -> Option<Value> {
	let event_value = match event {
		AgentEvent::AgentStart => serde_json::json!({"type": "agent_start"}),
		AgentEvent::AgentEnd { messages } => {
			let messages = messages.iter().map(coding_message_from_rusty).collect::<Vec<_>>();
			serde_json::json!({"type": "agent_end", "messages": messages})
		}
		AgentEvent::TurnStart => serde_json::json!({
			"type": "turn_start",
			"turnIndex": turn_index,
			"timestamp": now_ms(),
		}),
		AgentEvent::TurnEnd { message, tool_results } => {
			let message = coding_message_from_rusty(message);
			let tool_results = tool_results
				.iter()
				.map(|result| serde_json::to_value(result).unwrap_or(Value::Null))
				.collect::<Vec<_>>();
			serde_json::json!({
				"type": "turn_end",
				"turnIndex": turn_index,
				"message": message,
				"toolResults": tool_results,
				"entries": [],
				"continue": false,
				"outcome": "completed",
			})
		}
		AgentEvent::MessageStart { message } => {
			serde_json::json!({"type": "message_start", "message": coding_message_from_rusty(message)})
		}
		AgentEvent::MessageUpdate {
			message,
			assistant_message_event,
		} => {
			serde_json::json!({
				"type": "message_update",
				"message": coding_message_from_rusty(message),
				"assistantMessageEvent": serde_json::to_value(assistant_message_event).unwrap_or(Value::Null),
			})
		}
		AgentEvent::MessageEnd { message } => {
			serde_json::json!({"type": "message_end", "message": coding_message_from_rusty(message)})
		}
		AgentEvent::ToolExecutionStart {
			tool_call_id,
			tool_name,
			args,
		} => serde_json::json!({
			"type": "tool_execution_start",
			"toolCallId": tool_call_id,
			"toolName": tool_name,
			"args": args,
		}),
		AgentEvent::ToolExecutionUpdate {
			tool_call_id,
			tool_name,
			args,
			partial_result,
		} => serde_json::json!({
			"type": "tool_execution_update",
			"toolCallId": tool_call_id,
			"toolName": tool_name,
			"args": args,
			"partialResult": agent_tool_result_json(partial_result),
		}),
		AgentEvent::ToolExecutionEnd {
			tool_call_id,
			tool_name,
			result,
			is_error,
			duration_ms,
		} => serde_json::json!({
			"type": "tool_execution_end",
			"toolCallId": tool_call_id,
			"toolName": tool_name,
			"result": agent_tool_result_json(result),
			"isError": is_error,
			"durationMs": duration_ms,
		}),
	};
	if matches!(event, AgentEvent::MessageEnd { .. }) {
		match runner.emit_event(&event_value).await {
			Ok(dispatch) => {
				let mut current = dispatch.event.get("message").cloned();
				for entry in dispatch.results {
					if let Some(message) = entry.get("result").and_then(|result| result.get("message")) {
						if current
							.as_ref()
							.and_then(|value| value.get("role"))
							.zip(message.get("role"))
							.is_none_or(|(left, right)| left != right)
						{
							runner.report_error(
								0,
								"message_end",
								"message_end handler returned a different role",
								None,
							);
							continue;
						}
						current = Some(message.clone());
					}
				}
				return current.filter(|replacement| {
					replacement != event_message_for_extension(event).as_ref().unwrap_or(&Value::Null)
				});
			}
			Err(error) => runner.report_error(0, "agent_event", &error, None),
		}
	} else {
		match runner.emit_event(&event_value).await {
			Ok(_) => {}
			Err(error) => runner.report_error(0, "agent_event", &error, None),
		}
	}
	None
}

fn event_message_for_extension(event: &AgentEvent) -> Option<Value> {
	match event {
		AgentEvent::MessageEnd { message } => serde_json::to_value(coding_message_from_rusty(message)).ok(),
		_ => None,
	}
}

impl AgentSession {
	// =========================================================================
	// Prompting and queues
	// =========================================================================

	fn expand_skill_command(&self, text: &str) -> String {
		if !text.starts_with("/skill:") {
			return text.to_string();
		}
		let rest = &text[7..];
		let (skill_name, args) = match rest.find(' ') {
			Some(index) => (&rest[..index], rest[index + 1..].trim()),
			None => (rest, ""),
		};
		let skill = self
			.resource_loader
			.lock()
			.unwrap_or_else(|poisoned| poisoned.into_inner())
			.get_skills()
			.skills
			.into_iter()
			.find(|skill| skill.name == skill_name);
		let Some(skill) = skill else {
			return text.to_string();
		};
		let Ok(content) = std::fs::read_to_string(&skill.file_path) else {
			return text.to_string();
		};
		let body = strip_frontmatter(&content).trim().to_string();
		let block = format!(
			"<skill name=\"{}\" location=\"{}\">\nReferences are relative to {}.\n\n{}\n</skill>",
			skill.name, skill.file_path, skill.base_dir, body
		);
		if args.is_empty() {
			block
		} else {
			format!("{block}\n\n{args}")
		}
	}

	fn expand_text(&self, text: &str, expand_templates: bool) -> String {
		if !expand_templates {
			return text.to_string();
		}
		let with_skill = self.expand_skill_command(text);
		let prompts = self
			.resource_loader
			.lock()
			.unwrap_or_else(|poisoned| poisoned.into_inner())
			.get_prompts()
			.prompts;
		expand_prompt_template(&with_skill, &prompts)
	}

	async fn validate_model_and_auth(&self) -> Result<(), String> {
		let Some(model) = self.model() else {
			return Err(format_no_model_selected_message());
		};
		let configured = self.model_runtime.has_configured_auth(&model.provider)
			|| self
				.model_runtime
				.check_auth(&model.provider, None)
				.await
				.map(|check| check.is_some())
				.unwrap_or(false);
		if configured {
			return Ok(());
		}
		if self.model_runtime.is_using_oauth(&model.provider) {
			return Err(format!(
				"Authentication failed for \"{}\". Credentials may have expired or network is unavailable. Run '/login {}' to re-authenticate.",
				model.provider, model.provider
			));
		}
		Err(format_no_api_key_found_message(&model.provider))
	}

	fn record_selection(&self) {
		let model = self.agent.state().model;
		let thinking_level = self.agent.state().thinking_level;
		let mut manager = self
			.session_manager
			.lock()
			.unwrap_or_else(|poisoned| poisoned.into_inner());
		let branch = manager.get_branch(None);
		let last_model = branch
			.iter()
			.rev()
			.find(|entry| entry.get("type").and_then(Value::as_str) == Some("model_change"));
		let model_matches = last_model.is_some_and(|entry| {
			entry.get("provider").and_then(Value::as_str) == Some(model.provider.as_str())
				&& entry.get("modelId").and_then(Value::as_str) == Some(model.id.as_str())
		});
		if !model_matches {
			let _ = manager.append_model_change(&model.provider, &model.id);
		}
		let last_thinking = branch
			.iter()
			.rev()
			.find(|entry| entry.get("type").and_then(Value::as_str) == Some("thinking_level_change"));
		if !last_thinking.is_some_and(|entry| {
			entry.get("thinkingLevel").and_then(Value::as_str) == Some(thinking_level_name(thinking_level))
		}) {
			let _ = manager.append_thinking_level_change(thinking_level_name(thinking_level));
		}
	}

	fn flush_pending_bash_messages(&self) {
		let pending: Vec<Value> = {
			let mut inner = self.inner.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
			std::mem::take(&mut inner.pending_bash_messages)
		};
		if pending.is_empty() {
			return;
		}
		let mut manager = self
			.session_manager
			.lock()
			.unwrap_or_else(|poisoned| poisoned.into_inner());
		for message in pending {
			let _ = manager.append_message(message);
		}
		drop(manager);
		self.refresh_context();
	}

	fn flush_pending_custom_messages(&self) {
		let pending: Vec<Value> = {
			let mut inner = self.inner.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
			std::mem::take(&mut inner.pending_custom_messages)
		};
		for message in pending {
			let custom_type = message
				.get("customType")
				.and_then(Value::as_str)
				.unwrap_or("custom")
				.to_string();
			let content = message.get("content").cloned().unwrap_or_else(|| json!([]));
			let display = message.get("display").and_then(Value::as_bool).unwrap_or(true);
			let details = message.get("details").cloned().filter(|value| !value.is_null());
			let _ = self.append_custom_message_direct(&custom_type, content, display, details);
		}
	}

	fn is_abort_requested(&self) -> bool {
		self.inner
			.lock()
			.unwrap_or_else(|poisoned| poisoned.into_inner())
			.abort_requested
	}

	fn find_last_assistant_message(&self) -> Option<AssistantMessage> {
		let inner = self.inner.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
		inner.messages.iter().rev().find_map(|message| match message {
			AgentMessage::Assistant(assistant) => Some(assistant.clone()),
			_ => None,
		})
	}

	fn model_for_message(&self, message: &AssistantMessage) -> Option<Model> {
		if let Some(current) = self.model()
			&& current.provider == message.provider
			&& current.id == message.model
		{
			return Some(current);
		}
		self.model_runtime.get_model(&message.provider, &message.model)
	}

	fn entry_matches_assistant(entry: &SessionEntry, message: &AssistantMessage) -> bool {
		if entry.get("type").and_then(Value::as_str) != Some("message") {
			return false;
		}
		let Some(entry_message) = entry.get("message").and_then(Value::as_object) else {
			return false;
		};
		entry_message.get("role").and_then(Value::as_str) == Some("assistant")
			&& entry_message.get("timestamp").and_then(Value::as_i64) == Some(message.timestamp)
			&& entry_message.get("model").and_then(Value::as_str) == Some(message.model.as_str())
	}

	fn omit_recovery_attempt(&self, message: &AssistantMessage) {
		let tool_call_ids: HashSet<String> = message
			.content
			.iter()
			.filter_map(|block| match block {
				ContentBlock::ToolCall(call) => Some(call.id.clone()),
				_ => None,
			})
			.collect();
		let target_ids: Vec<String> = {
			let manager = self
				.session_manager
				.lock()
				.unwrap_or_else(|poisoned| poisoned.into_inner());
			let branch = manager.get_branch(None);
			let Some(index) = branch
				.iter()
				.rposition(|entry| Self::entry_matches_assistant(entry, message))
			else {
				return;
			};
			let Some(target_id) = branch[index].get("id").and_then(Value::as_str).map(str::to_string) else {
				return;
			};
			let mut ids = vec![target_id];
			for entry in branch.iter().skip(index + 1) {
				if entry.get("type").and_then(Value::as_str) != Some("message") {
					continue;
				}
				let Some(entry_message) = entry.get("message").and_then(Value::as_object) else {
					continue;
				};
				let role = entry_message.get("role").and_then(Value::as_str).unwrap_or("");
				if role == "assistant" {
					break;
				}
				if role == "toolResult"
					&& entry_message
						.get("toolCallId")
						.and_then(Value::as_str)
						.is_some_and(|id| tool_call_ids.contains(id))
					&& let Some(id) = entry.get("id").and_then(Value::as_str)
				{
					ids.push(id.to_string());
				}
			}
			ids
		};
		let mut manager = self
			.session_manager
			.lock()
			.unwrap_or_else(|poisoned| poisoned.into_inner());
		for target_id in target_ids {
			let _ = manager.append_context_edit(&target_id, Value::Null);
		}
		drop(manager);
		self.refresh_context();
	}

	fn is_retryable_error(&self, message: &AssistantMessage) -> bool {
		let window = self
			.model_for_message(message)
			.or_else(|| self.model())
			.map(|model| model.context_window)
			.unwrap_or(0.0);
		if is_context_overflow(message, Some(window)) {
			return false;
		}
		is_retryable_assistant_error(message)
	}

	fn finish_cancelled_retry(&self) {
		let attempt = {
			let mut inner = self.inner.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
			if inner.retry_attempt == 0 {
				return;
			}
			let attempt = inner.retry_attempt;
			inner.retry_attempt = 0;
			attempt
		};
		self.emit(AgentSessionEvent::AutoRetryEnd {
			success: false,
			attempt,
			final_error: Some("Retry cancelled".to_string()),
		});
	}

	async fn prepare_retry(&self, message: &AssistantMessage) -> bool {
		let settings = self
			.settings_manager
			.lock()
			.unwrap_or_else(|poisoned| poisoned.into_inner())
			.get_retry_settings();
		if !settings.enabled {
			return false;
		}
		let attempt = {
			let mut inner = self.inner.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
			inner.retry_attempt += 1;
			if inner.retry_attempt as i64 > settings.max_retries {
				inner.retry_attempt -= 1;
				return false;
			}
			inner.retry_attempt
		};
		let delay_ms = retry_delay_ms(
			settings.base_delay_ms.max(0) as u64,
			Some(settings.max_agent_delay_ms.max(0) as u64),
			attempt as u32,
		);
		self.emit(AgentSessionEvent::AutoRetryStart {
			attempt,
			max_attempts: settings.max_retries as i32,
			delay_ms: delay_ms as i64,
			error_message: message
				.error_message
				.clone()
				.unwrap_or_else(|| "Unknown error".to_string()),
		});
		self.omit_recovery_attempt(message);
		let token = CancellationToken::new();
		self.inner
			.lock()
			.unwrap_or_else(|poisoned| poisoned.into_inner())
			.retry_cancel = Some(token.clone());
		let aborted = tokio::select! {
			_ = tokio::time::sleep(std::time::Duration::from_millis(delay_ms)) => false,
			_ = token.cancelled() => true,
		};
		self.inner
			.lock()
			.unwrap_or_else(|poisoned| poisoned.into_inner())
			.retry_cancel = None;
		if aborted {
			self.finish_cancelled_retry();
			return false;
		}
		true
	}

	async fn run_auto_compaction(&self, reason: CompactionReason, will_retry: bool) -> bool {
		let Some(model) = self.model() else {
			return false;
		};
		let settings = match self
			.settings_manager
			.lock()
			.unwrap_or_else(|poisoned| poisoned.into_inner())
			.get_compaction_settings(Some((&model.provider, &model.id)))
		{
			Ok(settings) => compaction_settings_from(settings),
			Err(_) => return false,
		};
		if !settings.enabled {
			return false;
		}
		let path_entries = self
			.session_manager
			.lock()
			.unwrap_or_else(|poisoned| poisoned.into_inner())
			.get_branch(None);
		let Some(preparation) = prepare_compaction(&path_entries, &settings) else {
			return false;
		};
		let cancel = CancellationToken::new();
		{
			let mut inner = self.inner.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
			inner.auto_compaction_cancel = Some(cancel.clone());
		}
		self.emit(AgentSessionEvent::CompactionStart { reason });
		let outcome: Result<(CompactionResult, bool), String> = async {
			let (cancelled, extension_compaction) = self
				.emit_session_before_compact(&preparation, &path_entries, None, reason, will_retry)
				.await?;
			if cancelled {
				return Err("Compaction cancelled".to_string());
			}
			let from_extension = extension_compaction.is_some();
			let result = if let Some(result) = extension_compaction {
				result
			} else {
				let stream_fn = runtime_stream_fn(Arc::clone(&self.model_runtime));
				let (summary_model, thinking_level) =
					self.summarization_request_model(&model, Some(cancel.clone())).await?;
				let summary_options = SummaryOptions {
					api_key: None,
					headers: None,
					cancel: Some(cancel.clone()),
					custom_instructions: None,
					previous_summary: None,
					thinking_level,
					env: None,
					session_id: None,
					clients: SummarizationClients {
						models: None,
						stream_fn: Some(stream_fn.as_ref()),
						retry: None,
						callbacks: None,
					},
				};
				compact_messages(&preparation, &summary_model, summary_options)
					.await
					.map_err(|error| error.to_string())?
			};
			if cancel.is_cancelled() {
				return Err("Compaction cancelled".to_string());
			}
			let usage_value = result.usage.clone().and_then(|usage| serde_json::to_value(usage).ok());
			let entry_id = self
				.session_manager
				.lock()
				.unwrap_or_else(|poisoned| poisoned.into_inner())
				.append_compaction(
					&result.summary,
					Some(&result.first_kept_entry_id),
					result.tokens_before,
					result.details.clone(),
					Some(from_extension),
					usage_value,
				)
				.map_err(|error| error.to_string())?;
			self.emit_session_compact(&entry_id, from_extension, reason, will_retry)
				.await;
			Ok((result, from_extension))
		}
		.await;
		{
			let mut inner = self.inner.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
			inner.auto_compaction_cancel = None;
		}
		match outcome {
			Ok((mut result, _from_extension)) => {
				let estimated_after = {
					let projection = self
						.session_manager
						.lock()
						.unwrap_or_else(|poisoned| poisoned.into_inner())
						.build_session_projection();
					projection.messages.iter().map(estimate_tokens).sum::<f64>()
				};
				result.estimated_tokens_after = Some(estimated_after);
				self.refresh_context();
				self.emit(AgentSessionEvent::CompactionEnd {
					reason,
					result: Some(result),
					aborted: false,
					will_retry,
					error_message: None,
				});
				if will_retry {
					true
				} else {
					self.agent.has_queued_messages()
				}
			}
			Err(error) => {
				let aborted = cancel.is_cancelled();
				let error_message = if aborted {
					None
				} else if reason == CompactionReason::Overflow {
					Some(format!("Context overflow recovery failed: {error}"))
				} else {
					Some(format!("Auto-compaction failed: {error}"))
				};
				self.emit_session_compact_failed(reason, error_message.as_deref(), aborted, false, false)
					.await;
				self.emit(AgentSessionEvent::CompactionEnd {
					reason,
					result: None,
					aborted,
					will_retry: false,
					error_message,
				});
				false
			}
		}
	}

	async fn check_compaction(&self, assistant_message: &AssistantMessage, skip_aborted_check: bool) -> bool {
		let Some(current_model) = self.model() else {
			return false;
		};
		let settings = match self
			.settings_manager
			.lock()
			.unwrap_or_else(|poisoned| poisoned.into_inner())
			.get_compaction_settings(Some((&current_model.provider, &current_model.id)))
		{
			Ok(settings) => compaction_settings_from(settings),
			Err(_) => return false,
		};
		if !settings.enabled {
			return false;
		}
		if skip_aborted_check && assistant_message.stop_reason == StopReason::Aborted {
			return false;
		}
		let message_model = self.model_for_message(assistant_message);
		let same_model = message_model.is_some();
		let context_window = message_model.as_ref().unwrap_or(&current_model).context_window;
		let (branch, projection, compaction_entry) = {
			let manager = self
				.session_manager
				.lock()
				.unwrap_or_else(|poisoned| poisoned.into_inner());
			let branch = manager.get_branch(None);
			let projection = manager.build_session_projection();
			let compaction_entry = get_latest_compaction_entry(&branch).cloned();
			(branch, projection, compaction_entry)
		};
		if let Some(entry) = &compaction_entry {
			let compaction_timestamp = entry
				.get("timestamp")
				.and_then(Value::as_str)
				.and_then(parse_iso_ms)
				.unwrap_or(0);
			if assistant_message.timestamp <= compaction_timestamp {
				return false;
			}
		}
		let explicit_overflow =
			assistant_message.stop_reason == StopReason::Error && is_context_overflow(assistant_message, None);
		let context_overflow =
			same_model && (explicit_overflow || is_context_overflow(assistant_message, Some(context_window)));
		let recoverable_length = same_model
			&& message_model
				.as_ref()
				.is_some_and(|model| is_recoverable_length(assistant_message, model.max_tokens));
		if context_overflow || recoverable_length {
			let will_retry = assistant_message.stop_reason != StopReason::Stop;
			if !will_retry {
				return self.run_auto_compaction(CompactionReason::Overflow, false).await;
			}
			let already_attempted = self
				.inner
				.lock()
				.unwrap_or_else(|poisoned| poisoned.into_inner())
				.overflow_recovery_attempted;
			if already_attempted {
				let error_message = if context_overflow {
					"Context overflow recovery failed after one compact-and-retry attempt. Try reducing context or switching to a larger-context model."
				} else {
					"Truncated response recovery failed after one compact-and-retry attempt."
				};
				self.emit(AgentSessionEvent::CompactionEnd {
					reason: CompactionReason::Overflow,
					result: None,
					aborted: false,
					will_retry: false,
					error_message: Some(error_message.to_string()),
				});
				return false;
			}
			self.inner
				.lock()
				.unwrap_or_else(|poisoned| poisoned.into_inner())
				.overflow_recovery_attempted = true;
			self.omit_recovery_attempt(assistant_message);
			return self.run_auto_compaction(CompactionReason::Overflow, will_retry).await;
		}
		let has_context_edits = projection
			.entries
			.iter()
			.any(|entry| entry.source_entry.get("type").and_then(Value::as_str) == Some("context_edit"));
		let direct_tokens = calculate_context_tokens(&assistant_message.usage);
		let context_tokens = if has_context_edits {
			estimate_projected_context_tokens(&projection, &branch).tokens
		} else if assistant_message.stop_reason == StopReason::Error || direct_tokens == 0.0 {
			estimate_context_tokens(&self.messages()).tokens
		} else {
			direct_tokens
		};
		if should_compact(context_tokens, context_window, &settings) {
			self.run_auto_compaction(CompactionReason::Threshold, false).await
		} else {
			false
		}
	}

	pub async fn prompt(&self, text: &str, options: Option<PromptOptions>) -> Result<(), String> {
		let custom_start = self
			.inner
			.lock()
			.unwrap_or_else(|poisoned| poisoned.into_inner())
			.pending_custom_start
			.take();
		let mut options = options;
		let expand_templates = options
			.as_ref()
			.and_then(|options| options.expand_prompt_templates)
			.unwrap_or(true);
		let images = options
			.as_ref()
			.map(|options| options.images.clone())
			.unwrap_or_default();

		if expand_templates
			&& let Some(command_text) = text.strip_prefix('/')
			&& let Some((command_name, command_args)) = command_text
				.split_once(char::is_whitespace)
				.or(Some((command_text, "")))
			&& let Some(runner) = self.extension_runner()
			&& runner.get_command(command_name.trim()).is_some()
		{
			let name = command_name.trim().to_string();
			let args = command_args.trim().to_string();
			let ctx = runner.context_info();
			runner.execute_command(&name, &args, ctx).await?;
			if let Some(options) = options.as_mut()
				&& let Some(callback) = options.preflight_result.as_mut()
			{
				callback(PromptDisposition::Handled);
			}
			return Ok(());
		}

		if self.is_compacting() {
			return Err(
				"Cannot submit a prompt while compaction is in progress. Wait for compaction to finish and retry."
					.to_string(),
			);
		}

		let input_source = options
			.as_ref()
			.and_then(|options| options.source.clone())
			.unwrap_or_else(|| "interactive".to_string());
		let streaming_behavior = options
			.as_ref()
			.and_then(|options| options.streaming_behavior)
			.map(|behavior| match behavior {
				StreamingBehavior::Steer => "steer",
				StreamingBehavior::FollowUp => "followUp",
			});
		let mut text = text.to_string();
		let mut images = images;
		if let Some(runner) = self.extension_runner()
			&& runner.has_handlers("input")
		{
			let event = json!({
				"type": "input",
				"text": text,
				"images": images,
				"source": input_source,
				"streamingBehavior": streaming_behavior,
			});
			let dispatch = runner.emit_event(&event).await.map_err(|error| error.to_string())?;
			let handled = dispatch.results.iter().any(|entry| {
				entry.get("result").and_then(|result| result.get("action"))
					== Some(&Value::String("handled".to_string()))
			});
			if handled {
				if let Some(options) = options.as_mut()
					&& let Some(callback) = options.preflight_result.as_mut()
				{
					callback(PromptDisposition::Handled);
				}
				return Ok(());
			}
			if let Some(updated_text) = dispatch.event.get("text").and_then(Value::as_str) {
				text = updated_text.to_string();
			}
			if let Some(updated_images) = dispatch.event.get("images")
				&& let Ok(parsed) = serde_json::from_value::<Vec<ImageContent>>(updated_images.clone())
			{
				images = parsed;
			}
		}
		let expanded = self.expand_text(&text, expand_templates);
		if self.is_streaming() {
			let Some(behavior) = options.as_ref().and_then(|options| options.streaming_behavior) else {
				return Err(
					"Agent is already processing. Specify streamingBehavior ('steer' or 'followUp') to queue the message."
						.to_string(),
				);
			};
			match behavior {
				StreamingBehavior::Steer => self.queue_steer(&expanded, &images),
				StreamingBehavior::FollowUp => self.queue_follow_up(&expanded, &images),
			}
			if let Some(options) = options.as_mut()
				&& let Some(callback) = options.preflight_result.as_mut()
			{
				callback(PromptDisposition::Queued);
			}
			return Ok(());
		}

		self.validate_model_and_auth().await?;

		if self.is_streaming() {
			let Some(behavior) = options.as_ref().and_then(|options| options.streaming_behavior) else {
				return Err(
					"Agent is already processing. Specify streamingBehavior ('steer' or 'followUp') to queue the message."
						.to_string(),
				);
			};
			match behavior {
				StreamingBehavior::Steer => self.queue_steer(&expanded, &images),
				StreamingBehavior::FollowUp => self.queue_follow_up(&expanded, &images),
			}
			if let Some(options) = options.as_mut()
				&& let Some(callback) = options.preflight_result.as_mut()
			{
				callback(PromptDisposition::Queued);
			}
			return Ok(());
		}

		{
			let mut inner = self.inner.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
			inner.is_streaming = true;
			inner.abort_requested = false;
		}
		self.record_selection();
		self.flush_pending_bash_messages();
		self.flush_pending_custom_messages();
		if let Some(options) = options.as_mut()
			&& let Some(callback) = options.preflight_result.as_mut()
		{
			callback(PromptDisposition::Started);
		}

		if let Some(last_message) = self.find_last_assistant_message() {
			let _ = self.check_compaction(&last_message, false).await;
		}
		if let Some(runner) = self.extension_runner()
			&& runner.has_handlers("before_agent_start")
		{
			let options_for_event = self.base_prompt_options();
			let system_prompt = build_system_prompt(options_for_event.clone());
			let event = if let Some(custom) = custom_start.as_ref() {
				json!({
					"type": "before_agent_start",
					"messageType": "custom",
					"message": custom,
					"systemPrompt": system_prompt,
					"systemPromptOptions": system_prompt_options_json(&options_for_event),
				})
			} else {
				json!({
					"type": "before_agent_start",
					"messageType": "user",
					"prompt": expanded,
					"images": images,
					"systemPrompt": system_prompt,
					"systemPromptOptions": system_prompt_options_json(&options_for_event),
				})
			};
			match runner.emit_event(&event).await {
				Ok(dispatch) => {
					let mut override_prompt: Option<String> = None;
					let mut custom_messages: Vec<Value> = Vec::new();
					for entry in dispatch.results {
						let Some(result) = entry.get("result") else { continue };
						if let Some(message) = result.get("message") {
							custom_messages.push(message.clone());
						}
						if let Some(prompt) = result.get("systemPrompt").and_then(Value::as_str) {
							override_prompt = Some(prompt.to_string());
						}
					}
					for message in custom_messages {
						let custom_type = message
							.get("customType")
							.and_then(Value::as_str)
							.unwrap_or("custom")
							.to_string();
						let content = message.get("content").cloned().unwrap_or_else(|| json!([]));
						let display = message.get("display").and_then(Value::as_bool).unwrap_or(true);
						let details = message.get("details").cloned().filter(|value| !value.is_null());
						let _ = self.append_custom_message_direct(&custom_type, content, display, details);
					}
					if let Some(prompt) = override_prompt {
						let mut inner = self.inner.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
						let mut options = inner
							.run_system_prompt_options
							.clone()
							.unwrap_or_else(|| inner.base_system_prompt_options.clone());
						options.force_system_prompt = Some(prompt);
						inner.run_system_prompt_options = Some(options);
					} else if let Some(system_prompt_options) = dispatch.event.get("systemPromptOptions")
						&& let Some(selected) = system_prompt_options.get("selectedTools").and_then(Value::as_array)
					{
						let names = selected
							.iter()
							.filter_map(Value::as_str)
							.map(str::to_string)
							.collect::<Vec<_>>();
						if names != self.get_active_tool_names() {
							self.set_active_tools_by_name(names);
						}
					}
				}
				Err(error) => runner.report_error(0, "before_agent_start", &error, None),
			}
		}
		let starting_messages = {
			let current_messages = self.agent.state().messages;
			let mut messages = Vec::new();
			if let Some(update) = self.prepare_prompt_and_tool_loadout(&current_messages) {
				messages.push(RustyMessage::System(update));
			}
			messages.push(Self::user_message(&expanded, &images));
			let next_turn = {
				let mut inner = self.inner.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
				std::mem::take(&mut inner.pending_next_turn_messages)
			};
			for custom in next_turn {
				if let Some(message) = crate::core::messages::convert_to_llm(&custom) {
					messages.push(message);
				}
			}
			messages
		};
		let mut result = self.agent.prompt_messages(starting_messages).await;
		if result.is_ok() {
			loop {
				if self.is_abort_requested() {
					self.finish_cancelled_retry();
					break;
				}
				let message = self
					.inner
					.lock()
					.unwrap_or_else(|poisoned| poisoned.into_inner())
					.last_assistant_message
					.take();
				let Some(message) = message else {
					if self.agent.has_queued_messages() {
						result = self.agent.continue_().await;
						if result.is_ok() {
							continue;
						}
					}
					break;
				};
				if self.is_abort_requested() {
					self.finish_cancelled_retry();
					break;
				}
				if self.is_retryable_error(&message) && self.prepare_retry(&message).await {
					if self.is_abort_requested() {
						self.finish_cancelled_retry();
						break;
					}
					result = self.agent.continue_().await;
					if result.is_ok() {
						continue;
					}
					break;
				}
				if self.is_abort_requested() {
					self.finish_cancelled_retry();
					break;
				}
				if message.stop_reason == StopReason::Error && self.retry_attempt() > 0 {
					let attempt = self.retry_attempt();
					let final_error = message.error_message.clone();
					self.inner
						.lock()
						.unwrap_or_else(|poisoned| poisoned.into_inner())
						.retry_attempt = 0;
					self.emit(AgentSessionEvent::AutoRetryEnd {
						success: false,
						attempt,
						final_error,
					});
				}
				if self.check_compaction(&message, true).await {
					if self.is_abort_requested() {
						break;
					}
					result = self.agent.continue_().await;
					if result.is_ok() {
						continue;
					}
					break;
				}
				if self.is_abort_requested() {
					break;
				}
				if self.agent.has_queued_messages() {
					result = self.agent.continue_().await;
					if result.is_ok() {
						continue;
					}
				}
				break;
			}
		}
		let outcome = match self.agent.state().messages.last() {
			Some(RustyMessage::Assistant(message)) => match message.stop_reason {
				StopReason::Aborted => "aborted",
				StopReason::Error => "error",
				_ => "completed",
			},
			_ => "completed",
		};
		let before_settle_continue = self.emit_agent_before_settle(outcome).await;
		if before_settle_continue && !self.is_abort_requested() {
			let state = self.agent.state();
			let messages = state.messages;
			let runnable_context = !messages.is_empty()
				&& !messages
					.iter()
					.all(|message| matches!(message, RustyMessage::System(_)))
				&& !matches!(messages.last(), Some(RustyMessage::Assistant(_)));
			if self.agent.has_queued_messages() || runnable_context {
				if result.is_ok() {
					result = self.agent.continue_().await;
				}
			} else if let Some(runner) = self.extension_runner() {
				runner.report_error(
					0,
					"agent_before_settle",
					"agent_before_settle requested continuation without runnable context",
					None,
				);
			}
		}
		let aborted = {
			let mut inner = self.inner.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
			inner.is_streaming = false;
			inner.run_system_prompt_options = None;
			let aborted = inner.abort_requested;
			inner.abort_requested = false;
			aborted
		};
		if aborted {
			self.finish_cancelled_retry();
		}
		self.flush_pending_bash_messages();
		self.flush_pending_custom_messages();
		if let Some(runner) = self.extension_runner()
			&& runner.has_handlers("agent_settled")
		{
			let event = json!({"type": "agent_settled", "aborted": aborted});
			if let Err(error) = runner.emit_event(&event).await {
				runner.report_error(0, "agent_settled", &error, None);
			}
		}
		self.emit(AgentSessionEvent::AgentSettled { aborted });
		result.map_err(|error| error.to_string())
	}

	async fn queue_user_input(
		&self,
		text: &str,
		images: Option<Vec<ImageContent>>,
		behavior: StreamingBehavior,
	) -> Result<QueuedInputDisposition, String> {
		let expanded = self.expand_text(text, true);
		let images = images.unwrap_or_default();
		match behavior {
			StreamingBehavior::Steer => self.queue_steer(&expanded, &images),
			StreamingBehavior::FollowUp => self.queue_follow_up(&expanded, &images),
		}
		Ok(QueuedInputDisposition::Queued)
	}

	pub async fn steer(
		&self,
		text: &str,
		images: Option<Vec<ImageContent>>,
		_options: Option<SteerOptions>,
	) -> Result<QueuedInputDisposition, String> {
		self.queue_user_input(text, images, StreamingBehavior::Steer).await
	}

	pub async fn follow_up(
		&self,
		text: &str,
		images: Option<Vec<ImageContent>>,
		_options: Option<SteerOptions>,
	) -> Result<QueuedInputDisposition, String> {
		self.queue_user_input(text, images, StreamingBehavior::FollowUp).await
	}

	pub(crate) fn user_message(text: &str, images: &[ImageContent]) -> RustyMessage {
		let mut blocks = vec![ContentBlock::text(text)];
		blocks.extend(images.iter().cloned().map(ContentBlock::Image));
		RustyMessage::User(UserMessage {
			role: "user".into(),
			content: MessageContent::Blocks(blocks),
			timestamp: now_ms(),
		})
	}

	fn queue_steer(&self, text: &str, images: &[ImageContent]) {
		self.agent.steer(Self::user_message(text, images));
		self.inner
			.lock()
			.unwrap_or_else(|poisoned| poisoned.into_inner())
			.steering_messages
			.push(text.to_string());
		self.emit_queue_update();
	}

	fn queue_follow_up(&self, text: &str, images: &[ImageContent]) {
		self.agent.follow_up(Self::user_message(text, images));
		self.inner
			.lock()
			.unwrap_or_else(|poisoned| poisoned.into_inner())
			.follow_up_messages
			.push(text.to_string());
		self.emit_queue_update();
	}

	pub async fn send_user_message(
		&self,
		content: UserMessageContent,
		options: Option<SendUserMessageOptions>,
	) -> Result<(), String> {
		let (text, images) = match content {
			UserMessageContent::Text(text) => (text, Vec::new()),
			UserMessageContent::Parts(parts) => {
				let mut text_parts = Vec::new();
				let mut images = Vec::new();
				for part in parts {
					match part {
						ContentBlock::Text(value) => text_parts.push(value.text),
						ContentBlock::Image(value) => images.push(value),
						_ => {}
					}
				}
				(text_parts.join("\n"), images)
			}
		};
		let options = options.unwrap_or_default();
		self.prompt(
			&text,
			Some(PromptOptions {
				expand_prompt_templates: Some(options.expand_prompt_templates.unwrap_or(false)),
				images,
				streaming_behavior: options.deliver_as,
				source: Some("extension".to_string()),
				preflight_result: None,
			}),
		)
		.await
	}

	pub async fn abort(&self) -> Result<(), String> {
		if self.is_streaming() {
			self.inner
				.lock()
				.unwrap_or_else(|poisoned| poisoned.into_inner())
				.abort_requested = true;
		}
		self.abort_retry();
		self.abort_compaction();
		self.abort_branch_summary();
		self.agent.abort();
		self.wait_for_idle().await;
		Ok(())
	}

	pub async fn wait_for_idle(&self) {
		loop {
			if self.is_idle() {
				return;
			}
			if self.is_streaming() {
				self.agent.wait_for_idle().await;
			} else {
				tokio::time::sleep(std::time::Duration::from_millis(10)).await;
			}
		}
	}

	// =========================================================================
	// Model and thinking management
	// =========================================================================

	fn persist_default_model(&self, model: &Model) {
		self.settings_manager
			.lock()
			.unwrap_or_else(|poisoned| poisoned.into_inner())
			.set_default_model_and_provider(&model.provider, &model.id);
	}

	fn add_persisted_default_to_non_empty_scope(&self, model: &Model) {
		let has_scope = {
			let inner = self.inner.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
			!inner.scoped_models.is_empty()
		};
		if !has_scope {
			return;
		}
		let exists = {
			let inner = self.inner.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
			inner
				.scoped_models
				.iter()
				.any(|scoped| models_are_equal(Some(&scoped.model), Some(model)))
		};
		if !exists {
			self.inner
				.lock()
				.unwrap_or_else(|poisoned| poisoned.into_inner())
				.scoped_models
				.push(ScopedModel {
					model: model.clone(),
					thinking_level: None,
				});
		}
		let mut settings = self
			.settings_manager
			.lock()
			.unwrap_or_else(|poisoned| poisoned.into_inner());
		let Some(enabled_models) = settings.get_enabled_models() else {
			return;
		};
		if enabled_models.is_empty() {
			return;
		}
		let reference = format!("{}/{}", model.provider, model.id);
		if enabled_models
			.iter()
			.any(|pattern| pattern.eq_ignore_ascii_case(&reference))
		{
			return;
		}
		let mut updated = enabled_models;
		updated.push(reference);
		settings.set_enabled_models(Some(updated));
	}

	fn get_thinking_level_for_model_switch(
		&self,
		target_model: Option<&Model>,
		explicit_level: Option<ModelThinkingLevel>,
	) -> ModelThinkingLevel {
		if let Some(level) = explicit_level {
			return level;
		}
		let settings = self
			.settings_manager
			.lock()
			.unwrap_or_else(|poisoned| poisoned.into_inner());
		if let Some(model) = target_model
			&& let Some(level) = settings.get_model_thinking_level(&model.provider, &model.id)
		{
			return level;
		}
		if let Some(level) = settings.get_default_thinking_level() {
			return level;
		}
		drop(settings);
		let current = self.agent.state().thinking_level;
		if current != ModelThinkingLevel::Off {
			current
		} else {
			DEFAULT_THINKING_LEVEL
		}
	}

	pub async fn set_model(&self, model: Model, options: Option<ModelMutationOptions>) -> Result<(), String> {
		self.set_model_impl(model, options, true).await
	}

	pub(crate) async fn set_model_without_extension_event(
		&self,
		model: Model,
		options: Option<ModelMutationOptions>,
	) -> Result<(), String> {
		self.set_model_impl(model, options, false).await
	}

	async fn set_model_impl(
		&self,
		model: Model,
		options: Option<ModelMutationOptions>,
		emit_extension_event: bool,
	) -> Result<(), String> {
		let previous_model = self.model();
		let configured = self.model_runtime.has_configured_auth(&model.provider)
			|| self
				.model_runtime
				.check_auth(&model.provider, None)
				.await
				.map(|check| check.is_some())
				.unwrap_or(false);
		if !configured {
			return Err(format!("No API key for {}/{}", model.provider, model.id));
		}
		let options = options.unwrap_or_default();
		let thinking_level = self.get_thinking_level_for_model_switch(Some(&model), None);
		self.agent.set_model(model.clone());
		self.session_manager
			.lock()
			.unwrap_or_else(|poisoned| poisoned.into_inner())
			.append_model_change(&model.provider, &model.id)?;
		if options.persist {
			self.persist_default_model(&model);
			self.add_persisted_default_to_non_empty_scope(&model);
		}
		self.apply_thinking_level(thinking_level, None, emit_extension_event);
		if emit_extension_event
			&& let Some(runner) = self.extension_runner()
			&& runner.has_handlers("model_select")
		{
			let event = json!({
				"type": "model_select",
				"model": model,
				"previousModel": previous_model,
				"source": "set",
			});
			if let Err(error) = runner.emit_event(&event).await {
				runner.report_error(0, "model_select", &error, None);
			}
		}
		Ok(())
	}

	fn next_cycle_index(current_index: isize, length: usize, direction: CycleDirection) -> Option<usize> {
		if length == 0 {
			return None;
		}
		if current_index == -1 {
			return Some(match direction {
				CycleDirection::Forward => 0,
				CycleDirection::Backward => length - 1,
			});
		}
		if length == 1 {
			return None;
		}
		let current = current_index as usize;
		Some(match direction {
			CycleDirection::Forward => (current + 1) % length,
			CycleDirection::Backward => (current + length - 1) % length,
		})
	}

	pub async fn cycle_model(
		&self,
		direction: CycleDirection,
		options: Option<ModelMutationOptions>,
	) -> Result<Option<ModelCycleResult>, String> {
		let options = options.unwrap_or_default();
		let current_model = self.model();
		let scoped_models = self.get_scoped_models();
		if !scoped_models.is_empty() {
			let available_ids: HashSet<(String, String)> = self
				.model_runtime
				.get_available_snapshot()
				.into_iter()
				.map(|model| (model.provider, model.id))
				.collect();
			let available: Vec<ScopedModel> = scoped_models
				.into_iter()
				.filter(|scoped| available_ids.contains(&(scoped.model.provider.clone(), scoped.model.id.clone())))
				.collect();
			let current_index = available
				.iter()
				.position(|scoped| models_are_equal(Some(&scoped.model), current_model.as_ref()))
				.map(|index| index as isize)
				.unwrap_or(-1);
			let Some(next_index) = Self::next_cycle_index(current_index, available.len(), direction) else {
				return Ok(None);
			};
			let next = available[next_index].clone();
			let thinking_level = self.get_thinking_level_for_model_switch(Some(&next.model), next.thinking_level);
			self.agent.set_model(next.model.clone());
			self.session_manager
				.lock()
				.unwrap_or_else(|poisoned| poisoned.into_inner())
				.append_model_change(&next.model.provider, &next.model.id)?;
			if options.persist {
				self.persist_default_model(&next.model);
				self.add_persisted_default_to_non_empty_scope(&next.model);
			}
			self.set_thinking_level(thinking_level, None);
			return Ok(Some(ModelCycleResult {
				model: next.model,
				thinking_level: self.thinking_level(),
				is_scoped: true,
			}));
		}
		let available = self.model_runtime.get_available_snapshot();
		let current_index = available
			.iter()
			.position(|model| models_are_equal(Some(model), current_model.as_ref()))
			.map(|index| index as isize)
			.unwrap_or(-1);
		let Some(next_index) = Self::next_cycle_index(current_index, available.len(), direction) else {
			return Ok(None);
		};
		let next_model = available[next_index].clone();
		let thinking_level = self.get_thinking_level_for_model_switch(Some(&next_model), None);
		self.agent.set_model(next_model.clone());
		self.session_manager
			.lock()
			.unwrap_or_else(|poisoned| poisoned.into_inner())
			.append_model_change(&next_model.provider, &next_model.id)?;
		if options.persist {
			self.persist_default_model(&next_model);
			self.add_persisted_default_to_non_empty_scope(&next_model);
		}
		self.set_thinking_level(thinking_level, None);
		Ok(Some(ModelCycleResult {
			model: next_model,
			thinking_level: self.thinking_level(),
			is_scoped: false,
		}))
	}

	pub fn set_thinking_level(&self, level: ModelThinkingLevel, options: Option<ModelMutationOptions>) {
		self.apply_thinking_level(level, options, true);
	}

	pub(crate) fn set_thinking_level_without_extension_event(
		&self,
		level: ModelThinkingLevel,
		options: Option<ModelMutationOptions>,
	) {
		self.apply_thinking_level(level, options, false);
	}

	fn apply_thinking_level(
		&self,
		level: ModelThinkingLevel,
		options: Option<ModelMutationOptions>,
		emit_extension_event: bool,
	) {
		let available = self.get_available_thinking_levels();
		let effective = if available.contains(&level) {
			level
		} else if let Some(model) = self.model() {
			clamp_thinking_level(&model, level)
		} else {
			ModelThinkingLevel::Off
		};
		let previous = self.agent.state().thinking_level;
		let changing = effective != previous;
		self.agent.set_thinking_level(effective);
		if options.unwrap_or_default().persist {
			self.settings_manager
				.lock()
				.unwrap_or_else(|poisoned| poisoned.into_inner())
				.set_default_thinking_level(level);
		}
		if changing {
			let _ = self
				.session_manager
				.lock()
				.unwrap_or_else(|poisoned| poisoned.into_inner())
				.append_thinking_level_change(thinking_level_name(effective));
			self.emit(AgentSessionEvent::ThinkingLevelChanged { level: effective });
			if emit_extension_event
				&& let Some(runner) = self.extension_runner()
				&& runner.has_handlers("thinking_level_select")
			{
				let event = json!({
					"type": "thinking_level_select",
					"level": thinking_level_name(effective),
					"previousLevel": thinking_level_name(previous),
				});
				if let Err(error) = runner.emit_event_blocking(&event) {
					runner.report_error(0, "thinking_level_select", &error, None);
				}
			}
		}
	}

	pub fn cycle_thinking_level(&self, options: Option<ModelMutationOptions>) -> Option<ModelThinkingLevel> {
		if !self.supports_thinking() {
			return None;
		}
		let levels = self.get_available_thinking_levels();
		if levels.is_empty() {
			return None;
		}
		let current = self.thinking_level();
		let current_index = levels.iter().position(|level| *level == current).unwrap_or(0);
		let next = levels[(current_index + 1) % levels.len()];
		self.set_thinking_level(next, options);
		Some(next)
	}

	pub fn get_available_thinking_levels(&self) -> Vec<ModelThinkingLevel> {
		match self.model() {
			Some(model) => get_supported_thinking_levels(&model),
			None => THINKING_LEVEL_OPTIONS.to_vec(),
		}
	}

	pub fn supports_thinking(&self) -> bool {
		self.model().is_some_and(|model| model.reasoning)
	}

	pub fn set_steering_mode(&self, mode: QueueMode) {
		self.agent.set_steering_mode(mode);
		self.settings_manager
			.lock()
			.unwrap_or_else(|poisoned| poisoned.into_inner())
			.set_steering_mode(mode);
	}

	pub fn set_follow_up_mode(&self, mode: QueueMode) {
		self.agent.set_follow_up_mode(mode);
		self.settings_manager
			.lock()
			.unwrap_or_else(|poisoned| poisoned.into_inner())
			.set_follow_up_mode(mode);
	}

	fn sync_queue_modes_from_settings(&self) {
		let (steering, follow_up) = {
			let settings = self
				.settings_manager
				.lock()
				.unwrap_or_else(|poisoned| poisoned.into_inner());
			(settings.get_steering_mode(), settings.get_follow_up_mode())
		};
		self.agent.set_steering_mode(steering);
		self.agent.set_follow_up_mode(follow_up);
	}

	// =========================================================================
	// Compaction
	// =========================================================================

	pub fn set_auto_compaction_enabled(&self, enabled: bool) {
		self.settings_manager
			.lock()
			.unwrap_or_else(|poisoned| poisoned.into_inner())
			.set_compaction_enabled(enabled);
	}

	pub fn auto_compaction_enabled(&self) -> bool {
		self.settings_manager
			.lock()
			.unwrap_or_else(|poisoned| poisoned.into_inner())
			.get_compaction_enabled()
	}

	async fn summarization_request_model(
		&self,
		selected_model: &Model,
		signal: Option<CancellationToken>,
	) -> Result<(Model, Option<ThinkingLevel>), String> {
		let session_level = self.thinking_level();
		let (model, level) = if is_virtual_model(selected_model) {
			let messages = self.agent.state().messages;
			let route = self
				.model_runtime
				.resolve_model(
					selected_model,
					&messages,
					ResolveModelOptions {
						reason: ModelRouteReason::Direct,
						thinking_level: session_level,
						cancel: signal,
						failed: None,
						state: None,
					},
				)
				.await?;
			(route.model, route.thinking_level)
		} else {
			(selected_model.clone(), session_level)
		};
		let thinking_level = match level {
			ModelThinkingLevel::Off => None,
			ModelThinkingLevel::Minimal => Some(ThinkingLevel::Minimal),
			ModelThinkingLevel::Low => Some(ThinkingLevel::Low),
			ModelThinkingLevel::Medium => Some(ThinkingLevel::Medium),
			ModelThinkingLevel::High => Some(ThinkingLevel::High),
			ModelThinkingLevel::Xhigh => Some(ThinkingLevel::Xhigh),
			ModelThinkingLevel::Max => Some(ThinkingLevel::Max),
		};
		Ok((model, thinking_level))
	}

	async fn emit_session_before_compact(
		&self,
		preparation: &crate::core::compaction::CompactionPreparation,
		branch_entries: &[SessionEntry],
		custom_instructions: Option<&str>,
		reason: CompactionReason,
		will_retry: bool,
	) -> Result<(bool, Option<CompactionResult>), String> {
		let Some(runner) = self.extension_runner() else {
			return Ok((false, None));
		};
		if !runner.has_handlers("session_before_compact") {
			return Ok((false, None));
		}
		let messages = |messages: &[AgentMessage]| serde_json::to_value(messages).unwrap_or(Value::Array(Vec::new()));
		let file_ops = &preparation.file_ops;
		let event = json!({
			"type": "session_before_compact",
			"preparation": {
				"firstKeptEntryId": preparation.first_kept_entry_id,
				"messagesToSummarize": messages(&preparation.messages_to_summarize),
				"turnPrefixMessages": messages(&preparation.turn_prefix_messages),
				"isSplitTurn": preparation.is_split_turn,
				"tokensBefore": preparation.tokens_before,
				"previousSummary": preparation.previous_summary,
				"fileOps": {
					"read": file_ops.read.iter().cloned().collect::<Vec<_>>(),
					"written": file_ops.written.iter().cloned().collect::<Vec<_>>(),
					"edited": file_ops.edited.iter().cloned().collect::<Vec<_>>(),
				},
				"settings": {
					"enabled": preparation.settings.enabled,
					"reserveTokens": preparation.settings.reserve_tokens,
					"keepRecentTokens": preparation.settings.keep_recent_tokens,
				},
			},
			"branchEntries": branch_entries,
			"customInstructions": custom_instructions,
			"reason": reason.as_str(),
			"willRetry": will_retry,
			"signal": {"aborted": false},
		});
		let dispatch = runner.emit_event(&event).await.map_err(|error| error.to_string())?;
		for entry in dispatch.results {
			let Some(result) = entry.get("result") else { continue };
			if result.get("cancel").and_then(Value::as_bool) == Some(true) {
				return Ok((true, None));
			}
			if let Some(compaction) = result.get("compaction").and_then(Value::as_object) {
				let summary = compaction
					.get("summary")
					.and_then(Value::as_str)
					.unwrap_or("")
					.to_string();
				let first_kept_entry_id = compaction
					.get("firstKeptEntryId")
					.and_then(Value::as_str)
					.unwrap_or(&preparation.first_kept_entry_id)
					.to_string();
				let tokens_before = compaction
					.get("tokensBefore")
					.and_then(Value::as_f64)
					.unwrap_or(preparation.tokens_before);
				let usage = compaction
					.get("usage")
					.cloned()
					.and_then(|value| serde_json::from_value(value).ok());
				let details = compaction.get("details").cloned();
				return Ok((
					false,
					Some(CompactionResult {
						summary,
						first_kept_entry_id,
						tokens_before,
						estimated_tokens_after: compaction.get("estimatedTokensAfter").and_then(Value::as_f64),
						usage,
						details,
					}),
				));
			}
		}
		Ok((false, None))
	}

	async fn emit_session_compact(
		&self,
		entry_id: &str,
		from_extension: bool,
		reason: CompactionReason,
		will_retry: bool,
	) {
		let Some(runner) = self.extension_runner() else {
			return;
		};
		if !runner.has_handlers("session_compact") {
			return;
		}
		let entry = self
			.session_manager
			.lock()
			.unwrap_or_else(|poisoned| poisoned.into_inner())
			.get_entry(entry_id)
			.cloned()
			.map(Value::Object)
			.unwrap_or(Value::Null);
		let event = json!({
			"type": "session_compact",
			"compactionEntry": entry,
			"fromExtension": from_extension,
			"reason": reason.as_str(),
			"willRetry": will_retry,
		});
		if let Err(error) = runner.emit_event(&event).await {
			runner.report_error(0, "session_compact", &error, None);
		}
	}

	async fn emit_session_compact_failed(
		&self,
		reason: CompactionReason,
		error_message: Option<&str>,
		aborted: bool,
		will_retry: bool,
		from_extension: bool,
	) {
		let Some(runner) = self.extension_runner() else {
			return;
		};
		if !runner.has_handlers("session_compact_failed") {
			return;
		}
		let event = json!({
			"type": "session_compact_failed",
			"reason": reason.as_str(),
			"errorMessage": error_message,
			"aborted": aborted,
			"willRetry": will_retry,
			"fromExtension": from_extension,
		});
		if let Err(error) = runner.emit_event(&event).await {
			runner.report_error(0, "session_compact_failed", &error, None);
		}
	}

	pub async fn compact(&self, custom_instructions: Option<&str>) -> Result<CompactionResult, String> {
		let _ = self.abort().await;
		let cancel = CancellationToken::new();
		{
			let mut inner = self.inner.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
			inner.compaction_cancel = Some(cancel.clone());
		}
		self.emit(AgentSessionEvent::CompactionStart {
			reason: CompactionReason::Manual,
		});
		let outcome = self.compact_inner(custom_instructions, &cancel).await;
		match outcome {
			Ok(mut result) => {
				let estimated_after = {
					let projection = self
						.session_manager
						.lock()
						.unwrap_or_else(|poisoned| poisoned.into_inner())
						.build_session_projection();
					projection.messages.iter().map(estimate_tokens).sum::<f64>()
				};
				result.estimated_tokens_after = Some(estimated_after);
				self.refresh_context();
				{
					let mut inner = self.inner.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
					inner.compaction_cancel = None;
				}
				self.emit(AgentSessionEvent::CompactionEnd {
					reason: CompactionReason::Manual,
					result: Some(result.clone()),
					aborted: false,
					will_retry: false,
					error_message: None,
				});
				Ok(result)
			}
			Err(error) => {
				let aborted = cancel.is_cancelled();
				let error_message = if aborted {
					None
				} else {
					Some(format!("Compaction failed: {error}"))
				};
				{
					let mut inner = self.inner.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
					inner.compaction_cancel = None;
				}
				self.emit_session_compact_failed(
					CompactionReason::Manual,
					error_message.as_deref(),
					aborted,
					false,
					false,
				)
				.await;
				self.emit(AgentSessionEvent::CompactionEnd {
					reason: CompactionReason::Manual,
					result: None,
					aborted,
					will_retry: false,
					error_message,
				});
				Err(error)
			}
		}
	}

	async fn compact_inner(
		&self,
		custom_instructions: Option<&str>,
		cancel: &CancellationToken,
	) -> Result<CompactionResult, String> {
		let model = self.model().ok_or_else(format_no_model_selected_message)?;
		let settings = self
			.settings_manager
			.lock()
			.unwrap_or_else(|poisoned| poisoned.into_inner())
			.get_compaction_settings(Some((&model.provider, &model.id)))
			.map_err(|error| error.to_string())?;
		let settings = compaction_settings_from(settings);
		let path_entries = self
			.session_manager
			.lock()
			.unwrap_or_else(|poisoned| poisoned.into_inner())
			.get_branch(None);
		let Some(preparation) = prepare_compaction(&path_entries, &settings) else {
			let last_type = path_entries
				.last()
				.and_then(|entry| entry.get("type").and_then(Value::as_str));
			if last_type == Some("compaction") {
				return Err("Already compacted".to_string());
			}
			return Err("Nothing to compact (session too small)".to_string());
		};
		let (cancelled, extension_compaction) = self
			.emit_session_before_compact(
				&preparation,
				&path_entries,
				custom_instructions,
				CompactionReason::Manual,
				false,
			)
			.await?;
		if cancelled {
			return Err("Compaction cancelled".to_string());
		}
		let from_extension = extension_compaction.is_some();
		let result = if let Some(result) = extension_compaction {
			result
		} else {
			let stream_fn = runtime_stream_fn(Arc::clone(&self.model_runtime));
			let (summary_model, thinking_level) =
				self.summarization_request_model(&model, Some(cancel.clone())).await?;
			let summary_options = SummaryOptions {
				api_key: None,
				headers: None,
				cancel: Some(cancel.clone()),
				custom_instructions,
				previous_summary: None,
				thinking_level,
				env: None,
				session_id: None,
				clients: SummarizationClients {
					models: None,
					stream_fn: Some(stream_fn.as_ref()),
					retry: None,
					callbacks: None,
				},
			};
			compact_messages(&preparation, &summary_model, summary_options)
				.await
				.map_err(|error| error.to_string())?
		};
		if cancel.is_cancelled() {
			return Err("Compaction cancelled".to_string());
		}
		let usage_value = result.usage.clone().and_then(|usage| serde_json::to_value(usage).ok());
		let entry_id = self
			.session_manager
			.lock()
			.unwrap_or_else(|poisoned| poisoned.into_inner())
			.append_compaction(
				&result.summary,
				Some(&result.first_kept_entry_id),
				result.tokens_before,
				result.details.clone(),
				Some(from_extension),
				usage_value,
			)?;
		self.emit_session_compact(&entry_id, from_extension, CompactionReason::Manual, false)
			.await;
		Ok(result)
	}

	pub fn abort_compaction(&self) {
		let inner = self.inner.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
		if let Some(token) = &inner.compaction_cancel {
			token.cancel();
		}
		if let Some(token) = &inner.auto_compaction_cancel {
			token.cancel();
		}
	}

	pub fn abort_branch_summary(&self) {
		let inner = self.inner.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
		if let Some(token) = &inner.branch_summary_cancel {
			token.cancel();
		}
	}

	// =========================================================================
	// Reload (resource loader/system prompt)
	// =========================================================================

	pub async fn reload(&self, options: Option<ReloadOptions>) -> Result<(), String> {
		let old_runner = self.extension_runner();
		let ui_host = old_runner.as_ref().and_then(|runner| runner.ui_host());
		let old_tool_names = old_runner
			.as_ref()
			.map(|runner| {
				runner
					.snapshot()
					.tools
					.into_iter()
					.map(|tool| tool.name)
					.collect::<Vec<_>>()
			})
			.unwrap_or_default();
		if let Some(runner) = &old_runner {
			if runner.has_handlers("session_shutdown") {
				let _ = runner
					.emit_event(&json!({"type": "session_shutdown", "reason": "reload"}))
					.await;
			}
			runner.set_actions_host(None);
		}
		self.settings_manager
			.lock()
			.unwrap_or_else(|poisoned| poisoned.into_inner())
			.reload();
		self.sync_queue_modes_from_settings();
		let placeholder = DefaultResourceLoader::new(DefaultResourceLoaderOptions::default());
		let mut loader = {
			let mut guard = self
				.resource_loader
				.lock()
				.unwrap_or_else(|poisoned| poisoned.into_inner());
			std::mem::replace(&mut *guard, placeholder)
		};
		loader.reload().await;
		let extensions_result = loader.get_extensions();
		let new_runner = extensions_result.runtime.clone();
		{
			let mut guard = self
				.resource_loader
				.lock()
				.unwrap_or_else(|poisoned| poisoned.into_inner());
			*guard = loader;
		}
		if let Some(runner) = &new_runner
			&& let Some(ui_host) = ui_host
		{
			runner.set_ui_host(Some(ui_host));
		}
		if let Ok(mut slot) = self.extension_runner_slot.lock() {
			*slot = new_runner.clone();
		}
		{
			let mut inner = self.inner.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
			inner.extension_runner = new_runner.clone();
			for name in old_tool_names {
				inner.tool_registry.remove(&name);
			}
			if let Some(runner) = &new_runner {
				let infos = runner.tools();
				let definitions = runner.build_tool_definitions();
				for (info, definition) in infos.into_iter().zip(definitions) {
					inner.tool_registry.insert(
						definition.name.clone(),
						ToolEntry {
							definition,
							source_info: info.source_info.clone(),
						},
					);
				}
				for tool in runner.tools() {
					let exposure_default_active =
						matches!(tool.exposure.as_deref(), None | Some("direct") | Some("model-only"));
					let default_active = tool.default_active.unwrap_or(exposure_default_active);
					if default_active
						&& !inner.active_tool_names.contains(&tool.name)
						&& is_tool_allowed(&inner.allowed_tool_names, &inner.excluded_tool_names, &tool.name)
					{
						inner.active_tool_names.push(tool.name.clone());
					}
				}
			}
			let active = inner.active_tool_names.clone();
			apply_tool_loadout(&mut inner, &self.agent, &active);
			rebuild_base_system_prompt(&mut inner, &self.resource_loader, &self.agent);
		}
		self.install_extension_host();
		if let Some(options) = options
			&& let Some(callback) = options.before_session_start
		{
			let mut callback = callback;
			(callback)();
		}
		if let Some(runner) = &new_runner {
			if runner.has_handlers("session_start") {
				let _ = runner
					.emit_event(&json!({"type": "session_start", "reason": "reload"}))
					.await;
			}
			if runner.has_handlers("resources_discover") {
				let resources = runner.discover_resources(&self.cwd(), "reload").await;
				if !resources.is_empty() {
					let _ = self.apply_discovered_resources(resources);
				}
			}
		}
		Ok(())
	}

	// =========================================================================
	// Retry API
	// =========================================================================

	pub fn abort_retry(&self) {
		let inner = self.inner.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
		if let Some(token) = &inner.retry_cancel {
			token.cancel();
		}
	}

	pub fn is_retrying(&self) -> bool {
		self.inner
			.lock()
			.unwrap_or_else(|poisoned| poisoned.into_inner())
			.retry_cancel
			.is_some()
	}

	pub fn auto_retry_enabled(&self) -> bool {
		self.settings_manager
			.lock()
			.unwrap_or_else(|poisoned| poisoned.into_inner())
			.get_retry_enabled()
	}

	pub fn set_auto_retry_enabled(&self, enabled: bool) {
		self.settings_manager
			.lock()
			.unwrap_or_else(|poisoned| poisoned.into_inner())
			.set_retry_enabled(enabled);
	}

	// =========================================================================
	// Bash execution
	// =========================================================================

	#[allow(clippy::type_complexity)] // Public callback type mirrors the reference executeBash onChunk parameter.
	pub fn execute_bash(
		&self,
		command: &str,
		on_chunk: Option<Box<dyn FnMut(&str) + Send>>,
		options: Option<ExecuteBashOptions>,
	) -> Result<BashResult, String> {
		let options = options.unwrap_or_default();
		if let Some(runner) = self.extension_runner()
			&& runner.has_handlers("user_bash")
		{
			let event = json!({
				"type": "user_bash",
				"command": command,
				"excludeFromContext": options.exclude_from_context,
				"cwd": self.cwd(),
			});
			match runner.emit_event_blocking(&event) {
				Ok(dispatch) => {
					for entry in dispatch.results {
						if let Some(result) = entry.get("result").and_then(|result| result.get("result")) {
							let bash_result = BashResult {
								output: result.get("output").and_then(Value::as_str).unwrap_or("").to_string(),
								exit_code: result.get("exitCode").and_then(Value::as_i64).map(|code| code as i32),
								cancelled: result.get("cancelled").and_then(Value::as_bool).unwrap_or(false),
								truncated: result.get("truncated").and_then(Value::as_bool).unwrap_or(false),
								full_output_path: result
									.get("fullOutputPath")
									.and_then(Value::as_str)
									.map(str::to_string),
								full_output_error: result
									.get("fullOutputError")
									.and_then(Value::as_str)
									.map(str::to_string),
							};
							self.record_bash_result(
								command,
								bash_result.clone(),
								Some(BashRecordOptions {
									exclude_from_context: options.exclude_from_context,
								}),
							);
							return Ok(bash_result);
						}
					}
				}
				Err(error) => runner.report_error(0, "user_bash", &error, None),
			}
		}
		let prefix = self
			.settings_manager
			.lock()
			.unwrap_or_else(|poisoned| poisoned.into_inner())
			.get_shell_command_prefix();
		let resolved_command = match prefix {
			Some(prefix) if !prefix.is_empty() => format!("{prefix}\n{command}"),
			_ => command.to_string(),
		};
		let cancel = CancellationToken::new();
		self.inner
			.lock()
			.unwrap_or_else(|poisoned| poisoned.into_inner())
			.bash_cancels
			.push(cancel.clone());
		let listeners = Arc::clone(&self.listeners);
		let event_id = options.id.clone();
		let mut chunk_callback = on_chunk;
		let mut combined = |delta: &str| {
			if let Some(callback) = chunk_callback.as_mut() {
				callback(delta);
			}
			emit_listeners(
				&listeners,
				AgentSessionEvent::BashExecutionUpdate {
					id: event_id.clone(),
					delta: delta.to_string(),
				},
			);
		};
		let shell_path = self
			.settings_manager
			.lock()
			.unwrap_or_else(|poisoned| poisoned.into_inner())
			.get_shell_path();
		let local = ConfiguredLocalBashOperations { shell_path };
		let result = match &options.operations {
			Some(operations) => {
				let ops: &dyn BashOperations = operations.as_ref();
				execute_bash_with_operations(
					&resolved_command,
					self.session_manager
						.lock()
						.unwrap_or_else(|poisoned| poisoned.into_inner())
						.get_cwd(),
					ops,
					&cancel,
					Some(&mut combined),
				)
			}
			None => execute_bash_with_operations(
				&resolved_command,
				self.session_manager
					.lock()
					.unwrap_or_else(|poisoned| poisoned.into_inner())
					.get_cwd(),
				&local,
				&cancel,
				Some(&mut combined),
			),
		};
		let mut inner = self.inner.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
		inner
			.bash_cancels
			.retain(|existing| !existing.is_cancelled() && *existing != cancel);
		drop(inner);
		let result = result?;
		self.record_bash_result(
			command,
			result.clone(),
			Some(BashRecordOptions {
				exclude_from_context: options.exclude_from_context,
			}),
		);
		Ok(result)
	}

	pub fn record_bash_result(&self, command: &str, result: BashResult, options: Option<BashRecordOptions>) {
		let exclude_from_context = options.unwrap_or_default().exclude_from_context;
		let mut message = Map::new();
		message.insert("role".to_string(), Value::String("bashExecution".to_string()));
		message.insert("command".to_string(), Value::String(command.to_string()));
		message.insert("output".to_string(), Value::String(result.output));
		if let Some(exit_code) = result.exit_code {
			message.insert("exitCode".to_string(), Value::from(exit_code));
		}
		message.insert("cancelled".to_string(), Value::Bool(result.cancelled));
		message.insert("truncated".to_string(), Value::Bool(result.truncated));
		if let Some(path) = result.full_output_path {
			message.insert("fullOutputPath".to_string(), Value::String(path));
		}
		if let Some(error) = result.full_output_error {
			message.insert("fullOutputError".to_string(), Value::String(error));
		}
		message.insert("timestamp".to_string(), Value::from(now_ms()));
		message.insert("excludeFromContext".to_string(), Value::Bool(exclude_from_context));
		let value = Value::Object(message);
		let streaming = self
			.inner
			.lock()
			.unwrap_or_else(|poisoned| poisoned.into_inner())
			.is_streaming;
		if streaming {
			self.inner
				.lock()
				.unwrap_or_else(|poisoned| poisoned.into_inner())
				.pending_bash_messages
				.push(value);
		} else {
			let _ = self
				.session_manager
				.lock()
				.unwrap_or_else(|poisoned| poisoned.into_inner())
				.append_message(value);
			self.refresh_context();
		}
	}

	pub fn abort_bash(&self) {
		let tokens: Vec<CancellationToken> = self
			.inner
			.lock()
			.unwrap_or_else(|poisoned| poisoned.into_inner())
			.bash_cancels
			.clone();
		for token in tokens {
			token.cancel();
		}
	}

	pub fn is_bash_running(&self) -> bool {
		!self
			.inner
			.lock()
			.unwrap_or_else(|poisoned| poisoned.into_inner())
			.bash_cancels
			.is_empty()
	}

	pub fn has_pending_bash_messages(&self) -> bool {
		!self
			.inner
			.lock()
			.unwrap_or_else(|poisoned| poisoned.into_inner())
			.pending_bash_messages
			.is_empty()
	}

	// =========================================================================
	// Session naming and tree navigation
	// =========================================================================

	pub fn set_session_name(&self, name: &str) {
		self.set_session_name_direct(name);
		if let Some(runner) = self.extension_runner()
			&& runner.has_handlers("session_info_changed")
		{
			let event = json!({
				"type": "session_info_changed",
				"name": self.session_name(),
			});
			if let Err(error) = runner.emit_event_blocking(&event) {
				runner.report_error(0, "session_info_changed", &error, None);
			}
		}
	}

	pub(crate) fn set_session_name_direct(&self, name: &str) {
		let mut manager = self
			.session_manager
			.lock()
			.unwrap_or_else(|poisoned| poisoned.into_inner());
		let _ = manager.append_session_info(Some(name));
		let resolved = manager.get_session_name();
		drop(manager);
		self.emit(AgentSessionEvent::SessionInfoChanged { name: resolved });
	}

	pub async fn navigate_tree(
		&self,
		target_id: &str,
		options: Option<NavigateTreeOptions>,
	) -> Result<NavigateTreeResult, String> {
		if self.is_streaming() || self.is_compacting() {
			return Err("Wait for the current response to finish before navigating the session tree.".to_string());
		}
		let mut options = options.unwrap_or_default();
		let old_leaf_id = self
			.session_manager
			.lock()
			.unwrap_or_else(|poisoned| poisoned.into_inner())
			.get_leaf_id()
			.map(str::to_string);
		let target_entry = self
			.session_manager
			.lock()
			.unwrap_or_else(|poisoned| poisoned.into_inner())
			.get_entry(target_id)
			.cloned()
			.ok_or_else(|| format!("Entry {target_id} not found"))?;
		let target = resolve_tree_navigation_target(&target_entry);
		let new_leaf_id = target.new_leaf_id.clone();
		let editor_text = target.editor_text.clone();
		if old_leaf_id.as_deref() == Some(target_id) && new_leaf_id.as_deref() == Some(target_id) {
			return Ok(NavigateTreeResult {
				editor_text,
				cancelled: false,
				aborted: None,
				summary_entry: None,
			});
		}
		let model = if options.summarize {
			Some(
				self.model()
					.ok_or_else(|| "No model available for summarization".to_string())?,
			)
		} else {
			None
		};
		let collect = {
			let manager = self
				.session_manager
				.lock()
				.unwrap_or_else(|poisoned| poisoned.into_inner());
			collect_entries_for_branch_summary(&manager, old_leaf_id.as_deref(), new_leaf_id.as_deref())
		};
		let cancel = CancellationToken::new();
		let mut extension_summary: Option<(String, Option<Value>, Option<Value>)> = None;
		{
			let mut inner = self.inner.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
			inner.branch_summary_cancel = Some(cancel.clone());
		}
		if let Some(runner) = self.extension_runner()
			&& runner.has_handlers("session_before_tree")
		{
			let preparation = json!({
				"targetId": target_id,
				"oldLeafId": old_leaf_id,
				"commonAncestorId": collect.common_ancestor_id,
				"entriesToSummarize": collect.entries,
				"userWantsSummary": options.summarize,
				"customInstructions": options.custom_instructions,
				"replaceInstructions": options.replace_instructions,
				"label": options.label,
				"signal": {"aborted": false},
			});
			let event = json!({
				"type": "session_before_tree",
				"preparation": preparation,
				"signal": {"aborted": false},
			});
			match runner.emit_event(&event).await {
				Ok(dispatch) => {
					for entry in dispatch.results {
						let Some(result) = entry.get("result") else { continue };
						if result.get("cancel").and_then(Value::as_bool) == Some(true) {
							self.inner
								.lock()
								.unwrap_or_else(|poisoned| poisoned.into_inner())
								.branch_summary_cancel = None;
							return Ok(NavigateTreeResult {
								editor_text,
								cancelled: true,
								aborted: None,
								summary_entry: None,
							});
						}
						if let Some(summary) = result.get("summary").and_then(Value::as_object)
							&& let Some(text) = summary.get("summary").and_then(Value::as_str)
						{
							extension_summary = Some((
								text.to_string(),
								summary.get("details").cloned().filter(|value| !value.is_null()),
								summary.get("usage").cloned().filter(|value| !value.is_null()),
							));
						}
						if let Some(value) = result.get("customInstructions").and_then(Value::as_str) {
							options.custom_instructions = Some(value.to_string());
						}
						if let Some(value) = result.get("replaceInstructions").and_then(Value::as_bool) {
							options.replace_instructions = value;
						}
						if let Some(value) = result.get("label") {
							if value.is_null() {
								options.label = None;
							} else if let Some(label) = value.as_str() {
								options.label = Some(label.to_string());
							}
						}
					}
				}
				Err(error) => runner.report_error(0, "session_before_tree", &error, None),
			}
		}
		let outcome = async {
			let mut summary_text: Option<String> = None;
			let mut summary_details: Option<Value> = None;
			let mut summary_usage: Option<Value> = None;
			let mut from_extension = false;
			if let Some((text, details, usage)) = extension_summary.take() {
				if options.summarize {
					summary_text = Some(text);
					summary_details = details;
					summary_usage = usage;
					from_extension = true;
				}
			} else if options.summarize
				&& !collect.entries.is_empty()
				&& let Some(model) = &model
			{
				let branch_settings = self
					.settings_manager
					.lock()
					.unwrap_or_else(|poisoned| poisoned.into_inner())
					.get_branch_summary_settings();
				let stream_fn = runtime_stream_fn(Arc::clone(&self.model_runtime));
				let (summary_model, thinking_level) =
					self.summarization_request_model(model, Some(cancel.clone())).await?;
				let mut summary_options = GenerateBranchSummaryOptions::new(&summary_model);
				summary_options.cancel = Some(cancel.clone());
				summary_options.custom_instructions = options.custom_instructions.as_deref();
				summary_options.replace_instructions = options.replace_instructions;
				summary_options.reserve_tokens = branch_settings.reserve_tokens as f64;
				summary_options.stream_fn = Some(stream_fn.as_ref());
				summary_options.thinking_level = thinking_level;
				let result: BranchSummaryResult = generate_branch_summary(&collect.entries, summary_options).await;
				if result.aborted == Some(true) || cancel.is_cancelled() {
					return Ok(NavigateTreeResult {
						editor_text,
						cancelled: true,
						aborted: Some(true),
						summary_entry: None,
					});
				}
				if let Some(error) = result.error {
					return Err(error);
				}
				summary_text = result.summary;
				summary_usage = result.usage.and_then(|usage| serde_json::to_value(usage).ok());
				summary_details = Some(json!({
					"readFiles": result.read_files.unwrap_or_default(),
					"modifiedFiles": result.modified_files.unwrap_or_default(),
				}));
				let _ = from_extension;
				from_extension = false;
			}
			let mut summary_entry: Option<SessionEntry> = None;
			{
				let mut manager = self
					.session_manager
					.lock()
					.unwrap_or_else(|poisoned| poisoned.into_inner());
				if let Some(text) = summary_text {
					let summary_id = manager.branch_with_summary(
						new_leaf_id.as_deref(),
						&text,
						summary_details,
						Some(from_extension),
						summary_usage,
					)?;
					summary_entry = manager.get_entry(&summary_id).cloned();
					if let Some(label) = options.label.as_deref() {
						let _ = manager.append_label_change(&summary_id, Some(label));
					}
				} else if new_leaf_id.is_none() {
					manager.reset_leaf();
					if let Some(label) = options.label.as_deref() {
						let _ = manager.append_label_change(target_id, Some(label));
					}
				} else {
					manager.branch(new_leaf_id.as_deref().unwrap_or_default())?;
					if let Some(label) = options.label.as_deref() {
						let _ = manager.append_label_change(target_id, Some(label));
					}
				}
			}
			self.refresh_context();
			{
				let mut inner = self.inner.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
				let modifiers = inner.default_tool_modifiers.clone();
				restore_tools_from_transcript(&mut inner, &self.agent, &self.session_manager, &self.resource_loader);
				let _ = modifiers;
			}
			if let Some(runner) = self.extension_runner()
				&& runner.has_handlers("session_tree")
			{
				let event = json!({
					"type": "session_tree",
					"newLeafId": self.session_manager.lock().unwrap_or_else(|poisoned| poisoned.into_inner()).get_leaf_id(),
					"oldLeafId": old_leaf_id,
					"summaryEntry": summary_entry,
					"fromExtension": from_extension.then_some(true),
				});
				if let Err(error) = runner.emit_event(&event).await {
					runner.report_error(0, "session_tree", &error, None);
				}
			}
			Ok(NavigateTreeResult {
				editor_text,
				cancelled: false,
				aborted: None,
				summary_entry,
			})
		}
		.await;
		{
			let mut inner = self.inner.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
			inner.branch_summary_cancel = None;
		}
		outcome
	}

	// =========================================================================
	// Stats, context usage, export, utilities
	// =========================================================================

	pub fn get_user_messages_for_forking(&self) -> Vec<ForkableUserMessage> {
		let entries = self
			.session_manager
			.lock()
			.unwrap_or_else(|poisoned| poisoned.into_inner())
			.get_entries();
		let mut result = Vec::new();
		for entry in entries {
			if entry.get("type").and_then(Value::as_str) != Some("message") {
				continue;
			}
			let Some(message) = entry.get("message").and_then(Value::as_object) else {
				continue;
			};
			if message.get("role").and_then(Value::as_str) != Some("user") {
				continue;
			}
			let text = message
				.get("content")
				.map(|value| content_text_value(value, ""))
				.unwrap_or_default();
			if !text.is_empty() {
				result.push(ForkableUserMessage {
					entry_id: entry.get("id").and_then(Value::as_str).unwrap_or("").to_string(),
					text,
				});
			}
		}
		result
	}

	pub fn get_session_stats(&self) -> SessionStats {
		let (session_file, session_id, entries) = {
			let manager = self
				.session_manager
				.lock()
				.unwrap_or_else(|poisoned| poisoned.into_inner());
			(
				manager
					.get_session_file()
					.map(|path| path.to_string_lossy().into_owned()),
				manager.get_session_id().to_string(),
				manager.get_entries(),
			)
		};
		let mut user_messages = 0usize;
		let mut assistant_messages = 0usize;
		let mut tool_results = 0usize;
		let mut total_messages = 0usize;
		let mut tool_calls = 0usize;
		let mut totals: UsageTotals = create_usage_totals();
		for entry in &entries {
			let entry_type = entry.get("type").and_then(Value::as_str).unwrap_or("");
			let usage_entry = (entry_type == "usage" || entry_type == "branch_summary" || entry_type == "compaction")
				.then(|| entry.get("usage").cloned())
				.flatten();
			if let Some(usage_value) = usage_entry
				&& let Ok(usage) = serde_json::from_value::<Usage>(usage_value)
			{
				add_usage_to_totals(&mut totals, &usage);
			}
			if entry_type != "message" {
				continue;
			}
			total_messages += 1;
			let Some(message_value) = entry.get("message") else {
				continue;
			};
			let Some(message) = AgentMessage::from_json(message_value) else {
				continue;
			};
			match message {
				AgentMessage::User(_) => user_messages += 1,
				AgentMessage::ToolResult(result) => {
					tool_results += 1;
					if let Some(usage) = &result.usage {
						add_usage_to_totals(&mut totals, usage);
					}
				}
				AgentMessage::Assistant(assistant) => {
					assistant_messages += 1;
					tool_calls += assistant
						.content
						.iter()
						.filter(|block| matches!(block, ContentBlock::ToolCall(_)))
						.count();
					add_usage_to_totals(&mut totals, &assistant.usage);
				}
				_ => {}
			}
		}
		SessionStats {
			session_file,
			session_id,
			user_messages,
			assistant_messages,
			tool_calls,
			tool_results,
			total_messages,
			tokens: TokenTotals {
				input: totals.input,
				output: totals.output,
				cache_read: totals.cache_read,
				cache_write: totals.cache_write,
				total: totals.input + totals.output + totals.cache_read + totals.cache_write,
			},
			cost: totals.cost,
			context_usage: self.get_context_usage(),
		}
	}

	fn limits_model(&self) -> Option<Model> {
		self.routed_model().map(|routed| routed.model).or_else(|| self.model())
	}

	pub fn get_context_usage(&self) -> Option<ContextUsage> {
		let model = self.limits_model()?;
		let context_window = model.context_window;
		if context_window <= 0.0 {
			return None;
		}
		let (projection, branch) = {
			let manager = self
				.session_manager
				.lock()
				.unwrap_or_else(|poisoned| poisoned.into_inner());
			(manager.build_session_projection(), manager.get_branch(None))
		};
		if let Some(latest_compaction) = get_latest_compaction_entry(&branch) {
			let latest_compaction_id = latest_compaction.get("id").and_then(Value::as_str).unwrap_or("");
			let projected_assistants: HashSet<String> = projection
				.entries
				.iter()
				.filter(|entry| {
					entry.messages.iter().any(|message| match message {
						AgentMessage::Assistant(assistant) => {
							!matches!(assistant.stop_reason, StopReason::Aborted | StopReason::Error)
								&& calculate_context_tokens(&assistant.usage) > 0.0
						}
						_ => false,
					})
				})
				.filter_map(|entry| entry.source_entry.get("id").and_then(Value::as_str).map(str::to_string))
				.collect();
			let compaction_index = branch
				.iter()
				.position(|entry| entry.get("id").and_then(Value::as_str) == Some(latest_compaction_id))
				.unwrap_or(0);
			let has_post_compaction_usage = branch.iter().skip(compaction_index + 1).any(|entry| {
				entry
					.get("id")
					.and_then(Value::as_str)
					.is_some_and(|id| projected_assistants.contains(id))
			});
			if !has_post_compaction_usage {
				return Some(ContextUsage {
					tokens: None,
					context_window,
					percent: None,
				});
			}
		}
		let estimate = estimate_projected_context_tokens(&projection, &branch);
		let percent = (estimate.tokens / context_window) * 100.0;
		Some(ContextUsage {
			tokens: Some(estimate.tokens),
			context_window,
			percent: Some(percent),
		})
	}

	pub async fn export_to_html(
		&self,
		output_path: Option<&str>,
		options: Option<ExportHtmlOptions>,
	) -> Result<String, String> {
		let options = options.unwrap_or_default();
		let theme_name = options
			.theme_name
			.filter(|name| get_theme_by_name(name).is_some())
			.or_else(|| {
				self.settings_manager
					.lock()
					.unwrap_or_else(|poisoned| poisoned.into_inner())
					.get_theme()
					.filter(|name| get_theme_by_name(name).is_some())
			});
		let (session_file, header, entries, leaf_id) = {
			let manager = self
				.session_manager
				.lock()
				.unwrap_or_else(|poisoned| poisoned.into_inner());
			let session_file = manager
				.get_session_file()
				.map(|path| path.to_path_buf())
				.ok_or_else(|| "Cannot export an in-memory session to HTML".to_string())?;
			if !session_file.exists() {
				return Err("Session file does not exist".to_string());
			}
			(
				session_file,
				manager.get_header().cloned(),
				manager.get_entries(),
				manager.get_leaf_id().map(str::to_string),
			)
		};
		let tools: Vec<ExportTool> = self
			.agent
			.state()
			.tools
			.iter()
			.map(|tool| ExportTool {
				name: tool.name().to_string(),
				description: tool.description().to_string(),
				parameters: tool.parameters().clone(),
			})
			.collect();
		let session_data = SessionData {
			header,
			entries,
			leaf_id,
			system_prompt: Some(self.system_prompt()),
			tools: Some(tools),
			rendered_tools: None,
		};
		let html = generate_export_html(&session_data, theme_name.as_deref());
		let output = match output_path {
			Some(path) => path.to_string(),
			None => {
				let file_name = session_file
					.file_name()
					.map(|name| name.to_string_lossy().into_owned())
					.unwrap_or_default();
				let basename = file_name.strip_suffix(".jsonl").unwrap_or(&file_name);
				format!("{APP_NAME}-session-{basename}.html")
			}
		};
		let path = PathBuf::from(&output);
		if let Some(parent) = path.parent()
			&& !parent.as_os_str().is_empty()
		{
			std::fs::create_dir_all(parent).map_err(|error| error.to_string())?;
		}
		std::fs::write(&path, html).map_err(|error| error.to_string())?;
		Ok(path.to_string_lossy().into_owned())
	}

	pub fn export_to_jsonl(&self, output_path: Option<&str>) -> String {
		let manager = self
			.session_manager
			.lock()
			.unwrap_or_else(|poisoned| poisoned.into_inner());
		export_session_to_jsonl(&manager, output_path, None)
	}

	pub async fn summarize_for_bug_report(&self, options: Option<BugReportSummaryOptions>) -> Result<String, String> {
		let options = options.unwrap_or_default();
		let model = self.model().ok_or_else(|| "No model selected".to_string())?;
		let messages = self.messages();
		let signal = options.signal.unwrap_or_default();
		let stream_fn = runtime_stream_fn(Arc::clone(&self.model_runtime));
		crate::core::bug_report::generate_bug_report_summary(crate::core::bug_report::GenerateBugReportSummaryOptions {
			messages,
			hint: options.hint,
			model,
			api_key: None,
			headers: None,
			env: None,
			signal,
			thinking_level: Some(self.thinking_level()),
			stream_fn: Some(stream_fn),
			retry: None,
			session_id: Some(self.session_id()),
		})
		.await
		.map_err(|error| error.to_string())
	}

	pub fn get_last_assistant_text(&self) -> Option<String> {
		let messages = self.messages();
		let assistant = messages.iter().rev().find_map(|message| match message {
			AgentMessage::Assistant(assistant) => {
				let has_text = assistant.content.iter().any(|block| match block {
					ContentBlock::Text(text) => !text.text.trim().is_empty(),
					_ => false,
				});
				if assistant.stop_reason != StopReason::Stop && !has_text {
					None
				} else {
					Some(assistant)
				}
			}
			_ => None,
		})?;
		let text: String = assistant
			.content
			.iter()
			.filter_map(|block| match block {
				ContentBlock::Text(text) => Some(text.text.clone()),
				_ => None,
			})
			.collect();
		let trimmed = text.trim();
		if trimmed.is_empty() {
			None
		} else {
			Some(trimmed.to_string())
		}
	}
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum CycleDirection {
	#[default]
	Forward,
	Backward,
}

impl From<&str> for CycleDirection {
	fn from(value: &str) -> Self {
		if value == "backward" {
			Self::Backward
		} else {
			Self::Forward
		}
	}
}

#[derive(Clone, Debug, Default)]
pub struct BashRecordOptions {
	pub exclude_from_context: bool,
}

struct SessionExtensionHost {
	session: AgentSession,
	handle: Option<tokio::runtime::Handle>,
	context_mode: Arc<Mutex<(crate::core::extensions::ExtensionUiMode, bool)>>,
	runtime_actions: Arc<Mutex<Option<RuntimeActionHandler>>>,
}

impl SessionExtensionHost {
	fn new(session: &AgentSession) -> Self {
		Self {
			session: session.clone(),
			handle: tokio::runtime::Handle::try_current().ok(),
			context_mode: Arc::clone(&session.extension_context_mode),
			runtime_actions: Arc::clone(&session.extension_runtime_actions),
		}
	}

	fn block_on<F>(&self, future: F) -> Result<F::Output, String>
	where
		F: std::future::Future + Send + 'static,
		F::Output: Send + 'static,
	{
		if let Some(handle) = &self.handle {
			return Ok(handle.block_on(future));
		}
		let output = futures::executor::block_on(future);
		Ok(output)
	}

	fn spawn<F>(&self, future: F) -> Result<(), String>
	where
		F: std::future::Future<Output = ()> + Send + 'static,
	{
		let Some(handle) = &self.handle else {
			return Err("Extension action requires an async runtime".to_string());
		};
		handle.spawn(future);
		Ok(())
	}

	fn run_runtime_action(&self, method: &str, args: Value) -> Result<Value, String> {
		let handler = self
			.runtime_actions
			.lock()
			.ok()
			.and_then(|guard| guard.clone())
			.ok_or_else(|| format!("Extension action {method} is not available in this mode"))?;
		let future = handler(method, args);
		futures::executor::block_on(future)
	}

	fn session_manager_json(&self, method: &str, args: Value) -> Result<Value, String> {
		let args = args.as_array().cloned().unwrap_or_default();
		let manager = self
			.session
			.session_manager
			.lock()
			.unwrap_or_else(|poisoned| poisoned.into_inner());
		match method {
			"sessionManager.getEntries" => Ok(Value::Array(
				manager.get_entries().into_iter().map(Value::Object).collect(),
			)),
			"sessionManager.getBranch" => {
				let leaf_id = args.first().and_then(Value::as_str);
				Ok(Value::Array(
					manager.get_branch(leaf_id).into_iter().map(Value::Object).collect(),
				))
			}
			"sessionManager.getLeafId" => Ok(manager
				.get_leaf_id()
				.map(|id| Value::String(id.to_string()))
				.unwrap_or(Value::Null)),
			"sessionManager.getSessionFile" => Ok(manager
				.get_session_file()
				.map(|path| Value::String(path.to_string_lossy().into_owned()))
				.unwrap_or(Value::Null)),
			"sessionManager.getSessionId" => Ok(Value::String(manager.get_session_id().to_string())),
			"sessionManager.getSessionName" => Ok(manager
				.get_session_name()
				.map(|name| Value::String(name.to_string()))
				.unwrap_or(Value::Null)),
			"sessionManager.getCwd" => Ok(Value::String(manager.get_cwd().to_string())),
			_ => Err(format!("Unsupported session manager method: {method}")),
		}
	}

	fn model_registry_json(&self, method: &str, args: Value) -> Result<Value, String> {
		let args = args.as_array().cloned().unwrap_or_default();
		let runtime = &self.session.model_runtime;
		let first_str = || args.first().and_then(Value::as_str).map(str::to_string);
		match method {
			"modelRegistry.getAll" | "modelRegistry.getAllModels" => {
				let provider = first_str();
				let models = runtime.get_models(provider.as_deref());
				Ok(serde_json::to_value(models).unwrap_or(Value::Array(Vec::new())))
			}
			"modelRegistry.getAvailable" => {
				let provider = if let Some(value) = args.first() {
					if let Some(text) = value.as_str() {
						Some(text.to_string())
					} else {
						value.get("provider").and_then(Value::as_str).map(str::to_string)
					}
				} else {
					None
				};
				let models = runtime
					.get_available_snapshot()
					.into_iter()
					.filter(|model| provider.as_deref().is_none_or(|provider| model.provider == provider))
					.collect::<Vec<_>>();
				Ok(serde_json::to_value(models).unwrap_or(Value::Array(Vec::new())))
			}
			"modelRegistry.getModel" => {
				let provider = args.first().and_then(Value::as_str).unwrap_or("");
				let model_id = args.get(1).and_then(Value::as_str).unwrap_or("");
				Ok(runtime
					.get_model(provider, model_id)
					.map(|model| serde_json::to_value(model).unwrap_or(Value::Null))
					.unwrap_or(Value::Null))
			}
			"modelRegistry.getProvider" => {
				let provider = args.first().and_then(Value::as_str).unwrap_or("");
				Ok(runtime
					.get_provider(provider)
					.map(|provider| json!({"id": provider.id(), "name": provider.name()}))
					.unwrap_or(Value::Null))
			}
			"modelRegistry.hasConfiguredAuth" => {
				let provider = if let Some(value) = args.first() {
					value
						.get("provider")
						.and_then(Value::as_str)
						.or_else(|| value.as_str())
						.map(str::to_string)
				} else {
					None
				};
				Ok(Value::Bool(
					provider.is_some_and(|provider| runtime.has_configured_auth(&provider)),
				))
			}
			_ => Err(format!("Unsupported model registry method: {method}")),
		}
	}

	fn commands_json(&self) -> Value {
		let mut commands = Vec::new();
		if let Some(runner) = self.session.extension_runner() {
			for command in runner.commands() {
				commands.push(json!({
					"name": command.name,
					"description": command.description,
					"source": "extension",
					"sourceInfo": source_info_json(&command.source_info),
				}));
			}
		}
		let loader = self
			.session
			.resource_loader
			.lock()
			.unwrap_or_else(|poisoned| poisoned.into_inner());
		for template in loader.get_prompts().prompts {
			commands.push(json!({
				"name": template.name,
				"description": template.description,
				"source": "prompt",
				"sourceInfo": source_info_json(&template.source_info),
			}));
		}
		for skill in loader.get_skills().skills {
			commands.push(json!({
				"name": format!("skill:{}", skill.name),
				"description": skill.description,
				"source": "skill",
				"sourceInfo": source_info_json(&skill.source_info),
			}));
		}
		Value::Array(commands)
	}

	fn tools_json(&self) -> Value {
		Value::Array(
			self.session
				.get_all_tools()
				.into_iter()
				.map(|tool| {
					json!({
						"name": tool.name,
						"description": tool.description,
						"parameters": tool.parameters,
						"outputSchema": tool.output_schema,
						"promptGuidelines": tool.prompt_guidelines,
						"sourceInfo": source_info_json(&tool.source_info),
					})
				})
				.collect(),
		)
	}

	fn context_usage_json(&self) -> Value {
		self.session
			.get_context_usage()
			.map(|usage| {
				json!({
					"tokens": usage.tokens,
					"contextWindow": usage.context_window,
					"percent": usage.percent,
				})
			})
			.unwrap_or(Value::Null)
	}

	fn dispatch_exec(&self, args: &Value) -> Result<Value, String> {
		let command = args
			.get("command")
			.and_then(Value::as_str)
			.ok_or_else(|| "exec requires a command string".to_string())?;
		let command_args = args
			.get("args")
			.and_then(Value::as_array)
			.map(|items| {
				items
					.iter()
					.filter_map(Value::as_str)
					.map(str::to_string)
					.collect::<Vec<_>>()
			})
			.unwrap_or_default();
		let options = args.get("options").cloned().unwrap_or(Value::Null);
		let cwd = options
			.get("cwd")
			.and_then(Value::as_str)
			.map(str::to_string)
			.unwrap_or_else(|| self.session.cwd());
		let mut process = std::process::Command::new(command);
		process.args(&command_args);
		process.current_dir(cwd);
		process
			.stdout(Stdio::piped())
			.stderr(Stdio::piped())
			.stdin(Stdio::null());
		if let Some(env) = options.get("env").and_then(Value::as_object) {
			for (key, value) in env {
				if let Some(value) = value.as_str() {
					process.env(key, value);
				}
			}
		}
		let output = process.output().map_err(|error| error.to_string())?;
		let stdout = String::from_utf8_lossy(&output.stdout).into_owned();
		let stderr = String::from_utf8_lossy(&output.stderr).into_owned();
		let combined = if stderr.is_empty() {
			stdout
		} else if stdout.is_empty() {
			stderr
		} else {
			format!("{stdout}\n{stderr}")
		};
		Ok(json!({
			"output": combined,
			"exitCode": output.status.code(),
			"cancelled": false,
			"truncated": false,
		}))
	}

	fn dispatch_execute_tool(&self, args: &Value) -> Result<Value, String> {
		let tool_name = args
			.get("toolName")
			.and_then(Value::as_str)
			.ok_or_else(|| "executeTool requires a toolName".to_string())?;
		let tool_args = args.get("args").cloned().unwrap_or(json!({}));
		let Some(definition) = self.session.get_tool_definition(tool_name) else {
			return Ok(json!({
				"toolCall": {"id": "", "name": tool_name, "arguments": tool_args},
				"result": {"content": [{"type": "text", "text": format!("Tool {tool_name} not found")}], "details": {}, "isError": true, "terminate": false},
				"isError": true,
			}));
		};
		let ctx = ToolContext {
			cwd: self.session.cwd(),
			signal: None,
			model: self.session.model(),
		};
		let started = std::time::Instant::now();
		let result = (definition.execute)("", tool_args.clone(), ctx, None, None);
		let outcome = match self.block_on(Box::pin(result))? {
			Ok(outcome) => outcome,
			Err(error) => {
				return Ok(json!({
					"toolCall": {"id": "", "name": tool_name, "arguments": tool_args},
					"result": {"content": [{"type": "text", "text": error.to_string()}], "details": {}, "isError": true, "terminate": false},
					"isError": true,
				}));
			}
		};
		let duration_ms = started.elapsed().as_millis() as i64;
		let is_error = outcome.is_error;
		Ok(json!({
			"toolCall": {"id": "", "name": tool_name, "arguments": tool_args},
			"result": {
				"content": outcome.content,
				"details": outcome.details,
				"structuredContent": outcome.structured_content,
				"usage": outcome.usage,
				"isError": outcome.is_error,
				"terminate": outcome.terminate,
			},
			"isError": is_error,
			"durationMs": duration_ms,
		}))
	}

	fn dispatch_send_message(&self, args: &Value) -> Result<Value, String> {
		let message = args.get("message").cloned().unwrap_or_else(|| json!({}));
		let options = args.get("options").cloned().unwrap_or(Value::Null);
		let custom_type = message
			.get("customType")
			.and_then(Value::as_str)
			.ok_or_else(|| "sendMessage requires message.customType".to_string())?;
		let content = message.get("content").cloned().unwrap_or_else(|| json!([]));
		let display = message.get("display").and_then(Value::as_bool).unwrap_or(true);
		let details = message.get("details").cloned().filter(|value| !value.is_null());
		let deliver_as = options.get("deliverAs").and_then(Value::as_str);
		let trigger_turn = options.get("triggerTurn").and_then(Value::as_bool) != Some(false);
		let app_message = json!({
			"role": "custom",
			"customType": custom_type,
			"content": content,
			"display": display,
			"details": details,
			"timestamp": now_ms(),
		});
		if deliver_as == Some("nextTurn") {
			self.session
				.inner
				.lock()
				.unwrap_or_else(|poisoned| poisoned.into_inner())
				.pending_next_turn_messages
				.push(app_message);
			return Ok(Value::Null);
		}
		if self.session.is_streaming() && trigger_turn {
			let llm_message = crate::core::messages::convert_to_llm(&app_message)
				.unwrap_or_else(|| AgentSession::user_message(&custom_content_text(&content), &[]));
			if deliver_as == Some("followUp") {
				self.session.agent.follow_up(llm_message);
			} else {
				self.session.agent.steer(llm_message);
			}
			return Ok(Value::Null);
		}
		if self.session.is_streaming() && options.get("triggerTurn").and_then(Value::as_bool) == Some(false) {
			self.session
				.inner
				.lock()
				.unwrap_or_else(|poisoned| poisoned.into_inner())
				.pending_custom_messages
				.push(app_message);
			return Ok(Value::Null);
		}
		self.session
			.append_custom_message_direct(custom_type, content.clone(), display, details)?;
		if options.get("triggerTurn").and_then(Value::as_bool) == Some(true) && !self.session.is_streaming() {
			{
				let mut inner = self
					.session
					.inner
					.lock()
					.unwrap_or_else(|poisoned| poisoned.into_inner());
				inner.pending_custom_start = Some(app_message);
				inner.pending_trigger_turns += 1;
			}
			let session = self.session.clone();
			let text = custom_content_text(&content);
			self.spawn(async move {
				let _ = session
					.prompt(
						&text,
						Some(PromptOptions {
							expand_prompt_templates: Some(false),
							source: Some("extension".to_string()),
							..Default::default()
						}),
					)
					.await;
				let mut inner = session.inner.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
				inner.pending_trigger_turns = inner.pending_trigger_turns.saturating_sub(1);
			})?;
		}
		Ok(Value::Null)
	}

	fn dispatch_send_user_message(&self, args: &Value) -> Result<Value, String> {
		let session = self.session.clone();
		let content = args.get("content").cloned().unwrap_or(Value::String(String::new()));
		let options = args.get("options").cloned().unwrap_or(Value::Null);
		let user_content = match content {
			Value::String(text) => crate::core::agent_session::UserMessageContent::Text(text),
			Value::Array(parts) => {
				let mut blocks = Vec::new();
				for part in parts {
					match part.get("type").and_then(Value::as_str) {
						Some("text") => {
							if let Some(text) = part.get("text").and_then(Value::as_str) {
								blocks.push(ContentBlock::text(text));
							}
						}
						Some("image") => {
							if let Ok(image) = serde_json::from_value::<ImageContent>(part) {
								blocks.push(ContentBlock::Image(image));
							}
						}
						_ => {}
					}
				}
				crate::core::agent_session::UserMessageContent::Parts(blocks)
			}
			_ => crate::core::agent_session::UserMessageContent::Text(String::new()),
		};
		let deliver_as = options
			.get("deliverAs")
			.and_then(Value::as_str)
			.map(|value| match value {
				"followUp" => StreamingBehavior::FollowUp,
				_ => StreamingBehavior::Steer,
			});
		let expand_prompt_templates = options.get("expandPromptTemplates").and_then(Value::as_bool);
		self.spawn(async move {
			let _ = session
				.send_user_message(
					user_content,
					Some(SendUserMessageOptions {
						deliver_as,
						expand_prompt_templates,
					}),
				)
				.await;
		})?;
		Ok(Value::Null)
	}
}

fn source_info_json(info: &SourceInfo) -> Value {
	json!({
		"path": info.path,
		"source": info.source,
		"scope": info.scope.as_str(),
		"origin": match info.origin { crate::core::source_info::SourceOrigin::Package => "package", crate::core::source_info::SourceOrigin::TopLevel => "top-level" },
		"baseDir": info.base_dir,
		"changelogPath": info.changelog_path,
	})
}

impl crate::core::extensions::ExtensionActionsHost for SessionExtensionHost {
	fn context_info(&self, _ext_index: usize) -> Value {
		let (mode, has_ui) = *self
			.context_mode
			.lock()
			.unwrap_or_else(|poisoned| poisoned.into_inner());
		json!({
			"cwd": self.session.cwd(),
			"mode": mode.as_str(),
			"hasUI": has_ui,
			"model": self.session.model(),
			"isIdle": self.session.is_idle(),
			"isProjectTrusted": self.session.settings_manager.lock().map(|settings| settings.is_project_trusted()).unwrap_or(false),
			"hasPendingMessages": self.session.pending_message_count() > 0,
			"contextUsage": self.context_usage_json(),
		})
	}

	fn dispatch_action(&self, _ext_index: usize, method: &str, args: Value) -> Result<Value, String> {
		match method {
			"sendMessage" => self.dispatch_send_message(&args),
			"sendUserMessage" => self.dispatch_send_user_message(&args),
			"appendEntry" => {
				let custom_type = args
					.get("customType")
					.and_then(Value::as_str)
					.ok_or_else(|| "appendEntry requires customType".to_string())?;
				let data = args.get("data").cloned().filter(|value| !value.is_null());
				self.session.append_custom_entry_direct(custom_type, data)?;
				Ok(Value::Null)
			}
			"appendUsage" => {
				let record = args.get("record").cloned().unwrap_or(json!({}));
				let kind = record.get("kind").and_then(Value::as_str).unwrap_or("extension");
				let provider = record.get("provider").and_then(Value::as_str).unwrap_or("");
				let model = record.get("model").and_then(Value::as_str).unwrap_or("");
				let usage = record.get("usage").cloned().unwrap_or(json!({}));
				let note = record.get("note").and_then(Value::as_str);
				self.session
					.append_usage_entry_direct(kind, provider, model, usage, note)?;
				Ok(Value::Null)
			}
			"setSessionName" => {
				let name = args.get("name").and_then(Value::as_str).unwrap_or("");
				self.session.set_session_name_direct(name);
				Ok(Value::Null)
			}
			"getSessionName" => Ok(self.session.session_name().map(Value::String).unwrap_or(Value::Null)),
			"setLabel" => {
				let entry_id = args.get("entryId").and_then(Value::as_str).unwrap_or("");
				let label = args.get("label").and_then(Value::as_str);
				self.session.set_entry_label_direct(entry_id, label)?;
				Ok(Value::Null)
			}
			"exec" => self.dispatch_exec(&args),
			"getActiveTools" => Ok(Value::Array(
				self.session
					.get_active_tool_names()
					.into_iter()
					.map(Value::String)
					.collect(),
			)),
			"getAllTools" => Ok(self.tools_json()),
			"getSettings" => Ok(self
				.session
				.settings_manager
				.lock()
				.unwrap_or_else(|poisoned| poisoned.into_inner())
				.get_settings()),
			"setActiveTools" => {
				let names = args
					.get("toolNames")
					.and_then(Value::as_array)
					.map(|items| items.iter().filter_map(Value::as_str).map(str::to_string).collect())
					.unwrap_or_default();
				self.session.set_active_tools_by_name(names);
				Ok(Value::Null)
			}
			"getCommands" => Ok(self.commands_json()),
			"setModel" => {
				let model: Model = serde_json::from_value(args.get("model").cloned().unwrap_or(Value::Null))
					.map_err(|error| format!("Invalid model: {error}"))?;
				if !self.session.model_runtime.has_configured_auth(&model.provider) {
					return Ok(Value::Bool(false));
				}
				let session = self.session.clone();
				let result = self.block_on(Box::pin(async move {
					session
						.set_model_without_extension_event(model, Some(ModelMutationOptions { persist: false }))
						.await
				}))?;
				result?;
				Ok(Value::Bool(true))
			}
			"getThinkingLevel" => Ok(Value::String(
				thinking_level_name(self.session.thinking_level()).to_string(),
			)),
			"setThinkingLevel" => {
				let level = args
					.get("level")
					.and_then(Value::as_str)
					.and_then(crate::cli::args::is_valid_thinking_level)
					.ok_or_else(|| "Invalid thinking level".to_string())?;
				self.session.set_thinking_level_without_extension_event(level, None);
				Ok(Value::Null)
			}
			"getSystemPrompt" => Ok(Value::String(self.session.system_prompt())),
			"getSystemPromptOptions" => {
				let inner = self
					.session
					.inner
					.lock()
					.unwrap_or_else(|poisoned| poisoned.into_inner());
				Ok(system_prompt_options_json(&inner.base_system_prompt_options))
			}
			"getContextUsage" => Ok(self.context_usage_json()),
			"isIdle" => Ok(Value::Bool(self.session.is_idle())),
			"isProjectTrusted" => Ok(Value::Bool(
				self.session
					.settings_manager
					.lock()
					.unwrap_or_else(|poisoned| poisoned.into_inner())
					.is_project_trusted(),
			)),
			"hasPendingMessages" => Ok(Value::Bool(self.session.pending_message_count() > 0)),
			"abort" => {
				let session = self.session.clone();
				self.spawn(async move {
					let _ = session.abort().await;
				})?;
				Ok(Value::Null)
			}
			"compact" => {
				let session = self.session.clone();
				let instructions = args
					.get("options")
					.and_then(|value| value.get("customInstructions"))
					.and_then(Value::as_str)
					.map(str::to_string);
				self.spawn(async move {
					let _ = session.compact(instructions.as_deref()).await;
				})?;
				Ok(Value::Null)
			}
			"executeTool" => self.dispatch_execute_tool(&args),
			"waitForIdle" => {
				let session = self.session.clone();
				self.block_on(Box::pin(async move {
					session.wait_for_idle().await;
					Ok(Value::Null)
				}))?
			}
			"newSession" | "fork" | "navigateTree" | "switchSession" | "reload" => {
				self.run_runtime_action(method, args.clone())
			}
			"fs.existsSync" => {
				let path = args.get("path").and_then(Value::as_str).unwrap_or("");
				Ok(Value::Bool(Path::new(path).exists()))
			}
			"fs.readFileSync" => {
				let path = args.get("path").and_then(Value::as_str).unwrap_or("");
				Ok(Value::String(
					std::fs::read(path)
						.map(|bytes| String::from_utf8_lossy(&bytes).into_owned())
						.map_err(|error| error.to_string())?,
				))
			}
			"fs.writeFileSync" => {
				let path = args.get("path").and_then(Value::as_str).unwrap_or("");
				let content = args.get("content").and_then(Value::as_str).unwrap_or("");
				if let Some(parent) = Path::new(path).parent() {
					let _ = std::fs::create_dir_all(parent);
				}
				std::fs::write(path, content).map_err(|error| error.to_string())?;
				Ok(Value::Null)
			}
			"fs.appendFileSync" => {
				let path = args.get("path").and_then(Value::as_str).unwrap_or("");
				let content = args.get("content").and_then(Value::as_str).unwrap_or("");
				if let Some(parent) = Path::new(path).parent() {
					let _ = std::fs::create_dir_all(parent);
				}
				use std::io::Write;
				let mut file = std::fs::OpenOptions::new()
					.create(true)
					.append(true)
					.open(path)
					.map_err(|error| error.to_string())?;
				file.write_all(content.as_bytes()).map_err(|error| error.to_string())?;
				Ok(Value::Null)
			}
			"fs.mkdirSync" => {
				let path = args.get("path").and_then(Value::as_str).unwrap_or("");
				std::fs::create_dir_all(path).map_err(|error| error.to_string())?;
				Ok(Value::Null)
			}
			"fs.mkdtemp" => {
				let prefix = args.get("prefix").and_then(Value::as_str).unwrap_or("/tmp/rusty-");
				let path = PathBuf::from(prefix);
				let parent = path.parent().unwrap_or_else(|| Path::new("/tmp"));
				let name = path.file_name().and_then(|name| name.to_str()).unwrap_or("rusty-");
				let mut suffix = std::process::id();
				let mut dir = parent.join(format!("{name}{suffix}"));
				while dir.exists() {
					suffix += 1;
					dir = parent.join(format!("{name}{suffix}"));
				}
				std::fs::create_dir_all(&dir).map_err(|error| error.to_string())?;
				Ok(Value::String(dir.to_string_lossy().into_owned()))
			}
			"fs.readdirSync" => {
				let path = args.get("path").and_then(Value::as_str).unwrap_or("");
				let mut items = Vec::new();
				if let Ok(entries) = std::fs::read_dir(path) {
					for entry in entries.flatten() {
						if let Some(name) = entry.file_name().to_str() {
							items.push(Value::String(name.to_string()));
						}
					}
				}
				Ok(Value::Array(items))
			}
			"fs.stat" => {
				let path = args.get("path").and_then(Value::as_str).unwrap_or("");
				let metadata = std::fs::metadata(path).map_err(|error| error.to_string())?;
				Ok(json!({"isDirectory": metadata.is_dir(), "isFile": metadata.is_file()}))
			}
			"os.homedir" => {
				let home = std::env::var("HOME").unwrap_or_else(|_| "/home/user".to_string());
				Ok(Value::String(home))
			}
			"os.tmpdir" => Ok(Value::String(std::env::temp_dir().to_string_lossy().into_owned())),
			"registerProvider" => {
				let name = args.get("name").and_then(Value::as_str).unwrap_or("").to_string();
				let config = args.get("config").cloned().unwrap_or(json!({}));
				let config = crate::core::agent_session_services::provider_config_from_json(&config);
				self.session
					.model_runtime
					.register_provider(&name, config)
					.map_err(|error| error.to_string())?;
				Ok(Value::Null)
			}
			"unregisterProvider" => {
				let name = args.get("name").and_then(Value::as_str).unwrap_or("");
				self.session.model_runtime.unregister_provider(name);
				Ok(Value::Null)
			}
			"refreshVirtualModels" => {
				if let Some(runner) = self.session.extension_runner() {
					for registration in runner.virtual_models() {
						if let Some(definition) = runner.virtual_model_definition(&registration) {
							let _ = self.session.model_runtime.register_virtual_model(definition);
						}
					}
				}
				Ok(Value::Null)
			}
			method if method.starts_with("sessionManager.") => self.session_manager_json(method, args),
			method if method.starts_with("modelRegistry.") => self.model_registry_json(method, args),
			_ => Err(format!(
				"Extension action {method} is not supported by the active session"
			)),
		}
	}

	fn report_error(&self, _ext_index: usize, _event: &str, _message: &str, _stack: Option<&str>) {}
}

fn system_prompt_options_json(options: &BuildSystemPromptOptions) -> Value {
	json!({
		"customPrompt": options.custom_prompt,
		"forceSystemPrompt": options.force_system_prompt,
		"selectedTools": options.selected_tools,
		"hiddenTools": options.hidden_tools,
		"toolSnippets": options.tool_snippets,
		"toolGuidelines": options.tool_guidelines,
		"promptGuidelines": options.prompt_guidelines,
		"appendSystemPrompt": options.append_system_prompt,
		"sections": options.sections,
		"cwd": options.cwd,
	})
}

#[cfg(test)]
mod tests {
	use super::*;
	use crate::core::model_runtime::CreateModelRuntimeOptions;
	use crate::core::resource_loader::DefaultResourceLoaderOptions;
	use crate::core::session_manager::SessionManager;
	use crate::core::settings_manager::SettingsManager;
	use rusty_agent::types::StreamFnTrait;
	use rusty_agent::{AgentInitialState, AgentOptions};
	use serde_json::Map as JsonMap;

	fn test_model() -> Model {
		Model {
			id: "test-model".into(),
			name: "Test Model".into(),
			provider: "test-provider".into(),
			api: "openai-completions".into(),
			context_window: 1000.0,
			reasoning: true,
			..Default::default()
		}
	}

	struct DummyStream;

	#[async_trait::async_trait]
	impl StreamFnTrait for DummyStream {
		async fn stream(
			&self,
			_model: Model,
			_context: rusty_ai::types::TranscriptContext,
			_options: rusty_ai::types::SimpleStreamOptions,
		) -> rusty_ai::utils::event_stream::AssistantMessageEventStream {
			let (_sender, stream) = rusty_ai::utils::event_stream::create_assistant_message_event_stream();
			stream
		}
	}

	async fn test_session(tools: Vec<String>) -> AgentSession {
		let runtime = Arc::new(
			ModelRuntime::create(CreateModelRuntimeOptions {
				models_path: Some(None),
				allow_model_network: Some(false),
				refresh_on_create: Some(false),
				..Default::default()
			})
			.await,
		);
		let agent = Agent::new(AgentOptions {
			initial_state: Some(AgentInitialState {
				system_prompt: Some(String::new()),
				model: Some(test_model()),
				thinking_level: Some(ModelThinkingLevel::Off),
				tools: Vec::new(),
				messages: Vec::new(),
			}),
			stream_fn: Some(Arc::new(DummyStream)),
			..Default::default()
		});
		let settings = Arc::new(Mutex::new(SettingsManager::in_memory(JsonMap::new(), false)));
		let session_manager = Arc::new(Mutex::new(
			SessionManager::in_memory("/tmp/rusty-agent-session-test").unwrap(),
		));
		let resource_loader = Arc::new(Mutex::new(DefaultResourceLoader::new(DefaultResourceLoaderOptions {
			cwd: "/tmp/rusty-agent-session-test".into(),
			agent_dir: "/tmp/rusty-agent-session-test-agent".into(),
			settings_manager: Some(Arc::clone(&settings)),
			system_prompt: Some("Test prompt".into()),
			no_skills: true,
			no_prompt_templates: true,
			no_themes: true,
			no_context_files: true,
			..Default::default()
		})));
		resource_loader
			.lock()
			.unwrap_or_else(|poisoned| poisoned.into_inner())
			.reload_sync();
		AgentSession::new(AgentSessionConfig {
			agent,
			session_manager,
			settings_manager: settings,
			cwd: "/tmp/rusty-agent-session-test".into(),
			scoped_models: Vec::new(),
			resource_loader,
			custom_tools: Vec::new(),
			model_runtime: runtime,
			cache_warmer: None,
			initial_active_tool_names: Some(tools),
			uses_default_tools: false,
			default_tool_modifiers: Vec::new(),
			allowed_tool_names: None,
			excluded_tool_names: None,
			base_tools_override: None,
			extension_runner: None,
			extension_runner_slot: None,
		})
	}

	#[test]
	fn parses_skill_block() {
		let parsed =
			parse_skill_block("<skill name=\"my-skill\" location=\"/tmp/SKILL.md\">\nBody text\n</skill>\n\nUse this")
				.expect("skill block");
		assert_eq!(parsed.name, "my-skill");
		assert_eq!(parsed.location, "/tmp/SKILL.md");
		assert_eq!(parsed.content, "Body text");
		assert_eq!(parsed.user_message.as_deref(), Some("Use this"));
		assert!(parse_skill_block("plain text").is_none());
	}

	#[test]
	fn resolves_tree_navigation_targets() {
		let mut user = Map::new();
		user.insert("type".into(), Value::String("message".into()));
		user.insert("id".into(), Value::String("u1".into()));
		user.insert("parentId".into(), Value::String("p1".into()));
		user.insert(
			"message".into(),
			json!({"role":"user","content":[{"type":"text","text":"hello"}]}),
		);
		let target = resolve_tree_navigation_target(&user);
		assert_eq!(target.new_leaf_id.as_deref(), Some("p1"));
		assert_eq!(target.editor_text.as_deref(), Some("hello"));

		let mut custom = Map::new();
		custom.insert("type".into(), Value::String("custom_message".into()));
		custom.insert("id".into(), Value::String("c1".into()));
		custom.insert("parentId".into(), Value::Null);
		custom.insert("content".into(), Value::String("note".into()));
		let target = resolve_tree_navigation_target(&custom);
		assert_eq!(target.new_leaf_id, None);
		assert_eq!(target.editor_text.as_deref(), Some("note"));

		let mut assistant = Map::new();
		assistant.insert("type".into(), Value::String("message".into()));
		assistant.insert("id".into(), Value::String("a1".into()));
		assistant.insert("parentId".into(), Value::String("u1".into()));
		assistant.insert("message".into(), json!({"role":"assistant","content":[]}));
		let target = resolve_tree_navigation_target(&assistant);
		assert_eq!(target.new_leaf_id.as_deref(), Some("a1"));
		assert_eq!(target.editor_text, None);
	}

	#[tokio::test]
	async fn exposes_tools_thinking_events_and_queues() {
		let session = test_session(vec!["read".into(), "bash".into()]).await;
		assert_eq!(session.get_active_tool_names(), vec!["read", "bash"]);
		assert!(session.get_all_tools().iter().any(|tool| tool.name == "read"));
		assert!(session.get_tool_definition("write").is_some());
		assert_eq!(session.model().map(|model| model.id), Some("test-model".to_string()));
		assert!(session.supports_thinking());

		let events = Arc::new(Mutex::new(Vec::new()));
		let events_cb = Arc::clone(&events);
		let id = session.subscribe(Box::new(move |event| {
			events_cb.lock().unwrap().push(event);
		}));
		session.set_thinking_level(ModelThinkingLevel::High, None);
		assert_eq!(session.thinking_level(), ModelThinkingLevel::High);
		let recorded = events.lock().unwrap().clone();
		assert!(recorded.iter().any(
			|event| matches!(event, AgentSessionEvent::ThinkingLevelChanged { level } if *level == ModelThinkingLevel::High)
		));
		session.unsubscribe(id);

		session.set_active_tools_by_name(vec!["read".into(), "write".into()]);
		assert_eq!(session.get_active_tool_names(), vec!["read", "write"]);
		assert!(session.system_prompt().contains("Test prompt"));

		let disposition = session.steer("queued input", None, None).await.unwrap();
		assert_eq!(disposition, QueuedInputDisposition::Queued);
		assert_eq!(session.pending_message_count(), 1);
		assert_eq!(session.get_steering_messages(), vec!["queued input"]);
		let cleared = session.clear_queue();
		assert_eq!(cleared.steering, vec!["queued input"]);
		assert_eq!(session.pending_message_count(), 0);

		session.set_thinking_level(ModelThinkingLevel::Medium, Some(ModelMutationOptions { persist: true }));
		assert_eq!(
			session.settings_manager.lock().unwrap().get_default_thinking_level(),
			Some(ModelThinkingLevel::Medium)
		);
		session.set_steering_mode(QueueMode::All);
		session.set_follow_up_mode(QueueMode::OneAtATime);
		assert_eq!(
			session.settings_manager.lock().unwrap().get_steering_mode(),
			QueueMode::All
		);
		assert_eq!(
			session.settings_manager.lock().unwrap().get_follow_up_mode(),
			QueueMode::OneAtATime
		);
		session.set_session_name("My session");
		assert_eq!(session.session_name().as_deref(), Some("My session"));
	}

	#[tokio::test]
	async fn records_bash_and_computes_stats_and_export() {
		let session = test_session(vec!["read".into()]).await;
		let output_path = "/tmp/rusty-agent-session-export-test.jsonl";
		let _ = std::fs::remove_file(output_path);
		session.record_bash_result(
			"echo hi",
			BashResult {
				output: "hi".into(),
				exit_code: Some(0),
				..Default::default()
			},
			None,
		);
		let messages = session.messages();
		assert_eq!(messages.len(), 1);
		assert_eq!(messages[0].role(), "bashExecution");

		let stats = session.get_session_stats();
		assert_eq!(stats.total_messages, 1);
		assert_eq!(stats.user_messages, 0);
		assert_eq!(stats.assistant_messages, 0);
		let context_usage = session.get_context_usage().expect("context usage");
		assert!(context_usage.tokens.is_some());
		assert!(context_usage.percent.is_some());

		let exported = session.export_to_jsonl(Some(output_path));
		assert_eq!(exported, output_path);
		let content = std::fs::read_to_string(output_path).unwrap();
		assert!(content.contains("bashExecution"));
		let _ = std::fs::remove_file(output_path);

		let html_path = "/tmp/rusty-agent-session-export-test.html";
		let _ = std::fs::remove_file(html_path);
		// HTML export requires a persisted session file; in-memory sessions reject it.
		assert!(session.export_to_html(Some(html_path), None).await.is_err());
		assert!(session.get_user_messages_for_forking().is_empty());
	}
}
