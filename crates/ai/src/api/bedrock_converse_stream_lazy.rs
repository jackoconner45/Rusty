//! Port of `packages/ai/src/api/bedrock-converse-stream.lazy.ts` (directly linked implementation).

use std::sync::{Arc, Mutex, OnceLock};

use futures::future::BoxFuture;

use crate::api::lazy::{LazyApiCapabilities, lazy_api};
use crate::types::ProviderStreams;

fn bedrock_module() -> &'static Mutex<Option<ProviderStreams>> {
	static MODULE: OnceLock<Mutex<Option<ProviderStreams>>> = OnceLock::new();
	MODULE.get_or_init(|| Mutex::new(None))
}

/// Override the module used by `bedrock_converse_stream_api`.
pub fn set_bedrock_provider_module(module: ProviderStreams) {
	*bedrock_module().lock().unwrap_or_else(|poisoned| poisoned.into_inner()) = Some(module);
}

/// Register an async loader for the Bedrock module.
pub fn set_bedrock_provider_loader<F, Fut>(loader: F)
where
	F: Fn() -> Fut + Send + Sync + 'static,
	Fut: std::future::Future<Output = ProviderStreams> + Send + 'static,
{
	let loader = Arc::new(loader);
	let streams = lazy_api(
		move || {
			let loader = loader.clone();
			async move { Ok(loader().await) }
		},
		LazyApiCapabilities::default(),
	);
	set_bedrock_provider_module(streams);
}

pub fn bedrock_converse_stream_api() -> ProviderStreams {
	if let Some(module) = bedrock_module()
		.lock()
		.unwrap_or_else(|poisoned| poisoned.into_inner())
		.clone()
	{
		return module;
	}
	crate::providers::builtin::api_streams("bedrock-converse-stream").expect("bedrock API streams")
}

// Keep BoxFuture imported for parity with loader-bearing call sites.
#[allow(dead_code)]
fn _future_marker(_: Option<BoxFuture<'static, ProviderStreams>>) {}
