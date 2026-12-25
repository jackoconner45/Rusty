//! Synchronous compatibility facade for extensions.
//!
//! Ported from the TypeScript `ModelRegistry` in the coding-agent core.

use std::sync::Arc;

use rusty_ai::auth::types::AuthResult;
use rusty_ai::models::{ModelsRefreshOptions, ModelsRefreshResult, Provider};
use rusty_ai::types::{
	AssistantImages, AssistantMessage, ClassifierContext, ClassifierOptions, ClassifierResult, Context, ImagesContext,
	ImagesOptions, Model, ProviderEnv, ProviderHeaders, SimpleStreamOptions, StreamOptions,
};
use rusty_ai::utils::event_stream::AssistantMessageEventStream;

use crate::core::model_runtime::ModelRuntime;
use crate::core::provider_composer::AuthStatus;
pub use crate::core::provider_composer::{ProviderConfigInput, clear_api_key_cache};
use crate::core::virtual_models::VirtualModelDefinition;

#[derive(Clone, Debug, PartialEq)]
pub enum ResolvedRequestAuth {
	Ok {
		api_key: Option<String>,
		headers: Option<ProviderHeaders>,
		base_url: Option<String>,
		env: Option<ProviderEnv>,
	},
	Error {
		error: String,
	},
}

#[derive(Clone)]
pub struct ModelRegistry {
	runtime: ModelRuntime,
}

impl ModelRegistry {
	pub fn new(runtime: ModelRuntime) -> Self {
		Self { runtime }
	}

	pub async fn refresh(&self, options: ModelsRefreshOptions) -> ModelsRefreshResult {
		self.runtime.refresh(options).await
	}

	pub fn get_error(&self) -> Option<String> {
		self.runtime.get_error()
	}

	pub fn get_all(&self) -> Vec<Model> {
		self.runtime.get_models(None)
	}

	pub fn get_available(&self) -> Vec<Model> {
		self.runtime.get_available_snapshot()
	}

	pub fn find(&self, provider: &str, model_id: &str) -> Option<Model> {
		self.runtime.get_model(provider, model_id)
	}

	pub fn find_of_type(&self, model_type: &str, provider: &str, model_id: &str) -> Option<Model> {
		self.runtime.get_model_of_type(model_type, provider, model_id)
	}

	pub fn has_configured_auth(&self, model: &Model) -> bool {
		self.runtime.has_configured_auth(&model.provider)
	}

	pub async fn get_api_key_and_headers(&self, model: &Model) -> ResolvedRequestAuth {
		match self.runtime.get_auth_for_model(model, None).await {
			Ok(Some(resolution)) => ResolvedRequestAuth::Ok {
				api_key: resolution.auth.api_key,
				headers: resolution.auth.headers,
				base_url: resolution.auth.base_url,
				env: resolution.env,
			},
			Ok(None) => match self.runtime.get_compatibility_request_config(model) {
				Ok(compatibility) => {
					if compatibility.auth_header {
						ResolvedRequestAuth::Error {
							error: format!("No API key found for \"{}\"", model.provider),
						}
					} else {
						ResolvedRequestAuth::Ok {
							api_key: None,
							headers: compatibility.headers,
							base_url: None,
							env: None,
						}
					}
				}
				Err(error) => ResolvedRequestAuth::Error { error },
			},
			Err(error) => {
				let message = if error == "authHeader requires a resolved API key" {
					format!("No API key found for \"{}\"", model.provider)
				} else {
					error
				};
				ResolvedRequestAuth::Error { error: message }
			}
		}
	}

	pub fn get_provider_auth_status(&self, provider: &str) -> AuthStatus {
		self.runtime.get_provider_auth_status(provider)
	}

	pub fn get_provider(&self, provider: &str) -> Option<Arc<dyn Provider>> {
		self.runtime.get_provider(provider)
	}

	pub fn stream(
		&self,
		model: &Model,
		context: Context,
		options: Option<StreamOptions>,
	) -> AssistantMessageEventStream {
		self.runtime.stream(model, context, options)
	}

	pub fn stream_simple(
		&self,
		model: &Model,
		context: Context,
		options: Option<SimpleStreamOptions>,
	) -> AssistantMessageEventStream {
		self.runtime.stream_simple(model, context, options)
	}

	pub async fn complete(&self, model: &Model, context: Context, options: Option<StreamOptions>) -> AssistantMessage {
		self.runtime.complete(model, context, options).await
	}

	pub fn get_models_of_type(&self, model_type: &str, provider: Option<&str>) -> Vec<Model> {
		self.runtime.get_models_of_type(model_type, provider)
	}

	pub async fn get_available_of_type(
		&self,
		model_type: &str,
		provider: Option<&str>,
		options: Option<rusty_ai::auth::types::AuthOperationOptions>,
	) -> Result<Vec<Model>, String> {
		self.runtime.get_available_of_type(model_type, provider, options).await
	}

	pub fn get_model_of_type(&self, model_type: &str, provider: &str, model_id: &str) -> Option<Model> {
		self.runtime.get_model_of_type(model_type, provider, model_id)
	}

	pub async fn classify(
		&self,
		model: &Model,
		context: ClassifierContext,
		options: Option<ClassifierOptions>,
	) -> ClassifierResult {
		self.runtime.classify(model, context, options).await
	}

	pub async fn generate_images(
		&self,
		model: &Model,
		context: ImagesContext,
		options: Option<ImagesOptions>,
	) -> AssistantImages {
		self.runtime.generate_images(model, context, options).await
	}

	pub fn get_provider_display_name(&self, provider: &str) -> String {
		self.runtime
			.get_provider(provider)
			.map(|provider| provider.name().to_string())
			.unwrap_or_else(|| provider.to_string())
	}

	pub async fn get_provider_auth(&self, provider: &str) -> Result<Option<AuthResult>, String> {
		self.runtime.get_auth(provider, None).await
	}

	pub async fn get_api_key_for_provider(&self, provider: &str) -> Option<String> {
		self.runtime
			.get_auth(provider, None)
			.await
			.ok()
			.flatten()
			.and_then(|resolution| resolution.auth.api_key)
	}

	pub fn is_using_oauth(&self, model: &Model) -> bool {
		self.runtime.is_using_oauth(&model.provider)
	}

	pub fn register_native_provider(&self, provider: Arc<dyn Provider>) -> Result<(), String> {
		self.runtime.register_native_provider(provider)
	}

	pub fn register_provider(&self, provider_name: &str, config: ProviderConfigInput) -> Result<(), String> {
		self.runtime.register_provider(provider_name, config)
	}

	pub fn unregister_provider(&self, provider_name: &str) {
		self.runtime.unregister_provider(provider_name);
	}

	pub fn register_virtual_model(&self, definition: VirtualModelDefinition) -> Result<(), String> {
		self.runtime.register_virtual_model(definition)
	}

	pub fn unregister_virtual_model(&self, provider_name: &str, id: &str) {
		self.runtime.unregister_virtual_model(provider_name, id);
	}

	pub fn get_registered_provider_config(&self, provider_name: &str) -> Option<ProviderConfigInput> {
		self.runtime.get_registered_provider_config(provider_name)
	}

	pub fn get_registered_native_provider(&self, provider_name: &str) -> Option<Arc<dyn Provider>> {
		self.runtime.get_registered_native_provider(provider_name)
	}

	pub fn get_registered_provider_ids(&self) -> Vec<String> {
		self.runtime.get_registered_provider_ids()
	}
}
