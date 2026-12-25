//! Port of `packages/ai/src/utils/event-stream.ts`.

#![allow(
	clippy::while_let_loop,
	clippy::explicit_counter_loop,
	clippy::never_loop,
	clippy::needless_return
)]

use std::collections::VecDeque;
use std::sync::{Arc, Mutex};
use std::time::Instant;

use tokio::sync::{mpsc, oneshot};

use crate::types::{AssistantMessage, AssistantMessageEvent};
use crate::utils::diagnostics::now_ms;

struct EventStreamState<T, R> {
	queue: VecDeque<T>,
	waiters: VecDeque<oneshot::Sender<Option<T>>>,
	done: bool,
	result: Option<R>,
	result_waiters: Vec<oneshot::Sender<R>>,
	is_complete: Box<dyn Fn(&T) -> bool + Send + Sync>,
	extract_result: Box<dyn Fn(&T) -> R + Send + Sync>,
}

/// Generic event stream port matching the reference queue and multi-consumer semantics.
pub struct EventStream<T, R = T> {
	state: Arc<Mutex<EventStreamState<T, R>>>,
}

impl<T, R> Clone for EventStream<T, R> {
	fn clone(&self) -> Self {
		Self {
			state: Arc::clone(&self.state),
		}
	}
}

impl<T, R> EventStream<T, R>
where
	T: Send,
	R: Clone + Send + 'static,
{
	/// Create an event stream with completion and result extraction predicates.
	pub fn new<C, E>(is_complete: C, extract_result: E) -> Self
	where
		C: Fn(&T) -> bool + Send + Sync + 'static,
		E: Fn(&T) -> R + Send + Sync + 'static,
	{
		Self {
			state: Arc::new(Mutex::new(EventStreamState {
				queue: VecDeque::new(),
				waiters: VecDeque::new(),
				done: false,
				result: None,
				result_waiters: Vec::new(),
				is_complete: Box::new(is_complete),
				extract_result: Box::new(extract_result),
			})),
		}
	}

	/// Push an event; ignored after completion.
	pub fn push(&self, event: T) {
		let mut state = self.state.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
		if state.done {
			return;
		}
		if (state.is_complete)(&event) {
			state.done = true;
			let result = (state.extract_result)(&event);
			state.result = Some(result.clone());
			for waiter in state.result_waiters.drain(..) {
				let _ = waiter.send(result.clone());
			}
			if let Some(waiter) = state.waiters.pop_front() {
				let _ = waiter.send(Some(event));
				return;
			}
			state.queue.push_back(event);
			return;
		}
		if let Some(waiter) = state.waiters.pop_front() {
			let _ = waiter.send(Some(event));
		} else {
			state.queue.push_back(event);
		}
	}

	/// End the stream, optionally resolving the final result and waking consumers.
	pub fn end(&self, result: Option<R>) {
		let mut state = self.state.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
		state.done = true;
		if let Some(result) = result {
			state.result = Some(result.clone());
			for waiter in state.result_waiters.drain(..) {
				let _ = waiter.send(result.clone());
			}
		}
		for waiter in state.waiters.drain(..) {
			let _ = waiter.send(None);
		}
	}

	/// Next event, or `None` once the stream is done and queued events are drained.
	pub async fn next(&self) -> Option<T> {
		let receiver = {
			let mut state = self.state.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
			if let Some(event) = state.queue.pop_front() {
				return Some(event);
			}
			if state.done {
				return None;
			}
			let (sender, receiver) = oneshot::channel();
			state.waiters.push_back(sender);
			receiver
		};
		receiver.await.ok().flatten()
	}

	/// The final result, resolving when the stream completes or `end(result)` runs.
	pub async fn result(&self) -> R {
		let receiver = {
			let mut state = self.state.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
			if let Some(result) = &state.result {
				return result.clone();
			}
			let (sender, receiver) = oneshot::channel();
			state.result_waiters.push(sender);
			receiver
		};
		match receiver.await {
			Ok(result) => result,
			Err(_) => std::future::pending().await,
		}
	}
}

