//! Port of `packages/coding-agent/src/core/session-manager.ts`.
//!
//! Entries are modeled as JSON objects (`serde_json::Map`) rather than typed
//! messages: message payloads live in `rusty-ai`/`rusty-agent` and are a trust
//! boundary in the reference too (`session files written by older versions`).
//! The tree, header, migrations, and file layout are ported exactly; the
//! LLM-facing projection (`buildSessionContext`) needs the message schema and is
//! tracked separately.

use std::collections::BTreeMap;
use std::fs;
use std::io::{BufRead, BufReader, Write};
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use rusty_ai::utils::transcript::get_current_system_message;
use rusty_ai::utils::uuid::uuidv7;
use serde_json::{Map, Value};
use tokio_util::sync::CancellationToken;

use crate::config;
use crate::core::compaction::{
	SessionContext, SessionProjection, build_context_entries as build_context_entries_from_path,
	build_session_context as build_session_context_from_path,
	build_session_projection as build_session_projection_from_path, convert_to_llm,
};
use crate::migrations::encode_session_path_component;
use crate::utils::paths::{PathInputOptions, normalize_path, paths_equal, resolve_path};
use crate::utils::text::strip_bom;
use crate::utils::time::now_iso;

/// Progress callback used by session listing APIs.
pub type SessionProgressCallback<'a> = &'a dyn Fn(usize, usize, Option<&[SessionInfo]>);

/// Session file schema version written by this build.
pub const CURRENT_SESSION_VERSION: i64 = 3;

/// One entry in a session file (header or tree node); a JSON object.
pub type SessionEntry = Map<String, Value>;

/// A node in the session tree returned by [`SessionManager::get_tree`].
#[derive(Debug, Clone, PartialEq)]
pub struct SessionTreeNode {
	pub entry: SessionEntry,
	pub children: Vec<SessionTreeNode>,
	pub label: Option<String>,
	pub label_timestamp: Option<String>,
}

/// Session metadata shown by session selectors and RPC session listing.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SessionInfo {
	pub path: String,
	pub id: String,
	pub cwd: String,
	pub name: Option<String>,
	pub parent_session_path: Option<String>,
	pub created: i64,
	pub modified: i64,
	pub message_count: usize,
	pub first_message: String,
	pub all_messages_text: String,
}

impl SessionInfo {
	pub fn modified_ms(&self) -> Option<i64> {
		Some(self.modified)
	}
}

/// Options for [`SessionManager::new_session`].
#[derive(Debug, Clone, Default)]
pub struct NewSessionOptions {
	pub id: Option<String>,
	pub parent_session: Option<String>,
}

fn default_session_dir_path(cwd: &str, agent_dir: Option<&str>) -> String {
	let resolved = resolve_path(cwd, cwd, &PathInputOptions::default());
	let safe_path = encode_session_path_component(&resolved);
	let agent_dir = agent_dir
		.map(|dir| resolve_path(dir, dir, &PathInputOptions::default()))
		.unwrap_or_else(config::get_agent_dir);
	Path::new(&agent_dir)
		.join("sessions")
		.join(safe_path)
		.to_string_lossy()
		.into_owned()
}

fn default_session_dir(cwd: &str) -> String {
	default_session_dir_path(cwd, None)
}

/// The default persisted session directory for `cwd`, created if needed.
pub fn get_default_session_dir(cwd: &str, agent_dir: Option<&str>) -> String {
	let dir = default_session_dir_path(cwd, agent_dir);
	let _ = fs::create_dir_all(&dir);
	dir
}

/// Validate a user-supplied session id, mirroring `assertValidSessionId`.
pub fn assert_valid_session_id(id: &str) -> Result<(), String> {
	let bytes = id.as_bytes();
	let is_valid = !bytes.is_empty()
		&& bytes
			.iter()
			.all(|byte| byte.is_ascii_alphanumeric() || *byte == b'.' || *byte == b'_' || *byte == b'-')
		&& bytes.first().map(u8::is_ascii_alphanumeric).unwrap_or(false)
		&& bytes.last().map(u8::is_ascii_alphanumeric).unwrap_or(false);
	if is_valid {
		Ok(())
	} else {
		Err("Session id must be non-empty, contain only alphanumeric characters, '-', '_', and '.', and start and end with an alphanumeric character".to_string())
	}
}

fn generate_id(by_id: &BTreeMap<String, SessionEntry>) -> String {
	use rand::Rng;
	for _ in 0..100 {
		let mut bytes = [0u8; 4];
		rand::rng().fill(&mut bytes);
		let id: String = bytes.iter().map(|byte| format!("{byte:02x}")).collect();
		if !by_id.contains_key(&id) {
			return id;
		}
	}
	random_uuid_v4()
}

fn generate_unique_id(by_id: &BTreeMap<String, SessionEntry>, extra: &std::collections::BTreeSet<String>) -> String {
	use rand::Rng;
	for _ in 0..100 {
		let mut bytes = [0u8; 4];
		rand::rng().fill(&mut bytes);
		let id: String = bytes.iter().map(|byte| format!("{byte:02x}")).collect();
		if !by_id.contains_key(&id) && !extra.contains(&id) {
			return id;
		}
	}
	random_uuid_v4()
}

fn random_uuid_v4() -> String {
	use rand::Rng;
	let mut bytes = [0u8; 16];
	rand::rng().fill(&mut bytes);
	bytes[6] = (bytes[6] & 0x0f) | 0x40;
	bytes[8] = (bytes[8] & 0x3f) | 0x80;
	let hex: String = bytes.iter().map(|byte| format!("{byte:02x}")).collect();
	format!(
		"{}-{}-{}-{}-{}",
		&hex[0..8],
		&hex[8..12],
		&hex[12..16],
		&hex[16..20],
		&hex[20..32]
	)
}

fn entry_type(entry: &SessionEntry) -> Option<&str> {
	entry.get("type").and_then(Value::as_str)
}

fn sanitize_session_name(name: &str) -> String {
	let mut out = String::new();
	let mut in_newline = false;
	for ch in name.chars() {
		if ch == '\r' || ch == '\n' {
			if !in_newline {
				out.push(' ');
				in_newline = true;
			}
		} else {
			in_newline = false;
			out.push(ch);
		}
	}
	out.trim().to_string()
}

fn now_ms() -> i64 {
	SystemTime::now()
		.duration_since(UNIX_EPOCH)
		.map(|duration| duration.as_millis() as i64)
		.unwrap_or(0)
}

fn entry_str<'a>(entry: &'a SessionEntry, key: &str) -> Option<&'a str> {
	entry.get(key).and_then(Value::as_str)
}

/// Parse JSONL session content, skipping malformed lines.
pub fn parse_session_entries(content: &str) -> Vec<SessionEntry> {
	let mut entries = Vec::new();
	for line in content.trim().split('\n') {
		if line.trim().is_empty() {
			continue;
		}
		if let Ok(Value::Object(entry)) = serde_json::from_str::<Value>(line) {
			entries.push(entry);
		}
	}
	entries
}

/// Load entries from a session file, validating the session header.
pub fn load_entries_from_file(file_path: &str) -> Vec<SessionEntry> {
	let resolved = normalize_path(file_path, &PathInputOptions::default());
	let path = Path::new(&resolved);
	if !path.exists() {
		return Vec::new();
	}
	let Ok(content) = fs::read_to_string(path) else {
		return Vec::new();
	};
	let entries = parse_session_entries(strip_bom(&content));
	if entries.is_empty() {
		return entries;
	}
	let header = &entries[0];
	if entry_type(header) != Some("session") || entry_str(header, "id").is_none() {
		return Vec::new();
	}
	if !content.is_empty()
		&& !content.ends_with('\n')
		&& let Ok(mut file) = fs::OpenOptions::new().append(true).open(path)
	{
		let _ = file.write_all(b"\n");
	}
	entries
}

fn read_session_header(file_path: &Path) -> Option<SessionEntry> {
	use std::io::Read;
	let file = fs::File::open(file_path).ok()?;
	let mut content = String::new();
	file.take(1_048_577).read_to_string(&mut content).ok()?;
	let bytes = content.as_bytes();
	if bytes.len() > 1_048_576 && !content.contains('\n') {
		return None;
	}
	for line in content.lines() {
		let trimmed = line.trim();
		if trimmed.is_empty() {
			continue;
		}
		let Ok(Value::Object(entry)) = serde_json::from_str::<Value>(trimmed) else {
			continue;
		};
		return (entry_type(&entry) == Some("session") && entry_str(&entry, "id").is_some()).then_some(entry);
	}
	None
}

fn session_cwd_matches(header_cwd: Option<&str>, resolved_cwd: &str) -> bool {
	let Some(header_cwd) = header_cwd.filter(|cwd| !cwd.is_empty()) else {
		return false;
	};
	let resolved_header_cwd = resolve_path(header_cwd, header_cwd, &PathInputOptions::default());
	paths_equal(&resolved_header_cwd, resolved_cwd)
}

