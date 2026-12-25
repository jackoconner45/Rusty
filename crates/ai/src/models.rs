//! Port of `packages/ai/src/models.ts` (provider registry and model operations).

#![allow(
	clippy::while_let_loop,
	clippy::explicit_counter_loop,
	clippy::never_loop,
	clippy::needless_return
)]

use std::collections::{BTreeMap, HashMap, HashSet};
use std::sync::{Arc, Mutex};

use async_trait::async_trait;
use futures::future::BoxFuture;
use indexmap::IndexMap;
use tokio_util::sync::CancellationToken;

use crate::api::lazy::lazy_stream_with_observer;
use crate::auth::context::{AuthContext, DefaultAuthContext};
use crate::auth::credential_store::{AuthError, CredentialStore, InMemoryCredentialStore};
use crate::auth::resolve::{AuthResolutionOverrides, resolve_provider_auth};
use crate::auth::types::{AuthCheck, AuthInteraction, AuthResult, AuthType, Credential, LoginOptions, ProviderAuth};
use crate::model_schema::{ModelCostRates, ModelThinkingLevel, ThinkingLevel};
use crate::models_store::{InMemoryModelsStore, ModelsStore, ModelsStoreEntry, ModelsStoreOperationOptions};
use crate::telemetry::observe_model_request;
use crate::types::{
	Api, AssistantImages, AssistantMessage, AssistantMessageEvent, ClassifierContext, ClassifierOptions,
	ClassifierResult, ClassifierStopReason, Context, DeferredFetchOptions, DeferredHandle, DoneReason, ErrorReason,
	ImagesContext, ImagesOptions, ImagesStopReason, Message, Model, ProviderClassifierFunction, ProviderEnv,
	ProviderHeaders, ProviderId, ProviderImagesFunction, ProviderStreams, SimpleStreamOptions, StopReason,
	StreamOptions, TranscriptContext, Usage,
};
use crate::utils::diagnostics::now_ms;
use crate::utils::event_stream::{AssistantMessageEventStream, create_assistant_message_event_stream};
use crate::utils::identity::get_open_code_session_headers;
use crate::utils::models_error::{ModelsError, ModelsErrorCode};
use crate::utils::transcript::normalize_context;

/// The type of a model. Models without `type` are chat models.
pub fn get_model_type(model: &Model) -> &str {
	model.model_type.as_deref().unwrap_or("chat")
}

pub fn is_model_type(model: &Model, model_type: &str) -> bool {
	get_model_type(model) == model_type
}

/// Check if two models are equal by type, id, and provider.
pub fn models_are_equal(left: Option<&Model>, right: Option<&Model>) -> bool {
	match (left, right) {
		(Some(left), Some(right)) => {
			get_model_type(left) == get_model_type(right) && left.id == right.id && left.provider == right.provider
		}
		_ => false,
	}
}

pub const EXTENDED_THINKING_LEVELS: [ModelThinkingLevel; 7] = [
	ModelThinkingLevel::Off,
	ModelThinkingLevel::Minimal,
	ModelThinkingLevel::Low,
	ModelThinkingLevel::Medium,
	ModelThinkingLevel::High,
	ModelThinkingLevel::Xhigh,
	ModelThinkingLevel::Max,
];

/// Thinking levels a model supports.
pub fn get_supported_thinking_levels(model: &Model) -> Vec<ModelThinkingLevel> {
	if !model.reasoning {
		return vec![ModelThinkingLevel::Off];
	}
	EXTENDED_THINKING_LEVELS
		.iter()
		.copied()
		.filter(|level| {
			let mapped = model.thinking_level_map.as_ref().and_then(|map| map.get(*level));
			match mapped {
				Some(None) => false,
				Some(Some(_)) => true,
				None => !matches!(level, ModelThinkingLevel::Xhigh | ModelThinkingLevel::Max),
			}
		})
		.collect()
}

/// Clamp a requested thinking level to one the model supports.
pub fn clamp_thinking_level(model: &Model, level: ModelThinkingLevel) -> ModelThinkingLevel {
	let available = get_supported_thinking_levels(model);
	if available.contains(&level) {
		return level;
	}
	let Some(requested_index) = EXTENDED_THINKING_LEVELS
		.iter()
		.position(|candidate| *candidate == level)
	else {
		return available.first().copied().unwrap_or(ModelThinkingLevel::Off);
	};
	for candidate in &EXTENDED_THINKING_LEVELS[requested_index..] {
		if available.contains(candidate) {
			return *candidate;
		}
	}
	for candidate in EXTENDED_THINKING_LEVELS[..requested_index].iter().rev() {
		if available.contains(candidate) {
			return *candidate;
		}
	}
	available.first().copied().unwrap_or(ModelThinkingLevel::Off)
}

/// Fill `usage.cost` from the model's catalog prices.
pub fn calculate_cost(model: &Model, usage: &mut Usage) {
	let input_tokens = usage.input + usage.cache_read + usage.cache_write;
	let mut rates = ModelCostRates {
		input: model.cost.input,
		output: model.cost.output,
		cache_read: model.cost.cache_read,
		cache_write: model.cost.cache_write,
	};
	let mut matched_threshold = f64::NEG_INFINITY;
	if let Some(tiers) = &model.cost.tiers {
		for tier in tiers {
			if input_tokens > tier.input_tokens_above && tier.input_tokens_above > matched_threshold {
				rates = ModelCostRates {
					input: tier.input,
					output: tier.output,
					cache_read: tier.cache_read,
					cache_write: tier.cache_write,
				};
				matched_threshold = tier.input_tokens_above;
			}
		}
	}

	// Anthropic charges 2x base input for 1h cache writes.
	let long_write = usage.cache_write1h.unwrap_or(0.0);
	let short_write = usage.cache_write - long_write;
	let image_rate = model.cost.image_output;
	let image_tokens = match image_rate {
		None => 0.0,
		Some(_) => usage.output.min(usage.image_output.unwrap_or(usage.output)),
	};
	usage.cost.input = (rates.input / 1_000_000.0) * usage.input;
	usage.cost.output =
		(rates.output * (usage.output - image_tokens) + image_rate.unwrap_or(0.0) * image_tokens) / 1_000_000.0;
	usage.cost.cache_read = (rates.cache_read / 1_000_000.0) * usage.cache_read;
	usage.cost.cache_write = (rates.cache_write * short_write + rates.input * 2.0 * long_write) / 1_000_000.0;
	usage.cost.total = usage.cost.input + usage.cost.output + usage.cost.cache_read + usage.cost.cache_write;
	usage.cost.total_from_provider = Some(false);
}

fn models_error(code: ModelsErrorCode, message: impl Into<String>) -> ModelsError {
	ModelsError::new(code, message, None)
}

pub fn has_api(model: &Model, api: &str) -> bool {
	get_model_type(model) == "chat" && model.api == api
}

pub fn image_error_result(model: &Model, error: impl Into<String>, aborted: bool) -> AssistantImages {
	AssistantImages {
		api: model.api.clone(),
		provider: model.provider.clone(),
		model: model.id.clone(),
		output: Vec::new(),
		response_id: None,
		usage: None,
		stop_reason: if aborted {
			ImagesStopReason::Aborted
		} else {
			ImagesStopReason::Error
		},
		error_message: Some(error.into()),
		timestamp: now_ms(),
	}
}

pub fn classifier_error_result(model: &Model, error: impl Into<String>, aborted: bool) -> ClassifierResult {
	ClassifierResult {
		api: model.api.clone(),
		provider: model.provider.clone(),
		model: model.id.clone(),
		answers: BTreeMap::new(),
		usage: None,
		response_id: None,
		stop_reason: if aborted {
			ClassifierStopReason::Aborted
		} else {
			ClassifierStopReason::Error
		},
		error_message: Some(error.into()),
		timestamp: now_ms(),
	}
}

/// Publication requested by a provider during a refresh phase.
#[derive(Clone, Default)]
pub struct ModelsPublication {
	/// `None` leaves storage unchanged; `Some(None)` deletes; `Some(Some(entry))` writes.
	pub persist: Option<Option<ModelsStoreEntry>>,
	pub update: Option<Arc<dyn Fn() + Send + Sync>>,
}

pub type ModelsPublishFn =
	Arc<dyn Fn(ModelsPublication) -> BoxFuture<'static, Result<bool, ModelsError>> + Send + Sync>;

