//! Port of `packages/coding-agent/src/modes/interactive/components/config-selector.ts`
//! (reduced local/global resource model; package-manager metadata is out of scope in Rusty).
//!
//! Supported resources: local user/project skills, prompts, themes and extensions supplied through
//! [`ResolvedPaths`] (package resources and context/system-prompt toggles are not represented here;
//! see `.coord/status/core.md`). Enable/disable overrides are stored in SettingsManager path arrays.

use std::cell::RefCell;
use std::collections::HashSet;
use std::path::Path;
use std::rc::Rc;
use std::sync::{Arc, Mutex};

use futures::channel::oneshot;
use rusty_tui::components::input::Input;
use rusty_tui::components::text::Text;
use rusty_tui::keys::matches_key;
use rusty_tui::tui::{Component, TuiMouseEvent, TuiMouseEventResult};
use rusty_tui::utils::{truncate_to_width, visible_width};

use super::dynamic_border::DynamicBorder;
use super::keybinding_hints::{get_keybindings, key_hint, raw_key_hint};
use crate::config::CONFIG_DIR_NAME;
use crate::core::resource_loader::DefaultResourceLoader;
use crate::core::settings_manager::SettingsManager;
use crate::core::source_info::BUILTIN_PATH_PREFIX;
use crate::modes::interactive::theme::theme::theme;
use crate::utils::paths::shorten_home_path;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum ResourceType {
	Extensions,
	Skills,
	Prompts,
	Themes,
}

