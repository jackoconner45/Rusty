//! Extension runner facade and host seams.

use std::collections::BTreeMap;
use std::sync::{Arc, Mutex};

use serde_json::{Map, Value, json};

use crate::core::tools::tool::{ToolResult, ToolUpdateCallback};
use crate::core::tools::tool_definition_wrapper::ToolDefinition;

use super::runtime::ActorHandle;
use super::types::{
	ExtensionDiagnostic, ExtensionFlagInfo, ExtensionShortcutInfo, ExtensionSnapshot, LoadedExtension,
	MarkdownTransformerInfo, ProviderRegistrationInfo, RegisteredCommandInfo, RegisteredToolInfo,
	VirtualModelRegistrationInfo,
};

/// Session/extension action seam implemented by the session runtime and test hosts.
pub trait ExtensionActionsHost: Send + Sync {
	/// Current context metadata (`cwd`, `mode`, `hasUI`, ...) exposed on `ExtensionContext`.
	fn context_info(&self, _ext_index: usize) -> Value {
		json!({"cwd": "", "mode": "print", "hasUI": false})
	}

	/// Dispatch an action/context/session-manager/model-registry method from extension JS.
	fn dispatch_action(&self, _ext_index: usize, _method: &str, _args: Value) -> Result<Value, String> {
		Err("Extension runtime not initialized. Action methods cannot be called during extension loading.".to_string())
	}

	/// Report a caught extension error.
	fn report_error(&self, _ext_index: usize, _event: &str, _message: &str, _stack: Option<&str>) {}
}

/// Interactive/RPC/print UI seam. Defaults implement the headless (no UI) behavior.
pub trait ExtensionUiHost: Send + Sync {
	fn dispatch_ui(&self, _ext_index: usize, method: &str, _args: Value) -> Result<Value, String> {
		match method {
			"select" | "input" | "editor" | "custom" | "getTheme" | "getEditorComponent" => Ok(Value::Null),
			"confirm" => Ok(Value::Bool(false)),
			"getEditorText" => Ok(Value::String(String::new())),
			"getAllThemes" | "footerFactory" => Ok(Value::Array(Vec::new())),
			"getToolsExpanded" => Ok(Value::Bool(false)),
			"setTheme" => Ok(json!({"success": false, "error": "No UI available"})),
			"theme.fg" | "theme.bg" => Ok(args_string(&_args, "text")),
			"theme.bold" | "theme.italic" | "theme.underline" | "theme.dim" | "theme.strikethrough" => {
				Ok(args_string(&_args, "text"))
			}
			_ => Ok(Value::Null),
		}
	}
}

fn args_string(args: &Value, key: &str) -> Value {
	Value::String(args.get(key).and_then(Value::as_str).unwrap_or("").to_string())
}

#[derive(Default)]
pub(crate) struct HostSlots {
	pub actions: Option<Arc<dyn ExtensionActionsHost>>,
	pub ui: Option<Arc<dyn ExtensionUiHost>>,
}

pub(crate) type SharedHostSlots = Arc<Mutex<HostSlots>>;

/// Context descriptor passed to JS handlers and callbacks.
pub fn default_context_info() -> Value {
	json!({"cwd": "", "mode": "print", "hasUI": false})
}

/// Output of an event dispatch: the possibly mutated event plus per-extension results.
#[derive(Debug, Clone)]
pub struct EventDispatch {
	pub event: Value,
	pub results: Vec<Value>,
}

#[derive(Clone)]
pub struct ExtensionRunner {
	actor: Arc<ActorHandle>,
}

impl std::fmt::Debug for ExtensionRunner {
	fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
		formatter.debug_struct("ExtensionRunner").finish_non_exhaustive()
	}
}

impl ExtensionRunner {
	pub(crate) fn from_actor(actor: Arc<ActorHandle>) -> Self {
		Self { actor }
	}

	pub fn set_actions_host(&self, host: Option<Arc<dyn ExtensionActionsHost>>) {
		if let Ok(mut slots) = self.actor.host_slots().lock() {
			slots.actions = host;
		}
	}

	pub fn set_ui_host(&self, host: Option<Arc<dyn ExtensionUiHost>>) {
		if let Ok(mut slots) = self.actor.host_slots().lock() {
			slots.ui = host;
		}
	}

