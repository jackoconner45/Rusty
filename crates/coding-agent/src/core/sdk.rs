//! Port of `packages/coding-agent/src/core/sdk.ts` with extension loading omitted.

use std::path::Path;
use std::sync::atomic::{AtomicI64, Ordering};
use std::sync::{Arc, Mutex};

use async_trait::async_trait;
use rusty_agent::types::{
	AgentMessage as RustyAgentMessage, AgentTurnDecision, BoxFuture, FinishTurn, StreamFn, StreamFnTrait,
};
use rusty_agent::{Agent, AgentInitialState, AgentOptions};
use rusty_ai::model_schema::ModelThinkingLevel;
use rusty_ai::models::clamp_thinking_level;
use rusty_ai::types::{
	ContentBlock, Context, Message as RustyMessage, MessageContent, Model, SimpleStreamOptions, StopReason,
	ThinkingBudgets, TranscriptContext, Transport,
};
use rusty_ai::utils::event_stream::AssistantMessageEventStream;
use serde_json::Value;

use crate::config;
use crate::core::agent_session::{
	AgentSession, AgentSessionConfig, ScopedModel, append_boundary_entries_to_manager, coding_message_from_rusty,
	coding_messages_to_llm, parse_boundary_dispatch,
};
use crate::core::auth_guidance::format_no_models_available_message;
use crate::core::billing::handle_billing_response;
use crate::core::cache_warmer::{CacheWarmRequest, CacheWarmer, CacheWarmingSession};
use crate::core::client_identity::get_client_identity;
use crate::core::defaults::DEFAULT_THINKING_LEVEL;
use crate::core::model_resolver::{FindInitialModelOptions, ScopedModel as ResolverScopedModel, find_initial_model};
use crate::core::model_runtime::{CreateModelRuntimeOptions, ModelRuntime};
use crate::core::radius::RadiusBillingState;
use crate::core::resource_loader::{DefaultResourceLoader, DefaultResourceLoaderOptions};
use crate::core::session_manager::{SessionEntry, SessionManager, get_default_session_dir};
use crate::core::settings_manager::{
	DEFAULT_TOOL_NAMES, SettingsManager, apply_tool_modifiers, get_tool_list_error, is_tool_modifier,
};
use crate::core::settings_schema::TransportSetting;
use crate::core::tools::tool_definition_wrapper::ToolDefinition;
use crate::core::virtual_models::get_branch_selection;
use crate::utils::paths::{PathInputOptions, resolve_path};

pub use crate::core::extensions::LoadExtensionsResult;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NoToolsMode {
	All,
	Builtin,
}

#[derive(Default)]
pub struct CreateAgentSessionOptions {
	pub cwd: Option<String>,
	pub agent_dir: Option<String>,
	pub model_runtime: Option<Arc<ModelRuntime>>,
	pub model: Option<Model>,
	pub thinking_level: Option<ModelThinkingLevel>,
	pub scoped_models: Option<Vec<ScopedModel>>,
	pub no_tools: Option<NoToolsMode>,
	pub tools: Option<Vec<String>>,
	pub exclude_tools: Option<Vec<String>>,
	pub custom_tools: Option<Vec<ToolDefinition>>,
	pub resource_loader: Option<Arc<Mutex<DefaultResourceLoader>>>,
	pub session_manager: Option<SessionManager>,
	pub settings_manager: Option<Arc<Mutex<SettingsManager>>>,
}

pub struct CreateAgentSessionResult {
	pub session: AgentSession,
	pub extensions_result: LoadExtensionsResult,
	pub model_fallback_message: Option<String>,
}

struct SharedSessionManager(Arc<Mutex<SessionManager>>);