/// Find the most recent session file in a session directory, optionally filtered by cwd.
pub fn find_most_recent_session(session_dir: &str, cwd: Option<&str>) -> Option<String> {
	let resolved_dir = normalize_path(session_dir, &PathInputOptions::default());
	let resolved_cwd = cwd.map(|cwd| resolve_path(cwd, cwd, &PathInputOptions::default()));
	let entries = fs::read_dir(&resolved_dir).ok()?;
	let mut files: Vec<(PathBuf, SystemTime)> = Vec::new();
	for entry in entries.flatten() {
		let path = entry.path();
		if path.extension().and_then(|ext| ext.to_str()) != Some("jsonl") {
			continue;
		}
		let Ok(metadata) = fs::metadata(&path) else {
			continue;
		};
		files.push((path, metadata.modified().unwrap_or(UNIX_EPOCH)));
	}
	files.sort_by_key(|(_, modified)| std::cmp::Reverse(*modified));
	for (path, _) in files {
		let Some(header) = read_session_header(&path) else {
			continue;
		};
		if let Some(resolved_cwd) = &resolved_cwd
			&& !session_cwd_matches(entry_str(&header, "cwd"), resolved_cwd)
		{
			continue;
		}
		return Some(path.to_string_lossy().into_owned());
	}
	None
}

fn migrate_to_current_version(entries: &mut [SessionEntry]) -> bool {
	let version = entries
		.iter()
		.find(|entry| entry_type(entry) == Some("session"))
		.and_then(|header| header.get("version"))
		.and_then(Value::as_i64)
		.unwrap_or(1);
	if version >= CURRENT_SESSION_VERSION {
		return false;
	}
	if version < 2 {
		migrate_v1_to_v2(entries);
	}
	if version < 3 {
		migrate_v2_to_v3(entries);
	}
	true
}

fn migrate_v1_to_v2(entries: &mut [SessionEntry]) {
	let mut ids: BTreeMap<String, SessionEntry> = BTreeMap::new();
	let mut prev_id: Option<String> = None;
	let mut index_to_id: BTreeMap<usize, String> = BTreeMap::new();
	for (position, entry) in entries.iter_mut().enumerate() {
		if entry_type(entry) == Some("session") {
			entry.insert("version".to_string(), Value::from(2));
			continue;
		}
		let id = generate_id(&ids);
		entry.insert("id".to_string(), Value::String(id.clone()));
		match &prev_id {
			Some(parent) => entry.insert("parentId".to_string(), Value::String(parent.clone())),
			None => entry.insert("parentId".to_string(), Value::Null),
		};
		index_to_id.insert(position, id.clone());
		ids.insert(id.clone(), entry.clone());
		prev_id = Some(id);
	}
	// Convert firstKeptEntryIndex -> firstKeptEntryId for compactions.
	for entry in entries.iter_mut() {
		if entry_type(entry) == Some("compaction") {
			let index = entry
				.get("firstKeptEntryIndex")
				.and_then(Value::as_u64)
				.map(|value| value as usize);
			if let Some(index) = index {
				if let Some(target_id) = index_to_id.get(&index) {
					entry.insert("firstKeptEntryId".to_string(), Value::String(target_id.clone()));
				}
				entry.remove("firstKeptEntryIndex");
			}
		}
	}
}

/// Run all session-file migrations in place.
pub fn migrate_session_entries(entries: &mut [SessionEntry]) -> bool {
	migrate_to_current_version(entries)
}

fn migrate_v2_to_v3(entries: &mut [SessionEntry]) {
	for entry in entries.iter_mut() {
		if entry_type(entry) == Some("session") {
			entry.insert("version".to_string(), Value::from(3));
			continue;
		}
		if entry_type(entry) == Some("message")
			&& let Some(Value::Object(message)) = entry.get_mut("message")
			&& message.get("role").and_then(Value::as_str) == Some("hookMessage")
		{
			message.insert("role".to_string(), Value::String("custom".to_string()));
		}
	}
}

/// Latest compaction entry, if any.
pub fn get_latest_compaction_entry(entries: &[SessionEntry]) -> Option<&SessionEntry> {
	entries
		.iter()
		.rev()
		.find(|entry| entry_type(entry) == Some("compaction"))
}

/// Manages conversation sessions as append-only trees stored in JSONL files.
#[derive(Clone)]
pub struct SessionManager {
	session_id: String,
	session_file: Option<PathBuf>,
	session_dir: Option<PathBuf>,
	custom_session_dir: Option<String>,
	cwd: String,
	persist: bool,
	flushed: bool,
	file_entries: Vec<SessionEntry>,
	by_id: BTreeMap<String, SessionEntry>,
	labels_by_id: BTreeMap<String, String>,
	label_timestamps_by_id: BTreeMap<String, String>,
	leaf_id: Option<String>,
}

impl SessionManager {
	/// Construct a manager with the reference constructor semantics.
	pub fn new(
		cwd: &str,
		custom_session_dir: Option<&str>,
		session_file: Option<&str>,
		persist: bool,
		options: &NewSessionOptions,
	) -> Result<Self, String> {
		let resolved_cwd = resolve_path(cwd, cwd, &PathInputOptions::default());
		let default_dir = default_session_dir(&resolved_cwd);
		let custom_dir = custom_session_dir
			.map(|dir| resolve_path(dir, dir, &PathInputOptions::default()))
			.filter(|dir| !paths_equal(dir, &default_dir));
		let session_dir = if persist {
			Some(PathBuf::from(custom_dir.clone().unwrap_or(default_dir)))
		} else {
			None
		};
		let mut manager = SessionManager {
			session_id: String::new(),
			session_file: None,
			session_dir,
			custom_session_dir: custom_dir,
			cwd: resolved_cwd,
			persist,
			flushed: false,
			file_entries: Vec::new(),
			by_id: BTreeMap::new(),
			labels_by_id: BTreeMap::new(),
			label_timestamps_by_id: BTreeMap::new(),
			leaf_id: None,
		};
		if let Some(file) = session_file {
			manager.set_session_file(file)?;
		} else {
			manager.new_session(options)?;
		}
		Ok(manager)
	}

	/// Create a persisted session for `cwd`.
	pub fn create(cwd: &str) -> Result<Self, String> {
		Self::new(cwd, None, None, true, &NewSessionOptions::default())
	}

	/// Create a persisted session with an optional session directory and new-session options.
	pub fn create_with(
		cwd: &str,
		session_dir: Option<&str>,
		options: Option<&NewSessionOptions>,
	) -> Result<Self, String> {
		let default_options = NewSessionOptions::default();
		Self::new(cwd, session_dir, None, true, options.unwrap_or(&default_options))
	}

	/// Create an in-memory session for `cwd`.
	pub fn in_memory(cwd: &str) -> Result<Self, String> {
		Self::new(cwd, None, None, false, &NewSessionOptions::default())
	}

	/// Open an existing session file, using its header cwd when present.
	pub fn open(session_file: &str) -> Result<Self, String> {
		Self::open_with(session_file, None, None)
	}

	/// Open a session file with an optional custom session directory and cwd override.
	pub fn open_with(
		session_file: &str,
		session_dir: Option<&str>,
		cwd_override: Option<&str>,
	) -> Result<Self, String> {
		let resolved = PathBuf::from(resolve_path(session_file, session_file, &PathInputOptions::default()));
		let cwd = match cwd_override {
			Some(cwd) => resolve_path(cwd, cwd, &PathInputOptions::default()),
			None => {
				let header_cwd =
					read_session_header(&resolved).and_then(|header| entry_str(&header, "cwd").map(str::to_string));
				header_cwd.unwrap_or_else(|| {
					std::env::current_dir()
						.map(|dir| dir.to_string_lossy().into_owned())
						.unwrap_or_else(|_| ".".to_string())
				})
			}
		};
		Self::new(
			&cwd,
			session_dir,
			Some(&resolved.to_string_lossy()),
			true,
			&NewSessionOptions::default(),
		)
	}

	/// Continue the most recent session for `cwd`, or create a new one.
	pub fn continue_recent(cwd: &str, session_dir: Option<&str>) -> Result<Self, String> {
		let default_dir = default_session_dir(cwd);
		let dir = session_dir
			.map(|dir| normalize_path(dir, &PathInputOptions::default()))
			.unwrap_or_else(|| default_dir.clone());
		let filter_cwd = session_dir.is_some() && !paths_equal(&dir, &default_dir);
		if let Some(most_recent) = find_most_recent_session(&dir, filter_cwd.then_some(cwd)) {
			return Self::new(
				cwd,
				session_dir,
				Some(&most_recent),
				true,
				&NewSessionOptions::default(),
			);
		}
		Self::new(cwd, session_dir, None, true, &NewSessionOptions::default())
	}

