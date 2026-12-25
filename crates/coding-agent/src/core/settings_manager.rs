//! Port of `packages/coding-agent/src/core/settings-manager.ts`.
//!
//! Settings are kept as JSON objects (the reference relies on `additionalProperties:
//! true` and loose, unvalidated files) with typed accessors on top. Global
//! (`<agentDir>/settings.json`) and project (`<cwd>/.rusty/settings.json`) layers
//! are deep-merged, and saves rewrite only the fields modified in this session.

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::sync::Mutex;

use rusty_agent::types::QueueMode;
use rusty_ai::model_schema::ModelThinkingLevel as ThinkingLevel;
use rusty_tui::terminal_image::ImageProtocol;
use serde_json::{Map, Value};

use crate::config::{self, CONFIG_DIR_NAME};
use crate::core::settings_defaults::{self, DEFAULT_HTTP_IDLE_TIMEOUT_MS, DEFAULT_MAX_AGENT_RETRY_DELAY_MS};
pub use crate::core::settings_schema::TransportSetting;
use crate::core::settings_schema::{
	CacheWarmingMode, DefaultProjectTrust, FullscreenExitOutput, MermaidRenderingMode, QuietStartup, TuiMode,
};
use crate::utils::paths::{PathInputOptions, normalize_path, resolve_path};
use crate::utils::text::strip_bom;

/// Settings layers addressed by [`SettingsManager`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum SettingsScope {
	Global,
	Project,
}

impl SettingsScope {
	pub fn as_str(self) -> &'static str {
		match self {
			SettingsScope::Global => "global",
			SettingsScope::Project => "project",
		}
	}
}

/// Tools enabled at startup when `defaultTools` does not change them.
pub const DEFAULT_TOOL_NAMES: [&str; 4] = ["read", "bash", "edit", "write"];

/// A settings read/write error attributed to a scope.
#[derive(Debug, Clone)]
pub struct SettingsError {
	pub scope: SettingsScope,
	pub path: Option<String>,
	pub message: String,
}

/// Compaction token settings resolved for a model.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CompactionSettings {
	pub enabled: bool,
	pub reserve_tokens: i64,
	pub keep_recent_tokens: i64,
}

/// Branch summary settings.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct BranchSummarySettings {
	pub reserve_tokens: i64,
	pub skip_prompt: bool,
}

/// Agent retry settings.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RetrySettings {
	pub enabled: bool,
	pub max_retries: i64,
	pub base_delay_ms: i64,
	pub max_agent_delay_ms: i64,
}

/// Provider retry settings.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ProviderRetrySettings {
	pub timeout_ms: Option<i64>,
	pub max_retries: Option<i64>,
	pub max_retry_delay_ms: i64,
}

/// Where `/share` publishes a session.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SessionShareDestination {
	Auto,
	Gist,
	Radius,
}

impl SessionShareDestination {
	pub fn as_str(self) -> &'static str {
		match self {
			Self::Auto => "auto",
			Self::Gist => "gist",
			Self::Radius => "radius",
		}
	}

	pub fn parse(value: &str) -> Option<Self> {
		match value {
			"auto" => Some(Self::Auto),
			"gist" => Some(Self::Gist),
			"radius" => Some(Self::Radius),
			_ => None,
		}
	}
}

/// Partial terminal capability overrides from settings.
///
/// `images` distinguishes unset (`None`), explicitly disabled (`Some(None)`), and
/// explicitly forced to a protocol (`Some(Some(protocol))`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct TerminalCapabilityOverrides {
	pub images: Option<Option<ImageProtocol>>,
	pub true_color: Option<bool>,
	pub hyperlinks: Option<bool>,
}

fn is_mergeable_object(value: &Value) -> bool {
	value.is_object()
}

/// Recursively merge `overrides` into `base` (overrides win; nested objects recurse).
pub fn deep_merge_objects(base: &Map<String, Value>, overrides: &Map<String, Value>) -> Map<String, Value> {
	let mut result = base.clone();
	for (key, override_value) in overrides {
		let base_value = result.get(key);
		let merged = match base_value {
			Some(base_value) if is_mergeable_object(base_value) && is_mergeable_object(override_value) => {
				let base_object = base_value.as_object().cloned().unwrap_or_default();
				let override_object = override_value.as_object().cloned().unwrap_or_default();
				Value::Object(deep_merge_objects(&base_object, &override_object))
			}
			_ => override_value.clone(),
		};
		result.insert(key.clone(), merged);
	}
	result
}

/// Whether a tool selection entry is a `+name` or `-name` modifier.
pub fn is_tool_modifier(entry: &str) -> bool {
	entry.starts_with('+') || entry.starts_with('-')
}

/// Validate a tool list. Returns the problem, or `None` when valid.
pub fn get_tool_list_error(entries: &[String]) -> Option<String> {
	let modifiers: Vec<&String> = entries.iter().filter(|entry| is_tool_modifier(entry)).collect();
	if modifiers.is_empty() {
		return None;
	}
	if modifiers.len() < entries.len() {
		return Some("tool names cannot be mixed with +name or -name entries".to_string());
	}
	if let Some(pattern) = modifiers.iter().find(|entry| entry.contains('*')) {
		return Some(format!(
			"+name and -name entries take exact tool names, not patterns: {pattern}"
		));
	}
	None
}

/// Apply `+name` and `-name` entries to `base` in order.
pub fn apply_tool_modifiers(base: &[String], entries: &[String]) -> Vec<String> {
	let mut tools = base.to_vec();
	for entry in entries {
		if !is_tool_modifier(entry) {
			continue;
		}
		let name = &entry[1..];
		let index = tools.iter().position(|tool| tool == name);
		if entry.starts_with('+') && index.is_none() && !name.is_empty() {
			tools.push(name.to_string());
		} else if entry.starts_with('-')
			&& let Some(index) = index
		{
			tools.remove(index);
		}
	}
	tools
}

fn merge_default_tools(base: Option<&Value>, overrides: Option<&Value>) -> Option<Value> {
	let Some(overrides) = overrides else {
		return base.cloned();
	};
	let overrides_all_modifiers = overrides
		.as_array()
		.map(|entries| {
			entries
				.iter()
				.all(|entry| entry.as_str().map(is_tool_modifier).unwrap_or(false))
		})
		.unwrap_or(false);
	let base_is_array = base.map(Value::is_array).unwrap_or(false);
	if !base_is_array || !overrides_all_modifiers {
		return Some(overrides.clone());
	}
	let mut merged = base.and_then(Value::as_array).cloned().unwrap_or_default();
	merged.extend(overrides.as_array().cloned().unwrap_or_default());
	Some(Value::Array(merged))
}

fn resolve_default_tools(entries: &[String]) -> Vec<String> {
	let plain: Vec<String> = entries
		.iter()
		.filter(|entry| !is_tool_modifier(entry))
		.cloned()
		.collect();
	let base: Vec<String> = if !plain.is_empty() || entries.is_empty() {
		plain
	} else {
		DEFAULT_TOOL_NAMES.iter().map(|name| name.to_string()).collect()
	};
	apply_tool_modifiers(&base, entries)
}

fn deep_merge_settings(base: &Map<String, Value>, overrides: &Map<String, Value>) -> Map<String, Value> {
	let mut merged = deep_merge_objects(base, overrides);
	if let Some(default_tools) = merge_default_tools(base.get("defaultTools"), overrides.get("defaultTools")) {
		merged.insert("defaultTools".to_string(), default_tools);
	}
	merged
}

fn migrate_settings(mut settings: Map<String, Value>) -> Map<String, Value> {
	// queueMode -> steeringMode
	if settings.contains_key("queueMode")
		&& !settings.contains_key("steeringMode")
		&& let Some(value) = settings.remove("queueMode")
	{
		settings.insert("steeringMode".to_string(), value);
	}

	// websockets boolean -> transport enum
	if !settings.contains_key("transport")
		&& let Some(Value::Bool(websockets)) = settings.get("websockets").cloned()
	{
		settings.insert(
			"transport".to_string(),
			Value::String(if websockets { "websocket" } else { "sse" }.to_string()),
		);
		settings.remove("websockets");
	}

	// showCacheMissNotices -> notices.*
	if let Some(Value::Bool(shown)) = settings.get("showCacheMissNotices").cloned() {
		let mut notices = settings
			.get("notices")
			.and_then(Value::as_object)
			.cloned()
			.unwrap_or_default();
		for key in ["cacheMisses", "cacheWarming", "compactionCosts", "reasoningDrops"] {
			notices.entry(key.to_string()).or_insert(Value::Bool(shown));
		}
		settings.insert("notices".to_string(), Value::Object(notices));
	}
	settings.remove("showCacheMissNotices");

	// skills object -> array
	if let Some(Value::Object(skills)) = settings.get("skills").cloned() {
		if let Some(enable) = skills.get("enableSkillCommands").cloned() {
			settings.entry("enableSkillCommands".to_string()).or_insert(enable);
		}
		match skills.get("customDirectories").and_then(Value::as_array) {
			Some(dirs) if !dirs.is_empty() => {
				settings.insert("skills".to_string(), Value::Array(dirs.clone()));
			}
			_ => {
				settings.remove("skills");
			}
		}
	}

	// retry.maxDelayMs -> retry.provider.maxRetryDelayMs
	if let Some(Value::Object(mut retry)) = settings.get("retry").cloned() {
		let provider = retry
			.get("provider")
			.and_then(Value::as_object)
			.cloned()
			.unwrap_or_default();
		if let Some(Value::Number(max_delay)) = retry.get("maxDelayMs").cloned()
			&& provider.get("maxRetryDelayMs").map(Value::is_null).unwrap_or(true)
		{
			let mut provider = provider;
			provider.insert("maxRetryDelayMs".to_string(), Value::Number(max_delay));
			retry.insert("provider".to_string(), Value::Object(provider));
		}
		retry.remove("maxDelayMs");
		settings.insert("retry".to_string(), Value::Object(retry));
	}

	settings
}

enum Storage {
	File {
		global: PathBuf,
		project: PathBuf,
	},
	Memory {
		global: Mutex<Option<String>>,
		project: Mutex<Option<String>>,
	},
}

impl Storage {
	fn path_for(&self, scope: SettingsScope) -> Option<&PathBuf> {
		match self {
			Storage::File { global, project } => Some(match scope {
				SettingsScope::Global => global,
				SettingsScope::Project => project,
			}),
			Storage::Memory { .. } => None,
		}
	}

	fn read(&self, scope: SettingsScope) -> Result<Option<String>, String> {
		match self {
			Storage::File { .. } => {
				let path = self.path_for(scope).expect("file storage has a path");
				if !path.exists() {
					return Ok(None);
				}
				std::fs::read_to_string(path).map(Some).map_err(|e| e.to_string())
			}
			Storage::Memory { global, project } => {
				let slot = match scope {
					SettingsScope::Global => global,
					SettingsScope::Project => project,
				};
				Ok(slot.lock().map_err(|e| e.to_string())?.clone())
			}
		}
	}

	fn write(&self, scope: SettingsScope, content: &str) -> Result<(), String> {
		match self {
			Storage::File { .. } => {
				let path = self.path_for(scope).expect("file storage has a path");
				if let Some(parent) = path.parent() {
					std::fs::create_dir_all(parent).map_err(|e| e.to_string())?;
				}
				let _guard = acquire_lock(path)?;
				std::fs::write(path, content).map_err(|e| e.to_string())
			}
			Storage::Memory { global, project } => {
				let slot = match scope {
					SettingsScope::Global => global,
					SettingsScope::Project => project,
				};
				*slot.lock().map_err(|e| e.to_string())? = Some(content.to_string());
				Ok(())
			}
		}
	}
}

struct LockGuard(PathBuf);

