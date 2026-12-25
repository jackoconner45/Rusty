//! Tool renderer/definition type surface.
//!
//! Mirrors the reference `ToolRenderContext`, `ToolRenderers` and `ToolRenderResultOptions`
//! shapes used by built-in and extension-registered tool renderers.

use std::any::Any;
use std::cell::RefCell;
use std::rc::Rc;
use std::sync::Arc;

use rusty_tui::tui::Component;
use serde_json::Value;

use crate::core::tools::tool::ToolResult;
use crate::modes::interactive::components::keybinding_hints;
use crate::modes::interactive::theme::theme::Theme;

pub type RenderCallFn = Arc<dyn Fn(&Value, &Theme, &mut ToolRenderContext) -> Box<dyn Component> + Send + Sync>;

pub type RenderResultFn = Arc<
	dyn Fn(&ToolResult, &ToolRenderResultOptions, &Theme, &mut ToolRenderContext) -> Box<dyn Component> + Send + Sync,
>;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RenderShell {
	Default,
	SelfRenderer,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ToolRenderResultOptions {
	pub expanded: bool,
	pub is_partial: bool,
}

#[derive(Clone, Default)]
pub struct ToolRenderers {
	pub render_shell: Option<RenderShell>,
	pub render_call: Option<RenderCallFn>,
	pub render_result: Option<RenderResultFn>,
}

pub type RenderState = Rc<RefCell<Box<dyn Any>>>;

/// Context passed to tool renderers.
pub struct ToolRenderContext {
	pub args: Value,
	pub tool_call_id: String,
	pub invalidate: Rc<dyn Fn()>,
	pub last_component: Option<Box<dyn Component>>,
	pub state: RenderState,
	pub cwd: String,
	pub execution_started: bool,
	pub args_complete: bool,
	pub is_partial: bool,
	pub expanded: bool,
	pub show_images: bool,
	pub is_error: bool,
	pub duration_ms: Option<f64>,
	pub output_pad: f64,
	pub key_text: KeyTextFn,
	pub key_hint: KeyHintFn,
}

pub type KeyTextFn = Arc<dyn Fn(&str) -> String + Send + Sync>;
pub type KeyHintFn = Arc<dyn Fn(&str, &str) -> String + Send + Sync>;

impl Default for ToolRenderContext {
	fn default() -> Self {
		Self {
			args: Value::Null,
			tool_call_id: String::new(),
			invalidate: Rc::new(|| {}),
			last_component: None,
			state: Rc::new(RefCell::new(Box::new(()))),
			cwd: String::new(),
			execution_started: false,
			args_complete: false,
			is_partial: false,
			expanded: false,
			show_images: false,
			is_error: false,
			duration_ms: None,
			output_pad: 1.0,
			key_text: Arc::new(keybinding_hints::key_text),
			key_hint: Arc::new(keybinding_hints::key_hint),
		}
	}
}

impl ToolRenderContext {
	pub fn new(args: Value, cwd: impl Into<String>) -> Self {
		Self {
			args,
			cwd: cwd.into(),
			..Self::default()
		}
	}

	pub fn key_text(&self, keybinding: &str) -> String {
		(self.key_text)(keybinding)
	}

	pub fn key_hint(&self, keybinding: &str, description: &str) -> String {
		(self.key_hint)(keybinding, description)
	}

	pub fn with_state<T: 'static + Default, R>(&self, f: impl FnOnce(&mut T) -> R) -> R {
		with_render_state(&self.state, f)
	}
}

pub fn new_render_state<T: 'static>(value: T) -> RenderState {
	Rc::new(RefCell::new(Box::new(value)))
}

/// Run `f` over the typed state in `state`, replacing mismatched state with `T::default()`.
pub fn with_render_state<T: 'static + Default, R>(state: &RenderState, f: impl FnOnce(&mut T) -> R) -> R {
	let mut guard = state.borrow_mut();
	if !guard.is::<T>() {
		*guard = Box::new(T::default());
	}
	let typed = guard.downcast_mut::<T>().expect("renderer state type");
	f(typed)
}
