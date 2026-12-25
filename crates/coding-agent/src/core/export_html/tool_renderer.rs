//! Port of `packages/coding-agent/src/core/export-html/tool-renderer.ts`.
//!
//! Renders custom tool calls and results to HTML by invoking their TUI
//! renderers and converting the ANSI output to HTML. Extension tools are out of
//! scope for Rusty, so this adapter takes an embedder-supplied
//! [`ToolRenderers`] instead of resolving extension definitions.

use std::collections::HashMap;
use std::sync::Arc;

use rusty_ai::ContentBlock;
use rusty_tui::tui::Component;
use serde_json::Value;

use super::ansi_to_html::{ansi_lines_to_html, strip_ansi_escapes};
use super::{RenderedToolResult, ToolHtmlRenderer};

/// Keybinding hint formatting supplied by the embedder (the interactive mode
/// owns the real keybinding table).
pub type KeyTextFn = Arc<dyn Fn(&str) -> String + Send + Sync>;
pub type KeyHintFn = Arc<dyn Fn(&str, &str) -> String + Send + Sync>;
pub type ToolRendererLookup = Arc<dyn Fn(&str) -> Option<Arc<dyn ToolRenderers>> + Send + Sync>;

#[derive(Clone)]
pub struct KeybindingHints {
	pub key_text: KeyTextFn,
	pub key_hint: KeyHintFn,
}

impl Default for KeybindingHints {
	fn default() -> Self {
		Self {
			key_text: Arc::new(|key_id: &str| key_id.to_string()),
			key_hint: Arc::new(|key_id: &str, description: &str| format!("{key_id} {description}")),
		}
	}
}

impl std::fmt::Debug for KeybindingHints {
	fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
		formatter.write_str("KeybindingHints")
	}
}

/// Render context passed to tool renderers, mirroring `ToolRenderContext`.
pub struct ToolRenderContext {
	pub args: Value,
	pub tool_call_id: String,
	pub state: Value,
	pub cwd: String,
	pub execution_started: bool,
	pub args_complete: bool,
	pub is_partial: bool,
	pub expanded: bool,
	pub show_images: bool,
	pub is_error: bool,
	pub duration_ms: Option<f64>,
	pub output_pad: f64,
	pub keybinding_hints: KeybindingHints,
}

impl ToolRenderContext {
	pub fn key_text(&self, key_id: &str) -> String {
		(self.keybinding_hints.key_text)(key_id)
	}

	pub fn key_hint(&self, key_id: &str, description: &str) -> String {
		(self.keybinding_hints.key_hint)(key_id, description)
	}
}

#[derive(Clone, Debug, Default)]
pub struct ToolRenderResultOptions {
	pub expanded: bool,
	pub is_partial: bool,
}

#[derive(Clone, Debug, Default)]
pub struct AgentToolResult {
	pub content: Vec<ContentBlock>,
	pub details: Value,
	pub is_error: bool,
}

/// Tool renderers resolved by the embedder (extension definitions are absent).
pub trait ToolRenderers: Send + Sync {
	fn render_call(&self, args: &Value, ctx: &mut ToolRenderContext) -> Option<Box<dyn Component>>;
	fn render_result(
		&self,
		result: &AgentToolResult,
		options: &ToolRenderResultOptions,
		ctx: &mut ToolRenderContext,
	) -> Option<Box<dyn Component>>;
}

/// Dependencies for [`create_tool_html_renderer`].
pub struct ToolHtmlRendererDeps {
	pub get_tool_renderers: ToolRendererLookup,
	pub cwd: String,
	pub width: usize,
	pub keybinding_hints: KeybindingHints,
}

fn is_blank_rendered_line(line: &str) -> bool {
	strip_ansi_escapes(line).trim().is_empty()
}

fn trim_rendered_result_lines(lines: &[String]) -> Vec<String> {
	let mut start = 0;
	let mut end = lines.len();
	while start < end && is_blank_rendered_line(&lines[start]) {
		start += 1;
	}
	while end > start && is_blank_rendered_line(&lines[end - 1]) {
		end -= 1;
	}
	lines[start..end].to_vec()
}

struct ToolHtmlRendererImpl {
	deps: ToolHtmlRendererDeps,
	rendered_states: std::sync::Mutex<HashMap<String, Value>>,
	rendered_args: std::sync::Mutex<HashMap<String, Value>>,
}

impl ToolHtmlRendererImpl {
	fn state(&self, tool_call_id: &str) -> Value {
		let mut states = self.rendered_states.lock().expect("renderer state lock");
		states
			.entry(tool_call_id.to_string())
			.or_insert_with(|| Value::Object(Default::default()))
			.clone()
	}

	fn context(&self, tool_call_id: &str, expanded: bool, is_partial: bool, is_error: bool) -> ToolRenderContext {
		let args = self
			.rendered_args
			.lock()
			.expect("renderer args lock")
			.get(tool_call_id)
			.cloned()
			.unwrap_or(Value::Null);
		ToolRenderContext {
			args,
			tool_call_id: tool_call_id.to_string(),
			state: self.state(tool_call_id),
			cwd: self.deps.cwd.clone(),
			execution_started: true,
			args_complete: true,
			is_partial,
			expanded,
			show_images: false,
			is_error,
			duration_ms: None,
			output_pad: 1.0,
			keybinding_hints: self.deps.keybinding_hints.clone(),
		}
	}
}

impl ToolHtmlRenderer for ToolHtmlRendererImpl {
	fn render_call(&self, tool_call_id: &str, tool_name: &str, args: &Value) -> Option<String> {
		self.rendered_args
			.lock()
			.ok()?
			.insert(tool_call_id.to_string(), args.clone());
		let renderers = (self.deps.get_tool_renderers)(tool_name)?;
		let width = self.deps.width;
		let mut context = self.context(tool_call_id, false, true, false);
		let lines = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
			let mut component = renderers.render_call(args, &mut context)?;
			Some(component.render(width))
		}))
		.ok()
		.flatten()?;
		Some(ansi_lines_to_html(&lines))
	}

	fn render_result(
		&self,
		tool_call_id: &str,
		tool_name: &str,
		result: &[ContentBlock],
		details: &Value,
		is_error: bool,
	) -> Option<RenderedToolResult> {
		let renderers = (self.deps.get_tool_renderers)(tool_name)?;
		let agent_result = AgentToolResult {
			content: result.to_vec(),
			details: details.clone(),
			is_error,
		};

		let width = self.deps.width;
		let render = |expanded: bool| -> Option<String> {
			let mut context = self.context(tool_call_id, expanded, false, is_error);
			let lines = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
				let mut component = renderers.render_result(
					&agent_result,
					&ToolRenderResultOptions {
						expanded,
						is_partial: false,
					},
					&mut context,
				)?;
				Some(trim_rendered_result_lines(&component.render(width)))
			}))
			.ok()
			.flatten()?;
			Some(ansi_lines_to_html(&lines))
		};
		let collapsed = render(false)?;
		let expanded = render(true)?;

		Some(RenderedToolResult {
			collapsed: if !collapsed.is_empty() && collapsed != expanded {
				Some(collapsed)
			} else {
				None
			},
			expanded: Some(expanded),
		})
	}
}

/// Create a tool HTML renderer over embedder-supplied tool renderers.
pub fn create_tool_html_renderer(deps: ToolHtmlRendererDeps) -> Arc<dyn ToolHtmlRenderer> {
	Arc::new(ToolHtmlRendererImpl {
		deps,
		rendered_states: std::sync::Mutex::new(HashMap::new()),
		rendered_args: std::sync::Mutex::new(HashMap::new()),
	})
}
