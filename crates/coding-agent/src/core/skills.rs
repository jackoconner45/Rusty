//! Port of `packages/coding-agent/src/core/skills.ts`.
//!
//! Discovery follows the reference: a directory containing `SKILL.md` is a
//! skill root (not scanned further), otherwise direct `.md` files in the root
//! are loaded and subdirectories are searched. `.gitignore`/`.ignore` filtering
//! via the `ignore` crate is not applied yet; dotted entries and `node_modules`
//! are skipped.

use std::collections::{BTreeMap, HashSet};
use std::path::{Path, PathBuf};

use crate::utils::resource_ignore::ResourceIgnoreStack;

use crate::config::CONFIG_DIR_NAME;
use crate::core::diagnostics::{ResourceCollision, ResourceDiagnostic};
use crate::core::source_info::{SourceInfo, SourceScope, create_synthetic_source_info, get_resource_path_key};
use crate::utils::frontmatter::{FrontmatterValue, parse_frontmatter_result};
use crate::utils::paths::{PathInputOptions, is_path_within, resolve_path};

const MAX_NAME_LENGTH: usize = 64;
const MAX_DESCRIPTION_LENGTH: usize = 1024;

pub type SkillFrontmatter = BTreeMap<String, FrontmatterValue>;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Skill {
	pub name: String,
	pub description: String,
	pub file_path: String,
	pub base_dir: String,
	pub source_info: SourceInfo,
	pub disable_model_invocation: bool,
}

#[derive(Debug, Clone, Default)]
pub struct LoadSkillsResult {
	pub skills: Vec<Skill>,
	pub diagnostics: Vec<ResourceDiagnostic>,
}

#[derive(Debug, Clone)]
pub struct LoadSkillsFromDirOptions {
	pub dir: String,
	pub source: String,
}

pub fn load_skills_from_dir(options: LoadSkillsFromDirOptions) -> LoadSkillsResult {
	load_skills_from_dir_internal(
		Path::new(&options.dir),
		&options.source,
		true,
		&ResourceIgnoreStack::default(),
	)
}

fn load_skills_from_dir_internal(
	dir: &Path,
	source: &str,
	include_root_files: bool,
	parent_ignores: &ResourceIgnoreStack,
) -> LoadSkillsResult {
	let mut skills = Vec::new();
	let mut diagnostics = Vec::new();
	let Ok(entries) = std::fs::read_dir(dir) else {
		return LoadSkillsResult { skills, diagnostics };
	};
	let ignores = parent_ignores.for_dir(dir);
	let mut entries: Vec<PathBuf> = entries
		.filter_map(|entry| entry.ok())
		.map(|entry| entry.path())
		.collect();
	entries.sort();
	if let Some(skill_file) = entries.iter().find(|path| {
		path.file_name().is_some_and(|name| name == "SKILL.md") && path.is_file() && !ignores.is_ignored(path, false)
	}) {
		let result = load_skill_from_file(skill_file, source);
		if let Some(skill) = result.skill {
			skills.push(skill);
		}
		diagnostics.extend(result.diagnostics);
		return LoadSkillsResult { skills, diagnostics };
	}
	for path in entries {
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
			let sub = load_skills_from_dir_internal(&path, source, false, &ignores);
			skills.extend(sub.skills);
			diagnostics.extend(sub.diagnostics);
		} else if include_root_files && path.is_file() && name.ends_with(".md") {
			if ignores.is_ignored(&path, false) {
				continue;
			}
			let result = load_skill_from_file(&path, source);
			if let Some(skill) = result.skill {
				skills.push(skill);
			}
			diagnostics.extend(result.diagnostics);
		}
	}
	LoadSkillsResult { skills, diagnostics }
}

