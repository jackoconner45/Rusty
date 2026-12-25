//! Port of `packages/coding-agent/src/modes/interactive/components/tool-execution.ts`.

use std::any::Any;
use std::cell::RefCell;
use std::rc::{Rc, Weak};
use std::sync::Arc;

use rusty_tui::components::Box as TuiBox;
use rusty_tui::components::image::{Image, ImageOptions, ImageTheme};
use rusty_tui::components::spacer::Spacer;
use rusty_tui::components::text::Text;
use rusty_tui::terminal_image::{ImageProtocol, get_capabilities};
use rusty_tui::tui::{Component, Container, TuiMouseButton, TuiMouseEvent, TuiMouseEventResult, TuiMouseEventType};
use serde_json::Value;

use crate::core::tools::render_utils::{format_tool_call_with_args, get_text_output};
use crate::core::tools::renderers::types::{
	RenderShell, ToolRenderContext, ToolRenderResultOptions, ToolRenderers, new_render_state,
};
use crate::core::tools::tool::ToolResult;
use crate::modes::interactive::components::keybinding_hints::{key_hint, key_text};
use crate::modes::interactive::theme::theme::{Theme, theme as global_theme};
use crate::modes::interactive::tui_host::TuiHost;

const FALLBACK_PREVIEW_LINES: usize = 10;

#[derive(Clone, Debug, Default)]
pub struct ToolExecutionOptions {
	pub show_images: Option<bool>,
	pub image_width_cells: Option<f64>,
	pub output_pad: Option<usize>,
}

#[derive(Clone, Debug, Default)]
pub struct ToolExecutionResult {
	pub content: Vec<rusty_ai::ContentBlock>,
	pub details: Value,
	pub is_error: bool,
	pub duration_ms: Option<f64>,
}

impl From<ToolResult> for ToolExecutionResult {
	fn from(result: ToolResult) -> Self {
		Self {
			content: result.content,
			details: result.details,
			is_error: result.is_error,
			duration_ms: None,
		}
	}
}

struct ImageSource {
	data: String,
	mime_type: String,
	width_cells: f64,
}

struct Inner {
	content_box: TuiBox,
	content_text: Text,
	self_render_container: Container,
	self_render_height: usize,
	renderer_state: Rc<RefCell<Box<dyn Any>>>,
	image_components: Vec<Image>,
	image_sources: Vec<ImageSource>,
	image_spacers: Vec<Spacer>,
	tool_name: String,
	tool_call_id: String,
	args: Value,
	expanded: bool,
	show_images: bool,
	image_width_cells: f64,
	output_pad: usize,
	is_partial: bool,
	tool_renderers: Option<ToolRenderers>,
	cwd: String,
	execution_started: bool,
	args_complete: bool,
	args_pending: bool,
	result: Option<ToolExecutionResult>,
	hide_component: bool,
}

fn theme_global() -> Arc<Theme> {
	global_theme()
}

fn create_result_fallback_text(output: &str, expanded: bool, theme: &Theme) -> Option<String> {
	if output.is_empty() {
		return None;
	}
	let lines: Vec<&str> = output.split('\n').collect();
	let display_lines = if expanded {
		lines.clone()
	} else {
		lines[..FALLBACK_PREVIEW_LINES.min(lines.len())].to_vec()
	};
	let remaining = lines.len().saturating_sub(display_lines.len());
	let mut text = display_lines
		.iter()
		.map(|line| theme.fg("toolOutput", line))
		.collect::<Vec<_>>()
		.join("\n");
	if remaining > 0 {
		text.push_str(&format!(
			"{}{} {}",
			theme.fg("muted", &format!("\n... ({remaining} more lines, ")),
			key_hint("app.tools.expand", "to expand"),
			theme.fg("muted", ")")
		));
	}
	Some(text)
}

