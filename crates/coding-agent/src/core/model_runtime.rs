//! Runtime model/provider registry.
//!
//! Ported from the TypeScript `ModelRuntime` in the coding-agent core.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::Path;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use indexmap::IndexMap;
use rusty_ai::api::lazy::lazy_stream;
use rusty_ai::auth::resolve::AuthResolutionOverrides;
use rusty_ai::auth::types::{
	AuthCheck, AuthOperationOptions, AuthResult, AuthType, Credential, CredentialInfo, LoginOptions,
};
use rusty_ai::auth::{AuthInteraction, CredentialStore};
use rusty_ai::model_schema::ThinkingLevel;
use rusty_ai::models::{
	Models, ModelsOptions, ModelsRefreshOptions, ModelsRefreshResult, Provider, clamp_thinking_level,
};
use rusty_ai::models_store::ModelsStore;
use rusty_ai::providers::all::{
	RadiusProviderOptions, builtin_providers, get_builtin_model_data_generated_at, google_ai_ultra_provider,
	radius_provider_with_options,
};
use rusty_ai::providers::openrouter_user_models::{PersonalizeContext, personalize_openrouter_catalog};
use rusty_ai::types::{
	AssistantMessage, ClassifierContext, ClassifierOptions, Context, DeferredFetchOptions, DeferredHandle,
	ImagesContext, ImagesOptions, Message, Model, ProviderEnv, ProviderHeaders, SimpleStreamOptions, StreamOptions,
};
use rusty_ai::utils::event_stream::AssistantMessageEventStream;
use rusty_ai::utils::identity::get_open_code_session_headers;
use rusty_ai::utils::model_operations::{
	assert_chat_model, assert_classifier_input_supported, assert_classifier_model, assert_image_model,
	classifier_error_result, image_error_result,
};
use rusty_ai::utils::models_error::{ModelsError, ModelsErrorCode};
use rusty_ai::utils::transcript::normalize_context;
use tokio_util::sync::CancellationToken;

use crate::core::auth_storage::AuthStorage;
use crate::core::model_config::ModelConfig;
use crate::core::models_store::{FileModelsStore, InMemoryCodingAgentModelsStore};
use crate::core::provider_composer::{
	AuthStatus, CompatibilityRequestConfig, ProviderConfigInput, compose_model_provider,
	configured_request_auth_status, resolve_compatibility_request_config, resolve_configured_model_headers,
	validate_extension_provider,
};
use crate::core::remote_catalog_provider::{PersonalizeCatalog, with_personalized_catalog, with_remote_catalog};
use crate::core::runtime_credentials::RuntimeCredentials;
use crate::core::virtual_models::{
	FailedRequest, ModelRoute, ModelRouteReason, ModelRouteRequest, PreviousResponse, VirtualModelDefinition,
	VirtualModelRouteFn, create_virtual_model, is_virtual_model, with_virtual_models,
};

#[derive(Clone, Default)]
pub struct CreateModelRuntimeOptions {
	pub credentials: Option<Arc<dyn CredentialStore>>,
	pub auth_path: Option<String>,
	pub models_path: Option<Option<String>>,
	pub models_store: Option<Arc<dyn ModelsStore>>,
	pub models_store_path: Option<String>,
	pub allow_model_network: Option<bool>,
	pub model_refresh_timeout_ms: Option<u64>,
	pub catalog_base_url: Option<String>,
	pub cancel: Option<CancellationToken>,
	pub refresh_on_create: Option<bool>,
}

impl std::fmt::Debug for CreateModelRuntimeOptions {
	fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
		f.debug_struct("CreateModelRuntimeOptions")
			.field("auth_path", &self.auth_path)
			.field("models_path", &self.models_path)
			.field("allow_model_network", &self.allow_model_network)
			.field("refresh_on_create", &self.refresh_on_create)
			.finish()
	}
}

#[derive(Clone, Default)]
pub struct ModelRuntimeAuthOverrides {
	pub api_key: Option<String>,
	pub env: Option<ProviderEnv>,
	pub min_oauth_validity_ms: Option<f64>,
	pub cancel: Option<CancellationToken>,
}

#[derive(Debug, Clone)]
pub struct ResolveModelOptions {
	pub reason: ModelRouteReason,
	pub thinking_level: rusty_ai::model_schema::ModelThinkingLevel,
	pub cancel: Option<CancellationToken>,
	pub failed: Option<AssistantMessage>,
	pub state: Option<serde_json::Value>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CredentialSynchronizationOperation {
	Login,
	Logout,
	SetRuntimeApiKey,
	RemoveRuntimeApiKey,
}

impl CredentialSynchronizationOperation {
	fn as_str(&self) -> &'static str {
		match self {
			Self::Login => "login",
			Self::Logout => "logout",
			Self::SetRuntimeApiKey => "setRuntimeApiKey",
			Self::RemoveRuntimeApiKey => "removeRuntimeApiKey",
		}
	}
}

#[derive(Debug, Clone)]
pub struct CredentialSynchronizationError {
	pub provider_id: String,
	pub operation: CredentialSynchronizationOperation,
	pub credential: Option<Credential>,
	pub cause: String,
}

impl std::fmt::Display for CredentialSynchronizationError {
	fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
		write!(
			f,
			"Credential {} committed for {}, but local synchronization failed",
			self.operation.as_str(),
			self.provider_id
		)
	}
}

impl std::error::Error for CredentialSynchronizationError {}

/// Error from a credential operation, preserving synchronization failures for callers that word them differently.
#[derive(Debug, Clone)]
pub enum AuthOperationError {
	Message(String),
	CredentialSynchronization(Box<CredentialSynchronizationError>),
}

impl std::fmt::Display for AuthOperationError {
	fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
		match self {
			Self::Message(message) => f.write_str(message),
			Self::CredentialSynchronization(error) => std::fmt::Display::fmt(error, f),
		}
	}
}

impl std::error::Error for AuthOperationError {}

impl AuthOperationError {
	pub fn message(&self) -> String {
		self.to_string()
	}
}

struct SharedCredentialStore(Arc<dyn CredentialStore>);

impl CredentialStore for SharedCredentialStore {
	fn read(&self, provider_id: &str) -> Result<Option<Credential>, rusty_ai::auth::AuthError> {
		self.0.read(provider_id)
	}

	fn list(&self) -> Result<Vec<CredentialInfo>, rusty_ai::auth::AuthError> {
		self.0.list()
	}

	fn modify(
		&self,
		provider_id: &str,
		change: &mut dyn FnMut(Option<Credential>) -> Result<Option<Credential>, rusty_ai::auth::AuthError>,
	) -> Result<Option<Credential>, rusty_ai::auth::AuthError> {
		self.0.modify(provider_id, change)
	}

	fn delete(&self, provider_id: &str) -> Result<(), rusty_ai::auth::AuthError> {
		self.0.delete(provider_id)
	}
}

#[derive(Clone)]
struct RegisteredVirtualModel {
	model: Model,
	route: VirtualModelRouteFn,
}

#[derive(Clone, Default)]
struct ModelRuntimeSnapshot {
	all: Vec<Model>,
	available: Vec<Model>,
	configured_providers: HashSet<String>,
	stored_providers: HashSet<String>,
	auth: BTreeMap<String, AuthCheck>,
}

struct ModelRuntimeInner {
	credentials: Arc<RuntimeCredentials>,
	models_store: Arc<dyn ModelsStore>,
	default_builtins: IndexMap<String, Arc<dyn Provider>>,
	builtins: Mutex<IndexMap<String, Arc<dyn Provider>>>,
	native_extension_providers: Mutex<IndexMap<String, Arc<dyn Provider>>>,
	extension_providers: Mutex<IndexMap<String, ProviderConfigInput>>,
	virtual_models: Mutex<IndexMap<String, IndexMap<String, RegisteredVirtualModel>>>,
	composition_errors: Mutex<BTreeMap<String, String>>,
	providers: Mutex<IndexMap<String, Arc<dyn Provider>>>,
	models_path: Option<String>,
	model_network_enabled: bool,
	config: Mutex<ModelConfig>,
	snapshot: Mutex<ModelRuntimeSnapshot>,
	availability_refresh_seq: AtomicU64,
	availability_error_seq: AtomicU64,
	provider_availability_seq: Mutex<HashMap<String, u64>>,
	availability_error: Mutex<Option<String>>,
	credential_locks: Mutex<HashMap<String, Arc<tokio::sync::Mutex<()>>>>,
	lifetime: CancellationToken,
}

#[derive(Clone)]
pub struct ModelRuntime {
	inner: Arc<ModelRuntimeInner>,
}

struct PreparedAuth {
	provider: Arc<dyn Provider>,
	model: Model,
	api_key: Option<String>,
	env: Option<ProviderEnv>,
	headers: Option<ProviderHeaders>,
}