impl ResourceType {
	pub fn as_str(self) -> &'static str {
		match self {
			Self::Extensions => "extensions",
			Self::Skills => "skills",
			Self::Prompts => "prompts",
			Self::Themes => "themes",
		}
	}
	pub fn label(self) -> &'static str {
		match self {
			Self::Extensions => "Extensions",
			Self::Skills => "Skills",
			Self::Prompts => "Prompts",
			Self::Themes => "Themes",
		}
	}
	fn order(self) -> usize {
		match self {
			Self::Extensions => 0,
			Self::Skills => 1,
			Self::Prompts => 2,
			Self::Themes => 3,
		}
	}
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PathMetadata {
	pub source: String,
	pub scope: String,
	pub origin: String,
	pub base_dir: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ResolvedResource {
	pub path: String,
	pub metadata: PathMetadata,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ResolvedPaths {
	pub extensions: Vec<ResolvedResource>,
	pub skills: Vec<ResolvedResource>,
	pub prompts: Vec<ResolvedResource>,
	pub themes: Vec<ResolvedResource>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ScopedResolvedPaths {
	pub global: ResolvedPaths,
	pub project: ResolvedPaths,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ConfigWriteScope {
	Global,
	Project,
}

impl ConfigWriteScope {
	fn toggled(self) -> Self {
		match self {
			Self::Global => Self::Project,
			Self::Project => Self::Global,
		}
	}
}

/// Build a reduced ResolvedPaths from a `DefaultResourceLoader`'s local skills/prompts/themes.
/// Extensions are listed from the resource loader; context files/system prompts are not toggleable in
/// the reference config selector and are omitted.
pub fn resolved_paths_from_loader(loader: &DefaultResourceLoader, scope: &str) -> ResolvedPaths {
	let mut paths = ResolvedPaths::default();
	for skill in loader.get_skills().skills {
		let metadata = PathMetadata {
			source: if skill.source_info.source.is_empty() {
				"local".to_string()
			} else {
				skill.source_info.source.clone()
			},
			scope: scope.to_string(),
			origin: "top-level".to_string(),
			base_dir: Some(skill.base_dir.clone()),
		};
		paths.skills.push(ResolvedResource {
			path: skill.file_path,
			metadata,
		});
	}
	for prompt in loader.get_prompts().prompts {
		let base_dir = Path::new(&prompt.file_path)
			.parent()
			.map(|p| p.to_string_lossy().into_owned());
		paths.prompts.push(ResolvedResource {
			path: prompt.file_path,
			metadata: PathMetadata {
				source: if prompt.source_info.source.is_empty() {
					"local".to_string()
				} else {
					prompt.source_info.source.clone()
				},
				scope: scope.to_string(),
				origin: "top-level".to_string(),
				base_dir,
			},
		});
	}
	for theme_value in loader.get_themes().themes {
		if let Some(path) = &theme_value.source_path {
			let base_dir = Path::new(path).parent().map(|p| p.to_string_lossy().into_owned());
			paths.themes.push(ResolvedResource {
				path: path.clone(),
				metadata: PathMetadata {
					source: "local".to_string(),
					scope: scope.to_string(),
					origin: "top-level".to_string(),
					base_dir,
				},
			});
		}
	}
	paths
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ProjectOverrideState {
	Inherit,
	Load,
	Unload,
}

#[derive(Clone, Debug)]
struct ResourceItem {
	path: String,
	enabled: bool,
	metadata: PathMetadata,
	resource_type: ResourceType,
	display_name: String,
	group_scope: ConfigWriteScope,
}

#[derive(Clone, Debug)]
struct ResourceSubgroup {
	resource_type: ResourceType,
	label: String,
	items: Vec<ResourceItem>,
}

#[derive(Clone, Debug)]
struct ResourceGroup {
	key: String,
	label: String,
	scope: String,
	origin: String,
	source: String,
	subgroups: Vec<ResourceSubgroup>,
	group_scope: ConfigWriteScope,
}

#[derive(Clone, Debug)]
enum FlatEntry {
	Group { label: String, inherited: bool },
	Subgroup { label: String, inherited: bool },
	Item(ResourceItem),
}

fn normalize_rel(path: &str) -> String {
	path.replace('\\', "/")
}

fn resource_pattern(item: &ResourceItem) -> String {
	if item.metadata.source == "builtin" {
		return item
			.path
			.strip_prefix(BUILTIN_PATH_PREFIX)
			.unwrap_or(&item.path)
			.to_string();
	}
	if let Some(base_dir) = &item.metadata.base_dir
		&& let Ok(relative) = Path::new(&item.path).strip_prefix(base_dir)
		&& !relative.as_os_str().is_empty()
	{
		return normalize_rel(&relative.to_string_lossy());
	}
	Path::new(&item.path)
		.file_name()
		.map(|name| name.to_string_lossy().into_owned())
		.unwrap_or_else(|| item.path.clone())
}

fn display_name(path: &str, resource_type: ResourceType, source: &str) -> String {
	if source == "builtin"
		&& let Some(stripped) = path.strip_prefix(BUILTIN_PATH_PREFIX)
	{
		return stripped.to_string();
	}
	let path_ref = Path::new(path);
	let file_name = path_ref
		.file_name()
		.map(|name| name.to_string_lossy().into_owned())
		.unwrap_or_else(|| path.to_string());
	let parent_folder = path_ref
		.parent()
		.and_then(Path::file_name)
		.map(|name| name.to_string_lossy().into_owned())
		.unwrap_or_default();
	if resource_type == ResourceType::Extensions && parent_folder != "extensions" && !parent_folder.is_empty() {
		return format!("{parent_folder}/{file_name}");
	}
	if resource_type == ResourceType::Skills && file_name == "SKILL.md" && !parent_folder.is_empty() {
		return parent_folder;
	}
	file_name
}

fn global_patterns(manager: &SettingsManager, resource_type: ResourceType) -> Vec<String> {
	match resource_type {
		ResourceType::Extensions => Vec::new(),
		ResourceType::Skills => manager.get_skill_paths(),
		ResourceType::Prompts => manager.get_prompt_template_paths(),
		ResourceType::Themes => manager.get_theme_paths(),
	}
}

fn set_global_patterns(manager: &mut SettingsManager, resource_type: ResourceType, values: Vec<String>) {
	match resource_type {
		ResourceType::Extensions => {
			let _ = values;
		}
		ResourceType::Skills => manager.set_skill_paths(values),
		ResourceType::Prompts => manager.set_prompt_template_paths(values),
		ResourceType::Themes => manager.set_theme_paths(values),
	}
}

fn project_patterns(manager: &SettingsManager, resource_type: ResourceType) -> Vec<String> {
	if resource_type == ResourceType::Extensions {
		return Vec::new();
	}
	manager
		.get_project_settings()
		.get(resource_type.as_str())
		.and_then(serde_json::Value::as_array)
		.map(|values| {
			values
				.iter()
				.filter_map(serde_json::Value::as_str)
				.map(str::to_string)
				.collect()
		})
		.unwrap_or_default()
}

fn set_project_patterns(manager: &mut SettingsManager, resource_type: ResourceType, values: Vec<String>) {
	match resource_type {
		ResourceType::Extensions => {
			let _ = values;
		}
		ResourceType::Skills => manager.set_project_skill_paths(values),
		ResourceType::Prompts => manager.set_project_prompt_template_paths(values),
		ResourceType::Themes => manager.set_project_theme_paths(values),
	}
}

fn patterns_enabled(patterns: &[String], pattern: &str) -> bool {
	let disabled = format!("-{pattern}");
	let enabled = format!("+{pattern}");
	if patterns.iter().any(|entry| entry == &enabled) {
		return true;
	}
	!patterns.iter().any(|entry| entry == &disabled)
}

fn update_patterns(patterns: &[String], pattern: &str, state: ProjectOverrideState) -> Vec<String> {
	let mut updated: Vec<String> = patterns
		.iter()
		.filter(|entry| {
			let stripped = entry
				.strip_prefix('!')
				.or_else(|| entry.strip_prefix('+'))
				.or_else(|| entry.strip_prefix('-'))
				.unwrap_or(entry);
			stripped != pattern
		})
		.cloned()
		.collect();
	match state {
		ProjectOverrideState::Load => updated.push(format!("+{pattern}")),
		ProjectOverrideState::Unload => updated.push(format!("-{pattern}")),
		ProjectOverrideState::Inherit => {}
	}
	updated
}

fn project_override_state(patterns: &[String], pattern: &str) -> ProjectOverrideState {
	if patterns.iter().any(|entry| entry == &format!("+{pattern}")) {
		ProjectOverrideState::Load
	} else if patterns.iter().any(|entry| entry == &format!("-{pattern}")) {
		ProjectOverrideState::Unload
	} else {
		ProjectOverrideState::Inherit
	}
}

fn next_override_state(state: ProjectOverrideState) -> ProjectOverrideState {
	match state {
		ProjectOverrideState::Inherit => ProjectOverrideState::Load,
		ProjectOverrideState::Load => ProjectOverrideState::Unload,
		ProjectOverrideState::Unload => ProjectOverrideState::Inherit,
	}
}

fn build_groups(
	resolved: &ResolvedPaths,
	settings: &SettingsManager,
	group_scope: ConfigWriteScope,
	scope_name: &str,
) -> Vec<ResourceGroup> {
	let mut groups: Vec<ResourceGroup> = Vec::new();
	let mut add = |resources: &[ResolvedResource], resource_type: ResourceType| {
		for resource in resources {
			let pattern = resource_pattern(&ResourceItem {
				path: resource.path.clone(),
				enabled: true,
				metadata: resource.metadata.clone(),
				resource_type,
				display_name: String::new(),
				group_scope,
			});
			let patterns = match group_scope {
				ConfigWriteScope::Global => global_patterns(settings, resource_type),
				ConfigWriteScope::Project => project_patterns(settings, resource_type),
			};
			let enabled = patterns_enabled(&patterns, &pattern);
			let source = if resource.metadata.source.is_empty() {
				"local".to_string()
			} else {
				resource.metadata.source.clone()
			};
			let scope = if resource.metadata.scope.is_empty() {
				scope_name.to_string()
			} else {
				resource.metadata.scope.clone()
			};
			let origin = if resource.metadata.origin.is_empty() {
				"top-level".to_string()
			} else {
				resource.metadata.origin.clone()
			};
			let group_key = format!(
				"{origin}:{scope}:{source}:{}",
				resource.metadata.base_dir.as_deref().unwrap_or("")
			);
			let label = if origin == "package" {
				format!("{source} ({scope})")
			} else if source == "builtin" {
				"Built-in".to_string()
			} else if source == "local" {
				if scope == "project" { "local" } else { "user" }.to_string()
			} else {
				shorten_home_path(&source, None)
			};
			let group_index = if let Some(index) = groups.iter().position(|group| group.key == group_key) {
				index
			} else {
				groups.push(ResourceGroup {
					key: group_key.clone(),
					label,
					scope: scope.clone(),
					origin: origin.clone(),
					source: source.clone(),
					subgroups: Vec::new(),
					group_scope,
				});
				groups.len() - 1
			};
			let group = &mut groups[group_index];
			let subgroup_index = if let Some(index) = group
				.subgroups
				.iter()
				.position(|subgroup| subgroup.resource_type == resource_type)
			{
				index
			} else {
				group.subgroups.push(ResourceSubgroup {
					resource_type,
					label: resource_type.label().to_string(),
					items: Vec::new(),
				});
				group.subgroups.len() - 1
			};
			let item = ResourceItem {
				path: resource.path.clone(),
				enabled,
				metadata: resource.metadata.clone(),
				resource_type,
				display_name: display_name(&resource.path, resource_type, &source),
				group_scope,
			};
			groups[group_index].subgroups[subgroup_index].items.push(item);
		}
	};
	add(&resolved.extensions, ResourceType::Extensions);
	add(&resolved.skills, ResourceType::Skills);
	add(&resolved.prompts, ResourceType::Prompts);
	add(&resolved.themes, ResourceType::Themes);
	groups.sort_by(|a, b| {
		if a.origin != b.origin {
			return if a.origin == "package" {
				std::cmp::Ordering::Less
			} else {
				std::cmp::Ordering::Greater
			};
		}
		if a.scope != b.scope {
			return if a.scope == "user" {
				std::cmp::Ordering::Less
			} else {
				std::cmp::Ordering::Greater
			};
		}
		a.source.cmp(&b.source)
	});
	for group in &mut groups {
		group.subgroups.sort_by_key(|a| a.resource_type.order());
		for subgroup in &mut group.subgroups {
			subgroup.items.sort_by(|a, b| a.display_name.cmp(&b.display_name));
		}
	}
	groups
}

fn flatten_groups(groups: &[ResourceGroup], project_view: bool) -> Vec<FlatEntry> {
	let mut entries = Vec::new();
	for group in groups {
		let inherited = project_view && group.group_scope == ConfigWriteScope::Global;
		let label = if inherited {
			format!("{} · inherited global", group.label)
		} else {
			group.label.clone()
		};
		entries.push(FlatEntry::Group { label, inherited });
		for subgroup in &group.subgroups {
			entries.push(FlatEntry::Subgroup {
				label: subgroup.label.clone(),
				inherited,
			});
			for item in &subgroup.items {
				entries.push(FlatEntry::Item(item.clone()));
			}
		}
	}
	entries
}

pub struct ConfigResourceList {
	global_groups: Vec<ResourceGroup>,
	project_groups: Vec<ResourceGroup>,
	write_scope: Rc<RefCell<ConfigWriteScope>>,
	project_mode_available: bool,
	settings_manager: Arc<Mutex<SettingsManager>>,
	search_input: Input,
	filtered_items: Vec<FlatEntry>,
	selected_index: usize,
	max_visible: usize,
	focused: bool,
	on_cancel: Box<dyn FnMut()>,
	on_exit: Box<dyn FnMut()>,
	on_toggle: Box<dyn FnMut()>,
	on_switch_mode: Option<Box<dyn FnMut()>>,
	request_render: Rc<dyn Fn()>,
}

impl ConfigResourceList {
	#[allow(clippy::too_many_arguments)]
	pub fn new(
		resolved_paths: ScopedResolvedPaths,
		settings_manager: Arc<Mutex<SettingsManager>>,
		write_scope: Rc<RefCell<ConfigWriteScope>>,
		project_mode_available: bool,
		terminal_height: Option<usize>,
		on_cancel: Box<dyn FnMut()>,
		on_exit: Box<dyn FnMut()>,
		on_toggle: Box<dyn FnMut()>,
		on_switch_mode: Option<Box<dyn FnMut()>>,
		request_render: Rc<dyn Fn()>,
	) -> Self {
		let (global_groups, project_groups) = {
			let manager = settings_manager.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
			(
				build_groups(&resolved_paths.global, &manager, ConfigWriteScope::Global, "user"),
				build_groups(&resolved_paths.project, &manager, ConfigWriteScope::Project, "project"),
			)
		};
		let max_visible = terminal_height.unwrap_or(24).saturating_sub(8).max(5);
		let mut list = Self {
			global_groups,
			project_groups,
			write_scope,
			project_mode_available,
			settings_manager,
			search_input: Input::default(),
			filtered_items: Vec::new(),
			selected_index: 0,
			max_visible,
			focused: false,
			on_cancel,
			on_exit,
			on_toggle,
			on_switch_mode,
			request_render,
		};
		list.rebuild_items();
		list
	}

	fn groups(&self) -> Vec<ResourceGroup> {
		match *self.write_scope.borrow() {
			ConfigWriteScope::Global => self.global_groups.clone(),
			ConfigWriteScope::Project => {
				let mut groups = self.global_groups.clone();
				groups.extend(self.project_groups.clone());
				groups
			}
		}
	}

	pub fn write_scope(&self) -> ConfigWriteScope {
		*self.write_scope.borrow()
	}

	pub fn set_write_scope(&mut self, write_scope: ConfigWriteScope) {
		*self.write_scope.borrow_mut() = write_scope;
		let query = self.search_input.get_value().to_string();
		self.filter_items(&query);
	}

	fn rebuild_items(&mut self) {
		let query = self.search_input.get_value().to_string();
		self.filter_items(&query);
	}

	fn filter_items(&mut self, query: &str) {
		let groups = self.groups();
		let project_view = self.write_scope() == ConfigWriteScope::Project;
		let entries = flatten_groups(&groups, project_view);
		if query.trim().is_empty() {
			self.filtered_items = entries;
		} else {
			let needle = query.trim().to_lowercase();
			let matching_items: HashSet<(String, ResourceType)> = entries
				.iter()
				.filter_map(|entry| match entry {
					FlatEntry::Item(item) => {
						let text = format!(
							"{} {} {}",
							item.display_name.to_lowercase(),
							item.resource_type.as_str(),
							item.path.to_lowercase()
						);
						text.contains(&needle).then(|| (item.path.clone(), item.resource_type))
					}
					_ => None,
				})
				.collect();
			let mut filtered = Vec::new();
			for entry in entries {
				match entry {
					FlatEntry::Group { label, inherited } => {
						let group = groups
							.iter()
							.find(|g| g.label == label || format!("{} · inherited global", g.label) == label);
						if let Some(group) = group
							&& group.subgroups.iter().any(|subgroup| {
								subgroup
									.items
									.iter()
									.any(|item| matching_items.contains(&(item.path.clone(), item.resource_type)))
							}) {
							filtered.push(FlatEntry::Group { label, inherited });
						}
					}
					FlatEntry::Subgroup { label, inherited } => {
						let matches = groups.iter().any(|group| {
							group.subgroups.iter().any(|subgroup| {
								subgroup.label == label
									&& subgroup
										.items
										.iter()
										.any(|item| matching_items.contains(&(item.path.clone(), item.resource_type)))
							})
						});
						if matches {
							filtered.push(FlatEntry::Subgroup { label, inherited });
						}
					}
					FlatEntry::Item(item) => {
						if matching_items.contains(&(item.path.clone(), item.resource_type)) {
							filtered.push(FlatEntry::Item(item));
						}
					}
				}
			}
			self.filtered_items = filtered;
		}
		self.selected_index = self
			.filtered_items
			.iter()
			.position(|entry| matches!(entry, FlatEntry::Item(_)))
			.unwrap_or(0);
	}

	fn inherited_enabled(&self, item: &ResourceItem) -> bool {
		let manager = self
			.settings_manager
			.lock()
			.unwrap_or_else(|poisoned| poisoned.into_inner());
		let pattern = resource_pattern(item);
		match item.group_scope {
			ConfigWriteScope::Global => {
				let patterns = global_patterns(&manager, item.resource_type);
				patterns_enabled(&patterns, &pattern)
			}
			ConfigWriteScope::Project => item.enabled,
		}
	}

	fn override_state(&self, item: &ResourceItem) -> ProjectOverrideState {
		let manager = self
			.settings_manager
			.lock()
			.unwrap_or_else(|poisoned| poisoned.into_inner());
		let patterns = project_patterns(&manager, item.resource_type);
		project_override_state(&patterns, &resource_pattern(item))
	}

	fn update_item_enabled(&mut self, item: &ResourceItem, enabled: bool) {
		let groups = match item.group_scope {
			ConfigWriteScope::Global => &mut self.global_groups,
			ConfigWriteScope::Project => &mut self.project_groups,
		};
		for group in groups {
			for subgroup in &mut group.subgroups {
				for candidate in &mut subgroup.items {
					if candidate.path == item.path && candidate.resource_type == item.resource_type {
						candidate.enabled = enabled;
					}
				}
			}
		}
		for entry in &mut self.filtered_items {
			if let FlatEntry::Item(candidate) = entry
				&& candidate.path == item.path
				&& candidate.resource_type == item.resource_type
			{
				candidate.enabled = enabled;
			}
		}
	}

	fn toggle_resource(&mut self, item: &ResourceItem) -> Option<bool> {
		let write_scope = self.write_scope();
		let pattern = resource_pattern(item);
		let mut manager = self
			.settings_manager
			.lock()
			.unwrap_or_else(|poisoned| poisoned.into_inner());
		match write_scope {
			ConfigWriteScope::Global => {
				if item.group_scope != ConfigWriteScope::Global || item.metadata.scope == "project" {
					return None;
				}
				let enabled = !item.enabled;
				let patterns = global_patterns(&manager, item.resource_type);
				let updated = update_patterns(
					&patterns,
					&pattern,
					if enabled {
						ProjectOverrideState::Load
					} else {
						ProjectOverrideState::Unload
					},
				);
				set_global_patterns(&mut manager, item.resource_type, updated);
				Some(enabled)
			}
			ConfigWriteScope::Project => {
				let patterns = project_patterns(&manager, item.resource_type);
				let state = project_override_state(&patterns, &pattern);
				let next = next_override_state(state);
				let updated = update_patterns(&patterns, &pattern, next);
				set_project_patterns(&mut manager, item.resource_type, updated);
				drop(manager);
				let enabled = match next {
					ProjectOverrideState::Load => true,
					ProjectOverrideState::Unload => false,
					ProjectOverrideState::Inherit => self.inherited_enabled(item),
				};
				Some(enabled)
			}
		}
	}

	fn find_next_item(&self, from: usize, direction: isize) -> usize {
		let mut index = from as isize + direction;
		while index >= 0 && (index as usize) < self.filtered_items.len() {
			if matches!(self.filtered_items[index as usize], FlatEntry::Item(_)) {
				return index as usize;
			}
			index += direction;
		}
		from
	}
}

impl Component for ConfigResourceList {
	fn render(&mut self, width: usize) -> Vec<String> {
		let th = theme();
		let mut lines = self.search_input.render(width);
		lines.push(String::new());
		if self.filtered_items.is_empty() {
			lines.push(th.fg("muted", "  No resources found"));
			return lines;
		}
		let start_index = self
			.selected_index
			.saturating_sub(self.max_visible / 2)
			.min(self.filtered_items.len().saturating_sub(self.max_visible));
		let end_index = (start_index + self.max_visible).min(self.filtered_items.len());
		let project_view = self.write_scope() == ConfigWriteScope::Project;
		for index in start_index..end_index {
			let is_selected = index == self.selected_index;
			match &self.filtered_items[index] {
				FlatEntry::Group { label, inherited } => {
					let color = if *inherited { "dim" } else { "accent" };
					lines
						.extend(Text::with_padding(format!("  {}", th.fg(color, &th.bold(label))), 0, 0).render(width));
				}
				FlatEntry::Subgroup { label, inherited } => {
					let color = if *inherited { "dim" } else { "muted" };
					lines.extend(Text::with_padding(format!("    {}", th.fg(color, label)), 0, 0).render(width));
				}
				FlatEntry::Item(item) => {
					let cursor = if is_selected { "> " } else { "  " };
					let checkbox = if project_view {
						match self.override_state(item) {
							ProjectOverrideState::Load => th.fg("success", "[+]"),
							ProjectOverrideState::Unload => th.fg("warning", "[-]"),
							ProjectOverrideState::Inherit => {
								let enabled = self.inherited_enabled(item);
								th.fg("dim", if enabled { "[x]" } else { "[ ]" })
							}
						}
					} else if item.enabled {
						th.fg("success", "[x]")
					} else {
						th.fg("dim", "[ ]")
					};
					let dimmed = project_view && item.group_scope == ConfigWriteScope::Global;
					let name_text = if is_selected && !dimmed {
						th.bold(&item.display_name)
					} else {
						item.display_name.clone()
					};
					let name = if dimmed { th.fg("dim", &name_text) } else { name_text };
					let suffix = if project_view {
						match self.override_state(item) {
							ProjectOverrideState::Load => th.fg("muted", "  project load"),
							ProjectOverrideState::Unload => th.fg("muted", "  project unload"),
							ProjectOverrideState::Inherit => {
								if item.group_scope == ConfigWriteScope::Global {
									th.fg("dim", "  inherited global")
								} else {
									String::new()
								}
							}
						}
					} else {
						String::new()
					};
					lines.push(truncate_to_width(
						&format!("{cursor}    {checkbox} {name}{suffix}"),
						width,
						"...",
						false,
					));
				}
			}
		}
		if start_index > 0 || end_index < self.filtered_items.len() {
			let item_count = self
				.filtered_items
				.iter()
				.filter(|entry| matches!(entry, FlatEntry::Item(_)))
				.count();
			let current_item_index = self
				.filtered_items
				.iter()
				.take(self.selected_index)
				.filter(|entry| matches!(entry, FlatEntry::Item(_)))
				.count() + 1;
			lines.push(th.fg("dim", &format!("  ({current_item_index}/{item_count})")));
		}
		lines
	}

	fn handle_input(&mut self, data: &str) {
		let kb = get_keybindings();
		if kb.matches(data, "tui.select.up") {
			self.selected_index = self.find_next_item(self.selected_index, -1);
			return;
		}
		if kb.matches(data, "tui.select.down") {
			self.selected_index = self.find_next_item(self.selected_index, 1);
			return;
		}
		if kb.matches(data, "tui.select.pageUp") {
			let mut target = self.selected_index.saturating_sub(self.max_visible);
			while target < self.filtered_items.len() && !matches!(self.filtered_items[target], FlatEntry::Item(_)) {
				target += 1;
			}
			if target < self.filtered_items.len() {
				self.selected_index = target;
			}
			return;
		}
		if kb.matches(data, "tui.select.pageDown") {
			let mut target = (self.selected_index + self.max_visible).min(self.filtered_items.len() - 1);
			while target > 0 && !matches!(self.filtered_items[target], FlatEntry::Item(_)) {
				target -= 1;
			}
			self.selected_index = target;
			return;
		}
		if kb.matches(data, "tui.select.cancel") {
			(self.on_cancel)();
			return;
		}
		if matches_key(data, "ctrl+c") {
			(self.on_exit)();
			return;
		}
		if kb.matches(data, "tui.input.tab") && self.project_mode_available {
			let next = self.write_scope().toggled();
			self.set_write_scope(next);
			if let Some(callback) = &mut self.on_switch_mode {
				callback();
			}
			return;
		}
		if data == " " || kb.matches(data, "tui.select.confirm") {
			if let Some(FlatEntry::Item(item)) = self.filtered_items.get(self.selected_index).cloned() {
				let write_scope = self.write_scope();
				let allowed = write_scope == ConfigWriteScope::Project
					|| (item.group_scope == ConfigWriteScope::Global && item.metadata.scope != "project");
				if allowed && let Some(enabled) = self.toggle_resource(&item) {
					self.update_item_enabled(&item, enabled);
					(self.on_toggle)();
					(self.request_render)();
				}
			}
			return;
		}
		let previous_query = self.search_input.get_value().to_string();
		self.search_input.handle_input(data);
		let query = self.search_input.get_value().to_string();
		if query != previous_query {
			self.filter_items(&query);
			(self.request_render)();
		}
	}

	fn invalidate(&mut self) {
		self.search_input.invalidate();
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

pub struct ConfigSelectorComponent {
	header_scope: Rc<RefCell<ConfigWriteScope>>,
	project_mode_available: bool,
	resource_list: ConfigResourceList,
	focused: bool,
}

impl ConfigSelectorComponent {
	#[allow(clippy::too_many_arguments)]
	pub fn new(
		resolved_paths: ScopedResolvedPaths,
		settings_manager: Arc<Mutex<SettingsManager>>,
		cwd: String,
		agent_dir: String,
		on_close: Box<dyn FnMut()>,
		on_exit: Box<dyn FnMut()>,
		request_render: Box<dyn Fn()>,
		terminal_height: Option<usize>,
		write_scope: ConfigWriteScope,
		project_mode_available: bool,
	) -> Self {
		let _ = (cwd, agent_dir);
		let scope_ref = Rc::new(RefCell::new(write_scope));
		let request_render: Rc<dyn Fn()> = Rc::from(request_render);
		let render_for_toggle = Rc::clone(&request_render);
		let resource_list = ConfigResourceList::new(
			resolved_paths,
			settings_manager,
			Rc::clone(&scope_ref),
			project_mode_available,
			terminal_height,
			on_close,
			on_exit,
			Box::new(move || render_for_toggle()),
			None,
			Rc::clone(&request_render),
		);
		Self {
			header_scope: scope_ref,
			project_mode_available,
			resource_list,
			focused: false,
		}
	}

	fn render_header(&self, width: usize) -> Vec<String> {
		let th = theme();
		let write_scope = *self.header_scope.borrow();
		let title = th.bold(if write_scope == ConfigWriteScope::Project {
			"Project Local Resources"
		} else {
			"Global Resources"
		});
		let sep = th.fg("muted", " · ");
		let switch_hint = if self.project_mode_available {
			format!("{}{}", key_hint("tui.input.tab", "switch mode"), sep)
		} else {
			String::new()
		};
		let action_hint = if write_scope == ConfigWriteScope::Project {
			raw_key_hint("space", "cycle inherit/+/-")
		} else {
			raw_key_hint("space", "toggle")
		};
		let hint = format!(
			"{switch_hint}{action_hint}{sep}{}",
			key_hint("tui.select.cancel", "close")
		);
		let spacing = width
			.saturating_sub(visible_width(&title) + visible_width(&hint))
			.max(1);
		let line1 = truncate_to_width(&format!("{title}{}{hint}", " ".repeat(spacing)), width, "", false);
		let scope_hint = if write_scope == ConfigWriteScope::Project {
			format!("{CONFIG_DIR_NAME}/settings.json · inherited global resources are dimmed")
		} else {
			format!("~/{CONFIG_DIR_NAME}/agent/settings.json")
		};
		let line2 = truncate_to_width(&th.fg("muted", &scope_hint), width, "", false);
		vec![line1, line2]
	}

	pub fn get_resource_list(&mut self) -> &mut ConfigResourceList {
		&mut self.resource_list
	}

	pub fn focused(&self) -> bool {
		self.focused
	}
	pub fn set_focused(&mut self, focused: bool) {
		self.focused = focused;
		self.resource_list.set_focused(focused);
	}
}

impl Component for ConfigSelectorComponent {
	fn render(&mut self, width: usize) -> Vec<String> {
		let mut top = DynamicBorder::default();
		let mut bottom = DynamicBorder::default();
		let mut lines = vec![String::new()];
		lines.extend(top.render(width));
		lines.push(String::new());
		lines.extend(self.render_header(width));
		lines.push(String::new());
		lines.extend(self.resource_list.render(width));
		lines.push(String::new());
		lines.extend(bottom.render(width));
		lines
	}

	fn handle_input(&mut self, data: &str) {
		let before = self.resource_list.write_scope();
		self.resource_list.handle_input(data);
		let after = self.resource_list.write_scope();
		if before != after {
			*self.header_scope.borrow_mut() = after;
		}
	}

	fn invalidate(&mut self) {
		self.resource_list.invalidate();
	}
	fn is_focusable(&self) -> bool {
		true
	}
	fn set_focused(&mut self, focused: bool) {
		self.focused = focused;
		self.resource_list.set_focused(focused);
	}
	fn focused(&self) -> bool {
		self.focused
	}
	fn captures_viewport_input(&self) -> bool {
		true
	}
	fn handle_mouse(&mut self, event: &TuiMouseEvent) -> Option<TuiMouseEventResult> {
		self.resource_list.handle_mouse(event)
	}
}

pub struct ConfigSelectorOptions {
	pub resolved_paths: ScopedResolvedPaths,
	pub settings_manager: Arc<Mutex<SettingsManager>>,
	pub cwd: String,
	pub agent_dir: String,
	pub write_scope: ConfigWriteScope,
	pub project_mode_available: bool,
	pub terminal_height: Option<usize>,
}

/// `selectConfig` entry point for root `cli/config_selector.rs` (runs the selector on a startup TUI).
pub async fn select_config(options: ConfigSelectorOptions) -> Result<(), String> {
	let mut tui = crate::cli::startup_ui::create_startup_tui(&options.settings_manager).await;
	let (sender, receiver) = oneshot::channel::<()>();
	let sender = Arc::new(Mutex::new(Some(sender)));
	let close_sender = Arc::clone(&sender);
	let exit_sender = Arc::clone(&sender);
	let finish = move |sender: Arc<Mutex<Option<oneshot::Sender<()>>>>| {
		if let Some(sender) = sender.lock().unwrap_or_else(|poisoned| poisoned.into_inner()).take() {
			let _ = sender.send(());
		}
	};
	let close_finish = Arc::clone(&close_sender);
	let exit_finish = Arc::clone(&exit_sender);
	let selector = ConfigSelectorComponent::new(
		options.resolved_paths,
		Arc::clone(&options.settings_manager),
		options.cwd,
		options.agent_dir,
		Box::new(move || finish(Arc::clone(&close_finish))),
		Box::new(move || finish(Arc::clone(&exit_finish))),
		Box::new(|| {}),
		options.terminal_height,
		options.write_scope,
		options.project_mode_available,
	);
	tui.add_child(Box::new(selector));
	tui.set_focus(Some(0));
	crate::cli::startup_ui::start_startup_tui(&tui, &options.settings_manager);
	let _ = receiver.await;
	tui.stop();
	crate::utils::flush_stdout::flush_stdout().await;
	Ok(())
}