impl CacheWarmingSession for SharedSessionManager {
	fn append_usage(
		&self,
		kind: &str,
		provider: &str,
		model: &str,
		usage: rusty_ai::types::Usage,
		note: Option<&str>,
	) -> Result<SessionEntry, String> {
		let mut manager = self.0.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
		let usage_value = serde_json::to_value(&usage).map_err(|error| error.to_string())?;
		let id = manager.append_usage(kind, provider, model, usage_value, note)?;
		manager
			.get_entries()
			.iter()
			.rev()
			.find(|entry| entry.get("id").and_then(Value::as_str) == Some(id.as_str()))
			.cloned()
			.ok_or_else(|| format!("Appended usage entry {id} was not found"))
	}

	fn get_branch(&self) -> Vec<SessionEntry> {
		self.0
			.lock()
			.unwrap_or_else(|poisoned| poisoned.into_inner())
			.get_branch(None)
	}
}

fn filter_blocks(blocks: Vec<ContentBlock>) -> Vec<ContentBlock> {
	if !blocks.iter().any(|block| matches!(block, ContentBlock::Image(_))) {
		return blocks;
	}
	let mut result = Vec::with_capacity(blocks.len());
	for block in blocks {
		let block = match block {
			ContentBlock::Image(_) => ContentBlock::text("Image reading is disabled."),
			other => other,
		};
		if let ContentBlock::Text(text) = &block
			&& text.text == "Image reading is disabled."
			&& matches!(
				result.last(),
				Some(ContentBlock::Text(previous)) if previous.text == "Image reading is disabled."
			) {
			continue;
		}
		result.push(block);
	}
	result
}

fn filter_block_images(
	messages: Vec<AgentMessage>,
	settings_manager: Arc<Mutex<SettingsManager>>,
) -> Vec<RustyMessage> {
	if !settings_manager
		.lock()
		.unwrap_or_else(|poisoned| poisoned.into_inner())
		.get_block_images()
	{
		return messages;
	}
	messages
		.into_iter()
		.map(|message| match message {
			RustyMessage::User(mut user) => {
				if let MessageContent::Blocks(blocks) = user.content {
					user.content = MessageContent::Blocks(filter_blocks(blocks));
				}
				RustyMessage::User(user)
			}
			RustyMessage::ToolResult(mut result) => {
				result.content = filter_blocks(result.content);
				RustyMessage::ToolResult(result)
			}
			other => other,
		})
		.collect()
}

type AgentMessage = RustyAgentMessage;

fn parse_thinking_budgets(value: Option<serde_json::Map<String, Value>>) -> Option<ThinkingBudgets> {
	let map = value?;
	let read = |key: &str| map.get(key).and_then(Value::as_u64);
	let budgets = ThinkingBudgets {
		minimal: read("minimal"),
		low: read("low"),
		medium: read("medium"),
		high: read("high"),
	};
	if budgets.minimal.is_none() && budgets.low.is_none() && budgets.medium.is_none() && budgets.high.is_none() {
		None
	} else {
		Some(budgets)
	}
}

fn transport_from_setting(setting: TransportSetting) -> Transport {
	match setting {
		TransportSetting::Sse => Transport::Sse,
		TransportSetting::Websocket => Transport::Websocket,
		TransportSetting::WebsocketCached => Transport::WebsocketCached,
		TransportSetting::Auto => Transport::Auto,
	}
}

fn thinking_level_name(level: ModelThinkingLevel) -> &'static str {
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

fn tool_name_matches(pattern: &str, name: &str) -> bool {
	if pattern == "*" {
		return true;
	}
	let parts: Vec<&str> = pattern.split('*').collect();
	if parts.len() == 1 {
		return pattern == name;
	}
	let mut remaining = name;
	for (index, part) in parts.iter().enumerate() {
		if part.is_empty() {
			continue;
		}
		if index == 0 {
			if !remaining.starts_with(part) {
				return false;
			}
			remaining = &remaining[part.len()..];
		} else if index == parts.len() - 1 {
			if !remaining.ends_with(part) {
				return false;
			}
		} else if let Some(position) = remaining.find(part) {
			remaining = &remaining[position + part.len()..];
		} else {
			return false;
		}
	}
	true
}