fn linked_cancel(
	request: Option<&CancellationToken>,
	lifetime: &CancellationToken,
) -> (CancellationToken, Option<tokio::task::JoinHandle<()>>) {
	let base = lifetime.child_token();
	let token = base.child_token();
	let handle = request.map(|request| {
		let request = request.clone();
		let token = token.clone();
		if request.is_cancelled() {
			token.cancel();
		}
		tokio::spawn(async move {
			request.cancelled().await;
			token.cancel();
		})
	});
	(token, handle)
}

fn merge_headers(base: Option<ProviderHeaders>, override_headers: Option<ProviderHeaders>) -> Option<ProviderHeaders> {
	if base.is_none() && override_headers.is_none() {
		return None;
	}
	let mut base_map = base.unwrap_or_default();
	if let Some(override_headers) = override_headers {
		for (key, value) in override_headers {
			if let Some(existing) = base_map
				.keys()
				.find(|existing| existing.eq_ignore_ascii_case(&key))
				.cloned()
			{
				base_map.remove(&existing);
			}
			base_map.insert(key, value);
		}
	}
	Some(base_map)
}

fn merge_env(resolution_env: Option<ProviderEnv>, explicit_env: Option<ProviderEnv>) -> Option<ProviderEnv> {
	if resolution_env.is_none() && explicit_env.is_none() {
		return None;
	}
	let mut env = resolution_env.unwrap_or_default();
	if let Some(explicit_env) = explicit_env {
		env.extend(explicit_env);
	}
	Some(env)
}

fn opencode_session_headers(model: &Model, session_id: Option<&str>) -> Option<ProviderHeaders> {
	let entries = get_open_code_session_headers(&model.provider, &model.base_url, session_id)?;
	let mut headers = ProviderHeaders::new();
	for (key, value) in entries {
		headers.insert(key, Some(value));
	}
	Some(headers)
}

async fn apply_stream_auth(prepared: &PreparedAuth, mut options: StreamOptions) -> Result<StreamOptions, String> {
	if prepared.api_key.is_some() {
		options.api_key = prepared.api_key.clone();
	}
	options.headers = merge_headers(prepared.headers.clone(), options.headers.take());
	options.env = merge_env(prepared.env.clone(), options.env.take());
	options.apply_header_transform().await?;
	Ok(options)
}

async fn apply_simple_stream_auth(
	prepared: &PreparedAuth,
	mut options: SimpleStreamOptions,
) -> Result<SimpleStreamOptions, String> {
	if prepared.api_key.is_some() {
		options.stream.api_key = prepared.api_key.clone();
	}
	options.stream.headers = merge_headers(prepared.headers.clone(), options.stream.headers.take());
	options.stream.env = merge_env(prepared.env.clone(), options.stream.env.take());
	options.stream.apply_header_transform().await?;
	Ok(options)
}

async fn apply_images_auth(prepared: &PreparedAuth, mut options: ImagesOptions) -> Result<ImagesOptions, String> {
	if prepared.api_key.is_some() {
		options.api_key = prepared.api_key.clone();
	}
	options.headers = merge_headers(prepared.headers.clone(), options.headers.take());
	options.env = merge_env(prepared.env.clone(), options.env.take());
	options.apply_header_transform().await?;
	Ok(options)
}

async fn apply_classifier_auth(
	prepared: &PreparedAuth,
	mut options: ClassifierOptions,
) -> Result<ClassifierOptions, String> {
	if prepared.api_key.is_some() {
		options.api_key = prepared.api_key.clone();
	}
	options.headers = merge_headers(prepared.headers.clone(), options.headers.take());
	options.env = merge_env(prepared.env.clone(), options.env.take());
	options.apply_header_transform().await?;
	Ok(options)
}

fn find_latest_response(messages: &[Message]) -> Option<AssistantMessage> {
	for message in messages.iter().rev() {
		if let Message::Assistant(assistant) = message
			&& assistant.stop_reason != rusty_ai::types::StopReason::Error
			&& assistant.stop_reason != rusty_ai::types::StopReason::Aborted
		{
			return Some(assistant.clone());
		}
	}
	None
}

fn thinking_level_from_reasoning(reasoning: Option<ThinkingLevel>) -> rusty_ai::model_schema::ModelThinkingLevel {
	use rusty_ai::model_schema::ModelThinkingLevel as L;
	match reasoning {
		None => L::Off,
		Some(ThinkingLevel::Minimal) => L::Minimal,
		Some(ThinkingLevel::Low) => L::Low,
		Some(ThinkingLevel::Medium) => L::Medium,
		Some(ThinkingLevel::High) => L::High,
		Some(ThinkingLevel::Xhigh) => L::Xhigh,
		Some(ThinkingLevel::Max) => L::Max,
	}
}

fn reasoning_from_thinking_level(level: rusty_ai::model_schema::ModelThinkingLevel) -> Option<ThinkingLevel> {
	use rusty_ai::model_schema::ModelThinkingLevel as L;
	match level {
		L::Off => None,
		L::Minimal => Some(ThinkingLevel::Minimal),
		L::Low => Some(ThinkingLevel::Low),
		L::Medium => Some(ThinkingLevel::Medium),
		L::High => Some(ThinkingLevel::High),
		L::Xhigh => Some(ThinkingLevel::Xhigh),
		L::Max => Some(ThinkingLevel::Max),
	}
}

fn merge_provider_config(previous: Option<ProviderConfigInput>, config: ProviderConfigInput) -> ProviderConfigInput {
	let mut effective = previous.unwrap_or_default();
	if config.name.is_some() {
		effective.name = config.name;
	}
	if config.base_url.is_some() {
		effective.base_url = config.base_url;
	}
	if config.api_key.is_some() {
		effective.api_key = config.api_key;
	}
	if config.api.is_some() {
		effective.api = config.api;
	}
	if config.models.is_some() {
		effective.models = config.models;
	}
	if config.images.is_some() {
		effective.images = config.images;
	}
	if config.classifiers.is_some() {
		effective.classifiers = config.classifiers;
	}
	if config.headers.is_some() {
		effective.headers = config.headers;
	}
	if config.auth_header.is_some() {
		effective.auth_header = config.auth_header;
	}
	if config.oauth.is_some() {
		effective.oauth = config.oauth;
	}
	if config.stream_simple.is_some() {
		effective.stream_simple = config.stream_simple;
	}
	if config.refresh_models.is_some() {
		effective.refresh_models = config.refresh_models;
	}
	if config.get_default_model_id.is_some() {
		effective.get_default_model_id = config.get_default_model_id;
	}
	effective
}

impl crate::core::cache_stats::ModelPriceSource for ModelRuntime {
	fn cache_read_price(&self, provider: &str, model_id: &str) -> Option<f64> {
		self.get_model(provider, model_id).map(|model| model.cost.cache_read)
	}
}

