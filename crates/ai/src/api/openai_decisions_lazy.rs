//! Port of `packages/ai/src/api/openai_decisions.lazy.ts` (directly linked implementation).

use std::sync::Arc;

use crate::types::ProviderClassifier;

pub fn open_ai_decisions_api() -> ProviderClassifier {
	ProviderClassifier {
		classify: Arc::new(|model, context, options| {
			Box::pin(crate::api::openai_decisions::classify(model, context, options))
		}),
	}
}
