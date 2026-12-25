//! Port of `packages/coding-agent/src/core/tools/renderers/index.ts`.
//!
//! Built-in tool renderers without the tool implementations or their parameter schemas.

#[path = "bash.rs"]
pub mod bash;
#[path = "edit.rs"]
pub mod edit;
#[path = "find.rs"]
pub mod find;
#[path = "grep.rs"]
pub mod grep;
#[path = "ls.rs"]
pub mod ls;
#[path = "read.rs"]
pub mod read;
#[path = "types.rs"]
pub mod types;
#[path = "write.rs"]
pub mod write;

use std::collections::HashMap;

pub use self::bash::{BASH_UPDATE_THROTTLE_MS, create_shell_renderers};
pub use self::edit::edit_renderers;
pub use self::find::find_renderers;
pub use self::grep::grep_renderers;
pub use self::ls::ls_renderers;
pub use self::read::read_renderers;
pub use self::types::{RenderShell, ToolRenderResultOptions, ToolRenderers};
pub use self::write::write_renderers;

/// Renderers for every built-in tool, keyed by tool name.
pub fn create_all_tool_renderers() -> HashMap<&'static str, ToolRenderers> {
	HashMap::from([
		("read", read_renderers()),
		("bash", create_shell_renderers("$")),
		("powershell", create_shell_renderers("PS>")),
		("edit", edit_renderers()),
		("write", write_renderers()),
		("grep", grep_renderers()),
		("find", find_renderers()),
		("ls", ls_renderers()),
	])
}

/// Merge built-in renderers into a tool definition that does not supply its own.
pub fn with_built_in_renderers(tool_name: &str, definition: Option<ToolRenderers>) -> Option<ToolRenderers> {
	let built_in = create_all_tool_renderers().remove(tool_name);
	let Some(definition) = definition else {
		return built_in;
	};
	let Some(built_in) = built_in else {
		return Some(definition);
	};
	Some(ToolRenderers {
		render_shell: definition.render_shell,
		render_call: definition.render_call.or(built_in.render_call),
		render_result: definition.render_result.or(built_in.render_result),
	})
}