impl ModelRuntime {
	pub async fn create(options: CreateModelRuntimeOptions) -> Self {
		let credentials_store: Arc<dyn CredentialStore> = match options.credentials {
			Some(credentials) => credentials,
			None => Arc::new(AuthStorage::create(options.auth_path.as_deref())) as Arc<dyn CredentialStore>,
		};
		let runtime_credentials = Arc::new(RuntimeCredentials::new(Box::new(SharedCredentialStore(
			credentials_store.clone(),
		))));

		let models_path = match options.models_path {
			Some(models_path) => models_path,
			None => Some(
				Path::new(&crate::config::get_agent_dir())
					.join("models.json")
					.to_string_lossy()
					.to_string(),
			),
		};
		let models_store: Arc<dyn ModelsStore> = if let Some(models_store) = options.models_store {
			models_store
		} else if let Some(path) = &models_path {
			let store_path = options.models_store_path.or_else(|| {
				Path::new(path)
					.parent()
					.map(|parent| parent.join("models-store.json"))
					.or_else(|| Some(Path::new("models-store.json").to_path_buf()))
					.map(|path| path.to_string_lossy().to_string())
			});
			Arc::new(FileModelsStore::new(store_path.as_deref())) as Arc<dyn ModelsStore>
		} else {
			Arc::new(InMemoryCodingAgentModelsStore::new()) as Arc<dyn ModelsStore>
		};

		let catalog_base_url = options.catalog_base_url.clone();
		let generated_at = get_builtin_model_data_generated_at();
		let personalize: PersonalizeCatalog = Arc::new(move |catalog, context| {
			Box::pin(async move {
				let context = PersonalizeContext {
					credential: context.credential,
					base_url: context.base_url,
					cancel: Some(context.cancel),
				};
				personalize_openrouter_catalog(catalog, &context)
					.await
					.map_err(|error| ModelsError::new(ModelsErrorCode::Provider, error, None))
			})
		});

		let mut default_builtins: IndexMap<String, Arc<dyn Provider>> = IndexMap::new();
		let mut raw_builtins = builtin_providers();
		raw_builtins.push(google_ai_ultra_provider());
		for provider in raw_builtins {
			let id = provider.id().to_string();
			if id == "radius" {
				default_builtins.insert(id, provider);
				continue;
			}
			let wrapped = if id == "openrouter" {
				with_personalized_catalog(provider, personalize.clone(), catalog_base_url.as_deref(), generated_at)
			} else {
				with_remote_catalog(provider, catalog_base_url.as_deref(), generated_at)
			};
			default_builtins.insert(id, wrapped);
		}

		let model_network_enabled = std::env::var("RUSTY_OFFLINE").is_err();
		let initial_config = ModelConfig::load(models_path.as_deref()).await;
		let inner = ModelRuntimeInner {
			credentials: runtime_credentials,
			models_store,
			default_builtins,
			builtins: Mutex::new(IndexMap::new()),
			native_extension_providers: Mutex::new(IndexMap::new()),
			extension_providers: Mutex::new(IndexMap::new()),
			virtual_models: Mutex::new(IndexMap::new()),
			composition_errors: Mutex::new(BTreeMap::new()),
			providers: Mutex::new(IndexMap::new()),
			models_path,
			model_network_enabled,
			config: Mutex::new(initial_config.clone()),
			snapshot: Mutex::new(ModelRuntimeSnapshot::default()),
			availability_refresh_seq: AtomicU64::new(0),
			availability_error_seq: AtomicU64::new(0),
			provider_availability_seq: Mutex::new(HashMap::new()),
			availability_error: Mutex::new(None),
			credential_locks: Mutex::new(HashMap::new()),
			lifetime: CancellationToken::new(),
		};
		let runtime = Self { inner: Arc::new(inner) };
		runtime.configure_radius_providers(initial_config).await;
		runtime.rebuild_providers();
		if options.refresh_on_create.unwrap_or(true) {
			let mut refresh_options = ModelsRefreshOptions {
				allow_network: Some(
					runtime.inner.model_network_enabled && options.allow_model_network.unwrap_or(false),
				),
				providers: None,
				force: None,
				cancel: options.cancel.clone(),
			};
			let timeout_token = if refresh_options.allow_network.unwrap_or(false) {
				options.model_refresh_timeout_ms.map(|timeout_ms| {
					let token = CancellationToken::new();
					let base = token.clone();
					tokio::spawn(async move {
						tokio::time::sleep(Duration::from_millis(timeout_ms)).await;
						base.cancel();
					});
					token
				})
			} else {
				None
			};
			if let Some(timeout_token) = timeout_token {
				let child = runtime.inner.lifetime.child_token();
				let request = refresh_options.cancel.clone();
				let cancel = child.child_token();
				let handle = tokio::spawn({
					let request = request.clone();
					let cancel = cancel.clone();
					async move {
						if let Some(request) = request {
							request.cancelled().await;
							cancel.cancel();
						} else {
							std::future::pending::<()>().await;
						}
					}
				});
				let handle2 = tokio::spawn({
					let cancel = cancel.clone();
					async move {
						tokio::select! {
							_ = timeout_token.cancelled() => cancel.cancel(),
							_ = cancel.cancelled() => {},
						}
					}
				});
				refresh_options.cancel = Some(cancel);
				let _ = runtime.refresh(refresh_options).await;
				handle.abort();
				handle2.abort();
			} else {
				let _ = runtime.refresh(refresh_options).await;
			}
		}
		runtime
	}

	fn config_snapshot(&self) -> ModelConfig {
		self.inner.config.lock().unwrap().clone()
	}

	async fn configure_radius_providers(&self, config: ModelConfig) {
		let mut builtins = self.inner.default_builtins.clone();
		for provider_id in config.get_provider_ids() {
			let Some(provider_config) = config.get_provider(&provider_id) else {
				continue;
			};
			let is_radius = provider_config.get("oauth").and_then(|value| value.as_str()) == Some("radius");
			if !is_radius {
				continue;
			}
			let Some(base_url) = provider_config
				.get("baseUrl")
				.and_then(|value| value.as_str())
				.filter(|value| !value.is_empty())
			else {
				continue;
			};
			let gateway = base_url
				.strip_suffix("/v1/")
				.or_else(|| base_url.strip_suffix("/v1"))
				.unwrap_or(base_url)
				.to_string();
			let name = provider_config
				.get("name")
				.and_then(|value| value.as_str())
				.map(str::to_string)
				.unwrap_or_else(|| provider_id.clone());
			let provider = radius_provider_with_options(RadiusProviderOptions {
				id: Some(provider_id.clone()),
				name: Some(name),
				gateway: Some(gateway),
				product: None,
			});
			builtins.insert(provider_id, provider);
		}
		*self.inner.builtins.lock().unwrap() = builtins;
	}

	fn provider_ids(&self) -> Vec<String> {
		let mut ids: IndexMap<String, ()> = IndexMap::new();
		for id in self.inner.builtins.lock().unwrap().keys() {
			ids.insert(id.clone(), ());
		}
		for id in self.inner.native_extension_providers.lock().unwrap().keys() {
			ids.insert(id.clone(), ());
		}
		let config = self.config_snapshot();
		for id in config.get_provider_ids() {
			ids.insert(id, ());
		}
		for id in self.inner.extension_providers.lock().unwrap().keys() {
			ids.insert(id.clone(), ());
		}
		for id in self.inner.virtual_models.lock().unwrap().keys() {
			ids.insert(id.clone(), ());
		}
		ids.into_keys().collect()
	}

	fn compose_provider(&self, provider_id: &str) -> Option<Arc<dyn Provider>> {
		let base = self
			.inner
			.native_extension_providers
			.lock()
			.unwrap()
			.get(provider_id)
			.cloned()
			.or_else(|| self.inner.builtins.lock().unwrap().get(provider_id).cloned());
		let extension = self.inner.extension_providers.lock().unwrap().get(provider_id).cloned();
		let config = self.config_snapshot();
		let config_provider = config.get_provider(provider_id);
		if config_provider.is_none() && extension.is_none() {
			self.inner.composition_errors.lock().unwrap().remove(provider_id);
			return base;
		}
		match compose_model_provider(provider_id, base.clone(), &config, extension.as_ref()) {
			Ok(provider) => {
				self.inner.composition_errors.lock().unwrap().remove(provider_id);
				Some(provider)
			}
			Err(error) => {
				self.inner
					.composition_errors
					.lock()
					.unwrap()
					.insert(provider_id.to_string(), error);
				base
			}
		}
	}

	fn recompose_provider(&self, provider_id: &str) -> Option<Arc<dyn Provider>> {
		let base = self.compose_provider(provider_id);
		let virtual_models = self
			.inner
			.virtual_models
			.lock()
			.unwrap()
			.get(provider_id)
			.map(|models| models.values().map(|entry| entry.model.clone()).collect::<Vec<_>>())
			.unwrap_or_default();
		let mut providers = self.inner.providers.lock().unwrap();
		if !virtual_models.is_empty() {
			providers.insert(
				provider_id.to_string(),
				with_virtual_models(provider_id, base.clone(), virtual_models),
			);
		} else if let Some(base) = &base {
			providers.insert(provider_id.to_string(), base.clone());
		} else {
			providers.shift_remove(provider_id);
		}
		base
	}

	fn rebuild_providers(&self) {
		self.inner.providers.lock().unwrap().clear();
		self.inner.composition_errors.lock().unwrap().clear();
		for provider_id in self.provider_ids() {
			self.recompose_provider(&provider_id);
		}
		self.update_model_snapshot();
	}

	fn build_models(&self) -> Models {
		let credentials: Arc<dyn CredentialStore> = self.inner.credentials.clone();
		let mut models = Models::with_options(ModelsOptions {
			credentials: Some(credentials),
			auth_context: None,
			models_store: Some(self.inner.models_store.clone()),
			identity: None,
		});
		for provider in self.inner.providers.lock().unwrap().values() {
			models.set_provider(provider.clone());
		}
		models
	}

	fn update_model_snapshot(&self) {
		let models = self.build_models();
		let all = models.get_models(None);
		let mut snapshot = self.inner.snapshot.lock().unwrap().clone();
		let available = all
			.iter()
			.filter(|model| snapshot.configured_providers.contains(&model.provider))
			.cloned()
			.collect();
		snapshot.all = all;
		snapshot.available = available;
		*self.inner.snapshot.lock().unwrap() = snapshot;
	}

	fn filtered_catalog(&self, approved: &[Model]) -> (Vec<Model>, Vec<Model>) {
		let mut approved_ids: HashMap<String, HashSet<String>> = HashMap::new();
		for model in approved {
			approved_ids
				.entry(model.provider.clone())
				.or_default()
				.insert(model.id.clone());
		}
		let all = self.build_models().get_models(None);
		let available = all
			.iter()
			.filter(|model| {
				approved_ids
					.get(&model.provider)
					.is_some_and(|ids| ids.contains(&model.id))
			})
			.cloned()
			.collect();
		(all, available)
	}

