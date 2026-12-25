//! Interactive-mode extension UI host and request handling.

use std::cell::RefCell;
use std::rc::Rc;
use std::sync::{Arc, Mutex, mpsc};
use std::time::Duration;

use rusty_tui::components::spacer::Spacer;
use rusty_tui::components::text::Text;
use rusty_tui::tui::{Component, InputListenerResult};
use serde_json::{Value, json};

use super::super::components::extension_input::{ExtensionInputComponent, ExtensionInputOptions};
use super::super::components::extension_selector::{ExtensionSelectorComponent, ExtensionSelectorOptions};
use super::{InteractiveMode, UiCommand};
use crate::core::extensions::{ExtensionUiHost, ExtensionUiMode};

struct LinesOverlayComponent {
	lines: Vec<String>,
}

impl Component for LinesOverlayComponent {
	fn render(&mut self, _width: usize) -> Vec<String> {
		self.lines.clone()
	}

	fn handle_input(&mut self, _data: &str) {}
}
use crate::modes::interactive::theme::theme::theme;

pub(super) struct InteractiveExtensionUiHost {
	commands: Arc<Mutex<mpsc::Sender<UiCommand>>>,
}

impl InteractiveExtensionUiHost {
	pub(super) fn new(commands: Arc<Mutex<mpsc::Sender<UiCommand>>>) -> Self {
		Self { commands }
	}

	fn request(&self, method: &str, args: Value, wait: bool) -> Result<Value, String> {
		let (reply, receiver) = mpsc::sync_channel(1);
		let sender = self.commands.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
		sender
			.send(UiCommand::ExtensionUi {
				method: method.to_string(),
				args: args.clone(),
				reply,
			})
			.map_err(|_| "Interactive mode is closed".to_string())?;
		drop(sender);
		if !wait {
			return Ok(Value::Null);
		}
		let timeout_ms = args
			.get("opts")
			.and_then(|opts| opts.get("timeout"))
			.and_then(Value::as_u64);
		match timeout_ms {
			Some(timeout) if timeout > 0 => receiver
				.recv_timeout(Duration::from_millis(timeout + 5000))
				.map_err(|_| "Extension UI request timed out".to_string())?,
			_ => receiver
				.recv_timeout(Duration::from_secs(300))
				.map_err(|_| "Extension UI request was cancelled".to_string())?,
		}
	}
}

impl ExtensionUiHost for InteractiveExtensionUiHost {
	fn dispatch_ui(&self, _ext_index: usize, method: &str, args: Value) -> Result<Value, String> {
		if method.starts_with("theme.") {
			let text = args.get("text").and_then(Value::as_str).unwrap_or("").to_string();
			let token = args.get("token").and_then(Value::as_str).unwrap_or("text");
			let token = crate::modes::interactive::theme::theme_tokens::theme_token(token)
				.map(|descriptor| descriptor.name)
				.unwrap_or("text");
			let th = theme();
			return Ok(Value::String(match method {
				"theme.fg" => th.fg(token, &text),
				"theme.bg" => th.bg(token, &text),
				"theme.bold" => th.bold(&text),
				"theme.italic" => th.italic(&text),
				"theme.underline" => th.underline(&text),
				"theme.dim" => th.fg("dim", &text),
				"theme.strikethrough" => th.strikethrough(&text),
				_ => text,
			}));
		}
		match method {
			"select" | "confirm" | "input" | "editor" => self.request(method, args, true),
			"getEditorText" | "getToolsExpanded" | "getAllThemes" | "getTheme" | "setTheme" | "getEditorComponent" => {
				self.request(method, args, true)
			}
			"setWidget"
			| "setStatus"
			| "notify"
			| "setTitle"
			| "setEditorText"
			| "pasteToEditor"
			| "setWorkingMessage"
			| "setWorkingVisible"
			| "setWorkingIndicator"
			| "setHiddenThinkingLabel"
			| "setFooter"
			| "setHeader"
			| "setToolsExpanded"
			| "addAutocompleteProvider"
			| "setEditorComponent"
			| "onTerminalInput"
			| "offTerminalInput" => self.request(method, args, false),
			"custom" | "customClose" | "requestRender" => self.request(method, args, false),
			_ => Ok(Value::Null),
		}
	}
}

