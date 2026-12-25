//! Port of `packages/coding-agent/src/modes/interactive/components/scoped-models-selector.ts`.

use std::collections::{HashMap, HashSet};

use rusty_ai::types::Model;
use rusty_tui::components::input::Input;
use rusty_tui::components::text::Text;
use rusty_tui::fuzzy::fuzzy_filter;
use rusty_tui::tui::Component;

use super::dynamic_border::DynamicBorder;
use super::keybinding_hints::{get_keybindings, key_display_text};
use crate::modes::interactive::model_search::{
	ModelSearchItem, get_distinct_model_name, get_model_search_penalty, get_model_search_text,
};
use crate::modes::interactive::theme::theme::theme;

type EnabledIds = Option<Vec<String>>;

fn is_enabled(enabled: &EnabledIds, id: &str) -> bool {
	enabled
		.as_ref()
		.is_none_or(|ids| ids.iter().any(|candidate| candidate == id))
}

fn normalize_enabled(result: Vec<String>, all_ids: &[String]) -> EnabledIds {
	if result.len() == all_ids.len() && result.iter().all(|id| all_ids.contains(id)) {
		None
	} else {
		Some(result)
	}
}

fn toggle(enabled: &EnabledIds, all_ids: &[String], id: &str) -> EnabledIds {
	match enabled {
		None => Some(all_ids.iter().filter(|candidate| *candidate != id).cloned().collect()),
		Some(ids) => {
			if let Some(index) = ids.iter().position(|candidate| candidate == id) {
				let mut result = ids.clone();
				result.remove(index);
				Some(result)
			} else {
				let mut result = ids.clone();
				result.push(id.to_string());
				normalize_enabled(result, all_ids)
			}
		}
	}
}

fn enable_all(enabled: &EnabledIds, all_ids: &[String], target_ids: Option<&[String]>) -> EnabledIds {
	let Some(ids) = enabled else { return None };
	let targets: Vec<&String> = target_ids
		.map(|targets| targets.iter().collect())
		.unwrap_or_else(|| all_ids.iter().collect());
	let mut result = ids.clone();
	for id in targets {
		if !result.contains(id) {
			result.push(id.clone());
		}
	}
	normalize_enabled(result, all_ids)
}

fn clear_all(enabled: &EnabledIds, all_ids: &[String], target_ids: Option<&[String]>) -> EnabledIds {
	match enabled {
		None => match target_ids {
			Some(targets) => Some(all_ids.iter().filter(|id| !targets.contains(id)).cloned().collect()),
			None => Some(Vec::new()),
		},
		Some(ids) => {
			let targets: HashSet<String> = target_ids
				.map(|targets| targets.iter().cloned().collect())
				.unwrap_or_else(|| ids.iter().cloned().collect());
			Some(ids.iter().filter(|id| !targets.contains(*id)).cloned().collect())
		}
	}
}

fn move_id(enabled: &EnabledIds, id: &str, delta: isize) -> EnabledIds {
	let Some(ids) = enabled else { return None };
	let mut list = ids.clone();
	let Some(index) = list.iter().position(|candidate| candidate == id) else {
		return Some(list);
	};
	let new_index = index as isize + delta;
	if new_index < 0 || new_index >= list.len() as isize {
		return Some(list);
	}
	let new_index = new_index as usize;
	list.swap(index, new_index);
	Some(list)
}

fn get_sorted_ids(enabled: &EnabledIds, all_ids: &[String]) -> Vec<String> {
	match enabled {
		None => all_ids.to_vec(),
		Some(ids) => {
			let enabled_set: HashSet<&String> = ids.iter().collect();
			let mut result = ids.clone();
			result.extend(all_ids.iter().filter(|id| !enabled_set.contains(id)).cloned());
			result
		}
	}
}

#[derive(Clone, Debug)]
struct ModelItem {
	full_id: String,
	model: Option<Model>,
	enabled: bool,
}

pub struct ModelsConfig {
	pub all_models: Vec<Model>,
	pub enabled_model_ids: EnabledIds,
	pub refresh_status: Option<String>,
}

pub struct ModelsCallbacks {
	pub on_change: Box<dyn FnMut(EnabledIds)>,
	pub on_persist: Box<dyn FnMut(EnabledIds)>,
	pub on_cancel: Box<dyn FnMut()>,
}

pub struct ScopedModelsSelectorComponent {
	models_by_id: HashMap<String, Model>,
	all_ids: Vec<String>,
	enabled_ids: EnabledIds,
	filtered_items: Vec<ModelItem>,
	selected_index: usize,
	search_input: Input,
	callbacks: ModelsCallbacks,
	max_visible: usize,
	dirty: bool,
	refresh_status: Option<(String, String)>,
	focused: bool,
}

