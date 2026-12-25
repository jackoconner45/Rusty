//! Port of `packages/coding-agent/src/core/crash-log.ts`.

use std::fs;
use std::path::Path;

use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::config;
use crate::core::source_info::{SourceInfo, SourceOrigin, is_synthetic_path};
use crate::utils::time::{now_iso, parse_iso_ms};

pub const MAX_CRASH_RECORDS: usize = 5;
pub const MAX_AGE_MS: i64 = 7 * 24 * 60 * 60 * 1000;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CrashRecord {
	pub timestamp: String,
	pub version: String,
	/// `uncaught_exception`, `fatal_error`, or `terminal_lost`.
	pub kind: String,
	pub message: String,
	pub stack: Option<String>,
	pub session_file: Option<String>,
	pub cwd: String,
	#[serde(default, skip_serializing_if = "Option::is_none")]
	pub notified: Option<bool>,
}

pub fn crash_log_path(agent_dir: Option<&str>) -> String {
	let dir = agent_dir.map(str::to_string).unwrap_or_else(config::get_agent_dir);
	Path::new(&dir).join("crashes.json").to_string_lossy().into_owned()
}

fn crash_record_from_value(value: &Value) -> Option<CrashRecord> {
	let object = value.as_object()?;
	let timestamp = object.get("timestamp")?.as_str()?.to_string();
	let message = object.get("message")?.as_str()?.to_string();
	Some(CrashRecord {
		timestamp,
		version: object.get("version").and_then(Value::as_str).unwrap_or("").to_string(),
		kind: object.get("kind").and_then(Value::as_str).unwrap_or("").to_string(),
		message,
		stack: object.get("stack").and_then(Value::as_str).map(str::to_string),
		session_file: object.get("sessionFile").and_then(Value::as_str).map(str::to_string),
		cwd: object.get("cwd").and_then(Value::as_str).unwrap_or("").to_string(),
		notified: object.get("notified").and_then(Value::as_bool),
	})
}

pub fn read_crash_log(path: Option<&str>) -> Vec<CrashRecord> {
	let path = path.map(str::to_string).unwrap_or_else(|| crash_log_path(None));
	let Ok(content) = fs::read_to_string(path) else {
		return Vec::new();
	};
	let Ok(Value::Array(records)) = serde_json::from_str::<Value>(&content) else {
		return Vec::new();
	};
	records.iter().filter_map(crash_record_from_value).collect()
}

