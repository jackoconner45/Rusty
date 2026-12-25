//! Port of `packages/ai/src/api/pi_decision.lazy.ts` (directly linked implementation).

use std::sync::Arc;

use crate::types::ProviderClassifier;

pub fn pi_decision_api() -> ProviderClassifier {
	ProviderClassifier {
		classify: Arc::new(|model, context, options| {
			Box::pin(crate::api::pi_decision::classify(model, context, options))
		}),
	}
}