impl InteractiveMode {
	pub(super) async fn extend_show_selector(
		&mut self,
		title: &str,
		options: Vec<String>,
		opts: Option<Value>,
	) -> Option<String> {
		let (sender, receiver) = tokio::sync::oneshot::channel::<Option<String>>();
		let sender: Rc<RefCell<Option<tokio::sync::oneshot::Sender<Option<String>>>>> =
			Rc::new(RefCell::new(Some(sender)));
		let submit_sender = Rc::clone(&sender);
		let cancel_sender = Rc::clone(&sender);
		let timeout = opts
			.as_ref()
			.and_then(|opts| opts.get("timeout"))
			.and_then(Value::as_u64);
		let description = opts
			.as_ref()
			.and_then(|opts| opts.get("description"))
			.and_then(Value::as_str)
			.map(str::to_string);
		let component = ExtensionSelectorComponent::new(
			title,
			options,
			Box::new(move |option| {
				if let Some(sender) = submit_sender.borrow_mut().take() {
					let _ = sender.send(Some(option));
				}
			}),
			Box::new(move || {
				if let Some(sender) = cancel_sender.borrow_mut().take() {
					let _ = sender.send(None);
				}
			}),
			Some(ExtensionSelectorOptions {
				ui: Some(Rc::clone(&self.host)),
				timeout,
				on_toggle_tools_expanded: None,
				description,
			}),
		);
		self.install_editor_component(Box::new(component));
		let mut receiver = receiver;
		let result = self.wait_for(|| receiver.try_recv().ok()).await;
		self.restore_editor_slot();
		result
	}

	pub(super) async fn extend_show_input(
		&mut self,
		title: &str,
		placeholder: Option<&str>,
		opts: Option<Value>,
	) -> Option<String> {
		let (sender, receiver) = tokio::sync::oneshot::channel::<Option<String>>();
		let sender: Rc<RefCell<Option<tokio::sync::oneshot::Sender<Option<String>>>>> =
			Rc::new(RefCell::new(Some(sender)));
		let submit_sender = Rc::clone(&sender);
		let cancel_sender = Rc::clone(&sender);
		let timeout = opts
			.as_ref()
			.and_then(|opts| opts.get("timeout"))
			.and_then(Value::as_u64);
		let description = opts
			.as_ref()
			.and_then(|opts| opts.get("description"))
			.and_then(Value::as_str)
			.map(str::to_string);
		let component = ExtensionInputComponent::new(
			title,
			placeholder,
			Box::new(move |value| {
				if let Some(sender) = submit_sender.borrow_mut().take() {
					let _ = sender.send(Some(value));
				}
			}),
			Box::new(move || {
				if let Some(sender) = cancel_sender.borrow_mut().take() {
					let _ = sender.send(None);
				}
			}),
			Some(ExtensionInputOptions {
				ui: Some(Rc::clone(&self.host)),
				timeout,
				initial_value: None,
				description,
			}),
		);
		self.install_editor_component(Box::new(component));
		let mut receiver = receiver;
		let result = self.wait_for(|| receiver.try_recv().ok()).await;
		self.restore_editor_slot();
		result
	}

	pub(super) fn render_extension_widgets(&mut self) {
		if self.extension_widgets.is_empty() {
			self.render_widgets();
			return;
		}
		self.widget_container_above.borrow_mut().clear();
		self.widget_container_below.borrow_mut().clear();
		let widgets = self.extension_widgets.clone();
		let has_above = widgets.iter().any(|(_, _, placement)| placement == "aboveEditor");
		let has_below = widgets.iter().any(|(_, _, placement)| placement == "belowEditor");
		if has_above {
			self.widget_container_above
				.borrow_mut()
				.add_child(Box::new(Spacer::new(1.0)));
		}
		for (_, lines, placement) in widgets {
			let container = if placement == "belowEditor" {
				&self.widget_container_below
			} else {
				&self.widget_container_above
			};
			for line in lines {
				container
					.borrow_mut()
					.add_child(Box::new(Text::with_padding(line, 0, 0)));
			}
		}
		if has_below {
			self.widget_container_below
				.borrow_mut()
				.add_child(Box::new(Spacer::new(1.0)));
		}
		self.request_render();
	}