fn create_skill_source_info(file_path: &str, base_dir: &str, source: &str) -> SourceInfo {
	match source {
		"user" => create_synthetic_source_info(
			file_path,
			crate::core::source_info::SyntheticSourceInfoOptions {
				source: "local".into(),
				scope: Some(SourceScope::User),
				origin: None,
				base_dir: Some(base_dir.to_string()),
				changelog_path: None,
			},
		),
		"project" => create_synthetic_source_info(
			file_path,
			crate::core::source_info::SyntheticSourceInfoOptions {
				source: "local".into(),
				scope: Some(SourceScope::Project),
				origin: None,
				base_dir: Some(base_dir.to_string()),
				changelog_path: None,
			},
		),
		"path" => create_synthetic_source_info(
			file_path,
			crate::core::source_info::SyntheticSourceInfoOptions {
				source: "local".into(),
				scope: None,
				origin: None,
				base_dir: Some(base_dir.to_string()),
				changelog_path: None,
			},
		),
		other => create_synthetic_source_info(
			file_path,
			crate::core::source_info::SyntheticSourceInfoOptions {
				source: other.to_string(),
				scope: None,
				origin: None,
				base_dir: Some(base_dir.to_string()),
				changelog_path: None,
			},
		),
	}
}

fn validate_name(name: &str) -> Vec<String> {
	let mut errors = Vec::new();
	if name.chars().count() > MAX_NAME_LENGTH {
		errors.push(format!(
			"name exceeds {MAX_NAME_LENGTH} characters ({})",
			name.chars().count()
		));
	}
	if !name
		.chars()
		.all(|ch| ch.is_ascii_lowercase() || ch.is_ascii_digit() || ch == '-')
	{
		errors.push("name contains invalid characters (must be lowercase a-z, 0-9, hyphens only)".into());
	}
	if name.starts_with('-') || name.ends_with('-') {
		errors.push("name must not start or end with a hyphen".into());
	}
	if name.contains("--") {
		errors.push("name must not contain consecutive hyphens".into());
	}
	errors
}

fn validate_description(description: Option<&str>) -> Vec<String> {
	match description {
		None => vec!["description is required".into()],
		Some(value) if value.trim().is_empty() => vec!["description is required".into()],
		Some(value) if value.chars().count() > MAX_DESCRIPTION_LENGTH => vec![format!(
			"description exceeds {MAX_DESCRIPTION_LENGTH} characters ({})",
			value.chars().count()
		)],
		Some(_) => Vec::new(),
	}
}

struct LoadedSkill {
	skill: Option<Skill>,
	diagnostics: Vec<ResourceDiagnostic>,
}

fn load_skill_from_file(file_path: &Path, source: &str) -> LoadedSkill {
	let mut diagnostics = Vec::new();
	let path_string = file_path.to_string_lossy().into_owned();
	let is_declared_skill = file_path.file_name().is_some_and(|name| name == "SKILL.md");
	let raw_content = match std::fs::read_to_string(file_path) {
		Ok(content) => content,
		Err(error) => {
			diagnostics.push(ResourceDiagnostic::warning(error.to_string(), Some(path_string)));
			return LoadedSkill {
				skill: None,
				diagnostics,
			};
		}
	};
	let parsed = match parse_frontmatter_result(&raw_content) {
		Ok(parsed) => parsed,
		Err(error) => {
			if is_declared_skill {
				diagnostics.push(ResourceDiagnostic::warning(error.to_string(), Some(path_string)));
			}
			return LoadedSkill {
				skill: None,
				diagnostics,
			};
		}
	};
	let description = parsed
		.frontmatter
		.get("description")
		.and_then(FrontmatterValue::as_str)
		.map(str::to_string);
	let has_description = description.as_deref().is_some_and(|value| !value.trim().is_empty());
	if !is_declared_skill && !has_description {
		return LoadedSkill {
			skill: None,
			diagnostics,
		};
	}
	let skill_dir = file_path
		.parent()
		.unwrap_or(Path::new(""))
		.to_string_lossy()
		.into_owned();
	let parent_dir_name = file_path
		.parent()
		.and_then(|parent| parent.file_name())
		.map(|name| name.to_string_lossy().into_owned())
		.unwrap_or_default();
	for error in validate_description(description.as_deref()) {
		diagnostics.push(ResourceDiagnostic::warning(error, Some(path_string.clone())));
	}
	let frontmatter_name = parsed
		.frontmatter
		.get("name")
		.and_then(FrontmatterValue::as_str)
		.map(str::to_string)
		.filter(|name| !name.is_empty());
	let name = frontmatter_name.unwrap_or(parent_dir_name);
	for error in validate_name(&name) {
		diagnostics.push(ResourceDiagnostic::warning(error, Some(path_string.clone())));
	}
	if !has_description {
		return LoadedSkill {
			skill: None,
			diagnostics,
		};
	}
	let disable_model_invocation = parsed
		.frontmatter
		.get("disable-model-invocation")
		.and_then(FrontmatterValue::as_bool)
		.unwrap_or(false);
	LoadedSkill {
		skill: Some(Skill {
			name,
			description: description.unwrap_or_default(),
			file_path: path_string.clone(),
			base_dir: skill_dir.clone(),
			source_info: create_skill_source_info(&path_string, &skill_dir, source),
			disable_model_invocation,
		}),
		diagnostics,
	}
}

