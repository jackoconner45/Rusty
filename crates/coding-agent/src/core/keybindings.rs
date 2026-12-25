//! Port of `packages/coding-agent/src/core/keybindings.ts`.

use std::collections::HashMap;
use std::fs;
use std::path::Path;

use indexmap::IndexMap;
use rusty_tui::keybindings::{KeybindingDefinition, KeybindingsManager as TuiKeybindingsManager};
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::config;
use crate::core::key_id_schema::is_valid_keybinding_value;
use crate::utils::text::strip_bom;
use crate::utils::wsl::is_wsl_with_env;

/// One configured keybinding value: a single key id or a list of key ids.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum KeybindingValue {
	Single(String),
	Multiple(Vec<String>),
}

impl KeybindingValue {
	pub fn to_keys(&self) -> Vec<String> {
		match self {
			KeybindingValue::Single(key) => vec![key.clone()],
			KeybindingValue::Multiple(keys) => keys.clone(),
		}
	}
}

pub type KeybindingsConfig = IndexMap<String, KeybindingValue>;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct KeybindingConflict {
	pub key: String,
	pub keybindings: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct KeybindingsMigration {
	pub config: IndexMap<String, Value>,
	pub migrated: bool,
}

/// Platform name matching Node's `process.platform` strings used by the reference.
pub fn current_platform() -> &'static str {
	if cfg!(windows) {
		"win32"
	} else if cfg!(target_os = "macos") {
		"darwin"
	} else if cfg!(target_os = "linux") {
		"linux"
	} else {
		std::env::consts::OS
	}
}

pub fn use_windows_keybindings_for(platform: &str, env: &HashMap<String, String>) -> bool {
	if platform == "win32" {
		return true;
	}
	if platform != "linux" {
		return false;
	}
	is_wsl_with_env("linux", |name| env.get(name).cloned())
}

pub fn use_windows_keybindings() -> bool {
	let env: HashMap<String, String> = std::env::vars().collect();
	use_windows_keybindings_for(current_platform(), &env)
}

fn def(description: &str, keys: &[&str]) -> KeybindingDefinition {
	KeybindingDefinition {
		default_keys: keys.iter().map(|key| key.to_string()).collect(),
		description: description.to_string(),
	}
}