	pub fn actions_host(&self) -> Option<Arc<dyn ExtensionActionsHost>> {
		self.actor
			.host_slots()
			.lock()
			.ok()
			.and_then(|slots| slots.actions.clone())
	}

	pub fn ui_host(&self) -> Option<Arc<dyn ExtensionUiHost>> {
		self.actor.host_slots().lock().ok().and_then(|slots| slots.ui.clone())
	}

	pub fn context_info(&self) -> Value {
		self.actions_host()
			.map(|host| host.context_info(0))
			.unwrap_or_else(default_context_info)
	}

	pub fn snapshot(&self) -> ExtensionSnapshot {
		self.actor.snapshot().lock().map(|s| s.clone()).unwrap_or_default()
	}

	pub fn extensions(&self) -> Vec<LoadedExtension> {
		self.snapshot()
			.extensions
			.into_iter()
			.filter(|extension| extension.active)
			.collect()
	}

	pub fn diagnostics(&self) -> Vec<ExtensionDiagnostic> {
		let snapshot = self.snapshot();
		let mut errors = snapshot.errors;
		errors.extend(snapshot.warnings);
		errors
	}

	pub fn extension_paths(&self) -> Vec<String> {
		self.snapshot().extension_paths
	}

	pub fn has_handlers(&self, event: &str) -> bool {
		self.snapshot().has_handlers(event)
	}

	pub fn tools(&self) -> Vec<RegisteredToolInfo> {
		self.snapshot().tools
	}

	pub fn get_tool(&self, name: &str) -> Option<RegisteredToolInfo> {
		self.snapshot().tools.into_iter().rev().find(|tool| tool.name == name)
	}

	pub fn commands(&self) -> Vec<RegisteredCommandInfo> {
		self.snapshot().commands
	}

	pub fn get_command(&self, name: &str) -> Option<RegisteredCommandInfo> {
		self.snapshot()
			.commands
			.into_iter()
			.rev()
			.find(|command| command.name == name)
	}

	pub fn command_names(&self) -> Vec<String> {
		self.commands().into_iter().map(|command| command.name).collect()
	}

	pub fn shortcuts(&self) -> Vec<ExtensionShortcutInfo> {
		self.snapshot().shortcuts
	}

	pub fn get_shortcut(&self, key: &str) -> Option<ExtensionShortcutInfo> {
		self.snapshot()
			.shortcuts
			.into_iter()
			.rev()
			.find(|shortcut| shortcut.shortcut.eq_ignore_ascii_case(key))
	}

	pub fn flags(&self) -> Vec<ExtensionFlagInfo> {
		self.snapshot().flags
	}

	pub fn flag_values(&self) -> Map<String, Value> {
		self.snapshot().flag_values
	}

	pub fn get_flag_value(&self, name: &str) -> Option<Value> {
		self.snapshot().flag_values.get(name).cloned()
	}

	pub fn set_flag_value(&self, name: &str, value: Value) {
		if let Ok(mut snapshot) = self.actor.snapshot().lock() {
			snapshot.flag_values.insert(name.to_string(), value);
		}
	}

	pub fn initialize_flag_defaults(&self, values: &BTreeMap<String, Value>) {
		if let Ok(mut snapshot) = self.actor.snapshot().lock() {
			for (name, value) in values {
				snapshot
					.flag_values
					.entry(name.clone())
					.or_insert_with(|| value.clone());
			}
		}
	}

	pub fn markdown_transformers(&self) -> Vec<MarkdownTransformerInfo> {
		self.snapshot().markdown_transformers
	}

	pub fn message_renderers(&self) -> Vec<super::types::MessageRendererInfo> {
		self.snapshot().message_renderers
	}

	pub fn entry_renderers(&self) -> Vec<super::types::EntryRendererInfo> {
		self.snapshot().entry_renderers
	}

	pub fn providers(&self) -> Vec<ProviderRegistrationInfo> {
		self.snapshot().providers
	}

	pub fn virtual_models(&self) -> Vec<VirtualModelRegistrationInfo> {
		self.snapshot().virtual_models
	}

