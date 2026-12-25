//! Port of `packages/ai/src/compat.ts`: legacy global dispatch and registries.

pub mod extension_oauth_types;
pub use extension_oauth_types::*;

use std::collections::BTreeMap;
use std::sync::{Arc, Mutex, OnceLock};

use crate::providers::faux::{FauxProviderHandle, FauxProviderOptions, FauxResponseStep, faux_provider};

use crate::models::{Provider, error_stream};
use crate::providers::builtin::create_provider_from_spec;
use crate::types::{
	AssistantMessage, Context, Model, ProviderSimpleStreamFunction, ProviderStreamFunction, SimpleStreamOptions,
	StreamOptions, TranscriptContext,
};
use crate::utils::event_stream::AssistantMessageEventStream;
use crate::utils::transcript::normalize_context;

pub use crate::auth::env_api_keys::*;
pub use crate::classifier_api_registry::*;
pub use crate::image_models::*;
pub use crate::images::*;
pub use crate::images_api_registry::*;
pub use crate::model_catalog::{
	get_builtin_model as get_model, get_builtin_models as get_models, get_builtin_providers as get_providers,
};

#[derive(Clone)]
pub struct ApiProvider {
	pub api: String,
	pub stream: ProviderStreamFunction,
	pub stream_simple: ProviderSimpleStreamFunction,
}

struct Registration {
	provider: ApiProvider,
	source_id: Option<String>,
}

fn registry() -> &'static Mutex<BTreeMap<String, Registration>> {
	static REGISTRY: OnceLock<Mutex<BTreeMap<String, Registration>>> = OnceLock::new();
	REGISTRY.get_or_init(|| {
		let mut map = BTreeMap::new();
		for api in crate::providers::builtin::SUPPORTED_APIS {
			if let Some(streams) = crate::providers::builtin::api_streams(api) {
				map.insert(
					api.to_string(),
					Registration {
						provider: ApiProvider {
							api: api.to_string(),
							stream: streams.stream,
							stream_simple: streams.stream_simple,
						},
						source_id: None,
					},
				);
			}
		}
		Mutex::new(map)
	})
}

fn register_api_provider_internal(provider: ApiProvider, source_id: Option<&str>) {
	registry()
		.lock()
		.unwrap_or_else(|poisoned| poisoned.into_inner())
		.insert(
			provider.api.clone(),
			Registration {
				provider,
				source_id: source_id.map(str::to_string),
			},
		);
}

pub fn register_api_provider(provider: ApiProvider) {
	register_api_provider_internal(provider, None);
}

pub fn register_api_provider_with_source(provider: ApiProvider, source_id: &str) {
	register_api_provider_internal(provider, Some(source_id));
}

pub fn get_api_provider(api: &str) -> Option<ApiProvider> {
	registry()
		.lock()
		.unwrap_or_else(|poisoned| poisoned.into_inner())
		.get(api)
		.map(|registration| registration.provider.clone())
}

pub fn get_api_providers() -> Vec<ApiProvider> {
	registry()
		.lock()
		.unwrap_or_else(|poisoned| poisoned.into_inner())
		.values()
		.map(|registration| registration.provider.clone())
		.collect()
}

pub fn unregister_api_providers(source_id: &str) {
	registry()
		.lock()
		.unwrap_or_else(|poisoned| poisoned.into_inner())
		.retain(|_, registration| registration.source_id.as_deref() != Some(source_id));
}

pub fn register_built_in_api_providers() {
	let mut map = registry().lock().unwrap_or_else(|poisoned| poisoned.into_inner());
	for api in crate::providers::builtin::SUPPORTED_APIS {
		if !map.contains_key(api) {
			if let Some(streams) = crate::providers::builtin::api_streams(api) {
				map.insert(
					api.to_string(),
					Registration {
						provider: ApiProvider {
							api: api.to_string(),
							stream: streams.stream,
							stream_simple: streams.stream_simple,
						},
						source_id: None,
					},
				);
			}
		}
	}
}

pub fn reset_api_providers() {
	registry()
		.lock()
		.unwrap_or_else(|poisoned| poisoned.into_inner())
		.clear();
	register_built_in_api_providers();
}

const AMBIENT_AUTH_MARKER: &str = "<authenticated>";

fn with_env_api_key(mut options: StreamOptions, model: &Model) -> StreamOptions {
	if options.api_key.as_deref().is_some_and(|key| !key.trim().is_empty()) {
		return options;
	}
	if let Some(api_key) = crate::auth::env_api_keys::get_env_api_key(&model.provider, options.env.as_ref()) {
		if api_key != AMBIENT_AUTH_MARKER {
			options.api_key = Some(api_key);
		}
	}
	options
}

