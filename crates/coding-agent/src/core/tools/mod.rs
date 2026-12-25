//! Port of `packages/coding-agent/src/core/tools`.
//!
//! The `AgentTool` contract lives in [`tool`] until `rusty-agent` exposes it.

pub mod bash;
pub mod edit;
pub mod edit_diff;
pub mod file_mutation_queue;
pub mod find;
pub mod grep;
pub mod ls;
pub mod output_accumulator;
pub mod path_utils;
pub mod powershell;
pub mod read;
pub mod render_utils;
#[path = "renderers/index.rs"]
pub mod renderers;
pub mod tool;
pub mod tool_definition_wrapper;
pub mod truncate;
pub mod write;

pub use bash::BashTool;
pub use bash::BashToolOptions;
pub use edit::EditTool;
pub use find::FindTool;
pub use grep::GrepTool;
pub use ls::LsTool;
pub use powershell::{
	PowerShellToolOptions, create_power_shell_tool, create_power_shell_tool_definition, powershell_parameters,
};
pub use read::ReadTool;
pub use tool::{AgentTool, ToolContext, ToolError, ToolResult, ToolUpdateCallback};
pub use truncate::{TruncationOptions, TruncationResult, format_size, truncate_head, truncate_line, truncate_tail};
pub use write::WriteTool;

use std::collections::HashMap;
use std::sync::Arc;

use crate::core::tools::tool_definition_wrapper::{ToolDefinition, create_tool_definition_from_agent_tool};
use rusty_ai::model_schema::ModelImageResizeOptions;
use rusty_ai::types::{ConstrainedSamplingConfig, StrictMode};

#[derive(Debug, Clone, Default)]
pub struct ReadToolOptions {
	pub auto_resize_images: Option<bool>,
	pub resize_options: Option<ModelImageResizeOptions>,
}

#[derive(Debug, Clone, Default)]
pub struct EditToolOptions {}

#[derive(Debug, Clone, Default)]
pub struct WriteToolOptions {}

#[derive(Debug, Clone, Default)]
pub struct GrepToolOptions {}

#[derive(Debug, Clone, Default)]
pub struct FindToolOptions {}

#[derive(Debug, Clone, Default)]
pub struct LsToolOptions {}

#[derive(Debug, Clone, Default)]
pub struct ToolsOptions {
	pub read: Option<ReadToolOptions>,
	pub bash: Option<BashToolOptions>,
	pub powershell: Option<PowerShellToolOptions>,
	pub write: Option<WriteToolOptions>,
	pub edit: Option<EditToolOptions>,
	pub grep: Option<GrepToolOptions>,
	pub find: Option<FindToolOptions>,
	pub ls: Option<LsToolOptions>,
}

pub struct AllToolDefinitions {
	pub read: ToolDefinition,
	pub bash: ToolDefinition,
	pub powershell: ToolDefinition,
	pub edit: ToolDefinition,
	pub write: ToolDefinition,
	pub grep: ToolDefinition,
	pub find: ToolDefinition,
	pub ls: ToolDefinition,
}

pub struct AllTools {
	pub read: Arc<dyn AgentTool>,
	pub bash: Arc<dyn AgentTool>,
	pub powershell: Arc<dyn AgentTool>,
	pub edit: Arc<dyn AgentTool>,
	pub write: Arc<dyn AgentTool>,
	pub grep: Arc<dyn AgentTool>,
	pub find: Arc<dyn AgentTool>,
	pub ls: Arc<dyn AgentTool>,
}

pub fn create_read_tool(cwd: &str, options: Option<&ReadToolOptions>) -> Arc<dyn AgentTool> {
	Arc::new(ReadTool::with_options(cwd, options))
}

pub fn create_bash_tool(cwd: &str, options: Option<&BashToolOptions>) -> Arc<dyn AgentTool> {
	Arc::new(BashTool::with_options(cwd, options))
}

pub fn create_edit_tool(cwd: &str, _options: Option<&EditToolOptions>) -> Arc<dyn AgentTool> {
	Arc::new(EditTool::new(cwd))
}

pub fn create_write_tool(cwd: &str, _options: Option<&WriteToolOptions>) -> Arc<dyn AgentTool> {
	Arc::new(WriteTool::new(cwd))
}

