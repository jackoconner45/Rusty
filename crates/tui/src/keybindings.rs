//! Port of `packages/tui/src/keybindings.ts`.

use std::collections::HashMap;
use std::sync::Mutex;

use crate::keys::matches_key;

#[derive(Debug, Clone)]
pub struct KeybindingDefinition {
	pub default_keys: Vec<String>,
	pub description: String,
}

fn def(description: &str, keys: &[&str]) -> KeybindingDefinition {
	KeybindingDefinition {
		default_keys: keys.iter().map(|k| k.to_string()).collect(),
		description: description.to_string(),
	}
}

/// Default TUI keybindings, in declaration order.
pub fn tui_keybindings() -> Vec<(&'static str, KeybindingDefinition)> {
	vec![
		("tui.editor.cursorUp", def("Move cursor up", &["up"])),
		("tui.editor.cursorDown", def("Move cursor down", &["down"])),
		(
			"tui.editor.historyPrevious",
			def("Select previous prompt history entry", &[]),
		),
		("tui.editor.historyNext", def("Select next prompt history entry", &[])),
		("tui.editor.cursorLeft", def("Move cursor left", &["left", "ctrl+b"])),
		("tui.editor.cursorRight", def("Move cursor right", &["right", "ctrl+f"])),
		(
			"tui.editor.cursorWordLeft",
			def("Move cursor word left", &["alt+left", "ctrl+left", "alt+b"]),
		),
		(
			"tui.editor.cursorWordRight",
			def("Move cursor word right", &["alt+right", "ctrl+right", "alt+f"]),
		),
		(
			"tui.editor.cursorLineStart",
			def("Move to line start", &["home", "ctrl+a"]),
		),
		("tui.editor.cursorLineEnd", def("Move to line end", &["end", "ctrl+e"])),
		("tui.editor.jumpForward", def("Jump forward to character", &["ctrl+]"])),
		(
			"tui.editor.jumpBackward",
			def("Jump backward to character", &["ctrl+alt+]"]),
		),
		("tui.editor.pageUp", def("Page up", &["pageUp", "ctrl+pageUp"])),
		("tui.editor.pageDown", def("Page down", &["pageDown", "ctrl+pageDown"])),
		(
			"tui.editor.deleteCharBackward",
			def("Delete character backward", &["backspace", "shift+backspace"]),
		),
		(
			"tui.editor.deleteCharForward",
			def("Delete character forward", &["delete", "shift+delete", "ctrl+d"]),
		),
		(
			"tui.editor.deleteWordBackward",
			def("Delete word backward", &["ctrl+w", "alt+backspace"]),
		),
		(
			"tui.editor.deleteWordForward",
			def("Delete word forward", &["alt+d", "alt+delete"]),
		),
		("tui.editor.deleteToLineStart", def("Delete to line start", &["ctrl+u"])),
		("tui.editor.deleteToLineEnd", def("Delete to line end", &["ctrl+k"])),
		("tui.editor.yank", def("Yank", &["ctrl+y"])),
		("tui.editor.yankPop", def("Yank pop", &["alt+y"])),
		("tui.editor.undo", def("Undo", &["ctrl+-"])),
		("tui.input.newLine", def("Insert newline", &["shift+enter", "ctrl+j"])),
		("tui.input.submit", def("Submit input", &["enter"])),
		("tui.input.tab", def("Tab / autocomplete", &["tab"])),
		("tui.input.copy", def("Copy selection", &["ctrl+c"])),
		("tui.select.up", def("Move selection up", &["up"])),
		("tui.select.down", def("Move selection down", &["down"])),
		("tui.select.pageUp", def("Selection page up", &["pageUp"])),
		("tui.select.pageDown", def("Selection page down", &["pageDown"])),
		("tui.select.confirm", def("Confirm selection", &["enter"])),
		("tui.select.cancel", def("Cancel selection", &["escape", "ctrl+c"])),
		("tui.altScreen.pageUp", def("Scroll viewport up one page", &["pageUp"])),
		(
			"tui.altScreen.pageDown",
			def("Scroll viewport down one page", &["pageDown"]),
		),
		("tui.altScreen.halfPageUp", def("Scroll viewport up half a page", &[])),
		(
			"tui.altScreen.halfPageDown",
			def("Scroll viewport down half a page", &[]),
		),
		("tui.altScreen.lineUp", def("Scroll viewport up one line", &[])),
		("tui.altScreen.lineDown", def("Scroll viewport down one line", &[])),
		(
			"tui.altScreen.previousPrompt",
			def("Jump to previous semantic prompt", &["ctrl+shift+up", "ctrl+up"]),
		),
		(
			"tui.altScreen.nextPrompt",
			def("Jump to next semantic prompt", &["ctrl+shift+down", "ctrl+down"]),
		),
		(
			"tui.altScreen.search",
			def("Search the primary scroll view", &["ctrl+shift+f"]),
		),
		(
			"tui.altScreen.searchNext",
			def("Select the next search match", &["enter", "ctrl+g"]),
		),
		(
			"tui.altScreen.searchPrevious",
			def("Select the previous search match", &["shift+enter", "ctrl+shift+g"]),
		),
		("tui.altScreen.searchClose", def("Close transcript search", &["escape"])),
		("tui.altScreen.top", def("Scroll viewport to top", &["ctrl+home"])),
		("tui.altScreen.bottom", def("Scroll viewport to bottom", &["ctrl+end"])),
	]
}

