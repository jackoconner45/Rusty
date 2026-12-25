//! Port of `packages/ai/src/classifier-api-registry.ts`.

use std::collections::BTreeMap;
use std::sync::{Arc, Mutex, OnceLock};

use futures::future::BoxFuture;

use crate::types::{ClassifierContext, ClassifierOptions, ClassifierResult, Model};

pub type ClassifierApiFunction = Arc<
	dyn for<'a> Fn(&'a Model, &'a ClassifierContext, Option<&'a ClassifierOptions>) -> BoxFuture<'a, ClassifierResult>
		+ Send
		+ Sync,
>;

#[derive(Clone)]
pub struct ClassifierApiProvider {
	pub api: String,
	pub classify: ClassifierApiFunction,
}

fn registry() -> &'static Mutex<BTreeMap<String, (ClassifierApiProvider, Option<String>)>> {
	static REGISTRY: OnceLock<Mutex<BTreeMap<String, (ClassifierApiProvider, Option<String>)>>> = OnceLock::new();
	REGISTRY.get_or_init(|| Mutex::new(BTreeMap::new()))
}

fn wrap_classify(api: String, classify: ClassifierApiFunction) -> ClassifierApiFunction {
	Arc::new(move |model, context, options| {
		if model.api != api {
			let expected = api.clone();
			let actual = model.api.clone();
			return Box::pin(async move {
				ClassifierResult {
					api: actual,
					provider: model.provider.clone(),
					model: model.id.clone(),
					answers: BTreeMap::new(),
					usage: None,
					response_id: None,
					stop_reason: crate::types::ClassifierStopReason::Error,
					error_message: Some(format!("Mismatched api: {} expected {}", model.api, expected)),
					timestamp: crate::utils::diagnostics::now_ms(),
				}
			});
		}
		classify(model, context, options)
	})
}

pub fn register_classifier_api_provider(provider: ClassifierApiProvider, source_id: Option<&str>) {
	let wrapped = ClassifierApiProvider {
		api: provider.api.clone(),
		classify: wrap_classify(provider.api.clone(), provider.classify),
	};
	registry()
		.lock()
		.unwrap_or_else(|poisoned| poisoned.into_inner())
		.insert(provider.api, (wrapped, source_id.map(str::to_string)));
}

pub fn get_classifier_api_provider(api: &str) -> Option<ClassifierApiProvider> {
	registry()
		.lock()
		.unwrap_or_else(|poisoned| poisoned.into_inner())
		.get(api)
		.map(|(provider, _)| provider.clone())
}

pub fn unregister_classifier_api_providers(source_id: &str) {
	registry()
		.lock()
		.unwrap_or_else(|poisoned| poisoned.into_inner())
		.retain(|_, (_, source)| source.as_deref() != Some(source_id));
}