	pub fn tool_renderer_registrations(&self) -> Vec<super::types::ToolRendererRegistrationInfo> {
		self.snapshot().tool_renderers
	}

	pub fn context_usage_info(&self) -> Option<Value> {
		self.context_info()
			.get("contextUsage")
			.cloned()
			.filter(|v| !v.is_null())
	}

	pub fn virtual_model_definition(
		&self,
		registration: &VirtualModelRegistrationInfo,
	) -> Option<crate::core::virtual_models::VirtualModelDefinition> {
		use crate::core::virtual_models::{
			FailedRequest, ModelRoute, ModelRouteRequest, PreviousResponse, VirtualModelDefinition,
		};
		use rusty_ai::model_schema::ModelInputModality;
		let definition = &registration.definition;
		let provider = registration.provider.clone();
		let id = registration.id.clone();
		let name = definition
			.get("name")
			.and_then(Value::as_str)
			.unwrap_or(&id)
			.to_string();
		let thinking_levels = definition
			.get("thinkingLevels")
			.and_then(Value::as_array)
			.map(|levels| {
				levels
					.iter()
					.filter_map(Value::as_str)
					.filter_map(parse_thinking_level)
					.collect::<Vec<_>>()
			});
		let input = definition.get("input").and_then(Value::as_array).map(|items| {
			items
				.iter()
				.filter_map(Value::as_str)
				.filter_map(|item| match item {
					"text" => Some(ModelInputModality::Text),
					"image" => Some(ModelInputModality::Image),
					_ => None,
				})
				.collect::<Vec<_>>()
		});
		let callback = registration.route_callback?;
		let actor = Arc::clone(&self.actor);
		let route: crate::core::virtual_models::VirtualModelRouteFn = Arc::new(move |request: ModelRouteRequest| {
			let actor = Arc::clone(&actor);
			let previous = request.previous.as_ref().map(|previous: &PreviousResponse| {
				json!({"model": previous.model, "thinkingLevel": previous.thinking_level.map(thinking_level_name)})
			});
			let failed = request.failed.as_ref().map(|failed: &FailedRequest| {
				json!({
					"model": failed.model,
					"thinkingLevel": failed.thinking_level.map(thinking_level_name),
					"message": failed.message,
				})
			});
			let payload = json!({
				"model": request.model,
				"thinkingLevel": thinking_level_name(request.thinking_level),
				"reason": request.reason.as_str(),
				"previous": previous,
				"failed": failed,
				"state": request.state,
				"messages": request.messages,
			});
			Box::pin(async move {
				let response =
					tokio::task::spawn_blocking(move || actor.invoke_raw_callback_blocking(callback, json!([payload])))
						.await
						.ok()
						.and_then(|result| result.ok())
						.unwrap_or(Value::Null);
				let model = response
					.get("model")
					.and_then(|value| serde_json::from_value::<rusty_ai::types::Model>(value.clone()).ok())
					.unwrap_or(request.model.clone());
				let thinking_level = response
					.get("thinkingLevel")
					.and_then(Value::as_str)
					.and_then(parse_thinking_level)
					.unwrap_or(request.thinking_level);
				ModelRoute {
					model,
					thinking_level,
					state: response.get("state").cloned(),
				}
			})
		});
		Some(VirtualModelDefinition {
			provider,
			id,
			name,
			thinking_levels,
			context_window: definition.get("contextWindow").and_then(Value::as_f64),
			max_tokens: definition.get("maxTokens").and_then(Value::as_f64),
			input,
			route,
		})
	}

	pub fn build_tool_definitions(&self) -> Vec<ToolDefinition> {
		self.snapshot()
			.tools
			.into_iter()
			.map(|tool| self.tool_definition_from_info(tool))
			.collect()
	}