	fn mark_provisionally_configured(&self, provider_id: &str, credential_type: AuthType) {
		let config = self.config_snapshot();
		let config_provider = config.get_provider(provider_id);
		let extension = self.inner.extension_providers.lock().unwrap().get(provider_id).cloned();
		let has_stored = self
			.inner
			.snapshot
			.lock()
			.unwrap()
			.stored_providers
			.contains(provider_id);
		let configured_status = configured_request_auth_status(config_provider, extension.as_ref());
		if !has_stored && !configured_status.as_ref().is_some_and(|status| status.configured) {
			return;
		}
		let mut snapshot = self.inner.snapshot.lock().unwrap();
		snapshot.configured_providers.insert(provider_id.to_string());
		snapshot.auth.entry(provider_id.to_string()).or_insert(AuthCheck {
			source: Some("configured provider".to_string()),
			credential_type,
		});
		let all = snapshot.all.clone();
		let configured = snapshot.configured_providers.clone();
		snapshot.available = all
			.into_iter()
			.filter(|model| configured.contains(&model.provider))
			.collect();
	}

	fn spawn_refresh_allow_network_false(&self) {
		let runtime = self.clone();
		tokio::spawn(async move {
			let _ = runtime
				.refresh(ModelsRefreshOptions {
					allow_network: Some(false),
					..Default::default()
				})
				.await;
		});
	}

	pub fn get_providers(&self) -> Vec<Arc<dyn Provider>> {
		self.inner.providers.lock().unwrap().values().cloned().collect()
	}

	pub fn get_provider(&self, provider_id: &str) -> Option<Arc<dyn Provider>> {
		self.inner.providers.lock().unwrap().get(provider_id).cloned()
	}

	pub fn get_models(&self, provider_id: Option<&str>) -> Vec<Model> {
		self.build_models().get_models(provider_id)
	}

	pub fn get_model(&self, provider_id: &str, model_id: &str) -> Option<Model> {
		self.build_models().get_model(provider_id, model_id)
	}

	pub fn get_models_of_type(&self, model_type: &str, provider_id: Option<&str>) -> Vec<Model> {
		self.build_models().get_models_of_type(model_type, provider_id)
	}

	pub fn get_model_of_type(&self, model_type: &str, provider_id: &str, model_id: &str) -> Option<Model> {
		self.build_models().get_model_of_type(model_type, provider_id, model_id)
	}

	pub fn get_all_models(&self, provider_id: Option<&str>) -> Vec<Model> {
		self.build_models().get_all_models(provider_id)
	}

	pub fn get_available_snapshot(&self) -> Vec<Model> {
		self.inner.snapshot.lock().unwrap().available.clone()
	}

	pub fn get_registered_provider_config(&self, provider_id: &str) -> Option<ProviderConfigInput> {
		self.inner.extension_providers.lock().unwrap().get(provider_id).cloned()
	}

	pub fn get_registered_provider_ids(&self) -> Vec<String> {
		let mut ids: IndexMap<String, ()> = IndexMap::new();
		for id in self.inner.extension_providers.lock().unwrap().keys() {
			ids.insert(id.clone(), ());
		}
		for id in self.inner.native_extension_providers.lock().unwrap().keys() {
			ids.insert(id.clone(), ());
		}
		ids.into_keys().collect()
	}

	pub fn get_registered_native_provider(&self, provider_id: &str) -> Option<Arc<dyn Provider>> {
		self.inner
			.native_extension_providers
			.lock()
			.unwrap()
			.get(provider_id)
			.cloned()
	}

	pub fn get_error(&self) -> Option<String> {
		let mut errors = Vec::new();
		if let Some(error) = self.config_snapshot().get_error() {
			errors.push(error.to_string());
		}
		for (provider_id, error) in self.inner.composition_errors.lock().unwrap().iter() {
			errors.push(format!("Provider \"{provider_id}\": {error}"));
		}
		if let Some(error) = self.inner.availability_error.lock().unwrap().clone() {
			errors.push(format!("Availability refresh: {error}"));
		}
		if errors.is_empty() {
			None
		} else {
			Some(errors.join("\n\n"))
		}
	}

	pub fn has_configured_auth(&self, provider_id: &str) -> bool {
		self.inner
			.snapshot
			.lock()
			.unwrap()
			.configured_providers
			.contains(provider_id)
	}

	pub fn is_using_oauth(&self, provider_id: &str) -> bool {
		self.inner
			.snapshot
			.lock()
			.unwrap()
			.auth
			.get(provider_id)
			.is_some_and(|check| check.credential_type == AuthType::OAuth)
	}

	pub fn is_using_subscription(&self, provider_id: &str) -> bool {
		self.is_using_oauth(provider_id)
			&& self
				.get_provider(provider_id)
				.and_then(|provider| provider.auth().oauth.clone())
				.is_some_and(|oauth| oauth.is_subscription())
	}

	pub fn get_provider_auth_status(&self, provider_id: &str) -> AuthStatus {
		if self.inner.credentials.has_runtime_api_key(provider_id) {
			return AuthStatus {
				configured: true,
				source: Some("runtime".to_string()),
				label: None,
			};
		}
		let snapshot = self.inner.snapshot.lock().unwrap().clone();
		if snapshot.stored_providers.contains(provider_id) {
			return AuthStatus {
				configured: snapshot.configured_providers.contains(provider_id),
				source: Some("stored".to_string()),
				label: None,
			};
		}
		let config = self.config_snapshot();
		let config_provider = config.get_provider(provider_id);
		let extension = self.inner.extension_providers.lock().unwrap().get(provider_id).cloned();
		if let Some(status) = configured_request_auth_status(config_provider, extension.as_ref()) {
			return status;
		}
		if let Some(check) = snapshot.auth.get(provider_id) {
			return AuthStatus {
				configured: true,
				source: Some("environment".to_string()),
				label: check.source.clone(),
			};
		}
		AuthStatus {
			configured: false,
			source: None,
			label: None,
		}
	}

	pub fn get_compatibility_request_config(&self, model: &Model) -> Result<CompatibilityRequestConfig, String> {
		let config = self.config_snapshot();
		let config_provider = config.get_provider(&model.provider);
		let extension = self
			.inner
			.extension_providers
			.lock()
			.unwrap()
			.get(&model.provider)
			.cloned();
		resolve_compatibility_request_config(model, config_provider, extension.as_ref())
	}

	pub async fn list_credentials(
		&self,
		_options: Option<AuthOperationOptions>,
	) -> Result<Vec<CredentialInfo>, String> {
		self.inner.credentials.list().map_err(|error| error.to_string())
	}

	pub async fn settle_credential_writes(&self) {
		self.inner.credentials.settled().await;
	}

	pub async fn dispose(&self) {
		self.inner.lifetime.cancel();
		self.inner.credentials.settled().await;
	}

	pub fn get_physical_model(&self, provider_id: &str, model_id: &str) -> Option<Model> {
		let model = self.build_models().get_model(provider_id, model_id)?;
		if is_virtual_model(&model) { None } else { Some(model) }
	}

	pub async fn check_auth(
		&self,
		provider_id: &str,
		options: Option<&AuthOperationOptions>,
	) -> Result<Option<AuthCheck>, String> {
		self.build_models()
			.check_auth(provider_id, options)
			.await
			.map_err(|error| error.message)
	}

	pub async fn get_all_available(
		&self,
		provider_id: Option<&str>,
		options: Option<AuthOperationOptions>,
	) -> Result<Vec<Model>, String> {
		self.build_models()
			.get_all_available(provider_id, options.as_ref())
			.await
			.map_err(|error| error.message)
	}

	pub async fn get_available_of_type(
		&self,
		model_type: &str,
		provider_id: Option<&str>,
		options: Option<AuthOperationOptions>,
	) -> Result<Vec<Model>, String> {
		self.build_models()
			.get_available_of_type(model_type, provider_id, options.as_ref())
			.await
			.map_err(|error| error.message)
	}

	async fn run_availability_refresh(
		&self,
		seq: u64,
		error_seq: u64,
		cancel: &CancellationToken,
	) -> Result<(), String> {
		let providers = self.get_providers();
		let models = self.build_models();
		let auth_options = AuthOperationOptions {
			cancel: Some(cancel.clone()),
		};
		let available = models
			.get_available(None, Some(&auth_options))
			.await
			.map_err(|error| error.message)?;
		let mut checks: BTreeMap<String, AuthCheck> = BTreeMap::new();
		for provider in &providers {
			let check = models
				.check_auth(provider.id(), Some(&auth_options))
				.await
				.map_err(|error| error.message)?;
			if let Some(check) = check {
				checks.insert(provider.id().to_string(), check);
			}
		}
		let credentials = self.inner.credentials.list().map_err(|error| error.to_string())?;
		if seq != self.inner.availability_refresh_seq.load(Ordering::SeqCst) {
			return Ok(());
		}
		let configured_providers: HashSet<String> = checks.keys().cloned().collect();
		let stored_providers: HashSet<String> = credentials.iter().map(|entry| entry.provider_id.clone()).collect();
		let snapshot = ModelRuntimeSnapshot {
			all: models.get_models(None),
			available,
			configured_providers,
			stored_providers,
			auth: checks,
		};
		*self.inner.snapshot.lock().unwrap() = snapshot;
		if error_seq == self.inner.availability_error_seq.load(Ordering::SeqCst) {
			*self.inner.availability_error.lock().unwrap() = None;
		}
		Ok(())
	}