fn app_keybindings(platform: &str, windows: bool) -> Vec<(&'static str, KeybindingDefinition)> {
	vec![
		("app.interrupt", def("Cancel or abort", &["escape"])),
		("app.clear", def("Clear editor", &["ctrl+c"])),
		("app.exit", def("Exit when editor is empty", &["ctrl+d"])),
		(
			"app.suspend",
			if platform == "win32" {
				def("Suspend to background", &[])
			} else {
				def("Suspend to background", &["ctrl+z"])
			},
		),
		("app.thinking.cycle", def("Cycle thinking level", &["shift+tab"])),
		("app.thinking.save", def("Save thinking level", &["ctrl+s"])),
		("app.model.cycleForward", def("Cycle to next model", &["ctrl+p"])),
		(
			"app.model.cycleBackward",
			if windows {
				def("Cycle to previous model", &["alt+p"])
			} else {
				def("Cycle to previous model", &["shift+ctrl+p"])
			},
		),
		("app.model.select", def("Open model selector", &["ctrl+l"])),
		("app.tools.expand", def("Toggle tool output", &["ctrl+o"])),
		("app.thinking.toggle", def("Toggle thinking blocks", &["ctrl+t"])),
		(
			"app.session.toggleNamedFilter",
			def("Toggle named session filter", &["ctrl+n"]),
		),
		("app.editor.external", def("Open external editor", &["ctrl+g"])),
		(
			"app.message.copy",
			def("Copy selection or last assistant message", &["ctrl+x"]),
		),
		(
			"app.message.followUp",
			if windows {
				def("Queue follow-up message", &["ctrl+q"])
			} else {
				def("Queue follow-up message", &["alt+enter"])
			},
		),
		(
			"app.message.dequeue",
			if windows {
				def("Restore queued messages", &["alt+q"])
			} else {
				def("Restore queued messages", &["alt+up"])
			},
		),
		(
			"app.clipboard.pasteImage",
			if windows {
				def(
					"Paste files on macOS, images, or text from clipboard",
					&["alt+v", "ctrl+v"],
				)
			} else {
				def("Paste files on macOS, images, or text from clipboard", &["ctrl+v"])
			},
		),
		("app.session.new", def("Start a new session", &[])),
		("app.session.tree", def("Open session tree", &[])),
		("app.session.fork", def("Fork current session", &[])),
		("app.session.resume", def("Resume a session", &[])),
		(
			"app.tree.foldOrUp",
			if platform == "darwin" {
				def("Fold tree branch or move up", &["alt+left", "ctrl+left"])
			} else {
				def("Fold tree branch or move up", &["ctrl+left", "alt+left"])
			},
		),
		(
			"app.tree.unfoldOrDown",
			if platform == "darwin" {
				def("Unfold tree branch or move down", &["alt+right", "ctrl+right"])
			} else {
				def("Unfold tree branch or move down", &["ctrl+right", "alt+right"])
			},
		),
		("app.tree.editLabel", def("Edit tree label", &["shift+l"])),
		(
			"app.tree.toggleLabelTimestamp",
			def("Toggle tree label timestamps", &["shift+t"]),
		),
		(
			"app.session.togglePath",
			def("Toggle session path display", &["ctrl+p"]),
		),
		("app.session.toggleSort", def("Toggle session sort mode", &["ctrl+s"])),
		("app.session.rename", def("Rename session", &["ctrl+r"])),
		("app.session.delete", def("Delete session", &["ctrl+d"])),
		(
			"app.session.deleteNoninvasive",
			def("Delete session when query is empty", &["ctrl+backspace"]),
		),
		("app.models.save", def("Save model selection", &["ctrl+s"])),
		("app.models.enableAll", def("Enable all models", &["ctrl+a"])),
		("app.models.clearAll", def("Clear all models", &["ctrl+x"])),
		(
			"app.models.toggleProvider",
			def("Toggle all models for provider", &["ctrl+p"]),
		),
		("app.models.reorderUp", def("Move model up in order", &["alt+up"])),
		("app.models.reorderDown", def("Move model down in order", &["alt+down"])),
		("app.tree.filter.default", def("Tree filter: default view", &["ctrl+d"])),
		(
			"app.tree.filter.noTools",
			def("Tree filter: hide tool results", &["ctrl+t"]),
		),
		(
			"app.tree.filter.userOnly",
			def("Tree filter: user messages only", &["ctrl+u"]),
		),
		(
			"app.tree.filter.labeledOnly",
			def("Tree filter: labeled entries only", &["ctrl+l"]),
		),
		("app.tree.filter.all", def("Tree filter: show all entries", &["ctrl+a"])),
		(
			"app.tree.filter.cycleForward",
			def("Tree filter: cycle forward", &["ctrl+o"]),
		),
		(
			"app.tree.filter.cycleBackward",
			def("Tree filter: cycle backward", &["shift+ctrl+o"]),
		),
	]
}