struct SdkStreamFn {
	model_runtime: Arc<ModelRuntime>,
	settings_manager: Arc<Mutex<SettingsManager>>,
	cache_warmer: CacheWarmer,
	session_manager: Arc<Mutex<SessionManager>>,
	agent_ref: Arc<Mutex<Option<Agent>>>,
	extension_runner_slot: Arc<Mutex<Option<Arc<crate::core::extensions::ExtensionRunner>>>>,
}

#[async_trait]
impl StreamFnTrait for SdkStreamFn {
	async fn stream(
		&self,
		model: Model,
		context: TranscriptContext,
		options: SimpleStreamOptions,
	) -> AssistantMessageEventStream {
		let (provider_retry, http_idle_timeout, websocket_timeout) = {
			let settings = self
				.settings_manager
				.lock()
				.unwrap_or_else(|poisoned| poisoned.into_inner());
			(
				settings.get_provider_retry_settings(),
				settings
					.get_http_idle_timeout_ms()
					.unwrap_or(crate::core::http_dispatcher::DEFAULT_HTTP_IDLE_TIMEOUT_MS),
				settings.get_websocket_connect_timeout_ms().ok().flatten(),
			)
		};
		let effective_timeout = if http_idle_timeout == 0 {
			2_147_483_647u64
		} else {
			http_idle_timeout.max(0) as u64
		};
		let mut options = options;
		if options.stream.timeout_ms.is_none() {
			options.stream.timeout_ms = provider_retry
				.timeout_ms
				.filter(|ms| *ms >= 0)
				.map(|ms| ms as u64)
				.or(Some(effective_timeout));
		}
		if options.stream.websocket_connect_timeout_ms.is_none() {
			options.stream.websocket_connect_timeout_ms = websocket_timeout.filter(|ms| *ms >= 0).map(|ms| ms as u64);
		}
		if options.stream.max_retries.is_none() {
			options.stream.max_retries = provider_retry
				.max_retries
				.filter(|retries| *retries >= 0)
				.map(|retries| retries as u32);
		}
		if options.stream.max_retry_delay_ms.is_none() {
			options.stream.max_retry_delay_ms = Some(provider_retry.max_retry_delay_ms.max(0) as u64);
		}
		options.stream.identity = Some(get_client_identity());

		let session_id = self
			.session_manager
			.lock()
			.unwrap_or_else(|poisoned| poisoned.into_inner())
			.get_session_id()
			.to_string();
		if options.stream.session_id.as_deref() == Some(session_id.as_str()) {
			let request_model = model.clone();
			let captured_messages = context.messages.clone();
			let agent_ref = Arc::clone(&self.agent_ref);
			let is_current: Arc<dyn Fn() -> bool + Send + Sync> = Arc::new(move || {
				let Some(agent) = agent_ref
					.lock()
					.unwrap_or_else(|poisoned| poisoned.into_inner())
					.clone()
				else {
					return false;
				};
				let state = agent.state();
				state.model.provider == request_model.provider
					&& state.model.id == request_model.id
					&& captured_messages.len() <= state.messages.len()
					&& captured_messages
						.iter()
						.zip(state.messages.iter())
						.all(|(left, right)| left == right)
			});
			let warm_context = Context {
				messages: context.messages.clone(),
				system_prompt: None,
				tools: None,
			};
			self.cache_warmer.start(
				CacheWarmRequest {
					model: model.clone(),
					context: warm_context,
					options: options.clone(),
				},
				is_current,
			);
		}
		let existing_transform = options.stream.transform_headers.clone();
		let runner_slot = Arc::clone(&self.extension_runner_slot);
		options.stream.transform_headers = Some(Arc::new(move |headers: rusty_ai::types::ProviderHeaders| {
			let runner_slot = Arc::clone(&runner_slot);
			let existing_transform = existing_transform.clone();
			Box::pin(async move {
				let headers = if let Some(existing) = existing_transform {
					existing(headers).await?
				} else {
					headers
				};
				let runner = runner_slot
					.lock()
					.unwrap_or_else(|poisoned| poisoned.into_inner())
					.clone();
				let Some(runner) = runner else {
					return Ok(headers);
				};
				if !runner.has_handlers("before_provider_headers") {
					return Ok(headers);
				}
				let mut map = serde_json::Map::new();
				for (key, value) in &headers {
					map.insert(
						key.clone(),
						value
							.clone()
							.map(serde_json::Value::String)
							.unwrap_or(serde_json::Value::Null),
					);
				}
				let event = serde_json::json!({"type": "before_provider_headers", "headers": map});
				let dispatch = runner.emit_event(&event).await?;
				let updated = dispatch.event.get("headers").and_then(serde_json::Value::as_object);
				let mut result = rusty_ai::types::ProviderHeaders::new();
				if let Some(updated) = updated {
					for (key, value) in updated {
						result.insert(
							key.clone(),
							match value {
								serde_json::Value::Null => None,
								serde_json::Value::String(text) => Some(text.clone()),
								other => Some(other.to_string()),
							},
						);
					}
				} else {
					result = headers;
				}
				Ok(result)
			})
		}));
		let stream_context = Context {
			messages: context.messages,
			system_prompt: None,
			tools: None,
		};
		self.model_runtime.stream_simple(&model, stream_context, Some(options))
	}
}

