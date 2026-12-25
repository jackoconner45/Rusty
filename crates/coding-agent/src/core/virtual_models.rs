//! Port of `packages/coding-agent/src/core/virtual-models.ts`.

use std::collections::HashSet;
use std::sync::Arc;

use async_trait::async_trait;
use futures::future::BoxFuture;
use rusty_ai::api::lazy::lazy_stream;
use rusty_ai::auth::types::AuthResult;
use rusty_ai::auth::{ApiKeyAuth, ApiKeyCredential, AuthContext, AuthError, ModelAuth, ProviderAuth};
use rusty_ai::model_schema::{ModelInputModality, ModelThinkingLevel, ThinkingLevelMap};
use rusty_ai::models::{Provider, RefreshModelsContext, classifier_error_result, image_error_result, is_model_type};
use rusty_ai::types::{
	AssistantImages, AssistantMessage, ClassifierContext, ClassifierOptions, ClassifierResult, DeferredFetchOptions,
	DeferredHandle, ImagesContext, ImagesOptions, Message, Model, ProviderHeaders, SimpleStreamOptions, StopReason,
	StreamOptions, TranscriptContext,
};
use rusty_ai::utils::event_stream::AssistantMessageEventStream;
use rusty_ai::utils::models_error::{ModelsError, ModelsErrorCode};
use serde_json::Value;
use tokio_util::sync::CancellationToken;

use crate::core::compaction::AgentMessage;
use crate::core::session_manager::SessionEntry;

pub const VIRTUAL_MODEL_API: &str = "pi-virtual";
pub const VIRTUAL_MODEL_STATE_ENTRY: &str = "pi.virtual-model-state";

const THINKING_LEVELS: [ModelThinkingLevel; 7] = [
	ModelThinkingLevel::Off,
	ModelThinkingLevel::Minimal,
	ModelThinkingLevel::Low,
	ModelThinkingLevel::Medium,
	ModelThinkingLevel::High,
	ModelThinkingLevel::Xhigh,
	ModelThinkingLevel::Max,
];

#[derive(Debug, Clone, PartialEq)]
pub struct VirtualModelStateData {
	pub provider: String,
	pub model_id: String,
	pub state: Value,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ModelRouteReason {
	User,
	Continuation,
	Retry,
	Direct,
}

impl ModelRouteReason {
	pub fn as_str(self) -> &'static str {
		match self {
			ModelRouteReason::User => "user",
			ModelRouteReason::Continuation => "continuation",
			ModelRouteReason::Retry => "retry",
			ModelRouteReason::Direct => "direct",
		}
	}
}

