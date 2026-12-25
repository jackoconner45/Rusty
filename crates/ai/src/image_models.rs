//! Port of `packages/ai/src/image-models.ts`.

use crate::model_catalog::builtin_catalog;
use crate::types::Model;

pub fn get_image_model(provider: &str, model_id: &str) -> Option<&'static Model> {
	crate::model_catalog::get_builtin_image_models(provider)
		.into_iter()
		.find(|model| model.id == model_id)
}

pub fn get_image_providers() -> Vec<&'static str> {
	builtin_catalog()
		.image
		.iter()
		.filter(|(_, models)| !models.is_empty())
		.map(|(provider, _)| provider.as_str())
		.collect()
}

pub fn get_image_models(provider: &str) -> Vec<&'static Model> {
	crate::model_catalog::get_builtin_image_models(provider)
}
