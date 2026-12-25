//! Port of `packages/ai/src/api/cloudflare-ai-binding.ts`: a binding-backed custom request fetch.

use std::sync::Arc;

use futures::future::BoxFuture;

use crate::types::{FetchFunction, FetchRequest, FetchResponse};

/// Placeholder auth value for binding-routed requests.
pub const CLOUDFLARE_GATEWAY_BINDING_AUTH_SENTINEL: &str = "cloudflare-gateway-binding";

/// The Workers AI binding (`env.AI`) shape needed for binding-routed requests.
pub trait AiBinding: Send + Sync {
	fn ai_gateway_log_id(&self) -> Option<&str>;
	fn has_fetch(&self) -> bool {
		true
	}
	fn fetch(&self, request: FetchRequest) -> BoxFuture<'static, Result<FetchResponse, String>>;
}

/// Validate that a binding exposes `fetch()`, failing early like the reference constructor.
pub fn validate_ai_binding(binding: &dyn AiBinding) -> Result<(), String> {
	if !binding.has_fetch() {
		return Err(String::from(
			"createAiBindingFetch: the AI binding does not expose fetch()",
		));
	}
	Ok(())
}

/// Create a custom fetch backed by a Workers AI binding; requests pass through untouched.
pub fn create_ai_binding_fetch(binding: Arc<dyn AiBinding>) -> Result<FetchFunction, String> {
	validate_ai_binding(binding.as_ref())?;
	Ok(Arc::new(move |request| binding.fetch(request)))
}