#[derive(Debug, Clone, PartialEq)]
pub struct PreviousResponse {
	pub model: Model,
	pub thinking_level: Option<ModelThinkingLevel>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct FailedRequest {
	pub model: Model,
	pub thinking_level: Option<ModelThinkingLevel>,
	pub message: AssistantMessage,
}

#[derive(Debug, Clone)]
pub struct ModelRouteRequest {
	pub model: Model,
	pub thinking_level: ModelThinkingLevel,
	pub reason: ModelRouteReason,
	pub previous: Option<PreviousResponse>,
	pub failed: Option<FailedRequest>,
	pub state: Option<Value>,
	pub messages: Vec<Message>,
	pub signal: Option<CancellationToken>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct ModelRoute {
	pub model: Model,
	pub thinking_level: ModelThinkingLevel,
	pub state: Option<Value>,
}

pub type VirtualModelRouteFn = Arc<dyn Fn(ModelRouteRequest) -> BoxFuture<'static, ModelRoute> + Send + Sync>;

#[derive(Clone)]
pub struct VirtualModelDefinition {
	pub provider: String,
	pub id: String,
	pub name: String,
	pub thinking_levels: Option<Vec<ModelThinkingLevel>>,
	pub context_window: Option<f64>,
	pub max_tokens: Option<f64>,
	pub input: Option<Vec<ModelInputModality>>,
	pub route: VirtualModelRouteFn,
}

/// Whether a model selection names a virtual model.
pub fn is_virtual_model(model: &Model) -> bool {
	model.api == VIRTUAL_MODEL_API
}

pub fn is_virtual_api(api: &str) -> bool {
	api == VIRTUAL_MODEL_API
}

/// Latest successful assistant response, skipping failed or aborted requests.
pub fn find_latest_response(messages: &[AgentMessage]) -> Option<AssistantMessage> {
	for message in messages.iter().rev() {
		let Some(assistant) = message.as_assistant() else {
			continue;
		};
		if assistant.stop_reason != StopReason::Error && assistant.stop_reason != StopReason::Aborted {
			return Some(assistant.clone());
		}
	}
	None
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BranchSelection {
	pub provider: String,
	pub model_id: String,
}

fn entry_str<'a>(entry: &'a SessionEntry, key: &str) -> Option<&'a str> {
	entry.get(key).and_then(Value::as_str)
}

fn find_last_model_change(branch: &[SessionEntry], before: usize) -> Option<BranchSelection> {
	for entry in branch[..before].iter().rev() {
		if entry_str(entry, "type") == Some("model_change") {
			return Some(BranchSelection {
				provider: entry_str(entry, "provider").unwrap_or("").to_string(),
				model_id: entry_str(entry, "modelId").unwrap_or("").to_string(),
			});
		}
	}
	None
}

/// Model selection recorded by a session branch, including a held virtual `model_change`.
pub fn get_branch_selection(
	branch: &[SessionEntry],
	get_model: impl Fn(&str, &str) -> Option<Model>,
) -> Option<BranchSelection> {
	for index in (0..branch.len()).rev() {
		let entry = &branch[index];
		if entry_str(entry, "type") == Some("model_change") {
			return Some(BranchSelection {
				provider: entry_str(entry, "provider").unwrap_or("").to_string(),
				model_id: entry_str(entry, "modelId").unwrap_or("").to_string(),
			});
		}
		if entry_str(entry, "type") != Some("message") {
			continue;
		}
		let Some(message) = entry.get("message").and_then(Value::as_object) else {
			continue;
		};
		if message.get("role").and_then(Value::as_str) != Some("assistant") {
			continue;
		}
		if message.get("api").and_then(Value::as_str).is_some_and(is_virtual_api) {
			continue;
		}
		let response = BranchSelection {
			provider: message
				.get("provider")
				.and_then(Value::as_str)
				.unwrap_or("")
				.to_string(),
			model_id: message.get("model").and_then(Value::as_str).unwrap_or("").to_string(),
		};
		let change = find_last_model_change(branch, index);
		if let Some(change) = &change
			&& let Some(model) = get_model(&change.provider, &change.model_id)
			&& is_virtual_model(&model)
		{
			return Some(change.clone());
		}
		return Some(response);
	}
	None
}

/// Latest router state a session branch stores for a virtual model.
pub fn get_virtual_model_state(branch: &[SessionEntry], provider: &str, model_id: &str) -> Option<Value> {
	for entry in branch.iter().rev() {
		if entry_str(entry, "type") != Some("custom")
			|| entry_str(entry, "customType") != Some(VIRTUAL_MODEL_STATE_ENTRY)
		{
			continue;
		}
		let Some(data) = entry.get("data").and_then(Value::as_object) else {
			continue;
		};
		if data.get("provider").and_then(Value::as_str) == Some(provider)
			&& data.get("modelId").and_then(Value::as_str) == Some(model_id)
		{
			return data.get("state").cloned();
		}
	}
	None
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

/// Build the catalog entry of a virtual model.
pub fn create_virtual_model(definition: &VirtualModelDefinition) -> Model {
	let levels = definition
		.thinking_levels
		.clone()
		.unwrap_or_else(|| vec![ModelThinkingLevel::Off]);
	let mut thinking_level_map = ThinkingLevelMap::default();
	for level in THINKING_LEVELS {
		let value = if levels.contains(&level) {
			Some(Some(thinking_level_name(level).to_string()))
		} else {
			Some(None)
		};
		match level {
			ModelThinkingLevel::Off => thinking_level_map.off = value,
			ModelThinkingLevel::Minimal => thinking_level_map.minimal = value,
			ModelThinkingLevel::Low => thinking_level_map.low = value,
			ModelThinkingLevel::Medium => thinking_level_map.medium = value,
			ModelThinkingLevel::High => thinking_level_map.high = value,
			ModelThinkingLevel::Xhigh => thinking_level_map.xhigh = value,
			ModelThinkingLevel::Max => thinking_level_map.max = value,
		}
	}
	Model {
		id: definition.id.clone(),
		name: definition.name.clone(),
		api: VIRTUAL_MODEL_API.to_string(),
		provider: definition.provider.clone(),
		base_url: String::new(),
		reasoning: levels.iter().any(|level| *level != ModelThinkingLevel::Off),
		thinking_level_map: Some(thinking_level_map),
		input: definition
			.input
			.clone()
			.unwrap_or_else(|| vec![ModelInputModality::Text, ModelInputModality::Image]),
		context_window: definition.context_window.unwrap_or(0.0),
		max_tokens: definition.max_tokens.unwrap_or(0.0),
		..Model::default()
	}
}

fn unrouted_stream(model: &Model) -> AssistantMessageEventStream {
	let message = format!(
		"Virtual model {}/{} must be routed before streaming",
		model.provider, model.id
	);
	lazy_stream(
		model,
		move || async move { Err::<AssistantMessageEventStream, String>(message) },
		None,
	)
}

struct VirtualModelApiKeyAuth;

#[async_trait]
impl ApiKeyAuth for VirtualModelApiKeyAuth {
	fn name(&self) -> &str {
		"Virtual model"
	}

	async fn resolve(
		&self,
		_ctx: &dyn AuthContext,
		_credential: Option<&ApiKeyCredential>,
		cancel: &CancellationToken,
	) -> Result<Option<AuthResult>, AuthError> {
		if cancel.is_cancelled() {
			return Err(AuthError::Aborted);
		}
		Ok(Some(AuthResult {
			auth: ModelAuth::default(),
			env: None,
			source: Some("virtual".to_string()),
		}))
	}
}

fn virtual_provider_auth() -> ProviderAuth {
	ProviderAuth {
		api_key: Some(Arc::new(VirtualModelApiKeyAuth)),
		oauth: None,
	}
}

struct VirtualModelsProvider {
	id: String,
	name: String,
	base_url: Option<String>,
	headers: Option<ProviderHeaders>,
	auth: ProviderAuth,
	virtual_models: Vec<Model>,
	inner: Option<Arc<dyn Provider>>,
}

impl VirtualModelsProvider {
	fn new(provider_id: &str, provider: Option<Arc<dyn Provider>>, virtual_models: Vec<Model>) -> Self {
		match provider {
			Some(inner) => Self {
				id: inner.id().to_string(),
				name: inner.name().to_string(),
				base_url: inner.base_url().map(str::to_string),
				headers: inner.headers().cloned(),
				auth: inner.auth().clone(),
				virtual_models,
				inner: Some(inner),
			},
			None => Self {
				id: provider_id.to_string(),
				name: provider_id.to_string(),
				base_url: None,
				headers: None,
				auth: virtual_provider_auth(),
				virtual_models,
				inner: None,
			},
		}
	}

	fn physical(&self, models: Vec<Model>) -> Vec<Model> {
		let ids: HashSet<&str> = self.virtual_models.iter().map(|model| model.id.as_str()).collect();
		models
			.into_iter()
			.filter(|model| {
				!is_virtual_model(model) && !(is_model_type(model, "chat") && ids.contains(model.id.as_str()))
			})
			.collect()
	}

	fn virtual_from(models: Vec<Model>) -> Vec<Model> {
		models.into_iter().filter(is_virtual_model).collect()
	}
}

#[async_trait]
impl Provider for VirtualModelsProvider {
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
		let mut models = self
			.inner
			.as_ref()
			.map(|inner| self.physical(inner.get_models()))
			.unwrap_or_default();
		models.extend(self.virtual_models.clone());
		models
	}
	fn get_all_models(&self) -> Vec<Model> {
		let mut models = self
			.inner
			.as_ref()
			.map(|inner| self.physical(inner.get_all_models()))
			.unwrap_or_default();
		models.extend(self.virtual_models.clone());
		models
	}
	fn get_default_model_id(&self) -> Option<String> {
		self.inner.as_ref().and_then(|inner| inner.get_default_model_id())
	}
	fn chat_apis(&self) -> Vec<String> {
		self.inner.as_ref().map(|inner| inner.chat_apis()).unwrap_or_default()
	}
	fn image_apis(&self) -> Vec<String> {
		self.inner.as_ref().map(|inner| inner.image_apis()).unwrap_or_default()
	}
	fn classifier_apis(&self) -> Vec<String> {
		self.inner
			.as_ref()
			.map(|inner| inner.classifier_apis())
			.unwrap_or_default()
	}
	fn filter_models(&self, models: Vec<Model>, credential: Option<&rusty_ai::auth::Credential>) -> Vec<Model> {
		let real = self.physical(models.clone());
		let mut filtered = match &self.inner {
			Some(inner) => inner.filter_models(real, credential),
			None => real,
		};
		filtered.extend(Self::virtual_from(models));
		filtered
	}
	fn filter_all_models(&self, models: Vec<Model>, credential: Option<&rusty_ai::auth::Credential>) -> Vec<Model> {
		match &self.inner {
			Some(inner) => {
				let real = self.physical(models.clone());
				let mut filtered = inner.filter_all_models(real, credential);
				filtered.extend(Self::virtual_from(models));
				filtered
			}
			None => Self::virtual_from(models),
		}
	}
	fn has_refresh_models(&self) -> bool {
		self.inner.as_ref().is_some_and(|inner| inner.has_refresh_models())
	}
	async fn refresh_models(&self, context: RefreshModelsContext) -> Result<(), ModelsError> {
		match &self.inner {
			Some(inner) => inner.refresh_models(context).await,
			None => Ok(()),
		}
	}
	fn stream(&self, model: &Model, context: TranscriptContext, options: StreamOptions) -> AssistantMessageEventStream {
		if is_virtual_model(model) {
			return unrouted_stream(model);
		}
		match &self.inner {
			Some(inner) => inner.stream(model, context, options),
			None => unrouted_stream(model),
		}
	}
	fn stream_simple(
		&self,
		model: &Model,
		context: TranscriptContext,
		options: SimpleStreamOptions,
	) -> AssistantMessageEventStream {
		if is_virtual_model(model) {
			return unrouted_stream(model);
		}
		match &self.inner {
			Some(inner) => inner.stream_simple(model, context, options),
			None => unrouted_stream(model),
		}
	}
	fn has_fetch_deferred(&self) -> bool {
		self.inner.as_ref().is_some_and(|inner| inner.has_fetch_deferred())
	}
	fn fetch_deferred(
		&self,
		model: &Model,
		handle: &DeferredHandle,
		options: DeferredFetchOptions,
	) -> Option<AssistantMessageEventStream> {
		self.inner
			.as_ref()
			.and_then(|inner| inner.fetch_deferred(model, handle, options))
	}
	async fn cancel_deferred(
		&self,
		model: &Model,
		handle: &DeferredHandle,
		options: StreamOptions,
	) -> Result<(), ModelsError> {
		match &self.inner {
			Some(inner) => inner.cancel_deferred(model, handle, options).await,
			None => Err(ModelsError::new(
				ModelsErrorCode::Provider,
				format!("Provider {} does not support deferred responses", self.id),
				None,
			)),
		}
	}
	fn supports_generate_images(&self) -> bool {
		self.inner
			.as_ref()
			.is_some_and(|inner| inner.supports_generate_images())
	}
	async fn generate_images(
		&self,
		model: &Model,
		context: &ImagesContext,
		options: Option<&ImagesOptions>,
	) -> AssistantImages {
		match &self.inner {
			Some(inner) => inner.generate_images(model, context, options).await,
			None => image_error_result(
				model,
				format!("Provider {} does not support image generation", self.id),
				false,
			),
		}
	}
	fn supports_classify(&self) -> bool {
		self.inner.as_ref().is_some_and(|inner| inner.supports_classify())
	}
	async fn classify(
		&self,
		model: &Model,
		context: &ClassifierContext,
		options: Option<&ClassifierOptions>,
	) -> ClassifierResult {
		match &self.inner {
			Some(inner) => inner.classify(model, context, options).await,
			None => classifier_error_result(
				model,
				format!("Provider {} does not support classification", self.id),
				false,
			),
		}
	}
}

/// Add virtual models to a provider catalog, hiding physical chat models with the same id.
pub fn with_virtual_models(
	provider_id: &str,
	provider: Option<Arc<dyn Provider>>,
	virtual_models: Vec<Model>,
) -> Arc<dyn Provider> {
	Arc::new(VirtualModelsProvider::new(provider_id, provider, virtual_models))
}

#[cfg(test)]
mod tests {
	use super::*;
	use serde_json::json;