	async fn queue_availability_refresh(&self, signal: Option<CancellationToken>) -> Result<(), String> {
		let seq = self.inner.availability_refresh_seq.fetch_add(1, Ordering::SeqCst) + 1;
		{
			let mut provider_seq = self.inner.provider_availability_seq.lock().unwrap();
			for value in provider_seq.values_mut() {
				*value = value.saturating_add(1);
			}
		}
		let error_seq = self.inner.availability_error_seq.fetch_add(1, Ordering::SeqCst) + 1;
		let cancel = signal.unwrap_or_default();
		let result = self.run_availability_refresh(seq, error_seq, &cancel).await;
		if let Err(message) = result {
			if error_seq == self.inner.availability_error_seq.load(Ordering::SeqCst) && !cancel.is_cancelled() {
				*self.inner.availability_error.lock().unwrap() = Some(message.clone());
			}
			return Err(message);
		}
		Ok(())
	}

	async fn refresh_provider_availability(&self, provider_id: &str, cancel: CancellationToken) -> Result<(), String> {
		self.inner.availability_refresh_seq.fetch_add(1, Ordering::SeqCst);
		let provider_seq = {
			let mut seqs = self.inner.provider_availability_seq.lock().unwrap();
			let seq = seqs.entry(provider_id.to_string()).or_insert(0);
			*seq = seq.saturating_add(1);
			*seq
		};
		let error_seq = self.inner.availability_error_seq.fetch_add(1, Ordering::SeqCst) + 1;
		let auth_options = AuthOperationOptions {
			cancel: Some(cancel.clone()),
		};
		let result: Result<(), String> = async {
			let models = self.build_models();
			let available = models
				.get_available(Some(provider_id), Some(&auth_options))
				.await
				.map_err(|error| error.message)?;
			let check = models
				.check_auth(provider_id, Some(&auth_options))
				.await
				.map_err(|error| error.message)?;
			let credential = self
				.inner
				.credentials
				.read(provider_id)
				.map_err(|error| error.to_string())?;
			if cancel.is_cancelled() {
				return Err("The operation was aborted".to_string());
			}
			if provider_seq
				!= *self
					.inner
					.provider_availability_seq
					.lock()
					.unwrap()
					.get(provider_id)
					.unwrap_or(&0)
			{
				return Ok(());
			}
			let current = self.inner.snapshot.lock().unwrap().clone();
			let mut configured = current.configured_providers.clone();
			let mut stored = current.stored_providers.clone();
			let mut auth = current.auth.clone();
			if let Some(check) = check {
				configured.insert(provider_id.to_string());
				auth.insert(provider_id.to_string(), check);
			} else {
				configured.remove(provider_id);
				auth.remove(provider_id);
			}
			if credential.is_some() {
				stored.insert(provider_id.to_string());
			} else {
				stored.remove(provider_id);
			}
			let others: Vec<Model> = current
				.available
				.into_iter()
				.filter(|model| model.provider != provider_id)
				.collect();
			let mut approved = others;
			approved.extend(available);
			let (all, filtered_available) = self.filtered_catalog(&approved);
			let snapshot = ModelRuntimeSnapshot {
				all,
				available: filtered_available,
				configured_providers: configured,
				stored_providers: stored,
				auth,
			};
			*self.inner.snapshot.lock().unwrap() = snapshot;
			if error_seq == self.inner.availability_error_seq.load(Ordering::SeqCst) {
				*self.inner.availability_error.lock().unwrap() = None;
			}
			Ok(())
		}
		.await;
		if let Err(message) = &result
			&& provider_seq
				== *self
					.inner
					.provider_availability_seq
					.lock()
					.unwrap()
					.get(provider_id)
					.unwrap_or(&0)
			&& error_seq == self.inner.availability_error_seq.load(Ordering::SeqCst)
			&& !cancel.is_cancelled()
		{
			*self.inner.availability_error.lock().unwrap() = Some(message.clone());
		}
		result
	}

	pub async fn get_available(
		&self,
		provider_id: Option<&str>,
		options: Option<AuthOperationOptions>,
	) -> Result<Vec<Model>, String> {
		if let Some(provider_id) = provider_id {
			let error_seq = self.inner.availability_error_seq.fetch_add(1, Ordering::SeqCst) + 1;
			let cancel = options
				.as_ref()
				.and_then(|options| options.cancel.clone())
				.unwrap_or_default();
			let result = self
				.build_models()
				.get_available(Some(provider_id), options.as_ref())
				.await
				.map_err(|error| error.message);
			match &result {
				Ok(_) => {
					if error_seq == self.inner.availability_error_seq.load(Ordering::SeqCst) {
						*self.inner.availability_error.lock().unwrap() = None;
					}
				}
				Err(message) => {
					if error_seq == self.inner.availability_error_seq.load(Ordering::SeqCst) && !cancel.is_cancelled() {
						*self.inner.availability_error.lock().unwrap() = Some(message.clone());
					}
				}
			}
			result
		} else {
			let cancel = options.and_then(|options| options.cancel);
			self.queue_availability_refresh(cancel).await?;
			Ok(self.inner.snapshot.lock().unwrap().available.clone())
		}
	}

	pub async fn get_auth(
		&self,
		provider_id: &str,
		overrides: Option<ModelRuntimeAuthOverrides>,
	) -> Result<Option<AuthResult>, String> {
		let lifetime = self.inner.lifetime.clone();
		let request_cancel = overrides.as_ref().and_then(|overrides| overrides.cancel.clone());
		let (cancel, handle) = linked_cancel(request_cancel.as_ref(), &lifetime);
		let resolution_overrides = AuthResolutionOverrides {
			api_key: overrides.as_ref().and_then(|o| o.api_key.clone()),
			env: overrides.as_ref().and_then(|o| o.env.clone()),
			min_oauth_validity_ms: overrides.as_ref().and_then(|o| o.min_oauth_validity_ms),
			cancel: Some(cancel),
		};
		let result = self
			.build_models()
			.get_auth(provider_id, Some(&resolution_overrides))
			.await
			.map_err(|error| error.message);
		if let Some(handle) = handle {
			handle.abort();
		}
		result
	}

	pub async fn get_auth_for_model(
		&self,
		model: &Model,
		overrides: Option<ModelRuntimeAuthOverrides>,
	) -> Result<Option<AuthResult>, String> {
		let lifetime = self.inner.lifetime.clone();
		let request_cancel = overrides.as_ref().and_then(|overrides| overrides.cancel.clone());
		let (cancel, handle) = linked_cancel(request_cancel.as_ref(), &lifetime);
		let resolution_overrides = AuthResolutionOverrides {
			api_key: overrides.as_ref().and_then(|o| o.api_key.clone()),
			env: overrides.as_ref().and_then(|o| o.env.clone()),
			min_oauth_validity_ms: overrides.as_ref().and_then(|o| o.min_oauth_validity_ms),
			cancel: Some(cancel),
		};
		let resolution = self
			.build_models()
			.get_auth_for_model(model, Some(&resolution_overrides))
			.await
			.map_err(|error| error.message);
		if let Some(handle) = handle {
			handle.abort();
		}
		let Some(mut resolution) = resolution? else {
			return Ok(None);
		};
		let config = self.config_snapshot();
		let config_provider = config.get_provider(&model.provider);
		let extension = self
			.inner
			.extension_providers
			.lock()
			.unwrap()
			.get(&model.provider)
			.cloned();
		let env = merge_env(resolution.env.clone(), overrides.as_ref().and_then(|o| o.env.clone()));
		let configured = resolve_configured_model_headers(model, config_provider, extension.as_ref(), env.as_ref())?;
		if let Some(configured) = configured {
			let mut configured_headers = ProviderHeaders::new();
			for (key, value) in configured {
				configured_headers.insert(key, Some(value));
			}
			resolution.auth.headers = merge_headers(resolution.auth.headers, Some(configured_headers));
		}
		Ok(Some(resolution))
	}

	async fn prepare_auth(
		&self,
		model: &Model,
		api_key: Option<String>,
		env: Option<ProviderEnv>,
		cancel: Option<CancellationToken>,
		session_id: Option<&str>,
	) -> Result<PreparedAuth, String> {
		let provider = self
			.get_provider(&model.provider)
			.ok_or_else(|| format!("Unknown provider: {}", model.provider))?;
		let overrides = ModelRuntimeAuthOverrides {
			api_key,
			env,
			min_oauth_validity_ms: None,
			cancel,
		};
		let resolution = self.get_auth_for_model(model, Some(overrides.clone())).await?;
		let Some(resolution) = resolution else {
			return Err(format!("Provider is not configured: {}", model.provider));
		};
		let mut request_model = model.clone();
		if let Some(base_url) = &resolution.auth.base_url {
			request_model.base_url = base_url.clone();
		}
		let opencode = opencode_session_headers(&request_model, session_id);
		let headers = merge_headers(opencode, resolution.auth.headers.clone());
		let env = merge_env(resolution.env.clone(), overrides.env.clone());
		let api_key = overrides.api_key.clone().or(resolution.auth.api_key.clone());
		Ok(PreparedAuth {
			provider,
			model: request_model,
			api_key,
			env,
			headers,
		})
	}