/// Context passed to a provider's `refresh_models`.
#[derive(Clone)]
pub struct RefreshModelsContext {
	pub credential: Option<Credential>,
	pub stored: Option<ModelsStoreEntry>,
	pub publish: ModelsPublishFn,
	pub allow_network: bool,
	pub force: Option<bool>,
	pub cancel: CancellationToken,
	pub base_url: Option<String>,
}

impl RefreshModelsContext {
	pub fn signal_aborted(&self) -> bool {
		self.cancel.is_cancelled()
	}
}

#[derive(Clone, Debug, Default)]
pub struct ModelsRefreshOptions {
	pub allow_network: Option<bool>,
	pub providers: Option<Vec<String>>,
	pub force: Option<bool>,
	pub cancel: Option<CancellationToken>,
}

#[derive(Clone, Debug, Default)]
pub struct ModelsRefreshResult {
	pub aborted: bool,
	pub errors: BTreeMap<String, ModelsError>,
}

/// A provider is the concrete runtime unit: models, auth, and operations.
#[async_trait]
pub trait Provider: Send + Sync {
	fn id(&self) -> &str;
	fn name(&self) -> &str;
	fn base_url(&self) -> Option<&str> {
		None
	}
	fn headers(&self) -> Option<&ProviderHeaders> {
		None
	}
	fn auth(&self) -> &ProviderAuth;
	fn get_models(&self) -> Vec<Model>;
	fn get_all_models(&self) -> Vec<Model> {
		self.get_models()
	}
	fn get_default_model_id(&self) -> Option<String> {
		None
	}
	fn chat_apis(&self) -> Vec<String> {
		Vec::new()
	}
	fn image_apis(&self) -> Vec<String> {
		Vec::new()
	}
	fn classifier_apis(&self) -> Vec<String> {
		Vec::new()
	}
	fn filter_models(&self, models: Vec<Model>, _credential: Option<&Credential>) -> Vec<Model> {
		models
	}
	fn filter_all_models(&self, models: Vec<Model>, credential: Option<&Credential>) -> Vec<Model> {
		let available_chat_ids: HashSet<String> = self
			.filter_models(
				models
					.iter()
					.filter(|model| get_model_type(model) == "chat")
					.cloned()
					.collect(),
				credential,
			)
			.into_iter()
			.map(|model| model.id)
			.collect();
		models
			.into_iter()
			.filter(|model| get_model_type(model) != "chat" || available_chat_ids.contains(&model.id))
			.collect()
	}
	fn has_refresh_models(&self) -> bool {
		false
	}
	async fn refresh_models(&self, _context: RefreshModelsContext) -> Result<(), ModelsError> {
		Ok(())
	}

	fn stream(&self, model: &Model, context: TranscriptContext, options: StreamOptions) -> AssistantMessageEventStream;
	fn stream_simple(
		&self,
		model: &Model,
		context: TranscriptContext,
		options: SimpleStreamOptions,
	) -> AssistantMessageEventStream;

	fn has_fetch_deferred(&self) -> bool {
		false
	}
	fn fetch_deferred(
		&self,
		_model: &Model,
		_handle: &DeferredHandle,
		_options: DeferredFetchOptions,
	) -> Option<AssistantMessageEventStream> {
		None
	}
	async fn cancel_deferred(
		&self,
		_model: &Model,
		_handle: &DeferredHandle,
		_options: StreamOptions,
	) -> Result<(), ModelsError> {
		Err(models_error(
			ModelsErrorCode::Provider,
			format!("Provider {} does not support deferred responses", self.id()),
		))
	}

	fn supports_generate_images(&self) -> bool {
		false
	}
	async fn generate_images(
		&self,
		model: &Model,
		_context: &ImagesContext,
		_options: Option<&ImagesOptions>,
	) -> AssistantImages {
		image_error_result(
			model,
			format!("Provider {} does not support image generation", self.id()),
			false,
		)
	}

	fn supports_classify(&self) -> bool {
		false
	}
	async fn classify(
		&self,
		model: &Model,
		_context: &ClassifierContext,
		_options: Option<&ClassifierOptions>,
	) -> ClassifierResult {
		classifier_error_result(
			model,
			format!("Provider {} does not support classification", self.id()),
			false,
		)
	}
}

fn merge_headers(base: Option<ProviderHeaders>, explicit: Option<ProviderHeaders>) -> Option<ProviderHeaders> {
	if base.is_none() && explicit.is_none() {
		return None;
	}
	let mut merged = base.unwrap_or_default();
	if let Some(explicit) = explicit {
		for (name, value) in explicit {
			let lower = name.to_lowercase();
			merged.retain(|key, _| key.to_lowercase() != lower);
			merged.insert(name, value);
		}
	}
	Some(merged)
}

fn merge_env(resolved: Option<ProviderEnv>, explicit: Option<ProviderEnv>) -> Option<ProviderEnv> {
	match (resolved, explicit) {
		(None, None) => None,
		(Some(env), None) => Some(env),
		(None, Some(env)) => Some(env),
		(Some(mut env), Some(explicit)) => {
			env.extend(explicit);
			Some(env)
		}
	}
}

fn merge_provider_headers_into_model_headers(
	base: Option<ProviderHeaders>,
	model_headers: &Option<BTreeMap<String, String>>,
) -> Option<ProviderHeaders> {
	let model = model_headers.as_ref().map(|headers| {
		headers
			.iter()
			.map(|(name, value)| (name.clone(), Some(value.clone())))
			.collect::<ProviderHeaders>()
	});
	merge_headers(base, model)
}

async fn resolve_request_auth(
	provider_id: &str,
	provider: &dyn Provider,
	credentials: Arc<dyn CredentialStore>,
	auth_context: Arc<dyn AuthContext>,
	model: &Model,
	mut options: StreamOptions,
) -> Result<(Model, StreamOptions), AuthError> {
	let cancel = options.cancel.clone();
	let overrides = AuthResolutionOverrides {
		api_key: options.api_key.clone(),
		env: options.env.clone(),
		min_oauth_validity_ms: None,
		cancel: cancel.clone(),
	};
	let resolution = resolve_provider_auth(
		provider_id,
		provider.auth(),
		credentials.as_ref(),
		auth_context.as_ref(),
		Some(&overrides),
	)
	.await?;
	let Some(mut resolution) = resolution else {
		return Err(AuthError::Message(format!("Provider is not configured: {provider_id}")));
	};
	let mut request_model = model.clone();
	if let Some(base_url) = resolution.auth.base_url {
		request_model.base_url = base_url;
	}
	let model_headers = merge_provider_headers_into_model_headers(resolution.auth.headers.take(), &model.headers);
	let session_headers = get_open_code_session_headers(
		&request_model.provider,
		&request_model.base_url,
		options.session_id.as_deref(),
	)
	.map(|entries| {
		entries
			.into_iter()
			.map(|(name, value)| (name, Some(value)))
			.collect::<ProviderHeaders>()
	});
	let api_key = options.api_key.clone().or(resolution.auth.api_key);
	let headers = merge_headers(merge_headers(session_headers, model_headers), options.headers.take());
	let env = merge_env(resolution.env, options.env.take());
	options.api_key = api_key;
	options.headers = headers;
	options.env = env;
	options.apply_header_transform().await.map_err(AuthError::Message)?;
	Ok((request_model, options))
}

async fn resolve_aux_auth(
	provider_id: &str,
	provider: &dyn Provider,
	credentials: Arc<dyn CredentialStore>,
	auth_context: Arc<dyn AuthContext>,
	model: &Model,
	api_key: Option<String>,
	env: Option<ProviderEnv>,
	headers: Option<ProviderHeaders>,
	session_id: Option<&str>,
	cancel: Option<CancellationToken>,
) -> Result<(Model, Option<String>, Option<ProviderEnv>, Option<ProviderHeaders>), AuthError> {
	let overrides = AuthResolutionOverrides {
		api_key,
		env: env.clone(),
		min_oauth_validity_ms: None,
		cancel: cancel.clone(),
	};
	let resolution = resolve_provider_auth(
		provider_id,
		provider.auth(),
		credentials.as_ref(),
		auth_context.as_ref(),
		Some(&overrides),
	)
	.await?;
	let Some(mut resolution) = resolution else {
		return Err(AuthError::Message(format!("Provider is not configured: {provider_id}")));
	};
	let mut request_model = model.clone();
	if let Some(base_url) = resolution.auth.base_url {
		request_model.base_url = base_url;
	}
	let model_headers = merge_provider_headers_into_model_headers(resolution.auth.headers.take(), &model.headers);
	let session_headers = get_open_code_session_headers(&request_model.provider, &request_model.base_url, session_id)
		.map(|entries| {
			entries
				.into_iter()
				.map(|(name, value)| (name, Some(value)))
				.collect::<ProviderHeaders>()
		});
	Ok((
		request_model,
		resolution.auth.api_key,
		merge_env(resolution.env, env),
		merge_headers(merge_headers(session_headers, model_headers), headers),
	))
}

