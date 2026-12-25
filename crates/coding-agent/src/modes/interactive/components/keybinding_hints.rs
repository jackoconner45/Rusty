//! Port of `packages/coding-agent/src/modes/interactive/components/keybinding-hints.ts`.

use crate::modes::interactive::theme::theme::theme;

use rusty_tui::keybindings::KeybindingDefinition;

/// Combined TUI + coding-agent keybindings (the reference uses one shared manager).
pub fn get_keybindings() -> crate::core::keybindings::KeybindingsManager {
	let definitions: Vec<(String, KeybindingDefinition)> = crate::core::keybindings::keybindings();
	crate::core::keybindings::KeybindingsManager::new(definitions, Default::default())
}

#[derive(Debug, Clone, Copy, Default)]
pub struct KeyTextFormatOptions {
	pub capitalize: bool,
}

fn format_key_part(part: &str, options: KeyTextFormatOptions) -> String {
	let display = if cfg!(target_os = "macos") && part.eq_ignore_ascii_case("alt") {
		"option".to_owned()
	} else {
		part.to_owned()
	};
	if options.capitalize {
		let mut chars = display.chars();
		match chars.next() {
			Some(first) => format!("{}{}", first.to_uppercase(), chars.as_str()),
			None => display,
		}
	} else {
		display
	}
}

pub fn format_key_text(key: &str, options: KeyTextFormatOptions) -> String {
	key.split('/')
		.map(|part| {
			part.split('+')
				.map(|piece| format_key_part(piece, options))
				.collect::<Vec<_>>()
				.join("+")
		})
		.collect::<Vec<_>>()
		.join("/")
}

fn format_keys(keys: &[String], options: KeyTextFormatOptions) -> String {
	if keys.is_empty() {
		return String::new();
	}
	format_key_text(&keys.join("/"), options)
}

pub fn key_text(keybinding: &str) -> String {
	format_keys(&get_keybindings().get_keys(keybinding), KeyTextFormatOptions::default())
}

pub fn key_display_text(keybinding: &str) -> String {
	format_keys(
		&get_keybindings().get_keys(keybinding),
		KeyTextFormatOptions { capitalize: true },
	)
}

pub fn key_hint(keybinding: &str, description: &str) -> String {
	format!(
		"{}{}",
		theme().fg("dim", &key_text(keybinding)),
		theme().fg("muted", &format!(" {description}"))
	)
}

pub fn raw_key_hint(key: &str, description: &str) -> String {
	format!(
		"{}{}",
		theme().fg("dim", &format_key_text(key, KeyTextFormatOptions::default())),
		theme().fg("muted", &format!(" {description}"))
	)
}
