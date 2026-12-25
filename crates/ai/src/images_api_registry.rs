//! Port of `packages/ai/src/images-api-registry.ts`.

use std::collections::BTreeMap;
use std::sync::{Arc, Mutex, OnceLock};

use futures::future::BoxFuture;

use crate::types::{AssistantImages, ImagesContext, ImagesOptions, Model};

pub type ImagesApiFunction = Arc<
	dyn for<'a> Fn(&'a Model, &'a ImagesContext, Option<&'a ImagesOptions>) -> BoxFuture<'a, AssistantImages>
		+ Send
		+ Sync,
>;

#[derive(Clone)]
pub struct ImagesApiProvider {
	pub api: String,
	pub generate_images: ImagesApiFunction,
}

fn registry() -> &'static Mutex<BTreeMap<String, (ImagesApiProvider, Option<String>)>> {
	static REGISTRY: OnceLock<Mutex<BTreeMap<String, (ImagesApiProvider, Option<String>)>>> = OnceLock::new();
	REGISTRY.get_or_init(|| Mutex::new(BTreeMap::new()))
}

fn wrap_generate_images(api: String, generate_images: ImagesApiFunction) -> ImagesApiFunction {
	Arc::new(move |model, context, options| {
		if model.api != api {
			let expected = api.clone();
			return Box::pin(async move {
				AssistantImages {
					api: model.api.clone(),
					provider: model.provider.clone(),
					model: model.id.clone(),
					output: Vec::new(),
					response_id: None,
					usage: None,
					stop_reason: crate::types::ImagesStopReason::Error,
					error_message: Some(format!("Mismatched api: {} expected {}", model.api, expected)),
					timestamp: crate::utils::diagnostics::now_ms(),
				}
			});
		}
		generate_images(model, context, options)
	})
}

pub fn register_images_api_provider(provider: ImagesApiProvider, source_id: Option<&str>) {
	let wrapped = ImagesApiProvider {
		api: provider.api.clone(),
		generate_images: wrap_generate_images(provider.api.clone(), provider.generate_images),
	};
	registry()
		.lock()
		.unwrap_or_else(|poisoned| poisoned.into_inner())
		.insert(provider.api, (wrapped, source_id.map(str::to_string)));
}

pub fn get_images_api_provider(api: &str) -> Option<ImagesApiProvider> {
	registry()
		.lock()
		.unwrap_or_else(|poisoned| poisoned.into_inner())
		.get(api)
		.map(|(provider, _)| provider.clone())
}

pub fn unregister_images_api_providers(source_id: &str) {
	registry()
		.lock()
		.unwrap_or_else(|poisoned| poisoned.into_inner())
		.retain(|_, (_, source)| source.as_deref() != Some(source_id));
}
