//! Port of `packages/ai/src/providers/radius.ts`.

use std::sync::{Arc, Mutex};

use async_trait::async_trait;

use crate::auth::helpers::{OAuthFlowAuth, env_api_key_auth};
use crate::auth::types::{Credential, ProviderAuth};
use crate::model_catalog::get_all_builtin_models;
use crate::models::{ModelsPublication, Provider, RefreshModelsContext, get_model_type};
use crate::models_store::ModelsStoreEntry;
use crate::providers::radius_config::{
	DEFAULT_RADIUS_GATEWAY, assert_radius_credential_gateway, get_radius_all_models_from_config,
	load_radius_gateway_config, normalize_radius_gateway_url,
};
use crate::types::{
	AssistantImages, ClassifierContext, ClassifierOptions, ClassifierResult, ImagesContext, ImagesOptions, Model,
	SimpleStreamOptions, StreamOptions, TranscriptContext,
};
use crate::utils::diagnostics::now_ms;
use crate::utils::event_stream::AssistantMessageEventStream;
use crate::utils::models_error::ModelsError;
use crate::utils::models_error::ModelsErrorCode;
use crate::utils::provider_env::get_provider_env_value;

#[derive(Clone, Debug, Default)]
pub struct RadiusProviderOptions {
	pub id: Option<String>,
	pub name: Option<String>,
	pub gateway: Option<String>,
	pub product: Option<String>,
}

struct RadiusState {
	dynamic: Option<Vec<Model>>,
	default_model_id: Option<String>,
}

struct RadiusProvider {
	id: String,
	name: String,
	gateway: String,
	_product: Option<String>,
	baseline: Vec<Model>,
	auth: ProviderAuth,
	state: Arc<Mutex<RadiusState>>,
	streams: crate::types::ProviderStreams,
	classifier: crate::types::ProviderClassifierFunction,
	images: crate::types::ProviderImagesFunction,
}

impl RadiusProvider {
	fn current_models(&self) -> Vec<Model> {
		let state = self.state.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
		state.dynamic.clone().unwrap_or_else(|| self.baseline.clone())
	}
}

fn gateway_origin(gateway: &str) -> Result<String, String> {
	reqwest::Url::parse(gateway)
		.map(|url| url.origin().ascii_serialization())
		.map_err(|_| format!("Invalid Radius gateway URL: {gateway}"))
}

