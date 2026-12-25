//! Port of `packages/coding-agent/src/modes/interactive/components/model-selector.ts`.

use std::sync::mpsc;
use std::time::Duration;

use rusty_ai::models::{ModelsRefreshResult, models_are_equal};
use rusty_ai::types::Model;
use rusty_tui::components::input::Input;
use rusty_tui::components::text::Text;
use rusty_tui::fuzzy::fuzzy_filter;
use rusty_tui::tui::Component;
use tokio_util::sync::CancellationToken;

use super::dynamic_border::DynamicBorder;
use super::keybinding_hints::{get_keybindings, key_display_text, key_hint};
use crate::core::agent_session::ScopedModel;
use crate::core::model_runtime::ModelRuntime;
use crate::modes::interactive::model_catalog_refresh::refresh_model_catalogs;
use crate::modes::interactive::model_search::{
	ModelSearchItem, get_distinct_model_name, get_model_search_penalty, get_model_selector_search_text,
};
use crate::modes::interactive::theme::theme::theme;
use crate::modes::interactive::tui_host::TuiHost;
use std::rc::Rc;
use std::sync::Arc;

const MAX_VISIBLE: usize = 10;

#[derive(Clone, Debug)]
struct ModelItem {
	provider: String,
	id: String,
	model: Model,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DefaultModelReference {
	pub provider: String,
	pub id: String,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ModelScope {
	All,
	Scoped,
}

enum RefreshOutcome {
	Completed(ModelsRefreshResult),
	Failed(String),
	Timeout,
}

pub struct ModelSelectorComponent {
	ui: Rc<dyn TuiHost>,
	search_input: Input,
	all_models: Vec<ModelItem>,
	scoped_models: Vec<ScopedModel>,
	scoped_model_items: Vec<ModelItem>,
	active_models: Vec<ModelItem>,
	filtered_models: Vec<ModelItem>,
	selected_index: usize,
	current_model: Option<Model>,
	model_runtime: Arc<ModelRuntime>,
	on_select: Box<dyn FnMut(Model)>,
	on_select_as_default: Option<Box<dyn FnMut(Model)>>,
	on_cancel: Box<dyn FnMut()>,
	error_message: Option<String>,
	refresh_status_message: String,
	refresh_status_success: bool,
	default_model: Option<DefaultModelReference>,
	scope: ModelScope,
	refresh_cancel: CancellationToken,
	refresh_receiver: Option<mpsc::Receiver<RefreshOutcome>>,
	refresh_timer: Option<u64>,
	closed: bool,
	focused: bool,
}

fn search_item(model: &Model) -> ModelSearchItem {
	ModelSearchItem {
		id: model.id.clone(),
		provider: model.provider.clone(),
		name: Some(model.name.clone()),
		label: model.label.clone(),
	}
}

impl ModelSelectorComponent {
	#[allow(clippy::too_many_arguments)]
	pub fn new(
		ui: Rc<dyn TuiHost>,
		current_model: Option<Model>,
		model_runtime: Arc<ModelRuntime>,
		scoped_models: Vec<ScopedModel>,
		on_select: Box<dyn FnMut(Model)>,
		on_cancel: Box<dyn FnMut()>,
		initial_search_input: Option<&str>,
		on_select_as_default: Option<Box<dyn FnMut(Model)>>,
		default_model: Option<DefaultModelReference>,
	) -> Self {
		let scope = if scoped_models.is_empty() {
			ModelScope::All
		} else {
			ModelScope::Scoped
		};
		let mut search_input = Input::default();
		if let Some(initial) = initial_search_input {
			search_input.set_value(initial);
		}
		let refresh_cancel = CancellationToken::new();
		let (sender, receiver) = mpsc::channel();
		if let Ok(handle) = tokio::runtime::Handle::try_current() {
			let runtime = Arc::clone(&model_runtime);
			let token = refresh_cancel.clone();
			handle.spawn(async move {
				let outcome = tokio::select! {
					_ = tokio::time::sleep(Duration::from_secs(15)) => {
						token.cancel();
						RefreshOutcome::Timeout
					}
					result = refresh_model_catalogs(Arc::clone(&runtime), Some(token.clone())) => {
						match result {
							Ok(result) if result.aborted && token.is_cancelled() => RefreshOutcome::Timeout,
							Ok(result) => RefreshOutcome::Completed(result),
							Err(error) => RefreshOutcome::Failed(error.to_string()),
						}
					}
				};
				let _ = sender.send(outcome);
			});
		}
		let refresh_timer = {
			let refresh_ui = Rc::clone(&ui);
			ui.set_interval(50, Box::new(move || refresh_ui.request_render()))
		};
		let mut component = Self {
			ui,
			search_input,
			all_models: Vec::new(),
			scoped_models,
			scoped_model_items: Vec::new(),
			active_models: Vec::new(),
			filtered_models: Vec::new(),
			selected_index: 0,
			current_model,
			model_runtime,
			on_select,
			on_select_as_default,
			on_cancel,
			error_message: None,
			refresh_status_message: "Refreshing model catalogs…".to_string(),
			refresh_status_success: false,
			default_model,
			scope,
			refresh_cancel,
			refresh_receiver: Some(receiver),
			refresh_timer,
			closed: false,
			focused: false,
		};
		component.load_models_from_snapshot();
		let query = component.search_input.get_value().to_string();
		if !query.is_empty() {
			component.filter_models(&query, None);
		}
		(component.ui).request_render();
		component
	}

	fn load_models_from_snapshot(&mut self) {
		let models: Vec<ModelItem> = self
			.model_runtime
			.get_available_snapshot()
			.into_iter()
			.map(|model| ModelItem {
				provider: model.provider.clone(),
				id: model.id.clone(),
				model,
			})
			.collect();
		self.all_models = self.sort_models(models);
		for scoped in &mut self.scoped_models {
			if let Some(refreshed) = self.model_runtime.get_model(&scoped.model.provider, &scoped.model.id) {
				scoped.model = refreshed;
			}
		}
		self.scoped_model_items = self
			.scoped_models
			.iter()
			.map(|scoped| ModelItem {
				provider: scoped.model.provider.clone(),
				id: scoped.model.id.clone(),
				model: scoped.model.clone(),
			})
			.collect();
		self.active_models = match self.scope {
			ModelScope::Scoped => self.scoped_model_items.clone(),
			ModelScope::All => self.all_models.clone(),
		};
		self.filtered_models = self.active_models.clone();
		if let Some(index) = self
			.filtered_models
			.iter()
			.position(|item| models_are_equal(self.current_model.as_ref(), Some(&item.model)))
		{
			self.selected_index = index;
		} else if !self.filtered_models.is_empty() {
			self.selected_index = self.selected_index.min(self.filtered_models.len() - 1);
		} else {
			self.selected_index = 0;
		}
	}

	pub fn sync_refresh(&mut self) {
		let outcome = self
			.refresh_receiver
			.as_ref()
			.and_then(|receiver| receiver.try_recv().ok());
		let Some(outcome) = outcome else { return };
		if self.closed {
			return;
		}
		self.refresh_receiver = None;
		if let Some(id) = self.refresh_timer.take() {
			self.ui.clear_interval(id);
		}
		self.refresh_status_message.clear();
		match outcome {
			RefreshOutcome::Timeout => {
				self.error_message = Some("Model refresh timed out; showing cached models.".to_string());
			}
			RefreshOutcome::Failed(error) => {
				self.error_message = Some(format!("Could not refresh model catalogs: {error}"));
			}
			RefreshOutcome::Completed(result) => {
				if result.aborted {
					self.error_message = Some("Model refresh timed out; showing cached models.".to_string());
				} else if result.errors.len() == 1 {
					let provider = result.errors.keys().next().cloned().unwrap_or_default();
					self.error_message = Some(format!("Could not refresh {provider}; showing cached models."));
				} else if result.errors.len() > 1 {
					let providers = result.errors.keys().cloned().collect::<Vec<_>>().join(", ");
					self.error_message = Some(format!(
						"Could not refresh {} model catalogs ({providers}); showing cached models.",
						result.errors.len()
					));
				} else {
					self.error_message = self.model_runtime.get_error();
					if self.error_message.is_none() {
						self.refresh_status_message = "Model catalogs refreshed.".to_string();
						self.refresh_status_success = true;
					}
				}
			}
		}
		let selected_model = self
			.filtered_models
			.get(self.selected_index)
			.map(|item| item.model.clone());
		self.load_models_from_snapshot();
		let query = self.search_input.get_value().to_string();
		self.filter_models(&query, selected_model.as_ref());
		self.ui.request_render();
	}

	pub fn dispose(&mut self) {
		if self.closed {
			return;
		}
		self.closed = true;
		self.refresh_cancel.cancel();
		if let Some(id) = self.refresh_timer.take() {
			self.ui.clear_interval(id);
		}
	}

	fn sort_models(&self, models: Vec<ModelItem>) -> Vec<ModelItem> {
		let mut sorted = models;
		sorted.sort_by(|a, b| {
			let a_current = models_are_equal(self.current_model.as_ref(), Some(&a.model));
			let b_current = models_are_equal(self.current_model.as_ref(), Some(&b.model));
			if a_current != b_current {
				return if a_current {
					std::cmp::Ordering::Less
				} else {
					std::cmp::Ordering::Greater
				};
			}
			let a_default = self.is_default_model(&a.model);
			let b_default = self.is_default_model(&b.model);
			if a_default != b_default {
				return if a_default {
					std::cmp::Ordering::Less
				} else {
					std::cmp::Ordering::Greater
				};
			}
			a.provider.cmp(&b.provider)
		});
		sorted
	}

	fn get_scope_text(&self) -> String {
		let th = theme();
		let all_text = if self.scope == ModelScope::All {
			th.fg("accent", "all")
		} else {
			th.fg("muted", "all")
		};
		let scoped_text = if self.scope == ModelScope::Scoped {
			th.fg("accent", "scoped")
		} else {
			th.fg("muted", "scoped")
		};
		format!(
			"{}{}{}{}",
			th.fg("muted", "Scope: "),
			all_text,
			th.fg("muted", " | "),
			scoped_text
		)
	}

	fn get_scope_hint_text(&self) -> String {
		format!(
			"{}{}",
			key_hint("tui.input.tab", "scope"),
			theme().fg("muted", " (all/scoped)")
		)
	}

	fn is_default_model(&self, model: &Model) -> bool {
		self.default_model
			.as_ref()
			.is_some_and(|default| default.provider == model.provider && default.id == model.id)
	}

	fn is_default_search(&self, query: &str) -> bool {
		let normalized = query.trim().to_lowercase();
		!normalized.is_empty() && "default".starts_with(&normalized)
	}

	fn set_scope(&mut self, scope: ModelScope) {
		if self.scope == scope {
			return;
		}
		self.scope = scope;
		self.active_models = match scope {
			ModelScope::Scoped => self.scoped_model_items.clone(),
			ModelScope::All => self.all_models.clone(),
		};
		self.selected_index = self
			.active_models
			.iter()
			.position(|item| models_are_equal(self.current_model.as_ref(), Some(&item.model)))
			.unwrap_or(0);
		let query = self.search_input.get_value().to_string();
		self.filter_models(&query, None);
	}

	fn filter_models(&mut self, query: &str, preferred_model: Option<&Model>) {
		if !query.is_empty() {
			let default_model = self.default_model.clone();
			let get_text = move |item: &ModelItem| {
				let default_text = default_model
					.as_ref()
					.is_some_and(|default| default.provider == item.provider && default.id == item.id);
				let mut text = get_model_selector_search_text(&search_item(&item.model));
				if default_text {
					text.push_str(" default");
				}
				text
			};
			let filtered = fuzzy_filter(
				&self.active_models,
				query,
				get_text,
				Some(|item: &ModelItem| get_model_search_penalty(item.model.rank.map(|rank| rank as i64))),
			);
			if self.is_default_search(query) {
				let default_items: Vec<ModelItem> = self
					.active_models
					.iter()
					.filter(|item| self.is_default_model(&item.model))
					.cloned()
					.collect();
				let default_keys: std::collections::HashSet<(String, String)> = default_items
					.iter()
					.map(|item| (item.provider.clone(), item.id.clone()))
					.collect();
				let mut combined = default_items;
				combined.extend(
					filtered
						.into_iter()
						.filter(|item| !default_keys.contains(&(item.provider.clone(), item.id.clone()))),
				);
				self.filtered_models = combined;
			} else {
				self.filtered_models = filtered;
			}
		} else {
			self.filtered_models = self.active_models.clone();
		}
		let preferred_index = preferred_model.and_then(|model| {
			self.filtered_models
				.iter()
				.position(|item| models_are_equal(Some(model), Some(&item.model)))
		});
		if let Some(index) = preferred_index {
			self.selected_index = index;
		} else if !query.is_empty() {
			self.selected_index = 0;
		} else if !self.filtered_models.is_empty() {
			self.selected_index = self.selected_index.min(self.filtered_models.len() - 1);
		} else {
			self.selected_index = 0;
		}
	}

	fn handle_select(&mut self, model: Model) {
		self.dispose();
		(self.on_select)(model);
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

impl Component for ModelSelectorComponent {
	fn render(&mut self, width: usize) -> Vec<String> {
		self.sync_refresh();
		let th = theme();
		let mut border = DynamicBorder::default();
		let mut bottom = DynamicBorder::default();
		let mut lines = border.render(width);
		lines.push(String::new());
		if !self.scoped_models.is_empty() {
			lines.extend(Text::with_padding(self.get_scope_text(), 0, 0).render(width));
			lines.extend(Text::with_padding(self.get_scope_hint_text(), 0, 0).render(width));
		} else {
			lines.extend(
				Text::with_padding(
					th.fg(
						"warning",
						"Only showing models from configured providers. Use /login to add providers.",
					),
					0,
					0,
				)
				.render(width),
			);
		}
		lines.push(String::new());
		lines.extend(self.search_input.render(width));
		lines.push(String::new());
		let start_index = self
			.selected_index
			.saturating_sub(MAX_VISIBLE / 2)
			.min(self.filtered_models.len().saturating_sub(MAX_VISIBLE));
		let end_index = (start_index + MAX_VISIBLE).min(self.filtered_models.len());
		for index in start_index..end_index {
			let item = &self.filtered_models[index];
			let is_selected = index == self.selected_index;
			let is_current = models_are_equal(self.current_model.as_ref(), Some(&item.model));
			let default_badge = if self.is_default_model(&item.model) {
				th.fg("muted", " · default")
			} else {
				String::new()
			};
			let cursor = if is_selected {
				th.fg("accent", "→ ")
			} else {
				"  ".into()
			};
			let current_marker = if is_current {
				th.fg("accent", "✓ ")
			} else {
				"  ".into()
			};
			let model_text = if is_selected {
				th.fg("accent", &item.id)
			} else {
				item.id.clone()
			};
			let name = get_distinct_model_name(&item.id, Some(&item.model.name));
			let name_text = name
				.map(|name| th.fg("muted", &format!(" ({name})")))
				.unwrap_or_default();
			let label_text = item
				.model
				.label
				.as_ref()
				.map(|label| th.fg("muted", &format!(" · {label}")))
				.unwrap_or_default();
			let provider_badge = th.fg("muted", &format!("[{}]", item.provider));
			let line =
				format!("{cursor}{current_marker}{model_text}{name_text}{label_text} {provider_badge}{default_badge}");
			lines.extend(Text::with_padding(line, 0, 0).render(width));
		}
		if start_index > 0 || end_index < self.filtered_models.len() {
			lines.extend(
				Text::with_padding(
					th.fg(
						"muted",
						&format!("  ({}/{})", self.selected_index + 1, self.filtered_models.len()),
					),
					0,
					0,
				)
				.render(width),
			);
		}
		if let Some(error) = &self.error_message {
			for line in error.split('\n') {
				lines.extend(Text::with_padding(th.fg("error", line), 0, 0).render(width));
			}
		} else if self.filtered_models.is_empty() {
			lines.extend(Text::with_padding(th.fg("muted", "  No matching models"), 0, 0).render(width));
		} else if let Some(selected) = self.filtered_models.get(self.selected_index) {
			lines.push(String::new());
			lines.extend(
				Text::with_padding(th.fg("muted", &format!("  Model Name: {}", selected.model.name)), 0, 0)
					.render(width),
			);
		}
		if !self.refresh_status_message.is_empty() {
			lines.push(String::new());
			lines.extend(
				Text::with_padding(
					th.fg(
						if self.refresh_status_success {
							"success"
						} else {
							"muted"
						},
						&format!("  {}", self.refresh_status_message),
					),
					0,
					0,
				)
				.render(width),
			);
		}
		lines.push(String::new());
		if self.on_select_as_default.is_some() {
			lines.extend(
				Text::with_padding(
					th.fg(
						"dim",
						&format!(
							"  {} to select · {} to set as default · {} to cancel",
							key_display_text("tui.select.confirm"),
							key_display_text("app.models.save"),
							key_display_text("tui.select.cancel")
						),
					),
					0,
					0,
				)
				.render(width),
			);
		}
		lines.extend(bottom.render(width));
		lines
	}

	fn invalidate(&mut self) {
		self.search_input.invalidate();
	}

	fn handle_input(&mut self, key_data: &str) {
		self.sync_refresh();
		let kb = get_keybindings();
		if kb.matches(key_data, "tui.input.tab") {
			if !self.scoped_model_items.is_empty() {
				let next = if self.scope == ModelScope::All {
					ModelScope::Scoped
				} else {
					ModelScope::All
				};
				self.set_scope(next);
			}
			return;
		}
		if kb.matches(key_data, "tui.select.up") {
			if !self.filtered_models.is_empty() {
				self.selected_index = if self.selected_index == 0 {
					self.filtered_models.len() - 1
				} else {
					self.selected_index - 1
				};
			}
			return;
		}
		if kb.matches(key_data, "tui.select.down") {
			if !self.filtered_models.is_empty() {
				self.selected_index = if self.selected_index == self.filtered_models.len() - 1 {
					0
				} else {
					self.selected_index + 1
				};
			}
			return;
		}
		if kb.matches(key_data, "tui.select.pageUp") || kb.matches(key_data, "tui.select.pageDown") {
			if !self.filtered_models.is_empty() {
				if kb.matches(key_data, "tui.select.pageUp") {
					self.selected_index = self.selected_index.saturating_sub(MAX_VISIBLE);
				} else {
					self.selected_index = (self.selected_index + MAX_VISIBLE).min(self.filtered_models.len() - 1);
				}
			}
			return;
		}
		if kb.matches(key_data, "tui.select.confirm")
			&& let Some(selected) = self.filtered_models.get(self.selected_index)
		{
			let model = selected.model.clone();
			self.handle_select(model);
			return;
		}
		if kb.matches(key_data, "tui.select.cancel") {
			self.dispose();
			(self.on_cancel)();
			return;
		}
		if kb.matches(key_data, "app.models.save")
			&& self.on_select_as_default.is_some()
			&& let Some(selected) = self.filtered_models.get(self.selected_index)
		{
			let model = selected.model.clone();
			self.dispose();
			if let Some(callback) = &mut self.on_select_as_default {
				callback(model);
			}
			return;
		}
		let previous_query = self.search_input.get_value().to_string();
		self.search_input.handle_input(key_data);
		let query = self.search_input.get_value().to_string();
		if query != previous_query {
			self.filter_models(&query, None);
			self.ui.request_render();
		}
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