fn normalize_keys(keys: &[String]) -> Vec<String> {
	let mut seen: Vec<&String> = Vec::new();
	let mut result = Vec::new();
	for key in keys {
		if !seen.contains(&key) {
			seen.push(key);
			result.push(key.clone());
		}
	}
	result
}

#[derive(Debug, Clone)]
pub struct KeybindingsManager {
	definitions: Vec<(String, KeybindingDefinition)>,
	user_bindings: Vec<(String, Vec<String>)>,
	keys_by_id: HashMap<String, Vec<String>>,
	conflicts: Vec<(String, Vec<String>)>,
}

impl KeybindingsManager {
	pub fn new(definitions: Vec<(String, KeybindingDefinition)>, user_bindings: Vec<(String, Vec<String>)>) -> Self {
		let mut manager = Self {
			definitions,
			user_bindings,
			keys_by_id: HashMap::new(),
			conflicts: Vec::new(),
		};
		manager.rebuild();
		manager
	}

	pub fn from_registry() -> Self {
		Self::new(
			tui_keybindings().into_iter().map(|(k, v)| (k.to_string(), v)).collect(),
			Vec::new(),
		)
	}

	fn rebuild(&mut self) {
		self.keys_by_id.clear();
		self.conflicts.clear();

		let mut claims: Vec<(String, Vec<String>)> = Vec::new();
		for (keybinding, keys) in &self.user_bindings {
			if !self.definitions.iter().any(|(id, _)| id == keybinding) {
				continue;
			}
			for key in normalize_keys(keys) {
				match claims.iter_mut().find(|(k, _)| *k == key) {
					Some((_, owners)) => {
						if !owners.contains(keybinding) {
							owners.push(keybinding.clone());
						}
					}
					None => claims.push((key, vec![keybinding.clone()])),
				}
			}
		}
		for (key, owners) in &claims {
			if owners.len() > 1 {
				self.conflicts.push((key.clone(), owners.clone()));
			}
		}

		for (id, definition) in &self.definitions {
			let keys = match self.user_bindings.iter().find(|(bid, _)| bid == id) {
				Some((_, keys)) => normalize_keys(keys),
				None => normalize_keys(&definition.default_keys),
			};
			self.keys_by_id.insert(id.clone(), keys);
		}
	}

	pub fn matches(&self, data: &str, keybinding: &str) -> bool {
		match self.keys_by_id.get(keybinding) {
			Some(keys) => keys.iter().any(|key| matches_key(data, key)),
			None => false,
		}
	}

	pub fn get_keys(&self, keybinding: &str) -> Vec<String> {
		self.keys_by_id.get(keybinding).cloned().unwrap_or_default()
	}

	pub fn get_definition(&self, keybinding: &str) -> Option<&KeybindingDefinition> {
		self.definitions
			.iter()
			.find(|(id, _)| id == keybinding)
			.map(|(_, def)| def)
	}

	pub fn get_conflicts(&self) -> Vec<(String, Vec<String>)> {
		self.conflicts.clone()
	}

	pub fn set_user_bindings(&mut self, user_bindings: Vec<(String, Vec<String>)>) {
		self.user_bindings = user_bindings;
		self.rebuild();
	}

	pub fn get_user_bindings(&self) -> Vec<(String, Vec<String>)> {
		self.user_bindings.clone()
	}

	pub fn get_resolved_bindings(&self) -> Vec<(String, Vec<String>)> {
		self.definitions
			.iter()
			.map(|(id, _)| (id.clone(), self.keys_by_id.get(id).cloned().unwrap_or_default()))
			.collect()
	}
}

static GLOBAL: Mutex<Option<KeybindingsManager>> = Mutex::new(None);

pub fn set_keybindings(keybindings: KeybindingsManager) {
	*GLOBAL.lock().unwrap_or_else(|e| e.into_inner()) = Some(keybindings);
}

pub fn get_keybindings() -> KeybindingsManager {
	let mut guard = GLOBAL.lock().unwrap_or_else(|e| e.into_inner());
	if guard.is_none() {
		*guard = Some(KeybindingsManager::from_registry());
	}
	guard.as_ref().unwrap().clone()
}