fn escape_xml(value: &str) -> String {
	value
		.replace('&', "&amp;")
		.replace('<', "&lt;")
		.replace('>', "&gt;")
		.replace('"', "&quot;")
		.replace('\'', "&apos;")
}

/// Format skills for the system prompt (`read`, `bash`, or `indirect`).
pub fn format_skills_for_prompt(skills: &[Skill], file_read_tool: &str) -> String {
	let visible: Vec<&Skill> = skills.iter().filter(|skill| !skill.disable_model_invocation).collect();
	if visible.is_empty() {
		return String::new();
	}
	let mut lines = vec![
		String::new(),
		String::new(),
		"The following skills provide specialized instructions for specific tasks.".to_string(),
		match file_read_tool {
			"read" => "Use the read tool to load a skill's file when the task matches its description.".to_string(),
			"bash" => "Use bash to load a skill's file when the task matches its description.".to_string(),
			_ => "Load a skill's file when the task matches its description.".to_string(),
		},
		"Resolve relative paths against the skill's directory (parent of SKILL.md). Use absolute paths in tool calls."
			.to_string(),
		String::new(),
		"<available_skills>".to_string(),
	];
	for skill in visible {
		lines.push("  <skill>".to_string());
		lines.push(format!("    <name>{}</name>", escape_xml(&skill.name)));
		lines.push(format!(
			"    <description>{}</description>",
			escape_xml(&skill.description)
		));
		lines.push(format!("    <location>{}</location>", escape_xml(&skill.file_path)));
		lines.push("  </skill>".to_string());
	}
	lines.push("</available_skills>".to_string());
	lines.join("\n")
}

#[derive(Debug, Clone)]
pub struct LoadSkillsOptions {
	/// Working directory for project-local skills.
	pub cwd: String,
	/// Agent config directory for global skills.
	pub agent_dir: String,
	/// Explicit skill paths (files or directories).
	pub skill_paths: Vec<String>,
	/// Include default skills directories.
	pub include_defaults: bool,
}