fn thinking_level_label(level: ThinkingLevel) -> &'static str {
	match level {
		ThinkingLevel::Minimal => "minimal",
		ThinkingLevel::Low => "low",
		ThinkingLevel::Medium => "medium",
		ThinkingLevel::High => "high",
		ThinkingLevel::Xhigh => "xhigh",
		ThinkingLevel::Max => "max",
	}
}

/// Options accepted by `create_provider`.
#[derive(Default)]
pub struct CreateProviderOptions {
	pub id: String,
	pub name: Option<String>,
	pub base_url: Option<String>,
	pub headers: Option<ProviderHeaders>,
	pub auth: ProviderAuth,
	pub models: Vec<Model>,
	pub api: Option<ProviderApi>,
	pub images: Option<BTreeMap<String, ProviderImagesFunction>>,
	pub classifiers: Option<BTreeMap<String, ProviderClassifierFunction>>,
	pub get_default_model_id: Option<Arc<dyn Fn() -> Option<String> + Send + Sync>>,
	pub filter_models: Option<Arc<dyn Fn(Vec<Model>, Option<&Credential>) -> Vec<Model> + Send + Sync>>,
	pub filter_all_models: Option<Arc<dyn Fn(Vec<Model>, Option<&Credential>) -> Vec<Model> + Send + Sync>>,
	pub fetch_models:
		Option<Arc<dyn Fn(RefreshModelsContext) -> BoxFuture<'static, Result<Vec<Model>, ModelsError>> + Send + Sync>>,
}

#[derive(Clone)]
pub enum ProviderApi {
	Single(ProviderStreams),
	ByApi(IndexMap<String, ProviderStreams>),
}

impl Default for ProviderApi {
	fn default() -> Self {
		ProviderApi::ByApi(IndexMap::new())
	}
}

struct ProviderModelsState {
	dynamic: Option<Vec<Model>>,
}

fn merge_models(baseline: &[Model], dynamic: &[Model]) -> Vec<Model> {
	let mut merged = baseline.to_vec();
	let mut index_by_key: HashMap<(String, String), usize> = HashMap::new();
	for (index, model) in merged.iter().enumerate() {
		index_by_key
			.entry((get_model_type(model).to_string(), model.id.clone()))
			.or_insert(index);
	}
	for model in dynamic {
		let key = (get_model_type(model).to_string(), model.id.clone());
		if let Some(index) = index_by_key.get(&key) {
			merged[*index] = model.clone();
		} else {
			index_by_key.insert(key, merged.len());
			merged.push(model.clone());
		}
	}
	merged
}

/// A provider built from static models, stream maps, and optional dynamic behavior.
pub struct GenericProvider {
	id: String,
	name: String,
	base_url: Option<String>,
	headers: Option<ProviderHeaders>,
	auth: ProviderAuth,
	baseline_models: Vec<Model>,
	api: Option<ProviderApi>,
	images: BTreeMap<String, ProviderImagesFunction>,
	classifiers: BTreeMap<String, ProviderClassifierFunction>,
	get_default_model_id_fn: Option<Arc<dyn Fn() -> Option<String> + Send + Sync>>,
	filter_models_fn: Option<Arc<dyn Fn(Vec<Model>, Option<&Credential>) -> Vec<Model> + Send + Sync>>,
	filter_all_models_fn: Option<Arc<dyn Fn(Vec<Model>, Option<&Credential>) -> Vec<Model> + Send + Sync>>,
	fetch_models_fn:
		Option<Arc<dyn Fn(RefreshModelsContext) -> BoxFuture<'static, Result<Vec<Model>, ModelsError>> + Send + Sync>>,
	state: Arc<Mutex<ProviderModelsState>>,
}

fn provider_dispatch_error(model: &Model, message: String) -> AssistantMessageEventStream {
	error_stream(model, message)
}

impl GenericProvider {
	fn all_models(&self) -> Vec<Model> {
		let dynamic = self
			.state
			.lock()
			.unwrap_or_else(|poisoned| poisoned.into_inner())
			.dynamic
			.clone();
		match dynamic {
			Some(dynamic) => merge_models(&self.baseline_models, &dynamic),
			None => self.baseline_models.clone(),
		}
	}

	fn api_for(&self, model: &Model) -> Option<ProviderStreams> {
		match &self.api {
			Some(ProviderApi::Single(streams)) => Some(streams.clone()),
			Some(ProviderApi::ByApi(by_api)) => by_api.get(&model.api).cloned(),
			None => None,
		}
	}

	fn set_dynamic_models(self_state: &Arc<Mutex<ProviderModelsState>>, baseline: &[Model], dynamic: Vec<Model>) {
		let mut state = self_state.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
		let _ = baseline;
		state.dynamic = Some(dynamic);
	}
}