	fn tool_definition_from_info(&self, info: RegisteredToolInfo) -> ToolDefinition {
		let actor = Arc::clone(&self.actor);
		let execute_id = info.execute_callback;
		let prompt_guidelines = info.prompt_guidelines.clone();
		let prepare_id = info.prepare_arguments_callback;
		let actor_prepare = Arc::clone(&self.actor);
		let execute: ToolDefinitionExecute = Arc::new(move |tool_call_id, params, ctx, on_update, _ext_ctx| {
			let actor = Arc::clone(&actor);
			let tool_call_id = tool_call_id.to_string();
			let ctx_info = json!({
				"cwd": ctx.cwd,
				"mode": "tool",
				"hasUI": false,
				"aborted": ctx.signal.as_ref().is_some_and(|token| token.is_cancelled()),
			});
			Box::pin(async move {
				let update: Option<Arc<dyn Fn(Value) + Send + Sync>> = on_update.map(|callback| {
					Arc::new(move |value: Value| {
						let result = tool_result_from_json(value);
						callback(result);
					}) as Arc<dyn Fn(Value) + Send + Sync>
				});
				match actor
					.invoke_tool(execute_id, &tool_call_id, params, ctx_info, update)
					.await
				{
					Ok(value) => Ok(tool_result_from_json(value)),
					Err(error) => Ok(ToolResult::error(error)),
				}
			})
		});
		ToolDefinition {
			name: info.name.clone(),
			label: info.label.clone(),
			description: info.description.clone(),
			prompt_snippet: info.prompt_snippet.clone(),
			prompt_guidelines,
			parameters: info.parameters.clone(),
			constrained_sampling: info
				.constrained_sampling
				.clone()
				.and_then(|value| serde_json::from_value(value).ok())
				.or_else(|| crate::core::tools::default_constrained_sampling(&info.name)),
			output_schema: info.output_schema.clone(),
			prepare_arguments: prepare_id.map(|id| {
				Arc::new(move |args: Value| -> Value {
					actor_prepare
						.invoke_raw_callback_blocking(id, json!([args]))
						.unwrap_or(Value::Null)
				}) as Arc<dyn Fn(Value) -> Value + Send + Sync>
			}),
			execute,
			render_shell: info.render_shell.as_deref().map(|shell| match shell {
				"self" => crate::core::tools::renderers::types::RenderShell::SelfRenderer,
				_ => crate::core::tools::renderers::types::RenderShell::Default,
			}),
			render_call: info
				.render_call_callback
				.map(|callback| self.make_render_call(callback)),
			render_result: info
				.render_result_callback
				.map(|callback| self.make_render_result(callback)),
		}
	}

	fn make_render_call(&self, callback: u64) -> crate::core::tools::renderers::types::RenderCallFn {
		let actor = Arc::clone(&self.actor);
		Arc::new(
			move |args: &Value,
			      _theme: &crate::modes::interactive::theme::theme::Theme,
			      context: &mut crate::core::tools::renderers::types::ToolRenderContext| {
				let context_json = tool_render_context_json(context);
				let payload = json!({"args": [args.clone()], "context": context_json});
				match actor.invoke_render_callback_blocking(callback, "call", payload) {
					Ok(component_id) => Box::new(super::component::JsComponent::new(Arc::clone(&actor), component_id)),
					Err(error) => Box::new(crate::modes::interactive::components::themed_text::ThemedText::new(
						Box::new(move || format!("[extension renderer error: {error}]")),
						0,
						0,
					)),
				}
			},
		)
	}

	fn make_render_result(&self, callback: u64) -> crate::core::tools::renderers::types::RenderResultFn {
		let actor = Arc::clone(&self.actor);
		Arc::new(
			move |result: &ToolResult,
			      options: &crate::core::tools::renderers::types::ToolRenderResultOptions,
			      _theme: &crate::modes::interactive::theme::theme::Theme,
			      context: &mut crate::core::tools::renderers::types::ToolRenderContext| {
				let value = json!({
					"content": result.content,
					"details": result.details,
					"structuredContent": result.structured_content,
					"usage": result.usage,
					"isError": result.is_error,
					"terminate": result.terminate,
				});
				let options_json = json!({"expanded": options.expanded, "isPartial": options.is_partial});
				let context_json = tool_render_context_json(context);
				let payload = json!({"args": [value, options_json], "context": context_json});
				match actor.invoke_render_callback_blocking(callback, "result", payload) {
					Ok(component_id) => Box::new(super::component::JsComponent::new(Arc::clone(&actor), component_id)),
					Err(error) => Box::new(crate::modes::interactive::components::themed_text::ThemedText::new(
						Box::new(move || format!("[extension renderer error: {error}]")),
						0,
						0,
					)),
				}
			},
		)
	}