	/// Fork a session from another project directory into `target_cwd`.
	pub fn fork_from(
		source_path: &str,
		target_cwd: &str,
		session_dir: Option<&str>,
		options: &NewSessionOptions,
	) -> Result<Self, String> {
		let resolved_source = resolve_path(source_path, source_path, &PathInputOptions::default());
		let resolved_target = resolve_path(target_cwd, target_cwd, &PathInputOptions::default());
		let source_entries = load_entries_from_file(&resolved_source);
		if source_entries.is_empty() {
			return Err(format!(
				"Cannot fork: source session file is empty or invalid: {resolved_source}"
			));
		}
		if !source_entries.iter().any(|entry| entry_type(entry) == Some("session")) {
			return Err(format!("Cannot fork: source session has no header: {resolved_source}"));
		}
		let default_dir = default_session_dir(&resolved_target);
		let dir = session_dir
			.map(|dir| normalize_path(dir, &PathInputOptions::default()))
			.unwrap_or(default_dir);
		if !Path::new(&dir).exists() {
			fs::create_dir_all(&dir).map_err(|error| error.to_string())?;
		}
		if let Some(id) = &options.id {
			assert_valid_session_id(id)?;
		}
		let new_session_id = options.id.clone().unwrap_or_else(|| uuidv7(None));
		let timestamp = now_iso();
		let file_timestamp = timestamp.replace([':', '.'], "-");
		let new_session_file = Path::new(&dir).join(format!("{file_timestamp}_{new_session_id}.jsonl"));
		let mut header = Map::new();
		header.insert("type".to_string(), Value::String("session".to_string()));
		header.insert("version".to_string(), Value::from(CURRENT_SESSION_VERSION));
		header.insert("id".to_string(), Value::String(new_session_id));
		header.insert("timestamp".to_string(), Value::String(timestamp));
		header.insert("cwd".to_string(), Value::String(resolved_target.clone()));
		header.insert("parentSession".to_string(), Value::String(resolved_source.clone()));
		let mut file = fs::OpenOptions::new()
			.write(true)
			.create_new(true)
			.open(&new_session_file)
			.map_err(|error| error.to_string())?;
		file.write_all(format!("{}\n", Value::Object(header)).as_bytes())
			.map_err(|error| error.to_string())?;
		for entry in &source_entries {
			if entry_type(entry) == Some("session") {
				continue;
			}
			file.write_all(
				format!(
					"{}\n",
					serde_json::to_string(&Value::Object(entry.clone())).map_err(|error| error.to_string())?
				)
				.as_bytes(),
			)
			.map_err(|error| error.to_string())?;
		}
		Self::new(
			&resolved_target,
			session_dir,
			Some(&new_session_file.to_string_lossy()),
			true,
			&NewSessionOptions::default(),
		)
	}

	/// List sessions for `cwd`, optionally in a custom directory, with metadata.
	pub async fn list(
		cwd: &str,
		session_dir: Option<&str>,
		on_progress: Option<SessionProgressCallback<'_>>,
		signal: Option<&CancellationToken>,
	) -> Result<Vec<SessionInfo>, String> {
		let default_dir = default_session_dir(cwd);
		let dir = session_dir
			.map(|dir| normalize_path(dir, &PathInputOptions::default()))
			.unwrap_or_else(|| get_default_session_dir(cwd, None));
		let filter_cwd = session_dir.is_some() && !paths_equal(&dir, &default_dir);
		let resolved_cwd = resolve_path(cwd, cwd, &PathInputOptions::default());
		let raw = list_sessions_from_dir(Path::new(&dir), on_progress, signal)?;
		let sessions = raw
			.into_iter()
			.filter(|session| !filter_cwd || session_cwd_matches(Some(&session.cwd), &resolved_cwd))
			.collect();
		Ok(sort_session_infos(sessions))
	}

	/// List sessions across all project directories under the agent sessions directory.
	pub async fn list_all(
		session_dir: Option<&str>,
		on_progress: Option<SessionProgressCallback<'_>>,
		signal: Option<&CancellationToken>,
	) -> Result<Vec<SessionInfo>, String> {
		abort_if_cancelled(signal)?;
		if let Some(dir) = session_dir {
			let dir = normalize_path(dir, &PathInputOptions::default());
			return Ok(sort_session_infos(list_sessions_from_dir(
				Path::new(&dir),
				on_progress,
				signal,
			)?));
		}
		let sessions_dir = PathBuf::from(config::get_sessions_dir());
		if !sessions_dir.exists() {
			return Ok(Vec::new());
		}
		let Ok(entries) = fs::read_dir(&sessions_dir) else {
			return Ok(Vec::new());
		};
		let mut files: Vec<(PathBuf, Option<SystemTime>)> = Vec::new();
		for entry in entries.flatten() {
			let dir = entry.path();
			let is_dir = entry.file_type().map(|ty| ty.is_dir()).unwrap_or(false)
				|| fs::metadata(&dir).map(|meta| meta.is_dir()).unwrap_or(false);
			if !is_dir {
				continue;
			}
			let Ok(children) = fs::read_dir(&dir) else {
				continue;
			};
			for child in children.flatten() {
				let path = child.path();
				if path.extension().and_then(|ext| ext.to_str()) == Some("jsonl") {
					let mtime = child.metadata().and_then(|meta| meta.modified()).ok();
					files.push((path, mtime));
				}
			}
		}
		files.sort_by(|(a_path, a_mtime), (b_path, b_mtime)| {
			let a_name = a_path
				.file_name()
				.map(|name| name.to_string_lossy().into_owned())
				.unwrap_or_default();
			let b_name = b_path
				.file_name()
				.map(|name| name.to_string_lossy().into_owned())
				.unwrap_or_default();
			match (b_mtime, a_mtime) {
				(Some(left), Some(right)) => left.cmp(right).then_with(|| b_name.cmp(&a_name)),
				(Some(_), None) => std::cmp::Ordering::Less,
				(None, Some(_)) => std::cmp::Ordering::Greater,
				(None, None) => b_name.cmp(&a_name),
			}
		});
		let total = files.len();
		let mut partial: Vec<SessionInfo> = Vec::new();
		let mut results: Vec<SessionInfo> = Vec::new();
		let mut first_candidate_loaded = false;
		for (index, (file, mtime)) in files.iter().enumerate() {
			abort_if_cancelled(signal)?;
			let info = build_session_info(file, *mtime);
			let loaded = index + 1;
			if index == 0 {
				first_candidate_loaded = true;
			}
			if let Some(info) = info {
				partial.push(info.clone());
				results.push(info);
			}
			if let Some(on_progress) = on_progress
				&& first_candidate_loaded
				&& (index == 0 || loaded % 100 == 0 || loaded == total)
			{
				let sorted = sort_session_infos(partial.clone());
				on_progress(loaded, total, Some(&sorted));
			}
		}
		Ok(sort_session_infos(results))
	}

	/// Find an exact session id without loading transcript bodies.
	pub fn find_by_id(cwd: &str, id: &str, session_dir: Option<&str>) -> Option<String> {
		let default_dir = default_session_dir(cwd);
		let dir = session_dir
			.map(|dir| normalize_path(dir, &PathInputOptions::default()))
			.unwrap_or(default_dir.clone());
		let filter_cwd = session_dir.is_some() && !paths_equal(&dir, &default_dir);
		let resolved_cwd = resolve_path(cwd, cwd, &PathInputOptions::default());
		for entry in fs::read_dir(&dir).ok()?.flatten() {
			let path = entry.path();
			if path.extension().and_then(|ext| ext.to_str()) != Some("jsonl") {
				continue;
			}
			let Some(header) = read_session_header(&path) else {
				continue;
			};
			if entry_str(&header, "id") != Some(id) {
				continue;
			}
			if filter_cwd && !session_cwd_matches(entry_str(&header, "cwd"), &resolved_cwd) {
				continue;
			}
			return Some(path.to_string_lossy().into_owned());
		}
		None
	}

	/// Start a fresh session, returning the file path when persisted.
	pub fn new_session(&mut self, options: &NewSessionOptions) -> Result<Option<String>, String> {
		if let Some(id) = &options.id {
			assert_valid_session_id(id)?;
		}
		self.session_id = options.id.clone().unwrap_or_else(|| uuidv7(None));
		let timestamp = now_iso();
		let mut header = Map::new();
		header.insert("type".to_string(), Value::String("session".to_string()));
		header.insert("version".to_string(), Value::from(CURRENT_SESSION_VERSION));
		header.insert("id".to_string(), Value::String(self.session_id.clone()));
		header.insert("timestamp".to_string(), Value::String(timestamp.clone()));
		header.insert("cwd".to_string(), Value::String(self.cwd.clone()));
		if let Some(parent) = &options.parent_session {
			header.insert("parentSession".to_string(), Value::String(parent.clone()));
		}
		self.file_entries = vec![header];
		self.by_id.clear();
		self.labels_by_id.clear();
		self.label_timestamps_by_id.clear();
		self.leaf_id = None;
		self.flushed = false;

		if self.persist {
			let file_timestamp = timestamp.replace([':', '.'], "-");
			if let Some(dir) = &self.session_dir {
				self.session_file = Some(dir.join(format!("{file_timestamp}_{}.jsonl", self.session_id)));
			}
		}
		Ok(self
			.session_file
			.as_ref()
			.map(|path| path.to_string_lossy().into_owned()))
	}