#[async_trait]
impl Provider for GenericProvider {
	fn id(&self) -> &str {
		&self.id
	}
	fn name(&self) -> &str {
		&self.name
	}
	fn base_url(&self) -> Option<&str> {
		self.base_url.as_deref()
	}
	fn headers(&self) -> Option<&ProviderHeaders> {
		self.headers.as_ref()
	}
	fn auth(&self) -> &ProviderAuth {
		&self.auth
	}
	fn get_models(&self) -> Vec<Model> {
		self.all_models()
			.into_iter()
			.filter(|model| get_model_type(model) == "chat")
			.collect()
	}
	fn get_all_models(&self) -> Vec<Model> {
		self.all_models()
	}
	fn get_default_model_id(&self) -> Option<String> {
		self.get_default_model_id_fn.as_ref().and_then(|f| f())
	}
	fn chat_apis(&self) -> Vec<String> {
		match &self.api {
			Some(ProviderApi::Single(_)) => {
				let mut apis: Vec<String> = self
					.baseline_models
					.iter()
					.filter(|model| get_model_type(model) == "chat")
					.map(|model| model.api.clone())
					.collect::<HashSet<_>>()
					.into_iter()
					.collect();
				apis.sort();
				apis
			}
			Some(ProviderApi::ByApi(by_api)) => by_api.keys().cloned().collect(),
			None => Vec::new(),
		}
	}
	fn image_apis(&self) -> Vec<String> {
		self.images.keys().cloned().collect()
	}
	fn classifier_apis(&self) -> Vec<String> {
		self.classifiers.keys().cloned().collect()
	}
	fn filter_models(&self, models: Vec<Model>, credential: Option<&Credential>) -> Vec<Model> {
		match &self.filter_models_fn {
			Some(filter) => filter(models, credential),
			None => models,
		}
	}
	fn filter_all_models(&self, models: Vec<Model>, credential: Option<&Credential>) -> Vec<Model> {
		if let Some(filter) = &self.filter_all_models_fn {
			return filter(models, credential);
		}
		let available_chat_ids: HashSet<String> = self
			.filter_models(
				models
					.iter()
					.filter(|model| get_model_type(model) == "chat")
					.cloned()
					.collect(),
				credential,
			)
			.into_iter()
			.map(|model| model.id)
			.collect();
		models
			.into_iter()
			.filter(|model| get_model_type(model) != "chat" || available_chat_ids.contains(&model.id))
			.collect()
	}
	fn has_refresh_models(&self) -> bool {
		self.fetch_models_fn.is_some()
	}
	async fn refresh_models(&self, context: RefreshModelsContext) -> Result<(), ModelsError> {
		let Some(fetch_models) = &self.fetch_models_fn else {
			return Ok(());
		};
		if let Some(stored) = &context.stored {
			let restored: Vec<Model> = stored
				.models
				.iter()
				.filter(|model| model.provider == self.id)
				.cloned()
				.collect();
			let state = self.state.clone();
			let baseline = self.baseline_models.clone();
			let update = Arc::new(move || {
				GenericProvider::set_dynamic_models(&state, &baseline, restored.clone());
			});
			let published = (context.publish)(ModelsPublication {
				persist: None,
				update: Some(update),
			})
			.await?;
			if !published {
				return Ok(());
			}
		}
		if !context.allow_network || context.signal_aborted() {
			return Ok(());
		}
		let fetched = fetch_models(context.clone()).await?;
		if context.signal_aborted() {
			return Ok(());
		}
		let refreshed: Vec<Model> = fetched
			.into_iter()
			.filter(|model| matches!(get_model_type(model), "chat" | "image" | "classifier"))
			.collect();
		let entry = ModelsStoreEntry {
			models: refreshed.clone(),
			checked_at: Some(now_ms()),
			..ModelsStoreEntry::default()
		};
		let state = self.state.clone();
		let baseline = self.baseline_models.clone();
		let update = Arc::new(move || {
			GenericProvider::set_dynamic_models(&state, &baseline, refreshed.clone());
		});
		(context.publish)(ModelsPublication {
			persist: Some(Some(entry)),
			update: Some(update),
		})
		.await?;
		Ok(())
	}
	fn stream(&self, model: &Model, context: TranscriptContext, options: StreamOptions) -> AssistantMessageEventStream {
		let Some(streams) = self.api_for(model) else {
			return provider_dispatch_error(
				model,
				format!("Provider {} has no API implementation for \"{}\"", self.id, model.api),
			);
		};
		(streams.stream)(model, &context, options)
	}
	fn stream_simple(
		&self,
		model: &Model,
		context: TranscriptContext,
		options: SimpleStreamOptions,
	) -> AssistantMessageEventStream {
		let Some(streams) = self.api_for(model) else {
			return provider_dispatch_error(
				model,
				format!("Provider {} has no API implementation for \"{}\"", self.id, model.api),
			);
		};
		(streams.stream_simple)(model, &context, options)
	}
	fn has_fetch_deferred(&self) -> bool {
		match &self.api {
			Some(ProviderApi::Single(streams)) => streams.fetch_deferred.is_some(),
			Some(ProviderApi::ByApi(by_api)) => by_api.values().any(|streams| streams.fetch_deferred.is_some()),
			None => false,
		}
	}
	fn fetch_deferred(
		&self,
		model: &Model,
		handle: &DeferredHandle,
		options: DeferredFetchOptions,
	) -> Option<AssistantMessageEventStream> {
		let streams = self.api_for(model)?;
		match streams.fetch_deferred {
			Some(fetch) => Some(fetch(model, handle, options)),
			None => Some(error_stream(
				model,
				format!(
					"Provider {} does not support deferred responses for \"{}\"",
					self.id, model.api
				),
			)),
		}
	}
	async fn cancel_deferred(
		&self,
		model: &Model,
		handle: &DeferredHandle,
		options: StreamOptions,
	) -> Result<(), ModelsError> {
		let streams = self.api_for(model).ok_or_else(|| {
			models_error(
				ModelsErrorCode::Provider,
				format!(
					"Provider {} does not support deferred responses for \"{}\"",
					self.id, model.api
				),
			)
		})?;
		match streams.cancel_deferred {
			Some(cancel) => cancel(model, handle, options)
				.await
				.map_err(|message| models_error(ModelsErrorCode::Provider, message)),
			None => Err(models_error(
				ModelsErrorCode::Provider,
				format!(
					"Provider {} cannot cancel deferred responses for \"{}\"",
					self.id, model.api
				),
			)),
		}
	}
	fn supports_generate_images(&self) -> bool {
		!self.images.is_empty()
	}
	async fn generate_images(
		&self,
		model: &Model,
		context: &ImagesContext,
		options: Option<&ImagesOptions>,
	) -> AssistantImages {
		let Some(implementation) = self.images.get(&model.api) else {
			return image_error_result(
				model,
				format!(
					"Provider {} has no image generation implementation for \"{}\"",
					self.id, model.api
				),
				false,
			);
		};
		implementation(model, context, options).await
	}
	fn supports_classify(&self) -> bool {
		!self.classifiers.is_empty()
	}
	async fn classify(
		&self,
		model: &Model,
		context: &ClassifierContext,
		options: Option<&ClassifierOptions>,
	) -> ClassifierResult {
		let Some(implementation) = self.classifiers.get(&model.api) else {
			return classifier_error_result(
				model,
				format!(
					"Provider {} has no classifier implementation for \"{}\"",
					self.id, model.api
				),
				false,
			);
		};
		implementation(model, context, options).await
	}
}

/// Build a provider from parts; rejects providers with no implementation across chat/images/classifiers.
pub fn create_provider(options: CreateProviderOptions) -> Result<Arc<dyn Provider>, String> {
	let chat_apis: Vec<String> = match &options.api {
		Some(ProviderApi::Single(_)) => options
			.models
			.iter()
			.filter(|model| get_model_type(model) == "chat")
			.map(|model| model.api.clone())
			.collect::<HashSet<_>>()
			.into_iter()
			.collect(),
		Some(ProviderApi::ByApi(by_api)) => by_api.keys().cloned().collect(),
		None => Vec::new(),
	};
	let image_apis = options
		.images
		.as_ref()
		.map(|images| images.keys().cloned().collect::<Vec<_>>())
		.unwrap_or_default();
	let classifier_apis = options
		.classifiers
		.as_ref()
		.map(|classifiers| classifiers.keys().cloned().collect::<Vec<_>>())
		.unwrap_or_default();
	let streams_count = match &options.api {
		Some(ProviderApi::Single(_)) => 1usize,
		Some(ProviderApi::ByApi(by_api)) => by_api.len(),
		None => 0,
	};
	if streams_count == 0 && image_apis.is_empty() && classifier_apis.is_empty() {
		return Err(format!(
			"Provider {}: at least one of \"api\", \"images\", or \"classifiers\" is required.",
			options.id
		));
	}
	let _ = chat_apis;
	let name = options.name.unwrap_or_else(|| options.id.clone());
	Ok(Arc::new(GenericProvider {
		id: options.id,
		name,
		base_url: options.base_url,
		headers: options.headers,
		auth: options.auth,
		baseline_models: options.models,
		api: options.api,
		images: options.images.unwrap_or_default(),
		classifiers: options.classifiers.unwrap_or_default(),
		get_default_model_id_fn: options.get_default_model_id,
		filter_models_fn: options.filter_models,
		filter_all_models_fn: options.filter_all_models,
		fetch_models_fn: options.fetch_models,
		state: Arc::new(Mutex::new(ProviderModelsState { dynamic: None })),
	}))
}

pub fn provider_streams<S, SS>(stream: S, stream_simple: SS) -> ProviderStreams
where
	S: Fn(&Model, &TranscriptContext, StreamOptions) -> AssistantMessageEventStream + Send + Sync + 'static,
	SS: Fn(&Model, &TranscriptContext, SimpleStreamOptions) -> AssistantMessageEventStream + Send + Sync + 'static,
{
	ProviderStreams {
		stream: Arc::new(stream),
		stream_simple: Arc::new(stream_simple),
		fetch_deferred: None,
		cancel_deferred: None,
	}
}

/// Options for constructing a `Models` collection.
#[derive(Clone, Default)]
pub struct ModelsOptions {
	pub credentials: Option<Arc<dyn CredentialStore>>,
	pub auth_context: Option<Arc<dyn AuthContext>>,
	pub models_store: Option<Arc<dyn ModelsStore>>,
	pub identity: Option<crate::types::ClientIdentity>,
}

/// Runtime collection of providers plus auth application and request convenience.
pub struct Models {
	providers: IndexMap<String, Arc<dyn Provider>>,
	credentials: Arc<dyn CredentialStore>,
	auth_context: Arc<dyn AuthContext>,
	models_store: Arc<dyn ModelsStore>,
	identity: Option<crate::types::ClientIdentity>,
	refresh_generations: Arc<Mutex<HashMap<String, u64>>>,
	refresh_controllers: Arc<Mutex<HashMap<String, CancellationToken>>>,
}

impl Default for Models {
	fn default() -> Self {
		Self::new()
	}
}

fn next_generation(generations: &Mutex<HashMap<String, u64>>, provider_id: &str) -> u64 {
	let mut generations = generations.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
	let entry = generations.entry(provider_id.to_string()).or_insert(0);
	*entry += 1;
	*entry
}