	pub fn stream(
		&self,
		model: &Model,
		context: Context,
		options: Option<StreamOptions>,
	) -> AssistantMessageEventStream {
		let transcript = normalize_context(&context);
		let runtime = self.clone();
		let original_model = model.clone();
		let cancel = options.as_ref().and_then(|options| options.cancel.clone());
		lazy_stream(
			model,
			move || {
				let runtime = runtime.clone();
				let model = original_model.clone();
				let transcript = transcript.clone();
				let options = options.clone();
				async move {
					assert_chat_model(&model).map_err(|error| error.message)?;
					let session_id = options.as_ref().and_then(|options| options.session_id.clone());
					let prepared = runtime
						.prepare_auth(
							&model,
							options.as_ref().and_then(|o| o.api_key.clone()),
							options.as_ref().and_then(|o| o.env.clone()),
							options.as_ref().and_then(|o| o.cancel.clone()),
							session_id.as_deref(),
						)
						.await?;
					let provider = prepared.provider.clone();
					let request_model = prepared.model.clone();
					let stream_options = apply_stream_auth(&prepared, options.unwrap_or_default()).await?;
					Ok(provider.stream(&request_model, transcript, stream_options))
				}
			},
			cancel,
		)
	}

	pub async fn complete(&self, model: &Model, context: Context, options: Option<StreamOptions>) -> AssistantMessage {
		self.stream(model, context, options).result().await
	}

	pub fn stream_simple(
		&self,
		model: &Model,
		context: Context,
		options: Option<SimpleStreamOptions>,
	) -> AssistantMessageEventStream {
		let transcript = normalize_context(&context);
		let runtime = self.clone();
		let original_model = model.clone();
		let cancel = options.as_ref().and_then(|options| options.stream.cancel.clone());
		if is_virtual_model(model) {
			let context_for_route = context.clone();
			lazy_stream(
				model,
				move || {
					let runtime = runtime.clone();
					let model = original_model.clone();
					let transcript = transcript.clone();
					let context = context_for_route.clone();
					let options = options.clone();
					async move {
						let reasoning = thinking_level_from_reasoning(options.as_ref().and_then(|o| o.reasoning));
						let route = runtime
							.resolve_model(
								&model,
								&transcript.messages,
								ResolveModelOptions {
									reason: ModelRouteReason::Direct,
									thinking_level: reasoning,
									cancel: options.as_ref().and_then(|o| o.stream.cancel.clone()),
									failed: None,
									state: None,
								},
							)
							.await?;
						let mut next_options = options.unwrap_or_default();
						let limit = route.model.max_tokens;
						if let Some(max_tokens) = next_options.stream.max_tokens
							&& max_tokens > 0.0 && limit > 0.0
						{
							next_options.stream.max_tokens = Some(max_tokens.min(limit));
						}
						next_options.reasoning = reasoning_from_thinking_level(route.thinking_level);
						if route.model.provider != model.provider {
							next_options.stream.api_key = None;
							next_options.stream.headers = None;
							next_options.stream.env = None;
						}
						Ok(runtime.stream_simple(&route.model, context, Some(next_options)))
					}
				},
				cancel,
			)
		} else {
			let context_for_stream = context;
			lazy_stream(
				model,
				move || {
					let runtime = runtime.clone();
					let model = original_model.clone();
					let context = context_for_stream.clone();
					let options = options.clone();
					async move {
						assert_chat_model(&model).map_err(|error| error.message)?;
						let session_id = options.as_ref().and_then(|o| o.stream.session_id.clone());
						let prepared = runtime
							.prepare_auth(
								&model,
								options.as_ref().and_then(|o| o.stream.api_key.clone()),
								options.as_ref().and_then(|o| o.stream.env.clone()),
								options.as_ref().and_then(|o| o.stream.cancel.clone()),
								session_id.as_deref(),
							)
							.await?;
						let provider = prepared.provider.clone();
						let request_model = prepared.model.clone();
						let stream_options = apply_simple_stream_auth(&prepared, options.unwrap_or_default()).await?;
						let transcript = normalize_context(&context);
						Ok(provider.stream_simple(&request_model, transcript, stream_options))
					}
				},
				cancel,
			)
		}
	}

	pub async fn complete_simple(
		&self,
		model: &Model,
		context: Context,
		options: Option<SimpleStreamOptions>,
	) -> AssistantMessage {
		self.stream_simple(model, context, options).result().await
	}
}

impl ModelRuntime {
	pub fn stream_deferred(
		&self,
		model: &Model,
		handle: DeferredHandle,
		options: Option<DeferredFetchOptions>,
	) -> AssistantMessageEventStream {
		let runtime = self.clone();
		let original_model = model.clone();
		let cancel = options.as_ref().and_then(|options| options.stream.cancel.clone());
		lazy_stream(
			model,
			move || {
				let runtime = runtime.clone();
				let model = original_model.clone();
				let options = options.clone();
				let handle = handle.clone();
				async move {
					assert_chat_model(&model).map_err(|error| error.message)?;
					let session_id = options.as_ref().and_then(|options| options.stream.session_id.clone());
					let prepared = runtime
						.prepare_auth(
							&model,
							options.as_ref().and_then(|o| o.stream.api_key.clone()),
							options.as_ref().and_then(|o| o.stream.env.clone()),
							options.as_ref().and_then(|o| o.stream.cancel.clone()),
							session_id.as_deref(),
						)
						.await?;
					let provider = prepared.provider.clone();
					if !provider.has_fetch_deferred() {
						return Err(format!(
							"Provider {} does not support deferred responses",
							model.provider
						));
					}
					let request_model = prepared.model.clone();
					let options = options.unwrap_or_default();
					let stream_options = apply_stream_auth(&prepared, options.stream).await?;
					let fetch_options = DeferredFetchOptions {
						stream: stream_options,
						wait: options.wait,
					};
					provider
						.fetch_deferred(&request_model, &handle, fetch_options)
						.ok_or_else(|| format!("Provider {} does not support deferred responses", model.provider))
				}
			},
			cancel,
		)
	}

	pub async fn fetch_deferred(
		&self,
		model: &Model,
		handle: DeferredHandle,
		options: Option<DeferredFetchOptions>,
	) -> AssistantMessage {
		self.stream_deferred(model, handle, options).result().await
	}

	pub async fn cancel_deferred(
		&self,
		model: &Model,
		handle: &DeferredHandle,
		options: Option<StreamOptions>,
	) -> Result<(), String> {
		assert_chat_model(model).map_err(|error| error.message)?;
		let session_id = options.as_ref().and_then(|options| options.session_id.clone());
		let prepared = self
			.prepare_auth(
				model,
				options.as_ref().and_then(|options| options.api_key.clone()),
				options.as_ref().and_then(|options| options.env.clone()),
				options.as_ref().and_then(|options| options.cancel.clone()),
				session_id.as_deref(),
			)
			.await?;
		let provider = prepared.provider.clone();
		if !provider.has_fetch_deferred() {
			return Err(format!(
				"Provider {} does not support deferred responses",
				model.provider
			));
		}
		let request_options = apply_stream_auth(&prepared, options.unwrap_or_default()).await?;
		provider
			.cancel_deferred(&prepared.model, handle, request_options)
			.await
			.map_err(|error| error.message)
	}

	pub async fn generate_images(
		&self,
		model: &Model,
		context: ImagesContext,
		options: Option<ImagesOptions>,
	) -> rusty_ai::types::AssistantImages {
		let cancel = options
			.as_ref()
			.and_then(|options| options.cancel.clone())
			.unwrap_or_default();
		let aborted = cancel.is_cancelled();
		let session_id = options.as_ref().and_then(|options| options.session_id.clone());
		let run: Result<rusty_ai::types::AssistantImages, String> = async {
			assert_image_model(model).map_err(|error| error.message)?;
			let prepared = self
				.prepare_auth(
					model,
					options.as_ref().and_then(|options| options.api_key.clone()),
					options.as_ref().and_then(|options| options.env.clone()),
					Some(cancel.clone()),
					session_id.as_deref(),
				)
				.await?;
			let provider = prepared.provider.clone();
			if !provider.supports_generate_images() {
				return Err(format!("Provider {} does not support image generation", model.provider));
			}
			let request_options = apply_images_auth(&prepared, options.unwrap_or_default()).await?;
			Ok(provider
				.generate_images(&prepared.model, &context, Some(&request_options))
				.await)
		}
		.await;
		match run {
			Ok(result) => result,
			Err(message) => image_error_result(model, &message, aborted),
		}
	}

