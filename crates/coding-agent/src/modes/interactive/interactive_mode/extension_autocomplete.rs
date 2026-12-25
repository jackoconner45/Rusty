//! Rust wrapper around JS extension autocomplete provider factories.

use std::sync::Arc;

use rusty_tui::autocomplete::{AppliedCompletion, AutocompleteItem, AutocompleteProvider, AutocompleteSuggestions};
use serde_json::{Value, json};

use crate::core::extensions::ExtensionRunner;

pub(super) struct ExtensionAutocompleteProvider {
	runner: Arc<ExtensionRunner>,
	provider_id: String,
	trigger_characters: Vec<String>,
	fallback: Box<dyn AutocompleteProvider>,
}

impl ExtensionAutocompleteProvider {
	pub(super) fn new(
		runner: Arc<ExtensionRunner>,
		provider_id: String,
		trigger_characters: Vec<String>,
		fallback: Box<dyn AutocompleteProvider>,
	) -> Self {
		Self {
			runner,
			provider_id,
			trigger_characters,
			fallback,
		}
	}

	fn call(&self, payload: Value) -> Option<Value> {
		self.runner
			.invoke_autocomplete_provider(&self.provider_id, payload)
			.ok()
	}
}

impl AutocompleteProvider for ExtensionAutocompleteProvider {
	fn trigger_characters(&self) -> Vec<String> {
		let mut characters = self.fallback.trigger_characters();
		for character in &self.trigger_characters {
			if !characters.iter().any(|existing| existing == character) {
				characters.push(character.clone());
			}
		}
		characters
	}

	fn get_suggestions(
		&self,
		lines: &[String],
		cursor_line: usize,
		cursor_col: usize,
		force: bool,
	) -> Option<AutocompleteSuggestions> {
		let value = self.call(json!({
			"method": "getSuggestions",
			"lines": lines,
			"cursorLine": cursor_line,
			"cursorCol": cursor_col,
			"force": force,
		}))?;
		if value.is_null() {
			return self.fallback.get_suggestions(lines, cursor_line, cursor_col, force);
		}
		let items = value
			.get("items")
			.and_then(Value::as_array)?
			.iter()
			.filter_map(|item| {
				let value = item.get("value").and_then(Value::as_str)?;
				let label = item.get("label").and_then(Value::as_str).unwrap_or(value);
				let mut suggestion = AutocompleteItem::new(value, label);
				suggestion.description = item.get("description").and_then(Value::as_str).map(str::to_string);
				suggestion.trigger = item.get("trigger").and_then(Value::as_str).map(str::to_string);
				Some(suggestion)
			})
			.collect::<Vec<_>>();
		Some(AutocompleteSuggestions {
			items,
			prefix: value.get("prefix").and_then(Value::as_str).unwrap_or("").to_string(),
		})
	}

	fn apply_completion(
		&self,
		lines: &[String],
		cursor_line: usize,
		cursor_col: usize,
		item: &AutocompleteItem,
		prefix: &str,
	) -> AppliedCompletion {
		let result = self.call(json!({
			"method": "applyCompletion",
			"lines": lines,
			"cursorLine": cursor_line,
			"cursorCol": cursor_col,
			"item": {
				"value": item.value,
				"label": item.label,
				"description": item.description,
				"trigger": item.trigger,
			},
			"prefix": prefix,
		}));
		if let Some(Value::Object(result)) = result
			&& let Some(lines) = result.get("lines").and_then(Value::as_array)
		{
			return AppliedCompletion {
				lines: lines.iter().filter_map(Value::as_str).map(str::to_string).collect(),
				cursor_line: result
					.get("cursorLine")
					.and_then(Value::as_u64)
					.unwrap_or(cursor_line as u64) as usize,
				cursor_col: result
					.get("cursorCol")
					.and_then(Value::as_u64)
					.unwrap_or(cursor_col as u64) as usize,
			};
		}
		self.fallback
			.apply_completion(lines, cursor_line, cursor_col, item, prefix)
	}

	fn should_trigger_file_completion(&self, lines: &[String], cursor_line: usize, cursor_col: usize) -> bool {
		self.call(json!({
			"method": "shouldTriggerFileCompletion",
			"lines": lines,
			"cursorLine": cursor_line,
			"cursorCol": cursor_col,
		}))
		.and_then(|value| value.as_bool())
		.unwrap_or_else(|| {
			self.fallback
				.should_trigger_file_completion(lines, cursor_line, cursor_col)
		})
	}
}