	/// Switch to a different session file.
	pub fn set_session_file(&mut self, session_file: &str) -> Result<(), String> {
		let resolved = PathBuf::from(resolve_path(session_file, session_file, &PathInputOptions::default()));
		self.session_file = Some(resolved.clone());
		if resolved.exists() {
			let mut entries = load_entries_from_file(&resolved.to_string_lossy());
			if entries.is_empty() {
				if fs::metadata(&resolved).map(|m| m.len()).unwrap_or(0) > 0 {
					return Err(format!(
						"Session file is not a valid {} session: {}",
						config::APP_NAME,
						resolved.display()
					));
				}
				self.new_session(&NewSessionOptions::default())?;
				self.session_file = Some(resolved);
				self.rewrite_file()?;
				self.flushed = true;
				return Ok(());
			}
			self.load_entries(&mut entries)?;
			self.flushed = true;
		} else {
			self.new_session(&NewSessionOptions::default())?;
			self.session_file = Some(resolved);
		}
		Ok(())
	}

	fn load_entries(&mut self, entries: &mut [SessionEntry]) -> Result<(), String> {
		let header_id = entries
			.iter()
			.find(|entry| entry_type(entry) == Some("session"))
			.and_then(|header| entry_str(header, "id").map(str::to_string));
		if let Some(header_id) = header_id {
			self.file_entries = entries.to_vec();
			self.session_id = header_id;
			if migrate_to_current_version(&mut self.file_entries) {
				self.rewrite_file()?;
			}
		} else {
			self.new_session(&NewSessionOptions::default())?;
			self.file_entries.extend(entries.iter().cloned());
		}
		self.build_index();
		Ok(())
	}

	fn build_index(&mut self) {
		self.by_id.clear();
		self.labels_by_id.clear();
		self.label_timestamps_by_id.clear();
		self.leaf_id = None;
		for entry in &self.file_entries {
			if entry_type(entry) == Some("session") {
				continue;
			}
			let Some(id) = entry_str(entry, "id").map(str::to_string) else {
				continue;
			};
			self.leaf_id = Some(id.clone());
			if entry_type(entry) == Some("label")
				&& let Some(target) = entry_str(entry, "targetId").map(str::to_string)
			{
				match entry_str(entry, "label") {
					Some(label) => {
						self.labels_by_id.insert(target.clone(), label.to_string());
						if let Some(timestamp) = entry_str(entry, "timestamp") {
							self.label_timestamps_by_id.insert(target, timestamp.to_string());
						}
					}
					None => {
						self.labels_by_id.remove(&target);
						self.label_timestamps_by_id.remove(&target);
					}
				}
			}
			self.by_id.insert(id, entry.clone());
		}
	}

	fn rewrite_file(&self) -> Result<(), String> {
		let Some(session_file) = &self.session_file else {
			return Ok(());
		};
		if !self.persist {
			return Ok(());
		}
		if let Some(parent) = session_file.parent() {
			fs::create_dir_all(parent).map_err(|e| e.to_string())?;
		}
		let mut buffer = String::new();
		for entry in &self.file_entries {
			buffer.push_str(&serde_json::to_string(entry).map_err(|e| e.to_string())?);
			buffer.push('\n');
		}
		fs::write(session_file, buffer).map_err(|e| e.to_string())
	}

	fn has_conversation(&self) -> bool {
		self.file_entries.iter().any(|entry| {
			entry_type(entry) == Some("message")
				&& matches!(
					entry
						.get("message")
						.and_then(Value::as_object)
						.and_then(|message| message.get("role"))
						.and_then(Value::as_str),
					Some("user" | "assistant")
				)
		})
	}

	fn persist_entry(&mut self, entry: &SessionEntry) -> Result<(), String> {
		if !self.persist {
			return Ok(());
		}
		let Some(session_file) = self.session_file.clone() else {
			return Ok(());
		};
		if !self.flushed {
			if !self.has_conversation() {
				return Ok(());
			}
			if let Some(parent) = session_file.parent() {
				fs::create_dir_all(parent).map_err(|error| error.to_string())?;
			}
			let mut buffer = String::new();
			for file_entry in &self.file_entries {
				buffer.push_str(&serde_json::to_string(file_entry).map_err(|error| error.to_string())?);
				buffer.push('\n');
			}
			let mut file = fs::OpenOptions::new()
				.write(true)
				.create_new(true)
				.open(&session_file)
				.map_err(|error| error.to_string())?;
			file.write_all(buffer.as_bytes()).map_err(|error| error.to_string())?;
			self.flushed = true;
			return Ok(());
		}
		if let Some(parent) = session_file.parent() {
			fs::create_dir_all(parent).map_err(|error| error.to_string())?;
		}
		let line = serde_json::to_string(entry).map_err(|error| error.to_string())?;
		let mut file = fs::OpenOptions::new()
			.create(true)
			.append(true)
			.open(&session_file)
			.map_err(|error| error.to_string())?;
		file.write_all(format!("{line}\n").as_bytes())
			.map_err(|error| error.to_string())
	}

	fn append_entry(&mut self, entry: SessionEntry) -> Result<String, String> {
		let previous_leaf = self.leaf_id.clone();
		let id = entry_str(&entry, "id").map(str::to_string).unwrap_or_default();
		self.file_entries.push(entry.clone());
		self.by_id.insert(id.clone(), entry.clone());
		self.leaf_id = Some(id.clone());
		if let Err(error) = self.persist_entry(&entry) {
			self.file_entries.pop();
			self.by_id.remove(&id);
			self.leaf_id = previous_leaf;
			return Err(error);
		}
		Ok(id)
	}

	fn base_entry(&self, entry_type_name: &str) -> SessionEntry {
		let mut entry = Map::new();
		entry.insert("type".to_string(), Value::String(entry_type_name.to_string()));
		entry.insert("id".to_string(), Value::String(generate_id(&self.by_id)));
		entry.insert(
			"parentId".to_string(),
			self.leaf_id.clone().map(Value::String).unwrap_or(Value::Null),
		);
		entry.insert("timestamp".to_string(), Value::String(now_iso()));
		entry
	}

	/// Append a message entry (message payload supplied by the caller).
	pub fn append_message(&mut self, message: Value) -> Result<String, String> {
		let mut entry = self.base_entry("message");
		entry.insert("message".to_string(), message);
		self.append_entry(entry)
	}

	/// Append a thinking-level change.
	pub fn append_thinking_level_change(&mut self, thinking_level: &str) -> Result<String, String> {
		let mut entry = self.base_entry("thinking_level_change");
		entry.insert("thinkingLevel".to_string(), Value::String(thinking_level.to_string()));
		self.append_entry(entry)
	}

	/// Append a model change.
	pub fn append_model_change(&mut self, provider: &str, model_id: &str) -> Result<String, String> {
		let mut entry = self.base_entry("model_change");
		entry.insert("provider".to_string(), Value::String(provider.to_string()));
		entry.insert("modelId".to_string(), Value::String(model_id.to_string()));
		self.append_entry(entry)
	}

	/// Append usage that does not participate in the LLM context.
	pub fn append_usage(
		&mut self,
		kind: &str,
		provider: &str,
		model: &str,
		usage: Value,
		note: Option<&str>,
	) -> Result<String, String> {
		let mut entry = self.base_entry("usage");
		entry.insert("kind".to_string(), Value::String(kind.to_string()));
		entry.insert("provider".to_string(), Value::String(provider.to_string()));
		entry.insert("model".to_string(), Value::String(model.to_string()));
		entry.insert("usage".to_string(), usage);
		if let Some(note) = note {
			entry.insert("note".to_string(), Value::String(note.to_string()));
		}
		self.append_entry(entry)
	}

	/// Append a custom entry.
	pub fn append_custom_entry(&mut self, custom_type: &str, data: Option<Value>) -> Result<String, String> {
		let mut entry = self.base_entry("custom");
		entry.insert("customType".to_string(), Value::String(custom_type.to_string()));
		if let Some(data) = data {
			entry.insert("data".to_string(), data);
		}
		self.append_entry(entry)
	}