fn current_generation(generations: &Mutex<HashMap<String, u64>>, provider_id: &str) -> u64 {
	generations
		.lock()
		.unwrap_or_else(|poisoned| poisoned.into_inner())
		.get(provider_id)
		.copied()
		.unwrap_or(0)
}

impl Models {
	pub fn new() -> Self {
		Self::with_options(ModelsOptions::default())
	}

	pub fn with_credentials(credentials: Arc<dyn CredentialStore>) -> Self {
		Self::with_options(ModelsOptions {
			credentials: Some(credentials),
			..ModelsOptions::default()
		})
	}

	pub fn with_auth_context(credentials: Arc<dyn CredentialStore>, auth_context: Arc<dyn AuthContext>) -> Self {
		Self::with_options(ModelsOptions {
			credentials: Some(credentials),
			auth_context: Some(auth_context),
			..ModelsOptions::default()
		})
	}

	pub fn with_options(options: ModelsOptions) -> Self {
		Self {
			providers: IndexMap::new(),
			credentials: options
				.credentials
				.unwrap_or_else(|| Arc::new(InMemoryCredentialStore::new())),
			auth_context: options.auth_context.unwrap_or_else(|| Arc::new(DefaultAuthContext)),
			models_store: options
				.models_store
				.unwrap_or_else(|| Arc::new(InMemoryModelsStore::new())),
			identity: options.identity,
			refresh_generations: Arc::new(Mutex::new(HashMap::new())),
			refresh_controllers: Arc::new(Mutex::new(HashMap::new())),
		}
	}

	pub fn set_auth_context(&mut self, auth_context: Arc<dyn AuthContext>) {
		self.auth_context = auth_context;
	}

	pub fn creds(&self) -> &Arc<dyn CredentialStore> {
		&self.credentials
	}

	pub fn credentials(&self) -> &Arc<dyn CredentialStore> {
		&self.credentials
	}

	pub fn set_provider(&mut self, provider: Arc<dyn Provider>) {
		self.providers.insert(provider.id().to_string(), provider);
	}

	pub fn delete_provider(&mut self, id: &str) {
		self.providers.shift_remove(id);
	}

	pub fn clear_providers(&mut self) {
		self.providers.clear();
	}

	pub fn get_providers(&self) -> Vec<Arc<dyn Provider>> {
		self.providers.values().cloned().collect()
	}

	pub fn get_provider(&self, id: &str) -> Option<Arc<dyn Provider>> {
		self.providers.get(id).cloned()
	}

	pub fn get_models(&self, provider: Option<&str>) -> Vec<Model> {
		match provider {
			Some(provider) => self
				.providers
				.get(provider)
				.map(|provider| provider.get_models())
				.unwrap_or_default(),
			None => self
				.providers
				.values()
				.flat_map(|provider| provider.get_models())
				.collect(),
		}
	}

	pub fn get_all_models(&self, provider: Option<&str>) -> Vec<Model> {
		match provider {
			Some(provider) => self
				.providers
				.get(provider)
				.map(|provider| provider.get_all_models())
				.unwrap_or_default(),
			None => self
				.providers
				.values()
				.flat_map(|provider| provider.get_all_models())
				.collect(),
		}
	}

	pub fn get_models_of_type(&self, model_type: &str, provider: Option<&str>) -> Vec<Model> {
		self.get_all_models(provider)
			.into_iter()
			.filter(|model| is_model_type(model, model_type))
			.collect()
	}

	pub fn get_model(&self, provider: &str, id: &str) -> Option<Model> {
		self.providers
			.get(provider)?
			.get_models()
			.into_iter()
			.find(|model| model.id == id)
	}

	pub fn get_model_of_type(&self, model_type: &str, provider: &str, id: &str) -> Option<Model> {
		self.get_models_of_type(model_type, Some(provider))
			.into_iter()
			.find(|model| model.id == id)
	}

	pub fn get_default_model_id(&self, provider_id: &str) -> Option<String> {
		self.providers
			.get(provider_id)
			.and_then(|provider| provider.get_default_model_id())
	}

	async fn check_provider_auth(
		&self,
		provider: &Arc<dyn Provider>,
		credential: Option<&Credential>,
		cancel: &CancellationToken,
	) -> Result<Option<AuthCheck>, ModelsError> {
		if let Some(Credential::OAuth(_)) = credential {
			return Ok(provider.auth().oauth.as_ref().map(|_| AuthCheck {
				source: Some(String::from("OAuth")),
				credential_type: AuthType::OAuth,
			}));
		}
		let Some(api_key) = provider.auth().api_key.as_ref() else {
			return Ok(None);
		};
		let api_credential = match credential {
			Some(Credential::ApiKey(credential)) => Some(credential),
			_ => None,
		};
		if api_key.has_check() {
			return api_key
				.check(self.auth_context.as_ref(), api_credential, cancel)
				.await
				.map_err(|error| {
					models_error(
						ModelsErrorCode::Auth,
						format!("API key auth check failed for provider {}: {error}", provider.id()),
					)
				});
		}
		let resolution = resolve_provider_auth(
			provider.id(),
			provider.auth(),
			self.credentials.as_ref(),
			self.auth_context.as_ref(),
			None,
		)
		.await
		.map_err(|error| {
			models_error(
				ModelsErrorCode::Auth,
				format!("API key auth failed for provider {}: {error}", provider.id()),
			)
		})?;
		Ok(resolution.map(|resolution| AuthCheck {
			source: resolution.source,
			credential_type: AuthType::ApiKey,
		}))
	}

	pub async fn check_auth(
		&self,
		provider_id: &str,
		options: Option<&crate::auth::types::AuthOperationOptions>,
	) -> Result<Option<AuthCheck>, ModelsError> {
		let Some(provider) = self.providers.get(provider_id).cloned() else {
			return Ok(None);
		};
		let cancel = options.and_then(|options| options.cancel.clone()).unwrap_or_default();
		if cancel.is_cancelled() {
			return Err(models_error(ModelsErrorCode::Auth, "Request was aborted"));
		}
		let credential = self.credentials.read(provider_id).map_err(|error| {
			models_error(
				ModelsErrorCode::Auth,
				format!("Credential store read failed for {provider_id}: {error}"),
			)
		})?;
		self.check_provider_auth(&provider, credential.as_ref(), &cancel).await
	}

	async fn get_authenticated_providers(
		&self,
		provider_id: Option<&str>,
		cancel: &CancellationToken,
	) -> Result<Vec<(Arc<dyn Provider>, Option<Credential>)>, ModelsError> {
		if cancel.is_cancelled() {
			return Err(models_error(ModelsErrorCode::Auth, "Request was aborted"));
		}
		let providers: Vec<Arc<dyn Provider>> = match provider_id {
			Some(id) => self.providers.get(id).cloned().into_iter().collect(),
			None => self.providers.values().cloned().collect(),
		};
		let mut authenticated = Vec::new();
		for provider in providers {
			let credential = self.credentials.read(provider.id()).map_err(|error| {
				models_error(
					ModelsErrorCode::Auth,
					format!("Credential store read failed for {}: {error}", provider.id()),
				)
			})?;
			if self
				.check_provider_auth(&provider, credential.as_ref(), cancel)
				.await?
				.is_some()
			{
				authenticated.push((provider, credential));
			}
		}
		Ok(authenticated)
	}

	pub async fn get_available(
		&self,
		provider_id: Option<&str>,
		options: Option<&crate::auth::types::AuthOperationOptions>,
	) -> Result<Vec<Model>, ModelsError> {
		let cancel = options.and_then(|options| options.cancel.clone()).unwrap_or_default();
		let providers = self.get_authenticated_providers(provider_id, &cancel).await?;
		Ok(providers
			.into_iter()
			.flat_map(|(provider, credential)| {
				let models = provider.get_models();
				provider.filter_models(models, credential.as_ref())
			})
			.collect())
	}

	pub async fn get_all_available(
		&self,
		provider_id: Option<&str>,
		options: Option<&crate::auth::types::AuthOperationOptions>,
	) -> Result<Vec<Model>, ModelsError> {
		let cancel = options.and_then(|options| options.cancel.clone()).unwrap_or_default();
		let providers = self.get_authenticated_providers(provider_id, &cancel).await?;
		Ok(providers
			.into_iter()
			.flat_map(|(provider, credential)| {
				let models = provider.get_all_models();
				provider.filter_all_models(models, credential.as_ref())
			})
			.collect())
	}