impl Inner {
	fn new(
		tool_name: String,
		tool_call_id: String,
		args: Value,
		options: &ToolExecutionOptions,
		tool_renderers: Option<ToolRenderers>,
		cwd: String,
	) -> Self {
		let content_box = TuiBox::with_bg(1, 1, Box::new(|text| theme_global().bg("toolPendingBg", text)));
		let content_text = Text::with_padding("", 1, 1);
		Self {
			content_box,
			content_text,
			self_render_container: Container::new(),
			self_render_height: 0,
			renderer_state: new_render_state::<()>(()),
			image_components: Vec::new(),
			image_sources: Vec::new(),
			image_spacers: Vec::new(),
			tool_name,
			tool_call_id,
			args,
			expanded: false,
			show_images: options.show_images.unwrap_or(true),
			image_width_cells: options.image_width_cells.unwrap_or(60.0),
			output_pad: options.output_pad.unwrap_or(1),
			is_partial: true,
			tool_renderers,
			cwd,
			execution_started: false,
			args_complete: false,
			args_pending: false,
			result: None,
			hide_component: false,
		}
	}

	fn get_call_renderer(&self) -> Option<crate::core::tools::renderers::types::RenderCallFn> {
		self.tool_renderers
			.as_ref()
			.and_then(|renderers| renderers.render_call.clone())
	}

	fn get_result_renderer(&self) -> Option<crate::core::tools::renderers::types::RenderResultFn> {
		self.tool_renderers
			.as_ref()
			.and_then(|renderers| renderers.render_result.clone())
	}

	fn get_render_shell(&self) -> RenderShell {
		self.tool_renderers
			.as_ref()
			.and_then(|renderers| renderers.render_shell)
			.unwrap_or(RenderShell::Default)
	}

	fn make_context(&self, weak_inner: &Weak<RefCell<Inner>>, ui: &Rc<dyn TuiHost>) -> ToolRenderContext {
		let weak_inner_direct = weak_inner.clone();
		let weak_ui_direct = Rc::downgrade(ui);
		let invalidate_direct: Rc<dyn Fn()> = Rc::new(move || {
			if let Some(ui) = weak_ui_direct.upgrade() {
				if let Some(inner) = weak_inner_direct.upgrade()
					&& let Ok(mut inner) = inner.try_borrow_mut()
				{
					inner.update_display(&weak_inner_direct, &ui);
				}
				ui.request_render();
			}
		});
		let mut context = ToolRenderContext::new(self.args.clone(), self.cwd.clone());
		context.tool_call_id = self.tool_call_id.clone();
		context.state = self.renderer_state.clone();
		context.invalidate = invalidate_direct;
		context.execution_started = self.execution_started;
		context.args_complete = self.args_complete;
		context.is_partial = self.is_partial;
		context.expanded = self.expanded;
		context.show_images = self.show_images;
		context.is_error = self.result.as_ref().is_some_and(|result| result.is_error);
		context.duration_ms = if self.is_partial {
			None
		} else {
			self.result.as_ref().and_then(|result| result.duration_ms)
		};
		context.output_pad = self.output_pad as f64;
		context.key_text = Arc::new(key_text);
		context.key_hint = Arc::new(key_hint);
		context
	}

	fn get_result_tool_result(&self) -> Option<ToolResult> {
		self.result.as_ref().map(|result| ToolResult {
			content: result.content.clone(),
			details: result.details.clone(),
			is_error: result.is_error,
			..Default::default()
		})
	}

	fn get_text_output(&self) -> String {
		let result = self.get_result_tool_result();
		get_text_output(result.as_ref(), self.show_images)
	}

	fn format_tool_execution(&self, theme: &Theme) -> String {
		let mut text = theme.fg("toolTitle", &theme.bold(&self.tool_name));
		let content = serde_json::to_string_pretty(&self.args).unwrap_or_default();
		if !content.is_empty() {
			text.push_str(&format!("\n\n{content}"));
		}
		let output = self.get_text_output();
		if !output.is_empty() {
			text.push_str(&format!("\n{output}"));
		}
		text
	}

	fn create_call_fallback(&self, theme: &Theme) -> Box<dyn Component> {
		Box::new(Text::with_padding(
			format_tool_call_with_args(&self.tool_name, &self.args, theme, self.expanded),
			0,
			0,
		))
	}

	fn create_result_fallback(&self, theme: &Theme) -> Option<Box<dyn Component>> {
		let output = self.get_text_output();
		create_result_fallback_text(&output, self.expanded, theme)
			.map(|text| Box::new(Text::with_padding(text, 0, 0)) as Box<dyn Component>)
	}

