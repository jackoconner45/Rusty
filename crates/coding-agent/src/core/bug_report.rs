//! Port of `packages/coding-agent/src/core/bug-report.ts` with extension enumeration
//! extension metadata lists populated from loaded `.js` extensions.

use std::sync::OnceLock;

use regex::Regex;
use rusty_ai::model_schema::{ModelThinkingLevel, ThinkingLevel as RequestThinkingLevel};
use rusty_ai::models::Provider;
use rusty_ai::types::{
	AssistantMessage, ContentBlock, Message as RustyMessage, MessageContent, Model, ProviderEnv, ProviderHeaders,
	SimpleStreamOptions, StopReason, StreamOptions, UserMessage,
};
use rusty_ai::utils::retry::RetryPolicy;
use rusty_ai::utils::text::content_text;
use rusty_ai::utils::transcript::normalize_context;
use rusty_ai::utils::uuid::uuidv7;
use serde_json::{Map, Value, json};
use tokio_util::sync::CancellationToken;

use crate::config::VERSION;
use crate::core::compaction::{
	AgentMessage, StreamFn, SummarizationClients, complete_summarization, convert_to_llm, estimate_tokens,
	get_summarization_failure, serialize_conversation,
};
use crate::core::crash_log::CrashRecord;
use crate::core::model_runtime::ModelRuntime;
use crate::utils::pi_user_agent::get_pi_user_agent;
use crate::utils::time::now_iso;
use crate::utils::zip::{ZipEntry, write_zip_archive};

pub const BUG_REPORT_CUSTOM_ENTRY_TYPE: &str = "rusty.bug-report";
const BUG_REPORT_SCHEMA_VERSION: u32 = 1;
const REDACTED: &str = "<redacted>";

fn sensitive_key_regex() -> &'static Regex {
	static REGEX: OnceLock<Regex> = OnceLock::new();
	REGEX.get_or_init(|| {
		Regex::new(
			r"(?i)(?:^|[-_])(api[-_]?key|secret|token|password|passwd|credential|authorization|cookie)(?:$|[-_])",
		)
		.unwrap()
	})
}

fn camel_to_snake(key: &str) -> String {
	let mut result = String::with_capacity(key.len() + 4);
	let chars: Vec<char> = key.chars().collect();
	for (index, ch) in chars.iter().copied().enumerate() {
		if index > 0 && ch.is_ascii_uppercase() {
			let previous = chars[index - 1];
			if previous.is_ascii_lowercase() || previous.is_ascii_digit() {
				result.push('_');
			}
		}
		result.push(ch);
	}
	result
}

pub fn is_sensitive_key(key: &str) -> bool {
	sensitive_key_regex().is_match(&camel_to_snake(key))
}

/// Strip credentials and secret-looking query parameters from a URL.
pub fn redact_url(value: &str) -> String {
	static NESTED: OnceLock<Regex> = OnceLock::new();
	let nested = NESTED.get_or_init(|| Regex::new(r"(?i)^([a-z][a-z0-9+.-]*:)([a-z][a-z0-9+.-]*://.*)$").unwrap());
	if let Some(captures) = nested.captures(value) {
		let first = captures.get(1).map(|m| m.as_str()).unwrap_or("");
		let rest = captures.get(2).map(|m| m.as_str()).unwrap_or("");
		return format!("{first}{}", redact_url(rest));
	}
	let Ok(mut url) = url::Url::parse(value) else {
		return value.to_string();
	};
	let mut changed = false;
	if !url.username().is_empty() || url.password().is_some() {
		let _ = url.set_username("");
		let _ = url.set_password(None);
		changed = true;
	}
	let pairs: Vec<(String, String)> = url
		.query_pairs()
		.map(|(key, value)| {
			if is_sensitive_key(&key) {
				changed = true;
				(key.to_string(), REDACTED.to_string())
			} else {
				(key.to_string(), value.to_string())
			}
		})
		.collect();
	if changed {
		if pairs.is_empty() && url.query().is_some() {
			url.set_query(None);
		} else {
			url.query_pairs_mut()
				.clear()
				.extend_pairs(pairs.iter().map(|(k, v)| (k.as_str(), v.as_str())));
		}
		url.to_string()
	} else {
		value.to_string()
	}
}

