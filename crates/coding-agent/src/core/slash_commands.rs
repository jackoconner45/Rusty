//! Port of `packages/coding-agent/src/core/slash-commands.ts`.

use crate::core::source_info::SourceInfo;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SlashCommandSource {
	Extension,
	Prompt,
	Skill,
}

impl SlashCommandSource {
	pub fn as_str(self) -> &'static str {
		match self {
			SlashCommandSource::Extension => "extension",
			SlashCommandSource::Prompt => "prompt",
			SlashCommandSource::Skill => "skill",
		}
	}
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SlashCommandInfo {
	pub name: String,
	pub description: Option<String>,
	pub source: SlashCommandSource,
	pub source_info: SourceInfo,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BuiltinSlashCommand {
	pub name: &'static str,
	pub description: &'static str,
	pub argument_hint: Option<&'static str>,
}

/// Built-in slash commands, in the reference's order.
pub const BUILTIN_SLASH_COMMANDS: &[BuiltinSlashCommand] = &[
	BuiltinSlashCommand {
		name: "settings",
		description: "Open settings menu",
		argument_hint: None,
	},
	BuiltinSlashCommand {
		name: "model",
		description: "Select model (opens selector UI)",
		argument_hint: Some("<provider/model>"),
	},
	BuiltinSlashCommand {
		name: "tree",
		description: "Navigate session tree (switch branches)",
		argument_hint: None,
	},
	BuiltinSlashCommand {
		name: "thinking",
		description: "Set thinking level",
		argument_hint: Some("<level>"),
	},
	BuiltinSlashCommand {
		name: "scoped-models",
		description: "Enable/disable models for Ctrl+P cycling",
		argument_hint: None,
	},
	BuiltinSlashCommand {
		name: "export",
		description: "Export session (HTML default, or specify path: .html/.jsonl)",
		argument_hint: None,
	},
	BuiltinSlashCommand {
		name: "import",
		description: "Import a JSONL session, preserving its ID and working directory",
		argument_hint: None,
	},
	BuiltinSlashCommand {
		name: "share",
		description: "Share session via a Radius artifact or a GitHub gist",
		argument_hint: None,
	},
	BuiltinSlashCommand {
		name: "bug",
		description: "Report a bug to the Rusty developers",
		argument_hint: Some("<description>"),
	},
	BuiltinSlashCommand {
		name: "copy",
		description: "Copy last agent message to clipboard",
		argument_hint: None,
	},
	BuiltinSlashCommand {
		name: "name",
		description: "Set session display name",
		argument_hint: None,
	},
	BuiltinSlashCommand {
		name: "session",
		description: "Show session info and stats",
		argument_hint: None,
	},
	BuiltinSlashCommand {
		name: "changelog",
		description: "Show changelog entries",
		argument_hint: None,
	},
	BuiltinSlashCommand {
		name: "hotkeys",
		description: "Show all keyboard shortcuts",
		argument_hint: None,
	},
	BuiltinSlashCommand {
		name: "fork",
		description: "Create a new fork from a previous user message",
		argument_hint: None,
	},
	BuiltinSlashCommand {
		name: "clone",
		description: "Duplicate the current session at the current position",
		argument_hint: None,
	},
	BuiltinSlashCommand {
		name: "trust",
		description: "Save project trust decision for future sessions",
		argument_hint: None,
	},
	BuiltinSlashCommand {
		name: "login",
		description: "Configure provider authentication",
		argument_hint: Some("<provider>"),
	},
	BuiltinSlashCommand {
		name: "logout",
		description: "Remove provider authentication",
		argument_hint: None,
	},
	BuiltinSlashCommand {
		name: "new",
		description: "Start a new session",
		argument_hint: None,
	},
	BuiltinSlashCommand {
		name: "compact",
		description: "Manually compact the session context",
		argument_hint: None,
	},
	BuiltinSlashCommand {
		name: "resume",
		description: "Resume another session",
		argument_hint: None,
	},
	BuiltinSlashCommand {
		name: "reload",
		description: "Reload keybindings, extensions, skills, prompts, themes, and context files",
		argument_hint: None,
	},
	BuiltinSlashCommand {
		name: "quit",
		description: "Quit Rusty",
		argument_hint: None,
	},
];

#[cfg(test)]
mod tests {
	use super::*;
	use crate::core::source_info::{SourceInfo, SourceOrigin, SourceScope};

	#[test]
	fn builtin_commands_keep_reference_order_and_branding() {
		assert_eq!(BUILTIN_SLASH_COMMANDS[0].name, "settings");
		assert_eq!(BUILTIN_SLASH_COMMANDS[1].argument_hint, Some("<provider/model>"));
		assert_eq!(BUILTIN_SLASH_COMMANDS.last().unwrap().name, "quit");
		assert_eq!(BUILTIN_SLASH_COMMANDS.last().unwrap().description, "Quit Rusty");
		assert_eq!(BUILTIN_SLASH_COMMANDS.len(), 24);
	}

	#[test]
	fn command_sources_use_wire_names() {
		assert_eq!(SlashCommandSource::Extension.as_str(), "extension");
		assert_eq!(SlashCommandSource::Prompt.as_str(), "prompt");
		assert_eq!(SlashCommandSource::Skill.as_str(), "skill");
		let info = SlashCommandInfo {
			name: "review".into(),
			description: Some("Review".into()),
			source: SlashCommandSource::Prompt,
			source_info: SourceInfo {
				path: "/tmp/review.md".into(),
				source: "local".into(),
				scope: SourceScope::Project,
				origin: SourceOrigin::TopLevel,
				base_dir: None,
				changelog_path: None,
			},
		};
		assert_eq!(info.source.as_str(), "prompt");
	}
}