impl ScopedModelsSelectorComponent {
	pub fn new(config: ModelsConfig, callbacks: ModelsCallbacks) -> Self {
		let mut models_by_id = HashMap::new();
		let mut all_ids = Vec::new();
		for model in config.all_models {
			let full_id = format!("{}/{}", model.provider, model.id);
			models_by_id.insert(full_id.clone(), model);
			all_ids.push(full_id);
		}
		let enabled = config.enabled_model_ids.clone();
		let mut component = Self {
			models_by_id,
			all_ids,
			enabled_ids: enabled,
			filtered_items: Vec::new(),
			selected_index: 0,
			search_input: Input::default(),
			callbacks,
			max_visible: 8,
			dirty: false,
			refresh_status: config.refresh_status.map(|text| (text, "muted".to_string())),
			focused: false,
		};
		component.filtered_items = component.build_items();
		component
	}

	pub fn update_models(&mut self, models: Vec<Model>, enabled_model_ids: Option<Option<Vec<String>>>) {
		let selected_id = self
			.filtered_items
			.get(self.selected_index)
			.map(|item| item.full_id.clone());
		if let Some(enabled) = enabled_model_ids {
			self.enabled_ids = enabled;
		}
		self.models_by_id.clear();
		self.all_ids.clear();
		for model in models {
			let full_id = format!("{}/{}", model.provider, model.id);
			self.models_by_id.insert(full_id.clone(), model);
			self.all_ids.push(full_id);
		}
		self.refresh();
		if let Some(selected_id) = selected_id
			&& let Some(index) = self.filtered_items.iter().position(|item| item.full_id == selected_id)
		{
			self.selected_index = index;
		}
	}

	pub fn set_refresh_status(&mut self, message: impl Into<String>, kind: &str) {
		self.refresh_status = Some((message.into(), kind.to_string()));
	}

	fn build_items(&self) -> Vec<ModelItem> {
		get_sorted_ids(&self.enabled_ids, &self.all_ids)
			.into_iter()
			.map(|id| {
				let model = self.models_by_id.get(&id).cloned();
				let enabled = is_enabled(&self.enabled_ids, &id);
				ModelItem {
					full_id: id,
					model,
					enabled,
				}
			})
			.collect()
	}

	fn get_footer_text(&self) -> String {
		let enabled_count = match &self.enabled_ids {
			None => self.all_ids.len(),
			Some(ids) => ids.iter().filter(|id| self.models_by_id.contains_key(*id)).count(),
		};
		let unavailable_count = match &self.enabled_ids {
			None => 0,
			Some(ids) => ids.iter().filter(|id| !self.models_by_id.contains_key(*id)).count(),
		};
		let count_text = match self.enabled_ids {
			None => "all enabled".to_string(),
			Some(_) => {
				let suffix = if unavailable_count > 0 {
					format!(" · {unavailable_count} unavailable")
				} else {
					String::new()
				};
				format!("{enabled_count}/{}{suffix} enabled", self.all_ids.len())
			}
		};
		let parts = [
			format!("{} toggle", key_display_text("tui.select.confirm")),
			format!("{} all", key_display_text("app.models.enableAll")),
			format!("{} clear", key_display_text("app.models.clearAll")),
			format!("{} provider", key_display_text("app.models.toggleProvider")),
			format!(
				"{}/{} reorder",
				key_display_text("app.models.reorderUp"),
				key_display_text("app.models.reorderDown")
			),
			format!("{} save", key_display_text("app.models.save")),
			count_text,
		]
		.join(" · ");
		if self.dirty {
			format!(
				"{}{}",
				theme().fg("dim", &format!("  {parts} ")),
				theme().fg("warning", "(unsaved)")
			)
		} else {
			theme().fg("dim", &format!("  {parts}"))
		}
	}

	fn search_item(model: &Model) -> ModelSearchItem {
		ModelSearchItem {
			id: model.id.clone(),
			provider: model.provider.clone(),
			name: Some(model.name.clone()),
			label: model.label.clone(),
		}
	}

	fn refresh(&mut self) {
		let query = self.search_input.get_value().to_string();
		let items = self.build_items();
		self.filtered_items = if query.is_empty() {
			items
		} else {
			let query = query.clone();
			fuzzy_filter(
				&items,
				&query,
				|item| {
					item.model
						.as_ref()
						.map(|model| get_model_search_text(&Self::search_item(model)))
						.unwrap_or_else(|| item.full_id.clone())
				},
				Some(|item: &ModelItem| {
					item.model
						.as_ref()
						.map(|model| get_model_search_penalty(model.rank.map(|rank| rank as i64)))
						.unwrap_or(0.0)
				}),
			)
		};
		if self.filtered_items.is_empty() {
			self.selected_index = 0;
		} else {
			self.selected_index = self.selected_index.min(self.filtered_items.len() - 1);
		}
	}