/// All keybindings (TUI registry plus coding-agent app bindings) for a platform/env, in reference order.
pub fn keybindings_for_platform(platform: &str, env: &HashMap<String, String>) -> Vec<(String, KeybindingDefinition)> {
	let windows = use_windows_keybindings_for(platform, env);
	let mut result: Vec<(String, KeybindingDefinition)> = Vec::new();
	for (id, mut definition) in rusty_tui::keybindings::tui_keybindings() {
		match id {
			"tui.editor.undo" => {
				definition = if platform == "win32" {
					def("Undo", &["ctrl+z"])
				} else if windows {
					def("Undo", &["alt+z"])
				} else {
					def("Undo", &["ctrl+-"])
				};
			}
			"tui.altScreen.previousPrompt" => {
				definition = if windows {
					def("Jump to previous semantic prompt", &["ctrl+up"])
				} else {
					def("Jump to previous semantic prompt", &["ctrl+shift+up", "ctrl+up"])
				};
			}
			"tui.altScreen.nextPrompt" => {
				definition = if windows {
					def("Jump to next semantic prompt", &["ctrl+down"])
				} else {
					def("Jump to next semantic prompt", &["ctrl+shift+down", "ctrl+down"])
				};
			}
			"tui.altScreen.search" => {
				definition = if windows {
					def("Search the primary scroll view", &["ctrl+f"])
				} else {
					def("Search the primary scroll view", &["ctrl+shift+f"])
				};
			}
			_ => {}
		}
		result.push((id.to_string(), definition));
	}
	for (id, definition) in app_keybindings(platform, windows) {
		result.push((id.to_string(), definition));
	}
	result
}

pub fn keybindings() -> Vec<(String, KeybindingDefinition)> {
	let env: HashMap<String, String> = std::env::vars().collect();
	keybindings_for_platform(current_platform(), &env)
}

fn migration_target(name: &str) -> Option<&'static str> {
	match name {
		"cursorUp" => Some("tui.editor.cursorUp"),
		"cursorDown" => Some("tui.editor.cursorDown"),
		"cursorLeft" => Some("tui.editor.cursorLeft"),
		"cursorRight" => Some("tui.editor.cursorRight"),
		"cursorWordLeft" => Some("tui.editor.cursorWordLeft"),
		"cursorWordRight" => Some("tui.editor.cursorWordRight"),
		"cursorLineStart" => Some("tui.editor.cursorLineStart"),
		"cursorLineEnd" => Some("tui.editor.cursorLineEnd"),
		"jumpForward" => Some("tui.editor.jumpForward"),
		"jumpBackward" => Some("tui.editor.jumpBackward"),
		"pageUp" => Some("tui.editor.pageUp"),
		"pageDown" => Some("tui.editor.pageDown"),
		"deleteCharBackward" => Some("tui.editor.deleteCharBackward"),
		"deleteCharForward" => Some("tui.editor.deleteCharForward"),
		"deleteWordBackward" => Some("tui.editor.deleteWordBackward"),
		"deleteWordForward" => Some("tui.editor.deleteWordForward"),
		"deleteToLineStart" => Some("tui.editor.deleteToLineStart"),
		"deleteToLineEnd" => Some("tui.editor.deleteToLineEnd"),
		"yank" => Some("tui.editor.yank"),
		"yankPop" => Some("tui.editor.yankPop"),
		"undo" => Some("tui.editor.undo"),
		"newLine" => Some("tui.input.newLine"),
		"submit" => Some("tui.input.submit"),
		"tab" => Some("tui.input.tab"),
		"copy" => Some("tui.input.copy"),
		"selectUp" => Some("tui.select.up"),
		"selectDown" => Some("tui.select.down"),
		"selectPageUp" => Some("tui.select.pageUp"),
		"selectPageDown" => Some("tui.select.pageDown"),
		"selectConfirm" => Some("tui.select.confirm"),
		"selectCancel" => Some("tui.select.cancel"),
		"interrupt" => Some("app.interrupt"),
		"clear" => Some("app.clear"),
		"exit" => Some("app.exit"),
		"suspend" => Some("app.suspend"),
		"cycleThinkingLevel" => Some("app.thinking.cycle"),
		"cycleModelForward" => Some("app.model.cycleForward"),
		"cycleModelBackward" => Some("app.model.cycleBackward"),
		"selectModel" => Some("app.model.select"),
		"expandTools" => Some("app.tools.expand"),
		"toggleThinking" => Some("app.thinking.toggle"),
		"toggleSessionNamedFilter" => Some("app.session.toggleNamedFilter"),
		"externalEditor" => Some("app.editor.external"),
		"followUp" => Some("app.message.followUp"),
		"dequeue" => Some("app.message.dequeue"),
		"pasteImage" => Some("app.clipboard.pasteImage"),
		"newSession" => Some("app.session.new"),
		"tree" => Some("app.session.tree"),
		"fork" => Some("app.session.fork"),
		"resume" => Some("app.session.resume"),
		"treeFoldOrUp" => Some("app.tree.foldOrUp"),
		"treeUnfoldOrDown" => Some("app.tree.unfoldOrDown"),
		"treeEditLabel" => Some("app.tree.editLabel"),
		"treeToggleLabelTimestamp" => Some("app.tree.toggleLabelTimestamp"),
		"toggleSessionPath" => Some("app.session.togglePath"),
		"toggleSessionSort" => Some("app.session.toggleSort"),
		"renameSession" => Some("app.session.rename"),
		"deleteSession" => Some("app.session.delete"),
		"deleteSessionNoninvasive" => Some("app.session.deleteNoninvasive"),
		_ => None,
	}
}

