//! Port of `packages/coding-agent/src/core/resource-loader.ts` with `.js`
//! extension loading from the extension runtime; package-manager resources are
//! intentionally omitted. Skills, prompt templates, themes, context files, and
//! the system/append system prompts are discovered from settings and default dirs.

use std::collections::{HashMap, HashSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use rusty_tui::colors::TerminalColorMode;
use rusty_tui::terminal_image::get_terminal_color_mode;
use serde_json::Value;

use crate::config::CONFIG_DIR_NAME;
use crate::core::diagnostics::{DiagnosticType, ResourceCollision, ResourceDiagnostic};
use crate::core::event_bus::EventBus;
use crate::core::footer_data_provider::find_git_paths;
use crate::core::prompt_templates::{LoadPromptTemplatesOptions, PromptTemplate, load_prompt_templates};
use crate::core::settings_manager::SettingsManager;
use crate::core::skills::{LoadSkillsOptions, LoadSkillsResult, load_skills};
use crate::core::source_info::{
	SourceInfo, SourceOrigin, SourceScope, get_resource_path_key, get_synthetic_path_source, is_synthetic_path,
};
use crate::modes::interactive::theme::theme::{Theme, load_theme_from_path};
use crate::utils::paths::{
	PathInputOptions, canonicalize_path, home_dir, is_path_within, normalize_path, paths_equal, resolve_path,
};
use crate::utils::resource_ignore::ResourceIgnoreStack;
use crate::utils::text::strip_bom;

const CONTEXT_FILE_CANDIDATES: [&str; 5] = ["AGENTS.override.md", "AGENTS.md", "AGENTS.MD", "CLAUDE.md", "CLAUDE.MD"];

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ContextFile {
	pub path: String,
	pub content: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SourcePath {
	pub path: String,
}

#[derive(Debug, Clone, Default)]
pub struct ResourcePrompts {
	pub prompts: Vec<PromptTemplate>,
	pub diagnostics: Vec<ResourceDiagnostic>,
}

#[derive(Clone, Default)]
pub struct ResourceThemes {
	pub themes: Vec<Arc<Theme>>,
	pub diagnostics: Vec<ResourceDiagnostic>,
}

pub type SkillsOverride = Arc<dyn Fn(LoadSkillsResult) -> LoadSkillsResult + Send + Sync>;
pub type PromptsOverride = Arc<dyn Fn(ResourcePrompts) -> ResourcePrompts + Send + Sync>;
pub type ThemesOverride = Arc<dyn Fn(ResourceThemes) -> ResourceThemes + Send + Sync>;
pub type AgentsFilesOverride = Arc<dyn Fn(Vec<ContextFile>) -> Vec<ContextFile> + Send + Sync>;
pub type SystemPromptOverride = Arc<dyn Fn(Option<String>) -> Option<String> + Send + Sync>;
pub type AppendSystemPromptOverride = Arc<dyn Fn(Vec<String>) -> Vec<String> + Send + Sync>;

#[derive(Default)]
pub struct DefaultResourceLoaderOptions {
	pub cwd: String,
	pub agent_dir: String,
	pub settings_manager: Option<Arc<Mutex<SettingsManager>>>,
	pub event_bus: Option<EventBus>,
	pub additional_skill_paths: Vec<String>,
	pub additional_prompt_template_paths: Vec<String>,
	pub additional_theme_paths: Vec<String>,
	pub no_skills: bool,
	pub no_prompt_templates: bool,
	pub no_themes: bool,
	pub no_context_files: bool,
	pub system_prompt: Option<String>,
	pub append_system_prompt: Option<Vec<String>>,
	pub skills_override: Option<SkillsOverride>,
	pub prompts_override: Option<PromptsOverride>,
	pub themes_override: Option<ThemesOverride>,
	pub agents_files_override: Option<AgentsFilesOverride>,
	pub system_prompt_override: Option<SystemPromptOverride>,
	pub append_system_prompt_override: Option<AppendSystemPromptOverride>,
	pub extension_paths: Vec<String>,
	pub no_extensions: bool,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum ResourceKind {
	Skills,
	Prompts,
	Themes,
}

impl ResourceKind {
	fn setting_key(self) -> &'static str {
		match self {
			ResourceKind::Skills => "skills",
			ResourceKind::Prompts => "prompts",
			ResourceKind::Themes => "themes",
		}
	}
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum SkillDiscoveryMode {
	Pi,
	Agents,
}

struct ResolvedResourceEntry {
	path: String,
	enabled: bool,
	rank: u8,
}

fn resource_entries(settings: &Value, key: &str) -> Vec<String> {
	settings
		.get(key)
		.and_then(Value::as_array)
		.map(|entries| entries.iter().filter_map(Value::as_str).map(str::to_string).collect())
		.unwrap_or_default()
}

fn is_override_pattern(entry: &str) -> bool {
	entry.starts_with('!') || entry.starts_with('+') || entry.starts_with('-')
}

fn relative_posix(base: &str, target: &str) -> Option<String> {
	let relative = Path::new(target).strip_prefix(Path::new(base)).ok()?;
	Some(
		relative
			.components()
			.map(|component| component.as_os_str().to_string_lossy().into_owned())
			.collect::<Vec<_>>()
			.join("/"),
	)
}

fn normalize_pattern(pattern: &str) -> String {
	normalize_path(pattern, &PathInputOptions::default()).replace('\\', "/")
}

fn normalize_exact_pattern(pattern: &str) -> String {
	let stripped = pattern.strip_prefix("./").or_else(|| pattern.strip_prefix(".\\"));
	let value = stripped.unwrap_or(pattern);
	normalize_path(value, &PathInputOptions::default()).replace('\\', "/")
}

fn glob_match(pattern: &str, text: &str) -> bool {
	let chars: Vec<char> = pattern.chars().collect();
	let mut regex = String::from("^");
	let mut index = 0;
	while index < chars.len() {
		match chars[index] {
			'*' => {
				if chars.get(index + 1) == Some(&'*') {
					regex.push_str(".*");
					index += 2;
					continue;
				}
				regex.push_str("[^/]*");
			}
			'?' => regex.push_str("[^/]"),
			'[' => {
				if let Some(end) = chars[index + 1..].iter().position(|ch| *ch == ']') {
					let end = index + 1 + end;
					let class: String = chars[index + 1..end].iter().collect();
					let negated = class.starts_with('!') || class.starts_with('^');
					let body = if negated { &class[1..] } else { &class[..] };
					regex.push('[');
					if negated {
						regex.push('^');
					}
					for ch in body.chars() {
						if ch == '\\' || ch == ']' || ch == '[' {
							regex.push('\\');
						}
						regex.push(ch);
					}
					regex.push(']');
					index = end + 1;
					continue;
				}
				regex.push_str("\\[");
			}
			other => regex.push_str(&regex::escape(&other.to_string())),
		}
		index += 1;
	}
	regex.push('$');
	regex::Regex::new(&regex)
		.map(|matcher| matcher.is_match(text))
		.unwrap_or(false)
}

fn path_candidates(file_path: &str, base_dir: &str) -> Vec<String> {
	let mut candidates = Vec::new();
	if let Some(relative) = relative_posix(base_dir, file_path) {
		candidates.push(relative);
	}
	let file_posix = file_path.replace('\\', "/");
	let name = Path::new(file_path)
		.file_name()
		.map(|name| name.to_string_lossy().into_owned())
		.unwrap_or_default();
	candidates.push(name.clone());
	candidates.push(file_posix);
	if name == "SKILL.md" {
		let parent = Path::new(file_path).parent();
		if let Some(parent) = parent {
			if let Some(parent_relative) = relative_posix(base_dir, &parent.to_string_lossy()) {
				candidates.push(parent_relative);
			}
			if let Some(parent_name) = parent.file_name() {
				candidates.push(parent_name.to_string_lossy().into_owned());
			}
			candidates.push(parent.to_string_lossy().replace('\\', "/"));
		}
	}
	candidates
}

fn matches_any_pattern(file_path: &str, patterns: &[&str], base_dir: &str) -> bool {
	let candidates = path_candidates(file_path, base_dir);
	patterns.iter().any(|pattern| {
		let normalized = normalize_pattern(pattern);
		candidates.iter().any(|candidate| glob_match(&normalized, candidate))
	})
}

fn matches_any_exact_pattern(file_path: &str, patterns: &[&str], base_dir: &str) -> bool {
	let file_posix = file_path.replace('\\', "/");
	let name = Path::new(file_path)
		.file_name()
		.map(|name| name.to_string_lossy().into_owned())
		.unwrap_or_default();
	let relative = relative_posix(base_dir, file_path);
	let mut values = vec![file_posix];
	if let Some(relative) = relative {
		values.push(relative);
	}
	if name == "SKILL.md"
		&& let Some(parent) = Path::new(file_path).parent()
	{
		if let Some(parent_relative) = relative_posix(base_dir, &parent.to_string_lossy()) {
			values.push(parent_relative);
		}
		values.push(parent.to_string_lossy().replace('\\', "/"));
	}
	patterns.iter().any(|pattern| {
		let normalized = normalize_exact_pattern(pattern);
		values.iter().any(|value| value == &normalized)
	})
}

fn is_enabled_by_overrides(file_path: &str, entries: &[String], base_dir: &str) -> bool {
	let overrides: Vec<&String> = entries.iter().filter(|entry| is_override_pattern(entry)).collect();
	let excludes: Vec<&str> = overrides
		.iter()
		.filter(|entry| entry.starts_with('!'))
		.map(|entry| &entry[1..])
		.collect();
	let force_includes: Vec<&str> = overrides
		.iter()
		.filter(|entry| entry.starts_with('+'))
		.map(|entry| &entry[1..])
		.collect();
	let force_excludes: Vec<&str> = overrides
		.iter()
		.filter(|entry| entry.starts_with('-'))
		.map(|entry| &entry[1..])
		.collect();
	let mut enabled = true;
	if !excludes.is_empty() && matches_any_pattern(file_path, &excludes, base_dir) {
		enabled = false;
	}
	if !force_includes.is_empty() && matches_any_exact_pattern(file_path, &force_includes, base_dir) {
		enabled = true;
	}
	if !force_excludes.is_empty() && matches_any_exact_pattern(file_path, &force_excludes, base_dir) {
		enabled = false;
	}
	enabled
}

fn apply_patterns(all_files: &[String], patterns: &[String], base_dir: &str) -> HashSet<String> {
	let mut includes = Vec::new();
	let mut excludes = Vec::new();
	let mut force_includes = Vec::new();
	let mut force_excludes = Vec::new();
	for pattern in patterns {
		if let Some(value) = pattern.strip_prefix('+') {
			force_includes.push(value);
		} else if let Some(value) = pattern.strip_prefix('-') {
			force_excludes.push(value);
		} else if let Some(value) = pattern.strip_prefix('!') {
			excludes.push(value);
		} else {
			includes.push(pattern.as_str());
		}
	}
	let mut result: Vec<String> = if includes.is_empty() {
		all_files.to_vec()
	} else {
		all_files
			.iter()
			.filter(|file| matches_any_pattern(file, &includes, base_dir))
			.cloned()
			.collect()
	};
	if !excludes.is_empty() {
		result.retain(|file| !matches_any_pattern(file, &excludes, base_dir));
	}
	if !force_includes.is_empty() {
		for file in all_files {
			if !result.contains(file) && matches_any_exact_pattern(file, &force_includes, base_dir) {
				result.push(file.clone());
			}
		}
	}
	if !force_excludes.is_empty() {
		result.retain(|file| !matches_any_exact_pattern(file, &force_excludes, base_dir));
	}
	result.into_iter().collect()
}

fn collect_skill_entries(
	dir: &Path,
	mode: SkillDiscoveryMode,
	parent_ignores: &ResourceIgnoreStack,
	root: &Path,
) -> Vec<String> {
	if !dir.exists() {
		return Vec::new();
	}
	let ignores = parent_ignores.for_dir(dir);
	let Ok(entries) = fs::read_dir(dir) else {
		return Vec::new();
	};
	let mut paths: Vec<PathBuf> = entries.flatten().map(|entry| entry.path()).collect();
	paths.sort();
	for path in &paths {
		if path.file_name().is_some_and(|name| name == "SKILL.md") && path.is_file() && !ignores.is_ignored(path, false)
		{
			return vec![path.to_string_lossy().into_owned()];
		}
	}
	let mut results = Vec::new();
	for path in paths {
		let Some(name) = path.file_name().and_then(|name| name.to_str()) else {
			continue;
		};
		if name.starts_with('.') || name == "node_modules" {
			continue;
		}
		if path.is_dir() {
			if ignores.is_ignored(&path, true) {
				continue;
			}
			results.extend(collect_skill_entries(&path, mode, &ignores, root));
			continue;
		}
		if path.is_file()
			&& name.ends_with(".md")
			&& !ignores.is_ignored(&path, false)
			&& ((mode == SkillDiscoveryMode::Pi && dir == root) || (mode == SkillDiscoveryMode::Agents && dir != root))
		{
			results.push(path.to_string_lossy().into_owned());
		}
	}
	results
}

fn collect_auto_skill_entries(dir: &Path, mode: SkillDiscoveryMode) -> Vec<String> {
	collect_skill_entries(dir, mode, &ResourceIgnoreStack::default(), dir)
}

fn collect_files_recursive(dir: &Path, suffix: &str, parent_ignores: &ResourceIgnoreStack) -> Vec<String> {
	if !dir.exists() {
		return Vec::new();
	}
	let ignores = parent_ignores.for_dir(dir);
	let Ok(entries) = fs::read_dir(dir) else {
		return Vec::new();
	};
	let mut paths: Vec<PathBuf> = entries.flatten().map(|entry| entry.path()).collect();
	paths.sort();
	let mut results = Vec::new();
	for path in paths {
		let Some(name) = path.file_name().and_then(|name| name.to_str()) else {
			continue;
		};
		if name.starts_with('.') || name == "node_modules" {
			continue;
		}
		if path.is_dir() {
			if ignores.is_ignored(&path, true) {
				continue;
			}
			results.extend(collect_files_recursive(&path, suffix, &ignores));
		} else if path.is_file() && name.ends_with(suffix) && !ignores.is_ignored(&path, false) {
			results.push(path.to_string_lossy().into_owned());
		}
	}
	results
}

fn collect_auto_files(dir: &Path, suffix: &str) -> Vec<String> {
	if !dir.exists() {
		return Vec::new();
	}
	let ignores = ResourceIgnoreStack::default().for_dir(dir);
	let Ok(entries) = fs::read_dir(dir) else {
		return Vec::new();
	};
	let mut paths: Vec<PathBuf> = entries.flatten().map(|entry| entry.path()).collect();
	paths.sort();
	let mut results = Vec::new();
	for path in paths {
		let Some(name) = path.file_name().and_then(|name| name.to_str()) else {
			continue;
		};
		if name.starts_with('.') || name == "node_modules" {
			continue;
		}
		if path.is_file() && name.ends_with(suffix) && !ignores.is_ignored(&path, false) {
			results.push(path.to_string_lossy().into_owned());
		}
	}
	results
}

fn find_git_repo_root(start_dir: &str) -> Option<String> {
	let mut dir = PathBuf::from(start_dir);
	loop {
		if dir.join(".git").exists() {
			return Some(dir.to_string_lossy().into_owned());
		}
		let parent = dir.parent()?.to_path_buf();
		if parent == dir {
			return None;
		}
		dir = parent;
	}
}

fn collect_ancestor_agents_skill_dirs(start_dir: &str) -> Vec<String> {
	let resolved = resolve_path(start_dir, start_dir, &PathInputOptions::default());
	let git_root = find_git_repo_root(&resolved);
	let mut dirs = Vec::new();
	let mut dir = PathBuf::from(&resolved);
	loop {
		dirs.push(dir.join(".agents").join("skills").to_string_lossy().into_owned());
		if git_root.as_deref() == Some(dir.to_string_lossy().as_ref()) {
			break;
		}
		let Some(parent) = dir.parent().map(Path::to_path_buf) else {
			break;
		};
		if parent == dir {
			break;
		}
		dir = parent;
	}
	dirs
}

fn collect_files_from_paths(paths: &[String], kind: ResourceKind, base_dir: &str) -> Vec<String> {
	let mut files = Vec::new();
	for entry in paths {
		let resolved = resolve_path(
			entry,
			base_dir,
			&PathInputOptions {
				trim: true,
				..PathInputOptions::default()
			},
		);
		let path = Path::new(&resolved);
		if !path.exists() {
			continue;
		}
		if path.is_file() {
			files.push(resolved);
		} else if path.is_dir() {
			let entries = match kind {
				ResourceKind::Skills => collect_auto_skill_entries(path, SkillDiscoveryMode::Pi),
				ResourceKind::Prompts => collect_files_recursive(path, ".md", &ResourceIgnoreStack::default()),
				ResourceKind::Themes => collect_files_recursive(path, ".json", &ResourceIgnoreStack::default()),
			};
			files.extend(entries);
		}
	}
	files
}

fn add_resolved_resource(accumulator: &mut Vec<ResolvedResourceEntry>, path: String, enabled: bool, rank: u8) {
	if accumulator.iter().any(|entry| entry.path == path) {
		return;
	}
	accumulator.push(ResolvedResourceEntry { path, enabled, rank });
}

fn resolve_local_resource_entries(
	kind: ResourceKind,
	entries: &[String],
	rank: u8,
	base_dir: &str,
	accumulator: &mut Vec<ResolvedResourceEntry>,
) {
	let mut plain = Vec::new();
	let mut patterns = Vec::new();
	for entry in entries {
		if is_override_pattern(entry) {
			patterns.push(entry.clone());
		} else {
			plain.push(entry.clone());
		}
	}
	let all_files = collect_files_from_paths(&plain, kind, base_dir);
	let enabled = apply_patterns(&all_files, &patterns, base_dir);
	for file in all_files {
		let is_enabled = enabled.contains(&file);
		add_resolved_resource(accumulator, file, is_enabled, rank);
	}
}

fn resolve_resource_entries(
	cwd: &str,
	agent_dir: &str,
	settings_manager: &Arc<Mutex<SettingsManager>>,
	kind: ResourceKind,
) -> Vec<ResolvedResourceEntry> {
	let (global_settings, project_settings, project_trusted) = {
		let guard = settings_manager.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
		(
			guard.get_global_settings(),
			guard.get_project_settings(),
			guard.is_project_trusted(),
		)
	};
	let key = kind.setting_key();
	let global_entries = resource_entries(&global_settings, key);
	let project_entries = resource_entries(&project_settings, key);
	let global_base = agent_dir.to_string();
	let project_base = Path::new(cwd).join(CONFIG_DIR_NAME).to_string_lossy().into_owned();
	let mut accumulator = Vec::new();
	resolve_local_resource_entries(kind, &project_entries, 0, &project_base, &mut accumulator);
	resolve_local_resource_entries(kind, &global_entries, 2, &global_base, &mut accumulator);

	let home = home_dir();
	let user_agents_skills = Path::new(&home).join(".agents").join("skills");
	let user_agents_skills_string = user_agents_skills.to_string_lossy().into_owned();
	let user_agents_base = Path::new(&home).join(".agents").to_string_lossy().into_owned();
	match kind {
		ResourceKind::Skills => {
			if project_trusted {
				let project_dir = Path::new(&project_base).join("skills");
				for path in collect_auto_skill_entries(&project_dir, SkillDiscoveryMode::Pi) {
					let enabled = is_enabled_by_overrides(&path, &project_entries, &project_base);
					add_resolved_resource(&mut accumulator, path, enabled, 1);
				}
				for agents_dir in collect_ancestor_agents_skill_dirs(cwd) {
					if paths_equal(&agents_dir, &user_agents_skills_string) {
						continue;
					}
					let base = Path::new(&agents_dir)
						.parent()
						.map(|parent| parent.to_string_lossy().into_owned())
						.unwrap_or_default();
					for path in collect_auto_skill_entries(Path::new(&agents_dir), SkillDiscoveryMode::Agents) {
						let enabled = is_enabled_by_overrides(&path, &project_entries, &base);
						add_resolved_resource(&mut accumulator, path, enabled, 1);
					}
				}
			}
			let user_dir = Path::new(&global_base).join("skills");
			for path in collect_auto_skill_entries(&user_dir, SkillDiscoveryMode::Pi) {
				let enabled = is_enabled_by_overrides(&path, &global_entries, &global_base);
				add_resolved_resource(&mut accumulator, path, enabled, 3);
			}
			for path in collect_auto_skill_entries(&user_agents_skills, SkillDiscoveryMode::Agents) {
				let enabled = is_enabled_by_overrides(&path, &global_entries, &user_agents_base);
				add_resolved_resource(&mut accumulator, path, enabled, 3);
			}
		}
		ResourceKind::Prompts => {
			if project_trusted {
				let project_dir = Path::new(&project_base).join("prompts");
				for path in collect_auto_files(&project_dir, ".md") {
					let enabled = is_enabled_by_overrides(&path, &project_entries, &project_base);
					add_resolved_resource(&mut accumulator, path, enabled, 1);
				}
			}
			let user_dir = Path::new(&global_base).join("prompts");
			for path in collect_auto_files(&user_dir, ".md") {
				let enabled = is_enabled_by_overrides(&path, &global_entries, &global_base);
				add_resolved_resource(&mut accumulator, path, enabled, 3);
			}
		}
		ResourceKind::Themes => {
			if project_trusted {
				let project_dir = Path::new(&project_base).join("themes");
				for path in collect_auto_files(&project_dir, ".json") {
					let enabled = is_enabled_by_overrides(&path, &project_entries, &project_base);
					add_resolved_resource(&mut accumulator, path, enabled, 1);
				}
			}
			let user_dir = Path::new(&global_base).join("themes");
			for path in collect_auto_files(&user_dir, ".json") {
				let enabled = is_enabled_by_overrides(&path, &global_entries, &global_base);
				add_resolved_resource(&mut accumulator, path, enabled, 3);
			}
		}
	}
	accumulator.sort_by_key(|entry| entry.rank);
	let mut seen = HashSet::new();
	accumulator.retain(|entry| seen.insert(get_resource_path_key(&entry.path)));
	accumulator
}

pub struct DefaultResourceLoader {
	cwd: String,
	agent_dir: String,
	settings_manager: Arc<Mutex<SettingsManager>>,
	event_bus: EventBus,
	additional_skill_paths: Vec<String>,
	additional_prompt_template_paths: Vec<String>,
	additional_theme_paths: Vec<String>,
	discovered_skill_paths: Vec<String>,
	discovered_prompt_paths: Vec<String>,
	discovered_theme_paths: Vec<String>,
	no_skills: bool,
	no_prompt_templates: bool,
	no_themes: bool,
	no_context_files: bool,
	system_prompt_source: Option<String>,
	append_system_prompt_source: Option<Vec<String>>,
	skills_override: Option<SkillsOverride>,
	prompts_override: Option<PromptsOverride>,
	themes_override: Option<ThemesOverride>,
	agents_files_override: Option<AgentsFilesOverride>,
	system_prompt_override: Option<SystemPromptOverride>,
	append_system_prompt_override: Option<AppendSystemPromptOverride>,
	extension_paths: Vec<String>,
	no_extensions: bool,
	extensions_result: crate::core::extensions::LoadExtensionsResult,
	skills_result: LoadSkillsResult,
	prompts_result: ResourcePrompts,
	themes_result: ResourceThemes,
	agents_files: Vec<ContextFile>,
	system_prompt: Option<String>,
	system_prompt_source_path: Option<String>,
	append_system_prompt: Vec<String>,
	append_system_prompt_source_paths: Vec<String>,
	loaded: bool,
}

impl DefaultResourceLoader {
	pub fn new(options: DefaultResourceLoaderOptions) -> Self {
		let cwd = resolve_path(&options.cwd, &options.cwd, &PathInputOptions::default());
		let agent_dir = resolve_path(&options.agent_dir, &options.agent_dir, &PathInputOptions::default());
		let settings_manager = options
			.settings_manager
			.unwrap_or_else(|| Arc::new(Mutex::new(SettingsManager::create(&cwd, &agent_dir, true))));
		Self {
			cwd,
			agent_dir,
			settings_manager,
			event_bus: options.event_bus.unwrap_or_default(),
			additional_skill_paths: options.additional_skill_paths,
			additional_prompt_template_paths: options.additional_prompt_template_paths,
			additional_theme_paths: options.additional_theme_paths,
			discovered_skill_paths: Vec::new(),
			discovered_prompt_paths: Vec::new(),
			discovered_theme_paths: Vec::new(),
			no_skills: options.no_skills,
			no_prompt_templates: options.no_prompt_templates,
			no_themes: options.no_themes,
			no_context_files: options.no_context_files,
			system_prompt_source: options.system_prompt,
			append_system_prompt_source: options.append_system_prompt,
			skills_override: options.skills_override,
			prompts_override: options.prompts_override,
			themes_override: options.themes_override,
			agents_files_override: options.agents_files_override,
			system_prompt_override: options.system_prompt_override,
			append_system_prompt_override: options.append_system_prompt_override,
			extension_paths: options.extension_paths,
			no_extensions: options.no_extensions,
			extensions_result: crate::core::extensions::LoadExtensionsResult::default(),
			skills_result: LoadSkillsResult::default(),
			prompts_result: ResourcePrompts::default(),
			themes_result: ResourceThemes::default(),
			agents_files: Vec::new(),
			system_prompt: None,
			system_prompt_source_path: None,
			append_system_prompt: Vec::new(),
			append_system_prompt_source_paths: Vec::new(),
			loaded: false,
		}
	}

	pub fn cwd(&self) -> &str {
		&self.cwd
	}

	pub fn agent_dir(&self) -> &str {
		&self.agent_dir
	}

	pub fn settings_manager(&self) -> Arc<Mutex<SettingsManager>> {
		Arc::clone(&self.settings_manager)
	}

	pub fn event_bus(&self) -> &EventBus {
		&self.event_bus
	}

	pub fn get_skills(&self) -> LoadSkillsResult {
		self.skills_result.clone()
	}

	pub fn get_prompts(&self) -> ResourcePrompts {
		self.prompts_result.clone()
	}

	pub fn get_themes(&self) -> ResourceThemes {
		self.themes_result.clone()
	}

	pub fn get_agents_files(&self) -> Vec<ContextFile> {
		self.agents_files.clone()
	}

	pub fn get_system_prompt(&self) -> Option<String> {
		self.system_prompt.clone()
	}

	pub fn get_system_prompt_source(&self) -> Option<SourcePath> {
		self.system_prompt_source_path.clone().map(|path| SourcePath { path })
	}

	pub fn get_append_system_prompt(&self) -> Vec<String> {
		self.append_system_prompt.clone()
	}

	pub fn get_append_system_prompt_sources(&self) -> Vec<SourcePath> {
		self.append_system_prompt_source_paths
			.iter()
			.map(|path| SourcePath { path: path.clone() })
			.collect()
	}

	pub fn is_loaded(&self) -> bool {
		self.loaded
	}

	pub async fn reload(&mut self) {
		self.reload_sync();
	}

	/// Synchronous reload for callers already holding a `Mutex` guard.
	pub fn reload_sync(&mut self) {
		self.settings_manager
			.lock()
			.unwrap_or_else(|poisoned| poisoned.into_inner())
			.reload();
		self.reload_skills();
		self.reload_prompts();
		self.reload_themes();
		self.reload_context_files();
		self.reload_system_prompts();
		self.reload_extensions();
		self.loaded = true;
	}

	fn reload_extensions(&mut self) {
		let (global_entries, project_entries, project_trusted) = {
			let manager = self
				.settings_manager
				.lock()
				.unwrap_or_else(|poisoned| poisoned.into_inner());
			let entries = |settings: &Value| {
				settings
					.get("extensions")
					.and_then(Value::as_array)
					.map(|items| {
						items
							.iter()
							.filter_map(Value::as_str)
							.map(str::to_string)
							.collect::<Vec<_>>()
					})
					.unwrap_or_default()
			};
			(
				entries(&manager.get_global_settings()),
				entries(&manager.get_project_settings()),
				manager.is_project_trusted(),
			)
		};
		self.extensions_result =
			crate::core::extensions::load_extensions(crate::core::extensions::ExtensionLoadOptions {
				cwd: self.cwd.clone(),
				agent_dir: self.agent_dir.clone(),
				extension_paths: self.extension_paths.clone(),
				no_extensions: self.no_extensions,
				project_trusted,
				global_extension_entries: global_entries,
				project_extension_entries: project_entries,
			});
	}

	pub fn get_extensions(&self) -> crate::core::extensions::LoadExtensionsResult {
		self.extensions_result.clone()
	}

	pub fn extension_runner(&self) -> Option<std::sync::Arc<crate::core::extensions::ExtensionRunner>> {
		self.extensions_result.runtime.clone()
	}

	pub fn apply_discovered_resource_paths(&mut self, resources: &crate::core::extensions::DiscoveredResources) {
		self.discovered_skill_paths = resources.skill_paths.clone();
		self.discovered_prompt_paths = resources.prompt_paths.clone();
		self.discovered_theme_paths = resources.theme_paths.clone();
		self.reload_skills();
		self.reload_prompts();
		self.reload_themes();
	}

	fn enabled_resource_paths(&self, kind: ResourceKind) -> Vec<String> {
		resolve_resource_entries(&self.cwd, &self.agent_dir, &self.settings_manager, kind)
			.into_iter()
			.filter(|entry| entry.enabled)
			.map(|entry| entry.path)
			.collect()
	}

	fn reload_skills(&mut self) {
		let mut combined = if self.no_skills {
			Vec::new()
		} else {
			self.enabled_resource_paths(ResourceKind::Skills)
		};
		combined.extend(self.additional_skill_paths.clone());
		combined.extend(self.discovered_skill_paths.clone());
		let skill_paths = self.merge_paths(&combined);
		let mut result = if self.no_skills && skill_paths.is_empty() {
			LoadSkillsResult::default()
		} else {
			load_skills(LoadSkillsOptions {
				cwd: self.cwd.clone(),
				agent_dir: self.agent_dir.clone(),
				skill_paths,
				include_defaults: false,
			})
		};
		if let Some(override_fn) = &self.skills_override {
			result = override_fn(result);
		}
		self.skills_result = result;
	}

	fn reload_prompts(&mut self) {
		let mut combined = if self.no_prompt_templates {
			Vec::new()
		} else {
			self.enabled_resource_paths(ResourceKind::Prompts)
		};
		combined.extend(self.additional_prompt_template_paths.clone());
		combined.extend(self.discovered_prompt_paths.clone());
		let prompt_paths = self.merge_paths(&combined);
		let mut result = if self.no_prompt_templates && prompt_paths.is_empty() {
			ResourcePrompts::default()
		} else {
			let loaded = load_prompt_templates(LoadPromptTemplatesOptions {
				cwd: self.cwd.clone(),
				agent_dir: self.agent_dir.clone(),
				prompt_paths,
				include_defaults: false,
			});
			let mut result = ResourcePrompts {
				prompts: Vec::new(),
				diagnostics: loaded.diagnostics,
			};
			let mut winner_paths: HashMap<String, String> = HashMap::new();
			for prompt in loaded.templates {
				if let Some(winner) = winner_paths.get(&prompt.name) {
					result.diagnostics.push(ResourceDiagnostic {
						diagnostic_type: DiagnosticType::Collision,
						message: format!("name \"/{}\" collision", prompt.name),
						path: Some(prompt.file_path.clone()),
						collision: Some(ResourceCollision {
							resource_type: "prompt".to_string(),
							name: prompt.name.clone(),
							winner_path: winner.clone(),
							loser_path: prompt.file_path.clone(),
							winner_source: None,
							loser_source: None,
						}),
					});
					continue;
				}
				winner_paths.insert(prompt.name.clone(), prompt.file_path.clone());
				result.prompts.push(prompt);
			}
			result
		};
		if let Some(override_fn) = &self.prompts_override {
			result = override_fn(result);
		}
		self.prompts_result = result;
	}

	fn theme_color_mode(&self) -> TerminalColorMode {
		let overrides = self
			.settings_manager
			.lock()
			.unwrap_or_else(|poisoned| poisoned.into_inner())
			.get_terminal_capability_overrides();
		match overrides.true_color {
			Some(true) => TerminalColorMode::Truecolor,
			Some(false) => TerminalColorMode::Color256,
			None => get_terminal_color_mode(),
		}
	}

	fn reload_themes(&mut self) {
		let mut combined = if self.no_themes {
			Vec::new()
		} else {
			self.enabled_resource_paths(ResourceKind::Themes)
		};
		combined.extend(self.additional_theme_paths.clone());
		combined.extend(self.discovered_theme_paths.clone());
		let theme_paths = self.merge_paths(&combined);
		let mut diagnostics = Vec::new();
		let mut themes: Vec<Arc<Theme>> = Vec::new();
		if !(self.no_themes && theme_paths.is_empty()) {
			for resolved in theme_paths {
				if !Path::new(&resolved).exists() {
					diagnostics.push(ResourceDiagnostic::warning("theme path does not exist", Some(resolved)));
					continue;
				}
				let path = Path::new(&resolved);
				if path.is_dir() {
					self.load_themes_from_dir(path, &mut themes, &mut diagnostics);
				} else if path.is_file() && resolved.ends_with(".json") {
					self.load_theme_from_file(&resolved, &mut themes, &mut diagnostics);
				} else {
					diagnostics.push(ResourceDiagnostic::warning(
						"theme path is not a json file",
						Some(resolved),
					));
				}
			}
		}
		let mut result = ResourceThemes {
			themes: Vec::new(),
			diagnostics,
		};
		let mut winner_paths: HashMap<String, String> = HashMap::new();
		for theme in themes {
			let name = theme.name.clone().unwrap_or_else(|| "unnamed".to_string());
			let source_path = theme.source_path.clone().unwrap_or_else(|| "<builtin>".to_string());
			if let Some(winner) = winner_paths.get(&name) {
				result
					.diagnostics
					.push(ResourceDiagnostic::collision(ResourceCollision {
						resource_type: "theme".to_string(),
						name,
						winner_path: winner.clone(),
						loser_path: source_path,
						winner_source: None,
						loser_source: None,
					}));
				continue;
			}
			winner_paths.insert(name, source_path);
			result.themes.push(theme);
		}
		if let Some(override_fn) = &self.themes_override {
			result = override_fn(result);
		}
		self.themes_result = result;
	}

	fn load_themes_from_dir(
		&self,
		dir: &Path,
		themes: &mut Vec<Arc<Theme>>,
		diagnostics: &mut Vec<ResourceDiagnostic>,
	) {
		if !dir.exists() {
			return;
		}
		let entries = match fs::read_dir(dir) {
			Ok(entries) => entries,
			Err(error) => {
				diagnostics.push(ResourceDiagnostic::warning(
					error.to_string(),
					Some(dir.to_string_lossy().into_owned()),
				));
				return;
			}
		};
		let mut paths: Vec<PathBuf> = entries.flatten().map(|entry| entry.path()).collect();
		paths.sort();
		for path in paths {
			let is_file = fs::metadata(&path).map(|metadata| metadata.is_file()).unwrap_or(false);
			if !is_file || !path.to_string_lossy().ends_with(".json") {
				continue;
			}
			self.load_theme_from_file(&path.to_string_lossy(), themes, diagnostics);
		}
	}

	fn load_theme_from_file(
		&self,
		file_path: &str,
		themes: &mut Vec<Arc<Theme>>,
		diagnostics: &mut Vec<ResourceDiagnostic>,
	) {
		match load_theme_from_path(file_path, Some(self.theme_color_mode())) {
			Ok(theme) => {
				if let Ok(mut guard) = theme.source_info.lock() {
					*guard = Some(self.default_source_info_for_path(file_path));
				}
				themes.push(Arc::new(theme));
			}
			Err(message) => diagnostics.push(ResourceDiagnostic::warning(message, Some(file_path.to_string()))),
		}
	}

	fn reload_context_files(&mut self) {
		let mut files = if self.no_context_files {
			Vec::new()
		} else {
			load_project_context_files(&self.cwd, &self.agent_dir)
		};
		if let Some(override_fn) = &self.agents_files_override {
			files = override_fn(files);
		}
		self.agents_files = files;
	}

	fn reload_system_prompts(&mut self) {
		let source = self
			.system_prompt_source
			.clone()
			.or_else(|| self.discover_system_prompt_file());
		let base = resolve_prompt_input(source.as_deref(), "system prompt");
		self.system_prompt_source_path = source
			.as_deref()
			.filter(|path| Path::new(path).exists())
			.map(|path| resolve_path(path, &self.cwd, &PathInputOptions::default()));
		self.system_prompt = if let Some(override_fn) = &self.system_prompt_override {
			override_fn(base)
		} else {
			base
		};

		let mut append_sources = self.append_system_prompt_source.clone();
		if append_sources.is_none() {
			append_sources = self.discover_append_system_prompt_file().map(|path| vec![path]);
		}
		let append_sources = append_sources.unwrap_or_default();
		let base_append: Vec<String> = append_sources
			.iter()
			.filter_map(|source| resolve_prompt_input(Some(source.as_str()), "append system prompt"))
			.collect();
		self.append_system_prompt_source_paths = append_sources
			.iter()
			.filter(|source| Path::new(source.as_str()).exists())
			.map(|source| resolve_path(source, &self.cwd, &PathInputOptions::default()))
			.collect();
		self.append_system_prompt = if let Some(override_fn) = &self.append_system_prompt_override {
			override_fn(base_append)
		} else {
			base_append
		};
	}

	fn discover_system_prompt_file(&self) -> Option<String> {
		let project_path = Path::new(&self.cwd).join(CONFIG_DIR_NAME).join("SYSTEM.md");
		if self
			.settings_manager
			.lock()
			.unwrap_or_else(|poisoned| poisoned.into_inner())
			.is_project_trusted()
			&& project_path.exists()
		{
			return Some(project_path.to_string_lossy().into_owned());
		}
		let global_path = Path::new(&self.agent_dir).join("SYSTEM.md");
		global_path.exists().then(|| global_path.to_string_lossy().into_owned())
	}

	fn discover_append_system_prompt_file(&self) -> Option<String> {
		let project_path = Path::new(&self.cwd).join(CONFIG_DIR_NAME).join("APPEND_SYSTEM.md");
		if self
			.settings_manager
			.lock()
			.unwrap_or_else(|poisoned| poisoned.into_inner())
			.is_project_trusted()
			&& project_path.exists()
		{
			return Some(project_path.to_string_lossy().into_owned());
		}
		let global_path = Path::new(&self.agent_dir).join("APPEND_SYSTEM.md");
		global_path.exists().then(|| global_path.to_string_lossy().into_owned())
	}

	fn merge_paths(&self, paths: &[String]) -> Vec<String> {
		let mut result = Vec::new();
		let mut seen = HashSet::new();
		for path in paths {
			let resolved = self.resolve_resource_path(path);
			let key = get_resource_path_key(&resolved);
			if seen.insert(key) {
				result.push(resolved);
			}
		}
		result
	}

	fn resolve_resource_path(&self, path: &str) -> String {
		if is_synthetic_path(path) {
			return path.to_string();
		}
		let options = PathInputOptions {
			trim: true,
			..PathInputOptions::default()
		};
		resolve_path(path, &self.cwd, &options)
	}

	fn default_source_info_for_path(&self, file_path: &str) -> SourceInfo {
		if let Some(source) = get_synthetic_path_source(file_path) {
			return SourceInfo {
				path: file_path.to_string(),
				source,
				scope: SourceScope::Temporary,
				origin: SourceOrigin::TopLevel,
				base_dir: None,
				changelog_path: None,
			};
		}
		let normalized = resolve_path(file_path, &self.cwd, &PathInputOptions::default());
		let agent_roots = [
			Path::new(&self.agent_dir).join("skills"),
			Path::new(&self.agent_dir).join("prompts"),
			Path::new(&self.agent_dir).join("themes"),
		];
		let project_roots = [
			Path::new(&self.cwd).join(CONFIG_DIR_NAME).join("skills"),
			Path::new(&self.cwd).join(CONFIG_DIR_NAME).join("prompts"),
			Path::new(&self.cwd).join(CONFIG_DIR_NAME).join("themes"),
		];
		for root in agent_roots {
			let root_string = root.to_string_lossy().into_owned();
			if self.is_under_path(&normalized, &root_string) {
				return SourceInfo {
					path: file_path.to_string(),
					source: "local".to_string(),
					scope: SourceScope::User,
					origin: SourceOrigin::TopLevel,
					base_dir: Some(root_string),
					changelog_path: None,
				};
			}
		}
		for root in project_roots {
			let root_string = root.to_string_lossy().into_owned();
			if self.is_under_path(&normalized, &root_string) {
				return SourceInfo {
					path: file_path.to_string(),
					source: "local".to_string(),
					scope: SourceScope::Project,
					origin: SourceOrigin::TopLevel,
					base_dir: Some(root_string),
					changelog_path: None,
				};
			}
		}
		let base_dir = match fs::metadata(&normalized) {
			Ok(metadata) if metadata.is_dir() => normalized.clone(),
			_ => Path::new(&normalized)
				.parent()
				.map(|parent| parent.to_string_lossy().into_owned())
				.unwrap_or_default(),
		};
		SourceInfo {
			path: file_path.to_string(),
			source: "local".to_string(),
			scope: SourceScope::Temporary,
			origin: SourceOrigin::TopLevel,
			base_dir: Some(base_dir),
			changelog_path: None,
		}
	}

	fn is_under_path(&self, target: &str, root: &str) -> bool {
		let normalized_root = resolve_path(root, &self.cwd, &PathInputOptions::default());
		if target == normalized_root {
			return true;
		}
		let prefix = if normalized_root.ends_with('/') {
			normalized_root
		} else {
			format!("{normalized_root}/")
		};
		target.starts_with(&prefix)
	}
}

fn resolve_prompt_input(input: Option<&str>, description: &str) -> Option<String> {
	let input = input.filter(|value| !value.is_empty())?;
	if Path::new(input).exists() {
		match fs::read_to_string(input) {
			Ok(content) => Some(strip_bom(&content).to_string()),
			Err(error) => {
				eprintln!("Warning: Could not read {description} file {input}: {error}");
				Some(input.to_string())
			}
		}
	} else {
		Some(input.to_string())
	}
}

fn load_context_file_from_dir(dir: &Path) -> Option<ContextFile> {
	for filename in CONTEXT_FILE_CANDIDATES {
		let file_path = dir.join(filename);
		if !file_path.exists() {
			continue;
		}
		let metadata = match fs::metadata(&file_path) {
			Ok(metadata) => metadata,
			Err(error) => {
				eprintln!("Warning: Could not read {}: {error}", file_path.display());
				continue;
			}
		};
		if !metadata.is_file() {
			continue;
		}
		match fs::read_to_string(&file_path) {
			Ok(content) => {
				return Some(ContextFile {
					path: file_path.to_string_lossy().into_owned(),
					content: strip_bom(&content).to_string(),
				});
			}
			Err(error) => eprintln!("Warning: Could not read {}: {error}", file_path.display()),
		}
	}
	None
}

fn find_shadowed_context_file(cwd: &str) -> Option<String> {
	let git_paths = find_git_paths(cwd)?;
	let common_git_dir = canonicalize_path(&git_paths.common_git_dir);
	let worktree_root = canonicalize_path(&git_paths.repo_dir);
	let main_repo_root = Path::new(&common_git_dir).parent()?.to_string_lossy().into_owned();
	if !is_path_within(&main_repo_root, &worktree_root) || paths_equal(&worktree_root, &main_repo_root) {
		return None;
	}
	let main_git = canonicalize_path(&Path::new(&main_repo_root).join(".git").to_string_lossy());
	if !paths_equal(&main_git, &common_git_dir) {
		return None;
	}
	let worktree_context = load_context_file_from_dir(Path::new(&worktree_root))?;
	let basename = Path::new(&worktree_context.path)
		.file_name()
		.and_then(|name| name.to_str())
		.unwrap_or("");
	Some(Path::new(&main_repo_root).join(basename).to_string_lossy().into_owned())
}

/// Load global and ancestor project context files (AGENTS.md/CLAUDE.md).
pub fn load_project_context_files(cwd: &str, agent_dir: &str) -> Vec<ContextFile> {
	let resolved_cwd = resolve_path(cwd, cwd, &PathInputOptions::default());
	let resolved_agent_dir = resolve_path(agent_dir, agent_dir, &PathInputOptions::default());
	let mut context_files = Vec::new();
	let mut seen: HashSet<String> = HashSet::new();

	if let Some(global) = load_context_file_from_dir(Path::new(&resolved_agent_dir)) {
		seen.insert(get_resource_path_key(&global.path));
		context_files.push(global);
	}

	let shadowed = find_shadowed_context_file(&resolved_cwd);
	let mut ancestor_files: Vec<ContextFile> = Vec::new();
	let mut current_dir = resolved_cwd.clone();
	loop {
		let context_file = load_context_file_from_dir(Path::new(&current_dir));
		let is_shadowed = shadowed.is_some() && context_file.is_some() && {
			let file = context_file.as_ref().unwrap();
			let file_name = Path::new(&file.path).file_name().unwrap_or_default();
			let path = Path::new(&canonicalize_path(&current_dir)).join(file_name);
			paths_equal(&path.to_string_lossy(), shadowed.as_ref().unwrap())
		};
		if let Some(file) = context_file
			&& !is_shadowed
		{
			let key = get_resource_path_key(&file.path);
			if seen.insert(key) {
				ancestor_files.push(file);
			}
		}
		let Some(parent) = Path::new(&current_dir).parent() else {
			break;
		};
		if parent == Path::new(&current_dir) {
			break;
		}
		current_dir = parent.to_string_lossy().into_owned();
	}
	ancestor_files.reverse();
	context_files.extend(ancestor_files);
	context_files
}

#[cfg(test)]
mod tests {
	use super::*;
	use serde_json::json;
	use std::time::{SystemTime, UNIX_EPOCH};

	fn temp_dir(name: &str) -> PathBuf {
		let nanos = SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_nanos();
		let dir = std::env::temp_dir().join(format!("rusty-resource-loader-{name}-{}-{nanos}", std::process::id()));
		let _ = fs::remove_dir_all(&dir);
		fs::create_dir_all(&dir).unwrap();
		dir
	}

	fn write(path: &Path, content: &str) {
		if let Some(parent) = path.parent() {
			fs::create_dir_all(parent).unwrap();
		}
		fs::write(path, content).unwrap();
	}

	fn settings_manager(value: Value, trusted: bool) -> Arc<Mutex<SettingsManager>> {
		let map = value.as_object().cloned().unwrap_or_default();
		Arc::new(Mutex::new(SettingsManager::in_memory(map, trusted)))
	}

	fn dark_theme(name: &str) -> String {
		let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("src/modes/interactive/theme/dark.json");
		let mut value: Value = serde_json::from_str(&fs::read_to_string(path).unwrap()).unwrap();
		value["name"] = json!(name);
		value["colors"]["userMessageBg"] = json!("#3c3544");
		serde_json::to_string(&value).unwrap()
	}

	#[tokio::test]
	async fn discovers_skills_prompts_context_and_system_prompts() {
		let dir = temp_dir("basic");
		let cwd = dir.join("project");
		let agent_dir = dir.join("agent");
		let skill = cwd.join(".rusty").join("skills").join("demo");
		let prompts = cwd.join(".rusty").join("prompts");
		fs::create_dir_all(&skill).unwrap();
		fs::create_dir_all(&prompts).unwrap();
		fs::create_dir_all(&agent_dir).unwrap();
		fs::write(
			skill.join("SKILL.md"),
			"---\nname: demo\ndescription: test skill\n---\nbody\n",
		)
		.unwrap();
		fs::write(
			prompts.join("review.md"),
			"---\ndescription: Review code\nargument-hint: <file>\n---\nReview $ARGUMENTS\n",
		)
		.unwrap();
		fs::write(cwd.join("AGENTS.md"), "project rules\n").unwrap();
		fs::write(cwd.join(".rusty").join("SYSTEM.md"), "project system\n").unwrap();
		fs::write(agent_dir.join("SYSTEM.md"), "global system\n").unwrap();
		let mut loader = DefaultResourceLoader::new(DefaultResourceLoaderOptions {
			cwd: cwd.to_string_lossy().into_owned(),
			agent_dir: agent_dir.to_string_lossy().into_owned(),
			settings_manager: Some(Arc::new(Mutex::new(SettingsManager::in_memory(
				serde_json::Map::new(),
				true,
			)))),
			..Default::default()
		});
		loader.reload().await;
		assert!(loader.get_skills().skills.iter().any(|skill| skill.name == "demo"));
		assert_eq!(loader.get_prompts().prompts.len(), 1);
		assert_eq!(loader.get_prompts().prompts[0].name, "review");
		assert_eq!(loader.get_system_prompt().as_deref(), Some("project system\n"));
		assert_eq!(loader.get_agents_files().len(), 1);
		assert_eq!(loader.get_agents_files()[0].content, "project rules\n");
		let _ = fs::remove_dir_all(&dir);
	}

	#[tokio::test]
	async fn default_loader_discovers_resources_and_reports_invalid_prompts() {
		let dir = temp_dir("default-discovery");
		let cwd = dir.join("project");
		let agent_dir = dir.join("agent");
		fs::create_dir_all(&cwd).unwrap();
		write(
			&agent_dir.join("skills/test-skill.md"),
			"---\nname: test-skill\ndescription: A test skill\n---\nSkill content here.",
		);
		let browser = agent_dir.join("skills/pi-skills/browser-tools");
		write(
			&browser.join("SKILL.md"),
			"---\nname: browser-tools\ndescription: Browser tools\n---\nSkill content here.",
		);
		write(&browser.join("EFFICIENCY.md"), "No frontmatter here");
		write(
			&agent_dir.join("prompts/valid.md"),
			"---\ndescription: A test prompt\n---\nPrompt content.",
		);
		let invalid_prompt = agent_dir.join("prompts/invalid.md");
		write(
			&invalid_prompt,
			"---\ndescription: Broken: unquoted colon\n---\nDo something.\n",
		);
		write(&agent_dir.join("prompts/plain.md"), "Valid prompt content.");
		let mut loader = DefaultResourceLoader::new(DefaultResourceLoaderOptions {
			cwd: cwd.to_string_lossy().into_owned(),
			agent_dir: agent_dir.to_string_lossy().into_owned(),
			..Default::default()
		});
		loader.reload().await;
		let skills = loader.get_skills();
		assert!(skills.skills.iter().any(|skill| skill.name == "test-skill"));
		assert!(skills.skills.iter().any(|skill| skill.name == "browser-tools"));
		assert!(
			skills.diagnostics.iter().all(|diagnostic| !diagnostic
				.path
				.as_deref()
				.unwrap_or("")
				.ends_with("EFFICIENCY.md"))
		);
		let prompts = loader.get_prompts();
		assert!(prompts.prompts.iter().any(|prompt| prompt.name == "valid"));
		assert!(prompts.prompts.iter().any(|prompt| prompt.name == "plain"));
		assert!(!prompts.prompts.iter().any(|prompt| prompt.name == "invalid"));
		assert!(prompts.diagnostics.iter().any(|diagnostic| {
			diagnostic.diagnostic_type == DiagnosticType::Warning
				&& diagnostic.path.as_deref() == Some(invalid_prompt.to_string_lossy().as_ref())
				&& diagnostic.message.contains("line 1, column 14")
		}));
		let _ = fs::remove_dir_all(&dir);
	}

	#[tokio::test]
	async fn project_resources_override_user_collisions() {
		let dir = temp_dir("collisions");
		let cwd = dir.join("project");
		let agent_dir = dir.join("agent");
		fs::create_dir_all(&cwd).unwrap();
		let user_prompt = agent_dir.join("prompts/commit.md");
		let project_prompt = cwd.join(".rusty/prompts/commit.md");
		write(&user_prompt, "User prompt");
		write(&project_prompt, "Project prompt");
		let user_skill = agent_dir.join("skills/collision-skill/SKILL.md");
		let project_skill = cwd.join(".rusty/skills/collision-skill/SKILL.md");
		write(
			&user_skill,
			"---\nname: collision-skill\ndescription: user\n---\nUser skill",
		);
		write(
			&project_skill,
			"---\nname: collision-skill\ndescription: project\n---\nProject skill",
		);
		let theme = dark_theme("collision-theme");
		let user_theme = agent_dir.join("themes/collision.json");
		let project_theme = cwd.join(".rusty/themes/collision.json");
		write(&user_theme, &theme);
		write(&project_theme, &theme);
		let mut loader = DefaultResourceLoader::new(DefaultResourceLoaderOptions {
			cwd: cwd.to_string_lossy().into_owned(),
			agent_dir: agent_dir.to_string_lossy().into_owned(),
			..Default::default()
		});
		loader.reload().await;
		let prompt = loader
			.get_prompts()
			.prompts
			.into_iter()
			.find(|prompt| prompt.name == "commit")
			.unwrap();
		assert_eq!(prompt.file_path, project_prompt.to_string_lossy());
		let skill = loader
			.get_skills()
			.skills
			.into_iter()
			.find(|skill| skill.name == "collision-skill")
			.unwrap();
		assert_eq!(skill.file_path, project_skill.to_string_lossy());
		let loaded_theme = loader
			.get_themes()
			.themes
			.into_iter()
			.find(|theme| theme.name.as_deref() == Some("collision-theme"))
			.unwrap();
		assert_eq!(
			loaded_theme.source_path.as_deref(),
			Some(project_theme.to_string_lossy().as_ref())
		);
		let _ = fs::remove_dir_all(&dir);
	}

	#[tokio::test]
	async fn negative_settings_overrides_disable_auto_resources() {
		let dir = temp_dir("overrides");
		let cwd = dir.join("project");
		let agent_dir = dir.join("agent");
		fs::create_dir_all(&cwd).unwrap();
		let settings = settings_manager(
			json!({
				"skills": ["-skills/skip-skill"],
				"prompts": ["-prompts/skip.md"],
				"themes": ["-themes/skip.json"]
			}),
			true,
		);
		write(
			&agent_dir.join("skills/skip-skill/SKILL.md"),
			"---\nname: skip-skill\ndescription: Skip me\n---\nContent",
		);
		write(&agent_dir.join("prompts/skip.md"), "Skip prompt");
		write(&agent_dir.join("themes/skip.json"), &dark_theme("skip-theme"));
		let mut loader = DefaultResourceLoader::new(DefaultResourceLoaderOptions {
			cwd: cwd.to_string_lossy().into_owned(),
			agent_dir: agent_dir.to_string_lossy().into_owned(),
			settings_manager: Some(settings),
			..Default::default()
		});
		loader.reload().await;
		assert!(
			!loader
				.get_skills()
				.skills
				.iter()
				.any(|skill| skill.name == "skip-skill")
		);
		assert!(!loader.get_prompts().prompts.iter().any(|prompt| prompt.name == "skip"));
		assert!(
			!loader
				.get_themes()
				.themes
				.iter()
				.any(|theme| theme.name.as_deref() == Some("skip-theme"))
		);
		let _ = fs::remove_dir_all(&dir);
	}

	#[tokio::test]
	async fn no_skills_additional_paths_and_overrides_apply() {
		let dir = temp_dir("no-skills");
		let cwd = dir.join("project");
		let agent_dir = dir.join("agent");
		write(
			&agent_dir.join("skills/test-skill.md"),
			"---\nname: test-skill\ndescription: A test skill\n---\nContent",
		);
		let mut loader = DefaultResourceLoader::new(DefaultResourceLoaderOptions {
			cwd: cwd.to_string_lossy().into_owned(),
			agent_dir: agent_dir.to_string_lossy().into_owned(),
			no_skills: true,
			..Default::default()
		});
		loader.reload().await;
		assert!(loader.get_skills().skills.is_empty());

		let custom_dir = dir.join("custom-skills");
		write(
			&custom_dir.join("custom.md"),
			"---\nname: custom\ndescription: Custom skill\n---\nContent",
		);
		let mut loader = DefaultResourceLoader::new(DefaultResourceLoaderOptions {
			cwd: cwd.to_string_lossy().into_owned(),
			agent_dir: agent_dir.to_string_lossy().into_owned(),
			no_skills: true,
			additional_skill_paths: vec![custom_dir.to_string_lossy().into_owned()],
			..Default::default()
		});
		loader.reload().await;
		assert!(loader.get_skills().skills.iter().any(|skill| skill.name == "custom"));

		let injected = crate::core::skills::Skill {
			name: "injected".into(),
			description: "Injected skill".into(),
			file_path: "/fake/path".into(),
			base_dir: "/fake".into(),
			source_info: crate::core::source_info::create_synthetic_source_info(
				"/fake/path",
				crate::core::source_info::SyntheticSourceInfoOptions {
					source: "custom".into(),
					scope: None,
					origin: None,
					base_dir: None,
					changelog_path: None,
				},
			),
			disable_model_invocation: false,
		};
		let mut loader = DefaultResourceLoader::new(DefaultResourceLoaderOptions {
			cwd: cwd.to_string_lossy().into_owned(),
			agent_dir: agent_dir.to_string_lossy().into_owned(),
			skills_override: Some(Arc::new(move |_result| LoadSkillsResult {
				skills: vec![injected.clone()],
				diagnostics: Vec::new(),
			})),
			..Default::default()
		});
		loader.reload().await;
		assert_eq!(loader.get_skills().skills.len(), 1);
		assert_eq!(loader.get_skills().skills[0].name, "injected");

		let mut loader = DefaultResourceLoader::new(DefaultResourceLoaderOptions {
			cwd: cwd.to_string_lossy().into_owned(),
			agent_dir: agent_dir.to_string_lossy().into_owned(),
			system_prompt_override: Some(Arc::new(|_| Some("Custom system prompt".to_string()))),
			..Default::default()
		});
		loader.reload().await;
		assert_eq!(loader.get_system_prompt().as_deref(), Some("Custom system prompt"));
		let _ = fs::remove_dir_all(&dir);
	}

	#[tokio::test]
	async fn context_files_layer_ancestors_and_skip_directories() {
		let dir = temp_dir("context");
		let cwd = dir.join("project");
		let nested = cwd.join("service");
		let agent_dir = dir.join("agent");
		fs::create_dir_all(&nested).unwrap();
		write(&agent_dir.join("AGENTS.md"), "global instructions");
		write(&agent_dir.join("AGENTS.override.md"), "global override");
		write(&cwd.join("AGENTS.md"), "project instructions");
		write(&nested.join("AGENTS.md"), "service instructions");
		write(&nested.join("AGENTS.override.md"), "service override");
		let mut loader = DefaultResourceLoader::new(DefaultResourceLoaderOptions {
			cwd: nested.to_string_lossy().into_owned(),
			agent_dir: agent_dir.to_string_lossy().into_owned(),
			..Default::default()
		});
		loader.reload().await;
		let files = loader.get_agents_files();
		let contents: Vec<&str> = files.iter().map(|file| file.content.as_str()).collect();
		assert_eq!(
			contents,
			vec!["global override", "project instructions", "service override"]
		);
		assert_eq!(files[0].path, agent_dir.join("AGENTS.override.md").to_string_lossy());

		let dir = temp_dir("context-directories");
		let cwd = dir.join("project");
		let agent_dir = dir.join("agent");
		fs::create_dir_all(cwd.join("AGENTS.override.md")).unwrap();
		fs::create_dir_all(cwd.join("AGENTS.md")).unwrap();
		write(&cwd.join("CLAUDE.md"), "Fallback instructions");
		fs::create_dir_all(&agent_dir).unwrap();
		let mut loader = DefaultResourceLoader::new(DefaultResourceLoaderOptions {
			cwd: cwd.to_string_lossy().into_owned(),
			agent_dir: agent_dir.to_string_lossy().into_owned(),
			..Default::default()
		});
		loader.reload().await;
		assert!(
			loader
				.get_agents_files()
				.iter()
				.any(|file| { file.path.ends_with("CLAUDE.md") && file.content == "Fallback instructions" })
		);

		let mut loader = DefaultResourceLoader::new(DefaultResourceLoaderOptions {
			cwd: cwd.to_string_lossy().into_owned(),
			agent_dir: agent_dir.to_string_lossy().into_owned(),
			no_context_files: true,
			..Default::default()
		});
		loader.reload().await;
		assert!(loader.get_agents_files().is_empty());
		let _ = fs::remove_dir_all(&dir);
	}

	#[tokio::test]
	async fn untrusted_project_skips_project_resources_but_keeps_context() {
		let dir = temp_dir("untrusted");
		let cwd = dir.join("project");
		let agent_dir = dir.join("agent");
		write(&cwd.join(".rusty/SYSTEM.md"), "Project system prompt.");
		write(&cwd.join(".rusty/APPEND_SYSTEM.md"), "Project append prompt.");
		write(
			&cwd.join(".rusty/skills/project-skill/SKILL.md"),
			"---\nname: project-skill\ndescription: Project skill\n---\nContent",
		);
		write(&cwd.join(".rusty/prompts/project.md"), "Project prompt");
		write(&cwd.join(".rusty/themes/project.json"), &dark_theme("project-theme"));
		write(&agent_dir.join("SYSTEM.md"), "Global system prompt.");
		write(&agent_dir.join("AGENTS.md"), "Global instructions");
		write(&cwd.join("AGENTS.md"), "Project instructions");
		let settings = settings_manager(json!({}), false);
		let mut loader = DefaultResourceLoader::new(DefaultResourceLoaderOptions {
			cwd: cwd.to_string_lossy().into_owned(),
			agent_dir: agent_dir.to_string_lossy().into_owned(),
			settings_manager: Some(settings),
			..Default::default()
		});
		loader.reload().await;
		assert_eq!(loader.get_system_prompt().as_deref(), Some("Global system prompt."));
		assert!(loader.get_append_system_prompt().is_empty());
		let contexts = loader.get_agents_files();
		assert!(
			contexts
				.iter()
				.any(|file| file.path == agent_dir.join("AGENTS.md").to_string_lossy())
		);
		assert!(
			contexts
				.iter()
				.any(|file| file.path == cwd.join("AGENTS.md").to_string_lossy())
		);
		assert!(
			!loader
				.get_skills()
				.skills
				.iter()
				.any(|skill| skill.name == "project-skill")
		);
		assert!(
			!loader
				.get_prompts()
				.prompts
				.iter()
				.any(|prompt| prompt.name == "project")
		);
		assert!(
			!loader
				.get_themes()
				.themes
				.iter()
				.any(|theme| theme.name.as_deref() == Some("project-theme"))
		);
		let _ = fs::remove_dir_all(&dir);
	}

	#[tokio::test]
	async fn system_prompt_and_append_sources_are_exposed() {
		let dir = temp_dir("system-sources");
		let cwd = dir.join("project");
		let agent_dir = dir.join("agent");
		let project_system = cwd.join(".rusty/SYSTEM.md");
		let project_append = cwd.join(".rusty/APPEND_SYSTEM.md");
		write(&project_system, "Project system prompt.");
		write(&project_append, "Project append prompt.");
		fs::create_dir_all(&agent_dir).unwrap();
		let mut loader = DefaultResourceLoader::new(DefaultResourceLoaderOptions {
			cwd: cwd.to_string_lossy().into_owned(),
			agent_dir: agent_dir.to_string_lossy().into_owned(),
			..Default::default()
		});
		loader.reload().await;
		assert_eq!(loader.get_system_prompt().as_deref(), Some("Project system prompt."));
		assert_eq!(
			loader.get_system_prompt_source().map(|source| source.path),
			Some(project_system.to_string_lossy().into_owned())
		);
		assert_eq!(loader.get_append_system_prompt(), vec!["Project append prompt."]);
		let sources: Vec<String> = loader
			.get_append_system_prompt_sources()
			.into_iter()
			.map(|source| source.path)
			.collect();
		assert_eq!(sources, vec![project_append.to_string_lossy().into_owned()]);

		let dir = temp_dir("global-sources");
		let cwd = dir.join("project");
		let agent_dir = dir.join("agent");
		let global_system = agent_dir.join("SYSTEM.md");
		let global_append = agent_dir.join("APPEND_SYSTEM.md");
		write(&global_system, "Global system prompt.");
		write(&global_append, "Global append prompt.");
		fs::create_dir_all(&cwd).unwrap();
		let mut loader = DefaultResourceLoader::new(DefaultResourceLoaderOptions {
			cwd: cwd.to_string_lossy().into_owned(),
			agent_dir: agent_dir.to_string_lossy().into_owned(),
			..Default::default()
		});
		loader.reload().await;
		assert_eq!(
			loader.get_system_prompt_source().map(|source| source.path),
			Some(global_system.to_string_lossy().into_owned())
		);
		assert_eq!(
			loader
				.get_append_system_prompt_sources()
				.into_iter()
				.map(|source| source.path)
				.collect::<Vec<_>>(),
			vec![global_append.to_string_lossy().into_owned()]
		);

		let mut loader = DefaultResourceLoader::new(DefaultResourceLoaderOptions {
			cwd: cwd.to_string_lossy().into_owned(),
			agent_dir: agent_dir.to_string_lossy().into_owned(),
			system_prompt: Some("Literal system prompt.".into()),
			append_system_prompt: Some(vec!["Literal append prompt.".into()]),
			..Default::default()
		});
		loader.reload().await;
		assert_eq!(loader.get_system_prompt().as_deref(), Some("Literal system prompt."));
		assert!(loader.get_system_prompt_source().is_none());
		assert_eq!(loader.get_append_system_prompt(), vec!["Literal append prompt."]);
		assert!(loader.get_append_system_prompt_sources().is_empty());

		let custom_system = dir.join("custom-system.md");
		let custom_append = dir.join("custom-append.md");
		write(&custom_system, "Custom system prompt.");
		write(&custom_append, "Custom append prompt.");
		let mut loader = DefaultResourceLoader::new(DefaultResourceLoaderOptions {
			cwd: cwd.to_string_lossy().into_owned(),
			agent_dir: agent_dir.to_string_lossy().into_owned(),
			system_prompt: Some(custom_system.to_string_lossy().into_owned()),
			append_system_prompt: Some(vec![
				custom_append.to_string_lossy().into_owned(),
				"Literal append prompt.".into(),
			]),
			..Default::default()
		});
		loader.reload().await;
		assert_eq!(loader.get_system_prompt().as_deref(), Some("Custom system prompt."));
		assert_eq!(
			loader.get_system_prompt_source().map(|source| source.path),
			Some(custom_system.to_string_lossy().into_owned())
		);
		assert_eq!(
			loader.get_append_system_prompt(),
			vec!["Custom append prompt.", "Literal append prompt."]
		);
		assert_eq!(
			loader
				.get_append_system_prompt_sources()
				.into_iter()
				.map(|source| source.path)
				.collect::<Vec<_>>(),
			vec![custom_append.to_string_lossy().into_owned()]
		);
		let _ = fs::remove_dir_all(&dir);
	}

	#[tokio::test]
	async fn no_skill_and_no_context_flags_disable_defaults() {
		let dir = temp_dir("flags");
		let cwd = dir.join("project");
		let agent_dir = dir.join("agent");
		fs::create_dir_all(cwd.join(".rusty").join("skills").join("demo")).unwrap();
		fs::create_dir_all(&agent_dir).unwrap();
		fs::write(
			cwd.join(".rusty").join("skills").join("demo").join("SKILL.md"),
			"---\nname: demo\ndescription: test\n---\nbody\n",
		)
		.unwrap();
		fs::write(cwd.join("AGENTS.md"), "rules\n").unwrap();
		let mut loader = DefaultResourceLoader::new(DefaultResourceLoaderOptions {
			cwd: cwd.to_string_lossy().into_owned(),
			agent_dir: agent_dir.to_string_lossy().into_owned(),
			settings_manager: Some(Arc::new(Mutex::new(SettingsManager::in_memory(
				serde_json::Map::new(),
				true,
			)))),
			no_skills: true,
			no_context_files: true,
			..Default::default()
		});
		loader.reload().await;
		assert!(loader.get_skills().skills.is_empty());
		assert!(loader.get_agents_files().is_empty());
		let _ = fs::remove_dir_all(&dir);
	}

	#[tokio::test]
	async fn theme_loader_uses_settings_color_mode_and_strict_validation() {
		use crate::modes::interactive::theme::theme::{clear_theme_json_validator, set_theme_json_validator};
		use crate::modes::interactive::theme::validate_theme_json;
		use rusty_tui::terminal_image::{
			ImageProtocol, TerminalCapabilities, reset_capabilities_cache, set_capabilities,
		};

		let dir = temp_dir("theme-color-mode");
		let cwd = dir.join("project");
		let agent_dir = dir.join("agent");
		fs::create_dir_all(&cwd).unwrap();
		fs::create_dir_all(&agent_dir).unwrap();
		let theme_path = dir.join("capability-test.json");
		write(&theme_path, &dark_theme("capability-test"));

		set_capabilities(TerminalCapabilities {
			images: ImageProtocol::None,
			true_color: false,
			hyperlinks: false,
		});
		let settings = settings_manager(json!({"terminal": {"trueColor": true}}), true);
		let mut loader = DefaultResourceLoader::new(DefaultResourceLoaderOptions {
			cwd: cwd.to_string_lossy().into_owned(),
			agent_dir: agent_dir.to_string_lossy().into_owned(),
			settings_manager: Some(settings),
			additional_theme_paths: vec![theme_path.to_string_lossy().into_owned()],
			no_skills: true,
			no_prompt_templates: true,
			no_context_files: true,
			..Default::default()
		});
		loader.reload().await;
		let theme = loader
			.get_themes()
			.themes
			.into_iter()
			.find(|theme| theme.name.as_deref() == Some("capability-test"))
			.unwrap();
		assert_eq!(theme.bg("userMessageBg", "x"), "\x1b[48;2;60;53;68mx\x1b[49m");

		set_capabilities(TerminalCapabilities {
			images: ImageProtocol::None,
			true_color: true,
			hyperlinks: false,
		});
		let settings = settings_manager(json!({"terminal": {"trueColor": false}}), true);
		let mut loader = DefaultResourceLoader::new(DefaultResourceLoaderOptions {
			cwd: cwd.to_string_lossy().into_owned(),
			agent_dir: agent_dir.to_string_lossy().into_owned(),
			settings_manager: Some(settings),
			additional_theme_paths: vec![theme_path.to_string_lossy().into_owned()],
			no_skills: true,
			no_prompt_templates: true,
			no_context_files: true,
			..Default::default()
		});
		loader.reload().await;
		let theme = loader
			.get_themes()
			.themes
			.into_iter()
			.find(|theme| theme.name.as_deref() == Some("capability-test"))
			.unwrap();
		assert_eq!(theme.bg("userMessageBg", "x"), "\x1b[48;5;59mx\x1b[49m");

		let settings_path = agent_dir.join("settings.json");
		write(&settings_path, "{\"terminal\":{\"trueColor\":false}}");
		let created_manager = SettingsManager::create(&cwd.to_string_lossy(), &agent_dir.to_string_lossy(), true);
		let mut loader = DefaultResourceLoader::new(DefaultResourceLoaderOptions {
			cwd: cwd.to_string_lossy().into_owned(),
			agent_dir: agent_dir.to_string_lossy().into_owned(),
			settings_manager: Some(Arc::new(Mutex::new(created_manager))),
			additional_theme_paths: vec![theme_path.to_string_lossy().into_owned()],
			no_skills: true,
			no_prompt_templates: true,
			no_context_files: true,
			..Default::default()
		});
		loader.reload().await;
		write(&settings_path, "{}");
		loader.reload().await;
		let theme = loader
			.get_themes()
			.themes
			.into_iter()
			.find(|theme| theme.name.as_deref() == Some("capability-test"))
			.unwrap();
		assert_eq!(theme.bg("userMessageBg", "x"), "\x1b[48;2;60;53;68mx\x1b[49m");

		set_theme_json_validator(validate_theme_json);
		let invalid_theme_path = dir.join("invalid-theme.json");
		let mut theme_json: Value = serde_json::from_str(&dark_theme("capability-test")).unwrap();
		theme_json["unsupported"] = json!(true);
		write(&invalid_theme_path, &theme_json.to_string());
		let mut loader = DefaultResourceLoader::new(DefaultResourceLoaderOptions {
			cwd: cwd.to_string_lossy().into_owned(),
			agent_dir: agent_dir.to_string_lossy().into_owned(),
			settings_manager: Some(settings_manager(json!({}), true)),
			additional_theme_paths: vec![invalid_theme_path.to_string_lossy().into_owned()],
			no_skills: true,
			no_prompt_templates: true,
			no_context_files: true,
			..Default::default()
		});
		loader.reload().await;
		let initial_diagnostics = loader.get_themes().diagnostics;
		assert_eq!(initial_diagnostics.len(), 1);
		assert_eq!(initial_diagnostics[0].diagnostic_type, DiagnosticType::Warning);
		assert_eq!(
			initial_diagnostics[0].path.as_deref(),
			Some(invalid_theme_path.to_string_lossy().as_ref())
		);
		assert!(initial_diagnostics[0].message.contains("/unsupported"));
		theme_json.as_object_mut().unwrap().remove("unsupported");
		write(&invalid_theme_path, &theme_json.to_string());
		loader.reload().await;
		assert!(loader.get_themes().diagnostics.is_empty());
		assert!(
			loader
				.get_themes()
				.themes
				.iter()
				.any(|theme| theme.name.as_deref() == Some("capability-test"))
		);
		theme_json["unsupported"] = json!(true);
		write(&invalid_theme_path, &theme_json.to_string());
		loader.reload().await;
		assert_eq!(loader.get_themes().diagnostics, initial_diagnostics);
		clear_theme_json_validator();
		reset_capabilities_cache();
		let _ = fs::remove_dir_all(&dir);
	}

	#[cfg(unix)]
	#[tokio::test]
	async fn context_files_deduplicate_same_real_file_through_paths() {
		use std::os::unix::fs::symlink;
		let dir = temp_dir("context-symlinks");
		let shared = dir.join("shared");
		let project = shared.join("project");
		let linked_agent = dir.join("linked-agent");
		fs::create_dir_all(&project).unwrap();
		write(&shared.join("AGENTS.md"), "shared instructions");
		symlink(&shared, &linked_agent).unwrap();
		let files = load_project_context_files(&project.to_string_lossy(), &linked_agent.to_string_lossy());
		assert_eq!(
			files.iter().map(|file| file.path.clone()).collect::<Vec<_>>(),
			vec![linked_agent.join("AGENTS.md").to_string_lossy().into_owned()]
		);

		let dir = temp_dir("context-global-symlink");
		let agent = dir.join("agent");
		let cwd = dir.join("project");
		fs::create_dir_all(&cwd).unwrap();
		write(&agent.join("AGENTS.md"), "global instructions");
		symlink(agent.join("AGENTS.md"), cwd.join("AGENTS.md")).unwrap();
		let files = load_project_context_files(&cwd.to_string_lossy(), &agent.to_string_lossy());
		assert_eq!(
			files.iter().map(|file| file.path.clone()).collect::<Vec<_>>(),
			vec![agent.join("AGENTS.md").to_string_lossy().into_owned()]
		);

		let dir = temp_dir("context-distinct-same-content");
		let agent = dir.join("agent");
		let cwd = dir.join("project");
		write(&agent.join("AGENTS.md"), "same instructions");
		write(&cwd.join("AGENTS.md"), "same instructions");
		let files = load_project_context_files(&cwd.to_string_lossy(), &agent.to_string_lossy());
		assert_eq!(files.len(), 2);
		let _ = fs::remove_dir_all(&dir);
	}

	struct NestedWorktree {
		outer: PathBuf,
		main: PathBuf,
		worktree: PathBuf,
		worktree_src: PathBuf,
	}

	fn link_worktree(main_dir: &Path, worktree_dir: &Path, name: &str) {
		let git_dir = main_dir.join(".git").join("worktrees").join(name);
		fs::create_dir_all(&git_dir).unwrap();
		write(&main_dir.join(".git/HEAD"), "ref: refs/heads/main\n");
		write(&git_dir.join("HEAD"), "ref: refs/heads/feat\n");
		write(&git_dir.join("commondir"), "../..");
		write(&worktree_dir.join(".git"), &format!("gitdir: {}\n", git_dir.display()));
	}

	fn setup_nested_worktree(root: &Path) -> NestedWorktree {
		let outer = root.join("outer");
		let main = outer.join("main");
		let worktree = main.join("worktrees").join("feat");
		let worktree_src = worktree.join("src");
		fs::create_dir_all(&worktree_src).unwrap();
		link_worktree(&main, &worktree, "feat");
		NestedWorktree {
			outer,
			main,
			worktree,
			worktree_src,
		}
	}

	fn context_contents(files: &[ContextFile]) -> Vec<String> {
		files.iter().map(|file| file.content.clone()).collect()
	}

	#[tokio::test]
	async fn context_files_skip_shadowed_context_in_nested_worktree() {
		let dir = temp_dir("worktree-root-context");
		let worktree = setup_nested_worktree(&dir);
		let agent = dir.join("agent");
		fs::create_dir_all(&agent).unwrap();
		write(&worktree.main.join("AGENTS.md"), "main repo instructions");
		write(&worktree.worktree.join("AGENTS.md"), "worktree instructions");
		let files = load_project_context_files(&worktree.worktree_src.to_string_lossy(), &agent.to_string_lossy());
		assert_eq!(context_contents(&files), vec!["worktree instructions"]);

		let dir = temp_dir("worktree-main-inherited");
		let worktree = setup_nested_worktree(&dir);
		let agent = dir.join("agent");
		fs::create_dir_all(&agent).unwrap();
		write(&worktree.main.join("AGENTS.md"), "main repo instructions");
		let files = load_project_context_files(&worktree.worktree_src.to_string_lossy(), &agent.to_string_lossy());
		assert_eq!(context_contents(&files), vec!["main repo instructions"]);

		let dir = temp_dir("worktree-different-filename");
		let worktree = setup_nested_worktree(&dir);
		let agent = dir.join("agent");
		fs::create_dir_all(&agent).unwrap();
		write(&worktree.main.join("CLAUDE.md"), "main repo instructions");
		write(&worktree.worktree.join("AGENTS.md"), "worktree instructions");
		let files = load_project_context_files(&worktree.worktree_src.to_string_lossy(), &agent.to_string_lossy());
		assert_eq!(
			context_contents(&files),
			vec!["main repo instructions", "worktree instructions"]
		);

		let dir = temp_dir("worktree-ancestors-above-main");
		let worktree = setup_nested_worktree(&dir);
		let agent = dir.join("agent");
		fs::create_dir_all(&agent).unwrap();
		write(&worktree.outer.join("AGENTS.md"), "outer instructions");
		write(&worktree.main.join("AGENTS.md"), "main repo instructions");
		write(&worktree.worktree.join("AGENTS.md"), "worktree instructions");
		let files = load_project_context_files(&worktree.worktree_src.to_string_lossy(), &agent.to_string_lossy());
		assert_eq!(
			context_contents(&files),
			vec!["outer instructions", "worktree instructions"]
		);
		let _ = fs::remove_dir_all(&dir);
	}

	#[cfg(unix)]
	#[tokio::test]
	async fn context_files_symlinked_worktree_context_loads_once() {
		use std::os::unix::fs::symlink;
		let dir = temp_dir("worktree-symlink");
		let worktree = setup_nested_worktree(&dir);
		let agent = dir.join("agent");
		fs::create_dir_all(&agent).unwrap();
		write(&worktree.main.join("AGENTS.md"), "main repo instructions");
		symlink(worktree.main.join("AGENTS.md"), worktree.worktree.join("AGENTS.md")).unwrap();
		let files = load_project_context_files(&worktree.worktree_src.to_string_lossy(), &agent.to_string_lossy());
		assert_eq!(
			files.iter().map(|file| file.path.clone()).collect::<Vec<_>>(),
			vec![worktree.worktree.join("AGENTS.md").to_string_lossy().into_owned()]
		);

		let dir = temp_dir("worktree-shared-symlink");
		let worktree = setup_nested_worktree(&dir);
		let agent = dir.join("agent");
		fs::create_dir_all(&agent).unwrap();
		let shared = worktree.outer.join("shared-agents.md");
		write(&shared, "shared instructions");
		symlink(&shared, worktree.main.join("AGENTS.md")).unwrap();
		symlink(&shared, worktree.worktree.join("AGENTS.md")).unwrap();
		let files = load_project_context_files(&worktree.worktree_src.to_string_lossy(), &agent.to_string_lossy());
		assert_eq!(
			files.iter().map(|file| file.path.clone()).collect::<Vec<_>>(),
			vec![worktree.worktree.join("AGENTS.md").to_string_lossy().into_owned()]
		);
		let _ = fs::remove_dir_all(&dir);
	}

	#[tokio::test]
	async fn context_files_handle_bare_layout_siblings_submodules_and_corrupt_gitdir() {
		let dir = temp_dir("bare-layout");
		let project = dir.join("proj");
		let bare = project.join(".bare");
		let worktree = project.join("main");
		let worktree_git_dir = bare.join("worktrees").join("main");
		fs::create_dir_all(&worktree_git_dir).unwrap();
		fs::create_dir_all(&worktree).unwrap();
		write(&bare.join("HEAD"), "ref: refs/heads/main\n");
		write(&worktree_git_dir.join("HEAD"), "ref: refs/heads/main\n");
		write(&worktree_git_dir.join("commondir"), "../..");
		write(
			&worktree.join(".git"),
			&format!("gitdir: {}\n", worktree_git_dir.display()),
		);
		write(&project.join("AGENTS.md"), "container instructions");
		write(&worktree.join("AGENTS.md"), "worktree instructions");
		let agent = dir.join("agent");
		fs::create_dir_all(&agent).unwrap();
		let files = load_project_context_files(&worktree.to_string_lossy(), &agent.to_string_lossy());
		assert_eq!(
			context_contents(&files),
			vec!["container instructions", "worktree instructions"]
		);

		let dir = temp_dir("sibling-worktree");
		let outer = dir.join("outer");
		let main = outer.join("main");
		let sibling = outer.join("sib-feat");
		let sibling_src = sibling.join("src");
		fs::create_dir_all(&sibling_src).unwrap();
		fs::create_dir_all(&main).unwrap();
		write(&outer.join("AGENTS.md"), "outer instructions");
		write(&sibling.join("AGENTS.md"), "sibling worktree instructions");
		link_worktree(&main, &sibling, "sib");
		let agent = dir.join("agent");
		fs::create_dir_all(&agent).unwrap();
		let files = load_project_context_files(&sibling_src.to_string_lossy(), &agent.to_string_lossy());
		assert_eq!(
			context_contents(&files),
			vec!["outer instructions", "sibling worktree instructions"]
		);

		let dir = temp_dir("submodule-context");
		let sup = dir.join("super");
		let sub = sup.join("vendor").join("lib");
		let sub_src = sub.join("src");
		fs::create_dir_all(&sub_src).unwrap();
		write(&sup.join("AGENTS.md"), "superproject instructions");
		write(&sub.join("AGENTS.md"), "submodule instructions");
		let sub_git_dir = sup.join(".git/modules/vendor/lib");
		fs::create_dir_all(&sub_git_dir).unwrap();
		write(&sub_git_dir.join("HEAD"), "ref: refs/heads/main\n");
		write(&sub.join(".git"), &format!("gitdir: {}\n", sub_git_dir.display()));
		let agent = dir.join("agent");
		fs::create_dir_all(&agent).unwrap();
		let files = load_project_context_files(&sub_src.to_string_lossy(), &agent.to_string_lossy());
		assert_eq!(
			context_contents(&files),
			vec!["superproject instructions", "submodule instructions"]
		);

		let dir = temp_dir("ordinary-repo-root");
		let outer = dir.join("outer");
		let repo = outer.join("repo");
		let leaf = repo.join("src");
		fs::create_dir_all(&leaf).unwrap();
		fs::create_dir_all(repo.join(".git")).unwrap();
		write(&repo.join(".git/HEAD"), "ref: refs/heads/main\n");
		write(&outer.join("AGENTS.md"), "outer instructions");
		write(&repo.join("AGENTS.md"), "repo instructions");
		write(&leaf.join("AGENTS.md"), "leaf instructions");
		let agent = dir.join("agent");
		fs::create_dir_all(&agent).unwrap();
		let files = load_project_context_files(&leaf.to_string_lossy(), &agent.to_string_lossy());
		assert_eq!(
			context_contents(&files),
			vec!["outer instructions", "repo instructions", "leaf instructions"]
		);

		let dir = temp_dir("corrupt-gitdir");
		let repo = dir.join("corrupt");
		let src = repo.join("src");
		fs::create_dir_all(&src).unwrap();
		write(&repo.join(".git"), "gitdir: /nonexistent/path/worktrees/feat\n");
		write(&repo.join("AGENTS.md"), "repo instructions");
		write(&src.join("AGENTS.md"), "src instructions");
		let agent = dir.join("agent");
		fs::create_dir_all(&agent).unwrap();
		let files = load_project_context_files(&src.to_string_lossy(), &agent.to_string_lossy());
		assert_eq!(context_contents(&files), vec!["repo instructions", "src instructions"]);
		let _ = fs::remove_dir_all(&dir);
	}
}
