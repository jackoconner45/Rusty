//! Port of the observer and lazy wrapper contracts from `packages/ai/src/api/lazy.ts`.

use std::sync::Arc;

use tokio_util::sync::CancellationToken;

use crate::types::{
	AssistantMessage, AssistantMessageEvent, ErrorReason, Model, ProviderStreams, SimpleStreamOptions, StopReason,
	StreamOptions, TranscriptContext, Usage,
};
use crate::types::{ProviderCancelDeferredFunction, ProviderDeferredFetchFunction};
use crate::utils::diagnostics::now_ms;
use crate::utils::event_stream::AssistantMessageEventStream;
use crate::utils::event_stream::{AssistantMessageEventStreamSender, create_assistant_message_event_stream};

/// Receives normalized stream events and the final message of one request.
pub trait LazyStreamObserver: Send {
	fn on_event(&mut self, event: &AssistantMessageEvent);
	fn on_result(&mut self, message: &AssistantMessage);
}

fn setup_error_message(model: &Model, error: String, aborted: bool) -> AssistantMessage {
	AssistantMessage {
		content: Vec::new(),
		api: model.api.clone(),
		provider: model.provider.clone(),
		model: model.id.clone(),
		usage: Usage::zero(),
		stop_reason: if aborted {
			StopReason::Aborted
		} else {
			StopReason::Error
		},
		error_message: Some(error),
		timestamp: now_ms(),
		..AssistantMessage::default()
	}
}

async fn forward_stream(
	mut sender: AssistantMessageEventStreamSender,
	mut inner: AssistantMessageEventStream,
	mut observer: Option<Box<dyn LazyStreamObserver>>,
) {
	while let Some(event) = inner.next().await {
		if let Some(observer) = &mut observer {
			observer.on_event(&event);
		}
		sender.push(event);
	}
	let result = inner.result().await;
	if let Some(observer) = &mut observer {
		observer.on_result(&result);
	}
	sender.end(Some(result));
}

fn push_setup_error_observed(
	sender: &mut AssistantMessageEventStreamSender,
	model: &Model,
	error: String,
	cancel: Option<&CancellationToken>,
	mut observer: Option<&mut Box<dyn LazyStreamObserver>>,
) {
	let aborted = cancel.is_some_and(CancellationToken::is_cancelled);
	let message = setup_error_message(model, error, aborted);
	let event = AssistantMessageEvent::Error {
		reason: if aborted {
			ErrorReason::Aborted
		} else {
			ErrorReason::Error
		},
		error: message.clone(),
	};
	if let Some(observer) = observer.as_mut() {
		(*observer).on_event(&event);
	}
	sender.push(event);
	sender.end(Some(message.clone()));
	if let Some(observer) = observer {
		observer.on_result(&message);
	}
}

fn push_setup_error(
	sender: &mut AssistantMessageEventStreamSender,
	model: &Model,
	error: String,
	cancel: Option<&CancellationToken>,
) {
	push_setup_error_observed(sender, model, error, cancel, None);
}

/// Returns a stream synchronously while async setup runs behind it and observes normalized events.
pub fn lazy_stream_with_observer<F, Fut>(
	model: &Model,
	setup: F,
	observer: Option<Box<dyn LazyStreamObserver>>,
	cancel: Option<CancellationToken>,
) -> AssistantMessageEventStream
where
	F: FnOnce() -> Fut + Send + 'static,
	Fut: std::future::Future<Output = Result<AssistantMessageEventStream, String>> + Send + 'static,
{
	let (mut sender, outer) = create_assistant_message_event_stream();
	let model = model.clone();
	tokio::spawn(async move {
		let mut observer = observer;
		match setup().await {
			Ok(inner) => forward_stream(sender, inner, observer).await,
			Err(error) => push_setup_error_observed(&mut sender, &model, error, cancel.as_ref(), observer.as_mut()),
		}
	});
	outer
}