	fn update_images(&mut self) {
		let mut previous_images: Vec<Option<Image>> = std::mem::take(&mut self.image_components)
			.into_iter()
			.map(Some)
			.collect();
		let previous_sources = std::mem::take(&mut self.image_sources);
		self.image_components.clear();
		self.image_sources.clear();
		self.image_spacers.clear();
		let Some(result) = &self.result else {
			return;
		};
		let caps = get_capabilities();
		let image_blocks: Vec<&rusty_ai::types::ImageContent> = result
			.content
			.iter()
			.filter_map(|block| match block {
				rusty_ai::ContentBlock::Image(image) => Some(image),
				_ => None,
			})
			.collect();
		for (index, image) in image_blocks.iter().enumerate() {
			if caps.images == ImageProtocol::None
				|| !self.show_images
				|| image.data.is_empty()
				|| image.mime_type.is_empty()
			{
				continue;
			}
			let source = ImageSource {
				data: image.data.clone(),
				mime_type: image.mime_type.clone(),
				width_cells: self.image_width_cells,
			};
			let previous_source = previous_sources.get(index);
			let same = previous_source.is_some_and(|previous| {
				previous.data == source.data
					&& previous.mime_type == source.mime_type
					&& previous.width_cells == source.width_cells
			});
			let reused = if same {
				previous_images.get_mut(index).and_then(Option::take)
			} else {
				None
			};
			let component = reused.unwrap_or_else(|| {
				Image::new(
					source.data.clone(),
					source.mime_type.clone(),
					ImageTheme {
						fallback_color: Box::new(|text| theme_global().fg("toolOutput", text)),
					},
					ImageOptions {
						max_width_cells: Some(source.width_cells.max(1.0).floor() as u32),
						..ImageOptions::default()
					},
					None,
				)
			});
			self.image_components.push(component);
			self.image_sources.push(source);
			self.image_spacers.push(Spacer::new(1.0));
		}
	}

	fn update_display(&mut self, weak_inner: &Weak<RefCell<Inner>>, ui: &Rc<dyn TuiHost>) {
		self.args_pending = false;
		let bg_token = if self.is_partial {
			"toolPendingBg"
		} else if self.result.as_ref().is_some_and(|result| result.is_error) {
			"toolErrorBg"
		} else {
			"toolSuccessBg"
		};
		let mut has_content = false;
		self.hide_component = false;
		if self.tool_renderers.is_some() {
			let render_shell = self.get_render_shell();
			let self_shell = render_shell == RenderShell::SelfRenderer;
			let theme_arc = theme_global();
			let theme_ref = theme_arc.as_ref();
			let call_component: Option<Box<dyn Component>> = match self.get_call_renderer() {
				Some(call_renderer) => {
					let mut context = self.make_context(weak_inner, ui);
					Some(call_renderer(&self.args, theme_ref, &mut context))
				}
				None => Some(self.create_call_fallback(theme_ref)),
			};
			let result_component: Option<Box<dyn Component>> = if let Some(result) = &self.result {
				match self.get_result_renderer() {
					Some(result_renderer) => {
						let render_result = ToolResult {
							content: result.content.clone(),
							details: result.details.clone(),
							is_error: result.is_error,
							..Default::default()
						};
						let options = ToolRenderResultOptions {
							expanded: self.expanded,
							is_partial: self.is_partial,
						};
						let mut context = self.make_context(weak_inner, ui);
						Some(result_renderer(&render_result, &options, theme_ref, &mut context))
					}
					None => self.create_result_fallback(theme_ref),
				}
			} else {
				None
			};
			if self_shell {
				self.self_render_container.clear();
				if let Some(component) = call_component {
					self.self_render_container.add_child(component);
					has_content = true;
				}
				if let Some(component) = result_component {
					self.self_render_container.add_child(component);
					has_content = true;
				}
			} else {
				self.content_box
					.set_bg_fn(Some(Box::new(move |text| theme_global().bg(bg_token, text))));
				self.content_box.set_padding_x(self.output_pad);
				self.content_box.clear();
				if let Some(component) = call_component {
					self.content_box.add_child(component);
					has_content = true;
				}
				if let Some(component) = result_component {
					self.content_box.add_child(component);
					has_content = true;
				}
			}
		} else {
			self.content_text
				.set_custom_bg_fn(Some(Box::new(move |text| theme_global().bg(bg_token, text))));
			self.content_text.set_padding_x(self.output_pad);
			let text = self.format_tool_execution(&theme_global());
			self.content_text.set_text(text);
			has_content = true;
		}
		self.update_images();
		if self.tool_renderers.is_some() && !has_content && self.image_components.is_empty() {
			self.hide_component = true;
		}
	}
}