	fn definition<'a>(provider: &'a str, id: &'a str) -> VirtualModelDefinition {
		VirtualModelDefinition {
			provider: provider.to_string(),
			id: id.to_string(),
			name: "Auto".into(),
			thinking_levels: Some(vec![ModelThinkingLevel::Low, ModelThinkingLevel::High]),
			context_window: Some(100_000.0),
			max_tokens: Some(4096.0),
			input: None,
			route: Arc::new(|_| Box::pin(async { unreachable!() })),
		}
	}

	fn session_entry(value: Value) -> SessionEntry {
		value.as_object().unwrap().clone()
	}

	#[test]
	fn creates_virtual_model_metadata_and_thinking_map() {
		let virtual_model = create_virtual_model(&definition("router", "auto"));
		assert_eq!(virtual_model.api, VIRTUAL_MODEL_API);
		assert_eq!(virtual_model.provider, "router");
		assert_eq!(virtual_model.id, "auto");
		assert!(virtual_model.reasoning);
		assert_eq!(
			virtual_model.input,
			vec![ModelInputModality::Text, ModelInputModality::Image]
		);
		assert_eq!(virtual_model.context_window, 100_000.0);
		let map = virtual_model.thinking_level_map.unwrap();
		assert_eq!(map.get(ModelThinkingLevel::Low), Some(Some("low")));
		assert_eq!(map.get(ModelThinkingLevel::High), Some(Some("high")));
		assert_eq!(map.get(ModelThinkingLevel::Medium), Some(None));
	}