fn write_crash_log(records: &[CrashRecord], path: &str) -> Result<(), String> {
	let path = Path::new(path);
	if let Some(parent) = path.parent()
		&& !parent.as_os_str().is_empty()
	{
		fs::create_dir_all(parent).map_err(|error| error.to_string())?;
	}
	let mut json = serde_json::to_string_pretty(records).map_err(|error| error.to_string())?;
	json.push('\n');
	fs::write(path, json).map_err(|error| error.to_string())
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ExtensionStackMetadata {
	pub path: String,
	pub resolved_path: String,
	pub source_info: SourceInfo,
}

fn normalize_stack_path(value: &str) -> String {
	value.replace('\\', "/").trim_end_matches('/').to_string()
}

fn stack_contains_path(stack: &str, target_path: &str, include_descendants: bool) -> bool {
	let target = normalize_stack_path(target_path);
	if target.is_empty() || is_synthetic_path(&target) {
		return false;
	}
	let case_insensitive = target.as_bytes().get(1) == Some(&b':')
		&& target.as_bytes().first().is_some_and(|byte| byte.is_ascii_alphabetic());
	let (haystack, needle) = if case_insensitive {
		(stack.to_lowercase(), target.to_lowercase())
	} else {
		(stack.to_string(), target)
	};
	if include_descendants {
		return haystack.contains(&format!("{needle}/"));
	}
	let mut start = 0;
	while let Some(found) = haystack[start..].find(&needle) {
		let index = start + found;
		let next = haystack[index + needle.len()..].chars().next();
		if next.is_none() || matches!(next, Some(':' | ')')) || next.is_some_and(char::is_whitespace) {
			return true;
		}
		start = index + needle.len();
	}
	false
}

fn decode_uri(value: &str) -> String {
	// Minimal percent-decoding for stack paths; invalid sequences stay literal.
	let bytes = value.as_bytes();
	let mut result = String::with_capacity(value.len());
	let mut index = 0;
	while index < bytes.len() {
		if bytes[index] == b'%' && index + 2 < bytes.len() {
			let hex = &value[index + 1..index + 3];
			if let Ok(byte) = u8::from_str_radix(hex, 16) {
				result.push(byte as char);
				index += 3;
				continue;
			}
		}
		result.push(bytes[index] as char);
		index += 1;
	}
	result
}

fn is_js_file(path: &str) -> bool {
	let lower = path.to_lowercase();
	[".ts", ".js", ".mts", ".mjs", ".cts", ".cjs"]
		.iter()
		.any(|suffix| lower.ends_with(suffix))
}

fn is_index_js_file(path: &str) -> bool {
	let lower = path.to_lowercase();
	[
		"/index.ts",
		"/index.js",
		"/index.mts",
		"/index.mjs",
		"/index.cts",
		"/index.cjs",
	]
	.iter()
	.any(|suffix| lower.ends_with(suffix))
}

/// Find extension source files present in a stack trace, returning unique labels.
pub fn find_extension_stack_matches(stack: Option<&str>, extensions: &[ExtensionStackMetadata]) -> Vec<String> {
	let Some(stack) = stack else {
		return Vec::new();
	};
	let lines: Vec<String> = stack
		.split('\n')
		.skip(1)
		.filter(|line| {
			let trimmed = line.trim_start();
			line.len() != trimmed.len() && trimmed.starts_with("at ")
		})
		.map(decode_uri)
		.collect();
	let normalized_stack = lines.join("\n").replace('\\', "/");
	let mut matches = Vec::new();
	let mut seen = std::collections::BTreeSet::new();

	for extension in extensions {
		let resolved_path = normalize_stack_path(&extension.resolved_path);
		let single_file_package = extension.source_info.origin == SourceOrigin::Package
			&& !extension.source_info.source.starts_with("npm:")
			&& !extension.source_info.source.starts_with("git:")
			&& !extension.source_info.source.starts_with("http://")
			&& !extension.source_info.source.starts_with("https://")
			&& !extension.source_info.source.starts_with("ssh://")
			&& is_js_file(&extension.source_info.source);
		let package_root = if extension.source_info.origin == SourceOrigin::Package
			&& !single_file_package
			&& extension.source_info.base_dir.is_some()
		{
			extension.source_info.base_dir.as_deref()
		} else {
			None
		};
		let slash_index = resolved_path.rfind('/');
		let matched = if let Some(package_root) = package_root {
			stack_contains_path(&normalized_stack, package_root, true)
		} else if is_index_js_file(&resolved_path)
			&& let Some(slash_index) = slash_index
		{
			stack_contains_path(&normalized_stack, &resolved_path[..slash_index], true)
		} else {
			stack_contains_path(&normalized_stack, &resolved_path, false)
		};
		if !matched {
			continue;
		}
		let label = if extension.source_info.origin == SourceOrigin::Package && !extension.source_info.source.is_empty()
		{
			extension.source_info.source.clone()
		} else {
			extension.path.clone()
		};
		if seen.insert(label.clone()) {
			matches.push(label);
		}
	}
	matches
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CrashInput {
	pub kind: String,
	pub message: String,
	pub stack: Option<String>,
	pub session_file: Option<String>,
	pub cwd: String,
}

/// Best-effort persistence for callers that are already crashing.
pub fn record_crash(crash: CrashInput, path: Option<&str>) -> Option<CrashRecord> {
	let path = path.map(str::to_string).unwrap_or_else(|| crash_log_path(None));
	let record = CrashRecord {
		timestamp: now_iso(),
		version: config::VERSION.to_string(),
		kind: crash.kind,
		message: crash.message,
		stack: crash.stack,
		session_file: crash.session_file,
		cwd: crash.cwd,
		notified: None,
	};
	let mut records = read_crash_log(Some(&path));
	records.push(record.clone());
	if records.len() > MAX_CRASH_RECORDS {
		records = records[records.len() - MAX_CRASH_RECORDS..].to_vec();
	}
	write_crash_log(&records, &path).ok()?;
	Some(record)
}

/// Return the newest recent crash and mark pending records as announced.
pub fn take_unnotified_crash(path: Option<&str>, now_ms: i64) -> Option<CrashRecord> {
	let path = path.map(str::to_string).unwrap_or_else(|| crash_log_path(None));
	let records = read_crash_log(Some(&path));
	let crash = records
		.iter()
		.rev()
		.find(|record| {
			record.notified != Some(true)
				&& parse_iso_ms(&record.timestamp).is_some_and(|timestamp| now_ms - timestamp <= MAX_AGE_MS)
		})
		.cloned()?;
	let updated: Vec<CrashRecord> = records
		.into_iter()
		.map(|mut record| {
			record.notified = Some(true);
			record
		})
		.collect();
	let _ = write_crash_log(&updated, &path);
	Some(crash)
}

pub fn clear_crash_log(path: Option<&str>) {
	let path = path.map(str::to_string).unwrap_or_else(|| crash_log_path(None));
	let _ = fs::remove_file(path);
}

#[cfg(test)]
mod tests {
	use super::*;
	use crate::core::source_info::SourceScope;
	use std::time::{SystemTime, UNIX_EPOCH};

	fn temp_dir(name: &str) -> std::path::PathBuf {
		let nanos = SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_nanos();
		let dir = std::env::temp_dir().join(format!("rusty-crash-log-{name}-{}-{nanos}", std::process::id()));
		let _ = fs::remove_dir_all(&dir);
		fs::create_dir_all(&dir).unwrap();
		dir
	}

	#[test]
	fn records_keeps_only_the_last_five_and_reads_legacy_records() {
		let dir = temp_dir("records");
		let path = dir.join("crashes.json");
		let path_text = path.to_string_lossy().into_owned();
		for index in 0..6 {
			record_crash(
				CrashInput {
					kind: "fatal_error".into(),
					message: format!("boom {index}"),
					stack: Some("at line".into()),
					session_file: None,
					cwd: "/tmp".into(),
				},
				Some(&path_text),
			)
			.unwrap();
		}
		let records = read_crash_log(Some(&path_text));
		assert_eq!(records.len(), MAX_CRASH_RECORDS);
		assert_eq!(records[0].message, "boom 1");
		assert_eq!(records[4].message, "boom 5");
		clear_crash_log(Some(&path_text));
		assert!(read_crash_log(Some(&path_text)).is_empty());
		let _ = fs::remove_dir_all(&dir);
	}

	#[test]
	fn takes_newest_unnotified_crash_and_marks_all_notified() {
		let dir = temp_dir("take");
		let path = dir.join("crashes.json");
		let path_text = path.to_string_lossy().into_owned();
		let record = record_crash(
			CrashInput {
				kind: "uncaught_exception".into(),
				message: "crash".into(),
				stack: None,
				session_file: Some("abc".into()),
				cwd: "/tmp".into(),
			},
			Some(&path_text),
		)
		.unwrap();
		let taken = take_unnotified_crash(Some(&path_text), parse_iso_ms(&record.timestamp).unwrap()).unwrap();
		assert_eq!(taken.message, "crash");
		assert_eq!(taken.notified, None);
		assert!(take_unnotified_crash(Some(&path_text), parse_iso_ms(&record.timestamp).unwrap()).is_none());
		assert_eq!(read_crash_log(Some(&path_text))[0].notified, Some(true));
		let _ = fs::remove_dir_all(&dir);
	}

	#[test]
	fn matches_extension_source_paths_in_stack_traces() {
		let source_info = SourceInfo {
			path: "npm:ext".into(),
			source: "npm:ext".into(),
			scope: SourceScope::User,
			origin: SourceOrigin::Package,
			base_dir: Some("/pkg".into()),
			changelog_path: None,
		};
		let extensions = vec![ExtensionStackMetadata {
			path: "/pkg/index.js".into(),
			resolved_path: "/pkg/index.js".into(),
			source_info,
		}];
		let stack = Some("Error: boom\n    at fn (/pkg/child/index.js:1:2)\n    at other");
		assert_eq!(
			find_extension_stack_matches(stack, &extensions),
			vec!["npm:ext".to_string()]
		);
		assert!(find_extension_stack_matches(Some("Error: boom\n    at fn (/other/x.js:1:2)"), &extensions).is_empty());
	}
}
