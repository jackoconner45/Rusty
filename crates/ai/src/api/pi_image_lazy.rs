//! Port of `packages/ai/src/api/pi_image.lazy.ts` (directly linked implementation).

use std::sync::Arc;

use crate::types::ProviderImages;

pub fn pi_image_api() -> ProviderImages {
	ProviderImages {
		generate_images: Arc::new(|model, context, options| {
			Box::pin(crate::api::pi_image::generate_images(model, context, options))
		}),
	}
}
