//! Port of `packages/coding-agent/src/modes/interactive/components/oauth-selector.ts`.
//!
//! The selected partner row animates through the host timer seam.

use std::cell::Cell;
use std::rc::Rc;
use std::time::Instant;

use rusty_ai::providers::preferred::is_preferred_provider;
use rusty_tui::components::input::Input;
use rusty_tui::components::truncated_text::TruncatedText;
use rusty_tui::fuzzy::fuzzy_filter;
use rusty_tui::tui::{Component, TuiMouseEvent, TuiMouseEventResult};

use super::dynamic_border::DynamicBorder;
use super::keybinding_hints::get_keybindings;
use super::provider_brand::{get_provider_brand_style, start_brand_animation};
use crate::modes::interactive::theme::theme::theme;
use crate::modes::interactive::tui_host::TuiHost;

const MAX_VISIBLE: usize = 8;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum AuthType {
	OAuth,
	ApiKey,
}

impl AuthType {
	pub fn as_str(self) -> &'static str {
		match self {
			Self::OAuth => "oauth",
			Self::ApiKey => "api_key",
		}
	}
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum AuthSelectorStatus {
	Configured {
		auth_type: AuthType,
		source: Option<String>,
	},
	Unresolved,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AuthMethod {
	pub name: String,
	pub can_login: bool,
	pub login_label: Option<String>,
	pub signed_in_label: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AuthSelectorProvider {
	pub id: String,
	pub name: String,
	pub auth_type: AuthType,
	pub method: Option<AuthMethod>,
	pub status: Option<AuthSelectorStatus>,
	pub subscription: Option<bool>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AuthSelectorMode {
	Login,
	Logout,
}

pub fn format_auth_selector_provider_type(auth_type: AuthType, subscription: Option<bool>) -> &'static str {
	match auth_type {
		AuthType::ApiKey => "API key",
		AuthType::OAuth => {
			if subscription == Some(false) {
				"account"
			} else {
				"subscription"
			}
		}
	}
}

fn is_env_source(source: &str) -> bool {
	source.split(", ").all(|part| {
		let mut chars = part.chars();
		chars.next().is_some_and(|first| first.is_ascii_uppercase())
			&& chars.all(|ch| ch.is_ascii_uppercase() || ch.is_ascii_digit() || ch == '_')
	})
}

pub fn format_auth_selector_provider_status(provider: &AuthSelectorProvider) -> String {
	let theme = theme();
	let Some(status) = &provider.status else {
		return theme.fg("muted", " • not configured");
	};
	match status {
		AuthSelectorStatus::Unresolved => format!(
			"{}{}",
			theme.fg("muted", " • "),
			theme.fg("error", "stored key did not resolve")
		),
		AuthSelectorStatus::Configured { auth_type, source } => {
			if *auth_type != provider.auth_type {
				let label = format!(
					"{} configured",
					format_auth_selector_provider_type(*auth_type, provider.subscription)
				);
				return format!("{}{}", theme.fg("muted", " • "), theme.fg("warning", &label));
			}
			match source.as_deref() {
				None | Some("OAuth") | Some("stored credential") => theme.fg("success", " ✓ configured"),
				Some(source) => {
					let label = if is_env_source(source) {
						format!("env: {source}")
					} else {
						source.to_string()
					};
					theme.fg("success", &format!(" ✓ {label}"))
				}
			}
		}
	}
}

/// Component that renders an auth provider selector.
pub struct OAuthSelectorComponent {
	top_border: DynamicBorder,
	title: TruncatedText,
	search_input: Input,
	list_children: Vec<TruncatedText>,
	bottom_border: DynamicBorder,
	all_providers: Vec<AuthSelectorProvider>,
	filtered_providers: Vec<AuthSelectorProvider>,
	selected_index: usize,
	mode: AuthSelectorMode,
	on_select: Box<dyn FnMut(String, AuthType)>,
	on_cancel: Box<dyn FnMut()>,
	show_auth_type_labels: bool,
	focused: bool,
	host: Option<Rc<dyn TuiHost>>,
	animation_start: Instant,
	animating: Rc<Cell<bool>>,
	animation_timer: Option<u64>,
}

impl OAuthSelectorComponent {
	pub fn new(
		mode: AuthSelectorMode,
		providers: Vec<AuthSelectorProvider>,
		on_select: Box<dyn FnMut(String, AuthType)>,
		on_cancel: Box<dyn FnMut()>,
		initial_search_input: Option<&str>,
		ui: Option<Rc<dyn TuiHost>>,
	) -> Self {
		let show_auth_type_labels = providers
			.iter()
			.map(|provider| provider.auth_type)
			.collect::<std::collections::HashSet<_>>()
			.len() > 1;
		let theme = theme();
		let title_text = match mode {
			AuthSelectorMode::Login => "Select provider to configure:",
			AuthSelectorMode::Logout => "Select provider to logout:",
		};
		let mut search_input = Input::default();
		if let Some(initial) = initial_search_input {
			search_input.set_value(initial);
		}
		let mut component = Self {
			top_border: DynamicBorder::default(),
			title: TruncatedText::with_padding(theme.fg("accent", &theme.bold(title_text)), 1, 0),
			search_input,
			list_children: Vec::new(),
			bottom_border: DynamicBorder::default(),
			filtered_providers: providers.clone(),
			all_providers: providers,
			selected_index: 0,
			mode,
			on_select,
			on_cancel,
			show_auth_type_labels,
			focused: false,
			host: ui.clone(),
			animation_start: Instant::now(),
			animating: Rc::new(Cell::new(false)),
			animation_timer: None,
		};
		let initial = initial_search_input.unwrap_or("").to_string();
		component.filter_providers(&initial);
		if let Some(host) = ui {
			component.animation_timer = start_brand_animation(host, Rc::clone(&component.animating));
		}
		component
	}

	fn filter_providers(&mut self, query: &str) {
		self.filtered_providers = if query.is_empty() {
			self.all_providers.clone()
		} else {
			fuzzy_filter(
				&self.all_providers,
				query,
				|provider: &AuthSelectorProvider| {
					format!(
						"{} {} {} {}",
						provider.name,
						provider.id,
						provider.auth_type.as_str(),
						provider
							.method
							.as_ref()
							.map(|method| method.name.as_str())
							.unwrap_or("")
					)
				},
				None::<fn(&AuthSelectorProvider) -> f64>,
			)
		};
		if !query.is_empty() || self.filtered_providers.is_empty() {
			self.selected_index = 0;
		} else {
			self.selected_index = self.selected_index.min(self.filtered_providers.len() - 1);
		}
		self.update_list();
	}

	fn selected_brand_style(
		&self,
	) -> Option<crate::modes::interactive::components::provider_brand::ProviderBrandStyle> {
		self.filtered_providers
			.get(self.selected_index)
			.and_then(|provider| get_provider_brand_style(&provider.id))
	}

	fn update_list(&mut self) {
		let animating = self.host.is_some() && self.selected_brand_style().is_some();
		self.animating.set(animating);
		self.list_children.clear();
		let start_index = self
			.selected_index
			.saturating_sub(MAX_VISIBLE / 2)
			.min(self.filtered_providers.len().saturating_sub(MAX_VISIBLE));
		let end_index = (start_index + MAX_VISIBLE).min(self.filtered_providers.len());
		let th = theme();
		for i in start_index..end_index {
			let Some(provider) = self.filtered_providers.get(i) else {
				continue;
			};
			let is_selected = i == self.selected_index;
			let status_indicator = format_auth_selector_provider_status(provider);
			let partner_marker = if is_preferred_provider(&provider.id) {
				th.fg("muted", " ✦")
			} else {
				String::new()
			};
			let auth_type_label = if self.show_auth_type_labels {
				th.fg(
					"muted",
					&format!(
						" [{}]",
						format_auth_selector_provider_type(provider.auth_type, provider.subscription)
					),
				)
			} else {
				String::new()
			};
			let line = if is_selected {
				let prefix = th.fg("accent", "→ ");
				let brand_style = if animating { self.selected_brand_style() } else { None };
				let elapsed_ms = self.animation_start.elapsed().as_secs_f64() * 1000.0;
				let text = brand_style
					.map(|style| style(&provider.name, elapsed_ms))
					.unwrap_or_else(|| th.fg("accent", &provider.name));
				format!("{prefix}{text}{partner_marker}{auth_type_label}{status_indicator}")
			} else {
				let text = format!("  {}", th.fg("text", &provider.name));
				format!("{text}{partner_marker}{auth_type_label}{status_indicator}")
			};
			self.list_children.push(TruncatedText::with_padding(line, 1, 0));
		}
		if start_index > 0 || end_index < self.filtered_providers.len() {
			let scroll_info = th.fg(
				"muted",
				&format!("  ({}/{})", self.selected_index + 1, self.filtered_providers.len()),
			);
			self.list_children.push(TruncatedText::with_padding(scroll_info, 1, 0));
		}
		if self.filtered_providers.is_empty() {
			let message = if self.all_providers.is_empty() {
				match self.mode {
					AuthSelectorMode::Login => "No providers available",
					AuthSelectorMode::Logout => "No providers logged in. Use /login first.",
				}
			} else {
				"No matching providers"
			};
			let text = th.fg("muted", &format!("  {message}"));
			self.list_children.push(TruncatedText::with_padding(text, 1, 0));
		}
	}

	pub fn focused(&self) -> bool {
		self.focused
	}

	pub fn set_focused(&mut self, value: bool) {
		self.focused = value;
		self.search_input.focused = value;
	}

	pub fn captures_viewport_input(&self) -> bool {
		true
	}

	/// Stops brand animation.
	pub fn dispose(&mut self) {
		self.stop_animation();
	}

	fn stop_animation(&mut self) {
		if let Some(id) = self.animation_timer.take()
			&& let Some(host) = &self.host
		{
			host.clear_interval(id);
		}
		self.animating.set(false);
	}
}

impl Drop for OAuthSelectorComponent {
	fn drop(&mut self) {
		self.stop_animation();
	}
}

impl Component for OAuthSelectorComponent {
	fn render(&mut self, width: usize) -> Vec<String> {
		if self.animation_timer.is_some() && self.selected_brand_style().is_some() {
			self.update_list();
		}
		let mut lines = self.top_border.render(width);
		lines.push(String::new());
		lines.extend(self.title.render(width));
		lines.push(String::new());
		lines.extend(self.search_input.render(width));
		lines.push(String::new());
		for child in &mut self.list_children {
			lines.extend(child.render(width));
		}
		lines.push(String::new());
		lines.extend(self.bottom_border.render(width));
		lines
	}

	fn invalidate(&mut self) {
		self.top_border.invalidate();
		self.title.invalidate();
		self.search_input.invalidate();
		for child in &mut self.list_children {
			child.invalidate();
		}
		self.bottom_border.invalidate();
	}

	fn handle_input(&mut self, key_data: &str) {
		let kb = get_keybindings();
		let page_up = kb.matches(key_data, "tui.select.pageUp");
		let page_down = kb.matches(key_data, "tui.select.pageDown");
		if kb.matches(key_data, "tui.select.up") {
			if self.filtered_providers.is_empty() {
				return;
			}
			self.selected_index = self.selected_index.saturating_sub(1);
			self.update_list();
		} else if kb.matches(key_data, "tui.select.down") {
			if self.filtered_providers.is_empty() {
				return;
			}
			self.selected_index = (self.selected_index + 1).min(self.filtered_providers.len() - 1);
			self.update_list();
		} else if page_up || page_down {
			if self.filtered_providers.is_empty() {
				return;
			}
			let direction: isize = if page_up { -1 } else { 1 };
			let next = (self.selected_index as isize + direction * MAX_VISIBLE as isize)
				.clamp(0, self.filtered_providers.len().saturating_sub(1) as isize);
			self.selected_index = next as usize;
			self.update_list();
		} else if kb.matches(key_data, "tui.select.confirm") {
			if let Some(provider) = self.filtered_providers.get(self.selected_index) {
				(self.on_select)(provider.id.clone(), provider.auth_type);
			}
		} else if kb.matches(key_data, "tui.select.cancel") {
			(self.on_cancel)();
		} else {
			let previous_query = self.search_input.get_value().to_owned();
			self.search_input.handle_input(key_data);
			let query = self.search_input.get_value().to_owned();
			if query != previous_query {
				self.filter_providers(&query);
			}
		}
	}

	fn handle_mouse(&mut self, _event: &TuiMouseEvent) -> Option<TuiMouseEventResult> {
		None
	}
}
