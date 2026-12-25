//! Port of `packages/coding-agent/src/core/agent-session-services.ts` with extension
//! registration and runtime `.js` extension provider/virtual-model/flag registration.

use std::path::Path;
use std::sync::{Arc, Mutex};

use rusty_ai::models::ModelsRefreshOptions;
use tokio_util::sync::CancellationToken;

use crate::config;
use crate::core::model_runtime::{CreateModelRuntimeOptions, ModelRuntime};
use crate::core::resource_loader::{DefaultResourceLoader, DefaultResourceLoaderOptions};
use crate::core::sdk::{CreateAgentSessionOptions, CreateAgentSessionResult, NoToolsMode, create_agent_session};
use crate::core::session_manager::SessionManager;
use crate::core::settings_manager::SettingsManager;
use crate::core::tools::tool_definition_wrapper::ToolDefinition;
use crate::utils::paths::{PathInputOptions, resolve_path};

pub use crate::core::diagnostics::AgentSessionRuntimeDiagnostic;

#[derive(Default)]
pub struct CreateAgentSessionServicesOptions {
	pub cwd: String,
	pub agent_dir: Option<String>,
	pub settings_manager: Option<Arc<Mutex<SettingsManager>>>,
	pub model_runtime: Option<Arc<ModelRuntime>>,
	pub model_runtime_signal: Option<CancellationToken>,
	pub resource_loader_options: Option<DefaultResourceLoaderOptions>,
	pub extension_flag_values: Vec<(String, serde_json::Value)>,
}

#[derive(Clone)]
pub struct AgentSessionServices {
	pub cwd: String,
	pub agent_dir: String,
	pub model_runtime: Arc<ModelRuntime>,
	pub settings_manager: Arc<Mutex<SettingsManager>>,
	pub resource_loader: Arc<Mutex<DefaultResourceLoader>>,
	pub extensions_result: crate::core::extensions::LoadExtensionsResult,
	pub diagnostics: Vec<AgentSessionRuntimeDiagnostic>,
}

pub struct CreateAgentSessionFromServicesOptions {
	pub services: AgentSessionServices,
	pub session_manager: SessionManager,
	pub model: Option<rusty_ai::types::Model>,
	pub thinking_level: Option<rusty_ai::model_schema::ModelThinkingLevel>,
	pub scoped_models: Option<Vec<crate::core::agent_session::ScopedModel>>,
	pub tools: Option<Vec<String>>,
	pub exclude_tools: Option<Vec<String>>,
	pub no_tools: Option<NoToolsMode>,
	pub custom_tools: Option<Vec<ToolDefinition>>,
}