fn order_keybindings_config(config: &IndexMap<String, Value>) -> IndexMap<String, Value> {
	let mut ordered = IndexMap::new();
	let ids: Vec<String> = keybindings().into_iter().map(|(id, _)| id).collect();
	for id in &ids {
		if let Some(value) = config.get(id) {
			ordered.insert(id.clone(), value.clone());
		}
	}
	let mut extras: Vec<&String> = config
		.keys()
		.filter(|key| !ordered.keys().any(|existing| existing == *key))
		.collect();
	extras.sort();
	for key in extras {
		if let Some(value) = config.get(key) {
			ordered.insert(key.clone(), value.clone());
		}
	}
	ordered
}

/// Rewrite legacy keybinding names and order the resulting config like the reference.
pub fn migrate_keybindings_config(raw_config: &IndexMap<String, Value>) -> KeybindingsMigration {
	let mut config: IndexMap<String, Value> = IndexMap::new();
	let mut migrated = false;
	for (key, value) in raw_config {
		let next_key = migration_target(key).unwrap_or(key.as_str());
		if next_key != key {
			migrated = true;
		}
		if key != next_key && raw_config.keys().any(|existing| existing == next_key) {
			migrated = true;
			continue;
		}
		config.insert(next_key.to_string(), value.clone());
	}
	KeybindingsMigration {
		config: order_keybindings_config(&config),
		migrated,
	}
}

fn to_keybindings_config(value: &IndexMap<String, Value>) -> KeybindingsConfig {
	let mut config = KeybindingsConfig::new();
	for (key, binding) in value {
		if key == "$schema" || !is_valid_keybinding_value(binding) {
			continue;
		}
		match binding {
			Value::String(single) => {
				config.insert(key.clone(), KeybindingValue::Single(single.clone()));
			}
			Value::Array(values) => {
				config.insert(
					key.clone(),
					KeybindingValue::Multiple(values.iter().filter_map(Value::as_str).map(str::to_string).collect()),
				);
			}
			_ => {}
		}
	}
	config
}

struct RawConfigLoadResult {
	config: Option<IndexMap<String, Value>>,
	error: Option<String>,
}

fn load_raw_config(path: &str) -> RawConfigLoadResult {
	if !Path::new(path).exists() {
		return RawConfigLoadResult {
			config: None,
			error: None,
		};
	}
	let content = match fs::read_to_string(path) {
		Ok(content) => content,
		Err(error) => {
			return RawConfigLoadResult {
				config: None,
				error: Some(error.to_string()),
			};
		}
	};
	let parsed: Value = match serde_json::from_str(strip_bom(&content)) {
		Ok(parsed) => parsed,
		Err(error) => {
			return RawConfigLoadResult {
				config: None,
				error: Some(error.to_string()),
			};
		}
	};
	let Value::Object(entries) = parsed else {
		return RawConfigLoadResult {
			config: None,
			error: Some("expected a JSON object".to_string()),
		};
	};
	let config: IndexMap<String, Value> = entries.into_iter().collect();
	RawConfigLoadResult {
		config: Some(config),
		error: None,
	}
}