impl Drop for LockGuard {
	fn drop(&mut self) {
		let _ = std::fs::remove_file(&self.0);
	}
}

fn acquire_lock(path: &Path) -> Result<LockGuard, String> {
	let lock_path = PathBuf::from(format!("{}.lock", path.display()));
	for attempt in 1..=10 {
		match std::fs::OpenOptions::new()
			.write(true)
			.create_new(true)
			.open(&lock_path)
		{
			Ok(_) => return Ok(LockGuard(lock_path)),
			Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => {
				if attempt == 10 {
					return Err("Failed to acquire settings lock".to_string());
				}
				std::thread::sleep(std::time::Duration::from_millis(20));
			}
			Err(error) => return Err(error.to_string()),
		}
	}
	Err("Failed to acquire settings lock".to_string())
}

fn value_at<'a>(settings: &'a Map<String, Value>, path: &[&str]) -> Option<&'a Value> {
	let (first, rest) = path.split_first()?;
	let mut current = settings.get(*first)?;
	for key in rest {
		current = current.as_object()?.get(*key)?;
	}
	Some(current)
}

fn set_at(settings: &mut Map<String, Value>, path: &[&str], value: Value) {
	if let Some((last, rest)) = path.split_last() {
		let mut current = settings;
		for key in rest {
			let entry = current
				.entry((*key).to_string())
				.or_insert_with(|| Value::Object(Map::new()));
			if !entry.is_object() {
				*entry = Value::Object(Map::new());
			}
			current = entry.as_object_mut().expect("object");
		}
		current.insert((*last).to_string(), value);
	}
}

fn remove_at(settings: &mut Map<String, Value>, path: &[&str]) {
	if let Some((last, rest)) = path.split_last() {
		let mut current = settings;
		for key in rest {
			let Some(next) = current.get_mut(*key).and_then(Value::as_object_mut) else {
				return;
			};
			current = next;
		}
		current.remove(*last);
	}
}

fn js_string_value(value: &Value) -> String {
	match value {
		Value::Null => "null".to_string(),
		Value::Bool(value) => value.to_string(),
		Value::Number(number) => number.to_string(),
		Value::String(value) => value.clone(),
		Value::Array(values) => values.iter().map(js_string_value).collect::<Vec<_>>().join(","),
		Value::Object(_) => "[object Object]".to_string(),
	}
}

fn as_safe_nonnegative_integer(value: &Value) -> Option<i64> {
	if !value.is_number() {
		return None;
	}
	let number = value.as_f64()?;
	if !number.is_finite() || number.fract() != 0.0 || number < 0.0 || number > 9_007_199_254_740_991.0 {
		return None;
	}
	Some(number as i64)
}

/// Manages global and project settings layers.
pub struct SettingsManager {
	storage: Storage,
	global_settings: Map<String, Value>,
	project_settings: Map<String, Value>,
	settings: Map<String, Value>,
	project_trusted: bool,
	modified_global: BTreeMap<String, BTreeSet<String>>,
	modified_project: BTreeMap<String, BTreeSet<String>>,
	global_load_error: Option<String>,
	project_load_error: Option<String>,
	errors: Vec<SettingsError>,
	settings_paths: BTreeMap<SettingsScope, String>,
}

impl SettingsManager {
	/// Create a manager that loads from `<agent_dir>/settings.json` and
	/// `<cwd>/.rusty/settings.json`.
	pub fn create(cwd: &str, agent_dir: &str, project_trusted: bool) -> Self {
		let resolved_cwd = resolve_path(cwd, cwd, &PathInputOptions::default());
		let resolved_agent_dir = resolve_path(agent_dir, agent_dir, &PathInputOptions::default());
		let global_path = Path::new(&resolved_agent_dir).join("settings.json");
		let project_path = Path::new(&resolved_cwd).join(CONFIG_DIR_NAME).join("settings.json");
		let storage = Storage::File {
			global: global_path.clone(),
			project: project_path.clone(),
		};
		let mut paths = BTreeMap::new();
		paths.insert(SettingsScope::Global, global_path.to_string_lossy().into_owned());
		paths.insert(SettingsScope::Project, project_path.to_string_lossy().into_owned());
		Self::from_storage(storage, project_trusted, paths)
	}

	/// Create a manager using the default agent dir.
	pub fn create_default(cwd: &str, project_trusted: bool) -> Self {
		Self::create(cwd, &config::get_agent_dir(), project_trusted)
	}

	/// Create an in-memory manager (no file I/O).
	pub fn in_memory(settings: Map<String, Value>, project_trusted: bool) -> Self {
		let migrated = migrate_settings(settings);
		let serialized = serde_json::to_string_pretty(&Value::Object(migrated)).unwrap_or_else(|_| "{}".to_string());
		let storage = Storage::Memory {
			global: Mutex::new(Some(serialized)),
			project: Mutex::new(None),
		};
		Self::from_storage(storage, project_trusted, BTreeMap::new())
	}

	fn from_storage(storage: Storage, project_trusted: bool, settings_paths: BTreeMap<SettingsScope, String>) -> Self {
		let (global_settings, global_load_error) = load_layer(&storage, SettingsScope::Global, true);
		let (project_settings, project_load_error) = load_layer(&storage, SettingsScope::Project, project_trusted);
		let settings = deep_merge_settings(&global_settings, &project_settings);
		let mut errors = Vec::new();
		if let Some(error) = &global_load_error {
			errors.push(SettingsError {
				scope: SettingsScope::Global,
				path: settings_paths.get(&SettingsScope::Global).cloned(),
				message: error.clone(),
			});
		}
		if let Some(error) = &project_load_error {
			errors.push(SettingsError {
				scope: SettingsScope::Project,
				path: settings_paths.get(&SettingsScope::Project).cloned(),
				message: error.clone(),
			});
		}
		Self {
			storage,
			global_settings,
			project_settings,
			settings,
			project_trusted,
			modified_global: BTreeMap::new(),
			modified_project: BTreeMap::new(),
			global_load_error,
			project_load_error,
			errors,
			settings_paths,
		}
	}

	/// A copy of the effective settings (global + project, with overrides).
	pub fn get_settings(&self) -> Value {
		Value::Object(self.settings.clone())
	}

	/// A copy of the global settings layer.
	pub fn get_global_settings(&self) -> Value {
		Value::Object(self.global_settings.clone())
	}

	/// A copy of the project settings layer.
	pub fn get_project_settings(&self) -> Value {
		Value::Object(self.project_settings.clone())
	}

	/// Accumulated load/save errors.
	pub async fn flush(&self) {
		// Writes are synchronous in this port.
	}

	pub fn errors(&self) -> &[SettingsError] {
		&self.errors
	}

	/// Take the accumulated errors, leaving the list empty.
	pub fn drain_errors(&mut self) -> Vec<SettingsError> {
		std::mem::take(&mut self.errors)
	}

	pub fn is_project_trusted(&self) -> bool {
		self.project_trusted
	}

	pub fn set_project_trusted(&mut self, trusted: bool) {
		if self.project_trusted == trusted {
			return;
		}
		self.project_trusted = trusted;
		self.modified_project.clear();
		if !trusted {
			self.project_settings = Map::new();
			self.project_load_error = None;
			self.settings = deep_merge_settings(&self.global_settings, &self.project_settings);
			return;
		}
		let (project_settings, project_load_error) = load_layer(&self.storage, SettingsScope::Project, trusted);
		self.project_settings = project_settings;
		self.project_load_error = project_load_error.clone();
		if let Some(error) = project_load_error {
			self.record_error(SettingsScope::Project, error);
		}
		self.settings = deep_merge_settings(&self.global_settings, &self.project_settings);
	}

	/// Reload both layers from storage, clearing modification tracking.
	pub fn reload(&mut self) {
		let (global_settings, global_load_error) = load_layer(&self.storage, SettingsScope::Global, true);
		if let Some(error) = global_load_error {
			self.global_load_error = Some(error.clone());
			self.record_error(SettingsScope::Global, error);
		} else {
			self.global_settings = global_settings;
			self.global_load_error = None;
		}
		self.modified_global.clear();
		self.modified_project.clear();
		let (project_settings, project_load_error) =
			load_layer(&self.storage, SettingsScope::Project, self.project_trusted);
		if let Some(error) = project_load_error {
			self.project_load_error = Some(error.clone());
			self.record_error(SettingsScope::Project, error);
		} else {
			self.project_settings = project_settings;
			self.project_load_error = None;
		}
		self.settings = deep_merge_settings(&self.global_settings, &self.project_settings);
	}

	/// Apply additional overrides on top of current settings.
	pub fn apply_overrides(&mut self, overrides: Map<String, Value>) {
		self.settings = deep_merge_settings(&self.settings, &overrides);
	}

	fn record_error(&mut self, scope: SettingsScope, message: String) {
		self.errors.push(SettingsError {
			scope,
			path: self.settings_paths.get(&scope).cloned(),
			message,
		});
	}

	fn mark_modified(modified: &mut BTreeMap<String, BTreeSet<String>>, path: &[&str]) {
		if let Some((field, rest)) = path.split_first() {
			let entry = modified.entry((*field).to_string()).or_default();
			if let Some(nested) = rest.first() {
				entry.insert((*nested).to_string());
			}
		}
	}

	fn set_global(&mut self, path: &[&str], value: Value) {
		set_at(&mut self.global_settings, path, value);
		self.settings = deep_merge_settings(&self.global_settings, &self.project_settings);
		Self::mark_modified(&mut self.modified_global, path);
		self.save();
	}

	fn remove_global(&mut self, path: &[&str]) {
		remove_at(&mut self.global_settings, path);
		self.settings = deep_merge_settings(&self.global_settings, &self.project_settings);
		Self::mark_modified(&mut self.modified_global, path);
		self.save();
	}

	fn set_project(&mut self, path: &[&str], value: Value) {
		if !self.project_trusted {
			self.record_error(
				SettingsScope::Project,
				"Project is not trusted; refusing to write project settings".to_string(),
			);
			return;
		}
		set_at(&mut self.project_settings, path, value);
		self.settings = deep_merge_settings(&self.global_settings, &self.project_settings);
		Self::mark_modified(&mut self.modified_project, path);
		self.save();
	}

	fn save(&mut self) {
		self.settings = deep_merge_settings(&self.global_settings, &self.project_settings);
		if !self.modified_global.is_empty()
			&& self.global_load_error.is_none()
			&& let Err(error) = self.persist_scope(SettingsScope::Global)
		{
			self.record_error(SettingsScope::Global, error);
		}
		if !self.modified_project.is_empty()
			&& self.project_load_error.is_none()
			&& let Err(error) = self.persist_scope(SettingsScope::Project)
		{
			self.record_error(SettingsScope::Project, error);
		}
	}

	fn persist_scope(&mut self, scope: SettingsScope) -> Result<(), String> {
		let (source, modified) = match scope {
			SettingsScope::Global => (&self.global_settings, &self.modified_global),
			SettingsScope::Project => (&self.project_settings, &self.modified_project),
		};
		let mut on_disk = match self.storage.read(scope)? {
			Some(content) => {
				let parsed: Value = serde_json::from_str(strip_bom(&content)).map_err(|error| error.to_string())?;
				let Value::Object(map) = parsed else {
					return Err("settings must be a JSON object".to_string());
				};
				migrate_settings(map)
			}
			None => Map::new(),
		};
		for (field, nested) in modified.iter() {
			let Some(value) = source.get(field) else {
				on_disk.remove(field);
				continue;
			};
			if nested.is_empty() {
				on_disk.insert(field.clone(), value.clone());
			} else if let Some(source_object) = value.as_object() {
				let mut target_object = on_disk
					.get(field)
					.and_then(Value::as_object)
					.cloned()
					.unwrap_or_default();
				for key in nested {
					if let Some(nested_value) = source_object.get(key) {
						target_object.insert(key.clone(), nested_value.clone());
					} else {
						target_object.remove(key);
					}
				}
				on_disk.insert(field.clone(), Value::Object(target_object));
			} else {
				on_disk.remove(field);
			}
		}
		let pretty = serde_json::to_string_pretty(&Value::Object(on_disk)).unwrap_or_else(|_| "{}".to_string());
		self.storage.write(scope, &pretty)?;
		match scope {
			SettingsScope::Global => self.modified_global.clear(),
			SettingsScope::Project => self.modified_project.clear(),
		}
		Ok(())
	}