	pub async fn get_available_of_type(
		&self,
		model_type: &str,
		provider_id: Option<&str>,
		options: Option<&crate::auth::types::AuthOperationOptions>,
	) -> Result<Vec<Model>, ModelsError> {
		Ok(self
			.get_all_available(provider_id, options)
			.await?
			.into_iter()
			.filter(|model| is_model_type(model, model_type))
			.collect())
	}

	pub async fn get_auth(
		&self,
		provider_id: &str,
		overrides: Option<&AuthResolutionOverrides>,
	) -> Result<Option<AuthResult>, ModelsError> {
		let Some(provider) = self.providers.get(provider_id).cloned() else {
			return Ok(None);
		};
		resolve_provider_auth(
			provider_id,
			provider.auth(),
			self.credentials.as_ref(),
			self.auth_context.as_ref(),
			overrides,
		)
		.await
		.map_err(|error| models_error(ModelsErrorCode::Auth, error.to_string()))
	}

	pub async fn get_auth_for_model(
		&self,
		model: &Model,
		overrides: Option<&AuthResolutionOverrides>,
	) -> Result<Option<AuthResult>, ModelsError> {
		let result = self.get_auth(&model.provider, overrides).await?;
		let Some(mut result) = result else { return Ok(None) };
		if model.headers.is_some() {
			let merged = merge_provider_headers_into_model_headers(result.auth.headers.take(), &model.headers);
			result.auth.headers = merged;
		}
		Ok(Some(result))
	}

	pub async fn login(
		&self,
		provider_id: &str,
		auth_type: AuthType,
		interaction: &dyn AuthInteraction,
		options: Option<&LoginOptions>,
	) -> Result<Credential, ModelsError> {
		let provider = self
			.providers
			.get(provider_id)
			.ok_or_else(|| models_error(ModelsErrorCode::Provider, format!("Unknown provider: {provider_id}")))?;
		let credential = match auth_type {
			AuthType::OAuth => {
				let oauth = provider.auth().oauth.as_ref().ok_or_else(|| {
					models_error(
						ModelsErrorCode::Auth,
						format!("{} does not support oauth login", provider.name()),
					)
				})?;
				Credential::OAuth(
					oauth
						.login(interaction, options.unwrap_or(&LoginOptions::default()))
						.await
						.map_err(|error| models_error(ModelsErrorCode::Auth, error.to_string()))?,
				)
			}
			AuthType::ApiKey => {
				let api_key = provider.auth().api_key.as_ref().ok_or_else(|| {
					models_error(
						ModelsErrorCode::Auth,
						format!("{} does not support api_key login", provider.name()),
					)
				})?;
				if !api_key.has_login() {
					return Err(models_error(
						ModelsErrorCode::Auth,
						format!("{} does not support api_key login", provider.name()),
					));
				}
				Credential::ApiKey(
					api_key
						.login(interaction)
						.await
						.map_err(|error| models_error(ModelsErrorCode::Auth, error.to_string()))?,
				)
			}
		};
		self.credentials
			.modify(provider_id, &mut |_| Ok(Some(credential.clone())))
			.map_err(|error| {
				models_error(
					ModelsErrorCode::Auth,
					format!("Credential store modify failed for {provider_id}: {error}"),
				)
			})?;
		Ok(credential)
	}

	pub async fn logout(
		&self,
		provider_id: &str,
		options: Option<&crate::auth::types::AuthOperationOptions>,
	) -> Result<(), ModelsError> {
		if options
			.and_then(|options| options.cancel.as_ref())
			.is_some_and(|cancel| cancel.is_cancelled())
		{
			return Err(models_error(ModelsErrorCode::Auth, "Request was aborted"));
		}
		self.credentials.delete(provider_id).map_err(|error| {
			models_error(
				ModelsErrorCode::Auth,
				format!("Credential store delete failed for {provider_id}: {error}"),
			)
		})
	}

	fn require_provider(&self, model: &Model) -> Result<Arc<dyn Provider>, ModelsError> {
		self.providers.get(&model.provider).cloned().ok_or_else(|| {
			models_error(
				ModelsErrorCode::Provider,
				format!("Unknown provider: {}", model.provider),
			)
		})
	}

	pub async fn refresh(&self, options: ModelsRefreshOptions) -> ModelsRefreshResult {
		let allow_network = options.allow_network.unwrap_or(true);
		let caller_cancel = options.cancel.clone().unwrap_or_default();
		let mut result = ModelsRefreshResult {
			aborted: caller_cancel.is_cancelled(),
			errors: BTreeMap::new(),
		};
		if result.aborted {
			return result;
		}
		let selected = options
			.providers
			.as_ref()
			.map(|providers| providers.iter().cloned().collect::<HashSet<String>>());
		let refreshable: Vec<Arc<dyn Provider>> = self
			.providers
			.values()
			.filter(|provider| {
				provider.has_refresh_models()
					&& selected
						.as_ref()
						.map(|selected| selected.contains(provider.id()))
						.unwrap_or(true)
			})
			.cloned()
			.collect();
		let mut handles = Vec::new();
		for provider in refreshable {
			let provider_id = provider.id().to_string();
			let generation = next_generation(&self.refresh_generations, &provider_id);
			let controller = CancellationToken::new();
			{
				let mut controllers = self
					.refresh_controllers
					.lock()
					.unwrap_or_else(|poisoned| poisoned.into_inner());
				if let Some(previous) = controllers.insert(provider_id.clone(), controller.clone()) {
					previous.cancel();
				}
			}
			let merged = controller.child_token();
			let caller_watcher = {
				let caller = caller_cancel.clone();
				let merged_clone = merged.clone();
				Some(tokio::spawn(async move {
					caller.cancelled().await;
					merged_clone.cancel();
				}))
			};
			let credentials = self.credentials.clone();
			let auth_context = self.auth_context.clone();
			let models_store = self.models_store.clone();
			let generations = self.refresh_generations.clone();
			let base_url = provider.base_url().map(str::to_string);
			let options_force = options.force;
			let provider_clone = provider.clone();
			let provider_id_in_task = provider_id.clone();
			let handle = tokio::spawn(async move {
				let publish: ModelsPublishFn = {
					let store = models_store.clone();
					let generations = generations.clone();
					let publish_provider = provider_id_in_task.clone();
					let merged = merged.clone();
					Arc::new(move |publication: ModelsPublication| {
						let store = store.clone();
						let generations = generations.clone();
						let publish_provider = publish_provider.clone();
						let merged = merged.clone();
						Box::pin(async move {
							if merged.is_cancelled()
								|| current_generation(&generations, &publish_provider) != generation
							{
								return Ok(false);
							}
							if let Some(persist) = publication.persist {
								let store_options = ModelsStoreOperationOptions {
									cancel: Some(merged.clone()),
								};
								match persist {
									Some(entry) => store
										.write(&publish_provider, entry, &store_options)
										.map_err(|error| models_error(ModelsErrorCode::ModelSource, error))?,
									None => store
										.delete(&publish_provider, &store_options)
										.map_err(|error| models_error(ModelsErrorCode::ModelSource, error))?,
								}
							}
							if merged.is_cancelled()
								|| current_generation(&generations, &publish_provider) != generation
							{
								return Ok(false);
							}
							if let Some(update) = publication.update {
								update();
							}
							Ok(true)
						})
					})
				};
				let operation = async {
					let stored = get_offline_store_read(&provider_id_in_task, &models_store, &merged).await?;
					let mut stored_credential: Option<Credential> = None;
					let mut credential_error: Option<ModelsError> = None;
					match read_refresh_credential(&provider_id_in_task, &credentials) {
						Ok(credential) => stored_credential = credential,
						Err(error) => credential_error = Some(error),
					}
					let offline_context = RefreshModelsContext {
						credential: stored_credential.clone(),
						stored,
						publish: publish.clone(),
						allow_network: false,
						force: None,
						cancel: merged.clone(),
						base_url: base_url.clone(),
					};
					provider_clone.refresh_models(offline_context).await?;
					if let Some(error) = credential_error {
						return Err(error);
					}
					if !allow_network || merged.is_cancelled() {
						return Ok(());
					}
					let credential = match resolve_refresh_credential(
						&provider_clone,
						&provider_id_in_task,
						&credentials,
						&auth_context,
						stored_credential,
						&merged,
					)
					.await
					{
						Ok(Some(credential)) => Some(credential),
						Ok(None) => return Ok(()),
						Err(error) => return Err(error),
					};
					let stored = match get_offline_store_read(&provider_id_in_task, &models_store, &merged).await {
						Ok(stored) => stored,
						Err(error) => return Err(error),
					};
					let network_context = RefreshModelsContext {
						credential,
						stored,
						publish,
						allow_network: true,
						force: options_force,
						cancel: merged.clone(),
						base_url,
					};
					provider_clone.refresh_models(network_context).await?;
					Ok::<(), ModelsError>(())
				};
				let outcome = tokio::select! {
					_ = merged.cancelled() => Ok(()),
					result = operation => result,
				};
				if let Some(watcher) = caller_watcher {
					watcher.abort();
				}
				outcome
			});
			handles.push((provider_id, handle));
		}
		for (provider_id, handle) in handles {
			match handle.await {
				Ok(Ok(())) => {}
				Ok(Err(error)) => {
					if !caller_cancel.is_cancelled() {
						result.errors.insert(provider_id, error);
					}
				}
				Err(_) => {}
			}
		}
		result.aborted = caller_cancel.is_cancelled();
		result
	}