pub fn load_skills(options: LoadSkillsOptions) -> LoadSkillsResult {
	let resolved_cwd = resolve_path(&options.cwd, "", &PathInputOptions::default());
	let agent_dir = if options.agent_dir.is_empty() {
		crate::config::get_agent_dir()
	} else {
		options.agent_dir.clone()
	};
	let resolved_agent_dir = resolve_path(&agent_dir, "", &PathInputOptions::default());
	let user_skills_dir = join_path(&resolved_agent_dir, "skills");
	let project_skills_dir = join_path(&join_path(&resolved_cwd, CONFIG_DIR_NAME), "skills");

	let mut skill_map: BTreeMap<String, Skill> = BTreeMap::new();
	let mut real_paths: HashSet<String> = HashSet::new();
	let mut all_diagnostics = Vec::new();
	let mut collision_diagnostics = Vec::new();

	let add_skills = |result: LoadSkillsResult,
	                  skill_map: &mut BTreeMap<String, Skill>,
	                  real_paths: &mut HashSet<String>,
	                  all_diagnostics: &mut Vec<ResourceDiagnostic>,
	                  collision_diagnostics: &mut Vec<ResourceDiagnostic>| {
		all_diagnostics.extend(result.diagnostics);
		for skill in result.skills {
			let real_path = get_resource_path_key(&skill.file_path);
			if real_paths.contains(&real_path) {
				continue;
			}
			if let Some(existing) = skill_map.get(&skill.name) {
				collision_diagnostics.push(ResourceDiagnostic::collision(ResourceCollision {
					resource_type: "skill".into(),
					name: skill.name.clone(),
					winner_path: existing.file_path.clone(),
					loser_path: skill.file_path.clone(),
					winner_source: None,
					loser_source: None,
				}));
			} else {
				real_paths.insert(real_path);
				skill_map.insert(skill.name.clone(), skill);
			}
		}
	};

	if options.include_defaults {
		add_skills(
			load_skills_from_dir_internal(
				Path::new(&user_skills_dir),
				"user",
				true,
				&ResourceIgnoreStack::default(),
			),
			&mut skill_map,
			&mut real_paths,
			&mut all_diagnostics,
			&mut collision_diagnostics,
		);
		add_skills(
			load_skills_from_dir_internal(
				Path::new(&project_skills_dir),
				"project",
				true,
				&ResourceIgnoreStack::default(),
			),
			&mut skill_map,
			&mut real_paths,
			&mut all_diagnostics,
			&mut collision_diagnostics,
		);
	}

	for raw_path in &options.skill_paths {
		let resolved = resolve_path(raw_path, &resolved_cwd, &PathInputOptions::default());
		if !Path::new(&resolved).exists() {
			all_diagnostics.push(ResourceDiagnostic::warning("skill path does not exist", Some(resolved)));
			continue;
		}
		let source = if !options.include_defaults {
			if is_path_within(&user_skills_dir, &resolved) {
				"user"
			} else if is_path_within(&project_skills_dir, &resolved) {
				"project"
			} else {
				"path"
			}
		} else {
			"path"
		};
		let path = Path::new(&resolved);
		if path.is_dir() {
			add_skills(
				load_skills_from_dir_internal(path, source, true, &ResourceIgnoreStack::default()),
				&mut skill_map,
				&mut real_paths,
				&mut all_diagnostics,
				&mut collision_diagnostics,
			);
		} else if path.is_file() && resolved.ends_with(".md") {
			let result = load_skill_from_file(path, source);
			if let Some(skill) = result.skill {
				add_skills(
					LoadSkillsResult {
						skills: vec![skill],
						diagnostics: result.diagnostics,
					},
					&mut skill_map,
					&mut real_paths,
					&mut all_diagnostics,
					&mut collision_diagnostics,
				);
			} else {
				all_diagnostics.extend(result.diagnostics);
			}
		} else {
			all_diagnostics.push(ResourceDiagnostic::warning(
				"skill path is not a markdown file",
				Some(resolved),
			));
		}
	}

	all_diagnostics.extend(collision_diagnostics);
	LoadSkillsResult {
		skills: skill_map.into_values().collect(),
		diagnostics: all_diagnostics,
	}
}

fn join_path(base: &str, child: &str) -> String {
	if base.is_empty() {
		child.to_string()
	} else {
		Path::new(base).join(child).to_string_lossy().into_owned()
	}
}

#[cfg(test)]
mod tests {
	use super::*;

	fn sample_skill(name: &str, disable: bool) -> Skill {
		Skill {
			name: name.into(),
			description: "does things".into(),
			file_path: format!("/skills/{name}/SKILL.md"),
			base_dir: format!("/skills/{name}"),
			source_info: create_skill_source_info("/skills/x/SKILL.md", "/skills/x", "user"),
			disable_model_invocation: disable,
		}
	}

	#[test]
	fn formats_visible_skills() {
		let skills = vec![sample_skill("alpha", false), sample_skill("hidden", true)];
		let prompt = format_skills_for_prompt(&skills, "read");
		assert!(prompt.contains("<name>alpha</name>"));
		assert!(!prompt.contains("hidden"));
		assert!(prompt.contains("Use the read tool"));
	}

