//! Port of `packages/ai/src/providers/cloudflare-stream.ts`.

use std::sync::Arc;

use crate::types::{
	ClassifierContext, ClassifierOptions, ClassifierResult, Model, ProviderClassifierFunction, ProviderEnv,
	ProviderStreams,
};

const CLOUDFLARE_ACCOUNT_ID: &str = "CLOUDFLARE_ACCOUNT_ID";
const CLOUDFLARE_GATEWAY_ID: &str = "CLOUDFLARE_GATEWAY_ID";

/// Materialize Cloudflare account and gateway placeholders in a model's base URL.
pub fn resolve_cloudflare_model(model: &Model, env: Option<&ProviderEnv>) -> Model {
	let Some(env) = env else { return model.clone() };
	let mut base_url = model.base_url.clone();
	for (key, placeholder) in [
		(CLOUDFLARE_ACCOUNT_ID, "{CLOUDFLARE_ACCOUNT_ID}"),
		(CLOUDFLARE_GATEWAY_ID, "{CLOUDFLARE_GATEWAY_ID}"),
	] {
		let Some(value) = env.get(key) else { continue };
		base_url = base_url.replace(placeholder, value);
	}
	if base_url == model.base_url {
		return model.clone();
	}
	let mut resolved = model.clone();
	resolved.base_url = base_url;
	resolved
}

/// Wrap API streams so Cloudflare endpoint placeholders materialize from resolved env before dispatch.
pub fn cloudflare_streams(streams: ProviderStreams) -> ProviderStreams {
	let orig_stream = streams.stream.clone();
	let orig_simple = streams.stream_simple.clone();
	ProviderStreams {
		stream: Arc::new(move |model, context, options| {
			let env = options.env.clone();
			let resolved = resolve_cloudflare_model(model, env.as_ref());
			orig_stream(&resolved, context, options)
		}),
		stream_simple: Arc::new(move |model, context, options| {
			let env = options.stream.env.clone();
			let resolved = resolve_cloudflare_model(model, env.as_ref());
			orig_simple(&resolved, context, options)
		}),
		fetch_deferred: streams.fetch_deferred.clone(),
		cancel_deferred: streams.cancel_deferred.clone(),
	}
}

/// Classifier counterpart of `cloudflare_streams`.
pub fn cloudflare_classifier(classifier: ProviderClassifierFunction) -> ProviderClassifierFunction {
	Arc::new(move |model, context, options| {
		let classifier = classifier.clone();
		let env = options.and_then(|options| options.env.clone());
		let model = model.clone();
		Box::pin(async move {
			let resolved = resolve_cloudflare_model(&model, env.as_ref());
			classifier(&resolved, context, options).await
		})
	})
}

// Keep module type imports aligned with the reference contract.
#[allow(dead_code)]
fn _marker(_: Option<&ClassifierContext>, _: Option<&ClassifierOptions>, _: Option<&ClassifierResult>) {}