	pub fn invoke_component_factory(&self, callback_id: u64) -> Result<Value, String> {
		self.actor.invoke_component_factory_blocking(callback_id, json!([]))
	}

	pub fn invoke_component_factory_with_args(&self, callback_id: u64, args: Value) -> Result<Value, String> {
		self.actor.invoke_component_factory_blocking(callback_id, args)
	}

	pub fn invoke_terminal_input(&self, callback_id: u64, data: &str) -> Option<Value> {
		self.actor
			.invoke_raw_callback_timeout(callback_id, json!([data]), std::time::Duration::from_millis(15))
	}

	pub fn invoke_autocomplete_factory(&self, callback_id: u64, base: Value) -> Result<Value, String> {
		self.actor.invoke_autocomplete_factory_blocking(callback_id, base)
	}

	pub fn invoke_autocomplete_provider(&self, provider_id: &str, payload: Value) -> Result<Value, String> {
		self.actor.invoke_autocomplete_provider_blocking(provider_id, payload)
	}

	pub fn make_component(&self, component_id: u64) -> Box<dyn rusty_tui::tui::Component> {
		Box::new(super::component::JsComponent::new(
			Arc::clone(&self.actor),
			component_id,
		))
	}

	pub fn resolve_tool_renderers(
		&self,
		tool_name: &str,
		base: Option<crate::core::tools::renderers::types::ToolRenderers>,
	) -> Option<crate::core::tools::renderers::types::ToolRenderers> {
		use crate::core::tools::renderers::types::{RenderShell, ToolRenderers};
		let registrations = self.snapshot().tool_renderers;
		if registrations.is_empty() {
			return base;
		}
		let mut current = base;
		for registration in registrations.into_iter().rev() {
			let base_json = json!({
				"renderShell": current.as_ref().and_then(|renderers| renderers.render_shell).map(|shell| match shell {
					RenderShell::SelfRenderer => "self",
					RenderShell::Default => "default",
				}),
			});
			let response = match self
				.actor
				.invoke_tool_renderer_blocking(registration.callback, tool_name, base_json)
			{
				Ok(value) => value,
				Err(_) => continue,
			};
			if response.is_null() {
				continue;
			}
			let render_shell = response
				.get("renderShell")
				.and_then(Value::as_str)
				.map(|shell| match shell {
					"self" => RenderShell::SelfRenderer,
					_ => RenderShell::Default,
				});
			let render_call = response
				.get("renderCallId")
				.and_then(Value::as_u64)
				.map(|id| self.make_render_call(id));
			let render_result = response
				.get("renderResultId")
				.and_then(Value::as_u64)
				.map(|id| self.make_render_result(id));
			let previous = current.clone();
			current = Some(ToolRenderers {
				render_shell: render_shell.or_else(|| previous.as_ref().and_then(|renderers| renderers.render_shell)),
				render_call: render_call
					.or_else(|| previous.as_ref().and_then(|renderers| renderers.render_call.clone())),
				render_result: render_result
					.or_else(|| previous.as_ref().and_then(|renderers| renderers.render_result.clone())),
			});
		}
		current
	}

	pub fn markdown_transformer_functions(
		&self,
	) -> Vec<crate::modes::interactive::components::markdown_transform::MarkdownTransformer> {
		use crate::modes::interactive::components::markdown_transform::{
			MarkdownTransformContext, MarkdownTransformer,
		};
		let actor = Arc::clone(&self.actor);
		self.snapshot()
			.markdown_transformers
			.into_iter()
			.map(move |info| {
				let actor = Arc::clone(&actor);
				let message_types = info.message_types.clone();
				std::rc::Rc::new(move |markdown: &str, context: &MarkdownTransformContext| {
					if !message_types.is_empty()
						&& !message_types
							.iter()
							.any(|message_type| message_type == context.message_type)
					{
						return None;
					}
					let payload = json!([
						markdown,
						{
							"messageType": context.message_type,
							"isStreaming": context.is_streaming,
							"availableWidth": context.available_width,
							"messageId": context.message_id,
							"timestamp": context.timestamp,
						}
					]);
					match actor.invoke_raw_callback_blocking(info.callback, payload) {
						Ok(Value::String(text)) => Some(text),
						Ok(Value::Null) => None,
						Ok(other) => Some(
							other
								.as_str()
								.map(str::to_string)
								.unwrap_or_else(|| markdown.to_string()),
						),
						Err(_) => None,
					}
				}) as MarkdownTransformer
			})
			.collect()
	}