	fn notify_change(&mut self) {
		(self.callbacks.on_change)(self.enabled_ids.clone());
	}

	pub fn get_search_input(&self) -> &Input {
		&self.search_input
	}

	pub fn focused(&self) -> bool {
		self.focused
	}
	pub fn set_focused(&mut self, focused: bool) {
		self.focused = focused;
		self.search_input.focused = focused;
	}
}

impl Component for ScopedModelsSelectorComponent {
	fn render(&mut self, width: usize) -> Vec<String> {
		self.refresh();
		let th = theme();
		let mut border = DynamicBorder::default();
		let mut bottom = DynamicBorder::default();
		let mut lines = border.render(width);
		lines.push(String::new());
		lines.extend(Text::with_padding(th.fg("accent", &th.bold("Model Configuration")), 0, 0).render(width));
		lines.extend(
			Text::with_padding(
				th.fg(
					"muted",
					&format!(
						"Session-only. {} to save to settings.",
						key_display_text("app.models.save")
					),
				),
				0,
				0,
			)
			.render(width),
		);
		lines.push(String::new());
		lines.extend(self.search_input.render(width));
		lines.push(String::new());
		if self.filtered_items.is_empty() {
			lines.extend(Text::with_padding(th.fg("muted", "  No matching models"), 0, 0).render(width));
		} else {
			let start_index = self
				.selected_index
				.saturating_sub(self.max_visible / 2)
				.min(self.filtered_items.len().saturating_sub(self.max_visible));
			let end_index = (start_index + self.max_visible).min(self.filtered_items.len());
			for index in start_index..end_index {
				let item = &self.filtered_items[index];
				let is_selected = index == self.selected_index;
				let prefix = if is_selected {
					th.fg("accent", "→ ")
				} else {
					"  ".to_string()
				};
				let id = item
					.model
					.as_ref()
					.map(|model| model.id.clone())
					.unwrap_or_else(|| item.full_id.clone());
				let styled_id = if item.model.is_some() {
					id
				} else {
					th.strikethrough(&id)
				};
				let model_text = if is_selected {
					th.fg("accent", &styled_id)
				} else {
					styled_id
				};
				let name_text = item
					.model
					.as_ref()
					.and_then(|model| get_distinct_model_name(&model.id, Some(&model.name)))
					.map(|name| th.fg("muted", &format!(" ({name})")))
					.unwrap_or_default();
				let label_text = item
					.model
					.as_ref()
					.and_then(|model| model.label.as_ref())
					.map(|label| th.fg("muted", &format!(" · {label}")))
					.unwrap_or_default();
				let provider_badge = th.fg(
					"muted",
					&item
						.model
						.as_ref()
						.map(|model| format!(" [{}]", model.provider))
						.unwrap_or_else(|| " [unavailable]".to_string()),
				);
				let status = if item.model.is_some() && item.enabled {
					th.fg("accent", "✓ ")
				} else {
					"  ".to_string()
				};
				lines.extend(
					Text::with_padding(
						format!("{prefix}{status}{model_text}{name_text}{label_text}{provider_badge}"),
						0,
						0,
					)
					.render(width),
				);
			}
			if start_index > 0 || end_index < self.filtered_items.len() {
				lines.extend(
					Text::with_padding(
						th.fg(
							"muted",
							&format!("  ({}/{})", self.selected_index + 1, self.filtered_items.len()),
						),
						0,
						0,
					)
					.render(width),
				);
			}
			if let Some(selected) = self.filtered_items.get(self.selected_index) {
				lines.push(String::new());
				let text = selected
					.model
					.as_ref()
					.map(|model| format!("  Model Name: {}", model.name))
					.unwrap_or_else(|| "  Model unavailable".to_string());
				lines.extend(Text::with_padding(th.fg("muted", &text), 0, 0).render(width));
			}
		}
		lines.push(String::new());
		if let Some((message, kind)) = &self.refresh_status {
			let color = match kind.as_str() {
				"success" => "success",
				"warning" => "warning",
				_ => "muted",
			};
			lines.extend(Text::with_padding(theme().fg(color, &format!("  {message}")), 0, 0).render(width));
		}
		lines.extend(Text::with_padding(self.get_footer_text(), 0, 0).render(width));
		lines.extend(bottom.render(width));
		lines
	}

	fn invalidate(&mut self) {
		self.search_input.invalidate();
	}

