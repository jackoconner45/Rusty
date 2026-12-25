//! Port of `packages/ai/src/api/openrouter_chat_images.lazy.ts` (directly linked implementation).

use std::sync::Arc;

use crate::types::ProviderImages;

pub fn openrouter_chat_images_api() -> ProviderImages {
	ProviderImages {
		generate_images: Arc::new(|model, context, options| {
			Box::pin(crate::api::openrouter_chat_images::generate_images(
				model, context, options,
			))
		}),
	}
}
