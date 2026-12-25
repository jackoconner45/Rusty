//! Port of `packages/coding-agent/src/core/tools/powershell.ts`.

use serde_json::Value;

use crate::core::tools::bash::{BashTool, BashToolOptions, bash_parameters};
use crate::core::tools::tool::AgentTool;
use crate::core::tools::tool_definition_wrapper::{ToolDefinition, create_tool_definition_from_agent_tool};

pub const POWERSHELL_TOOL_SNIPPET: &str = "Execute PowerShell commands";
pub const POWERSHELL_TOOL_GUIDELINES: &[&str] =
	&["You can inspect RUSTY_* environment variables for current model and session details."];

pub type PowerShellToolOptions = BashToolOptions;

pub fn powershell_parameters() -> Value {
	bash_parameters()
}

pub fn powershell_description() -> String {
	crate::core::tools::bash::bash_description().replace("bash", "PowerShell")
}

/// Build the PowerShell tool (Windows-only shell lookup at execution time).
pub fn create_power_shell_tool(cwd: &str, options: Option<&PowerShellToolOptions>) -> BashTool {
	BashTool::new_powershell(cwd, options)
}

pub fn create_power_shell_tool_definition(cwd: &str, options: Option<&PowerShellToolOptions>) -> ToolDefinition {
	let tool: std::sync::Arc<dyn AgentTool> = std::sync::Arc::new(create_power_shell_tool(cwd, options));
	let mut definition = create_tool_definition_from_agent_tool(tool);
	definition.prompt_snippet = Some(POWERSHELL_TOOL_SNIPPET.to_string());
	definition.prompt_guidelines = if options
		.and_then(|options| options.expose_session_environment)
		.unwrap_or(true)
	{
		POWERSHELL_TOOL_GUIDELINES
			.iter()
			.map(|line| (*line).to_string())
			.collect()
	} else {
		Vec::new()
	};
	definition.description = crate::core::tools::bash::bash_description();
	definition
}
