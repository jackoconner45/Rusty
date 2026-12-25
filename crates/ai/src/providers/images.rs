//! Built-in image API registrations (port of `providers/images/register-builtins.ts` subset).

use std::sync::Arc;

use crate::api::openrouter_images::generate_images as openrouter_generate_images;
use crate::images_api_registry::{ImagesApiProvider, register_images_api_provider};

/// Registers the image APIs implemented by this build.
pub fn register_builtin_images_providers() {
	register_images_api_provider(
		ImagesApiProvider {
			api: String::from("openrouter-images"),
			generate_images: Arc::new(|model, context, options| {
				Box::pin(openrouter_generate_images(model, context, options))
			}),
		},
		Some("builtin"),
	);
	register_images_api_provider(
		ImagesApiProvider {
			api: String::from("openrouter-chat-images"),
			generate_images: Arc::new(|model, context, options| {
				Box::pin(crate::api::openrouter_chat_images::generate_images(
					model, context, options,
				))
			}),
		},
		Some("builtin"),
	);
	register_images_api_provider(
		ImagesApiProvider {
			api: String::from("pi-image"),
			generate_images: Arc::new(|model, context, options| {
				Box::pin(crate::api::pi_image::generate_images(model, context, options))
			}),
		},
		Some("builtin"),
	);
}

pub mod register_builtins;