	fn refresh_custom_extension_footer(&mut self) {
		let Some(factory_id) = self.extension_footer_factory else {
			return;
		};
		let Some(runner) = self.session().extension_runner() else {
			return;
		};
		let footer_data = json!({
			"gitBranch": self.footer_data.get_git_branch(),
			"extensionStatuses": self.footer_data.get_extension_statuses(),
			"availableProviderCount": self.footer_data.get_available_provider_count(),
		});
		if let Ok(value) = runner.invoke_component_factory_with_args(factory_id, json!([footer_data]))
			&& let Some(component_id) = value.get("componentId").and_then(Value::as_u64)
		{
			let mut container = self.footer_container.borrow_mut();
			container.clear();
			container.add_child(runner.make_component(component_id));
			drop(container);
			self.extension_footer_active = true;
			self.request_render();
		}
	}

	pub(super) async fn handle_extension_ui_request(&mut self, method: &str, args: &Value) -> Result<Value, String> {
		match method {
			"select" => {
				let title = args.get("title").and_then(Value::as_str).unwrap_or("");
				let options = args
					.get("options")
					.and_then(Value::as_array)
					.map(|items| items.iter().filter_map(Value::as_str).map(str::to_string).collect())
					.unwrap_or_default();
				let result = self
					.extend_show_selector(title, options, args.get("opts").cloned())
					.await;
				Ok(result.map(Value::String).unwrap_or(Value::Null))
			}
			"confirm" => {
				let title = args.get("title").and_then(Value::as_str).unwrap_or("");
				let message = args.get("message").and_then(Value::as_str).unwrap_or("");
				let result = self
					.extend_show_selector(
						&format!("{title}\n{message}"),
						vec!["Yes".to_string(), "No".to_string()],
						args.get("opts").cloned(),
					)
					.await;
				Ok(Value::Bool(result.as_deref() == Some("Yes")))
			}
			"input" => {
				let title = args.get("title").and_then(Value::as_str).unwrap_or("");
				let placeholder = args.get("placeholder").and_then(Value::as_str);
				let result = self
					.extend_show_input(title, placeholder, args.get("opts").cloned())
					.await;
				Ok(result.map(Value::String).unwrap_or(Value::Null))
			}
			"editor" => {
				let title = args.get("title").and_then(Value::as_str).unwrap_or("");
				let prefill = args.get("prefill").and_then(Value::as_str);
				let result = self.show_extension_editor(title, prefill).await;
				Ok(result.map(Value::String).unwrap_or(Value::Null))
			}
			"notify" => {
				let message = args.get("message").and_then(Value::as_str).unwrap_or("");
				match args.get("type").and_then(Value::as_str).unwrap_or("info") {
					"error" => self.show_error(message),
					"warning" => self.show_warning(message),
					_ => self.show_status(message),
				}
				Ok(Value::Null)
			}
			"setStatus" => {
				let key = args.get("key").and_then(Value::as_str).unwrap_or("");
				let text = args.get("text").and_then(Value::as_str);
				self.footer_data.set_extension_status(key, text);
				if self.extension_footer_factory.is_some() {
					self.refresh_custom_extension_footer();
				}
				self.footer.borrow_mut().invalidate();
				self.request_render();
				Ok(Value::Null)
			}
			"setWidget" => {
				let key = args.get("key").and_then(Value::as_str).unwrap_or("").to_string();
				let placement = args
					.get("placement")
					.and_then(Value::as_str)
					.unwrap_or("aboveEditor")
					.to_string();
				let content = args.get("content");
				self.extension_widgets.retain(|(existing, _, _)| existing != &key);
				let mut component = None;
				if let Some(lines) = content.and_then(Value::as_array) {
					let lines = lines
						.iter()
						.filter_map(Value::as_str)
						.map(str::to_string)
						.collect::<Vec<_>>();
					self.extension_widgets.push((key, lines, placement.clone()));
				} else if let Some(factory_id) = content
					.and_then(|content| content.get("factoryId"))
					.and_then(Value::as_u64)
					&& let Some(runner) = self.session().extension_runner()
					&& let Ok(value) = runner.invoke_component_factory(factory_id)
				{
					if let Some(lines) = value.get("lines").and_then(Value::as_array) {
						let lines = lines
							.iter()
							.filter_map(Value::as_str)
							.map(str::to_string)
							.collect::<Vec<_>>();
						self.extension_widgets.push((key, lines, placement.clone()));
					} else if let Some(component_id) = value.get("componentId").and_then(Value::as_u64) {
						component = Some(runner.make_component(component_id));
					}
				}
				self.render_extension_widgets();
				if let Some(component) = component {
					let container = if placement == "belowEditor" {
						&self.widget_container_below
					} else {
						&self.widget_container_above
					};
					container.borrow_mut().add_child(component);
					self.request_render();
				}
				Ok(Value::Null)
			}
			"setTitle" => {
				let title = args.get("title").and_then(Value::as_str).unwrap_or("");
				self.host.set_title(title);
				Ok(Value::Null)
			}
			"setEditorText" => {
				let text = args.get("text").and_then(Value::as_str).unwrap_or("");
				self.default_editor.borrow_mut().set_text(text);
				self.request_render();
				Ok(Value::Null)
			}
			"pasteToEditor" => {
				let text = args.get("text").and_then(Value::as_str).unwrap_or("");
				self.default_editor
					.borrow_mut()
					.handle_input(&format!("\x1b[200~{text}\x1b[201~"));
				self.request_render();
				Ok(Value::Null)
			}
			"getEditorText" => {
				let text = self.default_editor.borrow().get_expanded_text();
				Ok(Value::String(text))
			}
			"setWorkingMessage" => {
				self.working_message = args.get("message").and_then(Value::as_str).map(str::to_string);
				if self.session().is_streaming() {
					self.show_working_status_indicator();
				}
				Ok(Value::Null)
			}
			"setWorkingVisible" => {
				self.working_visible = args.get("visible").and_then(Value::as_bool).unwrap_or(true);
				if !self.working_visible && self.session().is_streaming() {
					self.clear_status_indicator(Some(
						super::super::components::status_indicator::StatusIndicatorKind::Working,
					));
				}
				Ok(Value::Null)
			}
			"setHiddenThinkingLabel" => {
				self.hidden_thinking_label = args
					.get("label")
					.and_then(Value::as_str)
					.map(str::to_string)
					.unwrap_or_else(|| super::panels::DEFAULT_HIDDEN_THINKING_LABEL.to_string());
				Ok(Value::Null)
			}
			"getToolsExpanded" => Ok(Value::Bool(self.tool_output_expanded)),
			"setToolsExpanded" => {
				let expanded = args.get("expanded").and_then(Value::as_bool).unwrap_or(false);
				if self.tool_output_expanded != expanded {
					self.set_tools_expanded(expanded);
				}
				Ok(Value::Null)
			}
			"getAllThemes" => {
				let themes = crate::modes::interactive::theme::theme::get_available_themes_with_paths();
				Ok(Value::Array(
					themes
						.into_iter()
						.map(|theme| json!({"name": theme.name, "path": theme.path}))
						.collect(),
				))
			}
			"getTheme" => {
				let name = args.get("name").and_then(Value::as_str).unwrap_or("");
				Ok(crate::modes::interactive::theme::theme::get_theme_by_name(name)
					.map(|_| json!({"name": name}))
					.unwrap_or(Value::Null))
			}
			"setTheme" => {
				let name = args.get("theme").and_then(Value::as_str).unwrap_or("");
				let result = self.theme_controller.set_theme_name(name, false);
				if result.success {
					let session = self.session();
					let mut settings = session
						.settings_manager
						.lock()
						.unwrap_or_else(|poisoned| poisoned.into_inner());
					if settings.get_theme().as_deref() != Some(name) {
						settings.set_theme(name);
					}
				}
				Ok(json!({"success": result.success, "error": result.error}))
			}
			"getEditorComponent" => Ok(Value::Null),
			"requestRender" => {
				self.request_render();
				Ok(Value::Null)
			}
			"custom" => {
				let runner = self.session().extension_runner();
				let mut component: Option<Box<dyn Component>> = None;
				if let Some(lines) = args.get("lines").and_then(Value::as_array) {
					let lines = lines
						.iter()
						.filter_map(Value::as_str)
						.map(str::to_string)
						.collect::<Vec<_>>();
					component = Some(Box::new(LinesOverlayComponent { lines }));
				} else if let Some(component_id) = args.get("componentId").and_then(Value::as_u64)
					&& let Some(runner) = runner
				{
					component = Some(runner.make_component(component_id));
				}
				if let Some(component) = component {
					let dialog_options = args.get("options");
					let overlay = dialog_options
						.and_then(|options| options.get("overlay"))
						.and_then(Value::as_bool)
						.unwrap_or(false);
					if overlay {
						let overlay_options = dialog_options
							.and_then(|options| options.get("overlayOptions"))
							.map(parsed_overlay_options);
						let handle = self.renderer.borrow_mut().show_overlay(component, overlay_options);
						self.extension_overlay_handles.push(handle);
						self.request_render();
					} else {
						self.install_editor_component(component);
					}
				}
				Ok(Value::Null)
			}
			"customClose" => {
				if let Some(handle) = self.extension_overlay_handles.pop() {
					handle.hide();
					self.request_render();
				} else {
					self.restore_editor_slot();
				}
				Ok(Value::Null)
			}
			"setWorkingIndicator" => {
				self.working_indicator_options = args
					.get("options")
					.and_then(|options| options.as_object().map(|_| options))
					.map(|options| rusty_tui::components::loader::LoaderIndicatorOptions {
						frames: options
							.get("frames")
							.and_then(Value::as_array)
							.map(|frames| frames.iter().filter_map(Value::as_str).map(str::to_string).collect()),
						interval_ms: options.get("intervalMs").and_then(Value::as_u64),
					});
				if self.session().is_streaming()
					&& self.active_status_indicator_kind
						== Some(super::super::components::status_indicator::StatusIndicatorKind::Working)
				{
					self.show_working_status_indicator();
				}
				Ok(Value::Null)
			}
			"setHeader" => {
				let factory_id = args.get("factoryId").and_then(Value::as_u64);
				if let Some(factory_id) = factory_id {
					let Some(runner) = self.session().extension_runner() else {
						return Ok(Value::Null);
					};
					let value = runner.invoke_component_factory(factory_id)?;
					if let Some(component_id) = value.get("componentId").and_then(Value::as_u64) {
						let mut container = self.header_container.borrow_mut();
						container.clear();
						container.add_child(Box::new(Spacer::new(1.0)));
						container.add_child(runner.make_component(component_id));
						container.add_child(Box::new(Spacer::new(1.0)));
						drop(container);
						self.extension_header_active = true;
						self.request_render();
					}
				} else {
					self.extension_header_active = false;
					if self.should_show_startup_header() {
						self.render_builtin_header();
					} else {
						let mut container = self.header_container.borrow_mut();
						container.clear();
						container.add_child(Box::new(Text::with_padding("", 0, 0)));
					}
					self.request_render();
				}
				Ok(Value::Null)
			}
			"setFooter" => {
				let factory_id = args.get("factoryId").and_then(Value::as_u64);
				self.extension_footer_factory = factory_id;
				let lines = args.get("lines").and_then(Value::as_array).map(|lines| {
					lines
						.iter()
						.filter_map(Value::as_str)
						.map(str::to_string)
						.collect::<Vec<_>>()
				});
				if let Some(lines) = lines {
					let mut container = self.footer_container.borrow_mut();
					container.clear();
					for line in lines {
						container.add_child(Box::new(Text::with_padding(&line, 1, 0)));
					}
					drop(container);
					self.extension_footer_active = true;
					self.request_render();
				} else if factory_id.is_some() {
					self.refresh_custom_extension_footer();
				} else {
					self.extension_footer_active = false;
					let mut container = self.footer_container.borrow_mut();
					container.clear();
					container.add_child(Box::new(super::host::SharedComponent::new(Rc::clone(&self.footer))));
					drop(container);
					self.footer.borrow_mut().invalidate();
					self.request_render();
				}
				Ok(Value::Null)
			}
			"setEditorComponent" => {
				let factory_id = args.get("id").and_then(Value::as_u64);
				self.editor_component_factory = factory_id;
				if let Some(factory_id) = factory_id {
					let Some(runner) = self.session().extension_runner() else {
						return Ok(Value::Null);
					};
					let value = runner.invoke_component_factory(factory_id)?;
					if let Some(component_id) = value.get("componentId").and_then(Value::as_u64) {
						let component = runner.make_component(component_id);
						let id = self.install_editor_component(component);
						self.editor_component_id = Some(id);
					}
				} else {
					self.restore_editor_slot();
				}
				Ok(Value::Null)
			}
			"addAutocompleteProvider" => {
				if let Some(id) = args.get("id").and_then(Value::as_u64) {
					self.autocomplete_factories.push(id);
					self.setup_autocomplete_provider();
				}
				Ok(Value::Null)
			}
			"onTerminalInput" => {
				let Some(callback_id) = args.get("id").and_then(Value::as_u64) else {
					return Ok(Value::Null);
				};
				if self
					.extension_terminal_input_listeners
					.iter()
					.any(|(existing, _)| *existing == callback_id)
				{
					return Ok(Value::Null);
				}
				let session = self.session();
				let listener_id = self.renderer.borrow_mut().add_input_listener(Box::new(move |data| {
					let runner = session.extension_runner()?;
					let value = runner.invoke_terminal_input(callback_id, data)?;
					if value.is_null() {
						return None;
					}
					Some(InputListenerResult {
						consume: value.get("consume").and_then(Value::as_bool).unwrap_or(false),
						data: value.get("data").and_then(Value::as_str).map(str::to_string),
					})
				}));
				self.extension_terminal_input_listeners.push((callback_id, listener_id));
				Ok(Value::Null)
			}
			"offTerminalInput" => {
				if let Some(callback_id) = args.get("id").and_then(Value::as_u64)
					&& let Some(index) = self
						.extension_terminal_input_listeners
						.iter()
						.position(|(existing, _)| *existing == callback_id)
				{
					let (_, listener_id) = self.extension_terminal_input_listeners.remove(index);
					self.renderer.borrow_mut().remove_input_listener(listener_id);
				}
				Ok(Value::Null)
			}
			_ => Ok(Value::Null),
		}
	}

