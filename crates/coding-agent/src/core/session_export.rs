//! Port of `packages/coding-agent/src/core/session-export.ts`.

use std::path::Path;

use serde_json::{Map, Value};

use crate::core::session_manager::{CURRENT_SESSION_VERSION, SessionManager};
use crate::utils::paths::{PathInputOptions, resolve_path};
use crate::utils::time::now_iso;

/// Build extra entries after the branch (`parentId`, `timestamp`).
pub type TrailingEntries<'a> = dyn Fn(Option<&str>, &str) -> Vec<Value> + 'a;

/// Serialize the current branch and optional export-only entries as JSONL.
pub fn serialize_session_branch(
	session_manager: &SessionManager,
	create_trailing_entries: Option<&TrailingEntries<'_>>,
) -> String {
	let timestamp = now_iso();
	let mut entries: Vec<Value> = vec![Value::Object(Map::from_iter([
		("type".to_string(), Value::String("session".into())),
		("version".to_string(), Value::Number(CURRENT_SESSION_VERSION.into())),
		(
			"id".to_string(),
			Value::String(session_manager.get_session_id().to_string()),
		),
		("timestamp".to_string(), Value::String(timestamp.clone())),
		("cwd".to_string(), Value::String(session_manager.get_cwd().to_string())),
	]))];
	let mut parent_id: Option<String> = None;
	for entry in session_manager.get_branch(None) {
		let mut object = entry;
		object.insert(
			"parentId".into(),
			parent_id.clone().map(Value::String).unwrap_or(Value::Null),
		);
		parent_id = object.get("id").and_then(Value::as_str).map(str::to_string);
		entries.push(Value::Object(object));
	}
	if let Some(trailing) = create_trailing_entries {
		entries.extend(trailing(parent_id.as_deref(), &timestamp));
	}
	let mut output = entries
		.iter()
		.map(|entry| serde_json::to_string(entry).expect("entry serializes"))
		.collect::<Vec<_>>()
		.join("\n");
	output.push('\n');
	output
}

/// Write the current session branch and optional export-only entries as JSONL.
pub fn export_session_to_jsonl(
	session_manager: &SessionManager,
	output_path: Option<&str>,
	create_trailing_entries: Option<&TrailingEntries<'_>>,
) -> String {
	let default_name = format!("session-{}.jsonl", now_iso().replace([':', '.'], "-"));
	let cwd = std::env::current_dir()
		.map(|path| path.to_string_lossy().into_owned())
		.unwrap_or_default();
	let file_path = resolve_path(output_path.unwrap_or(&default_name), &cwd, &PathInputOptions::default());
	if let Some(parent) = Path::new(&file_path).parent() {
		let _ = std::fs::create_dir_all(parent);
	}
	let _ = std::fs::write(
		&file_path,
		serialize_session_branch(session_manager, create_trailing_entries),
	);
	file_path
}

#[cfg(test)]
mod tests {
	use super::*;

	#[test]
	fn serializes_header_and_trailing_entries() {
		let mut manager = SessionManager::in_memory("/tmp/project").unwrap();
		let _ = manager.new_session(&Default::default());
		let output = serialize_session_branch(
			&manager,
			Some(&|parent, _timestamp| {
				vec![serde_json::json!({
					"type": "message",
					"id": "trailing",
					"parentId": parent,
				})]
			}),
		);
		let lines: Vec<&str> = output.trim_end().split('\n').collect();
		let header: Value = serde_json::from_str(lines[0]).unwrap();
		assert_eq!(header["type"], "session");
		assert_eq!(header["version"], CURRENT_SESSION_VERSION);
		let trailing: Value = serde_json::from_str(lines.last().unwrap()).unwrap();
		assert_eq!(trailing["id"], "trailing");
	}
}