fn config_to_inner(config: &KeybindingsConfig) -> Vec<(String, Vec<String>)> {
	config.iter().map(|(id, value)| (id.clone(), value.to_keys())).collect()
}

#[derive(Debug, Clone)]
pub struct KeybindingsManager {
	inner: TuiKeybindingsManager,
	config_path: Option<String>,
	load_error: Option<String>,
	user_bindings: KeybindingsConfig,
}

impl KeybindingsManager {
	pub fn new(definitions: Vec<(String, KeybindingDefinition)>, user_bindings: KeybindingsConfig) -> Self {
		let inner = TuiKeybindingsManager::new(definitions, config_to_inner(&user_bindings));
		Self {
			inner,
			config_path: None,
			load_error: None,
			user_bindings,
		}
	}

	pub fn with_load_error(
		definitions: Vec<(String, KeybindingDefinition)>,
		user_bindings: KeybindingsConfig,
		config_path: Option<String>,
		load_error: Option<String>,
	) -> Self {
		let mut manager = Self::new(definitions, user_bindings);
		manager.config_path = config_path;
		manager.load_error = load_error;
		manager
	}

	pub fn create(agent_dir: Option<&str>) -> Self {
		let agent_dir = agent_dir.map(str::to_string).unwrap_or_else(config::get_agent_dir);
		let config_path = Path::new(&agent_dir)
			.join("keybindings.json")
			.to_string_lossy()
			.into_owned();
		let (bindings, error) = Self::load_from_file(&config_path);
		Self::with_load_error(keybindings(), bindings, Some(config_path), error)
	}

	pub fn reload(&mut self) {
		let Some(config_path) = self.config_path.clone() else {
			return;
		};
		let (bindings, error) = Self::load_from_file(&config_path);
		self.load_error = error;
		self.set_user_bindings(bindings);
	}

	pub fn get_load_error(&self) -> Option<&str> {
		self.load_error.as_deref()
	}

	pub fn get_effective_config(&self) -> KeybindingsConfig {
		let mut resolved = KeybindingsConfig::new();
		for (id, keys) in self.inner.get_resolved_bindings() {
			let value = if keys.len() == 1 {
				KeybindingValue::Single(keys[0].clone())
			} else {
				KeybindingValue::Multiple(keys)
			};
			resolved.insert(id, value);
		}
		resolved
	}

	/// Alias of [`Self::get_effective_config`] matching the inherited TUI method name.
	pub fn get_resolved_bindings(&self) -> KeybindingsConfig {
		self.get_effective_config()
	}

	pub fn matches(&self, data: &str, keybinding: &str) -> bool {
		self.inner.matches(data, keybinding)
	}

	pub fn get_keys(&self, keybinding: &str) -> Vec<String> {
		self.inner.get_keys(keybinding)
	}

	pub fn tui_manager(&self) -> TuiKeybindingsManager {
		self.inner.clone()
	}

	pub fn get_definition(&self, keybinding: &str) -> Option<&KeybindingDefinition> {
		self.inner.get_definition(keybinding)
	}

	pub fn get_conflicts(&self) -> Vec<KeybindingConflict> {
		self.inner
			.get_conflicts()
			.into_iter()
			.map(|(key, keybindings)| KeybindingConflict { key, keybindings })
			.collect()
	}

	pub fn set_user_bindings(&mut self, user_bindings: KeybindingsConfig) {
		self.inner.set_user_bindings(config_to_inner(&user_bindings));
		self.user_bindings = user_bindings;
	}

	pub fn get_user_bindings(&self) -> KeybindingsConfig {
		self.user_bindings.clone()
	}