	fn bool_value(&self, path: &[&str], default: bool) -> bool {
		value_at(&self.settings, path)
			.and_then(Value::as_bool)
			.unwrap_or(default)
	}

	fn number_value(&self, path: &[&str], default: i64) -> i64 {
		value_at(&self.settings, path)
			.and_then(Value::as_i64)
			.unwrap_or(default)
	}

	fn string_value(&self, path: &[&str]) -> Option<String> {
		value_at(&self.settings, path)
			.and_then(Value::as_str)
			.map(str::to_string)
	}

	pub fn get_default_provider(&self) -> Option<String> {
		self.string_value(&["defaultProvider"])
	}

	pub fn get_default_model(&self) -> Option<String> {
		self.string_value(&["defaultModel"])
	}

	pub fn get_default_thinking_level(&self) -> Option<ThinkingLevel> {
		self.string_value(&["defaultThinkingLevel"])
			.as_deref()
			.and_then(parse_thinking_level)
	}

	pub fn set_default_provider(&mut self, provider: &str) {
		self.set_global(&["defaultProvider"], Value::String(provider.to_string()));
	}

	pub fn set_default_model(&mut self, model_id: &str) {
		self.set_global(&["defaultModel"], Value::String(model_id.to_string()));
	}

	pub fn set_default_model_and_provider(&mut self, provider: &str, model_id: &str) {
		self.set_global(&["defaultProvider"], Value::String(provider.to_string()));
		self.set_global(&["defaultModel"], Value::String(model_id.to_string()));
	}

	pub fn set_default_thinking_level(&mut self, level: ThinkingLevel) {
		self.set_global(
			&["defaultThinkingLevel"],
			Value::String(serde_json::to_value(level).unwrap().as_str().unwrap().to_string()),
		);
	}

	pub fn set_thinking_level(&mut self, level: ThinkingLevel) {
		self.set_default_thinking_level(level);
	}

	pub fn get_theme_setting(&self) -> Option<String> {
		match value_at(&self.settings, &["theme"]) {
			Some(Value::String(value)) => Some(value.clone()),
			_ => None,
		}
	}

	pub fn get_theme(&self) -> Option<String> {
		self.get_theme_setting().filter(|theme| !theme.contains('/'))
	}

	pub fn set_theme(&mut self, theme: &str) {
		self.set_global(&["theme"], Value::String(theme.to_string()));
	}

	pub fn get_transport(&self) -> TransportSetting {
		self.string_value(&["transport"])
			.and_then(|value| TransportSetting::parse(&value))
			.unwrap_or(TransportSetting::Auto)
	}

	pub fn set_transport(&mut self, transport: TransportSetting) {
		self.set_global(&["transport"], Value::String(transport.as_str().to_string()));
	}

	pub fn get_steering_mode(&self) -> QueueMode {
		match self
			.string_value(&["steeringMode"])
			.unwrap_or_else(|| "one-at-a-time".to_string())
			.as_str()
		{
			"all" => QueueMode::All,
			_ => QueueMode::OneAtATime,
		}
	}

	pub fn set_steering_mode(&mut self, mode: QueueMode) {
		let value = match mode {
			QueueMode::All => "all",
			QueueMode::OneAtATime => "one-at-a-time",
		};
		self.set_global(&["steeringMode"], Value::String(value.to_string()));
	}

	pub fn get_follow_up_mode(&self) -> QueueMode {
		match self
			.string_value(&["followUpMode"])
			.unwrap_or_else(|| "one-at-a-time".to_string())
			.as_str()
		{
			"all" => QueueMode::All,
			_ => QueueMode::OneAtATime,
		}
	}

	pub fn set_follow_up_mode(&mut self, mode: QueueMode) {
		let value = match mode {
			QueueMode::All => "all",
			QueueMode::OneAtATime => "one-at-a-time",
		};
		self.set_global(&["followUpMode"], Value::String(value.to_string()));
	}

	pub fn get_model_thinking_level(&self, provider: &str, model_id: &str) -> Option<ThinkingLevel> {
		let key = format!("{provider}/{model_id}");
		value_at(&self.settings, &["modelThinkingLevels", &key])
			.and_then(Value::as_str)
			.and_then(parse_thinking_level)
	}

	pub fn get_all_model_thinking_levels(&self) -> BTreeMap<String, ThinkingLevel> {
		let mut result = BTreeMap::new();
		if let Some(map) = value_at(&self.settings, &["modelThinkingLevels"]).and_then(Value::as_object) {
			for (key, value) in map {
				if let Some(level) = value.as_str().and_then(parse_thinking_level) {
					result.insert(key.clone(), level);
				}
			}
		}
		result
	}

	pub fn set_model_thinking_level(&mut self, provider: &str, model_id: &str, level: ThinkingLevel) {
		let key = format!("{provider}/{model_id}");
		let mut map = value_at(&self.global_settings, &["modelThinkingLevels"])
			.and_then(Value::as_object)
			.cloned()
			.unwrap_or_default();
		map.insert(
			key,
			Value::String(serde_json::to_value(level).unwrap().as_str().unwrap().to_string()),
		);
		self.set_global(&["modelThinkingLevels"], Value::Object(map));
	}

	pub fn remove_model_thinking_level(&mut self, provider: &str, model_id: &str) {
		let key = format!("{provider}/{model_id}");
		let Some(map) = value_at(&self.global_settings, &["modelThinkingLevels"]).and_then(Value::as_object) else {
			return;
		};
		let mut map = map.clone();
		if map.remove(&key).is_none() {
			return;
		}
		if map.is_empty() {
			self.global_settings.remove("modelThinkingLevels");
			self.settings.remove("modelThinkingLevels");
		} else {
			set_at(
				&mut self.global_settings,
				&["modelThinkingLevels"],
				Value::Object(map.clone()),
			);
			set_at(&mut self.settings, &["modelThinkingLevels"], Value::Object(map));
		}
		Self::mark_modified(&mut self.modified_global, &["modelThinkingLevels"]);
		self.save();
	}

	pub fn get_session_share_destination(&self) -> SessionShareDestination {
		self.string_value(&["sessionShareDestination"])
			.as_deref()
			.and_then(SessionShareDestination::parse)
			.unwrap_or(SessionShareDestination::Auto)
	}

	pub fn set_session_share_destination(&mut self, destination: SessionShareDestination) {
		self.set_global(
			&["sessionShareDestination"],
			Value::String(destination.as_str().to_string()),
		);
	}

	pub fn get_last_changelog_version(&self) -> Option<String> {
		self.string_value(&["lastChangelogVersion"])
	}

	pub fn set_last_changelog_version(&mut self, version: &str) {
		self.set_global(&["lastChangelogVersion"], Value::String(version.to_string()));
	}

	pub fn get_radius_intro_shown(&self) -> bool {
		value_at(&self.settings, &["radiusIntroShown"]).and_then(Value::as_bool) == Some(true)
	}

	pub fn set_radius_intro_shown(&mut self) {
		self.set_global(&["radiusIntroShown"], Value::Bool(true));
	}

	pub fn get_compaction_enabled(&self) -> bool {
		self.bool_value(&["compaction", "enabled"], true)
	}

	/// Resolve a compaction token setting through model override, ordinary setting,
	/// then built-in default.
	fn compaction_token_setting(&self, field: &str, model: Option<(&str, &str)>) -> Result<i64, String> {
		let defaults = settings_defaults::settings_defaults();
		let default = defaults["compaction"][field].as_i64().unwrap_or(0);
		let mut selected = None;
		if let Some(ordinary) = value_at(&self.settings, &["compaction", field]) {
			let Some(number) = as_safe_nonnegative_integer(ordinary) else {
				return Err(format!(
					"Invalid compaction.{field} setting: {}. Expected a non-negative safe integer.",
					js_string_value(ordinary)
				));
			};
			selected = Some(number);
		}
		if let Some((provider, id)) = model {
			let key = format!("{provider}/{id}");
			if let Some(entry) = value_at(&self.settings, &["compaction", "modelOverrides", &key]) {
				if !entry.is_object() {
					return Err(format!(
						"Invalid compaction.modelOverrides[\"{key}\"] setting: {}. Expected an object.",
						js_string_value(entry)
					));
				}
				if let Some(override_value) = entry.get(field) {
					let Some(number) = as_safe_nonnegative_integer(override_value) else {
						return Err(format!(
							"Invalid compaction.modelOverrides[\"{key}\"].{field} setting: {}. Expected a non-negative safe integer.",
							js_string_value(override_value)
						));
					};
					selected = Some(number);
				}
			}
		}
		Ok(selected.unwrap_or(default))
	}

	pub fn get_compaction_reserve_tokens(&self, model: Option<(&str, &str)>) -> Result<i64, String> {
		self.compaction_token_setting("reserveTokens", model)
	}

	pub fn get_compaction_keep_recent_tokens(&self, model: Option<(&str, &str)>) -> Result<i64, String> {
		self.compaction_token_setting("keepRecentTokens", model)
	}

	pub fn get_compaction_settings(&self, model: Option<(&str, &str)>) -> Result<CompactionSettings, String> {
		Ok(CompactionSettings {
			enabled: self.get_compaction_enabled(),
			reserve_tokens: self.get_compaction_reserve_tokens(model)?,
			keep_recent_tokens: self.get_compaction_keep_recent_tokens(model)?,
		})
	}

	pub fn set_compaction_enabled(&mut self, enabled: bool) {
		self.set_global(&["compaction", "enabled"], Value::Bool(enabled));
	}

	pub fn get_branch_summary_settings(&self) -> BranchSummarySettings {
		BranchSummarySettings {
			reserve_tokens: self.number_value(&["branchSummary", "reserveTokens"], 16384),
			skip_prompt: self.bool_value(&["branchSummary", "skipPrompt"], false),
		}
	}

	pub fn get_branch_summary_skip_prompt(&self) -> bool {
		self.bool_value(&["branchSummary", "skipPrompt"], false)
	}

	pub fn get_retry_enabled(&self) -> bool {
		self.bool_value(&["retry", "enabled"], true)
	}

	pub fn set_retry_enabled(&mut self, enabled: bool) {
		self.set_global(&["retry", "enabled"], Value::Bool(enabled));
	}

	pub fn get_retry_settings(&self) -> RetrySettings {
		RetrySettings {
			enabled: self.get_retry_enabled(),
			max_retries: self.number_value(&["retry", "maxRetries"], 3),
			base_delay_ms: self.number_value(&["retry", "baseDelayMs"], 2000),
			max_agent_delay_ms: self.number_value(&["retry", "maxAgentDelayMs"], DEFAULT_MAX_AGENT_RETRY_DELAY_MS),
		}
	}

	pub fn get_provider_retry_settings(&self) -> ProviderRetrySettings {
		ProviderRetrySettings {
			timeout_ms: value_at(&self.settings, &["retry", "provider", "timeoutMs"]).and_then(Value::as_i64),
			max_retries: value_at(&self.settings, &["retry", "provider", "maxRetries"]).and_then(Value::as_i64),
			max_retry_delay_ms: self.number_value(&["retry", "provider", "maxRetryDelayMs"], 60000),
		}
	}