	pub fn markdown_transformers_for_message_type(
		&self,
		message_type: &str,
	) -> Vec<crate::modes::interactive::components::markdown_transform::MarkdownTransformer> {
		use crate::modes::interactive::components::markdown_transform::{
			MarkdownTransformContext, MarkdownTransformer,
		};
		let actor = Arc::clone(&self.actor);
		self.snapshot()
			.markdown_transformers
			.into_iter()
			.filter(|info| info.message_types.iter().any(|entry| entry == message_type))
			.map(move |info| {
				let actor = Arc::clone(&actor);
				std::rc::Rc::new(move |markdown: &str, context: &MarkdownTransformContext| {
					let payload = json!([
						markdown,
						{
							"messageType": context.message_type,
							"isStreaming": context.is_streaming,
							"availableWidth": context.available_width,
							"messageId": context.message_id,
							"timestamp": context.timestamp,
						}
					]);
					match actor.invoke_raw_callback_blocking(info.callback, payload) {
						Ok(Value::String(text)) => Some(text),
						Ok(Value::Null) => None,
						Ok(other) => Some(
							other
								.as_str()
								.map(str::to_string)
								.unwrap_or_else(|| markdown.to_string()),
						),
						Err(_) => None,
					}
				}) as MarkdownTransformer
			})
			.collect()
	}

	pub fn message_renderer_functions(
		&self,
	) -> std::collections::HashMap<String, crate::modes::interactive::components::custom_message::MessageRenderer> {
		use crate::modes::interactive::components::custom_message::{MessageRenderOptions, MessageRenderer};
		let actor = Arc::clone(&self.actor);
		self.snapshot()
			.message_renderers
			.into_iter()
			.map(|info| {
				let actor = Arc::clone(&actor);
				let callback = info.callback;
				let renderer: MessageRenderer = std::rc::Rc::new(
					move |message: &crate::core::messages::CustomMessage,
					      options: MessageRenderOptions|
					      -> Option<Box<dyn rusty_tui::tui::Component>> {
						let message_json = json!({
							"role": "custom",
							"customType": message.custom_type,
							"content": message.content,
							"display": message.display,
							"details": message.details,
							"timestamp": message.timestamp,
						});
						let options_json = json!({
							"expanded": options.expanded,
							"outputPad": options.output_pad,
						});
						let result = actor.invoke_raw_callback_blocking(callback, json!([message_json, options_json]));
						match result {
							Ok(value) => value.get("componentId").and_then(Value::as_u64).map(|id| {
								Box::new(super::component::JsComponent::new(Arc::clone(&actor), id))
									as Box<dyn rusty_tui::tui::Component>
							}),
							Err(_) => None,
						}
					},
				);
				(info.custom_type, renderer)
			})
			.collect()
	}

	pub fn entry_renderer_functions(
		&self,
	) -> std::collections::HashMap<String, crate::modes::interactive::components::custom_entry::EntryRenderer> {
		use crate::modes::interactive::components::custom_entry::{EntryRenderOptions, EntryRenderer};
		let actor = Arc::clone(&self.actor);
		self.snapshot()
			.entry_renderers
			.into_iter()
			.map(|info| {
				let actor = Arc::clone(&actor);
				let callback = info.callback;
				let renderer: EntryRenderer = std::rc::Rc::new(
					move |entry: &crate::modes::interactive::components::custom_entry::CustomEntry,
					      options: EntryRenderOptions|
					      -> Option<Box<dyn rusty_tui::tui::Component>> {
						let entry_json = json!({
							"customType": entry.custom_type,
							"data": entry.data,
						});
						let options_json = json!({"expanded": options.expanded});
						match actor.invoke_raw_callback_blocking(callback, json!([entry_json, options_json])) {
							Ok(value) => value.get("componentId").and_then(Value::as_u64).map(|id| {
								Box::new(super::component::JsComponent::new(Arc::clone(&actor), id))
									as Box<dyn rusty_tui::tui::Component>
							}),
							Err(_) => None,
						}
					},
				);
				(info.custom_type, renderer)
			})
			.collect()
	}