	fn load_from_file(path: &str) -> (KeybindingsConfig, Option<String>) {
		let raw = load_raw_config(path);
		if let Some(error) = raw.error {
			return (
				KeybindingsConfig::new(),
				Some(format!("Invalid keybindings file {path}: {error}")),
			);
		}
		let Some(config) = raw.config else {
			return (KeybindingsConfig::new(), None);
		};
		let migrated = migrate_keybindings_config(&config).config;
		(to_keybindings_config(&migrated), None)
	}
}

#[cfg(test)]
mod tests {
	use super::*;
	use crate::core::key_id_schema::is_valid_keybinding_value;
	use serde_json::json;
	use std::time::{SystemTime, UNIX_EPOCH};

	fn temp_dir(name: &str) -> std::path::PathBuf {
		let nanos = SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_nanos();
		let dir = std::env::temp_dir().join(format!("rusty-keybindings-{name}-{}-{nanos}", std::process::id()));
		let _ = fs::remove_dir_all(&dir);
		fs::create_dir_all(&dir).unwrap();
		dir
	}

	fn raw_map(value: Value) -> IndexMap<String, Value> {
		value.as_object().unwrap().clone().into_iter().collect()
	}

	fn manager_for(platform: &str, env: &HashMap<String, String>, user: KeybindingsConfig) -> KeybindingsManager {
		KeybindingsManager::new(keybindings_for_platform(platform, env), user)
	}

	#[test]
	fn windows_keybindings_detection_and_defaults() {
		let empty = HashMap::new();
		assert!(use_windows_keybindings_for("win32", &empty));
		assert!(!use_windows_keybindings_for("darwin", &empty));
		let wsl: HashMap<String, String> = [("WSL_DISTRO_NAME".to_string(), "Ubuntu".to_string())]
			.into_iter()
			.collect();
		let linux = manager_for("linux", &empty, KeybindingsConfig::new());
		assert_eq!(linux.get_keys("tui.editor.undo"), vec!["ctrl+-"]);
		assert_eq!(linux.get_keys("tui.altScreen.search"), vec!["ctrl+shift+f"]);
		assert_eq!(linux.get_keys("app.clipboard.pasteImage"), vec!["ctrl+v"]);
		assert_eq!(linux.get_keys("app.message.followUp"), vec!["alt+enter"]);
		let wsl_manager = manager_for("linux", &wsl, KeybindingsConfig::new());
		assert_eq!(
			wsl_manager.get_keys("app.clipboard.pasteImage"),
			vec!["alt+v", "ctrl+v"]
		);
		assert_eq!(wsl_manager.get_keys("tui.editor.undo"), vec!["alt+z"]);
		let windows = manager_for("win32", &empty, KeybindingsConfig::new());
		assert_eq!(windows.get_keys("tui.editor.undo"), vec!["ctrl+z"]);
		assert_eq!(windows.get_keys("app.model.cycleBackward"), vec!["alt+p"]);
		assert_eq!(windows.get_keys("tui.altScreen.previousPrompt"), vec!["ctrl+up"]);
		let darwin = manager_for("darwin", &empty, KeybindingsConfig::new());
		assert_eq!(darwin.get_keys("app.tree.foldOrUp"), vec!["alt+left", "ctrl+left"]);
	}

	#[test]
	fn migration_rewrites_old_names_and_keeps_namespaced_values() {
		let input = raw_map(json!({
			"cursorUp": ["up", "ctrl+p"],
			"expandTools": "ctrl+x"
		}));
		let migrated = migrate_keybindings_config(&input);
		assert!(migrated.migrated);
		assert_eq!(
			migrated.config,
			raw_map(json!({
				"tui.editor.cursorUp": ["up", "ctrl+p"],
				"app.tools.expand": "ctrl+x"
			}))
		);

		let input = raw_map(json!({
			"expandTools": "ctrl+x",
			"app.tools.expand": "ctrl+y"
		}));
		let migrated = migrate_keybindings_config(&input);
		assert!(migrated.migrated);
		assert_eq!(migrated.config, raw_map(json!({"app.tools.expand": "ctrl+y"})));
	}