#[derive(Clone)]
pub struct ToolExecutionComponent {
	inner: Rc<RefCell<Inner>>,
	weak: Weak<RefCell<Inner>>,
	ui: Rc<dyn TuiHost>,
}

impl ToolExecutionComponent {
	pub fn new(
		tool_name: impl Into<String>,
		tool_call_id: impl Into<String>,
		args: Value,
		options: ToolExecutionOptions,
		tool_renderers: Option<ToolRenderers>,
		ui: Rc<dyn TuiHost>,
		cwd: impl Into<String>,
	) -> Self {
		let inner = Rc::new(RefCell::new(Inner::new(
			tool_name.into(),
			tool_call_id.into(),
			args,
			&options,
			tool_renderers,
			cwd.into(),
		)));
		let weak = Rc::downgrade(&inner);
		inner.borrow_mut().update_display(&weak, &ui);
		Self { inner, weak, ui }
	}

	pub fn update_args(&mut self, args: Value) {
		let mut inner = self.inner.borrow_mut();
		inner.args = args;
		inner.args_pending = true;
		self.ui.request_render();
	}

	pub fn mark_execution_started(&mut self) {
		self.inner.borrow_mut().execution_started = true;
		self.inner.borrow_mut().update_display(&self.weak, &self.ui);
		self.ui.request_render();
	}

	pub fn set_args_complete(&mut self) {
		self.inner.borrow_mut().args_complete = true;
		self.inner.borrow_mut().update_display(&self.weak, &self.ui);
		self.ui.request_render();
	}

	pub fn update_result(&mut self, result: ToolExecutionResult, is_partial: bool) {
		{
			let mut inner = self.inner.borrow_mut();
			inner.result = Some(result);
			inner.is_partial = is_partial;
			inner.update_display(&self.weak, &self.ui);
		}
	}

	pub fn set_expanded(&mut self, expanded: bool) {
		{
			let mut inner = self.inner.borrow_mut();
			inner.expanded = expanded;
			inner.update_display(&self.weak, &self.ui);
		}
	}

	pub fn set_output_pad(&mut self, output_pad: usize) {
		{
			let mut inner = self.inner.borrow_mut();
			inner.output_pad = output_pad;
			inner.update_display(&self.weak, &self.ui);
		}
	}

	pub fn set_show_images(&mut self, show: bool) {
		{
			let mut inner = self.inner.borrow_mut();
			inner.show_images = show;
			inner.update_display(&self.weak, &self.ui);
		}
	}

	pub fn set_image_width_cells(&mut self, width: f64) {
		{
			let mut inner = self.inner.borrow_mut();
			inner.image_width_cells = width.max(1.0).floor();
			inner.update_display(&self.weak, &self.ui);
		}
	}

	fn render_lines(&mut self, width: usize) -> Vec<String> {
		let mut inner = self.inner.borrow_mut();
		if inner.args_pending {
			inner.update_display(&self.weak, &self.ui);
		}
		if inner.hide_component {
			return Vec::new();
		}
		let self_shell = inner.tool_renderers.is_some() && inner.get_render_shell() == RenderShell::SelfRenderer;
		if self_shell {
			let content_lines = inner.self_render_container.render(width);
			inner.self_render_height = content_lines.len();
			if content_lines.is_empty() && inner.image_components.is_empty() {
				return Vec::new();
			}
			let mut lines = Vec::new();
			if !content_lines.is_empty() {
				lines.push(String::new());
				for line in content_lines {
					lines.push(line);
				}
			}
			for index in 0..inner.image_components.len() {
				if let Some(spacer) = inner.image_spacers.get_mut(index) {
					lines.extend(spacer.render(width));
				}
				if let Some(image) = inner.image_components.get_mut(index) {
					lines.extend(image.render(width));
				}
			}
			return lines;
		}
		let mut spacer = Spacer::new(1.0);
		let mut lines = spacer.render(width);
		if inner.tool_renderers.is_some() {
			lines.extend(inner.content_box.render(width));
		} else {
			lines.extend(inner.content_text.render(width));
		}
		for index in 0..inner.image_components.len() {
			if let Some(image_spacer) = inner.image_spacers.get_mut(index) {
				lines.extend(image_spacer.render(width));
			}
			if let Some(image) = inner.image_components.get_mut(index) {
				lines.extend(image.render(width));
			}
		}
		lines
	}
}