	pub(super) async fn handle_extension_runtime_action(
		&mut self,
		method: &str,
		args: &Value,
	) -> Result<Value, String> {
		match method {
			"newSession" => {
				let parent_session = args
					.get("options")
					.and_then(|options| options.get("parentSession"))
					.and_then(Value::as_str)
					.map(str::to_string);
				let result = self
					.runtime
					.new_session(Some(crate::core::agent_session_runtime::NewSessionRuntimeOptions {
						parent_session,
						..Default::default()
					}))
					.await
					.map_err(|error| error.to_string())?;
				Ok(json!({"cancelled": result.cancelled}))
			}
			"fork" => {
				let entry_id = args.get("entryId").and_then(Value::as_str).unwrap_or("");
				let position = args
					.get("options")
					.and_then(|options| options.get("position"))
					.and_then(Value::as_str)
					.map(|value| match value {
						"at" => crate::core::agent_session_runtime::ForkPosition::At,
						_ => crate::core::agent_session_runtime::ForkPosition::Before,
					});
				let result = self
					.runtime
					.fork(
						entry_id,
						Some(crate::core::agent_session_runtime::ForkOptions {
							position,
							..Default::default()
						}),
					)
					.await
					.map_err(|error| error.to_string())?;
				Ok(json!({"cancelled": result.cancelled, "selectedText": result.selected_text}))
			}
			"navigateTree" => {
				let target_id = args.get("targetId").and_then(Value::as_str).unwrap_or("");
				let options = args.get("options").cloned().unwrap_or(Value::Null);
				let navigate_options = crate::core::agent_session::NavigateTreeOptions {
					summarize: options.get("summarize").and_then(Value::as_bool).unwrap_or(false),
					custom_instructions: options
						.get("customInstructions")
						.and_then(Value::as_str)
						.map(str::to_string),
					replace_instructions: options
						.get("replaceInstructions")
						.and_then(Value::as_bool)
						.unwrap_or(false),
					label: options.get("label").and_then(Value::as_str).map(str::to_string),
				};
				let result = self
					.runtime
					.session()
					.navigate_tree(target_id, Some(navigate_options))
					.await
					.map_err(|error| error.to_string())?;
				Ok(json!({
					"cancelled": result.cancelled,
					"editorText": result.editor_text,
				}))
			}
			"switchSession" => {
				let session_path = args.get("sessionPath").and_then(Value::as_str).unwrap_or("");
				let result = self
					.runtime
					.switch_session(session_path, None)
					.await
					.map_err(|error| error.to_string())?;
				Ok(json!({"cancelled": result.cancelled}))
			}
			"reload" => {
				self.handle_reload_command().await;
				Ok(Value::Null)
			}
			other => Err(format!("Unsupported extension runtime action {other}")),
		}
	}