	#[test]
	fn loads_old_names_in_memory_before_rewrite() {
		let dir = temp_dir("legacy");
		let path = dir.join("keybindings.json");
		fs::write(
			&path,
			json!({"selectConfirm": "enter", "interrupt": "ctrl+x"}).to_string(),
		)
		.unwrap();
		let manager = KeybindingsManager::create(Some(dir.to_str().unwrap()));
		let bindings = manager.get_user_bindings();
		assert_eq!(
			bindings.get("tui.select.confirm"),
			Some(&KeybindingValue::Single("enter".to_string()))
		);
		assert_eq!(
			bindings.get("app.interrupt"),
			Some(&KeybindingValue::Single("ctrl+x".to_string()))
		);
		let effective = manager.get_effective_config();
		assert_eq!(
			effective.get("tui.select.confirm"),
			Some(&KeybindingValue::Single("enter".to_string()))
		);
		assert_eq!(
			effective.get("app.interrupt"),
			Some(&KeybindingValue::Single("ctrl+x".to_string()))
		);
		let _ = fs::remove_dir_all(&dir);
	}

	#[test]
	fn reports_parse_errors_and_reloads() {
		let dir = temp_dir("reload");
		let path = dir.join("keybindings.json");
		fs::write(&path, "{\"app.exit\": [\"ctrl+q\"],}\n").unwrap();
		let mut manager = KeybindingsManager::create(Some(dir.to_str().unwrap()));
		let error = manager.get_load_error().unwrap().to_string();
		assert!(error.starts_with(&format!("Invalid keybindings file {}", path.display())));
		assert_eq!(manager.get_keys("app.exit"), vec!["ctrl+d"]);

		fs::write(&path, json!({"app.exit": ["ctrl+q"]}).to_string()).unwrap();
		manager.reload();
		assert!(manager.get_load_error().is_none());
		assert_eq!(manager.get_keys("app.exit"), vec!["ctrl+q"]);

		fs::write(&path, "[]\n").unwrap();
		manager.reload();
		assert_eq!(
			manager.get_load_error().unwrap(),
			format!("Invalid keybindings file {}: expected a JSON object", path.display())
		);
		let _ = fs::remove_dir_all(&dir);
	}

	#[test]
	fn effective_config_uses_single_key_for_one_binding() {
		let manager = manager_for("linux", &HashMap::new(), KeybindingsConfig::new());
		let effective = manager.get_effective_config();
		assert_eq!(
			effective.get("tui.select.confirm"),
			Some(&KeybindingValue::Single("enter".to_string()))
		);
		assert_eq!(
			effective.get("tui.input.newLine"),
			Some(&KeybindingValue::Multiple(vec![
				"shift+enter".to_string(),
				"ctrl+j".to_string()
			]))
		);
	}

	#[test]
	fn user_bindings_and_validation_skip_invalid_values() {
		let dir = temp_dir("validation");
		let path = dir.join("keybindings.json");
		fs::write(
			&path,
			json!({
				"$schema": "https://example.test/schema.json",
				"app.exit": ["ctrl+q"],
				"app.clear": "not-a-key",
				"tui.select.confirm": "enter"
			})
			.to_string(),
		)
		.unwrap();
		let manager = KeybindingsManager::create(Some(dir.to_str().unwrap()));
		let bindings = manager.get_user_bindings();
		assert!(!bindings.contains_key("$schema"));
		assert!(!bindings.contains_key("app.clear"));
		assert_eq!(
			bindings.get("app.exit"),
			Some(&KeybindingValue::Multiple(vec!["ctrl+q".to_string()]))
		);
		assert_eq!(manager.get_keys("app.clear"), vec!["ctrl+c"]);
		assert!(is_valid_keybinding_value(&json!("ctrl+c")));
		let _ = fs::remove_dir_all(&dir);
	}
}