pub fn create_grep_tool(cwd: &str, _options: Option<&GrepToolOptions>) -> Arc<dyn AgentTool> {
	Arc::new(GrepTool::new(cwd))
}

pub fn create_find_tool(cwd: &str, _options: Option<&FindToolOptions>) -> Arc<dyn AgentTool> {
	Arc::new(FindTool::new(cwd))
}

pub fn create_ls_tool(cwd: &str, _options: Option<&LsToolOptions>) -> Arc<dyn AgentTool> {
	Arc::new(LsTool::new(cwd))
}

/// Provider-side constrained sampling defaults declared by the reference built-in tools.
pub(crate) fn default_constrained_sampling(name: &str) -> Option<ConstrainedSamplingConfig> {
	match name {
		"read" | "bash" | "edit" | "write" => Some(ConstrainedSamplingConfig::JsonSchema {
			strict: StrictMode::Prefer,
		}),
		_ => None,
	}
}

fn definition_for(tool: Arc<dyn AgentTool>, snippet: &str, guidelines: &[&str]) -> ToolDefinition {
	let mut definition = create_tool_definition_from_agent_tool(tool);
	definition.prompt_snippet = Some(snippet.to_string());
	definition.prompt_guidelines = guidelines.iter().map(|line| (*line).to_string()).collect();
	definition
}

pub fn create_read_tool_definition(cwd: &str, options: Option<&ReadToolOptions>) -> ToolDefinition {
	definition_for(
		create_read_tool(cwd, options),
		read::READ_TOOL_SNIPPET,
		read::READ_TOOL_GUIDELINES,
	)
}

pub fn create_bash_tool_definition(cwd: &str, options: Option<&BashToolOptions>) -> ToolDefinition {
	let expose = options
		.and_then(|options| options.expose_session_environment)
		.unwrap_or(true);
	let guidelines: &[&str] = if expose { bash::BASH_TOOL_GUIDELINES } else { &[] };
	definition_for(create_bash_tool(cwd, options), bash::BASH_TOOL_SNIPPET, guidelines)
}

pub fn create_edit_tool_definition(cwd: &str, options: Option<&EditToolOptions>) -> ToolDefinition {
	definition_for(
		create_edit_tool(cwd, options),
		edit::EDIT_TOOL_SNIPPET,
		edit::EDIT_TOOL_GUIDELINES,
	)
}

pub fn create_write_tool_definition(cwd: &str, options: Option<&WriteToolOptions>) -> ToolDefinition {
	definition_for(
		create_write_tool(cwd, options),
		write::WRITE_TOOL_SNIPPET,
		write::WRITE_TOOL_GUIDELINES,
	)
}

pub fn create_grep_tool_definition(cwd: &str, options: Option<&GrepToolOptions>) -> ToolDefinition {
	let tool = create_grep_tool(cwd, options);
	definition_for(tool, grep::GREP_TOOL_SNIPPET, &[])
}

pub fn create_find_tool_definition(cwd: &str, options: Option<&FindToolOptions>) -> ToolDefinition {
	let tool = create_find_tool(cwd, options);
	definition_for(tool, find::FIND_TOOL_SNIPPET, &[])
}

pub fn create_ls_tool_definition(cwd: &str, options: Option<&LsToolOptions>) -> ToolDefinition {
	let tool = create_ls_tool(cwd, options);
	definition_for(tool, ls::LS_TOOL_SNIPPET, &[])
}

pub fn create_all_tool_definitions(cwd: &str, options: Option<&ToolsOptions>) -> AllToolDefinitions {
	AllToolDefinitions {
		read: create_read_tool_definition(cwd, options.and_then(|options| options.read.as_ref())),
		bash: create_bash_tool_definition(cwd, options.and_then(|options| options.bash.as_ref())),
		powershell: create_power_shell_tool_definition(cwd, options.and_then(|options| options.powershell.as_ref())),
		edit: create_edit_tool_definition(cwd, options.and_then(|options| options.edit.as_ref())),
		write: create_write_tool_definition(cwd, options.and_then(|options| options.write.as_ref())),
		grep: create_grep_tool_definition(cwd, options.and_then(|options| options.grep.as_ref())),
		find: create_find_tool_definition(cwd, options.and_then(|options| options.find.as_ref())),
		ls: create_ls_tool_definition(cwd, options.and_then(|options| options.ls.as_ref())),
	}
}