/// Create cwd-bound runtime services and return them with collected diagnostics.
pub async fn create_agent_session_services(options: CreateAgentSessionServicesOptions) -> AgentSessionServices {
	let cwd = resolve_path(&options.cwd, &options.cwd, &PathInputOptions::default());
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
					cancel: options.model_runtime_signal.clone(),
					..Default::default()
				})
				.await,
			)
		}
	};
	let settings_manager = options
		.settings_manager
		.unwrap_or_else(|| Arc::new(Mutex::new(SettingsManager::create(&cwd, &agent_dir, true))));
	let mut loader_options = options.resource_loader_options.unwrap_or_default();
	loader_options.cwd = cwd.clone();
	loader_options.agent_dir = agent_dir.clone();
	loader_options.settings_manager = Some(Arc::clone(&settings_manager));
	let resource_loader = Arc::new(Mutex::new(DefaultResourceLoader::new(loader_options)));
	resource_loader
		.lock()
		.unwrap_or_else(|poisoned| poisoned.into_inner())
		.reload_sync();

	let extensions_result = resource_loader
		.lock()
		.unwrap_or_else(|poisoned| poisoned.into_inner())
		.get_extensions();
	let mut diagnostics = Vec::new();
	if extensions_result.runtime.is_none() {
		for (name, _) in &options.extension_flag_values {
			diagnostics.push(AgentSessionRuntimeDiagnostic {
				diagnostic_type: "error".to_string(),
				message: format!("Unknown option: --{name}"),
			});
		}
	}
	for diagnostic in extensions_result.all_diagnostics() {
		let message = diagnostic.as_message();
		diagnostics.push(AgentSessionRuntimeDiagnostic {
			diagnostic_type: if diagnostic.warning { "warning" } else { "error" }.to_string(),
			message,
		});
	}
	if let Some(runner) = extensions_result.runtime.clone() {
		for provider in runner.providers() {
			let config = provider_config_from_json(&provider.config);
			if let Err(error) = model_runtime.register_provider(&provider.name, config) {
				diagnostics.push(AgentSessionRuntimeDiagnostic {
					diagnostic_type: "error".to_string(),
					message: format!("Extension \"{}\" error: {error}", provider.extension_path),
				});
			}
		}
		for registration in runner.virtual_models() {
			if let Some(definition) = runner.virtual_model_definition(&registration) {
				if let Err(error) = model_runtime.register_virtual_model(definition) {
					diagnostics.push(AgentSessionRuntimeDiagnostic {
						diagnostic_type: "error".to_string(),
						message: format!("Extension \"{}\" error: {error}", registration.extension_path),
					});
				}
			} else {
				diagnostics.push(AgentSessionRuntimeDiagnostic {
					diagnostic_type: "error".to_string(),
					message: format!(
						"Extension \"{}\" error: invalid virtual model definition",
						registration.extension_path
					),
				});
			}
		}
		for (name, value) in &options.extension_flag_values {
			let Some(flag) = runner.flags().into_iter().rev().find(|flag| flag.name == *name) else {
				diagnostics.push(AgentSessionRuntimeDiagnostic {
					diagnostic_type: "error".to_string(),
					message: format!("Unknown option: --{name}"),
				});
				continue;
			};
			if flag.flag_type == "boolean" {
				runner.set_flag_value(name, serde_json::Value::Bool(true));
			} else if value.is_string() {
				runner.set_flag_value(name, value.clone());
			} else {
				diagnostics.push(AgentSessionRuntimeDiagnostic {
					diagnostic_type: "error".to_string(),
					message: format!("Extension flag \"--{name}\" requires a value"),
				});
			}
		}
	}
	let _ = model_runtime
		.refresh(ModelsRefreshOptions {
			allow_network: Some(false),
			providers: None,
			force: None,
			cancel: None,
		})
		.await;
	if let Some(error) = model_runtime.get_error() {
		diagnostics.push(AgentSessionRuntimeDiagnostic {
			diagnostic_type: "warning".to_string(),
			message: format!("models.json error: {error}"),
		});
	}

	AgentSessionServices {
		cwd,
		agent_dir,
		model_runtime,
		settings_manager,
		resource_loader,
		extensions_result,
		diagnostics,
	}
}

/// Create an AgentSession from services created for the target cwd.
pub async fn create_agent_session_from_services(
	options: CreateAgentSessionFromServicesOptions,
) -> Result<CreateAgentSessionResult, String> {
	let services = options.services;
	let result = create_agent_session(CreateAgentSessionOptions {
		cwd: Some(services.cwd),
		agent_dir: Some(services.agent_dir),
		model_runtime: Some(services.model_runtime),
		model: options.model,
		thinking_level: options.thinking_level,
		scoped_models: options.scoped_models,
		no_tools: options.no_tools,
		tools: options.tools,
		exclude_tools: options.exclude_tools,
		custom_tools: options.custom_tools,
		resource_loader: Some(services.resource_loader),
		session_manager: Some(options.session_manager),
		settings_manager: Some(services.settings_manager),
	})
	.await?;
	Ok(result)
}

pub(crate) fn provider_config_from_json(
	value: &serde_json::Value,
) -> crate::core::provider_composer::ProviderConfigInput {
	use crate::core::provider_composer::ProviderConfigInput;
	let text = |key: &str| value.get(key).and_then(serde_json::Value::as_str).map(str::to_string);
	let headers = value
		.get("headers")
		.and_then(serde_json::Value::as_object)
		.map(|headers| {
			headers
				.iter()
				.filter_map(|(key, value)| value.as_str().map(|value| (key.clone(), value.to_string())))
				.collect()
		});
	ProviderConfigInput {
		name: text("name"),
		base_url: text("baseUrl").or_else(|| text("base_url")),
		api_key: text("apiKey").or_else(|| text("api_key")),
		api: text("api"),
		headers,
		auth_header: value
			.get("authHeader")
			.or_else(|| value.get("auth_header"))
			.and_then(serde_json::Value::as_bool),
		models: value.get("models").and_then(serde_json::Value::as_array).cloned(),
		..Default::default()
	}
}
