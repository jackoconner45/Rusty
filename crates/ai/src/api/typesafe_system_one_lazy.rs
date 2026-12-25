//! Port of `packages/ai/src/api/typesafe_system_one.lazy.ts` (directly linked implementation).

use std::sync::Arc;

use crate::types::ProviderClassifier;

pub fn typesafe_system_one_api() -> ProviderClassifier {
	ProviderClassifier {
		classify: Arc::new(|model, context, options| {
			Box::pin(crate::api::typesafe_system_one::classify(model, context, options))
		}),
	}
}