fn builtin_provider_for_model(model: &Model) -> Option<Arc<dyn Provider>> {
	if !crate::providers::builtin::is_builtin_provider(&model.provider) {
		return None;
	}
	let provider = if model.provider == "radius" {
		crate::providers::radius::radius_provider()
	} else {
		create_provider_from_spec(&model.provider)
	};
	if provider.get_models().iter().any(|candidate| candidate.api == model.api) {
		Some(provider)
	} else {
		None
	}
}

fn resolve_api_provider(api: &str, model: &Model) -> Result<ApiProvider, AssistantMessageEventStream> {
	get_api_provider(api).ok_or_else(|| error_stream(model, format!("No API provider registered for api: {api}")))
}

pub fn stream(model: &Model, context: Context, options: Option<StreamOptions>) -> AssistantMessageEventStream {
	let transcript: TranscriptContext = normalize_context(&context);
	let options = options.unwrap_or_default();
	if let Some(provider) = builtin_provider_for_model(model) {
		return provider.stream(model, transcript, with_env_api_key(options, model));
	}
	match resolve_api_provider(&model.api, model) {
		Ok(provider) => (provider.stream)(model, &transcript, with_env_api_key(options, model)),
		Err(stream) => stream,
	}
}

pub async fn complete(model: &Model, context: Context, options: Option<StreamOptions>) -> AssistantMessage {
	stream(model, context, options).result().await
}

pub fn stream_simple(
	model: &Model,
	context: Context,
	options: Option<SimpleStreamOptions>,
) -> AssistantMessageEventStream {
	let transcript = normalize_context(&context);
	let mut options = options.unwrap_or_default();
	if let Some(provider) = builtin_provider_for_model(model) {
		options.stream = with_env_api_key(options.stream, model);
		return provider.stream_simple(model, transcript, options);
	}
	match resolve_api_provider(&model.api, model) {
		Ok(provider) => {
			options.stream = with_env_api_key(options.stream, model);
			(provider.stream_simple)(model, &transcript, options)
		}
		Err(stream) => stream,
	}
}

pub async fn complete_simple(
	model: &Model,
	context: Context,
	options: Option<SimpleStreamOptions>,
) -> AssistantMessage {
	stream_simple(model, context, options).result().await
}

pub struct FauxProviderRegistration {
	pub api: String,
	pub models: Vec<crate::types::Model>,
	pub handle: FauxProviderHandle,
	source_id: String,
}

impl FauxProviderRegistration {
	pub fn get_model(&self) -> crate::types::Model {
		self.handle.get_model()
	}
	pub fn state(&self) -> crate::providers::faux::FauxStateSnapshot {
		self.handle.state()
	}
	pub fn set_responses(&self, responses: Vec<FauxResponseStep>) {
		self.handle.set_responses(responses);
	}
	pub fn append_responses(&self, responses: Vec<FauxResponseStep>) {
		self.handle.append_responses(responses);
	}
	pub fn pending_response_count(&self) -> usize {
		self.handle.pending_response_count()
	}
	pub fn unregister(&self) {
		unregister_api_providers(&self.source_id);
	}
}

pub fn register_faux_provider(options: FauxProviderOptions) -> FauxProviderRegistration {
	let handle = faux_provider(options);
	let api = handle.api.clone();
	let source_id = format!("faux-provider-{:x}", rand::random::<u64>());
	let stream_core = handle.core.clone();
	let stream_api = api.clone();
	let stream: ProviderStreamFunction = Arc::new(move |model, context, options| {
		let core = stream_core.clone();
		let simple = SimpleStreamOptions {
			stream: options,
			..SimpleStreamOptions::default()
		};
		let model = model.clone();
		let context = context.clone();
		let _ = &stream_api;
		core_spawn_response(core, model, context, Some(simple), false)
	});
	let simple_core = handle.core.clone();
	let stream_simple: ProviderSimpleStreamFunction = Arc::new(move |model, context, options| {
		let core = simple_core.clone();
		let model = model.clone();
		let context = context.clone();
		let deferred = options.deferred.as_ref().is_some_and(|deferred| match deferred {
			crate::types::DeferredRequest::Bool(value) => *value,
			crate::types::DeferredRequest::Window { .. } => true,
		});
		core_spawn_response(core, model, context, Some(options), deferred)
	});
	register_api_provider_with_source(
		ApiProvider {
			api: api.clone(),
			stream,
			stream_simple,
		},
		&source_id,
	);
	FauxProviderRegistration {
		api,
		models: handle.models.clone(),
		handle,
		source_id,
	}
}

fn core_spawn_response(
	core: Arc<crate::providers::faux::FauxCore>,
	model: crate::types::Model,
	context: TranscriptContext,
	options: Option<SimpleStreamOptions>,
	deferred: bool,
) -> AssistantMessageEventStream {
	core.spawn_response_for_compat(model, context, options, deferred)
}