	/// Stream a model through its owning provider.
	pub fn stream(
		&self,
		model: &Model,
		context: Context,
		options: Option<StreamOptions>,
	) -> AssistantMessageEventStream {
		let normalized = normalize_context(&context);
		self.stream_transcript(model, normalized, options)
	}

	pub fn stream_transcript(
		&self,
		model: &Model,
		context: TranscriptContext,
		options: Option<StreamOptions>,
	) -> AssistantMessageEventStream {
		let mut options = options.unwrap_or_default();
		let merged_identity =
			crate::utils::identity::merge_client_identity(&[self.identity.as_ref(), options.identity.as_ref()]);
		options.identity = merged_identity;
		let telemetry = options.telemetry.clone();
		let observer = observe_model_request(model, telemetry.as_deref(), None, false);
		let cancel = options.cancel.clone();
		let requested_model = model.clone();
		let provider = self.providers.get(&model.provider).cloned();
		let credentials = self.credentials.clone();
		let auth_context = self.auth_context.clone();
		lazy_stream_with_observer(
			model,
			move || async move {
				let Some(provider) = provider else {
					return Err(format!("Unknown provider: {}", requested_model.provider));
				};
				if options.cancel.as_ref().is_some_and(CancellationToken::is_cancelled) {
					return Err(String::from("Request was aborted"));
				}
				let provider_id = provider.id().to_string();
				let (request_model, request_options) = resolve_request_auth(
					&provider_id,
					provider.as_ref(),
					credentials,
					auth_context,
					&requested_model,
					options,
				)
				.await
				.map_err(|error| error.to_string())?;
				Ok(provider.stream(&request_model, context, request_options))
			},
			Some(observer),
			cancel,
		)
	}

	pub async fn complete(&self, model: &Model, context: Context, options: Option<StreamOptions>) -> AssistantMessage {
		let mut stream = self.stream(model, context, options);
		while stream.next().await.is_some() {}
		stream.result().await
	}

	pub fn stream_simple(
		&self,
		model: &Model,
		context: Context,
		options: Option<SimpleStreamOptions>,
	) -> AssistantMessageEventStream {
		let normalized = normalize_context(&context);
		let mut options = options.unwrap_or_default();
		let merged_identity =
			crate::utils::identity::merge_client_identity(&[self.identity.as_ref(), options.stream.identity.as_ref()]);
		options.stream.identity = merged_identity;
		let telemetry = options.stream.telemetry.clone();
		let reasoning = options.reasoning.map(thinking_level_label);
		let observer = observe_model_request(model, telemetry.as_deref(), reasoning, false);
		let cancel = options.stream.cancel.clone();
		let requested_model = model.clone();
		let provider = self.providers.get(&model.provider).cloned();
		let credentials = self.credentials.clone();
		let auth_context = self.auth_context.clone();
		lazy_stream_with_observer(
			model,
			move || async move {
				let Some(provider) = provider else {
					return Err(format!("Unknown provider: {}", requested_model.provider));
				};
				if options
					.stream
					.cancel
					.as_ref()
					.is_some_and(CancellationToken::is_cancelled)
				{
					return Err(String::from("Request was aborted"));
				}
				let provider_id = provider.id().to_string();
				let mut simple = options;
				let stream_options = std::mem::take(&mut simple.stream);
				let (request_model, request_options) = resolve_request_auth(
					&provider_id,
					provider.as_ref(),
					credentials,
					auth_context,
					&requested_model,
					stream_options,
				)
				.await
				.map_err(|error| error.to_string())?;
				simple.stream = request_options;
				Ok(provider.stream_simple(&request_model, normalized, simple))
			},
			Some(observer),
			cancel,
		)
	}

	pub async fn complete_simple(
		&self,
		model: &Model,
		context: Context,
		options: Option<SimpleStreamOptions>,
	) -> AssistantMessage {
		let mut stream = self.stream_simple(model, context, options);
		while stream.next().await.is_some() {}
		stream.result().await
	}

	pub fn stream_deferred(
		&self,
		model: &Model,
		handle: DeferredHandle,
		options: Option<DeferredFetchOptions>,
	) -> AssistantMessageEventStream {
		let options = options.unwrap_or_default();
		let telemetry = options.stream.telemetry.clone();
		let observer = observe_model_request(model, telemetry.as_deref(), None, true);
		let cancel = options.stream.cancel.clone();
		let requested_model = model.clone();
		let provider = self.providers.get(&model.provider).cloned();
		let credentials = self.credentials.clone();
		let auth_context = self.auth_context.clone();
		lazy_stream_with_observer(
			model,
			move || async move {
				let Some(provider) = provider else {
					return Err(format!("Unknown provider: {}", requested_model.provider));
				};
				let provider_id = provider.id().to_string();
				let stream_options = options.stream.clone();
				let stream_cancel = stream_options.cancel.clone();
				let (request_model, api_key, env, headers) = resolve_aux_auth(
					&provider_id,
					provider.as_ref(),
					credentials,
					auth_context,
					&requested_model,
					stream_options.api_key.clone(),
					stream_options.env.clone(),
					stream_options.headers.clone(),
					stream_options.session_id.as_deref(),
					stream_cancel,
				)
				.await
				.map_err(|error| error.to_string())?;
				let mut request_options = options;
				request_options.stream.api_key = stream_options.api_key.or(api_key);
				request_options.stream.env = env;
				request_options.stream.headers = headers;
				request_options.stream.apply_header_transform().await?;
				let Some(inner) = provider.fetch_deferred(&request_model, &handle, request_options) else {
					return Err(format!(
						"Provider {} does not support deferred responses",
						provider.id()
					));
				};
				Ok(inner)
			},
			Some(observer),
			cancel,
		)
	}

	pub async fn fetch_deferred(
		&self,
		model: &Model,
		handle: DeferredHandle,
		options: Option<DeferredFetchOptions>,
	) -> AssistantMessage {
		let mut stream = self.stream_deferred(model, handle, options);
		while stream.next().await.is_some() {}
		stream.result().await
	}

	pub async fn cancel_deferred(
		&self,
		model: &Model,
		handle: DeferredHandle,
		options: Option<StreamOptions>,
	) -> Result<(), ModelsError> {
		let provider = self.require_provider(model)?;
		if !provider.has_fetch_deferred() {
			return Err(models_error(
				ModelsErrorCode::Provider,
				format!("Provider {} does not support deferred responses", model.provider),
			));
		}
		let options = options.unwrap_or_default();
		let provider_id = provider.id().to_string();
		let (request_model, api_key, env, headers) = resolve_aux_auth(
			&provider_id,
			provider.as_ref(),
			self.credentials.clone(),
			self.auth_context.clone(),
			model,
			options.api_key.clone(),
			options.env.clone(),
			options.headers.clone(),
			options.session_id.as_deref(),
			options.cancel.clone(),
		)
		.await
		.map_err(|error| models_error(ModelsErrorCode::Auth, error.to_string()))?;
		let mut request_options = options;
		request_options.api_key = request_options.api_key.or(api_key);
		request_options.env = env;
		request_options.headers = headers;
		request_options
			.apply_header_transform()
			.await
			.map_err(|error| models_error(ModelsErrorCode::Provider, error))?;
		provider.cancel_deferred(&request_model, &handle, request_options).await
	}