	#[test]
	fn finds_latest_successful_response_and_branch_selection() {
		let messages = vec![
			AgentMessage::Assistant(AssistantMessage {
				provider: "faux".into(),
				model: "small".into(),
				stop_reason: StopReason::Stop,
				..AssistantMessage::default()
			}),
			AgentMessage::Assistant(AssistantMessage {
				provider: "faux".into(),
				model: "large".into(),
				stop_reason: StopReason::Error,
				..AssistantMessage::default()
			}),
		];
		assert_eq!(find_latest_response(&messages).unwrap().model, "small");

		let physical = vec![
			session_entry(json!({"type": "model_change", "provider": "faux", "modelId": "small"})),
			session_entry(json!({"type": "message", "message": {
				"role": "assistant", "provider": "faux", "model": "large", "api": "openai-completions"
			}})),
		];
		let lookups = std::cell::RefCell::new(Vec::new());
		let selection = get_branch_selection(&physical, |provider, id| {
			lookups.borrow_mut().push(format!("{provider}/{id}"));
			None
		})
		.unwrap();
		assert_eq!(selection.provider, "faux");
		assert_eq!(selection.model_id, "large");
		assert_eq!(lookups.into_inner(), vec!["faux/small".to_string()]);

		let virtual_model = create_virtual_model(&definition("router", "auto"));
		let routed = vec![
			session_entry(json!({"type": "model_change", "provider": "router", "modelId": "auto"})),
			session_entry(json!({"type": "message", "message": {
				"role": "assistant", "provider": "faux", "model": "large", "api": "openai-completions"
			}})),
		];
		let selection = get_branch_selection(&routed, |provider, id| {
			(provider == "router" && id == "auto").then(|| virtual_model.clone())
		})
		.unwrap();
		assert_eq!(selection.provider, "router");
		assert_eq!(selection.model_id, "auto");
	}

	#[test]
	fn reads_virtual_model_state_from_custom_entries() {
		let branch = vec![
			session_entry(json!({
				"type": "custom",
				"customType": VIRTUAL_MODEL_STATE_ENTRY,
				"data": { "provider": "router", "modelId": "auto", "state": { "step": 1 } }
			})),
			session_entry(json!({
				"type": "custom",
				"customType": VIRTUAL_MODEL_STATE_ENTRY,
				"data": { "provider": "router", "modelId": "other", "state": { "step": 2 } }
			})),
		];
		assert_eq!(
			get_virtual_model_state(&branch, "router", "auto"),
			Some(json!({ "step": 1 }))
		);
		assert_eq!(get_virtual_model_state(&branch, "router", "missing"), None);
	}

	#[test]
	fn wraps_provider_with_virtual_models_and_keyless_auth() {
		let virtual_model = create_virtual_model(&definition("router", "auto"));
		let provider = VirtualModelsProvider::new("router", None, vec![virtual_model.clone()]);
		assert_eq!(provider.get_models(), vec![virtual_model]);
		assert!(provider.auth().api_key.is_some());
		assert_eq!(provider.auth().api_key.as_ref().unwrap().name(), "Virtual model");
	}
}