	pub async fn classify(
		&self,
		model: &Model,
		context: ClassifierContext,
		options: Option<ClassifierOptions>,
	) -> rusty_ai::types::ClassifierResult {
		let cancel = options
			.as_ref()
			.and_then(|options| options.cancel.clone())
			.unwrap_or_default();
		let aborted = cancel.is_cancelled();
		let session_id = options.as_ref().and_then(|options| options.session_id.clone());
		let run: Result<rusty_ai::types::ClassifierResult, String> = async {
			assert_classifier_model(model).map_err(|error| error.message)?;
			assert_classifier_input_supported(model, &context).map_err(|error| error.message)?;
			let prepared = self
				.prepare_auth(
					model,
					options.as_ref().and_then(|options| options.api_key.clone()),
					options.as_ref().and_then(|options| options.env.clone()),
					Some(cancel.clone()),
					session_id.as_deref(),
				)
				.await?;
			let provider = prepared.provider.clone();
			if !provider.supports_classify() {
				return Err(format!("Provider {} does not support classification", model.provider));
			}
			let request_options = apply_classifier_auth(&prepared, options.unwrap_or_default()).await?;
			Ok(provider
				.classify(&prepared.model, &context, Some(&request_options))
				.await)
		}
		.await;
		match run {
			Ok(result) => result,
			Err(message) => classifier_error_result(model, &message, aborted),
		}
	}

	pub fn register_native_provider(&self, provider: Arc<dyn Provider>) -> Result<(), String> {
		let provider_id = provider.id().to_string();
		if provider_id.trim().is_empty() {
			return Err("Provider id must not be empty.".to_string());
		}
		self.inner
			.extension_providers
			.lock()
			.unwrap()
			.shift_remove(&provider_id);
		self.inner
			.native_extension_providers
			.lock()
			.unwrap()
			.insert(provider_id.clone(), provider.clone());
		self.recompose_provider(&provider_id);
		self.update_model_snapshot();
		let credential_type = if provider.auth().oauth.is_some() && provider.auth().api_key.is_none() {
			AuthType::OAuth
		} else {
			AuthType::ApiKey
		};
		self.mark_provisionally_configured(&provider_id, credential_type);
		self.spawn_refresh_allow_network_false();
		Ok(())
	}

	pub fn register_provider(&self, provider_id: &str, config: ProviderConfigInput) -> Result<(), String> {
		let base = self
			.inner
			.native_extension_providers
			.lock()
			.unwrap()
			.get(provider_id)
			.cloned()
			.or_else(|| self.inner.builtins.lock().unwrap().get(provider_id).cloned());
		let model_config = self.config_snapshot();
		let models_config = model_config.get_provider(provider_id);
		validate_extension_provider(provider_id, base.as_ref(), models_config, &config)?;
		self.inner
			.native_extension_providers
			.lock()
			.unwrap()
			.shift_remove(provider_id);
		let previous = self.inner.extension_providers.lock().unwrap().get(provider_id).cloned();
		let effective = merge_provider_config(previous, config);
		let credential_type = if effective.oauth.is_some() && effective.api_key.is_none() {
			AuthType::OAuth
		} else {
			AuthType::ApiKey
		};
		self.inner
			.extension_providers
			.lock()
			.unwrap()
			.insert(provider_id.to_string(), effective);
		self.recompose_provider(provider_id);
		self.update_model_snapshot();
		self.mark_provisionally_configured(provider_id, credential_type);
		self.spawn_refresh_allow_network_false();
		Ok(())
	}

	pub fn unregister_provider(&self, provider_id: &str) {
		self.inner.extension_providers.lock().unwrap().shift_remove(provider_id);
		self.inner
			.native_extension_providers
			.lock()
			.unwrap()
			.shift_remove(provider_id);
		self.recompose_provider(provider_id);
		self.update_model_snapshot();
		self.spawn_refresh_allow_network_false();
	}

	pub fn register_virtual_model(&self, definition: VirtualModelDefinition) -> Result<(), String> {
		let provider_id = definition.provider.clone();
		let id = definition.id.clone();
		if provider_id.trim().is_empty() || id.trim().is_empty() {
			return Err("Virtual model provider and id must not be empty.".to_string());
		}
		let existing = self.build_models().get_model(&provider_id, &id);
		if existing.as_ref().is_some_and(|model| !is_virtual_model(model)) {
			return Err(format!(
				"Virtual model {provider_id}/{id} conflicts with a physical model."
			));
		}
		let model = create_virtual_model(&definition);
		let route = definition.route.clone();
		self.inner
			.virtual_models
			.lock()
			.unwrap()
			.entry(provider_id.clone())
			.or_default()
			.insert(id, RegisteredVirtualModel { model, route });
		let base = self.recompose_provider(&provider_id);
		if base.is_none() {
			let mut snapshot = self.inner.snapshot.lock().unwrap();
			if !snapshot.configured_providers.contains(&provider_id) {
				snapshot.auth.insert(
					provider_id.clone(),
					AuthCheck {
						source: Some("virtual".to_string()),
						credential_type: AuthType::ApiKey,
					},
				);
				snapshot.configured_providers.insert(provider_id.clone());
			}
		}
		self.update_model_snapshot();
		self.spawn_refresh_allow_network_false();
		Ok(())
	}

	pub fn unregister_virtual_model(&self, provider_id: &str, model_id: &str) {
		let removed = {
			let mut virtual_models = self.inner.virtual_models.lock().unwrap();
			let removed = virtual_models
				.get_mut(provider_id)
				.and_then(|models| models.shift_remove(model_id))
				.is_some();
			if removed && virtual_models.get(provider_id).is_some_and(|models| models.is_empty()) {
				virtual_models.shift_remove(provider_id);
			}
			removed
		};
		if !removed {
			return;
		}
		self.recompose_provider(provider_id);
		self.update_model_snapshot();
		self.spawn_refresh_allow_network_false();
	}

	pub async fn resolve_model(
		&self,
		model: &Model,
		messages: &[Message],
		options: ResolveModelOptions,
	) -> Result<ModelRoute, String> {
		let name = format!("Virtual model {}/{}", model.provider, model.id);
		let route_fn = self
			.inner
			.virtual_models
			.lock()
			.unwrap()
			.get(&model.provider)
			.and_then(|models| models.get(&model.id))
			.map(|entry| entry.route.clone());
		let Some(route_fn) = route_fn else {
			return Err(format!("{name} is not registered."));
		};
		let latest = find_latest_response(messages);
		let previous = latest.and_then(|assistant| {
			self.get_physical_model(&assistant.provider, &assistant.model)
				.map(|previous_model| PreviousResponse {
					model: previous_model,
					thinking_level: assistant.thinking_level,
				})
		});
		let failed_model = options
			.failed
			.as_ref()
			.and_then(|failed| self.get_physical_model(&failed.provider, &failed.model));
		let failed = match (options.failed.clone(), failed_model) {
			(Some(message), Some(model)) => Some(FailedRequest {
				model,
				thinking_level: message.thinking_level,
				message,
			}),
			_ => None,
		};
		let request = ModelRouteRequest {
			model: model.clone(),
			thinking_level: options.thinking_level,
			reason: options.reason,
			previous,
			failed,
			state: options.state,
			messages: messages.to_vec(),
			signal: options.cancel,
		};
		let route = route_fn(request).await;
		let target = self.get_physical_model(&route.model.provider, &route.model.id);
		let routed = format!("{name} routed to {}/{}", route.model.provider, route.model.id);
		let Some(target) = target else {
			return Err(format!("{routed}, which is not a physical model."));
		};
		if !self.has_configured_auth(&target.provider) {
			return Err(format!("{routed}, which has no credentials."));
		}
		let thinking_level = clamp_thinking_level(&target, route.thinking_level);
		Ok(ModelRoute {
			model: target,
			thinking_level,
			state: route.state,
		})
	}
}

impl ModelRuntime {
	fn credential_lock(&self, provider_id: &str) -> Arc<tokio::sync::Mutex<()>> {
		let mut locks = self.inner.credential_locks.lock().unwrap();
		locks
			.entry(provider_id.to_string())
			.or_insert_with(|| Arc::new(tokio::sync::Mutex::new(())))
			.clone()
	}

	async fn acquire_credential_lock(
		&self,
		provider_id: &str,
		signal: &CancellationToken,
	) -> Result<tokio::sync::OwnedMutexGuard<()>, String> {
		let lock = self.credential_lock(provider_id);
		let guard = tokio::select! {
			_ = signal.cancelled() => return Err("The operation was aborted".to_string()),
			guard = lock.lock_owned() => guard,
		};
		if signal.is_cancelled() {
			return Err("The operation was aborted".to_string());
		}
		Ok(guard)
	}

