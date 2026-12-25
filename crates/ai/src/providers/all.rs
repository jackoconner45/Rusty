//! Port of `packages/ai/src/providers/all.ts`.

use std::sync::Arc;

pub use crate::model_catalog::{
	get_all_builtin_models, get_builtin_classifier_model, get_builtin_classifier_models, get_builtin_image_model,
	get_builtin_image_models, get_builtin_model, get_builtin_models, get_builtin_providers,
};
pub use crate::providers::google_ai_ultra::google_ai_ultra_provider;
pub use crate::providers::model_data_generated_at::get_builtin_model_data_generated_at;
pub use crate::providers::radius::{RadiusProviderOptions, radius_provider, radius_provider_with_options};

use crate::models::{Models, Provider};
use crate::providers::builtin::create_builtin_models;

/// All built-in providers, freshly constructed, except `google-ai-ultra`.
pub fn builtin_providers() -> Vec<Arc<dyn Provider>> {
	super::builtin::builtin_providers()
}

/// A `Models` collection with every built-in provider registered.
pub fn builtin_models() -> Models {
	create_builtin_models()
}

/// Reference-spelled aliases.
pub fn get_builtin_models_for(provider: &str) -> Vec<&'static crate::types::Model> {
	get_builtin_models(provider)
}