	pub fn get_http_idle_timeout_ms(&self) -> Result<i64, String> {
		let parsed = parse_timeout_setting(value_at(&self.settings, &["httpIdleTimeoutMs"]), "httpIdleTimeoutMs")?;
		Ok(parsed.unwrap_or(DEFAULT_HTTP_IDLE_TIMEOUT_MS))
	}

	pub fn set_http_idle_timeout_ms(&mut self, timeout_ms: i64) -> Result<(), String> {
		if timeout_ms < 0 {
			return Err(format!("Invalid httpIdleTimeoutMs setting: {timeout_ms}"));
		}
		self.set_global(&["httpIdleTimeoutMs"], Value::Number(timeout_ms.into()));
		Ok(())
	}

	pub fn get_cache_warming_mode(&self) -> CacheWarmingMode {
		value_at(&self.global_settings, &["cacheWarming"])
			.and_then(Value::as_str)
			.and_then(CacheWarmingMode::parse)
			.unwrap_or(CacheWarmingMode::Idle)
	}

	pub fn set_cache_warming_mode(&mut self, mode: CacheWarmingMode) {
		self.set_global(&["cacheWarming"], Value::String(mode.as_str().to_string()));
	}

	pub fn get_websocket_connect_timeout_ms(&self) -> Result<Option<i64>, String> {
		parse_timeout_setting(
			value_at(&self.settings, &["websocketConnectTimeoutMs"]),
			"websocketConnectTimeoutMs",
		)
	}

	pub fn get_web_socket_connect_timeout_ms(&self) -> Result<Option<i64>, String> {
		self.get_websocket_connect_timeout_ms()
	}

	pub fn get_hide_thinking_block(&self) -> bool {
		self.bool_value(&["hideThinkingBlock"], false)
	}

	pub fn set_hide_thinking_block(&mut self, hide: bool) {
		self.set_global(&["hideThinkingBlock"], Value::Bool(hide));
	}

	pub fn get_external_editor_command(&self) -> String {
		if let Some(command) = self.string_value(&["externalEditor"])
			&& !command.trim().is_empty()
		{
			return command;
		}
		for var in ["VISUAL", "EDITOR"] {
			if let Ok(value) = std::env::var(var)
				&& !value.is_empty()
			{
				return value;
			}
		}
		if cfg!(windows) {
			"notepad".to_string()
		} else {
			"nano".to_string()
		}
	}

	pub fn get_shell_path(&self) -> Option<String> {
		self.string_value(&["shellPath"])
			.map(|value| normalize_path(&value, &PathInputOptions::default()))
	}

	pub fn set_shell_path(&mut self, path: Option<String>) {
		match path {
			Some(path) => self.set_global(&["shellPath"], Value::String(path)),
			None => self.remove_global(&["shellPath"]),
		}
	}

	pub fn get_quiet_startup(&self) -> QuietStartup {
		match value_at(&self.settings, &["quietStartup"]) {
			Some(Value::Bool(true)) => QuietStartup::All,
			Some(Value::String(value)) if value == "header" => QuietStartup::Header,
			_ => QuietStartup::Off,
		}
	}

	pub fn set_quiet_startup(&mut self, quiet: QuietStartup) {
		let value = match quiet {
			QuietStartup::Off => Value::Bool(false),
			QuietStartup::All => Value::Bool(true),
			QuietStartup::Header => Value::String("header".to_string()),
		};
		self.set_global(&["quietStartup"], value);
	}

	pub fn get_default_project_trust(&self) -> DefaultProjectTrust {
		match value_at(&self.global_settings, &["defaultProjectTrust"]).and_then(Value::as_str) {
			Some("always") => DefaultProjectTrust::Always,
			Some("never") => DefaultProjectTrust::Never,
			_ => DefaultProjectTrust::Ask,
		}
	}

	pub fn set_default_project_trust(&mut self, value: DefaultProjectTrust) {
		self.set_global(&["defaultProjectTrust"], Value::String(value.as_str().to_string()));
	}

	pub fn get_shell_command_prefix(&self) -> Option<String> {
		self.string_value(&["shellCommandPrefix"])
	}

	pub fn set_shell_command_prefix(&mut self, prefix: Option<String>) {
		match prefix {
			Some(prefix) => self.set_global(&["shellCommandPrefix"], Value::String(prefix)),
			None => self.remove_global(&["shellCommandPrefix"]),
		}
	}

	pub fn get_collapse_changelog(&self) -> bool {
		self.bool_value(&["collapseChangelog"], false)
	}

	pub fn set_collapse_changelog(&mut self, collapse: bool) {
		self.set_global(&["collapseChangelog"], Value::Bool(collapse));
	}

	pub fn get_enable_analytics(&self) -> bool {
		self.bool_value(&["enableAnalytics"], false)
	}

	pub fn get_tracking_id(&self) -> Option<String> {
		self.string_value(&["trackingId"])
	}

	pub fn set_enable_analytics(&mut self, enabled: bool) {
		self.set_global(&["enableAnalytics"], Value::Bool(enabled));
		if enabled && self.get_tracking_id().is_none() {
			let id = random_uuid_v4();
			self.set_global(&["trackingId"], Value::String(id));
		}
	}

	pub fn get_or_create_device_id(&mut self) -> String {
		if let Some(id) = value_at(&self.global_settings, &["deviceId"]).and_then(Value::as_str) {
			return id.to_string();
		}
		let id = random_uuid_v4();
		self.set_global(&["deviceId"], Value::String(id.clone()));
		id
	}

	pub fn get_enabled_models(&self) -> Option<Vec<String>> {
		value_at(&self.settings, &["enabledModels"])
			.and_then(Value::as_array)
			.map(|entries| entries.iter().filter_map(|e| e.as_str().map(str::to_string)).collect())
	}

	pub fn set_enabled_models(&mut self, patterns: Option<Vec<String>>) {
		match patterns {
			Some(patterns) => self.set_global(
				&["enabledModels"],
				Value::Array(patterns.into_iter().map(Value::String).collect()),
			),
			None => self.remove_global(&["enabledModels"]),
		}
	}

	/// The resolved `defaultTools` selection, or `None` when no layer sets it.
	pub fn get_default_tools(&self) -> Option<Vec<String>> {
		let tools = value_at(&self.settings, &["defaultTools"])?;
		let entries: Vec<String> = tools
			.as_array()
			.map(|entries| entries.iter().filter_map(|e| e.as_str().map(str::to_string)).collect())
			.unwrap_or_default();
		Some(resolve_default_tools(&entries))
	}

	pub fn get_double_escape_action(&self) -> String {
		self.string_value(&["doubleEscapeAction"])
			.unwrap_or_else(|| "tree".to_string())
	}

	pub fn set_double_escape_action(&mut self, action: &str) {
		self.set_global(&["doubleEscapeAction"], Value::String(action.to_string()));
	}

	pub fn get_tree_filter_mode(&self) -> String {
		match self.string_value(&["treeFilterMode"]).as_deref() {
			Some(mode @ ("default" | "no-tools" | "user-only" | "labeled-only" | "all")) => mode.to_string(),
			_ => "default".to_string(),
		}
	}

	pub fn set_tree_filter_mode(&mut self, mode: &str) {
		self.set_global(&["treeFilterMode"], Value::String(mode.to_string()));
	}

	pub fn get_show_hardware_cursor(&self) -> bool {
		if let Some(value) = value_at(&self.settings, &["showHardwareCursor"]).and_then(Value::as_bool) {
			return value;
		}
		std::env::var("RUSTY_HARDWARE_CURSOR").ok().as_deref() == Some("1")
	}

	pub fn set_show_hardware_cursor(&mut self, enabled: bool) {
		self.set_global(&["showHardwareCursor"], Value::Bool(enabled));
	}

	pub fn get_editor_padding_x(&self) -> i64 {
		self.number_value(&["editorPaddingX"], 0)
	}

	pub fn set_editor_padding_x(&mut self, padding: i64) {
		self.set_global(&["editorPaddingX"], Value::Number(padding.clamp(0, 3).into()));
	}

	pub fn get_output_pad(&self) -> i64 {
		match value_at(&self.settings, &["outputPad"]).and_then(Value::as_i64) {
			Some(0) => 0,
			_ => 1,
		}
	}

	pub fn set_output_pad(&mut self, padding: i64) {
		let padding = if padding == 0 { 0 } else { 1 };
		self.set_global(&["outputPad"], Value::Number(padding.into()));
	}

	pub fn get_autocomplete_max_visible(&self) -> i64 {
		self.number_value(&["autocompleteMaxVisible"], 5)
	}

	pub fn set_autocomplete_max_visible(&mut self, max_visible: i64) {
		self.set_global(
			&["autocompleteMaxVisible"],
			Value::Number(max_visible.clamp(3, 20).into()),
		);
	}

	pub fn get_code_block_indent(&self) -> String {
		self.string_value(&["markdown", "codeBlockIndent"])
			.unwrap_or_else(|| "  ".to_string())
	}

	pub fn get_mermaid_rendering_mode(&self) -> MermaidRenderingMode {
		match self.string_value(&["markdown", "mermaid"]).as_deref() {
			Some("off") => MermaidRenderingMode::Off,
			Some("final") => MermaidRenderingMode::Final,
			_ => MermaidRenderingMode::Streaming,
		}
	}

	pub fn set_mermaid_rendering_mode(&mut self, mode: MermaidRenderingMode) {
		self.set_global(&["markdown", "mermaid"], Value::String(mode.as_str().to_string()));
	}

	pub fn get_show_link_urls(&self) -> bool {
		self.bool_value(&["markdown", "showLinkUrls"], false)
	}

	pub fn set_show_link_urls(&mut self, show: bool) {
		self.set_global(&["markdown", "showLinkUrls"], Value::Bool(show));
	}

	pub fn get_warnings(&self) -> Map<String, Value> {
		value_at(&self.settings, &["warnings"])
			.and_then(Value::as_object)
			.cloned()
			.unwrap_or_default()
	}

	pub fn set_warnings(&mut self, warnings: Map<String, Value>) {
		self.set_global(&["warnings"], Value::Object(warnings));
	}

	/// Transcript notices with defaults filled in.
	pub fn get_notices(&self) -> Map<String, Value> {
		let mut notices = settings_defaults::settings_defaults()["notices"]
			.as_object()
			.cloned()
			.unwrap_or_default();
		if let Some(configured) = value_at(&self.settings, &["notices"]).and_then(Value::as_object) {
			for (key, value) in configured {
				notices.insert(key.clone(), value.clone());
			}
		}
		notices
	}

	/// Show or hide one transcript notice.
	pub fn set_notice(&mut self, key: &str, shown: bool) {
		self.set_global(&["notices", key], Value::Bool(shown));
	}

	pub fn get_terminal_capability_overrides(&self) -> TerminalCapabilityOverrides {
		let terminal = value_at(&self.settings, &["terminal"]).and_then(Value::as_object);
		let images = match terminal.and_then(|terminal| terminal.get("images")) {
			Some(Value::String(value)) if value == "kitty" => Some(Some(ImageProtocol::Kitty)),
			Some(Value::String(value)) if value == "iterm2" => Some(Some(ImageProtocol::Iterm2)),
			Some(Value::Bool(false)) => Some(None),
			_ => None,
		};
		TerminalCapabilityOverrides {
			images,
			true_color: terminal
				.and_then(|terminal| terminal.get("trueColor"))
				.and_then(Value::as_bool),
			hyperlinks: terminal
				.and_then(|terminal| terminal.get("hyperlinks"))
				.and_then(Value::as_bool),
		}
	}

	pub fn get_show_images(&self) -> bool {
		self.bool_value(&["terminal", "showImages"], true)
	}

	pub fn set_show_images(&mut self, show: bool) {
		self.set_global(&["terminal", "showImages"], Value::Bool(show));
	}

