//! Port of `packages/coding-agent/src/core/system-prompt.ts`.

use std::collections::BTreeMap;

use indexmap::IndexMap;
use rusty_ai::types::{MessageContent, SystemMessage};
use rusty_ai::utils::text::get_system_message_text;

use crate::config::{get_docs_path, get_examples_path, get_readme_path};
use crate::core::skills::{Skill, format_skills_for_prompt};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SystemPromptModel {
	pub id: String,
	pub name: String,
	pub provider: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ContextFile {
	pub path: String,
	pub content: String,
}

#[derive(Debug, Clone, Default)]
pub struct BuildSystemPromptOptions {
	/// Custom system prompt (replaces the default prefix).
	pub custom_prompt: Option<String>,
	/// Exact full prompt replacement set by a `before_agent_start` handler.
	pub force_system_prompt: Option<String>,
	/// Tools to include in prompt. Default: `[read, bash, edit, write]`.
	pub selected_tools: Option<Vec<String>>,
	/// Selected tools whose declarations requests leave out.
	pub hidden_tools: Option<Vec<String>>,
	pub tool_snippets: Option<BTreeMap<String, String>>,
	pub tool_guidelines: Option<BTreeMap<String, Vec<String>>>,
	pub prompt_guidelines: Option<Vec<String>>,
	pub append_system_prompt: Option<String>,
	/// Additional XML-wrapped prompt sections keyed by tag name.
	pub sections: Option<BTreeMap<String, String>>,
	pub model: Option<SystemPromptModel>,
	pub cwd: String,
	pub context_files: Option<Vec<ContextFile>>,
	pub skills: Option<Vec<Skill>>,
}

#[derive(Debug, Clone)]
pub struct NormalizedBuildSystemPromptOptions {
	pub custom_prompt: Option<String>,
	pub force_system_prompt: Option<String>,
	pub selected_tools: Vec<String>,
	pub hidden_tools: Vec<String>,
	pub tool_snippets: BTreeMap<String, String>,
	pub tool_guidelines: BTreeMap<String, Vec<String>>,
	pub prompt_guidelines: Vec<String>,
	pub append_system_prompt: String,
	pub sections: BTreeMap<String, String>,
	pub model: Option<SystemPromptModel>,
	pub cwd: String,
	pub context_files: Vec<ContextFile>,
	pub skills: Vec<Skill>,
}

fn is_valid_section_name(name: &str) -> bool {
	let mut chars = name.chars();
	match chars.next() {
		Some(first) if first.is_ascii_lowercase() => {}
		_ => return false,
	}
	chars.all(|ch| ch.is_ascii_lowercase() || ch.is_ascii_digit() || ch == '_' || ch == '-')
}

pub fn normalize_build_system_prompt_options(input: BuildSystemPromptOptions) -> NormalizedBuildSystemPromptOptions {
	NormalizedBuildSystemPromptOptions {
		custom_prompt: input.custom_prompt,
		force_system_prompt: input.force_system_prompt,
		selected_tools: input
			.selected_tools
			.unwrap_or_else(|| vec!["read".into(), "bash".into(), "edit".into(), "write".into()]),
		hidden_tools: input.hidden_tools.unwrap_or_default(),
		tool_snippets: input.tool_snippets.unwrap_or_default(),
		tool_guidelines: input.tool_guidelines.unwrap_or_default(),
		prompt_guidelines: input.prompt_guidelines.unwrap_or_default(),
		append_system_prompt: input.append_system_prompt.unwrap_or_default(),
		sections: input.sections.unwrap_or_default(),
		model: input.model,
		cwd: input.cwd,
		context_files: input.context_files.unwrap_or_default(),
		skills: input.skills.unwrap_or_default(),
	}
}

fn render_project_context(context_files: &[ContextFile]) -> String {
	let mut parts = vec!["Project-specific instructions and guidelines:".to_string()];
	for file in context_files {
		parts.push(format!(
			"<project_instructions path=\"{}\">\n{}\n</project_instructions>",
			file.path, file.content
		));
	}
	parts.join("\n\n")
}

fn build_rules(
	selected_tools: &[String],
	tool_guidelines: &BTreeMap<String, Vec<String>>,
	prompt_guidelines: &[String],
) -> String {
	let mut rules: Vec<String> = Vec::new();
	let mut seen = std::collections::HashSet::new();
	for rule in collect_rules(selected_tools, tool_guidelines, prompt_guidelines) {
		let normalized = rule.trim().to_string();
		if normalized.is_empty() || !seen.insert(normalized.clone()) {
			continue;
		}
		rules.push(normalized);
	}
	rules
		.iter()
		.map(|rule| format!("- {rule}"))
		.collect::<Vec<_>>()
		.join("\n")
}

fn collect_rules<'a>(
	selected_tools: &'a [String],
	tool_guidelines: &'a BTreeMap<String, Vec<String>>,
	prompt_guidelines: &'a [String],
) -> Vec<&'a str> {
	let mut rules: Vec<&str> = Vec::new();
	let has = |name: &str| selected_tools.iter().any(|tool| tool == name);
	let has_bash = has("bash");
	let has_powershell = has("powershell");
	let has_grep = has("grep");
	let has_find = has("find");
	let has_ls = has("ls");
	if (has_bash || has_powershell) && !has_grep && !has_find && !has_ls {
		if has_bash && has_powershell {
			rules.push("Use bash or PowerShell for file operations like listing, searching, and finding files");
		} else if has_powershell {
			rules.push("Use PowerShell for file operations like listing, searching, and finding files");
		} else {
			rules.push("Use bash for file operations like ls, rg, find");
		}
	}
	for name in selected_tools {
		if let Some(guidelines) = tool_guidelines.get(name) {
			rules.extend(guidelines.iter().map(String::as_str));
		}
	}
	rules.extend(prompt_guidelines.iter().map(String::as_str));
	rules.push("Be concise in your responses");
	rules.push("Show file paths clearly when working with files");
	rules
}