pub fn create_coding_tool_definitions(cwd: &str, options: Option<&ToolsOptions>) -> Vec<ToolDefinition> {
	let all = create_all_tool_definitions(cwd, options);
	vec![all.read, all.bash, all.edit, all.write]
}

pub fn create_read_only_tool_definitions(cwd: &str, options: Option<&ToolsOptions>) -> Vec<ToolDefinition> {
	let all = create_all_tool_definitions(cwd, options);
	vec![all.read, all.grep, all.find, all.ls]
}

pub fn create_all_tool_definitions_map(
	cwd: &str,
	options: Option<&ToolsOptions>,
) -> HashMap<&'static str, ToolDefinition> {
	let all = create_all_tool_definitions(cwd, options);
	HashMap::from([
		("read", all.read),
		("bash", all.bash),
		("powershell", all.powershell),
		("edit", all.edit),
		("write", all.write),
		("grep", all.grep),
		("find", all.find),
		("ls", all.ls),
	])
}

pub fn create_coding_tools(cwd: &str, options: Option<&ToolsOptions>) -> Vec<Arc<dyn AgentTool>> {
	vec![
		create_read_tool(cwd, options.and_then(|options| options.read.as_ref())),
		create_bash_tool(cwd, options.and_then(|options| options.bash.as_ref())),
		create_edit_tool(cwd, options.and_then(|options| options.edit.as_ref())),
		create_write_tool(cwd, options.and_then(|options| options.write.as_ref())),
	]
}

pub fn create_read_only_tools(cwd: &str, options: Option<&ToolsOptions>) -> Vec<Arc<dyn AgentTool>> {
	vec![
		create_read_tool(cwd, options.and_then(|options| options.read.as_ref())),
		create_grep_tool(cwd, options.and_then(|options| options.grep.as_ref())),
		create_find_tool(cwd, options.and_then(|options| options.find.as_ref())),
		create_ls_tool(cwd, options.and_then(|options| options.ls.as_ref())),
	]
}

pub fn create_all_tools(cwd: &str, options: Option<&ToolsOptions>) -> AllTools {
	AllTools {
		read: create_read_tool(cwd, options.and_then(|options| options.read.as_ref())),
		bash: create_bash_tool(cwd, options.and_then(|options| options.bash.as_ref())),
		powershell: Arc::new(create_power_shell_tool(
			cwd,
			options.and_then(|options| options.powershell.as_ref()),
		)),
		edit: create_edit_tool(cwd, options.and_then(|options| options.edit.as_ref())),
		write: create_write_tool(cwd, options.and_then(|options| options.write.as_ref())),
		grep: create_grep_tool(cwd, options.and_then(|options| options.grep.as_ref())),
		find: create_find_tool(cwd, options.and_then(|options| options.find.as_ref())),
		ls: create_ls_tool(cwd, options.and_then(|options| options.ls.as_ref())),
	}
}

pub fn create_tool_definition(
	tool_name: &str,
	cwd: &str,
	options: Option<&ToolsOptions>,
) -> Result<ToolDefinition, String> {
	let all = create_all_tool_definitions(cwd, options);
	match tool_name {
		"read" => Ok(all.read),
		"bash" => Ok(all.bash),
		"powershell" => Ok(all.powershell),
		"edit" => Ok(all.edit),
		"write" => Ok(all.write),
		"grep" => Ok(all.grep),
		"find" => Ok(all.find),
		"ls" => Ok(all.ls),
		_ => Err(format!("Unknown tool name: {tool_name}")),
	}
}

pub fn create_tool(tool_name: &str, cwd: &str, options: Option<&ToolsOptions>) -> Result<Arc<dyn AgentTool>, String> {
	let all = create_all_tools(cwd, options);
	match tool_name {
		"read" => Ok(all.read),
		"bash" => Ok(all.bash),
		"powershell" => Ok(all.powershell),
		"edit" => Ok(all.edit),
		"write" => Ok(all.write),
		"grep" => Ok(all.grep),
		"find" => Ok(all.find),
		"ls" => Ok(all.ls),
		_ => Err(format!("Unknown tool name: {tool_name}")),
	}
}

pub use crate::core::tools::file_mutation_queue::with_file_mutation_queue;