	pub async fn emit_event(&self, event: &Value) -> Result<EventDispatch, String> {
		let event_name = event.get("type").and_then(Value::as_str).unwrap_or("");
		if event_name.is_empty() || !self.has_handlers(event_name) {
			return Ok(EventDispatch {
				event: event.clone(),
				results: Vec::new(),
			});
		}
		let ctx_info = self.context_info();
		self.actor.dispatch_event(event_name, event, &ctx_info).await
	}

	pub fn emit_event_blocking(&self, event: &Value) -> Result<EventDispatch, String> {
		let event_name = event.get("type").and_then(Value::as_str).unwrap_or("");
		if event_name.is_empty() || !self.has_handlers(event_name) {
			return Ok(EventDispatch {
				event: event.clone(),
				results: Vec::new(),
			});
		}
		let ctx_info = self.context_info();
		self.actor.dispatch_event_blocking(event_name, event, &ctx_info)
	}

	pub async fn emit_event_with_ctx(&self, event: &Value, ctx: &Value) -> Result<EventDispatch, String> {
		let event_name = event.get("type").and_then(Value::as_str).unwrap_or("");
		if event_name.is_empty() || !self.has_handlers(event_name) {
			return Ok(EventDispatch {
				event: event.clone(),
				results: Vec::new(),
			});
		}
		self.actor.dispatch_event(event_name, event, ctx).await
	}

	pub async fn execute_command(&self, name: &str, args: &str, ctx_info: Value) -> Result<Value, String> {
		let command = self
			.get_command(name)
			.ok_or_else(|| format!("Unknown extension command: {name}"))?;
		self.actor
			.invoke_command(command.handler_callback, args, ctx_info)
			.await
	}

	pub fn command_argument_completions(&self, name: &str, prefix: &str) -> Option<Vec<Value>> {
		let command = self.get_command(name)?;
		let callback = command.argument_completions_callback?;
		let value = self
			.actor
			.invoke_raw_callback_blocking(callback, json!([prefix]))
			.ok()?;
		value.as_array().cloned()
	}

	pub async fn execute_shortcut(&self, key: &str, ctx_info: Value) -> Result<Value, String> {
		let shortcut = self
			.get_shortcut(key)
			.ok_or_else(|| format!("Unknown extension shortcut: {key}"))?;
		self.actor.invoke_shortcut(shortcut.handler_callback, ctx_info).await
	}

	pub async fn emit_project_trust(
		&self,
		cwd: &str,
		mode: &str,
		has_ui: bool,
	) -> super::types::ProjectTrustEventOutcome {
		let ctx = json!({
			"cwd": cwd,
			"mode": mode,
			"hasUI": has_ui,
			"isProjectTrusted": false,
		});
		let event = json!({"type": "project_trust", "cwd": cwd});
		let Ok(dispatch) = self.actor.dispatch_event("project_trust", &event, &ctx).await else {
			return super::types::ProjectTrustEventOutcome::default();
		};
		let mut outcome = super::types::ProjectTrustEventOutcome::default();
		for entry in dispatch.results {
			if let Some(error) = entry.get("error").and_then(Value::as_str) {
				outcome.errors.push(format!(
					"Extension \"{}\" project_trust error: {error}",
					entry
						.get("extIndex")
						.and_then(Value::as_u64)
						.and_then(|index| self.extension_info(index as usize))
						.map(|info| info.path)
						.unwrap_or_else(|| "<unknown>".to_string())
				));
				continue;
			}
			let Some(result) = entry.get("result").and_then(Value::as_object) else {
				continue;
			};
			match result.get("trusted").and_then(Value::as_str) {
				Some("yes") => {
					outcome.trusted = Some(true);
					outcome.remember = result.get("remember").and_then(Value::as_bool);
					break;
				}
				Some("no") => {
					outcome.trusted = Some(false);
					outcome.remember = result.get("remember").and_then(Value::as_bool);
					break;
				}
				_ => {}
			}
		}
		outcome
	}