fn render_model(model: &SystemPromptModel) -> String {
	let details = if model.name == model.id {
		format!("provider: {}", model.provider)
	} else {
		format!("id: {}, provider: {}", model.id, model.provider)
	};
	format!("You are powered by the model {} ({details}).", model.name)
}

/// Build the ordered, independently replaceable sections of the structured system prompt.
pub fn build_system_prompt_sections(input: BuildSystemPromptOptions) -> IndexMap<String, String> {
	let options = normalize_build_system_prompt_options(input);
	for name in options.sections.keys() {
		if !is_valid_section_name(name) || name == "preamble" {
			panic!("Invalid system prompt section name: {name}");
		}
	}
	let declared_tools: Vec<&String> = options
		.selected_tools
		.iter()
		.filter(|name| !options.hidden_tools.contains(name))
		.collect();

	let mut prompt_sections: IndexMap<String, String> = IndexMap::new();
	if let Some(custom) = &options.custom_prompt {
		prompt_sections.insert("preamble".into(), custom.clone());
	} else {
		prompt_sections.insert(
			"preamble".into(),
			"You are a coding assistant running inside rusty, a coding agent harness. Help users inspect files, run commands, and modify code."
				.into(),
		);
		let visible_tools: Vec<&&String> = declared_tools
			.iter()
			.filter(|name| options.tool_snippets.contains_key(name.as_str()))
			.collect();
		let tools = if visible_tools.is_empty() {
			"(none)".to_string()
		} else {
			visible_tools
				.iter()
				.map(|name| {
					format!(
						"- {}: {}",
						name.as_str(),
						options.tool_snippets.get(name.as_str()).cloned().unwrap_or_default()
					)
				})
				.collect::<Vec<_>>()
				.join("\n")
		};
		prompt_sections.insert("tools".into(), format!("{tools}\n\nAdditional tools may be available."));
		let declared: Vec<String> = declared_tools.iter().map(|name| (*name).clone()).collect();
		prompt_sections.insert(
			"rules".into(),
			build_rules(&declared, &options.tool_guidelines, &options.prompt_guidelines),
		);
		prompt_sections.insert(
			"docs".into(),
			format!(
				"Rusty documentation (read only when the user asks about the harness itself, its SDK, extensions, themes, skills, or TUI):\n\
- Main documentation: {}\n\
- Additional docs: {}\n\
- Examples: {} (extensions, custom tools, SDK)\n\
- When reading rusty docs or examples, resolve docs/... under Additional docs and examples/... under Examples, not the current working directory\n\
- When asked about: extensions (docs/extensions.md, examples/extensions/), themes (docs/themes.md), skills (docs/skills.md), prompt templates (docs/prompt-templates.md), TUI components (docs/tui.md), keybindings (docs/keybindings.md), SDK integrations (docs/sdk.md), custom providers (docs/custom-provider.md), adding models (docs/models.md), packages (docs/packages.md), environment variables (docs/environment-variables.md), MCP servers (docs/mcp.md), codemode scripts and non-LLM models such as classifiers and image models (docs/codemode.md)\n\
- Before implementing harness changes, read the relevant docs and examples in full, following related cross-references.",
				get_readme_path(),
				get_docs_path(),
				get_examples_path()
			),
		);
	}
	if !options.append_system_prompt.is_empty() {
		prompt_sections.insert("addendum".into(), options.append_system_prompt.clone());
	}
	if !options.context_files.is_empty() {
		prompt_sections.insert("project_context".into(), render_project_context(&options.context_files));
	}
	let readers = ["read", "bash"];
	let skill_file_read_tool = readers
		.iter()
		.copied()
		.find(|tool| declared_tools.iter().any(|name| name.as_str() == *tool))
		.or_else(|| {
			if readers
				.iter()
				.any(|tool| options.selected_tools.iter().any(|name| name == tool))
			{
				Some("indirect")
			} else {
				None
			}
		});
	if let Some(read_tool) = skill_file_read_tool
		&& !options.skills.is_empty()
	{
		let skills_prompt = format_skills_for_prompt(&options.skills, read_tool).trim().to_string();
		if !skills_prompt.is_empty() {
			prompt_sections.insert("skills".into(), skills_prompt);
		}
	}
	if let Some(model) = &options.model {
		prompt_sections.insert("model".into(), render_model(model));
	}
	prompt_sections.insert("cwd".into(), options.cwd.replace('\\', "/"));
	for (name, content) in &options.sections {
		if !content.is_empty() {
			prompt_sections.insert(name.clone(), content.clone());
		}
	}

	let mut sections: IndexMap<String, String> = IndexMap::new();
	let preamble = prompt_sections.shift_remove("preamble").unwrap_or_default();
	sections.insert("preamble".into(), preamble);
	for (name, content) in prompt_sections {
		sections.insert(name.clone(), format!("<{name}>\n{content}\n</{name}>"));
	}
	sections
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SystemPromptState {
	pub content: String,
	pub sections: Option<IndexMap<String, String>>,
}

/// The complete prompt state for `input`. A forced prompt is opaque and lives in
/// `content` with no sections.
pub fn build_system_prompt_state(input: BuildSystemPromptOptions) -> SystemPromptState {
	if let Some(force) = &input.force_system_prompt {
		return SystemPromptState {
			content: force.clone(),
			sections: None,
		};
	}
	SystemPromptState {
		content: String::new(),
		sections: Some(build_system_prompt_sections(input)),
	}
}

/// Build the system prompt text, rendered exactly as the transcript replays it.
pub fn build_system_prompt(input: BuildSystemPromptOptions) -> String {
	let state = build_system_prompt_state(input);
	let sections = state
		.sections
		.map(|sections| sections.into_iter().map(|(name, text)| (name, Some(text))).collect());
	get_system_message_text(&SystemMessage {
		role: "system".into(),
		content: MessageContent::Text(state.content),
		sections,
		tools_added: None,
		tools_removed: None,
		timestamp: 0,
	})
}

/// Diff the sections the model currently has against the desired ones.
pub fn diff_system_prompt_sections(
	previous: &IndexMap<String, Option<String>>,
	current: &IndexMap<String, String>,
) -> Option<IndexMap<String, Option<String>>> {
	let mut patch: IndexMap<String, Option<String>> = IndexMap::new();
	for (name, text) in current {
		if previous.get(name).and_then(|value| value.as_ref()) != Some(text) {
			patch.insert(name.clone(), Some(text.clone()));
		}
	}
	for name in previous.keys() {
		if !current.contains_key(name) && !patch.contains_key(name) {
			patch.insert(name.clone(), None);
		}
	}
	if patch.is_empty() { None } else { Some(patch) }
}

#[cfg(test)]
mod tests {
	use super::*;

	fn options() -> BuildSystemPromptOptions {
		BuildSystemPromptOptions {
			cwd: "/work/project".into(),
			tool_snippets: Some(BTreeMap::from([
				("read".to_string(), "Read files".to_string()),
				("bash".to_string(), "Run commands".to_string()),
			])),
			..Default::default()
		}
	}

	#[test]
	fn builds_ordered_sections() {
		let sections = build_system_prompt_sections(options());
		let names: Vec<&str> = sections.keys().map(String::as_str).collect();
		assert_eq!(names[0], "preamble");
		assert!(names.contains(&"tools"));
		assert!(names.contains(&"cwd"));
		assert!(sections["tools"].starts_with("<tools>\n- read: Read files"));
		assert_eq!(sections["cwd"], "<cwd>\n/work/project\n</cwd>");
	}

	#[test]
	fn forced_prompt_is_opaque() {
		let prompt = build_system_prompt(BuildSystemPromptOptions {
			force_system_prompt: Some("exact".into()),
			..Default::default()
		});
		assert_eq!(prompt, "exact");
	}

	#[test]
	fn diffs_sections() {
		let previous = IndexMap::from([
			("a".to_string(), Some("one".to_string())),
			("b".to_string(), Some("two".to_string())),
		]);
		let current = IndexMap::from([
			("a".to_string(), "one".to_string()),
			("c".to_string(), "three".to_string()),
		]);
		let patch = diff_system_prompt_sections(&previous, &current).unwrap();
		assert_eq!(patch.get("b"), Some(&None));
		assert_eq!(patch.get("c"), Some(&Some("three".to_string())));
		assert!(!patch.contains_key("a"));
	}

	#[test]
	fn invalid_section_name_panics() {
		let mut input = options();
		input.sections = Some(BTreeMap::from([("Bad Name".to_string(), "x".to_string())]));
		let result = std::panic::catch_unwind(|| build_system_prompt_sections(input));
		assert!(result.is_err());
	}
}
