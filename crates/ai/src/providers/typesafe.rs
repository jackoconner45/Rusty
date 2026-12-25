//! Port of `packages/ai/src/providers/typesafe.ts`.

use std::sync::Arc;

use crate::models::Provider;

/// The typesafe provider.
pub fn typesafe_provider() -> Arc<dyn Provider> {
	crate::providers::builtin::create_provider_from_spec("typesafe")
}