#[async_trait]
impl Provider for RadiusProvider {
	fn id(&self) -> &str {
		&self.id
	}
	fn name(&self) -> &str {
		&self.name
	}
	fn auth(&self) -> &ProviderAuth {
		&self.auth
	}
	fn get_models(&self) -> Vec<Model> {
		self.current_models()
			.into_iter()
			.filter(|model| get_model_type(model) == "chat")
			.collect()
	}
	fn get_all_models(&self) -> Vec<Model> {
		self.current_models()
	}
	fn get_default_model_id(&self) -> Option<String> {
		self.state
			.lock()
			.unwrap_or_else(|poisoned| poisoned.into_inner())
			.default_model_id
			.clone()
	}
	fn chat_apis(&self) -> Vec<String> {
		vec![String::from("pi-messages")]
	}
	fn image_apis(&self) -> Vec<String> {
		vec![String::from("pi-image")]
	}
	fn classifier_apis(&self) -> Vec<String> {
		vec![String::from("pi-decision")]
	}
	fn has_refresh_models(&self) -> bool {
		true
	}
	async fn refresh_models(&self, context: RefreshModelsContext) -> Result<(), ModelsError> {
		let origin = gateway_origin(&self.gateway)
			.map_err(|error| ModelsError::new(ModelsErrorCode::ModelSource, error, None))?;
		let restored: Option<Vec<Model>> = context
			.stored
			.as_ref()
			.filter(|entry| entry.source.as_deref() == Some(origin.as_str()))
			.map(|entry| {
				entry
					.models
					.iter()
					.filter(|model| {
						model.provider == self.id && matches!(get_model_type(model), "chat" | "classifier" | "image")
					})
					.cloned()
					.collect()
			});
		let state = self.state.clone();
		let restored_update = restored.clone();
		let published = (context.publish)(ModelsPublication {
			persist: None,
			update: Some(Arc::new(move || {
				let mut state = state.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
				if let Some(restored) = &restored_update {
					state.dynamic = Some(restored.clone());
				}
				state.default_model_id = None;
			})),
		})
		.await?;
		if !published || !context.allow_network || context.signal_aborted() {
			return Ok(());
		}
		if let Some(Credential::OAuth(credential)) = context.credential.as_ref() {
			assert_radius_credential_gateway(credential, &self.gateway).map_err(|error| {
				ModelsError::new(
					ModelsErrorCode::OAuth,
					format!("Model refresh failed for {}: {error}", self.id),
					None,
				)
			})?;
		}
		let api_key = match context.credential.as_ref() {
			Some(Credential::OAuth(credential)) => Some(credential.access.clone()),
			Some(Credential::ApiKey(credential)) => credential.key.clone(),
			None => None,
		};
		let Some(api_key) = api_key else {
			return Ok(());
		};
		let config = load_radius_gateway_config(&self.gateway, Some(&api_key), Some(context.cancel.clone()))
			.await
			.map_err(|error| ModelsError::new(ModelsErrorCode::ModelSource, error, None))?;
		if context.signal_aborted() {
			return Ok(());
		}
		let refreshed = get_radius_all_models_from_config(&self.id, &config);
		let entry = ModelsStoreEntry {
			models: refreshed.clone(),
			checked_at: Some(now_ms()),
			source: Some(origin),
			..ModelsStoreEntry::default()
		};
		let state = self.state.clone();
		let refreshed_update = refreshed.clone();
		let default_model = config.default_model.clone();
		(context.publish)(ModelsPublication {
			persist: Some(Some(entry)),
			update: Some(Arc::new(move || {
				let mut state = state.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
				state.dynamic = Some(refreshed_update.clone());
				state.default_model_id = default_model.clone();
			})),
		})
		.await?;
		Ok(())
	}
	fn stream(&self, model: &Model, context: TranscriptContext, options: StreamOptions) -> AssistantMessageEventStream {
		(self.streams.stream)(model, &context, options)
	}
	fn stream_simple(
		&self,
		model: &Model,
		context: TranscriptContext,
		options: SimpleStreamOptions,
	) -> AssistantMessageEventStream {
		(self.streams.stream_simple)(model, &context, options)
	}
	fn supports_generate_images(&self) -> bool {
		true
	}
	async fn generate_images(
		&self,
		model: &Model,
		context: &ImagesContext,
		options: Option<&ImagesOptions>,
	) -> AssistantImages {
		(self.images)(model, context, options).await
	}
	fn supports_classify(&self) -> bool {
		true
	}
	async fn classify(
		&self,
		model: &Model,
		context: &ClassifierContext,
		options: Option<&ClassifierOptions>,
	) -> ClassifierResult {
		(self.classifier)(model, context, options).await
	}
}

/// Radius gateway provider with a persisted, dynamically refreshed catalog.
pub fn radius_provider_with_options(options: RadiusProviderOptions) -> Arc<dyn Provider> {
	let id = options.id.unwrap_or_else(|| String::from("radius"));
	let name = options.name.unwrap_or_else(|| String::from("Radius"));
	let gateway_input = options.gateway.unwrap_or_else(|| {
		get_provider_env_value("RUSTY_RADIUS_GATEWAY", None).unwrap_or_else(|| String::from(DEFAULT_RADIUS_GATEWAY))
	});
	let gateway = normalize_radius_gateway_url(&gateway_input);
	let default_gateway = normalize_radius_gateway_url(DEFAULT_RADIUS_GATEWAY);
	let baseline: Vec<Model> = if gateway == default_gateway {
		get_all_builtin_models("radius")
			.into_iter()
			.cloned()
			.map(|mut model| {
				model.provider = id.clone();
				model
			})
			.collect()
	} else {
		Vec::new()
	};
	let oauth = Arc::new(OAuthFlowAuth {
		provider_id: String::from("radius"),
		name: name.clone(),
		is_subscription: false,
		login_label: None,
		signed_in_label: None,
	});
	let auth = ProviderAuth {
		api_key: Some(env_api_key_auth("Radius API key", &["RADIUS_API_KEY"])),
		oauth: Some(oauth),
	};
	let streams = crate::providers::builtin::api_streams("pi-messages").expect("pi-messages streams");
	let classifier: crate::types::ProviderClassifierFunction =
		Arc::new(|model, context, options| Box::pin(crate::api::pi_decision::classify(model, context, options)));
	let images: crate::types::ProviderImagesFunction =
		Arc::new(|model, context, options| Box::pin(crate::api::pi_image::generate_images(model, context, options)));
	Arc::new(RadiusProvider {
		id,
		name,
		gateway,
		_product: options.product,
		baseline,
		auth,
		state: Arc::new(Mutex::new(RadiusState {
			dynamic: None,
			default_model_id: None,
		})),
		streams,
		classifier,
		images,
	})
}

/// Radius provider with default options.
pub fn radius_provider() -> Arc<dyn Provider> {
	radius_provider_with_options(RadiusProviderOptions::default())
}