	fn temp_dir(name: &str) -> PathBuf {
		let dir = std::env::temp_dir().join(format!("rusty-skills-{name}-{}", rand::random::<u64>()));
		let _ = std::fs::remove_dir_all(&dir);
		std::fs::create_dir_all(&dir).unwrap();
		dir
	}

	fn write_file(path: &Path, content: &str) {
		if let Some(parent) = path.parent() {
			std::fs::create_dir_all(parent).unwrap();
		}
		std::fs::write(path, content).unwrap();
	}

	fn load_dir(dir: &Path, source: &str) -> LoadSkillsResult {
		load_skills_from_dir(LoadSkillsFromDirOptions {
			dir: dir.to_string_lossy().into_owned(),
			source: source.into(),
		})
	}

	#[test]
	fn loads_skill_md_and_root_markdown() {
		let dir = temp_dir("basic");
		let nested = dir.join("nested");
		std::fs::create_dir_all(&nested).unwrap();
		std::fs::write(
			nested.join("SKILL.md"),
			"---\nname: nested-skill\ndescription: Nested skill\n---\nbody",
		)
		.unwrap();
		std::fs::write(dir.join("root.md"), "---\ndescription: Root prompt\n---\nbody").unwrap();
		let result = load_dir(&dir, "path");
		let names: Vec<&str> = result.skills.iter().map(|skill| skill.name.as_str()).collect();
		assert!(names.contains(&"nested-skill"));
		assert!(result.skills.iter().any(|skill| skill.description == "Root prompt"));
		let _ = std::fs::remove_dir_all(&dir);
	}

	#[test]
	fn loads_valid_skill_and_ignores_unknown_fields_and_name_mismatch() {
		let dir = temp_dir("valid");
		write_file(
			&dir.join("valid-skill/SKILL.md"),
			"---\nname: valid-skill\ndescription: A valid skill for testing purposes.\nunknown-field: ignored\n---\nbody",
		);
		let result = load_dir(&dir.join("valid-skill"), "test");
		assert_eq!(result.skills.len(), 1);
		assert_eq!(result.skills[0].name, "valid-skill");
		assert_eq!(result.skills[0].description, "A valid skill for testing purposes.");
		assert_eq!(result.skills[0].source_info.source, "test");
		assert_eq!(result.skills[0].source_info.scope, SourceScope::Temporary);
		assert!(result.diagnostics.is_empty());

		write_file(
			&dir.join("name-mismatch/SKILL.md"),
			"---\nname: different-name\ndescription: Different\n---\nbody",
		);
		let result = load_dir(&dir.join("name-mismatch"), "test");
		assert_eq!(result.skills.len(), 1);
		assert_eq!(result.skills[0].name, "different-name");
		assert!(
			!result
				.diagnostics
				.iter()
				.any(|diagnostic| diagnostic.message.contains("does not match parent directory"))
		);
		let _ = std::fs::remove_dir_all(&dir);
	}

	#[test]
	fn reports_invalid_names_long_names_and_consecutive_hyphens() {
		let dir = temp_dir("names");
		write_file(
			&dir.join("invalid/SKILL.md"),
			"---\nname: Invalid_Name\ndescription: Bad chars\n---\nbody",
		);
		let result = load_dir(&dir.join("invalid"), "test");
		assert_eq!(result.skills.len(), 1);
		assert!(
			result
				.diagnostics
				.iter()
				.any(|diagnostic| diagnostic.message.contains("invalid characters"))
		);

		let long_name = "a".repeat(65);
		write_file(
			&dir.join("long/SKILL.md"),
			&format!("---\nname: {long_name}\ndescription: Long\n---\nbody"),
		);
		let result = load_dir(&dir.join("long"), "test");
		assert_eq!(result.skills.len(), 1);
		assert!(
			result
				.diagnostics
				.iter()
				.any(|diagnostic| diagnostic.message.contains("exceeds 64 characters"))
		);

		write_file(
			&dir.join("hyphens/SKILL.md"),
			"---\nname: foo--bar\ndescription: Hyphens\n---\nbody",
		);
		let result = load_dir(&dir.join("hyphens"), "test");
		assert_eq!(result.skills.len(), 1);
		assert!(
			result
				.diagnostics
				.iter()
				.any(|diagnostic| diagnostic.message.contains("consecutive hyphens"))
		);
		let _ = std::fs::remove_dir_all(&dir);
	}