	/// Append a label (or remove one when `label` is `None` or empty).
	pub fn append_label(&mut self, target_id: &str, label: Option<&str>) -> Result<String, String> {
		if !self.by_id.contains_key(target_id) {
			return Err(format!("Entry {target_id} not found"));
		}
		let mut entry = self.base_entry("label");
		entry.insert("targetId".to_string(), Value::String(target_id.to_string()));
		entry.insert(
			"label".to_string(),
			label.map(|l| Value::String(l.to_string())).unwrap_or(Value::Null),
		);
		let timestamp = entry_str(&entry, "timestamp").map(str::to_string);
		let id = self.append_entry(entry)?;
		match label.filter(|label| !label.is_empty()) {
			Some(label) => {
				self.labels_by_id.insert(target_id.to_string(), label.to_string());
				if let Some(timestamp) = timestamp {
					self.label_timestamps_by_id.insert(target_id.to_string(), timestamp);
				}
			}
			None => {
				self.labels_by_id.remove(target_id);
				self.label_timestamps_by_id.remove(target_id);
			}
		}
		Ok(id)
	}

	/// Set or clear a label on an entry, matching `appendLabelChange`.
	pub fn append_label_change(&mut self, target_id: &str, label: Option<&str>) -> Result<String, String> {
		self.append_label(target_id, label)
	}

	/// Append a user-defined session display name.
	pub fn append_session_info(&mut self, name: Option<&str>) -> Result<String, String> {
		let mut entry = self.base_entry("session_info");
		entry.insert(
			"name".to_string(),
			name.map(|n| Value::String(sanitize_session_name(n)))
				.unwrap_or(Value::Null),
		);
		self.append_entry(entry)
	}

	/// Append a compaction summary, preserving the current system message.
	pub fn append_compaction(
		&mut self,
		summary: &str,
		first_kept_entry_id: Option<&str>,
		tokens_before: f64,
		details: Option<Value>,
		from_hook: Option<bool>,
		usage: Option<Value>,
	) -> Result<String, String> {
		let timestamp = now_iso();
		let projection = self.build_session_projection();
		let llm_messages = convert_to_llm(&projection.messages);
		let system_message = get_current_system_message(&llm_messages).map(|mut message| {
			message.timestamp = now_ms();
			serde_json::to_value(message).unwrap_or(Value::Null)
		});
		let id = generate_id(&self.by_id);
		let mut entry = Map::new();
		entry.insert("type".to_string(), Value::String("compaction".to_string()));
		entry.insert("id".to_string(), Value::String(id.clone()));
		entry.insert(
			"parentId".to_string(),
			self.leaf_id.clone().map(Value::String).unwrap_or(Value::Null),
		);
		entry.insert("timestamp".to_string(), Value::String(timestamp));
		entry.insert("summary".to_string(), Value::String(summary.to_string()));
		entry.insert(
			"firstKeptEntryId".to_string(),
			Value::String(first_kept_entry_id.unwrap_or(id.as_str()).to_string()),
		);
		entry.insert("tokensBefore".to_string(), Value::from(tokens_before));
		if let Some(details) = details {
			entry.insert("details".to_string(), details);
		}
		if let Some(usage) = usage {
			entry.insert("usage".to_string(), usage);
		}
		if let Some(from_hook) = from_hook {
			entry.insert("fromHook".to_string(), Value::Bool(from_hook));
		}
		if let Some(system_message) = system_message {
			entry.insert("systemMessage".to_string(), system_message);
		}
		self.append_entry(entry)
	}

	/// Append a custom message entry that participates in LLM context.
	pub fn append_custom_message_entry(
		&mut self,
		custom_type: &str,
		content: Value,
		display: bool,
		details: Option<Value>,
	) -> Result<String, String> {
		let mut entry = self.base_entry("custom_message");
		entry.insert("customType".to_string(), Value::String(custom_type.to_string()));
		entry.insert("content".to_string(), content);
		entry.insert("display".to_string(), Value::Bool(display));
		if let Some(details) = details {
			entry.insert("details".to_string(), details);
		}
		self.append_entry(entry)
	}

	/// Append a branch-local edit to an earlier model-visible entry.
	pub fn append_context_edit(&mut self, target_id: &str, replacement: Value) -> Result<String, String> {
		let valid_replacement = match &replacement {
			Value::Null => true,
			Value::Object(object) => matches!(object.get("content"), Some(Value::String(_)) | Some(Value::Array(_))),
			_ => false,
		};
		if !valid_replacement {
			return Err("Context edit replacement must be null or contain string/array content".to_string());
		}
		let Some(target) = self.by_id.get(target_id).cloned() else {
			return Err(format!("Entry {target_id} not found"));
		};
		if !self
			.get_branch(None)
			.iter()
			.any(|entry| entry_str(entry, "id") == Some(target_id))
		{
			return Err(format!("Entry {target_id} is not on the active branch"));
		}
		let target_type = entry_type(&target).unwrap_or("");
		let target_role = if target_type == "message" {
			target
				.get("message")
				.and_then(Value::as_object)
				.and_then(|message| message.get("role"))
				.and_then(Value::as_str)
				.unwrap_or("")
		} else {
			"custom"
		};
		let editable = target_type == "custom_message"
			|| (target_type == "message" && matches!(target_role, "user" | "assistant" | "toolResult"));
		if !editable {
			return Err(format!("Entry {target_id} does not contribute editable model content"));
		}
		let normalized = match &replacement {
			Value::Object(object)
				if matches!(target_role, "assistant" | "toolResult")
					&& matches!(object.get("content"), Some(Value::String(_))) =>
			{
				let text = object.get("content").and_then(Value::as_str).unwrap_or("");
				let mut block = Map::new();
				block.insert("type".to_string(), Value::String("text".to_string()));
				block.insert("text".to_string(), Value::String(text.to_string()));
				let mut replacement = Map::new();
				replacement.insert("content".to_string(), Value::Array(vec![Value::Object(block)]));
				Value::Object(replacement)
			}
			other => other.clone(),
		};
		let mut entry = self.base_entry("context_edit");
		entry.insert("targetId".to_string(), Value::String(target_id.to_string()));
		entry.insert("replacement".to_string(), normalized);
		self.append_entry(entry)
	}

	/// Append a raw entry object (must include `type`; `id`/`parentId` filled when absent).
	pub fn append_raw(&mut self, mut entry: SessionEntry) -> Result<String, String> {
		if !entry.contains_key("id") {
			entry.insert("id".to_string(), Value::String(generate_id(&self.by_id)));
		}
		if !entry.contains_key("parentId") {
			entry.insert(
				"parentId".to_string(),
				self.leaf_id.clone().map(Value::String).unwrap_or(Value::Null),
			);
		}
		if !entry.contains_key("timestamp") {
			entry.insert("timestamp".to_string(), Value::String(now_iso()));
		}
		self.append_entry(entry)
	}

	pub fn get_cwd(&self) -> &str {
		&self.cwd
	}

	pub fn get_session_dir(&self) -> Option<&Path> {
		self.session_dir.as_deref()
	}

	pub fn get_custom_session_dir(&self) -> Option<&str> {
		self.custom_session_dir.as_deref()
	}

	pub fn uses_default_session_dir(&self) -> bool {
		self.custom_session_dir.is_none()
	}

	pub fn get_session_id(&self) -> &str {
		&self.session_id
	}

	pub fn get_session_file(&self) -> Option<&Path> {
		self.session_file.as_deref()
	}

	pub fn is_persisted(&self) -> bool {
		self.persist
	}

	pub fn get_leaf_id(&self) -> Option<&str> {
		self.leaf_id.as_deref()
	}

	pub fn get_leaf_entry(&self) -> Option<&SessionEntry> {
		self.leaf_id.as_ref().and_then(|id| self.by_id.get(id))
	}

	pub fn get_entry(&self, id: &str) -> Option<&SessionEntry> {
		self.by_id.get(id)
	}

	pub fn get_label(&self, id: &str) -> Option<String> {
		self.labels_by_id.get(id).cloned()
	}

	/// Direct children of an entry, in append order.
	pub fn get_children(&self, parent_id: &str) -> Vec<SessionEntry> {
		self.file_entries
			.iter()
			.filter(|entry| entry_type(entry) != Some("session") && entry_str(entry, "parentId") == Some(parent_id))
			.cloned()
			.collect()
	}

	pub fn get_header(&self) -> Option<&SessionEntry> {
		self.file_entries
			.iter()
			.find(|entry| entry_type(entry) == Some("session"))
	}

	/// Number of session entries, excluding the header.
	pub fn get_entry_count(&self) -> usize {
		self.by_id.len()
	}

	/// All non-header entries.
	pub fn get_entries(&self) -> Vec<SessionEntry> {
		self.file_entries
			.iter()
			.filter(|entry| entry_type(entry) != Some("session"))
			.cloned()
			.collect()
	}