/// Create an AgentSession with default or caller-provided services.
pub async fn create_agent_session(options: CreateAgentSessionOptions) -> Result<CreateAgentSessionResult, String> {
	let cwd_input = match options.cwd.as_deref() {
		Some(cwd) => cwd.to_string(),
		None => match options.session_manager.as_ref() {
			Some(manager) => manager.get_cwd().to_string(),
			None => std::env::current_dir()
				.map(|dir| dir.to_string_lossy().into_owned())
				.unwrap_or_else(|_| ".".to_string()),
		},
	};
	let cwd = resolve_path(&cwd_input, &cwd_input, &PathInputOptions::default());
	let agent_dir = options
		.agent_dir
		.as_deref()
		.map(|dir| resolve_path(dir, dir, &PathInputOptions::default()))
		.unwrap_or_else(config::get_agent_dir);

	let model_runtime = match options.model_runtime {
		Some(runtime) => runtime,
		None => {
			let auth_path = options
				.agent_dir
				.as_ref()
				.map(|_| Path::new(&agent_dir).join("auth.json").to_string_lossy().into_owned());
			let models_path = options
				.agent_dir
				.as_ref()
				.map(|_| Some(Path::new(&agent_dir).join("models.json").to_string_lossy().into_owned()));
			Arc::new(
				ModelRuntime::create(CreateModelRuntimeOptions {
					auth_path,
					models_path,
					..Default::default()
				})
				.await,
			)
		}
	};

	let settings_manager = match (options.settings_manager, options.resource_loader.as_ref()) {
		(Some(settings), _) => settings,
		(None, Some(loader)) => loader
			.lock()
			.unwrap_or_else(|poisoned| poisoned.into_inner())
			.settings_manager(),
		(None, None) => Arc::new(Mutex::new(SettingsManager::create(&cwd, &agent_dir, true))),
	};

	let resource_loader = match options.resource_loader {
		Some(loader) => loader,
		None => {
			let loader = DefaultResourceLoader::new(DefaultResourceLoaderOptions {
				cwd: cwd.clone(),
				agent_dir: agent_dir.clone(),
				settings_manager: Some(Arc::clone(&settings_manager)),
				..Default::default()
			});
			let loader = Arc::new(Mutex::new(loader));
			loader
				.lock()
				.unwrap_or_else(|poisoned| poisoned.into_inner())
				.reload_sync();
			loader
		}
	};

	let extensions_result = resource_loader
		.lock()
		.unwrap_or_else(|poisoned| poisoned.into_inner())
		.get_extensions();
	let extension_runner = extensions_result.runtime.clone();
	let extension_runner_slot: Arc<Mutex<Option<Arc<crate::core::extensions::ExtensionRunner>>>> =
		Arc::new(Mutex::new(extension_runner.clone()));
	let session_manager = match options.session_manager {
		Some(manager) => manager,
		None => {
			let session_dir = get_default_session_dir(&cwd, Some(agent_dir.as_str()));
			SessionManager::create_with(&cwd, Some(&session_dir), None)?
		}
	};
	let session_manager = Arc::new(Mutex::new(session_manager));

	let (has_existing_session, has_thinking_entry, session_model, existing_thinking_level) = {
		let manager = session_manager.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
		let existing_session = manager.build_session_context();
		let has_existing = !existing_session.messages.is_empty();
		let branch = manager.get_branch(None);
		let has_thinking = branch
			.iter()
			.any(|entry| entry.get("type").and_then(Value::as_str) == Some("thinking_level_change"));
		let session_model = if has_existing {
			get_branch_selection(&branch, |provider, model_id| {
				model_runtime.get_model(provider, model_id)
			})
		} else {
			None
		};
		(
			has_existing,
			has_thinking,
			session_model,
			existing_session.thinking_level,
		)
	};

	let mut model = options.model;
	let mut model_fallback_message: Option<String> = None;
	if model.is_none() {
		let resolved_scoped: Vec<ResolverScopedModel> = options
			.scoped_models
			.as_deref()
			.unwrap_or(&[])
			.iter()
			.map(|scoped| ResolverScopedModel {
				model: scoped.model.clone(),
				thinking_level: scoped.thinking_level,
			})
			.collect();
		let (default_provider, default_model_id, default_thinking, thinking_levels) = {
			let settings = settings_manager.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
			(
				settings.get_default_provider(),
				settings.get_default_model(),
				settings.get_default_thinking_level(),
				settings.get_all_model_thinking_levels(),
			)
		};
		let session_model_refs = session_model
			.as_ref()
			.map(|selection| (selection.provider.as_str(), selection.model_id.as_str()));
		let result = find_initial_model(&FindInitialModelOptions {
			scoped_models: &resolved_scoped,
			is_continuing: has_existing_session,
			session_model: session_model_refs,
			default_provider: default_provider.as_deref(),
			default_model_id: default_model_id.as_deref(),
			default_thinking_level: default_thinking,
			model_thinking_levels: Some(&thinking_levels),
			model_runtime: model_runtime.as_ref(),
		})
		.await;
		model = result.model;
		model_fallback_message = result.fallback_message;
		if let Some(selected) = model.as_ref() {
			if let Some(message) = model_fallback_message.as_mut() {
				message.push_str(&format!(" Using {}/{}", selected.provider, selected.id));
			}
		} else {
			let login_guidance = format_no_models_available_message();
			model_fallback_message = Some(match model_fallback_message {
				Some(message) if !message.is_empty() => format!("{message} {login_guidance}"),
				_ => login_guidance,
			});
		}
	}

	let mut thinking_level = options.thinking_level;
	if thinking_level.is_none() && has_existing_session {
		thinking_level = Some(if has_thinking_entry {
			crate::cli::args::is_valid_thinking_level(&existing_thinking_level).unwrap_or(DEFAULT_THINKING_LEVEL)
		} else {
			settings_manager
				.lock()
				.unwrap_or_else(|poisoned| poisoned.into_inner())
				.get_default_thinking_level()
				.unwrap_or(DEFAULT_THINKING_LEVEL)
		});
	}
	if thinking_level.is_none()
		&& let Some(selected) = &model
	{
		thinking_level = settings_manager
			.lock()
			.unwrap_or_else(|poisoned| poisoned.into_inner())
			.get_model_thinking_level(&selected.provider, &selected.id);
	}
	if thinking_level.is_none() {
		thinking_level = Some(
			settings_manager
				.lock()
				.unwrap_or_else(|poisoned| poisoned.into_inner())
				.get_default_thinking_level()
				.unwrap_or(DEFAULT_THINKING_LEVEL),
		);
	}
	let thinking_level = match &model {
		Some(selected) => clamp_thinking_level(selected, thinking_level.unwrap_or(DEFAULT_THINKING_LEVEL)),
		None => ModelThinkingLevel::Off,
	};

	if let Some(tools) = &options.tools
		&& let Some(error) = get_tool_list_error(tools)
	{
		return Err(format!("Invalid tools option: {error}"));
	}
	let default_tool_names: Vec<String> = if options.no_tools.is_some() {
		Vec::new()
	} else {
		settings_manager
			.lock()
			.unwrap_or_else(|poisoned| poisoned.into_inner())
			.get_default_tools()
			.unwrap_or_else(|| DEFAULT_TOOL_NAMES.iter().map(|name| (*name).to_string()).collect())
	};
	let tool_modifiers = options
		.tools
		.as_ref()
		.filter(|tools| tools.iter().any(|entry| is_tool_modifier(entry)))
		.cloned();
	let selected_tool_names = if let Some(modifiers) = &tool_modifiers {
		Some(apply_tool_modifiers(&default_tool_names, modifiers))
	} else {
		options.tools.clone()
	};
	let allowed_tool_names = if tool_modifiers.is_some() {
		if options.no_tools == Some(NoToolsMode::All) {
			selected_tool_names.clone()
		} else {
			None
		}
	} else {
		options
			.tools
			.clone()
			.or_else(|| (options.no_tools == Some(NoToolsMode::All)).then(Vec::new))
	};
	let excluded_tool_names = options.exclude_tools.clone();
	let initial_active_tool_names: Vec<String> = selected_tool_names
		.clone()
		.unwrap_or_else(|| default_tool_names.clone())
		.into_iter()
		.filter(|name| {
			!excluded_tool_names
				.as_ref()
				.is_some_and(|patterns| patterns.iter().any(|pattern| tool_name_matches(pattern, name)))
		})
		.collect();
	let uses_default_tools = (options.tools.is_none() || tool_modifiers.is_some()) && options.no_tools.is_none();
	let default_tool_modifiers = tool_modifiers.unwrap_or_default();
	let scoped_models = options.scoped_models.unwrap_or_default();

	let find_initial_placeholder = Arc::new(Mutex::new(None::<Agent>));
	let cache_warmer = {
		let settings_for_mode = Arc::clone(&settings_manager);
		CacheWarmer::new(
			Arc::clone(&model_runtime),
			SharedSessionManager(Arc::clone(&session_manager)),
			Arc::new(move || {
				settings_for_mode
					.lock()
					.unwrap_or_else(|poisoned| poisoned.into_inner())
					.get_cache_warming_mode()
			}),
			None,
		)
	};
	let stream_fn: StreamFn = Arc::new(SdkStreamFn {
		model_runtime: Arc::clone(&model_runtime),
		settings_manager: Arc::clone(&settings_manager),
		cache_warmer: cache_warmer.clone(),
		session_manager: Arc::clone(&session_manager),
		agent_ref: Arc::clone(&find_initial_placeholder),
		extension_runner_slot: Arc::clone(&extension_runner_slot),
	});
	let settings_for_convert = Arc::clone(&settings_manager);
	let convert_to_llm: rusty_agent::types::ConvertToLlm = Arc::new(move |messages: Vec<RustyAgentMessage>| {
		let settings = Arc::clone(&settings_for_convert);
		let future: BoxFuture<Vec<RustyMessage>> = Box::pin(async move { filter_block_images(messages, settings) });
		future
	});
	let (steering_mode, follow_up_mode, transport_setting, thinking_budgets_setting, max_retry_delay_ms) = {
		let settings = settings_manager.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
		(
			settings.get_steering_mode(),
			settings.get_follow_up_mode(),
			settings.get_transport(),
			settings.get_thinking_budgets(),
			settings.get_provider_retry_settings().max_retry_delay_ms,
		)
	};
	let session_id = session_manager
		.lock()
		.unwrap_or_else(|poisoned| poisoned.into_inner())
		.get_session_id()
		.to_string();
	let billing_state = Arc::new(Mutex::new(RadiusBillingState::default()));
	let billing_state_for_agent = Arc::clone(&billing_state);
	let response_runner_slot = Arc::clone(&extension_runner_slot);
	let on_response: rusty_ai::types::OnResponseHook = Arc::new(move |response, model| {
		let billing_state = Arc::clone(&billing_state_for_agent);
		let runner_slot = Arc::clone(&response_runner_slot);
		Box::pin(async move {
			if let Ok(mut state) = billing_state.lock() {
				let _ = handle_billing_response(&mut state, &model, &response);
			}
			let runner = runner_slot
				.lock()
				.unwrap_or_else(|poisoned| poisoned.into_inner())
				.clone();
			if let Some(runner) = runner
				&& runner.has_handlers("after_provider_response")
			{
				let event = serde_json::json!({
					"type": "after_provider_response",
					"status": response.status,
					"headers": response.headers,
				});
				let _ = runner.emit_event(&event).await;
			}
			Ok(())
		})
	});
	let payload_runner_slot = Arc::clone(&extension_runner_slot);
	let on_payload: rusty_ai::types::OnPayloadHook = Arc::new(move |payload, _model| {
		let runner_slot = Arc::clone(&payload_runner_slot);
		Box::pin(async move {
			let runner = runner_slot
				.lock()
				.unwrap_or_else(|poisoned| poisoned.into_inner())
				.clone();
			let Some(runner) = runner else {
				return Ok(None);
			};
			if !runner.has_handlers("before_provider_request") {
				return Ok(None);
			}
			let event = serde_json::json!({"type": "before_provider_request", "payload": payload});
			let dispatch = runner.emit_event(&event).await?;
			let mut updated = dispatch.event.get("payload").cloned().unwrap_or(payload);
			for entry in dispatch.results {
				if let Some(result) = entry.get("result")
					&& !result.is_null()
				{
					updated = result.clone();
				}
			}
			Ok(Some(updated))
		})
	});
	let stream_event_runner_slot = Arc::clone(&extension_runner_slot);
	let on_provider_stream_event: rusty_ai::types::OnProviderStreamEventHook = Arc::new(move |data, model| {
		let runner_slot = Arc::clone(&stream_event_runner_slot);
		Box::pin(async move {
			let runner = runner_slot
				.lock()
				.unwrap_or_else(|poisoned| poisoned.into_inner())
				.clone();
			if let Some(runner) = runner
				&& runner.has_handlers("provider_stream_event")
			{
				let event = serde_json::json!({
					"type": "provider_stream_event",
					"provider": model.provider,
					"api": model.api,
					"model": model.id,
					"data": data,
				});
				let _ = runner.emit_event(&event).await;
			}
			Ok(())
		})
	});
	let finish_agent_ref: Arc<Mutex<Option<Agent>>> = Arc::new(Mutex::new(None));
	let finish_turn: FinishTurn = {
		let runner_slot = Arc::clone(&extension_runner_slot);
		let boundary_manager = Arc::clone(&session_manager);
		let turn_counter = Arc::new(AtomicI64::new(0));
		let finish_agent_ref = Arc::clone(&finish_agent_ref);
		Arc::new(
			move |turn: rusty_agent::types::AgentTurnContext, _signal: Option<tokio_util::sync::CancellationToken>| {
				let runner = {
					let guard = runner_slot.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
					guard.clone()
				};
				let decision = runner.and_then(|runner| {
					if !runner.has_handlers("turn_end") {
						return None;
					}
					let message = serde_json::to_value(coding_message_from_rusty(&RustyMessage::Assistant(
						turn.message.clone(),
					)))
					.unwrap_or(Value::Null);
					let tool_results = turn
						.tool_results
						.iter()
						.filter_map(|result| {
							serde_json::to_value(coding_message_from_rusty(&RustyMessage::ToolResult(result.clone())))
								.ok()
						})
						.collect::<Vec<_>>();
					let outcome = match turn.message.stop_reason {
						StopReason::Aborted => "aborted",
						StopReason::Error => "error",
						_ => "completed",
					};
					let turn_index = turn_counter.fetch_add(1, Ordering::SeqCst) + 1;
					let event = serde_json::json!({
						"type": "turn_end",
						"turnIndex": turn_index,
						"message": message,
						"toolResults": tool_results,
						"entries": [],
						"continue": false,
						"outcome": outcome,
					});
					let dispatch = runner.emit_event_blocking(&event).ok()?;
					let (entries, should_continue) = parse_boundary_dispatch(&dispatch);
					if !entries.is_empty() {
						append_boundary_entries_to_manager(&boundary_manager, &entries);
						let projection = {
							let manager = boundary_manager.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
							manager.build_session_projection()
						};
						let messages = coding_messages_to_llm(&projection.messages);
						let agent = finish_agent_ref
							.lock()
							.unwrap_or_else(|poisoned| poisoned.into_inner())
							.clone();
						if let Some(agent) = agent {
							agent.set_messages(messages);
						}
					}
					if should_continue {
						Some(AgentTurnDecision::Continue)
					} else {
						None
					}
				});
				let result: BoxFuture<Option<AgentTurnDecision>> = Box::pin(futures::future::ready(decision));
				result
			},
		) as FinishTurn
	};
	let agent = Agent::new(AgentOptions {
		on_payload: Some(on_payload),
		on_response: Some(on_response),
		on_provider_stream_event: Some(on_provider_stream_event),
		initial_state: Some(AgentInitialState {
			system_prompt: Some(String::new()),
			model: model.clone(),
			thinking_level: Some(thinking_level),
			tools: Vec::new(),
			messages: Vec::new(),
		}),
		convert_to_llm: Some(convert_to_llm),
		transform_context: None,
		stream_fn: Some(stream_fn),
		steering_mode,
		follow_up_mode,
		transport: Some(transport_from_setting(transport_setting)),
		thinking_budgets: parse_thinking_budgets(thinking_budgets_setting),
		max_retry_delay_ms: Some(max_retry_delay_ms.max(0) as u64),
		session_id: Some(session_id),
		identity: Some(get_client_identity()),
		finish_turn: Some(finish_turn),
		..Default::default()
	});
	*finish_agent_ref.lock().unwrap_or_else(|poisoned| poisoned.into_inner()) = Some(agent.clone());
	*find_initial_placeholder
		.lock()
		.unwrap_or_else(|poisoned| poisoned.into_inner()) = Some(agent.clone());

	{
		let mut manager = session_manager.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
		if has_existing_session {
			if !has_thinking_entry {
				let _ = manager.append_thinking_level_change(thinking_level_name(thinking_level));
			}
		} else {
			if let Some(selected) = &model {
				let _ = manager.append_model_change(&selected.provider, &selected.id);
			}
			let _ = manager.append_thinking_level_change(thinking_level_name(thinking_level));
		}
	}

	let mut session = AgentSession::new(AgentSessionConfig {
		agent,
		session_manager,
		settings_manager,
		cwd,
		scoped_models,
		resource_loader,
		custom_tools: options.custom_tools.unwrap_or_default(),
		model_runtime,
		cache_warmer: Some(cache_warmer),
		initial_active_tool_names: Some(initial_active_tool_names),
		uses_default_tools,
		default_tool_modifiers,
		allowed_tool_names,
		excluded_tool_names,
		base_tools_override: None,
		extension_runner,
		extension_runner_slot: Some(Arc::clone(&extension_runner_slot)),
	});
	session.billing_state = billing_state;
	Ok(CreateAgentSessionResult {
		session,
		extensions_result,
		model_fallback_message,
	})
}