	pub async fn discover_resources(&self, cwd: &str, reason: &str) -> super::types::DiscoveredResources {
		let dispatch = self
			.emit_event(&json!({"type": "resources_discover", "cwd": cwd, "reason": reason}))
			.await;
		match dispatch {
			Ok(dispatch) => super::types::DiscoveredResources::from_dispatch(&dispatch),
			Err(_) => super::types::DiscoveredResources::default(),
		}
	}

	pub fn report_error(&self, ext_index: usize, event: &str, message: &str, stack: Option<&str>) {
		if let Some(host) = self.actions_host() {
			host.report_error(ext_index, event, message, stack);
		}
	}

	pub fn extension_info(&self, index: usize) -> Option<LoadedExtension> {
		self.snapshot().extensions.get(index).cloned()
	}

	pub fn shutdown(&self) {
		self.actor.shutdown();
	}
}

type ToolDefinitionExecute = crate::core::tools::tool_definition_wrapper::ToolExecuteFn;

fn tool_render_context_json(context: &crate::core::tools::renderers::types::ToolRenderContext) -> Value {
	json!({
		"args": context.args,
		"toolCallId": context.tool_call_id,
		"cwd": context.cwd,
		"executionStarted": context.execution_started,
		"argsComplete": context.args_complete,
		"isPartial": context.is_partial,
		"expanded": context.expanded,
		"showImages": context.show_images,
		"isError": context.is_error,
		"durationMs": context.duration_ms,
		"outputPad": context.output_pad,
	})
}

pub fn tool_result_from_json(value: Value) -> ToolResult {
	let mut result = ToolResult::default();
	if let Some(content) = value.get("content") {
		if let Ok(blocks) = serde_json::from_value::<Vec<rusty_ai::types::ContentBlock>>(content.clone()) {
			result.content = blocks;
		} else if let Some(text) = content.as_str() {
			result.content = vec![rusty_ai::types::ContentBlock::text(text)];
		} else if let Some(array) = content.as_array() {
			for block in array {
				if let Some(text) = block.get("text").and_then(Value::as_str) {
					result.content.push(rusty_ai::types::ContentBlock::text(text));
				}
			}
		}
	}
	result.details = value.get("details").cloned().unwrap_or(Value::Null);
	result.structured_content = value.get("structuredContent").cloned().filter(|v| !v.is_null());
	result.usage = value.get("usage").cloned().and_then(|v| serde_json::from_value(v).ok());
	result.is_error = value.get("isError").and_then(Value::as_bool).unwrap_or(false);
	result.terminate = value.get("terminate").and_then(Value::as_bool).unwrap_or(false);
	result
}

/// Build a `ToolUpdateCallback` from an optional recorded update sink.
pub fn no_update_callback() -> Option<ToolUpdateCallback> {
	None
}

fn parse_thinking_level(value: &str) -> Option<rusty_ai::model_schema::ModelThinkingLevel> {
	use rusty_ai::model_schema::ModelThinkingLevel;
	match value {
		"off" => Some(ModelThinkingLevel::Off),
		"minimal" => Some(ModelThinkingLevel::Minimal),
		"low" => Some(ModelThinkingLevel::Low),
		"medium" => Some(ModelThinkingLevel::Medium),
		"high" => Some(ModelThinkingLevel::High),
		"xhigh" => Some(ModelThinkingLevel::Xhigh),
		"max" => Some(ModelThinkingLevel::Max),
		_ => None,
	}
}

fn thinking_level_name(level: rusty_ai::model_schema::ModelThinkingLevel) -> &'static str {
	use rusty_ai::model_schema::ModelThinkingLevel;
	match level {
		ModelThinkingLevel::Off => "off",
		ModelThinkingLevel::Minimal => "minimal",
		ModelThinkingLevel::Low => "low",
		ModelThinkingLevel::Medium => "medium",
		ModelThinkingLevel::High => "high",
		ModelThinkingLevel::Xhigh => "xhigh",
		ModelThinkingLevel::Max => "max",
	}
}
