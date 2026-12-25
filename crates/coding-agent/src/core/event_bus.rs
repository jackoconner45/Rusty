//! Port of `packages/coding-agent/src/core/event-bus.ts`.

use std::collections::HashMap;
use std::sync::{Arc, Mutex};

type Handler = Arc<dyn Fn(&serde_json::Value) + Send + Sync>;
type Listeners = HashMap<String, Vec<(u64, Handler)>>;

#[derive(Clone, Default)]
pub struct EventBus {
	handlers: Arc<Mutex<Listeners>>,
	next_id: Arc<Mutex<u64>>,
}

/// Unsubscribes a listener.
pub struct EventSubscription {
	bus: EventBus,
	channel: String,
	id: u64,
}

impl Drop for EventSubscription {
	fn drop(&mut self) {
		self.bus.unsubscribe(&self.channel, self.id);
	}
}

impl EventBus {
	pub fn new() -> Self {
		Self::default()
	}

	pub fn emit(&self, channel: &str, data: &serde_json::Value) {
		let handlers: Vec<Handler> = self
			.handlers
			.lock()
			.unwrap()
			.get(channel)
			.map(|listeners| listeners.iter().map(|(_, handler)| handler.clone()).collect())
			.unwrap_or_default();
		for handler in handlers {
			handler(data);
		}
	}

	pub fn on(&self, channel: &str, handler: impl Fn(&serde_json::Value) + Send + Sync + 'static) -> EventSubscription {
		let mut next_id = self.next_id.lock().unwrap();
		let id = *next_id;
		*next_id += 1;
		self.handlers
			.lock()
			.unwrap()
			.entry(channel.to_string())
			.or_default()
			.push((id, Arc::new(handler)));
		EventSubscription {
			bus: self.clone(),
			channel: channel.to_string(),
			id,
		}
	}

	/// Remove every listener.
	pub fn clear(&self) {
		self.handlers.lock().unwrap().clear();
	}

	fn unsubscribe(&self, channel: &str, id: u64) {
		let mut handlers = self.handlers.lock().unwrap();
		if let Some(listeners) = handlers.get_mut(channel) {
			listeners.retain(|(listener_id, _)| *listener_id != id);
		}
	}
}

#[cfg(test)]
mod tests {
	use std::sync::atomic::{AtomicUsize, Ordering};

	use super::*;

	#[test]
	fn emits_and_unsubscribes() {
		let bus = EventBus::new();
		let count = Arc::new(AtomicUsize::new(0));
		let seen = count.clone();
		let subscription = bus.on("test", move |_| {
			seen.fetch_add(1, Ordering::SeqCst);
		});
		bus.emit("test", &serde_json::json!(1));
		assert_eq!(count.load(Ordering::SeqCst), 1);
		drop(subscription);
		bus.emit("test", &serde_json::json!(2));
		assert_eq!(count.load(Ordering::SeqCst), 1);
	}

	#[test]
	fn clear_removes_listeners() {
		let bus = EventBus::new();
		let count = Arc::new(AtomicUsize::new(0));
		let seen = count.clone();
		let _subscription = bus.on("test", move |_| {
			seen.fetch_add(1, Ordering::SeqCst);
		});
		bus.clear();
		bus.emit("test", &serde_json::json!(1));
		assert_eq!(count.load(Ordering::SeqCst), 0);
	}
}