	pub fn get_image_width_cells(&self) -> i64 {
		match value_at(&self.settings, &["terminal", "imageWidthCells"]).and_then(Value::as_f64) {
			Some(width) if width.is_finite() => (width.floor() as i64).max(1),
			_ => 60,
		}
	}

	pub fn set_image_width_cells(&mut self, width: f64) {
		self.set_global(
			&["terminal", "imageWidthCells"],
			Value::from((width.floor() as i64).max(1)),
		);
	}

	pub fn get_clear_on_shrink(&self) -> bool {
		if let Some(value) = value_at(&self.settings, &["terminal", "clearOnShrink"]).and_then(Value::as_bool) {
			return value;
		}
		std::env::var("RUSTY_CLEAR_ON_SHRINK").ok().as_deref() == Some("1")
	}

	pub fn set_clear_on_shrink(&mut self, enabled: bool) {
		self.set_global(&["terminal", "clearOnShrink"], Value::Bool(enabled));
	}

	pub fn get_show_terminal_progress(&self) -> bool {
		self.bool_value(&["terminal", "showTerminalProgress"], false)
	}

	pub fn set_show_terminal_progress(&mut self, enabled: bool) {
		self.set_global(&["terminal", "showTerminalProgress"], Value::Bool(enabled));
	}

	pub fn get_tui_mode(&self) -> TuiMode {
		match self.string_value(&["tuiMode"]).as_deref() {
			Some("regular") => TuiMode::Regular,
			_ => TuiMode::Fullscreen,
		}
	}

	pub fn set_tui_mode(&mut self, mode: TuiMode) {
		self.set_global(&["tuiMode"], Value::String(mode.as_str().to_string()));
	}

	pub fn get_fullscreen_exit_output(&self) -> FullscreenExitOutput {
		match self.string_value(&["fullscreenExitOutput"]).as_deref() {
			Some("resume-hint") => FullscreenExitOutput::ResumeHint,
			_ => FullscreenExitOutput::Transcript,
		}
	}

	pub fn set_fullscreen_exit_output(&mut self, output: FullscreenExitOutput) {
		self.set_global(&["fullscreenExitOutput"], Value::String(output.as_str().to_string()));
	}

	pub fn get_fullscreen_scrollbar(&self) -> String {
		match self.string_value(&["fullscreenScrollbar"]).as_deref() {
			Some(mode @ ("always" | "hidden")) => mode.to_string(),
			_ => "auto".to_string(),
		}
	}

	pub fn set_fullscreen_scrollbar(&mut self, mode: &str) {
		self.set_global(&["fullscreenScrollbar"], Value::String(mode.to_string()));
	}

	pub fn get_fullscreen_copy_on_select(&self) -> bool {
		self.bool_value(&["fullscreenCopyOnSelect"], true)
	}

	pub fn set_fullscreen_copy_on_select(&mut self, enabled: bool) {
		self.set_global(&["fullscreenCopyOnSelect"], Value::Bool(enabled));
	}

	pub fn get_fullscreen_wheel_scroll_lines(&self) -> Value {
		match value_at(&self.settings, &["fullscreenWheelScrollLines"]) {
			Some(Value::Number(number)) => {
				let lines = number.as_f64().unwrap_or(0.0);
				if lines.is_finite() {
					Value::Number((lines.floor() as i64).clamp(1, 100).into())
				} else {
					Value::String("auto".to_string())
				}
			}
			_ => Value::String("auto".to_string()),
		}
	}

	pub fn set_fullscreen_wheel_scroll_lines(&mut self, lines: Value) {
		let normalized = match lines {
			Value::String(value) if value == "auto" => Value::String(value),
			Value::Number(number) => {
				let value = number.as_f64().unwrap_or(0.0);
				Value::Number((value.floor() as i64).clamp(1, 100).into())
			}
			_ => return,
		};
		self.set_global(&["fullscreenWheelScrollLines"], normalized);
	}

	pub fn get_image_auto_resize(&self) -> bool {
		self.bool_value(&["images", "autoResize"], true)
	}

	pub fn set_image_auto_resize(&mut self, enabled: bool) {
		self.set_global(&["images", "autoResize"], Value::Bool(enabled));
	}

	pub fn get_block_images(&self) -> bool {
		self.bool_value(&["images", "blockImages"], false)
	}

	pub fn set_block_images(&mut self, blocked: bool) {
		self.set_global(&["images", "blockImages"], Value::Bool(blocked));
	}

	pub fn get_enable_skill_commands(&self) -> bool {
		self.bool_value(&["enableSkillCommands"], true)
	}

	pub fn set_enable_skill_commands(&mut self, enabled: bool) {
		self.set_global(&["enableSkillCommands"], Value::Bool(enabled));
	}

	pub fn get_session_dir(&self) -> Option<String> {
		self.string_value(&["sessionDir"])
			.map(|value| normalize_path(&value, &PathInputOptions::default()))
	}

	pub fn get_thinking_budgets(&self) -> Option<Map<String, Value>> {
		value_at(&self.settings, &["thinkingBudgets"])
			.and_then(Value::as_object)
			.cloned()
	}

	pub fn get_npm_command(&self) -> Option<Vec<String>> {
		value_at(&self.settings, &["npmCommand"])
			.and_then(Value::as_array)
			.map(|entries| entries.iter().filter_map(|e| e.as_str().map(str::to_string)).collect())
	}

	pub fn set_npm_command(&mut self, command: Option<Vec<String>>) {
		match command {
			Some(command) => self.set_global(
				&["npmCommand"],
				Value::Array(command.into_iter().map(Value::String).collect()),
			),
			None => self.remove_global(&["npmCommand"]),
		}
	}

	fn string_list(&self, field: &str) -> Vec<String> {
		value_at(&self.settings, &[field])
			.and_then(Value::as_array)
			.map(|entries| entries.iter().filter_map(|e| e.as_str().map(str::to_string)).collect())
			.unwrap_or_default()
	}

	fn set_string_list(&mut self, field: &str, values: Vec<String>) {
		self.set_global(&[field], Value::Array(values.into_iter().map(Value::String).collect()));
	}

	pub fn get_skill_paths(&self) -> Vec<String> {
		self.string_list("skills")
	}

	pub fn set_skill_paths(&mut self, paths: Vec<String>) {
		self.set_string_list("skills", paths);
	}

	pub fn get_prompt_template_paths(&self) -> Vec<String> {
		self.string_list("prompts")
	}

	pub fn set_prompt_template_paths(&mut self, paths: Vec<String>) {
		self.set_string_list("prompts", paths);
	}

	pub fn get_extension_paths(&self) -> Vec<String> {
		self.string_list("extensions")
	}

	pub fn set_extension_paths(&mut self, paths: Vec<String>) {
		self.set_string_list("extensions", paths);
	}

	pub fn set_project_extension_paths(&mut self, paths: Vec<String>) {
		self.set_project(
			&["extensions"],
			Value::Array(paths.into_iter().map(Value::String).collect()),
		);
	}

	pub fn get_theme_paths(&self) -> Vec<String> {
		self.string_list("themes")
	}

	pub fn set_theme_paths(&mut self, paths: Vec<String>) {
		self.set_string_list("themes", paths);
	}

	pub fn set_project_theme_paths(&mut self, paths: Vec<String>) {
		self.set_project(
			&["themes"],
			Value::Array(paths.into_iter().map(Value::String).collect()),
		);
	}
	pub fn set_project_skill_paths(&mut self, paths: Vec<String>) {
		self.set_project(
			&["skills"],
			Value::Array(paths.into_iter().map(Value::String).collect()),
		);
	}

	pub fn set_project_prompt_template_paths(&mut self, paths: Vec<String>) {
		self.set_project(
			&["prompts"],
			Value::Array(paths.into_iter().map(Value::String).collect()),
		);
	}
}

fn parse_thinking_level(value: &str) -> Option<ThinkingLevel> {
	crate::cli::args::is_valid_thinking_level(value)
}

fn parse_timeout_setting(value: Option<&Value>, setting_name: &str) -> Result<Option<i64>, String> {
	let Some(value) = value else {
		return Ok(None);
	};
	match crate::core::http_dispatcher::parse_http_idle_timeout_ms(value) {
		Some(timeout) => Ok(Some(timeout)),
		None => Err(format!("Invalid {setting_name} setting: {value}")),
	}
}