	fn handle_input(&mut self, data: &str) {
		let kb = get_keybindings();
		if kb.matches(data, "tui.select.up") {
			if !self.filtered_items.is_empty() {
				self.selected_index = if self.selected_index == 0 {
					self.filtered_items.len() - 1
				} else {
					self.selected_index - 1
				};
			}
			return;
		}
		if kb.matches(data, "tui.select.down") {
			if !self.filtered_items.is_empty() {
				self.selected_index = if self.selected_index == self.filtered_items.len() - 1 {
					0
				} else {
					self.selected_index + 1
				};
			}
			return;
		}
		if kb.matches(data, "tui.select.pageUp") || kb.matches(data, "tui.select.pageDown") {
			if !self.filtered_items.is_empty() {
				if kb.matches(data, "tui.select.pageUp") {
					self.selected_index = self.selected_index.saturating_sub(self.max_visible);
				} else {
					self.selected_index = (self.selected_index + self.max_visible).min(self.filtered_items.len() - 1);
				}
			}
			return;
		}
		let reorder_up = kb.matches(data, "app.models.reorderUp");
		let reorder_down = kb.matches(data, "app.models.reorderDown");
		if (reorder_up || reorder_down)
			&& let Some(enabled) = self.enabled_ids.clone()
			&& let Some(item) = self.filtered_items.get(self.selected_index)
		{
			if is_enabled(&Some(enabled.clone()), &item.full_id) {
				let delta = if reorder_up { -1 } else { 1 };
				if let Some(current_index) = enabled.iter().position(|id| *id == item.full_id) {
					let new_index = current_index as isize + delta;
					if new_index >= 0 && new_index < enabled.len() as isize {
						self.enabled_ids = move_id(&Some(enabled), &item.full_id, delta);
						self.dirty = true;
						self.selected_index = (self.selected_index as isize + delta).max(0) as usize;
						self.refresh();
						self.notify_change();
					}
				}
			}
			return;
		}
		if kb.matches(data, "tui.select.confirm") {
			if let Some(item) = self.filtered_items.get(self.selected_index) {
				self.enabled_ids = toggle(&self.enabled_ids, &self.all_ids, &item.full_id);
				self.dirty = true;
				self.refresh();
				self.notify_change();
			}
			return;
		}
		if kb.matches(data, "app.models.enableAll") {
			let target_ids: Option<Vec<String>> = if !self.search_input.get_value().is_empty() {
				Some(self.filtered_items.iter().map(|item| item.full_id.clone()).collect())
			} else {
				None
			};
			self.enabled_ids = enable_all(&self.enabled_ids, &self.all_ids, target_ids.as_deref());
			self.dirty = true;
			self.refresh();
			self.notify_change();
			return;
		}
		if kb.matches(data, "app.models.clearAll") {
			let target_ids: Option<Vec<String>> = if !self.search_input.get_value().is_empty() {
				Some(self.filtered_items.iter().map(|item| item.full_id.clone()).collect())
			} else {
				None
			};
			self.enabled_ids = clear_all(&self.enabled_ids, &self.all_ids, target_ids.as_deref());
			self.dirty = true;
			self.refresh();
			self.notify_change();
			return;
		}
		if kb.matches(data, "app.models.toggleProvider") {
			if let Some(item) = self.filtered_items.get(self.selected_index).cloned()
				&& let Some(model) = &item.model
			{
				let provider = model.provider.clone();
				let provider_ids: Vec<String> = self
					.all_ids
					.iter()
					.filter(|id| self.models_by_id.get(*id).is_some_and(|m| m.provider == provider))
					.cloned()
					.collect();
				let all_enabled = provider_ids.iter().all(|id| is_enabled(&self.enabled_ids, id));
				self.enabled_ids = if all_enabled {
					clear_all(&self.enabled_ids, &self.all_ids, Some(&provider_ids))
				} else {
					enable_all(&self.enabled_ids, &self.all_ids, Some(&provider_ids))
				};
				self.dirty = true;
				self.refresh();
				self.notify_change();
			}
			return;
		}
		if kb.matches(data, "app.models.save") {
			(self.callbacks.on_persist)(self.enabled_ids.clone());
			self.dirty = false;
			return;
		}
		if data == "\x03" || kb.matches(data, "tui.input.copy") {
			if !self.search_input.get_value().is_empty() {
				self.search_input.set_value("");
				self.refresh();
			} else {
				(self.callbacks.on_cancel)();
			}
			return;
		}
		if data == "\x1b" {
			(self.callbacks.on_cancel)();
			return;
		}
		let previous_query = self.search_input.get_value().to_string();
		self.search_input.handle_input(data);
		let query = self.search_input.get_value().to_string();
		if query == previous_query {
			return;
		}
		if !query.is_empty() {
			self.selected_index = 0;
		}
		self.refresh();
	}

	fn is_focusable(&self) -> bool {
		true
	}
	fn set_focused(&mut self, focused: bool) {
		self.focused = focused;
		self.search_input.focused = focused;
	}
	fn focused(&self) -> bool {
		self.focused
	}
	fn captures_viewport_input(&self) -> bool {
		true
	}
}
