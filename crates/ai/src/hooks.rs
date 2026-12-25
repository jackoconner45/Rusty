//! Request callback helpers shared by provider stream, image, and classifier options.

use std::sync::Arc;

use futures::future::BoxFuture;
use serde_json::Value;

use crate::types::{
	ClassifierOptions, ImagesOptions, JsonValue, Model, OnPayloadHook, OnProviderStreamEventHook, OnResponseHook,
	ProviderHeaders, ProviderResponse, StreamOptions, TransformHeadersHook,
};

fn boxed_value(result: Result<(), String>) -> BoxFuture<'static, Result<(), String>> {
	Box::pin(async move { result })
}

/// Build an async payload hook from a synchronous rewrite function.
pub fn payload_hook<F>(function: F) -> OnPayloadHook
where
	F: Fn(JsonValue, Model) -> Option<JsonValue> + Send + Sync + 'static,
{
	Arc::new(move |payload, model| {
		let result = function(payload, model);
		Box::pin(async move { Ok(result) })
	})
}

/// Build an async response hook from a synchronous observer.
pub fn response_hook<F>(function: F) -> OnResponseHook
where
	F: Fn(ProviderResponse, Model) + Send + Sync + 'static,
{
	Arc::new(move |response, model| {
		function(response, model);
		boxed_value(Ok(()))
	})
}

/// Build an async stream-event hook from a synchronous observer.
pub fn provider_stream_event_hook<F>(function: F) -> OnProviderStreamEventHook
where
	F: Fn(JsonValue, Model) + Send + Sync + 'static,
{
	Arc::new(move |event, model| {
		function(event, model);
		boxed_value(Ok(()))
	})
}

/// Build a header transform hook from a synchronous transform function.
pub fn transform_headers_hook<F>(function: F) -> TransformHeadersHook
where
	F: Fn(ProviderHeaders) -> ProviderHeaders + Send + Sync + 'static,
{
	Arc::new(move |headers| {
		let transformed = function(headers);
		Box::pin(async move { Ok(transformed) })
	})
}

async fn run_payload(hook: Option<&OnPayloadHook>, payload: Value, model: &Model) -> Result<Value, String> {
	match hook {
		Some(hook) => {
			let original = payload.clone();
			Ok(hook(original, model.clone()).await?.unwrap_or(payload))
		}
		None => Ok(payload),
	}
}

async fn run_response(hook: Option<&OnResponseHook>, response: ProviderResponse, model: &Model) -> Result<(), String> {
	if let Some(hook) = hook {
		hook(response, model.clone()).await?;
	}
	Ok(())
}

async fn run_stream_event(
	hook: Option<&OnProviderStreamEventHook>,
	event: JsonValue,
	model: &Model,
) -> Result<(), String> {
	if let Some(hook) = hook {
		hook(event, model.clone()).await?;
	}
	Ok(())
}

async fn run_header_transform(
	hook: Option<&TransformHeadersHook>,
	headers: ProviderHeaders,
) -> Result<ProviderHeaders, String> {
	match hook {
		Some(hook) => hook(headers).await,
		None => Ok(headers),
	}
}

impl StreamOptions {
	/// Run `onPayload`; returning `None` from the hook keeps the original payload.
	pub async fn transform_payload(&self, model: &Model, payload: Value) -> Result<Value, String> {
		run_payload(self.on_payload.as_ref(), payload, model).await
	}

	/// Invoke `onResponse` for one HTTP attempt or response.
	pub async fn notify_response(&self, model: &Model, response: ProviderResponse) -> Result<(), String> {
		run_response(self.on_response.as_ref(), response, model).await
	}

	/// Invoke `onProviderStreamEvent` for one parsed raw provider event.
	pub async fn notify_provider_stream_event(&self, model: &Model, event: Value) -> Result<(), String> {
		run_stream_event(self.on_provider_stream_event.as_ref(), event, model).await
	}

	/// Invoke `onProviderStreamEvent` without cloning when no hook is installed.
	pub async fn notify_provider_stream_event_ref(&self, model: &Model, event: &Value) -> Result<(), String> {
		if let Some(hook) = &self.on_provider_stream_event {
			hook(event.clone(), model.clone()).await?;
		}
		Ok(())
	}

	/// Apply the model-level `transformHeaders` callback after auth and caller headers are merged.
	pub async fn apply_header_transform(&mut self) -> Result<(), String> {
		let Some(hook) = self.transform_headers.take() else {
			return Ok(());
		};
		let headers = self.headers.take().unwrap_or_default();
		self.headers = Some(run_header_transform(Some(&hook), headers).await?);
		Ok(())
	}
}

impl ImagesOptions {
	pub async fn transform_payload(&self, model: &Model, payload: Value) -> Result<Value, String> {
		run_payload(self.on_payload.as_ref(), payload, model).await
	}

	pub async fn notify_response(&self, model: &Model, response: ProviderResponse) -> Result<(), String> {
		run_response(self.on_response.as_ref(), response, model).await
	}

	pub async fn apply_header_transform(&mut self) -> Result<(), String> {
		let Some(hook) = self.transform_headers.take() else {
			return Ok(());
		};
		let headers = self.headers.take().unwrap_or_default();
		self.headers = Some(run_header_transform(Some(&hook), headers).await?);
		Ok(())
	}
}

impl ClassifierOptions {
	pub async fn transform_payload(&self, model: &Model, payload: Value) -> Result<Value, String> {
		run_payload(self.on_payload.as_ref(), payload, model).await
	}

	pub async fn notify_response(&self, model: &Model, response: ProviderResponse) -> Result<(), String> {
		run_response(self.on_response.as_ref(), response, model).await
	}

	pub async fn apply_header_transform(&mut self) -> Result<(), String> {
		let Some(hook) = self.transform_headers.take() else {
			return Ok(());
		};
		let headers = self.headers.take().unwrap_or_default();
		self.headers = Some(run_header_transform(Some(&hook), headers).await?);
		Ok(())
	}
}