	pub(crate) fn install_extension_bridge(&mut self) {
		let session = self.session();
		session.set_extension_ui_mode(ExtensionUiMode::Interactive, true);
		let remote_commands = Arc::clone(&self.remote_commands);
		let Some(runner) = session.extension_runner() else {
			self.default_editor.borrow_mut().on_extension_shortcut = None;
			return;
		};
		runner.set_ui_host(Some(Arc::new(InteractiveExtensionUiHost::new(Arc::clone(
			&self.remote_commands,
		)))));
		let commands_for_actions = Arc::clone(&remote_commands);
		session.set_extension_runtime_actions(Some(Arc::new(move |method, args| {
			let commands = Arc::clone(&commands_for_actions);
			let method = method.to_string();
			Box::pin(async move {
				let (reply, receiver) = tokio::sync::oneshot::channel();
				let send_result = {
					let sender = commands.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
					sender.send(UiCommand::ExtensionRuntimeAction { method, args, reply })
				};
				send_result.map_err(|_| "Interactive mode is closed".to_string())?;
				receiver
					.await
					.map_err(|_| "Extension runtime action was cancelled".to_string())?
			})
		})));
		let session_for_shortcut = session.clone();
		let commands_for_shortcut = Arc::clone(&remote_commands);
		self.default_editor.borrow_mut().on_extension_shortcut = Some(Box::new(move |data| {
			let Some(runner) = session_for_shortcut.extension_runner() else {
				return false;
			};
			let shortcuts = runner.shortcuts();
			let Some(shortcut) = shortcuts
				.into_iter()
				.rev()
				.find(|shortcut| rusty_tui::keys::matches_key(data, &shortcut.shortcut))
			else {
				return false;
			};
			let commands = Arc::clone(&commands_for_shortcut);
			tokio::spawn(async move {
				let ctx = runner.context_info();
				if let Err(error) = runner.execute_shortcut(&shortcut.shortcut, ctx).await
					&& let Ok(sender) = commands.lock()
				{
					let _ = sender.send(UiCommand::ShowError(format!("Extension shortcut error: {error}")));
				}
			});
			true
		}));
	}
}