	#[test]
	fn skips_missing_description_and_reports_invalid_yaml() {
		let dir = temp_dir("invalid");
		write_file(
			&dir.join("missing/SKILL.md"),
			"---\nname: missing-description\n---\nbody",
		);
		let result = load_dir(&dir.join("missing"), "test");
		assert!(result.skills.is_empty());
		assert!(
			result
				.diagnostics
				.iter()
				.any(|diagnostic| diagnostic.message.contains("description is required"))
		);

		write_file(&dir.join("no-frontmatter/SKILL.md"), "# No Frontmatter\n\nbody");
		let result = load_dir(&dir.join("no-frontmatter"), "test");
		assert!(result.skills.is_empty());
		assert!(
			result
				.diagnostics
				.iter()
				.any(|diagnostic| diagnostic.message.contains("description is required"))
		);

		write_file(
			&dir.join("invalid-yaml/SKILL.md"),
			"---\nname: invalid-yaml\ndescription: [unclosed bracket\n---\nbody",
		);
		let result = load_dir(&dir.join("invalid-yaml"), "test");
		assert!(result.skills.is_empty());
		assert!(
			result
				.diagnostics
				.iter()
				.any(|diagnostic| diagnostic.message.contains("at line"))
		);
		let _ = std::fs::remove_dir_all(&dir);
	}

	#[test]
	fn loads_nested_skills_root_preference_and_multiline_descriptions() {
		let dir = temp_dir("nested");
		write_file(
			&dir.join("root/SKILL.md"),
			"---\nname: root-skill-preferred\ndescription: Root skill should win.\n---\nbody",
		);
		write_file(
			&dir.join("root/nested-child/SKILL.md"),
			"---\nname: nested-child\ndescription: Nested child\n---\nbody",
		);
		let result = load_dir(&dir.join("root"), "test");
		assert_eq!(result.skills.len(), 1);
		assert_eq!(result.skills[0].name, "root-skill-preferred");
		assert_eq!(result.skills[0].description, "Root skill should win.");
		assert!(result.diagnostics.is_empty());

		write_file(
			&dir.join("multiline/SKILL.md"),
			"---\nname: multiline-description\ndescription: |\n  This is a multiline description.\n  It spans multiple lines.\n---\nbody",
		);
		let result = load_dir(&dir.join("multiline"), "test");
		assert_eq!(result.skills.len(), 1);
		assert!(result.skills[0].description.contains('\n'));
		assert!(
			result.skills[0]
				.description
				.contains("This is a multiline description.")
		);
		assert!(result.diagnostics.is_empty());
		let _ = std::fs::remove_dir_all(&dir);
	}

	#[test]
	fn parses_disable_model_invocation_and_formats_xml() {
		let dir = temp_dir("disable");
		write_file(
			&dir.join("hidden/SKILL.md"),
			"---\nname: disable-model-invocation\ndescription: Hidden\ndisable-model-invocation: true\n---\nbody",
		);
		let result = load_dir(&dir.join("hidden"), "test");
		assert_eq!(result.skills.len(), 1);
		assert!(result.skills[0].disable_model_invocation);
		assert!(result.diagnostics.is_empty());
		assert_eq!(format_skills_for_prompt(&result.skills, "read"), "");

		let escaped = Skill {
			name: "test-skill".into(),
			description: "A skill with <special> & \"characters\".".into(),
			file_path: "/path/to/skill/SKILL.md".into(),
			base_dir: "/path/to/skill".into(),
			source_info: create_skill_source_info("/path/to/skill/SKILL.md", "/path/to/skill", "test"),
			disable_model_invocation: false,
		};
		let prompt = format_skills_for_prompt(&[escaped, sample_skill("visible", false)], "bash");
		assert!(prompt.contains("&lt;special&gt;"));
		assert!(prompt.contains("&amp;"));
		assert!(prompt.contains("&quot;characters&quot;"));
		assert!(prompt.contains("Use bash to load a skill's file"));
		let _ = std::fs::remove_dir_all(&dir);
	}