/// Event stream of one assistant response.
///
/// The consumer drains events with [`AssistantMessageEventStream::next`] and reads the final
/// message with [`AssistantMessageEventStream::result`]. A stream without a terminal result never
/// resolves `result()`, matching the reference's unresolved promise.
pub struct AssistantMessageEventStream {
	rx: mpsc::UnboundedReceiver<AssistantMessageEvent>,
	result_rx: Option<oneshot::Receiver<AssistantMessage>>,
}

/// Producer half of an [`AssistantMessageEventStream`].
pub struct AssistantMessageEventStreamSender {
	tx: mpsc::UnboundedSender<AssistantMessageEvent>,
	result_tx: Option<oneshot::Sender<AssistantMessage>>,
	done: bool,
	started_at_wall: i64,
	started_at: Instant,
}

/// Create a linked stream sender and consumer.
pub fn create_assistant_message_event_stream() -> (AssistantMessageEventStreamSender, AssistantMessageEventStream) {
	let (tx, rx) = mpsc::unbounded_channel();
	let (result_tx, result_rx) = oneshot::channel();
	(
		AssistantMessageEventStreamSender {
			tx,
			result_tx: Some(result_tx),
			done: false,
			started_at_wall: now_ms(),
			started_at: Instant::now(),
		},
		AssistantMessageEventStream {
			rx,
			result_rx: Some(result_rx),
		},
	)
}

fn is_complete(event: &AssistantMessageEvent) -> bool {
	matches!(
		event,
		AssistantMessageEvent::Done { .. } | AssistantMessageEvent::Error { .. }
	)
}

fn event_message(event: &AssistantMessageEvent) -> Option<&AssistantMessage> {
	match event {
		AssistantMessageEvent::Done { message, .. } => Some(message),
		AssistantMessageEvent::Error { error, .. } => Some(error),
		_ => None,
	}
}

impl AssistantMessageEventStreamSender {
	/// Push one event. Events after the terminal event are ignored.
	pub fn push(&mut self, mut event: AssistantMessageEvent) {
		if self.done {
			return;
		}
		let complete = is_complete(&event);
		self.time(&mut event);
		if complete {
			self.done = true;
			let message = event_message(&event).cloned();
			if let (Some(message), Some(sender)) = (message, self.result_tx.take()) {
				let _ = sender.send(message);
			}
		}
		let _ = self.tx.send(event);
	}

	/// End the stream, optionally resolving the final result.
	pub fn end(&mut self, result: Option<AssistantMessage>) {
		let was_done = self.done;
		self.done = true;
		if let Some(mut message) = result {
			if !was_done && message.duration_ms.is_none() && message.timestamp >= self.started_at_wall {
				message.duration_ms = Some(self.elapsed_ms());
			}
			if let Some(sender) = self.result_tx.take() {
				let _ = sender.send(message);
			}
		}
		// Dropping the sender drains queued events and then reports end of stream.
		// Replacing it with a closed channel keeps `push` a no-op after `end`.
		let (tx, _) = mpsc::unbounded_channel();
		self.tx = tx;
	}

	pub fn is_done(&self) -> bool {
		self.done
	}

	fn time(&self, event: &mut AssistantMessageEvent) {
		if self.done {
			return;
		}
		let message = match event {
			AssistantMessageEvent::Done { message, .. } => message,
			AssistantMessageEvent::Error { error, .. } => error,
			_ => return,
		};
		if message.duration_ms.is_some() || message.timestamp < self.started_at_wall {
			return;
		}
		message.duration_ms = Some(self.elapsed_ms());
	}

	fn elapsed_ms(&self) -> i64 {
		self.started_at.elapsed().as_millis() as i64
	}
}

impl AssistantMessageEventStream {
	/// Next event, or `None` once the producer ended the stream.
	pub async fn next(&mut self) -> Option<AssistantMessageEvent> {
		self.rx.recv().await
	}

	/// The final message, resolved by the terminal event or by `end(message)`.
	pub async fn result(mut self) -> AssistantMessage {
		match self.result_rx.take() {
			Some(receiver) => match receiver.await {
				Ok(message) => message,
				// An ended stream without a result stays unresolved, like the reference promise.
				Err(_) => std::future::pending().await,
			},
			None => std::future::pending().await,
		}
	}
}