fn load_layer(storage: &Storage, scope: SettingsScope, trusted: bool) -> (Map<String, Value>, Option<String>) {
	if scope == SettingsScope::Project && !trusted {
		return (Map::new(), None);
	}
	match storage.read(scope) {
		Ok(Some(content)) => match serde_json::from_str::<Value>(strip_bom(&content)) {
			Ok(Value::Object(settings)) => (migrate_settings(settings), None),
			Ok(_) => (Map::new(), Some("settings must be a JSON object".to_string())),
			Err(error) => (Map::new(), Some(error.to_string())),
		},
		Ok(None) => (Map::new(), None),
		Err(error) => (Map::new(), Some(error)),
	}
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

#[cfg(test)]
pub(crate) mod tests_support {
	use super::*;

	pub(crate) fn manager_with_error(scope: SettingsScope, message: &str) -> SettingsManager {
		let storage = Storage::Memory {
			global: Mutex::new(None),
			project: Mutex::new(None),
		};
		let mut manager = SettingsManager::from_storage(storage, true, BTreeMap::new());
		manager.record_error(scope, message.to_string());
		manager
	}
}

#[cfg(test)]
mod tests {
	use super::*;
	use serde_json::json;

	fn map(value: Value) -> Map<String, Value> {
		value.as_object().cloned().unwrap_or_default()
	}

	#[test]
	fn deep_merge_prefers_overrides() {
		let base = map(json!({"a":1,"c":{"d":2,"e":3}}));
		let overrides = map(json!({"b":2,"c":{"d":9}}));
		let merged = deep_merge_objects(&base, &overrides);
		assert_eq!(merged["a"], 1);
		assert_eq!(merged["c"]["d"], 9);
		assert_eq!(merged["c"]["e"], 3);
	}

	#[test]
	fn migrates_legacy_fields() {
		let migrated = migrate_settings(map(json!({
			"queueMode": "all",
			"websockets": true,
			"showCacheMissNotices": true,
			"retry": {"maxDelayMs": 5}
		})));
		assert_eq!(migrated["steeringMode"], "all");
		assert_eq!(migrated["transport"], "websocket");
		assert_eq!(migrated["notices"]["cacheMisses"], true);
		assert_eq!(migrated["retry"]["provider"]["maxRetryDelayMs"], 5);
		assert!(!migrated.contains_key("queueMode"));
	}

	#[test]
	fn tool_modifiers_apply_in_order() {
		let result = apply_tool_modifiers(
			&["read".to_string(), "bash".to_string()],
			&["+edit".to_string(), "-bash".to_string()],
		);
		assert_eq!(result, vec!["read".to_string(), "edit".to_string()]);
	}

	#[test]
	fn tool_list_errors() {
		assert_eq!(get_tool_list_error(&["read".to_string()]), None);
		assert!(get_tool_list_error(&["read".to_string(), "+edit".to_string()]).is_some());
		assert!(get_tool_list_error(&["+ed*".to_string()]).is_some());
	}

	#[test]
	fn in_memory_round_trip() {
		let mut manager = SettingsManager::in_memory(map(json!({"theme": "dark"})), true);
		assert_eq!(manager.get_theme(), Some("dark".to_string()));
		manager.set_hide_thinking_block(true);
		assert!(manager.get_hide_thinking_block());
		manager.set_editor_padding_x(9);
		assert_eq!(manager.get_editor_padding_x(), 3);
	}

	#[test]
	fn project_writes_require_trust() {
		let mut manager = SettingsManager::in_memory(Map::new(), false);
		manager.set_project_theme_paths(vec!["x".to_string()]);
		assert!(manager.get_theme_paths().is_empty());
	}

	#[test]
	fn compaction_model_override_resolves() {
		let manager = SettingsManager::in_memory(
			map(json!({"compaction": {"reserveTokens": 100, "modelOverrides": {"p/m": {"reserveTokens": 7}}}})),
			true,
		);
		assert_eq!(manager.get_compaction_reserve_tokens(None).unwrap(), 100);
		assert_eq!(manager.get_compaction_reserve_tokens(Some(("p", "m"))).unwrap(), 7);
	}

	struct TestDirs {
		root: PathBuf,
		agent: PathBuf,
		project: PathBuf,
	}

	impl TestDirs {
		fn new(name: &str) -> Self {
			let root = std::env::temp_dir().join(format!("rusty-settings-{name}-{}", rand::random::<u64>()));
			let _ = std::fs::remove_dir_all(&root);
			let agent = root.join("agent");
			let project = root.join("project");
			std::fs::create_dir_all(&agent).unwrap();
			std::fs::create_dir_all(&project).unwrap();
			Self { root, agent, project }
		}

		fn create(&self, trusted: bool) -> SettingsManager {
			SettingsManager::create(&self.project.to_string_lossy(), &self.agent.to_string_lossy(), trusted)
		}

		fn global_path(&self) -> PathBuf {
			self.agent.join("settings.json")
		}

		fn project_path(&self) -> PathBuf {
			self.project.join(CONFIG_DIR_NAME).join("settings.json")
		}
	}

	impl Drop for TestDirs {
		fn drop(&mut self) {
			let _ = std::fs::remove_dir_all(&self.root);
		}
	}

	fn write_json(path: &Path, value: &Value) {
		if let Some(parent) = path.parent() {
			std::fs::create_dir_all(parent).unwrap();
		}
		std::fs::write(path, serde_json::to_string(value).unwrap()).unwrap();
	}

	fn read_json(path: &Path) -> Value {
		serde_json::from_str(&std::fs::read_to_string(path).unwrap()).unwrap()
	}

	#[tokio::test]
	async fn preserves_external_edits_and_in_memory_overrides() {
		let dirs = TestDirs::new("external-preserve");
		write_json(
			&dirs.global_path(),
			&json!({"theme": "dark", "defaultModel": "claude-sonnet"}),
		);
		let mut manager = dirs.create(true);
		let mut current = read_json(&dirs.global_path());
		current["enabledModels"] = json!(["claude-opus-4-5", "gpt-5.2-codex"]);
		write_json(&dirs.global_path(), &current);
		manager.set_default_thinking_level(ThinkingLevel::High);
		manager.flush().await;
		let saved = read_json(&dirs.global_path());
		assert_eq!(saved["enabledModels"], json!(["claude-opus-4-5", "gpt-5.2-codex"]));
		assert_eq!(saved["defaultThinkingLevel"], "high");
		assert_eq!(saved["theme"], "dark");
		assert_eq!(saved["defaultModel"], "claude-sonnet");

		let dirs = TestDirs::new("external-custom");
		write_json(&dirs.global_path(), &json!({"defaultModel": "claude-sonnet"}));
		let mut manager = dirs.create(true);
		let mut current = read_json(&dirs.global_path());
		current["shellPath"] = json!("/bin/zsh");
		current["customSetting"] = json!({"nested": true});
		write_json(&dirs.global_path(), &current);
		manager.set_theme("light");
		manager.flush().await;
		let saved = read_json(&dirs.global_path());
		assert_eq!(saved["shellPath"], "/bin/zsh");
		assert_eq!(saved["customSetting"], json!({"nested": true}));
		assert_eq!(saved["theme"], "light");

		let dirs = TestDirs::new("external-same-key");
		write_json(&dirs.global_path(), &json!({"theme": "dark"}));
		let mut manager = dirs.create(true);
		let mut current = read_json(&dirs.global_path());
		current["defaultThinkingLevel"] = json!("low");
		write_json(&dirs.global_path(), &current);
		manager.set_default_thinking_level(ThinkingLevel::High);
		manager.flush().await;
		assert_eq!(read_json(&dirs.global_path())["defaultThinkingLevel"], "high");
	}

	#[tokio::test]
	async fn device_id_and_radius_intro_persist_globally() {
		let dirs = TestDirs::new("device");
		write_json(&dirs.global_path(), &json!({"theme": "dark"}));
		write_json(&dirs.project_path(), &json!({"deviceId": "project-device"}));
		let mut first = dirs.create(true);
		let device_id = first.get_or_create_device_id();
		first.flush().await;
		let parts: Vec<&str> = device_id.split('-').collect();
		assert_eq!(
			parts.iter().map(|part| part.len()).collect::<Vec<_>>(),
			vec![8, 4, 4, 4, 12]
		);
		assert!(device_id.chars().all(|ch| ch.is_ascii_hexdigit() || ch == '-'));
		assert_eq!(first.get_or_create_device_id(), device_id);
		let mut second = dirs.create(true);
		assert_eq!(second.get_or_create_device_id(), device_id);
		assert_eq!(
			read_json(&dirs.global_path()),
			json!({"theme": "dark", "deviceId": device_id})
		);

		let dirs = TestDirs::new("radius");
		write_json(&dirs.global_path(), &json!({"theme": "dark"}));
		let mut manager = dirs.create(true);
		assert!(!manager.get_radius_intro_shown());
		manager.set_radius_intro_shown();
		manager.flush().await;
		assert!(manager.get_radius_intro_shown());
		assert_eq!(
			read_json(&dirs.global_path()),
			json!({"theme": "dark", "radiusIntroShown": true})
		);
		assert!(dirs.create(true).get_radius_intro_shown());
		write_json(&dirs.global_path(), &json!({"theme": "dark"}));
		assert!(!dirs.create(true).get_radius_intro_shown());
	}

	#[tokio::test]
	async fn notices_fill_defaults_migrate_and_write_only_toggled_key() {
		let manager = SettingsManager::in_memory(map(json!({"notices": {"cacheMisses": true}})), true);
		let notices = manager.get_notices();
		let defaults = settings_defaults::settings_defaults()["notices"]
			.as_object()
			.cloned()
			.unwrap();
		assert_eq!(notices["cacheMisses"], true);
		assert_eq!(notices["cacheWarming"], defaults["cacheWarming"]);
		assert_eq!(notices["compactionCosts"], defaults["compactionCosts"]);
		assert_eq!(notices["reasoningDrops"], defaults["reasoningDrops"]);

		let dirs = TestDirs::new("notices-migrate");
		write_json(&dirs.global_path(), &json!({"showCacheMissNotices": false}));
		let mut manager = dirs.create(true);
		assert_eq!(
			Value::Object(manager.get_notices()),
			json!({"cacheMisses": false, "cacheWarming": false, "compactionCosts": false, "reasoningDrops": false})
		);
		manager.set_notice("reasoningDrops", true);
		manager.flush().await;
		assert_eq!(
			read_json(&dirs.global_path()),
			json!({"notices": {"cacheMisses": false, "cacheWarming": false, "compactionCosts": false, "reasoningDrops": true}})
		);

		let dirs = TestDirs::new("notices-global-only");
		write_json(&dirs.project_path(), &json!({"notices": {"cacheMisses": false}}));
		let mut manager = dirs.create(true);
		manager.set_notice("cacheWarming", false);
		manager.flush().await;
		assert_eq!(
			read_json(&dirs.global_path()),
			json!({"notices": {"cacheWarming": false}})
		);
		assert_eq!(
			Value::Object(manager.get_notices()),
			json!({"cacheMisses": false, "cacheWarming": false, "compactionCosts": false, "reasoningDrops": false})
		);

		let dirs = TestDirs::new("notices-legacy-wins");
		write_json(
			&dirs.global_path(),
			&json!({"showCacheMissNotices": true, "notices": {"cacheWarming": false}}),
		);
		assert_eq!(
			Value::Object(dirs.create(true).get_notices()),
			json!({"cacheMisses": true, "cacheWarming": false, "compactionCosts": true, "reasoningDrops": true})
		);
	}

	#[tokio::test]
	async fn reload_keeps_previous_on_invalid_and_drain_errors_tracks_scopes() {
		let dirs = TestDirs::new("reload");
		write_json(&dirs.global_path(), &json!({"theme": "dark"}));
		let mut manager = dirs.create(true);
		write_json(
			&dirs.global_path(),
			&json!({"theme": "light", "defaultModel": "claude-sonnet"}),
		);
		manager.reload();
		assert_eq!(manager.get_theme().as_deref(), Some("light"));
		assert_eq!(manager.get_default_model().as_deref(), Some("claude-sonnet"));
		std::fs::write(dirs.global_path(), "{ invalid json").unwrap();
		manager.reload();
		assert_eq!(manager.get_theme().as_deref(), Some("light"));
		let errors = manager.drain_errors();
		assert_eq!(errors.len(), 1);
		assert_eq!(errors[0].scope, SettingsScope::Global);
		assert!(errors[0].path.as_deref().unwrap().ends_with("settings.json"));

		let dirs = TestDirs::new("errors");
		std::fs::write(dirs.global_path(), "{ invalid global json").unwrap();
		write_json(&dirs.project_path(), &json!({}));
		std::fs::write(dirs.project_path(), "{ invalid project json").unwrap();
		let mut manager = dirs.create(true);
		let errors = manager.drain_errors();
		assert_eq!(errors.len(), 2);
		assert_eq!(errors[0].scope, SettingsScope::Global);
		assert_eq!(errors[1].scope, SettingsScope::Project);
		assert!(manager.drain_errors().is_empty());
	}

	#[test]
	fn theme_setting_is_separate_from_fixed_theme_name() {
		let dirs = TestDirs::new("theme");
		write_json(&dirs.global_path(), &json!({"theme": "light/dark"}));
		let mut manager = dirs.create(true);
		assert_eq!(manager.get_theme(), None);
		assert_eq!(manager.get_theme_setting().as_deref(), Some("light/dark"));
		manager.set_theme("solarized-light/tokyo-night");
		assert_eq!(read_json(&dirs.global_path())["theme"], "solarized-light/tokyo-night");
	}

	#[tokio::test]
	async fn project_trust_controls_project_reads_writes_and_defaults() {
		let dirs = TestDirs::new("trust-read");
		write_json(&dirs.global_path(), &json!({"theme": "global"}));
		write_json(&dirs.project_path(), &json!({"theme": "project"}));
		let mut manager = dirs.create(false);
		assert!(!manager.is_project_trusted());
		assert_eq!(manager.get_theme().as_deref(), Some("global"));
		assert_eq!(manager.get_project_settings(), json!({}));
		manager.set_project_trusted(true);
		assert!(manager.is_project_trusted());
		assert_eq!(manager.get_theme().as_deref(), Some("project"));

		let dirs = TestDirs::new("trust-write");
		write_json(&dirs.project_path(), &json!({"skills": ["/existing"]}));
		let mut manager = dirs.create(false);
		manager.set_project_skill_paths(vec!["/new".into()]);
		manager.flush().await;
		assert_eq!(manager.get_project_settings(), json!({}));
		assert_eq!(read_json(&dirs.project_path()), json!({"skills": ["/existing"]}));
		assert!(manager.drain_errors().iter().any(|error| {
			error
				.message
				.contains("Project is not trusted; refusing to write project settings")
		}));

		let dirs = TestDirs::new("trust-default");
		write_json(&dirs.global_path(), &json!({"defaultProjectTrust": "always"}));
		write_json(&dirs.project_path(), &json!({"defaultProjectTrust": "never"}));
		assert_eq!(
			dirs.create(true).get_default_project_trust(),
			DefaultProjectTrust::Always
		);
		write_json(&dirs.global_path(), &json!({"defaultProjectTrust": "sometimes"}));
		assert_eq!(dirs.create(true).get_default_project_trust(), DefaultProjectTrust::Ask);
	}

	#[tokio::test]
	async fn project_directory_created_only_on_write() {
		let dirs = TestDirs::new("project-dir");
		write_json(&dirs.global_path(), &json!({"theme": "dark"}));
		assert!(!dirs.project.join(CONFIG_DIR_NAME).exists());
		let mut manager = dirs.create(true);
		assert!(!dirs.project.join(CONFIG_DIR_NAME).exists());
		assert_eq!(manager.get_theme().as_deref(), Some("dark"));
		manager.set_project_theme_paths(vec!["themes".into()]);
		manager.flush().await;
		assert!(dirs.project.join(CONFIG_DIR_NAME).exists());
		assert!(dirs.project_path().exists());
		assert_eq!(read_json(&dirs.project_path())["themes"], json!(["themes"]));
	}

	#[test]
	fn capability_retry_timeout_cache_and_editor_settings() {
		let manager = SettingsManager::in_memory(
			map(json!({"terminal": {"images": false, "trueColor": false, "hyperlinks": false}})),
			true,
		);
		let overrides = manager.get_terminal_capability_overrides();
		assert_eq!(overrides.images, Some(None));
		assert_eq!(overrides.true_color, Some(false));
		assert_eq!(overrides.hyperlinks, Some(false));
		let manager = SettingsManager::in_memory(
			map(json!({"terminal": {"images": "kitty", "trueColor": true, "hyperlinks": true}})),
			true,
		);
		let overrides = manager.get_terminal_capability_overrides();
		assert_eq!(overrides.images, Some(Some(ImageProtocol::Kitty)));
		assert_eq!(overrides.true_color, Some(true));
		assert_eq!(overrides.hyperlinks, Some(true));
		let manager = SettingsManager::in_memory(
			map(json!({"terminal": {"images": "auto", "trueColor": "auto", "hyperlinks": "auto"}})),
			true,
		);
		assert_eq!(
			manager.get_terminal_capability_overrides(),
			TerminalCapabilityOverrides::default()
		);

		let retry = SettingsManager::in_memory(Map::new(), true).get_retry_settings();
		assert!(retry.enabled);
		assert_eq!(retry.max_retries, 3);
		assert_eq!(retry.base_delay_ms, 2000);
		assert_eq!(retry.max_agent_delay_ms, 60000);
		let retry = SettingsManager::in_memory(
			map(json!({"retry": {"enabled": true, "maxRetries": 10, "baseDelayMs": 500, "maxAgentDelayMs": 5000}})),
			true,
		)
		.get_retry_settings();
		assert_eq!(retry.max_retries, 10);
		assert_eq!(retry.base_delay_ms, 500);
		assert_eq!(retry.max_agent_delay_ms, 5000);

		let manager = SettingsManager::in_memory(Map::new(), true);
		assert_eq!(
			manager.get_http_idle_timeout_ms().unwrap(),
			DEFAULT_HTTP_IDLE_TIMEOUT_MS
		);
		let dirs = TestDirs::new("timeout");
		write_json(&dirs.global_path(), &json!({"httpIdleTimeoutMs": 300000}));
		write_json(&dirs.project_path(), &json!({"httpIdleTimeoutMs": 0}));
		assert_eq!(dirs.create(true).get_http_idle_timeout_ms().unwrap(), 0);
		write_json(&dirs.project_path(), &json!({}));
		write_json(&dirs.global_path(), &json!({"httpIdleTimeoutMs": -1}));
		let error = dirs.create(true).get_http_idle_timeout_ms().unwrap_err();
		assert!(error.contains("Invalid httpIdleTimeoutMs setting"));

		let manager = SettingsManager::in_memory(Map::new(), true);
		assert!(!manager.get_external_editor_command().is_empty());
		let manager = SettingsManager::in_memory(map(json!({"externalEditor": "code --wait"})), true);
		assert_eq!(manager.get_external_editor_command(), "code --wait");
	}

	#[tokio::test]
	async fn cache_warming_tui_fullscreen_output_mermaid_and_shell_settings() {
		let dirs = TestDirs::new("runtime-ui");
		assert_eq!(dirs.create(true).get_cache_warming_mode(), CacheWarmingMode::Idle);
		write_json(&dirs.project_path(), &json!({"cacheWarming": "streaming"}));
		assert_eq!(dirs.create(true).get_cache_warming_mode(), CacheWarmingMode::Idle);
		write_json(&dirs.global_path(), &json!({"cacheWarming": "streaming"}));
		assert_eq!(dirs.create(true).get_cache_warming_mode(), CacheWarmingMode::Streaming);
		write_json(&dirs.global_path(), &json!({"cacheWarming": "bogus"}));
		assert_eq!(dirs.create(true).get_cache_warming_mode(), CacheWarmingMode::Idle);
		let mut manager = dirs.create(true);
		manager.set_cache_warming_mode(CacheWarmingMode::Off);
		manager.flush().await;
		assert_eq!(dirs.create(true).get_cache_warming_mode(), CacheWarmingMode::Off);
		assert_eq!(read_json(&dirs.global_path()), json!({"cacheWarming": "off"}));

		let dirs = TestDirs::new("tui");
		let mut manager = dirs.create(true);
		assert_eq!(manager.get_tui_mode(), TuiMode::Fullscreen);
		manager.set_tui_mode(TuiMode::Regular);
		manager.flush().await;
		assert_eq!(manager.get_tui_mode(), TuiMode::Regular);
		assert_eq!(read_json(&dirs.global_path())["tuiMode"], "regular");
		write_json(&dirs.global_path(), &json!({"tuiMode": "other"}));
		assert_eq!(dirs.create(true).get_tui_mode(), TuiMode::Fullscreen);
		write_json(&dirs.global_path(), &json!({"uiMode": "regular"}));
		assert_eq!(dirs.create(true).get_tui_mode(), TuiMode::Fullscreen);

		let dirs = TestDirs::new("fullscreen");
		let mut manager = dirs.create(true);
		assert_eq!(manager.get_fullscreen_exit_output(), FullscreenExitOutput::Transcript);
		assert_eq!(manager.get_fullscreen_scrollbar(), "auto");
		assert!(manager.get_fullscreen_copy_on_select());
		manager.set_fullscreen_exit_output(FullscreenExitOutput::ResumeHint);
		manager.set_fullscreen_scrollbar("hidden");
		manager.set_fullscreen_copy_on_select(false);
		manager.flush().await;
		let saved = read_json(&dirs.global_path());
		assert_eq!(saved["fullscreenExitOutput"], "resume-hint");
		assert_eq!(saved["fullscreenScrollbar"], "hidden");
		assert_eq!(saved["fullscreenCopyOnSelect"], false);
		write_json(
			&dirs.global_path(),
			&json!({"fullscreenExitOutput": "nothing", "fullscreenScrollbar": "sometimes"}),
		);
		let manager = dirs.create(true);
		assert_eq!(manager.get_fullscreen_exit_output(), FullscreenExitOutput::Transcript);
		assert_eq!(manager.get_fullscreen_scrollbar(), "auto");
		assert!(manager.get_fullscreen_copy_on_select());

		let dirs = TestDirs::new("wheel");
		let mut manager = dirs.create(true);
		assert_eq!(
			manager.get_fullscreen_wheel_scroll_lines(),
			Value::String("auto".into())
		);
		manager.set_fullscreen_wheel_scroll_lines(Value::from(3));
		manager.flush().await;
		assert_eq!(read_json(&dirs.global_path())["fullscreenWheelScrollLines"], 3);
		for (value, expected) in [
			(json!(7.9), json!(7)),
			(json!(0), json!(1)),
			(json!(1000), json!(100)),
			(json!("fast"), json!("auto")),
			(json!(null), json!("auto")),
		] {
			write_json(&dirs.global_path(), &json!({"fullscreenWheelScrollLines": value}));
			assert_eq!(dirs.create(true).get_fullscreen_wheel_scroll_lines(), expected);
		}

		let dirs = TestDirs::new("output-mermaid-shell");
		let mut manager = dirs.create(true);
		assert_eq!(manager.get_output_pad(), 1);
		manager.set_output_pad(0);
		manager.flush().await;
		assert_eq!(manager.get_output_pad(), 0);
		assert_eq!(read_json(&dirs.global_path())["outputPad"], 0);
		write_json(&dirs.global_path(), &json!({"outputPad": 2}));
		assert_eq!(dirs.create(true).get_output_pad(), 1);

		let dirs = TestDirs::new("mermaid");
		let mut manager = dirs.create(true);
		assert_eq!(manager.get_mermaid_rendering_mode(), MermaidRenderingMode::Streaming);
		manager.set_mermaid_rendering_mode(MermaidRenderingMode::Final);
		manager.flush().await;
		assert_eq!(manager.get_mermaid_rendering_mode(), MermaidRenderingMode::Final);
		assert_eq!(read_json(&dirs.global_path())["markdown"]["mermaid"], "final");
		write_json(&dirs.global_path(), &json!({"markdown": {"mermaid": "sometimes"}}));
		assert_eq!(
			dirs.create(true).get_mermaid_rendering_mode(),
			MermaidRenderingMode::Streaming
		);

		let dirs = TestDirs::new("prefix");
		write_json(
			&dirs.global_path(),
			&json!({"shellCommandPrefix": "shopt -s expand_aliases"}),
		);
		let mut manager = dirs.create(true);
		assert_eq!(
			manager.get_shell_command_prefix().as_deref(),
			Some("shopt -s expand_aliases")
		);
		manager.set_theme("light");
		manager.flush().await;
		let saved = read_json(&dirs.global_path());
		assert_eq!(saved["shellCommandPrefix"], "shopt -s expand_aliases");
		assert_eq!(saved["theme"], "light");
	}

	#[test]
	fn default_tools_and_path_accessors_match_reference() {
		let dirs = TestDirs::new("tools");
		write_json(&dirs.global_path(), &json!({"defaultTools": ["read", "bash"]}));
		assert_eq!(
			dirs.create(true).get_default_tools(),
			Some(vec!["read".into(), "bash".into()])
		);
		write_json(&dirs.project_path(), &json!({"defaultTools": ["grep"]}));
		assert_eq!(dirs.create(true).get_default_tools(), Some(vec!["grep".into()]));
		let manager = SettingsManager::in_memory(map(json!({"defaultTools": []})), true);
		assert_eq!(manager.get_default_tools(), Some(Vec::new()));
		assert_eq!(SettingsManager::in_memory(Map::new(), true).get_default_tools(), None);
		let manager = SettingsManager::in_memory(map(json!({"defaultTools": ["+grep", "-write"]})), true);
		assert_eq!(
			manager.get_default_tools(),
			Some(vec!["read".into(), "bash".into(), "edit".into(), "grep".into()])
		);
		let manager = SettingsManager::in_memory(map(json!({"defaultTools": ["read", "+grep", "+read"]})), true);
		assert_eq!(manager.get_default_tools(), Some(vec!["read".into(), "grep".into()]));

		let dirs = TestDirs::new("tools-layers");
		write_json(&dirs.global_path(), &json!({"defaultTools": ["read", "bash", "+grep"]}));
		write_json(&dirs.project_path(), &json!({"defaultTools": ["-grep", "+find"]}));
		let mut manager = dirs.create(true);
		assert_eq!(
			manager.get_default_tools(),
			Some(vec!["read".into(), "bash".into(), "find".into()])
		);
		manager.apply_overrides(map(json!({"defaultTools": ["+grep"]})));
		assert_eq!(
			manager.get_default_tools(),
			Some(vec!["read".into(), "bash".into(), "find".into(), "grep".into()])
		);
		let dirs = TestDirs::new("tools-project-default");
		write_json(&dirs.project_path(), &json!({"defaultTools": ["+grep"]}));
		assert_eq!(
			dirs.create(true).get_default_tools(),
			Some(vec![
				"read".into(),
				"bash".into(),
				"edit".into(),
				"write".into(),
				"grep".into()
			])
		);

		let dirs = TestDirs::new("session-dir");
		write_json(&dirs.global_path(), &json!({"theme": "dark"}));
		assert_eq!(dirs.create(true).get_session_dir(), None);
		write_json(&dirs.global_path(), &json!({"sessionDir": "/tmp/sessions"}));
		assert_eq!(dirs.create(true).get_session_dir().as_deref(), Some("/tmp/sessions"));
		write_json(&dirs.global_path(), &json!({"sessionDir": "/global/sessions"}));
		write_json(&dirs.project_path(), &json!({"sessionDir": "./sessions"}));
		assert_eq!(dirs.create(true).get_session_dir().as_deref(), Some("./sessions"));
		write_json(&dirs.project_path(), &json!({}));
		write_json(&dirs.global_path(), &json!({"sessionDir": "~/sessions"}));
		assert_eq!(
			dirs.create(true).get_session_dir(),
			Some(
				Path::new(&crate::utils::paths::home_dir())
					.join("sessions")
					.to_string_lossy()
					.into_owned()
			)
		);

		let dirs = TestDirs::new("shell-path");
		write_json(&dirs.global_path(), &json!({"shellPath": "/bin/zsh"}));
		assert_eq!(dirs.create(true).get_shell_path().as_deref(), Some("/bin/zsh"));
		write_json(
			&dirs.global_path(),
			&json!({"shellPath": "~/.local/bin/agent-shell-sandbox"}),
		);
		assert_eq!(
			dirs.create(true).get_shell_path(),
			Some(
				Path::new(&crate::utils::paths::home_dir())
					.join(".local/bin/agent-shell-sandbox")
					.to_string_lossy()
					.into_owned()
			)
		);
		write_json(&dirs.global_path(), &json!({"shellPath": "~"}));
		assert_eq!(
			dirs.create(true).get_shell_path(),
			Some(crate::utils::paths::home_dir())
		);
	}

	#[tokio::test]
	async fn compaction_settings_validate_and_layer_overrides() {
		let model = ("provider", "family/model");
		let model_key = "provider/family/model";
		let defaults = CompactionSettings {
			enabled: true,
			reserve_tokens: 16384,
			keep_recent_tokens: 20000,
		};
		let manager = SettingsManager::in_memory(Map::new(), true);
		assert_eq!(manager.get_compaction_settings(None).unwrap(), defaults);
		assert_eq!(manager.get_compaction_settings(Some(model)).unwrap(), defaults);

		let manager = SettingsManager::in_memory(
			map(json!({"compaction": {
				"reserveTokens": 8192,
				"keepRecentTokens": 10000,
				"modelOverrides": {"provider/family/model": {"reserveTokens": 400000}}
			}})),
			true,
		);
		assert_eq!(
			manager.get_compaction_settings(Some(model)).unwrap(),
			CompactionSettings {
				enabled: true,
				reserve_tokens: 400000,
				keep_recent_tokens: 10000
			}
		);
		assert_eq!(manager.get_compaction_reserve_tokens(Some(model)).unwrap(), 400000);
		assert_eq!(manager.get_compaction_keep_recent_tokens(Some(model)).unwrap(), 10000);
		assert_eq!(
			manager.get_compaction_settings(None).unwrap(),
			CompactionSettings {
				enabled: true,
				reserve_tokens: 8192,
				keep_recent_tokens: 10000
			}
		);
		let mut manager = manager;
		manager.apply_overrides(map(
			json!({"compaction": {"modelOverrides": {"provider/family/model": {"keepRecentTokens": 30000}}}}),
		));
		assert_eq!(manager.get_compaction_keep_recent_tokens(Some(model)).unwrap(), 30000);
		assert_eq!(manager.get_compaction_reserve_tokens(Some(model)).unwrap(), 400000);

		let manager = SettingsManager::in_memory(
			map(json!({"compaction": {"modelOverrides": {"provider/family/model": {"keepRecentTokens": 1024}}}})),
			true,
		);
		assert_eq!(
			manager.get_compaction_settings(Some(model)).unwrap(),
			CompactionSettings {
				keep_recent_tokens: 1024,
				..defaults
			}
		);

		let manager = SettingsManager::in_memory(
			map(json!({"compaction": {"modelOverrides": {
				"provider/family/model": {"reserveTokens": 400000},
				"provider/*": {"reserveTokens": 1},
				"family/model": {"reserveTokens": 2}
			}}})),
			true,
		);
		assert_eq!(manager.get_compaction_reserve_tokens(Some(model)).unwrap(), 400000);
		for other in [
			("other", "family/model"),
			("provider", "other"),
			("provider", "family/Model"),
		] {
			assert_eq!(manager.get_compaction_settings(Some(other)).unwrap(), defaults);
		}

		let dirs = TestDirs::new("compaction-layers");
		write_json(
			&dirs.global_path(),
			&json!({"compaction": {
				"reserveTokens": 8192,
				"modelOverrides": {
					"provider/family/model": {"reserveTokens": 400000, "keepRecentTokens": 30000},
					"provider/other": {"keepRecentTokens": 4096}
				}
			}}),
		);
		write_json(
			&dirs.project_path(),
			&json!({"compaction": {
				"reserveTokens": 1024,
				"modelOverrides": {"provider/family/model": {"keepRecentTokens": 2000}}
			}}),
		);
		let mut manager = dirs.create(true);
		assert_eq!(
			manager.get_compaction_settings(Some(model)).unwrap(),
			CompactionSettings {
				enabled: true,
				reserve_tokens: 400000,
				keep_recent_tokens: 2000
			}
		);
		assert_eq!(
			manager.get_compaction_settings(Some(("provider", "other"))).unwrap(),
			CompactionSettings {
				enabled: true,
				reserve_tokens: 1024,
				keep_recent_tokens: 4096
			}
		);
		manager.reload();
		assert_eq!(manager.get_compaction_keep_recent_tokens(Some(model)).unwrap(), 2000);
		manager.set_project_trusted(false);
		assert_eq!(manager.get_compaction_keep_recent_tokens(Some(model)).unwrap(), 30000);

		let dirs = TestDirs::new("compaction-enabled-toggle");
		write_json(
			&dirs.global_path(),
			&json!({"compaction": {"modelOverrides": {"provider/family/model": {"enabled": false, "reserveTokens": 400000}}}}),
		);
		let mut manager = dirs.create(true);
		assert!(manager.get_compaction_settings(Some(model)).unwrap().enabled);
		manager.set_compaction_enabled(false);
		manager.flush().await;
		manager.reload();
		assert_eq!(
			manager.get_compaction_settings(Some(model)).unwrap(),
			CompactionSettings {
				enabled: false,
				reserve_tokens: 400000,
				keep_recent_tokens: 20000
			}
		);

		let invalid_values = [
			json!(null),
			json!(-1),
			json!(1.5),
			json!("400000"),
			json!(true),
			json!({}),
			json!([]),
			json!(9_007_199_254_740_992u64),
		];
		for field in ["reserveTokens", "keepRecentTokens"] {
			for value in &invalid_values {
				let dirs = TestDirs::new("compaction-invalid-model");
				let mut override_entry = Map::new();
				override_entry.insert(field.to_string(), value.clone());
				let mut overrides = Map::new();
				overrides.insert(model_key.to_string(), Value::Object(override_entry));
				let mut compaction = Map::new();
				compaction.insert("modelOverrides".to_string(), Value::Object(overrides));
				write_json(&dirs.global_path(), &json!({"compaction": Value::Object(compaction)}));
				let manager = dirs.create(true);
				let error = manager.get_compaction_settings(Some(model)).unwrap_err();
				assert_eq!(
					error,
					format!(
						"Invalid compaction.modelOverrides[\"{model_key}\"].{field} setting: {}. Expected a non-negative safe integer.",
						js_string_value(value)
					)
				);
				assert_eq!(manager.get_compaction_settings(None).unwrap(), defaults);
				assert_eq!(
					manager
						.get_compaction_settings(Some(("other", "family/model")))
						.unwrap(),
					defaults
				);

				let dirs = TestDirs::new("compaction-invalid-ordinary");
				let mut override_entry = Map::new();
				override_entry.insert(field.to_string(), json!(4096));
				let mut overrides = Map::new();
				overrides.insert(model_key.to_string(), Value::Object(override_entry));
				let mut compaction = Map::new();
				compaction.insert(field.to_string(), value.clone());
				compaction.insert("modelOverrides".to_string(), Value::Object(overrides));
				write_json(&dirs.global_path(), &json!({"compaction": Value::Object(compaction)}));
				let manager = dirs.create(true);
				let expected = format!(
					"Invalid compaction.{field} setting: {}. Expected a non-negative safe integer.",
					js_string_value(value)
				);
				assert_eq!(manager.get_compaction_settings(None).unwrap_err(), expected);
				assert_eq!(manager.get_compaction_settings(Some(model)).unwrap_err(), expected);
			}
		}

		for entry in [json!(null), json!(false), json!(42), json!("invalid"), json!([])] {
			let dirs = TestDirs::new("compaction-malformed");
			write_json(
				&dirs.global_path(),
				&json!({"compaction": {"modelOverrides": {"provider/family/model": entry}}}),
			);
			let error = dirs.create(true).get_compaction_settings(Some(model)).unwrap_err();
			assert_eq!(
				error,
				format!(
					"Invalid compaction.modelOverrides[\"{model_key}\"] setting: {}. Expected an object.",
					js_string_value(&entry)
				)
			);
		}

		let manager = SettingsManager::in_memory(
			map(json!({"compaction": {"reserveTokens": 0, "keepRecentTokens": 0}})),
			true,
		);
		assert_eq!(
			manager.get_compaction_settings(Some(model)).unwrap(),
			CompactionSettings {
				enabled: true,
				reserve_tokens: 0,
				keep_recent_tokens: 0
			}
		);
		let mut manager = manager;
		manager.apply_overrides(map(json!({"compaction": {
			"reserveTokens": 1000,
			"keepRecentTokens": 1000,
			"modelOverrides": {"provider/family/model": {"reserveTokens": 0, "keepRecentTokens": 0}}
		}})));
		assert_eq!(
			manager.get_compaction_settings(Some(model)).unwrap(),
			CompactionSettings {
				enabled: true,
				reserve_tokens: 0,
				keep_recent_tokens: 0
			}
		);
	}

	#[tokio::test]
	async fn external_project_edits_are_preserved() {
		let dirs = TestDirs::new("project-preserve");
		write_json(
			&dirs.project_path(),
			&json!({"skills": ["/old-skill"], "prompts": ["/old-prompt.md"]}),
		);
		let mut manager = dirs.create(true);
		let mut current = read_json(&dirs.project_path());
		current["prompts"] = json!(["/new-prompt.md"]);
		write_json(&dirs.project_path(), &current);
		manager.set_project_skill_paths(vec!["/updated-skill".into()]);
		manager.flush().await;
		let saved = read_json(&dirs.project_path());
		assert_eq!(saved["prompts"], json!(["/new-prompt.md"]));
		assert_eq!(saved["skills"], json!(["/updated-skill"]));

		let dirs = TestDirs::new("project-in-memory-wins");
		write_json(&dirs.project_path(), &json!({"skills": ["/initial-skill"]}));
		let mut manager = dirs.create(true);
		let mut current = read_json(&dirs.project_path());
		current["skills"] = json!(["/external-skill"]);
		write_json(&dirs.project_path(), &current);
		manager.set_project_skill_paths(vec!["/in-memory-skill".into()]);
		manager.flush().await;
		assert_eq!(read_json(&dirs.project_path())["skills"], json!(["/in-memory-skill"]));
	}
}