	#[allow(clippy::result_large_err)] // Mirrors the reference error shape; boxing changes the public error type.
	async fn synchronize_credential_state(
		&self,
		provider_id: &str,
		operation: CredentialSynchronizationOperation,
		credential: Option<Credential>,
		signal: &CancellationToken,
	) -> Result<(), CredentialSynchronizationError> {
		let result: Result<(), String> = async {
			if signal.is_cancelled() {
				return Err("The operation was aborted".to_string());
			}
			self.recompose_provider(provider_id);
			if let Some(error) = self.inner.composition_errors.lock().unwrap().get(provider_id).cloned() {
				return Err(error);
			}
			let models = self.build_models();
			let result = models
				.refresh(ModelsRefreshOptions {
					allow_network: Some(false),
					providers: Some(vec![provider_id.to_string()]),
					force: None,
					cancel: Some(signal.clone()),
				})
				.await;
			if result.aborted && signal.is_cancelled() {
				return Err("The operation was aborted".to_string());
			}
			if let Some(error) = result.errors.get(provider_id) {
				return Err(error.message.clone());
			}
			self.refresh_provider_availability(provider_id, signal.clone()).await?;
			Ok(())
		}
		.await;
		result.map_err(|cause| CredentialSynchronizationError {
			provider_id: provider_id.to_string(),
			operation,
			credential,
			cause,
		})
	}

	pub async fn set_runtime_api_key(
		&self,
		provider_id: &str,
		api_key: &str,
		options: Option<AuthOperationOptions>,
	) -> Result<(), String> {
		let signal = options.and_then(|options| options.cancel).unwrap_or_default();
		let _guard = self.acquire_credential_lock(provider_id, &signal).await?;
		self.inner.credentials.set_runtime_api_key(provider_id, api_key);
		self.synchronize_credential_state(
			provider_id,
			CredentialSynchronizationOperation::SetRuntimeApiKey,
			Some(Credential::ApiKey(rusty_ai::auth::types::ApiKeyCredential {
				key: Some(api_key.to_string()),
				env: None,
			})),
			&signal,
		)
		.await
		.map_err(|error| error.to_string())
	}

	pub async fn remove_runtime_api_key(
		&self,
		provider_id: &str,
		options: Option<AuthOperationOptions>,
	) -> Result<(), String> {
		let signal = options.and_then(|options| options.cancel).unwrap_or_default();
		let _guard = self.acquire_credential_lock(provider_id, &signal).await?;
		self.inner.credentials.remove_runtime_api_key(provider_id);
		self.synchronize_credential_state(
			provider_id,
			CredentialSynchronizationOperation::RemoveRuntimeApiKey,
			None,
			&signal,
		)
		.await
		.map_err(|error| error.to_string())
	}

	pub async fn login_with_error(
		&self,
		provider_id: &str,
		auth_type: AuthType,
		interaction: &dyn AuthInteraction,
		options: Option<LoginOptions>,
	) -> Result<Credential, AuthOperationError> {
		let signal = interaction.signal();
		let _guard = self
			.acquire_credential_lock(provider_id, &signal)
			.await
			.map_err(AuthOperationError::Message)?;
		let models = self.build_models();
		let credential = models
			.login(provider_id, auth_type, interaction, options.as_ref())
			.await
			.map_err(|error| AuthOperationError::Message(error.message))?;
		self.synchronize_credential_state(
			provider_id,
			CredentialSynchronizationOperation::Login,
			Some(credential.clone()),
			&signal,
		)
		.await
		.map_err(|error| AuthOperationError::CredentialSynchronization(Box::new(error)))?;
		Ok(credential)
	}

	pub async fn login(
		&self,
		provider_id: &str,
		auth_type: AuthType,
		interaction: &dyn AuthInteraction,
		options: Option<LoginOptions>,
	) -> Result<Credential, String> {
		self.login_with_error(provider_id, auth_type, interaction, options)
			.await
			.map_err(|error| error.to_string())
	}

	pub async fn logout_with_error(
		&self,
		provider_id: &str,
		options: Option<AuthOperationOptions>,
	) -> Result<(), AuthOperationError> {
		let signal = options
			.as_ref()
			.and_then(|options| options.cancel.clone())
			.unwrap_or_default();
		let _guard = self
			.acquire_credential_lock(provider_id, &signal)
			.await
			.map_err(AuthOperationError::Message)?;
		let models = self.build_models();
		models
			.logout(
				provider_id,
				Some(&AuthOperationOptions {
					cancel: Some(signal.clone()),
				}),
			)
			.await
			.map_err(|error| AuthOperationError::Message(error.message))?;
		self.synchronize_credential_state(provider_id, CredentialSynchronizationOperation::Logout, None, &signal)
			.await
			.map_err(|error| AuthOperationError::CredentialSynchronization(Box::new(error)))
	}

	pub async fn logout(&self, provider_id: &str, options: Option<AuthOperationOptions>) -> Result<(), String> {
		self.logout_with_error(provider_id, options)
			.await
			.map_err(|error| error.to_string())
	}

	pub async fn refresh(&self, options: ModelsRefreshOptions) -> ModelsRefreshResult {
		let lifetime = self.inner.lifetime.clone();
		if lifetime.is_cancelled() {
			return ModelsRefreshResult {
				aborted: true,
				errors: BTreeMap::new(),
			};
		}
		let (cancel, watcher) = linked_cancel(options.cancel.as_ref(), &lifetime);
		let config = ModelConfig::load(self.inner.models_path.as_deref()).await;
		*self.inner.config.lock().unwrap() = config.clone();
		self.configure_radius_providers(config).await;
		let unique_providers: Option<Vec<String>> = options.providers.as_ref().map(|providers| {
			let mut seen = HashSet::new();
			let mut unique = Vec::new();
			for provider_id in providers {
				if seen.insert(provider_id.clone()) {
					unique.push(provider_id.clone());
				}
			}
			unique
		});
		if let Some(providers) = &unique_providers {
			for provider_id in providers {
				self.recompose_provider(provider_id);
			}
		} else {
			self.rebuild_providers();
		}
		let allow_network = options.allow_network.unwrap_or(self.inner.model_network_enabled);
		let refresh_options = ModelsRefreshOptions {
			allow_network: Some(allow_network),
			providers: options.providers.clone(),
			force: options.force,
			cancel: Some(cancel.clone()),
		};
		let models = self.build_models();
		let result = models.refresh(refresh_options).await;
		let mut errors = result.errors;
		if let Some(unique) = unique_providers {
			let approved = self.inner.snapshot.lock().unwrap().available.clone();
			let (all, available) = self.filtered_catalog(&approved);
			{
				let mut snapshot = self.inner.snapshot.lock().unwrap();
				snapshot.all = all;
				snapshot.available = available;
			}
			for provider_id in unique {
				if let Err(error) = self.refresh_provider_availability(&provider_id, cancel.clone()).await
					&& !cancel.is_cancelled()
				{
					errors.insert(provider_id, ModelsError::new(ModelsErrorCode::Provider, error, None));
				}
			}
		} else {
			self.update_model_snapshot();
			let _ = self.queue_availability_refresh(Some(cancel.clone())).await;
		}
		if let Some(watcher) = watcher {
			watcher.abort();
		}
		ModelsRefreshResult {
			aborted: result.aborted || cancel.is_cancelled(),
			errors,
		}
	}
}

impl crate::core::model_resolver::ModelResolutionRuntime for ModelRuntime {
	fn get_models(&self) -> Vec<Model> {
		ModelRuntime::get_models(self, None)
	}

	fn has_configured_auth(&self, provider: &str) -> bool {
		ModelRuntime::has_configured_auth(self, provider)
	}

	fn provider_default_model_id(&self, provider: &str) -> Option<String> {
		self.get_provider(provider)
			.and_then(|provider| provider.get_default_model_id())
	}

	fn get_available(&self, options: Option<AuthOperationOptions>) -> futures::future::BoxFuture<'_, Vec<Model>> {
		Box::pin(async move {
			ModelRuntime::get_available(self, None, options)
				.await
				.unwrap_or_default()
		})
	}

	fn get_available_snapshot(&self) -> Vec<Model> {
		ModelRuntime::get_available_snapshot(self)
	}

	fn get_model(&self, provider: &str, model_id: &str) -> Option<Model> {
		ModelRuntime::get_model(self, provider, model_id)
	}

	fn providers_with_refresh(&self) -> Vec<(String, String)> {
		self.get_providers()
			.into_iter()
			.filter(|provider| provider.has_refresh_models() && provider.get_default_model_id().is_some())
			.map(|provider| (provider.id().to_string(), provider.name().to_string()))
			.collect()
	}

	fn is_model_network_enabled(&self) -> bool {
		self.inner.model_network_enabled
	}

	fn refresh_provider_catalog<'a>(
		&'a self,
		provider: &'a str,
		cancel: &'a CancellationToken,
	) -> futures::future::BoxFuture<'a, crate::core::model_resolver::InitialModelRefreshOutcome> {
		let runtime = self.clone();
		let provider = provider.to_string();
		let cancel = cancel.clone();
		Box::pin(async move {
			let result = runtime
				.refresh(ModelsRefreshOptions {
					providers: Some(vec![provider.clone()]),
					cancel: Some(cancel),
					..Default::default()
				})
				.await;
			crate::core::model_resolver::InitialModelRefreshOutcome {
				aborted: result.aborted,
				has_error: result.errors.contains_key(&provider),
			}
		})
	}
}