/// Copy a JSON value while removing values that may contain credentials.
pub fn redact_json_value(value: &Value) -> Value {
	match value {
		Value::Object(map) => {
			let mut result = Map::new();
			for (key, child) in map {
				if !child.is_null() && is_sensitive_key(key) {
					result.insert(key.clone(), Value::String(REDACTED.to_string()));
				} else {
					result.insert(key.clone(), redact_json_value(child));
				}
			}
			Value::Object(result)
		}
		Value::Array(items) => Value::Array(items.iter().map(redact_json_value).collect()),
		Value::String(text) => Value::String(redact_url(text)),
		other => other.clone(),
	}
}

fn redact_settings(settings: &Value) -> Value {
	let Value::Object(map) = settings else {
		return redact_json_value(settings);
	};
	let mut rest = map.clone();
	rest.remove("trackingId");
	rest.remove("deviceId");
	redact_json_value(&Value::Object(rest))
}

fn node_arch() -> &'static str {
	match std::env::consts::ARCH {
		"x86_64" => "x64",
		"aarch64" => "arm64",
		"x86" => "ia32",
		"arm" => "arm",
		other => other,
	}
}

fn os_release() -> String {
	std::fs::read_to_string("/proc/sys/kernel/osrelease")
		.map(|value| value.trim().to_string())
		.unwrap_or_default()
}

fn os_version() -> String {
	std::fs::read_to_string("/proc/version")
		.map(|value| value.trim().to_string())
		.unwrap_or_default()
}

fn collect_environment() -> Value {
	let env = |name: &str| match std::env::var(name) {
		Ok(value) if !value.is_empty() => Some(value),
		_ => None,
	};
	let mut rusty_env: Vec<String> = std::env::vars()
		.map(|(name, _)| name)
		.filter(|name| name.starts_with("RUSTY_"))
		.collect();
	rusty_env.sort();
	json!({
		"version": VERSION,
		"userAgent": get_pi_user_agent(VERSION),
		"runtime": format!("rust/{VERSION}"),
		"platform": crate::utils::clipboard::node_platform(),
		"arch": node_arch(),
		"osRelease": os_release(),
		"osVersion": os_version(),
		"shell": env("SHELL").map(|value| value.rsplit(['/', '\\']).next().unwrap_or("").to_string()),
		"terminal": {
			"term": env("TERM"),
			"program": env("TERM_PROGRAM"),
			"programVersion": env("TERM_PROGRAM_VERSION"),
			"colorterm": env("COLORTERM"),
			"tmux": std::env::var("TMUX").is_ok(),
			"ssh": std::env::var("SSH_CONNECTION").is_ok() || std::env::var("SSH_CLIENT").is_ok() || std::env::var("SSH_TTY").is_ok(),
			"ci": std::env::var("CI").is_ok(),
		},
		"rustyEnvironmentVariables": rusty_env,
	})
}

fn describe_model(model: &Model) -> Value {
	let sampling = model
		.sampling_params
		.as_ref()
		.map(|params| redact_json_value(&serde_json::to_value(params).unwrap_or(Value::Null)))
		.unwrap_or(Value::Null);
	let compat = model
		.compat
		.as_ref()
		.map(|compat| redact_json_value(&serde_json::to_value(compat).unwrap_or(Value::Null)))
		.unwrap_or(Value::Null);
	let thinking = model
		.thinking_level_map
		.as_ref()
		.map(|map| serde_json::to_value(map).unwrap_or(Value::Null))
		.unwrap_or(Value::Null);
	let headers: Vec<String> = model
		.headers
		.as_ref()
		.map(|headers| headers.keys().cloned().collect())
		.unwrap_or_default();
	json!({
		"provider": model.provider,
		"id": model.id,
		"name": model.name,
		"api": model.api,
		"baseUrl": redact_url(&model.base_url),
		"reasoning": model.reasoning,
		"input": serde_json::to_value(&model.input).unwrap_or(Value::Null),
		"contextWindow": model.context_window,
		"maxTokens": model.max_tokens,
		"samplingParams": sampling,
		"compat": compat,
		"thinkingLevelMap": thinking,
		"headerNames": headers,
	})
}