	#[test]
	fn loads_explicit_paths_warns_for_missing_and_detects_collisions() {
		let dir = temp_dir("paths");
		let cwd = dir.join("project");
		let agent_dir = dir.join("agent");
		std::fs::create_dir_all(&cwd).unwrap();
		std::fs::create_dir_all(&agent_dir).unwrap();
		write_file(
			&dir.join("valid/SKILL.md"),
			"---\nname: valid-skill\ndescription: Valid\n---\nbody",
		);
		let result = load_skills(LoadSkillsOptions {
			cwd: cwd.to_string_lossy().into_owned(),
			agent_dir: agent_dir.to_string_lossy().into_owned(),
			skill_paths: vec![dir.join("valid").to_string_lossy().into_owned()],
			include_defaults: true,
		});
		assert_eq!(result.skills.len(), 1);
		assert_eq!(result.skills[0].source_info.scope, SourceScope::Temporary);
		assert!(result.diagnostics.is_empty());

		let missing = dir.join("missing-path");
		let result = load_skills(LoadSkillsOptions {
			cwd: cwd.to_string_lossy().into_owned(),
			agent_dir: agent_dir.to_string_lossy().into_owned(),
			skill_paths: vec![missing.to_string_lossy().into_owned()],
			include_defaults: true,
		});
		assert!(result.skills.is_empty());
		assert!(
			result
				.diagnostics
				.iter()
				.any(|diagnostic| diagnostic.message.contains("does not exist"))
		);

		write_file(
			&dir.join("first/calendar/SKILL.md"),
			"---\nname: calendar\ndescription: First\n---\nbody",
		);
		write_file(
			&dir.join("second/calendar/SKILL.md"),
			"---\nname: calendar\ndescription: Second\n---\nbody",
		);
		let result = load_skills(LoadSkillsOptions {
			cwd: cwd.to_string_lossy().into_owned(),
			agent_dir: agent_dir.to_string_lossy().into_owned(),
			skill_paths: vec![
				dir.join("first").to_string_lossy().into_owned(),
				dir.join("second").to_string_lossy().into_owned(),
			],
			include_defaults: true,
		});
		assert_eq!(result.skills.len(), 1);
		assert_eq!(result.skills[0].description, "First");
		assert!(result.diagnostics.iter().any(|diagnostic| diagnostic.diagnostic_type
			== crate::core::diagnostics::DiagnosticType::Collision
			&& diagnostic.message.contains("collision")));
		let _ = std::fs::remove_dir_all(&dir);
	}

	#[test]
	fn honors_gitignore_ignore_and_fdignore_files() {
		let dir = temp_dir("ignore");
		write_file(&dir.join(".gitignore"), "ignored/\n");
		write_file(
			&dir.join("ignored/SKILL.md"),
			"---\nname: ignored-skill\ndescription: Should not load\n---\nbody",
		);
		write_file(
			&dir.join("kept/SKILL.md"),
			"---\nname: kept-skill\ndescription: Should load\n---\nbody",
		);
		write_file(&dir.join(".ignore"), "root-skip.md\n");
		write_file(&dir.join("root-skip.md"), "---\ndescription: Skip\n---\nbody");
		write_file(&dir.join(".fdignore"), "fd-skip.md\n");
		write_file(&dir.join("fd-skip.md"), "---\ndescription: Skip\n---\nbody");
		write_file(&dir.join("root-kept.md"), "---\ndescription: Kept\n---\nbody");
		let result = load_dir(&dir, "test");
		let names: Vec<&str> = result.skills.iter().map(|skill| skill.name.as_str()).collect();
		assert!(names.contains(&"kept-skill"));
		assert!(!names.contains(&"ignored-skill"));
		assert!(result.skills.iter().all(|skill| skill.description != "Skip"));
		assert!(result.skills.iter().any(|skill| skill.description == "Should load"));
		let _ = std::fs::remove_dir_all(&dir);
	}
}