	/// Path from root to `leaf_id` (or the current leaf), following `parentId`.
	pub fn get_branch(&self, leaf_id: Option<&str>) -> Vec<SessionEntry> {
		let index: BTreeMap<&str, &SessionEntry> = self.by_id.iter().map(|(id, entry)| (id.as_str(), entry)).collect();
		let resolved_leaf_id = leaf_id.map(str::to_string).or_else(|| self.leaf_id.clone());
		let leaf = match resolved_leaf_id {
			Some(id) => index.get(id.as_str()).copied(),
			None => None,
		};
		let Some(leaf) = leaf else {
			return Vec::new();
		};
		let mut path = Vec::new();
		let mut current = Some(leaf);
		while let Some(entry) = current {
			path.push(entry.clone());
			current = entry_str(entry, "parentId").and_then(|id| index.get(id).copied());
		}
		path.reverse();
		path
	}

	/// Session display name from the latest `session_info` entry.
	pub fn get_session_name(&self) -> Option<String> {
		self.get_entries()
			.iter()
			.rev()
			.find(|entry| entry_type(entry) == Some("session_info"))
			.and_then(|entry| entry_str(entry, "name"))
			.map(str::trim)
			.filter(|name| !name.is_empty())
			.map(str::to_string)
	}

	/// Active, compaction-aware session entries for the current leaf branch.
	pub fn build_context_entries(&self) -> Vec<SessionEntry> {
		let path = self.get_branch(None);
		build_context_entries_from_path(&path)
	}

	/// Active session projection (entries, messages, thinking level, model).
	pub fn build_session_projection(&self) -> SessionProjection {
		let path = self.get_branch(None);
		build_session_projection_from_path(&path)
	}

	/// Finalized model context for the current leaf branch.
	pub fn build_session_context(&self) -> SessionContext {
		let path = self.get_branch(None);
		build_session_context_from_path(&path)
	}

	/// Move the leaf pointer to an existing entry.
	pub fn branch(&mut self, branch_from_id: &str) -> Result<(), String> {
		if !self.by_id.contains_key(branch_from_id) {
			return Err(format!("Entry {branch_from_id} not found"));
		}
		self.leaf_id = Some(branch_from_id.to_string());
		Ok(())
	}

	/// Reset the leaf pointer to before the first entry.
	pub fn reset_leaf(&mut self) {
		self.leaf_id = None;
	}

	/// Move the leaf to an earlier entry and append a summary of the abandoned path.
	pub fn branch_with_summary(
		&mut self,
		branch_from_id: Option<&str>,
		summary: &str,
		details: Option<Value>,
		from_hook: Option<bool>,
		usage: Option<Value>,
	) -> Result<String, String> {
		if let Some(id) = branch_from_id
			&& !self.by_id.contains_key(id)
		{
			return Err(format!("Entry {id} not found"));
		}
		let from_id = self.leaf_id.clone().unwrap_or_else(|| "root".to_string());
		self.leaf_id = branch_from_id.map(str::to_string);
		let mut entry = Map::new();
		entry.insert("type".to_string(), Value::String("branch_summary".to_string()));
		entry.insert("id".to_string(), Value::String(generate_id(&self.by_id)));
		entry.insert(
			"parentId".to_string(),
			branch_from_id
				.map(|id| Value::String(id.to_string()))
				.unwrap_or(Value::Null),
		);
		entry.insert("timestamp".to_string(), Value::String(now_iso()));
		entry.insert("fromId".to_string(), Value::String(from_id));
		entry.insert("summary".to_string(), Value::String(summary.to_string()));
		if let Some(details) = details {
			entry.insert("details".to_string(), details);
		}
		if let Some(usage) = usage {
			entry.insert("usage".to_string(), usage);
		}
		if let Some(from_hook) = from_hook {
			entry.insert("fromHook".to_string(), Value::Bool(from_hook));
		}
		self.append_entry(entry)
	}

	/// Create a new session file containing only the path from root to `leaf_id`.
	pub fn create_branched_session(&mut self, leaf_id: &str) -> Result<Option<String>, String> {
		let previous_session_file = self
			.session_file
			.as_ref()
			.map(|path| path.to_string_lossy().into_owned());
		let path = self.get_branch(Some(leaf_id));
		if path.is_empty() {
			return Err(format!("Entry {leaf_id} not found"));
		}

		let mut path_without_labels: Vec<SessionEntry> = Vec::new();
		let mut replacement_by_label_id: BTreeMap<String, String> = BTreeMap::new();
		let mut pending_label_ids: Vec<String> = Vec::new();
		let mut path_parent_id: Option<String> = None;
		for entry in &path {
			if entry_type(entry) == Some("label") {
				if let Some(label_id) = entry_str(entry, "id") {
					pending_label_ids.push(label_id.to_string());
				}
				continue;
			}
			let entry_id = entry_str(entry, "id").map(str::to_string);
			if let Some(id) = &entry_id {
				for label_id in pending_label_ids.drain(..) {
					replacement_by_label_id.insert(label_id, id.clone());
				}
			}
			let mut cloned = entry.clone();
			cloned.insert(
				"parentId".to_string(),
				path_parent_id.clone().map(Value::String).unwrap_or(Value::Null),
			);
			if entry_type(entry) == Some("compaction")
				&& let Some(first_kept) = entry_str(entry, "firstKeptEntryId")
				&& entry_id.as_deref() != Some(first_kept)
				&& let Some(remapped) = replacement_by_label_id.get(first_kept)
			{
				cloned.insert("firstKeptEntryId".to_string(), Value::String(remapped.clone()));
			}
			path_parent_id = entry_id;
			path_without_labels.push(cloned);
		}

		let new_session_id = uuidv7(None);
		let timestamp = now_iso();
		let file_timestamp = timestamp.replace([':', '.'], "-");
		let new_session_file = if self.persist {
			let dir = self
				.session_dir
				.clone()
				.ok_or_else(|| "Session directory is not available".to_string())?;
			Some(dir.join(format!("{file_timestamp}_{new_session_id}.jsonl")))
		} else {
			None
		};

		let mut header = Map::new();
		header.insert("type".to_string(), Value::String("session".to_string()));
		header.insert("version".to_string(), Value::from(CURRENT_SESSION_VERSION));
		header.insert("id".to_string(), Value::String(new_session_id.clone()));
		header.insert("timestamp".to_string(), Value::String(timestamp));
		header.insert("cwd".to_string(), Value::String(self.cwd.clone()));
		if self.persist
			&& let Some(previous) = &previous_session_file
		{
			header.insert("parentSession".to_string(), Value::String(previous.clone()));
		}

		let mut path_entry_ids: std::collections::BTreeSet<String> = path_without_labels
			.iter()
			.filter_map(|entry| entry_str(entry, "id").map(str::to_string))
			.collect();
		let mut label_entries: Vec<SessionEntry> = Vec::new();
		let mut parent_id = path_without_labels
			.last()
			.and_then(|entry| entry_str(entry, "id").map(str::to_string));
		for (target_id, label) in &self.labels_by_id {
			if !path_entry_ids.contains(target_id) {
				continue;
			}
			let label_timestamp = self
				.label_timestamps_by_id
				.get(target_id)
				.cloned()
				.unwrap_or_else(now_iso);
			let label_id = generate_unique_id(&self.by_id, &path_entry_ids);
			path_entry_ids.insert(label_id.clone());
			let mut label_entry = Map::new();
			label_entry.insert("type".to_string(), Value::String("label".to_string()));
			label_entry.insert("id".to_string(), Value::String(label_id.clone()));
			label_entry.insert(
				"parentId".to_string(),
				parent_id.clone().map(Value::String).unwrap_or(Value::Null),
			);
			label_entry.insert("timestamp".to_string(), Value::String(label_timestamp));
			label_entry.insert("targetId".to_string(), Value::String(target_id.clone()));
			label_entry.insert("label".to_string(), Value::String(label.clone()));
			label_entries.push(label_entry);
			parent_id = Some(label_id);
		}

		self.file_entries = vec![header];
		self.file_entries.extend(path_without_labels);
		self.file_entries.extend(label_entries);
		self.session_id = new_session_id;
		if let Some(new_file) = &new_session_file {
			self.session_file = Some(PathBuf::from(new_file));
			self.build_index();
			if self.has_conversation() {
				self.rewrite_file()?;
				self.flushed = true;
			} else {
				self.flushed = false;
			}
			Ok(Some(new_file.to_string_lossy().into_owned()))
		} else {
			self.build_index();
			Ok(None)
		}
	}