/// Returns a stream synchronously while async setup runs behind it.
pub fn lazy_stream<F, Fut>(model: &Model, setup: F, cancel: Option<CancellationToken>) -> AssistantMessageEventStream
where
	F: FnOnce() -> Fut + Send + 'static,
	Fut: std::future::Future<Output = Result<AssistantMessageEventStream, String>> + Send + 'static,
{
	lazy_stream_with_observer(model, setup, None, cancel)
}

#[derive(Clone, Copy, Debug, Default)]
pub struct LazyApiCapabilities {
	pub fetch_deferred: bool,
	pub cancel_deferred: bool,
}

/// Wraps a lazily-loaded API implementation as `ProviderStreams`.
pub fn lazy_api<F, Fut>(load: F, capabilities: LazyApiCapabilities) -> ProviderStreams
where
	F: Fn() -> Fut + Send + Sync + 'static,
	Fut: std::future::Future<Output = Result<ProviderStreams, String>> + Send + 'static,
{
	let load = Arc::new(load);
	let stream: crate::types::ProviderStreamFunction = {
		let load = load.clone();
		Arc::new(move |model, context, options| {
			let load = load.clone();
			let (mut sender, outer) = create_assistant_message_event_stream();
			let model_owned = model.clone();
			let context = context.clone();
			let cancel = options.cancel.clone();
			tokio::spawn(async move {
				match load().await {
					Ok(streams) => {
						let inner = (streams.stream)(&model_owned, &context, options);
						forward_stream(sender, inner, None).await;
					}
					Err(error) => push_setup_error(&mut sender, &model_owned, error, cancel.as_ref()),
				}
			});
			outer
		})
	};
	let stream_simple: crate::types::ProviderSimpleStreamFunction = {
		let load = load.clone();
		Arc::new(move |model, context, options| {
			let load = load.clone();
			let (mut sender, outer) = create_assistant_message_event_stream();
			let model_owned = model.clone();
			let context = context.clone();
			let cancel = options.stream.cancel.clone();
			tokio::spawn(async move {
				match load().await {
					Ok(streams) => {
						let inner = (streams.stream_simple)(&model_owned, &context, options);
						forward_stream(sender, inner, None).await;
					}
					Err(error) => push_setup_error(&mut sender, &model_owned, error, cancel.as_ref()),
				}
			});
			outer
		})
	};
	let fetch_deferred: Option<ProviderDeferredFetchFunction> = if capabilities.fetch_deferred {
		let load = load.clone();
		Some(Arc::new(
			move |model: &Model, handle: &crate::types::DeferredHandle, options: crate::types::DeferredFetchOptions| {
				let load = load.clone();
				let (mut sender, outer) = create_assistant_message_event_stream();
				let model_owned = model.clone();
				let handle = handle.clone();
				let cancel = options.stream.cancel.clone();
				tokio::spawn(async move {
					match load().await {
						Ok(streams) => match streams.fetch_deferred {
							Some(fetch) => {
								let inner = fetch(&model_owned, &handle, options);
								forward_stream(sender, inner, None).await;
							}
							None => push_setup_error(
								&mut sender,
								&model_owned,
								String::from("API does not support deferred responses"),
								cancel.as_ref(),
							),
						},
						Err(error) => push_setup_error(&mut sender, &model_owned, error, cancel.as_ref()),
					}
				});
				outer
			},
		))
	} else {
		None
	};
	let cancel_deferred: Option<ProviderCancelDeferredFunction> = if capabilities.cancel_deferred {
		let load = load.clone();
		Some(Arc::new(
			move |model: &Model, handle: &crate::types::DeferredHandle, options: StreamOptions| {
				let load = load.clone();
				let model = model.clone();
				let handle = handle.clone();
				Box::pin(async move {
					let streams = load().await?;
					match streams.cancel_deferred {
						Some(cancel) => cancel(&model, &handle, options).await,
						None => Err(String::from("API cannot cancel deferred responses")),
					}
				})
			},
		))
	} else {
		None
	};
	ProviderStreams {
		stream,
		stream_simple,
		fetch_deferred,
		cancel_deferred,
	}
}

// Keep unused import surfaces aligned with the reference exports.
#[allow(dead_code)]
fn _markers(_: Option<&SimpleStreamOptions>, _: Option<&TranscriptContext>) {}