fn describe_provider(model_runtime: &ModelRuntime, provider: &dyn Provider) -> Value {
	let auth = provider.auth();
	let mut auth_types = Vec::new();
	if auth.api_key.is_some() {
		auth_types.push("api_key");
	}
	if auth.oauth.is_some() {
		auth_types.push("oauth");
	}
	let header_names: Vec<String> = provider
		.headers()
		.map(|headers| headers.keys().cloned().collect())
		.unwrap_or_default();
	let status = model_runtime.get_provider_auth_status(provider.id());
	let mut status_map = Map::new();
	status_map.insert("configured".to_string(), Value::Bool(status.configured));
	if let Some(source) = &status.source {
		status_map.insert("source".to_string(), Value::String(source.clone()));
	}
	if let Some(label) = &status.label {
		status_map.insert("label".to_string(), Value::String(label.clone()));
	}
	json!({
		"id": provider.id(),
		"name": provider.name(),
		"baseUrl": provider.base_url().map(redact_url).map(Value::String).unwrap_or(Value::Null),
		"headerNames": header_names,
		"authTypes": auth_types,
		"authStatus": Value::Object(status_map),
		"usingOAuth": model_runtime.is_using_oauth(provider.id()),
		"registeredByExtension": model_runtime.get_registered_provider_ids().iter().any(|id| id == provider.id()),
	})
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BugReportExtension {
	pub path: String,
	pub source: String,
	pub scope: String,
	pub origin: String,
	pub hidden: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BugReportExtensionError {
	pub path: String,
	pub error: String,
}

pub struct CollectBugReportMetadataOptions {
	pub id: Option<String>,
	pub hint: Option<String>,
	pub session_id: String,
	pub cwd: String,
	pub include_session: bool,
	pub include_summary: bool,
	pub message_count: usize,
	pub model: Option<Model>,
	pub model_runtime: ModelRuntime,
	pub thinking_level: ModelThinkingLevel,
	pub extensions: Vec<BugReportExtension>,
	pub extension_errors: Vec<BugReportExtensionError>,
	pub global_settings: Value,
	pub project_settings: Value,
}

pub fn collect_bug_report_metadata(options: CollectBugReportMetadataOptions) -> Value {
	let hint = options
		.hint
		.as_deref()
		.map(str::trim)
		.filter(|hint| !hint.is_empty())
		.map(|hint| Value::String(hint.to_string()))
		.unwrap_or(Value::Null);
	let provider = options
		.model
		.as_ref()
		.and_then(|model| options.model_runtime.get_provider(&model.provider));
	let model_value = options.model.as_ref().map(describe_model).unwrap_or(Value::Null);
	let provider_value = provider
		.as_deref()
		.map(|provider| describe_provider(&options.model_runtime, provider))
		.unwrap_or(Value::Null);
	let mut session = Map::new();
	session.insert("id".to_string(), Value::String(options.session_id));
	session.insert("included".to_string(), Value::Bool(options.include_session));
	session.insert("summaryIncluded".to_string(), Value::Bool(options.include_summary));
	session.insert("messageCount".to_string(), Value::from(options.message_count));
	if options.include_session {
		session.insert("cwd".to_string(), Value::String(options.cwd));
	}
	let extensions: Vec<Value> = options
		.extensions
		.into_iter()
		.map(|extension| {
			json!({
				"path": extension.path,
				"source": redact_url(&extension.source),
				"scope": extension.scope,
				"origin": extension.origin,
				"hidden": extension.hidden,
			})
		})
		.collect();
	let extension_errors: Vec<Value> = options
		.extension_errors
		.into_iter()
		.map(|error| json!({"path": error.path, "error": error.error}))
		.collect();
	json!({
		"schemaVersion": BUG_REPORT_SCHEMA_VERSION,
		"id": options.id.unwrap_or_else(|| uuidv7(None)),
		"createdAt": now_iso(),
		"hint": hint,
		"environment": collect_environment(),
		"session": Value::Object(session),
		"model": model_value,
		"provider": provider_value,
		"thinkingLevel": serde_json::to_value(options.thinking_level).unwrap_or(Value::Null),
		"extensions": extensions,
		"extensionErrors": extension_errors,
		"settings": {
			"global": redact_settings(&options.global_settings),
			"project": redact_settings(&options.project_settings),
		},
	})
}

/// Collect failed assistant turns without collecting conversation content.
pub fn collect_bug_report_diagnostics(
	session_manager: &crate::core::session_manager::SessionManager,
	crashes: &[CrashRecord],
) -> Value {
	let entries = session_manager.get_entries();
	let mut assistant = Vec::new();
	let mut assistant_message_count = 0usize;
	for entry in &entries {
		if entry.get("type").and_then(Value::as_str) != Some("message") {
			continue;
		}
		let Some(message_value) = entry.get("message") else {
			continue;
		};
		if message_value.get("role").and_then(Value::as_str) != Some("assistant") {
			continue;
		}
		assistant_message_count += 1;
		let Ok(message) = serde_json::from_value::<AssistantMessage>(message_value.clone()) else {
			continue;
		};
		let diagnostics = message.diagnostics.clone().unwrap_or_default();
		if diagnostics.is_empty()
			&& message.stop_reason != StopReason::Error
			&& message.stop_reason != StopReason::Aborted
			&& message.error_message.is_none()
		{
			continue;
		}
		let mut item = Map::new();
		if let Some(id) = entry.get("id").and_then(Value::as_str) {
			item.insert("entryId".to_string(), Value::String(id.to_string()));
		}
		if let Some(timestamp) = entry.get("timestamp").and_then(Value::as_str) {
			item.insert("timestamp".to_string(), Value::String(timestamp.to_string()));
		}
		item.insert("provider".to_string(), Value::String(message.provider.clone()));
		item.insert("model".to_string(), Value::String(message.model.clone()));
		item.insert("api".to_string(), Value::String(message.api.clone()));
		item.insert(
			"stopReason".to_string(),
			serde_json::to_value(message.stop_reason).unwrap_or(Value::Null),
		);
		if let Some(raw) = &message.raw_stop_reason {
			item.insert("rawStopReason".to_string(), Value::String(raw.clone()));
		}
		if let Some(error) = &message.error_message {
			item.insert("errorMessage".to_string(), Value::String(error.clone()));
		}
		item.insert(
			"diagnostics".to_string(),
			serde_json::to_value(diagnostics).unwrap_or(Value::Null),
		);
		assistant.push(Value::Object(item));
	}
	let crash_values: Vec<Value> = crashes
		.iter()
		.map(|record| {
			let mut value = serde_json::to_value(record).unwrap_or(Value::Null);
			if let Value::Object(map) = &mut value {
				map.remove("notified");
			}
			value
		})
		.collect();
	json!({
		"schemaVersion": BUG_REPORT_SCHEMA_VERSION,
		"sessionId": session_manager.get_session_id(),
		"entryCount": entries.len(),
		"assistantMessageCount": assistant_message_count,
		"assistant": assistant,
		"crashes": crash_values,
	})
}

#[derive(Debug, Clone)]
pub struct BugReportBundle {
	pub metadata: Value,
	pub diagnostics: Value,
	pub session_jsonl: Option<String>,
	pub summary: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BugReportFile {
	pub name: String,
	pub content_type: String,
	pub data: String,
}

/// Files shared by upload and zip export.
pub fn bug_report_files(bundle: &BugReportBundle) -> Vec<BugReportFile> {
	let mut files = vec![
		BugReportFile {
			name: "report.json".to_string(),
			content_type: "application/json".to_string(),
			data: format!(
				"{}\n",
				serde_json::to_string_pretty(&bundle.metadata).unwrap_or_else(|_| "null".to_string())
			),
		},
		BugReportFile {
			name: "diagnostics.json".to_string(),
			content_type: "application/json".to_string(),
			data: format!(
				"{}\n",
				serde_json::to_string_pretty(&bundle.diagnostics).unwrap_or_else(|_| "null".to_string())
			),
		},
	];
	if let Some(session_jsonl) = &bundle.session_jsonl {
		files.push(BugReportFile {
			name: "session.jsonl".to_string(),
			content_type: "application/x-ndjson".to_string(),
			data: session_jsonl.clone(),
		});
	}
	if let Some(summary) = &bundle.summary {
		files.push(BugReportFile {
			name: "summary.md".to_string(),
			content_type: "text/markdown".to_string(),
			data: if summary.ends_with('\n') {
				summary.clone()
			} else {
				format!("{summary}\n")
			},
		});
	}
	files
}

pub async fn write_bug_report_archive(bundle: &BugReportBundle, file_path: &str) -> Result<(), String> {
	let entries: Vec<ZipEntry> = bug_report_files(bundle)
		.into_iter()
		.map(|file| ZipEntry::new(file.name, file.data.into_bytes()))
		.collect();
	write_zip_archive(file_path, &entries).await
}

pub fn bug_report_archive_file_name(id: &str) -> String {
	format!("rusty-bug-report-{id}.zip")
}

const BUG_SUMMARY_SYSTEM_PROMPT: &str = "You are helping a user file a bug report about pi, the coding agent they are talking to. You will be shown the conversation transcript. Write a report for the pi developers describing what the user was doing and what went wrong.\n\nDo NOT continue the conversation. Do NOT respond to any questions in the conversation. ONLY output the report.";

const BUG_SUMMARY_INSTRUCTIONS: &str = "Write the bug report in Markdown with these sections:\n\n## What the user was doing\nOne short paragraph.\n\n## What went wrong\nConcrete description of the failure: wrong output, errors, hangs, tool failures, unexpected behavior. Quote error messages and tool output verbatim where they exist.\n\n## Steps to reproduce\nNumbered list, as specific as the transcript allows.\n\n## Relevant details\nTool calls involved, files touched, model behavior, anything else that helps a developer reproduce or locate the problem.\n\nDo not include file contents, secrets, or credentials from the transcript; refer to files by path only. Keep the report factual and concise.";

fn select_messages(messages: &[AgentMessage], token_budget: f64) -> Vec<AgentMessage> {
	let mut selected = Vec::new();
	let mut tokens = 0.0;
	for message in messages.iter().rev() {
		let next = estimate_tokens(message);
		if !selected.is_empty() && tokens + next > token_budget {
			break;
		}
		selected.push(message.clone());
		tokens += next;
	}
	selected.reverse();
	selected
}

pub struct GenerateBugReportSummaryOptions {
	pub messages: Vec<AgentMessage>,
	pub hint: Option<String>,
	pub model: Model,
	pub api_key: Option<String>,
	pub headers: Option<ProviderHeaders>,
	pub env: Option<ProviderEnv>,
	pub signal: CancellationToken,
	pub thinking_level: Option<ModelThinkingLevel>,
	pub stream_fn: Option<std::sync::Arc<StreamFn>>,
	pub retry: Option<RetryPolicy>,
	pub session_id: Option<String>,
}

fn request_thinking_level(level: ModelThinkingLevel) -> Option<RequestThinkingLevel> {
	match level {
		ModelThinkingLevel::Off => None,
		ModelThinkingLevel::Minimal => Some(RequestThinkingLevel::Minimal),
		ModelThinkingLevel::Low => Some(RequestThinkingLevel::Low),
		ModelThinkingLevel::Medium => Some(RequestThinkingLevel::Medium),
		ModelThinkingLevel::High => Some(RequestThinkingLevel::High),
		ModelThinkingLevel::Xhigh => Some(RequestThinkingLevel::Xhigh),
		ModelThinkingLevel::Max => Some(RequestThinkingLevel::Max),
	}
}

/// Ask the session model for a report when the user does not share the transcript.
pub async fn generate_bug_report_summary(options: GenerateBugReportSummaryOptions) -> Result<String, String> {
	let model = options.model;
	let context_window = if model.context_window > 0.0 {
		model.context_window
	} else {
		128_000.0
	};
	let messages = select_messages(&options.messages, (context_window * 0.6).floor());
	let hint = options.hint.as_deref().map(str::trim).filter(|hint| !hint.is_empty());
	let mut parts = Vec::new();
	if messages.len() < options.messages.len() {
		parts.push(format!(
			"Note: only the last {} of {} messages are shown.",
			messages.len(),
			options.messages.len()
		));
	}
	let llm_messages = convert_to_llm(&messages);
	parts.push(format!(
		"<conversation>\n{}\n</conversation>",
		serialize_conversation(&llm_messages)
	));
	if let Some(hint) = hint {
		parts.push(format!("<user-report>\n{hint}\n</user-report>"));
	}
	parts.push(BUG_SUMMARY_INSTRUCTIONS.to_string());
	let prompt = parts.join("\n\n");
	let max_tokens = 4096.0_f64.min(if model.max_tokens > 0.0 {
		model.max_tokens
	} else {
		f64::INFINITY
	});
	let reasoning = if model.reasoning {
		options.thinking_level.and_then(request_thinking_level)
	} else {
		None
	};
	let request_options = SimpleStreamOptions {
		stream: StreamOptions {
			api_key: options.api_key,
			headers: options.headers,
			env: options.env,
			max_tokens: Some(max_tokens),
			session_id: options.session_id,
			cancel: Some(options.signal),
			..Default::default()
		},
		reasoning,
		..Default::default()
	};
	let context = normalize_context(&rusty_ai::types::Context {
		system_prompt: Some(BUG_SUMMARY_SYSTEM_PROMPT.to_string()),
		messages: vec![RustyMessage::User(UserMessage {
			role: "user".to_string(),
			content: MessageContent::Blocks(vec![ContentBlock::Text(rusty_ai::types::TextContent {
				text: prompt,
				text_signature: None,
			})]),
			timestamp: rusty_ai::utils::diagnostics::now_ms(),
		})],
		tools: None,
	});
	let response = complete_summarization(
		&model,
		context,
		request_options,
		SummarizationClients {
			models: None,
			stream_fn: options.stream_fn.as_deref(),
			retry: options.retry.as_ref(),
			callbacks: None,
		},
	)
	.await;
	if response.stop_reason == StopReason::Aborted {
		return Err("Bug report summary was cancelled".to_string());
	}
	if let Some(failure) = get_summarization_failure(&response, "Bug report summary") {
		return Err(failure);
	}
	if response
		.content
		.iter()
		.any(|block| matches!(block, ContentBlock::ToolCall(_)))
	{
		return Err("Bug report summary attempted to call a tool".to_string());
	}
	let text = content_text(&MessageContent::Blocks(response.content), "")
		.trim()
		.to_string();
	if text.is_empty() {
		return Err("Bug report summary was empty".to_string());
	}
	Ok(text)
}

#[cfg(test)]
mod tests {
	use super::*;

	#[test]
	fn redacts_sensitive_urls_and_keys() {
		assert_eq!(
			redact_url("https://user:pass@example.com/a?token=abc&x=1"),
			"https://example.com/a?token=%3Credacted%3E&x=1"
		);
		assert_eq!(redact_url("not a url"), "not a url");
		let value = json!({"apiKey": "secret", "nested": {"password": "x", "url": "https://x.test/?api_key=1"}, "ok": "https://x.test/"});
		let redacted = redact_json_value(&value);
		assert_eq!(redacted["apiKey"], "<redacted>");
		assert_eq!(redacted["nested"]["password"], "<redacted>");
		assert_eq!(redacted["nested"]["url"], "https://x.test/?api_key=%3Credacted%3E");
		assert_eq!(redacted["ok"], "https://x.test/");
	}

	#[test]
	fn files_include_summary_and_newline_rules() {
		let bundle = BugReportBundle {
			metadata: json!({"id":"1"}),
			diagnostics: json!({"ok":true}),
			session_jsonl: Some("{}\n".to_string()),
			summary: Some("hi".to_string()),
		};
		let files = bug_report_files(&bundle);
		assert_eq!(files.len(), 4);
		assert_eq!(files[0].name, "report.json");
		assert!(files[0].data.ends_with('\n'));
		assert_eq!(files[3].name, "summary.md");
		assert_eq!(files[3].data, "hi\n");
		assert_eq!(bug_report_archive_file_name("abc"), "rusty-bug-report-abc.zip");
	}
}