	pub async fn generate_images(
		&self,
		model: &Model,
		context: &ImagesContext,
		options: Option<ImagesOptions>,
	) -> AssistantImages {
		let cancel = options
			.as_ref()
			.and_then(|options| options.cancel.clone())
			.unwrap_or_default();
		let aborted = cancel.is_cancelled();
		let run = async {
			if get_model_type(model) != "image" {
				return Err(format!("Model {}/{} is not an image model", model.provider, model.id));
			}
			let provider = self.require_provider(model).map_err(|error| error.message.clone())?;
			if !provider.supports_generate_images() {
				return Err(format!("Provider {} does not support image generation", model.provider));
			}
			let mut request_options = options.unwrap_or_default();
			let session_id = request_options.session_id.clone();
			let (request_model, api_key, env, headers) = resolve_aux_auth(
				provider.id(),
				provider.as_ref(),
				self.credentials.clone(),
				self.auth_context.clone(),
				model,
				request_options.api_key.clone(),
				request_options.env.clone(),
				request_options.headers.clone(),
				session_id.as_deref(),
				Some(cancel.clone()),
			)
			.await
			.map_err(|error| error.to_string())?;
			request_options.api_key = request_options.api_key.or(api_key);
			request_options.env = env;
			request_options.headers = headers;
			request_options
				.apply_header_transform()
				.await
				.map_err(|error| error.to_string())?;
			Ok::<AssistantImages, String>(
				provider
					.generate_images(&request_model, context, Some(&request_options))
					.await,
			)
		};
		match run.await {
			Ok(result) => result,
			Err(message) => image_error_result(model, message, aborted),
		}
	}

	pub async fn classify(
		&self,
		model: &Model,
		context: &ClassifierContext,
		options: Option<ClassifierOptions>,
	) -> ClassifierResult {
		let cancel = options
			.as_ref()
			.and_then(|options| options.cancel.clone())
			.unwrap_or_default();
		let aborted = cancel.is_cancelled();
		let run = async {
			if get_model_type(model) != "classifier" {
				return Err(format!(
					"Model {}/{} is not a classifier model",
					model.provider, model.id
				));
			}
			if context.images.as_deref().is_some_and(|images| !images.is_empty()) && !model.supports_images() {
				return Err(format!(
					"Model {}/{} does not accept image input",
					model.provider, model.id
				));
			}
			let provider = self.require_provider(model).map_err(|error| error.message.clone())?;
			if !provider.supports_classify() {
				return Err(format!("Provider {} does not support classification", model.provider));
			}
			let mut request_options = options.unwrap_or_default();
			let session_id = request_options.session_id.clone();
			let (request_model, api_key, env, headers) = resolve_aux_auth(
				provider.id(),
				provider.as_ref(),
				self.credentials.clone(),
				self.auth_context.clone(),
				model,
				request_options.api_key.clone(),
				request_options.env.clone(),
				request_options.headers.clone(),
				session_id.as_deref(),
				Some(cancel.clone()),
			)
			.await
			.map_err(|error| error.to_string())?;
			request_options.api_key = request_options.api_key.or(api_key);
			request_options.env = env;
			request_options.headers = headers;
			request_options
				.apply_header_transform()
				.await
				.map_err(|error| error.to_string())?;
			Ok::<ClassifierResult, String>(provider.classify(&request_model, context, Some(&request_options)).await)
		};
		match run.await {
			Ok(result) => result,
			Err(message) => classifier_error_result(model, message, aborted),
		}
	}
}

pub fn create_models(options: ModelsOptions) -> Models {
	Models::with_options(options)
}

async fn get_offline_store_read(
	provider_id: &str,
	store: &Arc<dyn ModelsStore>,
	cancel: &CancellationToken,
) -> Result<Option<ModelsStoreEntry>, ModelsError> {
	store
		.read(
			provider_id,
			&ModelsStoreOperationOptions {
				cancel: Some(cancel.clone()),
			},
		)
		.map_err(|error| models_error(ModelsErrorCode::ModelSource, error))
}

fn read_refresh_credential(
	provider_id: &str,
	credentials: &Arc<dyn CredentialStore>,
) -> Result<Option<Credential>, ModelsError> {
	credentials.read(provider_id).map_err(|error| {
		models_error(
			ModelsErrorCode::Auth,
			format!("Credential store read failed for {provider_id}: {error}"),
		)
	})
}

async fn resolve_refresh_credential(
	provider: &Arc<dyn Provider>,
	provider_id: &str,
	credentials: &Arc<dyn CredentialStore>,
	auth_context: &Arc<dyn AuthContext>,
	stored: Option<Credential>,
	cancel: &CancellationToken,
) -> Result<Option<Credential>, ModelsError> {
	if let Some(Credential::OAuth(stored_credential)) = stored {
		let Some(oauth) = provider.auth().oauth.as_ref() else {
			return Ok(None);
		};
		if (crate::utils::diagnostics::now_ms() as f64) < stored_credential.expires {
			return Ok(Some(Credential::OAuth(stored_credential)));
		}
		let needs_refresh = |credential: &crate::auth::types::OAuthCredential| {
			(crate::utils::diagnostics::now_ms() as f64) >= credential.expires
		};
		let credential = crate::auth::resolve::refresh_stored_oauth_credential(
			credentials.as_ref(),
			provider_id,
			oauth.as_ref(),
			needs_refresh,
			cancel,
		)
		.await
		.map_err(|error| models_error(ModelsErrorCode::Auth, error.to_string()))?;
		return Ok(credential.map(Credential::OAuth));
	}
	let Some(api_key) = provider.auth().api_key.as_ref() else {
		return Ok(None);
	};
	let api_credential = match stored {
		Some(Credential::ApiKey(credential)) => Some(credential),
		_ => None,
	};
	let resolution = api_key
		.resolve(auth_context.as_ref(), api_credential.as_ref(), cancel)
		.await
		.map_err(|error| models_error(ModelsErrorCode::Auth, error.to_string()))?;
	let Some(resolution) = resolution else {
		return Ok(None);
	};
	Ok(Some(Credential::ApiKey(crate::auth::types::ApiKeyCredential {
		key: resolution.auth.api_key,
		env: resolution.env,
	})))
}

/// A stream that reports one terminal error, used when no provider can serve the request.
pub fn error_stream(model: &Model, message: String) -> AssistantMessageEventStream {
	let (mut sender, stream) = create_assistant_message_event_stream();
	let error = AssistantMessage {
		content: Vec::new(),
		api: model.api.clone(),
		provider: model.provider.clone(),
		model: model.id.clone(),
		usage: Usage::zero(),
		stop_reason: StopReason::Error,
		error_message: Some(message),
		timestamp: now_ms(),
		..AssistantMessage::default()
	};
	sender.push(AssistantMessageEvent::Error {
		reason: ErrorReason::Error,
		error: error.clone(),
	});
	sender.end(Some(error));
	stream
}

/// Messages a stream produced, for tests and simple callers.
pub async fn collect_events(mut stream: AssistantMessageEventStream) -> (Vec<AssistantMessageEvent>, AssistantMessage) {
	let mut events = Vec::new();
	while let Some(event) = stream.next().await {
		events.push(event);
	}
	(events, stream.result().await)
}

/// Build a successful terminal event for a message.
pub fn done_event(message: AssistantMessage) -> AssistantMessageEvent {
	let reason = match message.stop_reason {
		StopReason::Stop => DoneReason::Stop,
		StopReason::Length => DoneReason::Length,
		StopReason::ToolUse => DoneReason::ToolUse,
		StopReason::Deferred => DoneReason::Deferred,
		_ => DoneReason::Stop,
	};
	AssistantMessageEvent::Done { reason, message }
}

/// All messages of a transcript that are chat models.
pub fn chat_messages(messages: &[Message]) -> Vec<&Message> {
	messages.iter().collect()
}

/// Provider id helper.
pub fn provider_id(model: &Model) -> &ProviderId {
	&model.provider
}

/// API id helper.
pub fn api(model: &Model) -> &Api {
	&model.api
}