/// Selection index after a `tui.select.pageUp`/`pageDown` key, clamped to `0..item_count - 1`.
pub fn get_select_page_index(
	keybindings: &KeybindingsManager,
	data: &str,
	selected_index: i64,
	item_count: i64,
	page_size: i64,
) -> Option<i64> {
	let direction = if keybindings.matches(data, "tui.select.pageUp") {
		-1
	} else if keybindings.matches(data, "tui.select.pageDown") {
		1
	} else {
		return None;
	};
	Some(0.max((item_count - 1).min(selected_index + direction * page_size)))
}

#[cfg(test)]
mod tests {
	use super::*;

	#[test]
	fn defaults_and_overrides() {
		let manager = KeybindingsManager::from_registry();
		assert!(manager.matches("\x1b[A", "tui.editor.cursorUp"));
		assert_eq!(manager.get_keys("tui.editor.cursorLeft"), vec!["left", "ctrl+b"]);

		let mut manager = KeybindingsManager::from_registry();
		manager.set_user_bindings(vec![("tui.editor.cursorUp".to_string(), vec!["ctrl+p".to_string()])]);
		assert!(manager.matches("\x10", "tui.editor.cursorUp"));
		assert!(!manager.matches("\x1b[A", "tui.editor.cursorUp"));
	}

	#[test]
	fn detects_conflicts() {
		let manager = KeybindingsManager::new(
			vec![("a".to_string(), def("A", &["x"])), ("b".to_string(), def("B", &["y"]))],
			vec![
				("a".to_string(), vec!["k".to_string()]),
				("b".to_string(), vec!["k".to_string()]),
			],
		);
		let conflicts = manager.get_conflicts();
		assert_eq!(conflicts.len(), 1);
		assert_eq!(conflicts[0].0, "k");
		assert_eq!(conflicts[0].1, vec!["a", "b"]);
	}

	#[test]
	fn select_page_index() {
		let manager = KeybindingsManager::from_registry();
		assert_eq!(get_select_page_index(&manager, "\x1b[5~", 5, 20, 5), Some(0));
		assert_eq!(get_select_page_index(&manager, "\x1b[6~", 5, 20, 5), Some(10));
		assert_eq!(get_select_page_index(&manager, "a", 5, 20, 5), None);
	}

	#[test]
	fn default_bindings() {
		let manager = KeybindingsManager::from_registry();
		assert_eq!(manager.get_keys("tui.input.newLine"), vec!["shift+enter", "ctrl+j"]);
		assert!(manager.matches("\n", "tui.input.newLine"));
		assert!(manager.matches("\x1b[106;5u", "tui.input.newLine"));
		assert_eq!(manager.get_keys("tui.editor.cursorLineStart"), vec!["home", "ctrl+a"]);
		assert_eq!(manager.get_keys("tui.editor.pageUp"), vec!["pageUp", "ctrl+pageUp"]);
		assert!(manager.get_keys("tui.editor.historyPrevious").is_empty());
		assert_eq!(manager.get_keys("tui.altScreen.pageUp"), vec!["pageUp"]);
		assert!(manager.get_keys("tui.altScreen.halfPageUp").is_empty());
		assert_eq!(manager.get_keys("tui.altScreen.searchClose"), vec!["escape"]);
	}

	#[test]
	fn rebinding_does_not_evict_others() {
		let manager = KeybindingsManager::new(
			tui_keybindings().into_iter().map(|(k, v)| (k.to_string(), v)).collect(),
			vec![(
				"tui.input.submit".to_string(),
				vec!["enter".to_string(), "ctrl+enter".to_string()],
			)],
		);
		assert_eq!(manager.get_keys("tui.input.submit"), vec!["enter", "ctrl+enter"]);
		assert_eq!(manager.get_keys("tui.select.confirm"), vec!["enter"]);
	}

	#[test]
	fn direct_conflict_reported() {
		let manager = KeybindingsManager::new(
			tui_keybindings().into_iter().map(|(k, v)| (k.to_string(), v)).collect(),
			vec![
				("tui.input.submit".to_string(), vec!["ctrl+x".to_string()]),
				("tui.select.confirm".to_string(), vec!["ctrl+x".to_string()]),
			],
		);
		let conflicts = manager.get_conflicts();
		assert_eq!(conflicts.len(), 1);
		assert_eq!(conflicts[0].0, "ctrl+x");
		assert_eq!(conflicts[0].1, vec!["tui.input.submit", "tui.select.confirm"]);
		assert_eq!(manager.get_keys("tui.editor.cursorLeft"), vec!["left", "ctrl+b"]);
	}
}