/// Translate an extension `overlayOptions` object into Rusty's overlay options.
fn parsed_overlay_options(value: &Value) -> rusty_tui::tui::OverlayOptions {
	use rusty_tui::tui::{OverlayAnchor, OverlayMargin, OverlayMarginSpec, OverlayOptions, SizeValue};

	fn size(value: &Value) -> Option<SizeValue> {
		match value {
			Value::Number(number) => number.as_i64().map(SizeValue::Number),
			Value::String(text) => text
				.strip_suffix('%')
				.and_then(|percent| percent.trim().parse::<f64>().ok())
				.map(SizeValue::Percent),
			_ => None,
		}
	}

	let anchor = match value.get("anchor").and_then(Value::as_str) {
		Some("center") => Some(OverlayAnchor::Center),
		Some("top-left") => Some(OverlayAnchor::TopLeft),
		Some("top-right") => Some(OverlayAnchor::TopRight),
		Some("bottom-left") => Some(OverlayAnchor::BottomLeft),
		Some("bottom-right") => Some(OverlayAnchor::BottomRight),
		Some("top-center") => Some(OverlayAnchor::TopCenter),
		Some("bottom-center") => Some(OverlayAnchor::BottomCenter),
		Some("left-center") => Some(OverlayAnchor::LeftCenter),
		Some("right-center") => Some(OverlayAnchor::RightCenter),
		_ => None,
	};
	let margin = match value.get("margin") {
		Some(Value::Number(number)) => Some(OverlayMarginSpec::Number(number.as_i64().unwrap_or(0))),
		Some(Value::Object(edges)) => Some(OverlayMarginSpec::Edges(OverlayMargin {
			top: edges.get("top").and_then(Value::as_i64).unwrap_or(0),
			right: edges.get("right").and_then(Value::as_i64).unwrap_or(0),
			bottom: edges.get("bottom").and_then(Value::as_i64).unwrap_or(0),
			left: edges.get("left").and_then(Value::as_i64).unwrap_or(0),
		})),
		_ => None,
	};
	let visible: Option<rusty_tui::tui::OverlayVisibleFn> = match value.get("visible") {
		Some(Value::Bool(visible)) => {
			let visible = *visible;
			Some(Box::new(move |_rows, _cols| visible))
		}
		_ => None,
	};
	OverlayOptions {
		width: value.get("width").and_then(size),
		min_width: value
			.get("minWidth")
			.and_then(Value::as_u64)
			.map(|width| width as usize),
		max_height: value.get("maxHeight").and_then(size),
		anchor,
		offset_x: value.get("offsetX").and_then(Value::as_i64),
		offset_y: value.get("offsetY").and_then(Value::as_i64),
		row: value.get("row").and_then(size),
		col: value.get("col").and_then(size),
		margin,
		visible,
		non_capturing: value.get("nonCapturing").and_then(Value::as_bool),
	}
}