	/// Build the session tree with resolved labels.
	pub fn get_tree(&self) -> Vec<SessionTreeNode> {
		let entries = self.get_entries();
		let mut children_of: BTreeMap<String, Vec<SessionEntry>> = BTreeMap::new();
		let mut roots: Vec<SessionEntry> = Vec::new();
		for entry in entries {
			let id = entry_str(&entry, "id").map(str::to_string);
			match entry_str(&entry, "parentId") {
				Some(parent) if Some(parent) != id.as_deref() && self.by_id.contains_key(parent) => {
					children_of.entry(parent.to_string()).or_default().push(entry);
				}
				_ => roots.push(entry),
			}
		}
		fn build(
			entry: &SessionEntry,
			children_of: &BTreeMap<String, Vec<SessionEntry>>,
			labels: &BTreeMap<String, String>,
			timestamps: &BTreeMap<String, String>,
		) -> SessionTreeNode {
			let mut children: Vec<SessionTreeNode> = entry_str(entry, "id")
				.and_then(|id| children_of.get(id))
				.map(|children| {
					children
						.iter()
						.map(|child| build(child, children_of, labels, timestamps))
						.collect()
				})
				.unwrap_or_default();
			children.sort_by(|a, b| {
				let a_time = entry_str(&a.entry, "timestamp").unwrap_or("");
				let b_time = entry_str(&b.entry, "timestamp").unwrap_or("");
				a_time.cmp(b_time)
			});
			let id = entry_str(entry, "id");
			SessionTreeNode {
				entry: entry.clone(),
				children,
				label: id.and_then(|id| labels.get(id).cloned()),
				label_timestamp: id.and_then(|id| timestamps.get(id).cloned()),
			}
		}
		roots
			.iter()
			.map(|root| build(root, &children_of, &self.labels_by_id, &self.label_timestamps_by_id))
			.collect()
	}
}

fn extract_session_message_text(content: &Value) -> String {
	if let Some(text) = content.as_str() {
		return text.to_string();
	}
	content
		.as_array()
		.map(|blocks| {
			blocks
				.iter()
				.filter(|block| block.get("type").and_then(Value::as_str) == Some("text"))
				.filter_map(|block| block.get("text").and_then(Value::as_str))
				.collect::<Vec<_>>()
				.join(" ")
		})
		.unwrap_or_default()
}

fn build_session_info(path: &Path, file_mtime: Option<SystemTime>) -> Option<SessionInfo> {
	let file = fs::File::open(path).ok()?;
	let reader = BufReader::new(file);
	let mut header: Option<SessionEntry> = None;
	let mut message_count = 0usize;
	let mut first_message = String::new();
	let mut all_messages: Vec<String> = Vec::new();
	let mut name: Option<String> = None;
	let mut last_activity_time: Option<i64> = None;
	for line in reader.lines() {
		let Ok(line) = line else { break };
		if line.trim().is_empty() {
			continue;
		}
		let Ok(Value::Object(entry)) = serde_json::from_str::<Value>(&line) else {
			continue;
		};
		if header.is_none() {
			if entry_type(&entry) != Some("session") {
				return None;
			}
			header = Some(entry);
			continue;
		}
		if entry_type(&entry) == Some("session_info") {
			name = entry
				.get("name")
				.and_then(Value::as_str)
				.map(str::trim)
				.filter(|name| !name.is_empty())
				.map(str::to_string);
		}
		if entry_type(&entry) != Some("message") {
			continue;
		}
		message_count += 1;
		let Some(message) = entry.get("message").and_then(Value::as_object) else {
			continue;
		};
		let role = message.get("role").and_then(Value::as_str);
		if role == Some("user") || role == Some("assistant") {
			let activity_ms = message
				.get("timestamp")
				.and_then(Value::as_f64)
				.map(|value| value as i64)
				.or_else(|| {
					entry
						.get("timestamp")
						.and_then(Value::as_str)
						.and_then(crate::utils::time::parse_iso_ms)
				});
			if let Some(activity_ms) = activity_ms {
				last_activity_time = Some(last_activity_time.unwrap_or(0).max(activity_ms));
			}
		}
		if role != Some("user") && role != Some("assistant") {
			continue;
		}
		let text = message
			.get("content")
			.map(extract_session_message_text)
			.unwrap_or_default();
		if text.is_empty() {
			continue;
		}
		all_messages.push(text.clone());
		if first_message.is_empty() && role == Some("user") {
			first_message = text;
		}
	}
	let header = header?;
	let id = header.get("id").and_then(Value::as_str).unwrap_or("").to_string();
	let cwd = header.get("cwd").and_then(Value::as_str).unwrap_or("").to_string();
	let parent_session_path = header.get("parentSession").and_then(Value::as_str).map(str::to_string);
	let header_time = header
		.get("timestamp")
		.and_then(Value::as_str)
		.and_then(crate::utils::time::parse_iso_ms);
	let created = header_time.unwrap_or(0);
	let modified = if let Some(activity) = last_activity_time.filter(|value| *value > 0) {
		activity
	} else if let Some(header_time) = header_time {
		header_time
	} else {
		file_mtime
			.and_then(|time| time.duration_since(UNIX_EPOCH).ok())
			.map(|duration| duration.as_millis() as i64)
			.unwrap_or(created)
	};
	Some(SessionInfo {
		path: path.to_string_lossy().into_owned(),
		id,
		cwd,
		name,
		parent_session_path,
		created,
		modified,
		message_count,
		first_message: if first_message.is_empty() {
			"(no messages)".to_string()
		} else {
			first_message
		},
		all_messages_text: all_messages.join(" "),
	})
}

fn sort_session_infos(mut sessions: Vec<SessionInfo>) -> Vec<SessionInfo> {
	sessions.sort_by_key(|session| std::cmp::Reverse(session.modified));
	sessions
}

fn abort_if_cancelled(signal: Option<&CancellationToken>) -> Result<(), String> {
	if signal.is_some_and(CancellationToken::is_cancelled) {
		return Err("The operation was aborted".to_string());
	}
	Ok(())
}

fn list_sessions_from_dir(
	dir: &Path,
	on_progress: Option<SessionProgressCallback<'_>>,
	signal: Option<&CancellationToken>,
) -> Result<Vec<SessionInfo>, String> {
	abort_if_cancelled(signal)?;
	if !dir.exists() {
		return Ok(Vec::new());
	}
	let Ok(read_dir) = fs::read_dir(dir) else {
		return Ok(Vec::new());
	};
	let mut files: Vec<PathBuf> = read_dir
		.flatten()
		.map(|entry| entry.path())
		.filter(|path| path.extension().and_then(|ext| ext.to_str()) == Some("jsonl"))
		.collect();
	files.sort_by(|a, b| {
		let left = a
			.file_name()
			.map(|name| name.to_string_lossy().into_owned())
			.unwrap_or_default();
		let right = b
			.file_name()
			.map(|name| name.to_string_lossy().into_owned())
			.unwrap_or_default();
		right.cmp(&left)
	});
	let total = files.len();
	let mut partial: Vec<SessionInfo> = Vec::new();
	let mut results: Vec<SessionInfo> = Vec::new();
	for (index, file) in files.iter().enumerate() {
		abort_if_cancelled(signal)?;
		let info = build_session_info(file, None);
		let loaded = index + 1;
		if let Some(info) = info {
			partial.push(info.clone());
			results.push(info);
		}
		if let Some(on_progress) = on_progress
			&& (loaded == 1 || loaded % 10 == 0 || loaded == total)
		{
			let sorted = sort_session_infos(partial.clone());
			on_progress(loaded, total, Some(&sorted));
		}
	}
	Ok(results)
}

#[cfg(test)]
mod tests {
	use super::*;
	use serde_json::json;

	fn map(value: Value) -> SessionEntry {
		value.as_object().cloned().unwrap_or_default()
	}

	#[test]
	fn validates_session_ids() {
		assert!(assert_valid_session_id("abc-123_x.y").is_ok());
		assert!(assert_valid_session_id("").is_err());
		assert!(assert_valid_session_id("-abc").is_err());
		assert!(assert_valid_session_id("abc-").is_err());
		assert!(assert_valid_session_id("a/b").is_err());
	}

	#[test]
	fn parses_skipping_malformed_lines() {
		let content = "{\"type\":\"session\"}\nnot json\n\n{\"type\":\"message\"}\n";
		assert_eq!(parse_session_entries(content).len(), 2);
	}

	#[test]
	fn migrates_v1_to_v2_and_v3() {
		let mut entries = vec![
			map(json!({"type": "session", "id": "s"})),
			map(json!({"type": "message", "message": {"role": "hookMessage"}})),
			map(json!({"type": "thinking_level_change", "thinkingLevel": "low"})),
		];
		assert!(migrate_to_current_version(&mut entries));
		assert_eq!(entries[0]["version"], 3);
		assert_eq!(entries[1]["message"]["role"], "custom");
		assert!(entries[1].get("id").is_some());
		assert_eq!(entries[2]["parentId"], entries[1]["id"]);
	}

	#[test]
	fn in_memory_tree_and_branch() {
		let mut manager = SessionManager::in_memory("/tmp/proj").unwrap();
		let first = manager.append_message(json!({"role": "user", "content": []})).unwrap();
		let second = manager
			.append_message(json!({"role": "assistant", "content": []}))
			.unwrap();
		assert_eq!(manager.get_leaf_id(), Some(second.as_str()));
		let branch = manager.get_branch(None);
		assert_eq!(branch.len(), 2);
		assert_eq!(branch[0]["id"], Value::String(first));
		let tree = manager.get_tree();
		assert_eq!(tree.len(), 1);
		assert_eq!(tree[0].children.len(), 1);
	}