impl Component for ToolExecutionComponent {
	fn invalidate(&mut self) {
		self.inner.borrow_mut().update_display(&self.weak, &self.ui);
	}

	fn render(&mut self, width: usize) -> Vec<String> {
		self.render_lines(width)
	}

	fn handle_mouse(&mut self, event: &TuiMouseEvent) -> Option<TuiMouseEventResult> {
		let mut inner = self.inner.borrow_mut();
		let self_shell = inner.tool_renderers.is_some() && inner.get_render_shell() == RenderShell::SelfRenderer;
		if self_shell {
			if event.y <= 0 || event.y as usize > inner.self_render_height {
				return None;
			}
			let mut local = event.clone();
			local.y -= 1;
			local.height = inner.self_render_height as i32;
			if let Some(result) = inner.self_render_container.handle_mouse(&local) {
				return Some(result);
			}
		}
		if inner.result.is_some()
			&& event.event_type == TuiMouseEventType::Click
			&& event.button == TuiMouseButton::Left
		{
			let expanded = !inner.expanded;
			inner.expanded = expanded;
			inner.update_display(&self.weak, &self.ui);
			return Some(TuiMouseEventResult::handled());
		}
		if !self_shell {
			if inner.tool_renderers.is_some() {
				return inner.content_box.handle_mouse(event);
			}
			return inner.content_text.handle_mouse(event);
		}
		None
	}

	fn handle_input(&mut self, data: &str) {
		let mut inner = self.inner.borrow_mut();
		if inner.tool_renderers.is_some() && inner.get_render_shell() == RenderShell::SelfRenderer {
			inner.self_render_container.handle_input(data);
		} else if inner.tool_renderers.is_some() {
			inner.content_box.handle_input(data);
		} else {
			inner.content_text.handle_input(data);
		}
	}
}

#[cfg(test)]
mod tests {
	use super::*;
	use crate::modes::interactive::theme::theme::init_theme;
	use crate::utils::ansi::strip_ansi;
	use serde_json::json;

	struct Host;
	impl TuiHost for Host {
		fn request_render(&self) {}
	}

	#[test]
	fn fallback_call_and_result_expand() {
		init_theme(Some("dark"), false);
		let mut component = ToolExecutionComponent::new(
			"custom_tool",
			"tool-1",
			json!({ "foo": "bar" }),
			ToolExecutionOptions::default(),
			Some(ToolRenderers::default()),
			Rc::new(Host),
			"/",
		);
		let call = strip_ansi(&component.render(120).join("\n"));
		assert!(call.contains("custom_tool"));
		assert!(call.contains("foo=\"bar\""));
		let output = (1..=15)
			.map(|index| format!("line-{index}"))
			.collect::<Vec<_>>()
			.join("\n");
		let mut component = component.clone();
		component.update_result(
			ToolExecutionResult {
				content: vec![rusty_ai::ContentBlock::text(output)],
				details: Value::Null,
				is_error: false,
				duration_ms: None,
			},
			false,
		);
		let collapsed = strip_ansi(&component.render(120).join("\n"));
		assert!(collapsed.contains("line-10"));
		assert!(!collapsed.contains("line-11"));
		assert!(collapsed.contains("5 more lines"));
		component.set_expanded(true);
		let expanded = strip_ansi(&component.render(120).join("\n"));
		assert!(expanded.contains("line-15"));
		assert!(!expanded.contains("more lines"));
	}
}
