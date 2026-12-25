//! Port of `packages/ai/src/images.ts`.

use crate::images_api_registry::get_images_api_provider;
use crate::types::{AssistantImages, ImagesContext, ImagesOptions, Model};

/// Generates images through the registry; auth must be passed via `options.api_key`.
pub async fn generate_images(
	model: &Model,
	context: &ImagesContext,
	options: Option<&ImagesOptions>,
) -> AssistantImages {
	match get_images_api_provider(&model.api) {
		Some(provider) => (provider.generate_images)(model, context, options).await,
		None => AssistantImages {
			api: model.api.clone(),
			provider: model.provider.clone(),
			model: model.id.clone(),
			output: Vec::new(),
			response_id: None,
			usage: None,
			stop_reason: crate::types::ImagesStopReason::Error,
			error_message: Some(format!("No API provider registered for api: {}", model.api)),
			timestamp: crate::utils::diagnostics::now_ms(),
		},
	}
}