	#[test]
	fn ids_are_unique() {
		let manager = SessionManager::in_memory("/tmp/proj").unwrap();
		assert!(!manager.get_session_id().is_empty());
	}

	fn temp_dir(name: &str) -> std::path::PathBuf {
		use std::time::{SystemTime, UNIX_EPOCH};
		let nanos = SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_nanos();
		let dir = std::env::temp_dir().join(format!("rusty-session-{name}-{}-{nanos}", std::process::id()));
		let _ = fs::remove_dir_all(&dir);
		fs::create_dir_all(&dir).unwrap();
		dir
	}

	#[test]
	fn persisted_session_defers_file_until_first_conversation_message() {
		let dir = temp_dir("persist");
		let cwd = dir.join("proj");
		let session_dir = dir.join("sessions");
		fs::create_dir_all(&cwd).unwrap();
		let cwd_text = cwd.to_string_lossy().into_owned();
		let session_dir_text = session_dir.to_string_lossy().into_owned();
		let mut manager = SessionManager::new(
			&cwd_text,
			Some(&session_dir_text),
			None,
			true,
			&NewSessionOptions::default(),
		)
		.unwrap();
		let file = manager.get_session_file().unwrap().to_path_buf();
		assert!(!file.exists());
		manager.append_thinking_level_change("high").unwrap();
		assert!(!file.exists());
		let message_id = manager.append_message(json!({"role": "user", "content": []})).unwrap();
		assert!(file.exists());
		let lines: Vec<Value> = fs::read_to_string(&file)
			.unwrap()
			.lines()
			.map(|line| serde_json::from_str(line).unwrap())
			.collect();
		assert_eq!(lines.len(), 3);
		assert_eq!(lines[0]["type"], "session");
		assert_eq!(lines[0]["id"], manager.get_session_id());
		assert_eq!(lines[1]["type"], "thinking_level_change");
		assert_eq!(lines[2]["id"], message_id);

		let assistant_id = manager
			.append_message(json!({"role": "assistant", "content": []}))
			.unwrap();
		let lines = fs::read_to_string(&file).unwrap();
		assert_eq!(lines.lines().count(), 4);
		assert_eq!(manager.get_leaf_id(), Some(assistant_id.as_str()));

		let reopened = SessionManager::open(&file.to_string_lossy()).unwrap();
		assert_eq!(reopened.get_cwd(), cwd_text);
		assert_eq!(reopened.get_entries().len(), 3);
		let _ = fs::remove_dir_all(&dir);
	}

	#[test]
	fn context_edits_apply_and_validate_against_active_branch() {
		let mut manager = SessionManager::in_memory("/tmp/proj").unwrap();
		let user_id = manager
			.append_message(json!({"role": "user", "content": "original"}))
			.unwrap();
		let assistant_id = manager
			.append_message(json!({"role": "assistant", "content": "answer", "timestamp": 1}))
			.unwrap();
		let edit_id = manager
			.append_context_edit(&user_id, json!({"content": "replaced"}))
			.unwrap();
		assert!(
			manager
				.get_entries()
				.iter()
				.any(|entry| entry["id"] == edit_id.as_str())
		);
		let projection = manager.build_session_projection();
		let first = serde_json::to_value(&projection.messages[0]).unwrap();
		assert_eq!(first["content"], "replaced");

		manager
			.append_context_edit(&assistant_id, json!({"content": "plain"}))
			.unwrap();
		let projection = manager.build_session_projection();
		let second = serde_json::to_value(&projection.messages[1]).unwrap();
		assert_eq!(second["content"][0]["type"], "text");
		assert_eq!(second["content"][0]["text"], "plain");

		assert!(manager.append_context_edit("missing", json!("bad")).is_err());
		manager.reset_leaf();
		let other = manager
			.append_message(json!({"role": "user", "content": "other branch"}))
			.unwrap();
		manager.branch(&other).unwrap();
		assert!(manager.append_context_edit(&user_id, json!({"content": "x"})).is_err());
	}

	#[test]
	fn branch_summary_compaction_and_branched_session() {
		let dir = temp_dir("branch");
		let cwd = dir.join("proj");
		let session_dir = dir.join("sessions");
		fs::create_dir_all(&cwd).unwrap();
		let cwd_text = cwd.to_string_lossy().into_owned();
		let session_dir_text = session_dir.to_string_lossy().into_owned();
		let mut manager = SessionManager::new(
			&cwd_text,
			Some(&session_dir_text),
			None,
			true,
			&NewSessionOptions::default(),
		)
		.unwrap();
		let old_file = manager.get_session_file().unwrap().to_path_buf();
		let first_id = manager
			.append_message(json!({"role": "user", "content": "hi"}))
			.unwrap();
		manager
			.append_message(json!({"role": "assistant", "content": "hello"}))
			.unwrap();

		let compaction_id = manager
			.append_compaction("summary", Some(&first_id), 42.0, None, None, None)
			.unwrap();
		let compaction = manager.get_entry(&compaction_id).unwrap();
		assert_eq!(compaction["type"], "compaction");
		assert_eq!(compaction["firstKeptEntryId"], first_id.as_str());
		assert_eq!(compaction["tokensBefore"], 42.0);
		let context = manager.build_session_context();
		assert_eq!(context.messages.len(), 3);

		let summary_id = manager
			.branch_with_summary(Some(&first_id), "branch summary", None, None, None)
			.unwrap();
		let summary = manager.get_entry(&summary_id).unwrap();
		assert_eq!(summary["type"], "branch_summary");
		assert_eq!(summary["fromId"], compaction_id.as_str());
		let context = manager.build_session_context();
		assert_eq!(context.messages.len(), 2);

		manager.append_label(&first_id, Some("marked")).unwrap();
		let new_path = manager.create_branched_session(&summary_id).unwrap().unwrap();
		assert_ne!(new_path, old_file.to_string_lossy());
		assert!(Path::new(&new_path).exists());
		let reopened = SessionManager::open(&new_path).unwrap();
		assert_eq!(reopened.get_label(&first_id).as_deref(), Some("marked"));
		assert_eq!(reopened.get_entry_count(), 3);
		assert_eq!(
			Path::new(&new_path).file_name().and_then(|name| name.to_str()),
			reopened
				.get_session_file()
				.and_then(|path| path.file_name())
				.and_then(|name| name.to_str())
		);
		let _ = fs::remove_dir_all(&dir);
	}

	#[test]
	fn fork_find_recent_and_load_file_helpers() {
		let dir = temp_dir("fork");
		let source_cwd = dir.join("source");
		let source_dir = dir.join("source-sessions");
		let target_cwd = dir.join("target");
		let target_dir = dir.join("target-sessions");
		fs::create_dir_all(&source_cwd).unwrap();
		fs::create_dir_all(&target_cwd).unwrap();
		let source_cwd_text = source_cwd.to_string_lossy().into_owned();
		let target_cwd_text = target_cwd.to_string_lossy().into_owned();
		let source_dir_text = source_dir.to_string_lossy().into_owned();
		let target_dir_text = target_dir.to_string_lossy().into_owned();
		let mut source = SessionManager::new(
			&source_cwd_text,
			Some(&source_dir_text),
			None,
			true,
			&NewSessionOptions::default(),
		)
		.unwrap();
		source
			.append_message(json!({"role": "user", "content": "fork me"}))
			.unwrap();
		let source_file = source.get_session_file().unwrap().to_path_buf();
		let loaded = load_entries_from_file(&source_file.to_string_lossy());
		assert_eq!(loaded.len(), 2);
		assert_eq!(
			find_most_recent_session(&source_dir_text, Some(&source_cwd_text)),
			Some(source_file.to_string_lossy().into_owned())
		);

		let forked = SessionManager::fork_from(
			&source_file.to_string_lossy(),
			&target_cwd_text,
			Some(&target_dir_text),
			&NewSessionOptions::default(),
		)
		.unwrap();
		let forked_file = forked.get_session_file().unwrap().to_string_lossy().into_owned();
		assert_ne!(forked.get_session_id(), source.get_session_id());
		assert_eq!(forked.get_cwd(), target_cwd_text);
		assert_eq!(forked.get_entries().len(), 1);
		assert_eq!(
			forked.get_header().unwrap()["parentSession"],
			Value::String(source_file.to_string_lossy().into_owned())
		);
		assert_eq!(
			SessionManager::find_by_id(&target_cwd_text, forked.get_session_id(), Some(&target_dir_text)),
			Some(forked_file.clone())
		);
		assert_eq!(
			find_most_recent_session(&target_dir_text, Some(&target_cwd_text)),
			Some(forked_file)
		);
		let continued = SessionManager::continue_recent(&target_cwd_text, Some(&target_dir_text)).unwrap();
		assert_eq!(continued.get_session_id(), forked.get_session_id());
		let _ = fs::remove_dir_all(&dir);
	}
}
