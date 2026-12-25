//! Port of `packages/telemetry/src/memory.ts`.

use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Instant, SystemTime, UNIX_EPOCH};

use indexmap::IndexMap;
use serde_json::Value;

use crate::metrics::{
	HistogramOptions, InstrumentOptions, MetricDefinitionKind, TelemetryCounter, TelemetryHistogram, TelemetryMetrics,
	TelemetryUpDownCounter,
};
use crate::{
	AttributeValue, MetricKind, MetricQuery, SpanAttributes, SpanLink, SpanOptions, SpanStatus, StatusError,
	StoredMetric, StoredSpan, StoredTrace, TelemetryCarrier, TelemetryContext, TelemetryContextHandle,
	TelemetryPropagation, TelemetrySpanHandle, TelemetryStore, TraceQuery,
};

#[derive(Clone, Debug, PartialEq)]
pub struct RecordedTelemetryEvent {
	pub name: String,
	pub attributes: SpanAttributes,
}

#[derive(Clone, Debug, PartialEq)]
pub struct RecordedTelemetryLink {
	pub context: TelemetryCarrier,
	pub attributes: SpanAttributes,
}

#[derive(Clone, Debug, PartialEq)]
pub struct RecordedTelemetrySpan {
	pub id: u64,
	pub parent_id: Option<u64>,
	pub context: TelemetryCarrier,
	pub parent_context: Option<TelemetryCarrier>,
	pub links: Vec<RecordedTelemetryLink>,
	pub name: String,
	pub attributes: SpanAttributes,
	pub events: Vec<RecordedTelemetryEvent>,
	pub status: SpanStatus,
	pub settled: bool,
	pub end_sequence: Option<u64>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct RecordedTelemetryMeasurement {
	pub kind: MetricKind,
	pub name: String,
	pub description: Option<String>,
	pub unit: Option<String>,
	pub boundaries: Option<Vec<f64>>,
	pub value: f64,
	pub attributes: SpanAttributes,
	pub context: Option<TelemetryCarrier>,
}

struct MutableEvent {
	time_ms: f64,
	name: String,
	attributes: SpanAttributes,
}

struct MutableSpan {
	started_ms: f64,
	clock: Instant,
	ended_ms: Option<f64>,
	id: u64,
	parent_id: Option<u64>,
	context: TelemetryCarrier,
	parent_context: Option<TelemetryCarrier>,
	links: Vec<RecordedTelemetryLink>,
	name: String,
	attributes: SpanAttributes,
	events: Vec<MutableEvent>,
	status: SpanStatus,
	explicit_status: bool,
	settled: bool,
	end_sequence: Option<u64>,
}

struct IntervalMeasurement {
	interval_ms: f64,
	measurement: RecordedTelemetryMeasurement,
}

struct State {
	scope: String,
	spans: Vec<MutableSpan>,
	measurements: Vec<IntervalMeasurement>,
	next_span_id: u64,
	next_end_sequence: u64,
}

/// How far the anchored clock may part from wall time before it is anchored anew.
const TOLERANCE_MS: f64 = 10.0;

struct ClockAnchor {
	instant: Instant,
	wall_ms: f64,
}

fn clock_anchor() -> &'static Mutex<ClockAnchor> {
	static ANCHOR: OnceLock<Mutex<ClockAnchor>> = OnceLock::new();
	ANCHOR.get_or_init(|| {
		Mutex::new(ClockAnchor {
			instant: Instant::now(),
			wall_ms: system_now_ms(),
		})
	})
}

fn system_now_ms() -> f64 {
	SystemTime::now()
		.duration_since(UNIX_EPOCH)
		.map(|value| value.as_secs_f64() * 1000.0)
		.unwrap_or(0.0)
}

fn microseconds(ms: f64) -> f64 {
	(ms * 1000.0).round() / 1000.0
}

/// Now as milliseconds since the epoch, rounded to the microsecond, from a monotonic clock
/// anchored to wall time.
pub fn telemetry_now() -> f64 {
	let wall = system_now_ms();
	let mut anchor = clock_anchor().lock().unwrap_or_else(|poisoned| poisoned.into_inner());
	let elapsed = anchor.instant.elapsed().as_secs_f64() * 1000.0;
	let mut now = anchor.wall_ms + elapsed;
	if (now - wall).abs() > TOLERANCE_MS {
		anchor.wall_ms = wall - elapsed;
		now = wall;
	}
	microseconds(now)
}

fn copy_attributes(attributes: &SpanAttributes) -> SpanAttributes {
	attributes.clone()
}

fn copy_status(status: &SpanStatus) -> SpanStatus {
	status.clone()
}

fn new_scope() -> String {
	static COUNTER: AtomicU64 = AtomicU64::new(0);
	let nanos = SystemTime::now()
		.duration_since(UNIX_EPOCH)
		.map(|value| value.as_nanos())
		.unwrap_or(0);
	let count = COUNTER.fetch_add(1, Ordering::Relaxed) as u128;
	let raw = nanos ^ (count.wrapping_mul(0x9e37_79b9_7f4a_7c15u128) << 64);
	let hex = format!("{raw:032x}");
	format!(
		"{}-{}-4{}-{}-{}",
		&hex[0..8],
		&hex[8..12],
		&hex[13..16],
		&hex[16..20],
		&hex[20..32]
	)
}

fn carrier_id(carrier: &TelemetryCarrier) -> String {
	format!(
		"{}:{}",
		carrier.get("rusty-memory-scope").map(String::as_str).unwrap_or(""),
		carrier.get("rusty-memory-span").map(String::as_str).unwrap_or("")
	)
}

fn trace_of(carrier: &TelemetryCarrier) -> String {
	carrier.get("rusty-memory-trace").cloned().unwrap_or_default()
}

fn scalar_eq(left: &AttributeValue, right: &AttributeValue) -> bool {
	left == right
}

/// Backend-neutral reference implementation that records spans in process memory.
#[derive(Clone)]
pub struct InMemoryTelemetryContext {
	state: Arc<Mutex<State>>,
}

#[derive(Clone)]
pub struct InMemoryMetrics {
	state: Arc<Mutex<State>>,
}

#[derive(Clone)]
pub struct InMemoryPropagation {
	state: Arc<Mutex<State>>,
}

/// Handle for one in-memory span; dropping it settles the span.
pub struct InMemorySpanHandle {
	state: Arc<Mutex<State>>,
	context: TelemetryCarrier,
	index: Option<usize>,
	metrics: InMemoryMetrics,
	propagation: InMemoryPropagation,
}

impl Default for InMemoryTelemetryContext {
	fn default() -> Self {
		Self::new()
	}
}

impl InMemoryTelemetryContext {
	/// Returns a detached carrier for a known span or extracted parent, including settled spans.
	pub fn inject(&self, context: &dyn TelemetryContext) -> Option<TelemetryCarrier> {
		context.carrier()
	}

	/// Missing or non-string carrier identities fall back to this recorder's root context.
	pub fn extract(&self, carrier: Option<&TelemetryCarrier>) -> Box<dyn TelemetryContextHandle> {
		TelemetryPropagation::extract(self, carrier)
	}

	pub fn new() -> Self {
		Self {
			state: Arc::new(Mutex::new(State {
				scope: new_scope(),
				spans: Vec::new(),
				measurements: Vec::new(),
				next_span_id: 1,
				next_end_sequence: 1,
			})),
		}
	}

	fn start(
		&self,
		parent: Option<(TelemetryCarrier, Option<u64>)>,
		options: SpanOptions,
	) -> Box<dyn TelemetrySpanHandle> {
		let mut state = self.state.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
		let id = state.next_span_id;
		state.next_span_id += 1;
		let (parent_context, parent_id, trace_id) = match &parent {
			Some((context, local_id)) => (
				Some(context.clone()),
				*local_id,
				context
					.get("rusty-memory-trace")
					.cloned()
					.unwrap_or_else(|| format!("{}:{id}", state.scope)),
			),
			None => (None, None, format!("{}:{id}", state.scope)),
		};
		let mut context = TelemetryCarrier::new();
		context.insert(String::from("rusty-memory-scope"), state.scope.clone());
		context.insert(String::from("rusty-memory-span"), id.to_string());
		context.insert(String::from("rusty-memory-trace"), trace_id);
		let links = options
			.links
			.iter()
			.filter_map(|link| {
				link.context.clone().map(|carrier| RecordedTelemetryLink {
					context: carrier,
					attributes: copy_attributes(&link.attributes),
				})
			})
			.collect();
		let index = state.spans.len();
		state.spans.push(MutableSpan {
			started_ms: telemetry_now(),
			clock: Instant::now(),
			ended_ms: None,
			id,
			parent_id,
			context: context.clone(),
			parent_context,
			links,
			name: options.name,
			attributes: copy_attributes(&options.attributes),
			events: Vec::new(),
			status: SpanStatus::Ok,
			explicit_status: false,
			settled: false,
			end_sequence: None,
		});
		Box::new(InMemorySpanHandle {
			state: self.state.clone(),
			context,
			index: Some(index),
			metrics: InMemoryMetrics {
				state: self.state.clone(),
			},
			propagation: InMemoryPropagation {
				state: self.state.clone(),
			},
		})
	}

	fn start_inert(&self, context: TelemetryCarrier) -> Box<dyn TelemetrySpanHandle> {
		Box::new(InMemorySpanHandle {
			state: self.state.clone(),
			context,
			index: None,
			metrics: InMemoryMetrics {
				state: self.state.clone(),
			},
			propagation: InMemoryPropagation {
				state: self.state.clone(),
			},
		})
	}
}

impl TelemetryContext for InMemoryTelemetryContext {
	fn metrics(&self) -> Option<&dyn TelemetryMetrics> {
		Some(self)
	}
	fn metrics_arc(&self) -> Option<Arc<dyn TelemetryMetrics>> {
		Some(Arc::new(InMemoryMetrics {
			state: self.state.clone(),
		}))
	}
	fn propagation(&self) -> Option<&dyn TelemetryPropagation> {
		Some(self)
	}
	fn start_span(&self, options: SpanOptions) -> Box<dyn TelemetrySpanHandle> {
		self.start(None, options)
	}
}

impl TelemetryMetrics for InMemoryTelemetryContext {
	fn counter(&self, name: &str, options: Option<&InstrumentOptions>) -> Arc<dyn TelemetryCounter> {
		InMemoryMetrics {
			state: self.state.clone(),
		}
		.counter(name, options)
	}
	fn up_down_counter(&self, name: &str, options: Option<&InstrumentOptions>) -> Arc<dyn TelemetryUpDownCounter> {
		InMemoryMetrics {
			state: self.state.clone(),
		}
		.up_down_counter(name, options)
	}
	fn histogram(&self, name: &str, options: Option<&HistogramOptions>) -> Arc<dyn TelemetryHistogram> {
		InMemoryMetrics {
			state: self.state.clone(),
		}
		.histogram(name, options)
	}
}

impl TelemetryPropagation for InMemoryTelemetryContext {
	fn inject(&self, context: &dyn TelemetryContext) -> Option<TelemetryCarrier> {
		context.carrier()
	}
	fn extract(&self, carrier: Option<&TelemetryCarrier>) -> Box<dyn TelemetryContextHandle> {
		InMemoryPropagation {
			state: self.state.clone(),
		}
		.extract(carrier)
	}
}

impl TelemetryPropagation for InMemoryPropagation {
	fn inject(&self, context: &dyn TelemetryContext) -> Option<TelemetryCarrier> {
		context.carrier()
	}
	fn extract(&self, carrier: Option<&TelemetryCarrier>) -> Box<dyn TelemetryContextHandle> {
		let Some(carrier) = carrier else {
			return Box::new(InMemoryExtractedContext::root(self.state.clone()));
		};
		let (Some(scope), Some(span), Some(trace)) = (
			carrier.get("rusty-memory-scope"),
			carrier.get("rusty-memory-span"),
			carrier.get("rusty-memory-trace"),
		) else {
			return Box::new(InMemoryExtractedContext::root(self.state.clone()));
		};
		let _ = trace;
		let local_id = {
			let state = self.state.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
			if &state.scope == scope {
				span.parse::<u64>().ok()
			} else {
				None
			}
		};
		Box::new(InMemoryExtractedContext::with_parent(
			self.state.clone(),
			Some((carrier.clone(), local_id)),
		))
	}
}

/// A context extracted from a carrier.
struct InMemoryExtractedContext {
	state: Arc<Mutex<State>>,
	parent: Option<(TelemetryCarrier, Option<u64>)>,
	metrics: InMemoryMetrics,
	propagation: InMemoryPropagation,
}

impl InMemoryExtractedContext {
	fn with_parent(state: Arc<Mutex<State>>, parent: Option<(TelemetryCarrier, Option<u64>)>) -> Self {
		Self {
			metrics: InMemoryMetrics { state: state.clone() },
			propagation: InMemoryPropagation { state: state.clone() },
			state,
			parent,
		}
	}

	fn root(state: Arc<Mutex<State>>) -> Self {
		Self::with_parent(state, None)
	}
}

impl TelemetryContext for InMemoryExtractedContext {
	fn metrics(&self) -> Option<&dyn TelemetryMetrics> {
		Some(&self.metrics)
	}
	fn metrics_arc(&self) -> Option<Arc<dyn TelemetryMetrics>> {
		Some(Arc::new(self.metrics.clone()))
	}
	fn propagation(&self) -> Option<&dyn TelemetryPropagation> {
		Some(&self.propagation)
	}
	fn start_span(&self, options: SpanOptions) -> Box<dyn TelemetrySpanHandle> {
		let context = InMemoryTelemetryContext {
			state: self.state.clone(),
		};
		context.start(self.parent.clone(), options)
	}
	fn carrier(&self) -> Option<TelemetryCarrier> {
		self.parent.as_ref().map(|(carrier, _)| carrier.clone())
	}
}

impl TelemetryContext for InMemorySpanHandle {
	fn metrics(&self) -> Option<&dyn TelemetryMetrics> {
		Some(&self.metrics)
	}
	fn metrics_arc(&self) -> Option<Arc<dyn TelemetryMetrics>> {
		Some(Arc::new(self.metrics.clone()))
	}
	fn propagation(&self) -> Option<&dyn TelemetryPropagation> {
		Some(&self.propagation)
	}
	fn start_span(&self, options: SpanOptions) -> Box<dyn TelemetrySpanHandle> {
		if self.is_settled() {
			return InMemoryTelemetryContext {
				state: self.state.clone(),
			}
			.start_inert(self.context.clone());
		}
		let context = InMemoryTelemetryContext {
			state: self.state.clone(),
		};
		let Some(index) = self.index else {
			return context.start_inert(self.context.clone());
		};
		let local_id = {
			let state = self.state.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
			state.spans[index].id
		};
		context.start(Some((self.context.clone(), Some(local_id))), options)
	}
	fn carrier(&self) -> Option<TelemetryCarrier> {
		Some(self.context.clone())
	}
}

impl TelemetrySpanHandle for InMemorySpanHandle {
	fn span_id(&self) -> String {
		carrier_id(&self.context)
	}
	fn add_link(&self, link: SpanLink) {
		let Some(index) = self.index else { return };
		let mut state = self.state.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
		let span = &mut state.spans[index];
		if span.settled {
			return;
		}
		if let Some(context) = link.context {
			span.links.push(RecordedTelemetryLink {
				context,
				attributes: copy_attributes(&link.attributes),
			});
		}
	}
	fn add_event(&self, name: &str, attributes: SpanAttributes) {
		let Some(index) = self.index else { return };
		let mut state = self.state.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
		let span = &mut state.spans[index];
		if span.settled {
			return;
		}
		let time_ms = microseconds(span.clock.elapsed().as_secs_f64() * 1000.0);
		span.events.push(MutableEvent {
			time_ms,
			name: name.to_string(),
			attributes: copy_attributes(&attributes),
		});
	}
	fn set_attributes(&self, attributes: SpanAttributes) {
		let Some(index) = self.index else { return };
		let mut state = self.state.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
		let span = &mut state.spans[index];
		if span.settled {
			return;
		}
		for (name, value) in attributes {
			span.attributes.insert(name, value);
		}
	}
	fn set_status(&self, status: SpanStatus) {
		let Some(index) = self.index else { return };
		let mut state = self.state.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
		let span = &mut state.spans[index];
		if span.settled {
			return;
		}
		span.status = copy_status(&status);
		span.explicit_status = true;
	}
	fn is_settled(&self) -> bool {
		let Some(index) = self.index else { return true };
		let state = self.state.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
		state.spans[index].settled
	}
	fn end(&self) {
		let Some(index) = self.index else { return };
		let mut state = self.state.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
		if state.spans[index].settled {
			return;
		}
		state.spans[index].settled = true;
		let end_sequence = state.next_end_sequence;
		state.next_end_sequence += 1;
		state.spans[index].end_sequence = Some(end_sequence);
		let span = &mut state.spans[index];
		span.ended_ms = Some(microseconds(
			span.started_ms + span.clock.elapsed().as_secs_f64() * 1000.0,
		));
	}
	fn end_with_error(&self, error: Option<StatusError>) {
		let Some(index) = self.index else { return };
		{
			let mut state = self.state.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
			let span = &mut state.spans[index];
			if span.settled || span.explicit_status {
				drop(state);
				self.end();
				return;
			}
			span.status = SpanStatus::Error { error };
		}
		self.end();
	}
}

impl Drop for InMemorySpanHandle {
	fn drop(&mut self) {
		self.end();
	}
}

struct InMemoryInstrument {
	state: Arc<Mutex<State>>,
	kind: MetricKind,
	name: String,
	description: Option<String>,
	unit: Option<String>,
	boundaries: Option<Vec<f64>>,
}

impl InMemoryInstrument {
	fn record_value(&self, value: f64, attributes: SpanAttributes, context: Option<&dyn TelemetryContext>) {
		let carrier = context.and_then(|context| context.carrier());
		let interval_ms = (system_now_ms() / 10_000.0).floor() * 10_000.0;
		let mut state = self.state.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
		state.measurements.push(IntervalMeasurement {
			interval_ms,
			measurement: RecordedTelemetryMeasurement {
				kind: self.kind,
				name: self.name.clone(),
				description: self.description.clone(),
				unit: self.unit.clone(),
				boundaries: self.boundaries.clone(),
				value,
				attributes: copy_attributes(&attributes),
				context: carrier,
			},
		});
	}
}

impl TelemetryCounter for InMemoryInstrument {
	fn add(&self, value: f64, attributes: SpanAttributes) {
		self.record_value(value, attributes, None);
	}
}

impl TelemetryUpDownCounter for InMemoryInstrument {
	fn add(&self, value: f64, attributes: SpanAttributes) {
		self.record_value(value, attributes, None);
	}
}

impl TelemetryHistogram for InMemoryInstrument {
	fn record(&self, value: f64, attributes: SpanAttributes, context: Option<&dyn TelemetryContext>) {
		self.record_value(value, attributes, context);
	}
}

fn make_instrument(
	state: &Arc<Mutex<State>>,
	kind: MetricKind,
	name: &str,
	description: Option<String>,
	unit: Option<String>,
	boundaries: Option<Vec<f64>>,
) -> Arc<InMemoryInstrument> {
	Arc::new(InMemoryInstrument {
		state: state.clone(),
		kind,
		name: name.to_string(),
		description,
		unit,
		boundaries,
	})
}

impl TelemetryMetrics for InMemoryMetrics {
	fn counter(&self, name: &str, options: Option<&InstrumentOptions>) -> Arc<dyn TelemetryCounter> {
		make_instrument(
			&self.state,
			MetricKind::Counter,
			name,
			options.and_then(|options| options.description.clone()),
			options.and_then(|options| options.unit.clone()),
			None,
		)
	}
	fn up_down_counter(&self, name: &str, options: Option<&InstrumentOptions>) -> Arc<dyn TelemetryUpDownCounter> {
		make_instrument(
			&self.state,
			MetricKind::UpDownCounter,
			name,
			options.and_then(|options| options.description.clone()),
			options.and_then(|options| options.unit.clone()),
			None,
		)
	}
	fn histogram(&self, name: &str, options: Option<&HistogramOptions>) -> Arc<dyn TelemetryHistogram> {
		make_instrument(
			&self.state,
			MetricKind::Histogram,
			name,
			options.and_then(|options| options.instrument.description.clone()),
			options.and_then(|options| options.instrument.unit.clone()),
			options.and_then(|options| options.boundaries.clone()),
		)
	}
}

impl InMemoryTelemetryContext {
	fn stored_spans(&self) -> Vec<StoredSpan> {
		let state = self.state.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
		let mut spans: Vec<StoredSpan> = state
			.spans
			.iter()
			.filter(|span| span.settled)
			.map(|span| StoredSpan {
				id: carrier_id(&span.context),
				trace_id: trace_of(&span.context),
				parent_id: span.parent_context.as_ref().map(carrier_id),
				name: span.name.clone(),
				started_ms: span.started_ms,
				ended_ms: span.ended_ms.unwrap_or(span.started_ms),
				attributes: copy_attributes(&span.attributes),
				events: span
					.events
					.iter()
					.map(|event| crate::StoredEvent {
						name: event.name.clone(),
						time_ms: event.time_ms,
						attributes: copy_attributes(&event.attributes),
					})
					.collect(),
				links: span
					.links
					.iter()
					.map(|link| crate::StoredLink {
						trace_id: trace_of(&link.context),
						span_id: carrier_id(&link.context),
						attributes: copy_attributes(&link.attributes),
					})
					.collect(),
				status: copy_status(&span.status),
			})
			.collect();
		spans.sort_by(|left, right| {
			left.started_ms
				.partial_cmp(&right.started_ms)
				.unwrap_or(std::cmp::Ordering::Equal)
				.then_with(|| left.id.cmp(&right.id))
		});
		spans
	}

	/// Returns detached snapshots in span-start order.
	pub fn get_spans(&self) -> Vec<RecordedTelemetrySpan> {
		let state = self.state.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
		state
			.spans
			.iter()
			.map(|span| RecordedTelemetrySpan {
				id: span.id,
				parent_id: span.parent_id,
				context: span.context.clone(),
				parent_context: span.parent_context.clone(),
				links: span.links.clone(),
				name: span.name.clone(),
				attributes: copy_attributes(&span.attributes),
				events: span
					.events
					.iter()
					.map(|event| RecordedTelemetryEvent {
						name: event.name.clone(),
						attributes: copy_attributes(&event.attributes),
					})
					.collect(),
				status: copy_status(&span.status),
				settled: span.settled,
				end_sequence: span.end_sequence,
			})
			.collect()
	}

	/// Returns detached measurements in recording order, without aggregation.
	pub fn get_metrics(&self) -> Vec<RecordedTelemetryMeasurement> {
		let state = self.state.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
		state
			.measurements
			.iter()
			.map(|entry| entry.measurement.clone())
			.collect()
	}
}

impl TelemetryStore for InMemoryTelemetryContext {
	fn get_trace(&self, trace_id: &str) -> Option<StoredTrace> {
		let spans: Vec<StoredSpan> = self
			.stored_spans()
			.into_iter()
			.filter(|span| span.trace_id == trace_id)
			.collect();
		if spans.is_empty() {
			None
		} else {
			Some(StoredTrace {
				trace_id: trace_id.to_string(),
				spans,
			})
		}
	}

	fn find_traces(&self, query: TraceQuery) -> (Vec<StoredTrace>, Option<String>) {
		let limit = query.limit.unwrap_or(20);
		let after = query.cursor.as_ref().and_then(|cursor| {
			serde_json::from_str::<Vec<Value>>(cursor).ok().and_then(|values| {
				let start = values.first()?.as_f64()?;
				let trace_id = values.get(1)?.as_str()?.to_string();
				Some((start, trace_id))
			})
		});
		let mut grouped: IndexMap<String, Vec<StoredSpan>> = IndexMap::new();
		for span in self.stored_spans() {
			grouped.entry(span.trace_id.clone()).or_default().push(span);
		}
		let mut matching: Vec<StoredTrace> = grouped
			.into_iter()
			.filter_map(|(trace_id, spans)| {
				let first = spans.first()?;
				if query.name.as_ref().is_some_and(|name| &first.name != name) {
					return None;
				}
				if query.start_min.is_some_and(|min| first.started_ms < min) {
					return None;
				}
				if query.start_max.is_some_and(|max| first.started_ms > max) {
					return None;
				}
				if let Some((after_start, after_trace)) = &after
					&& !(first.started_ms < *after_start
						|| (first.started_ms == *after_start && trace_id > *after_trace))
				{
					return None;
				}
				if query.errors && !spans.iter().any(|span| matches!(span.status, SpanStatus::Error { .. })) {
					return None;
				}
				if !query.attributes.is_empty()
					&& !spans.iter().any(|span| {
						query.attributes.iter().all(|(key, value)| {
							span.attributes
								.get(key)
								.is_some_and(|span_value| scalar_eq(span_value, value))
						})
					}) {
					return None;
				}
				Some(StoredTrace { trace_id, spans })
			})
			.collect();
		matching.sort_by(|left, right| {
			let left_start = left.spans.first().map(|span| span.started_ms).unwrap_or(0.0);
			let right_start = right.spans.first().map(|span| span.started_ms).unwrap_or(0.0);
			right_start
				.partial_cmp(&left_start)
				.unwrap_or(std::cmp::Ordering::Equal)
				.then_with(|| left.trace_id.cmp(&right.trace_id))
		});
		let cursor = if matching.len() > limit {
			matching.get(limit - 1).and_then(|trace| {
				trace.spans.first().map(|span| {
					serde_json::to_string(&Value::Array(vec![
						Value::from(span.started_ms),
						Value::String(trace.trace_id.clone()),
					]))
					.unwrap_or_default()
				})
			})
		} else {
			None
		};
		matching.truncate(limit);
		(matching, cursor)
	}

	fn find_metrics(&self, query: MetricQuery) -> Vec<StoredMetric> {
		let state = self.state.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
		state
			.measurements
			.iter()
			.filter(|entry| {
				entry.measurement.name == query.name
					&& query.start_min.is_none_or(|min| entry.interval_ms >= min)
					&& query.start_max.is_none_or(|max| entry.interval_ms <= max)
					&& query.attributes.iter().all(|(key, value)| {
						entry
							.measurement
							.attributes
							.get(key)
							.is_some_and(|metric_value| scalar_eq(metric_value, value))
					})
			})
			.map(|entry| StoredMetric {
				interval_ms: entry.interval_ms,
				name: entry.measurement.name.clone(),
				kind: entry.measurement.kind,
				unit: entry.measurement.unit.clone(),
				attributes: copy_attributes(&entry.measurement.attributes),
				count: 1.0,
				sum: entry.measurement.value,
				min: entry.measurement.value,
				max: entry.measurement.value,
			})
			.collect()
	}
}

impl From<MetricDefinitionKind> for MetricKind {
	fn from(kind: MetricDefinitionKind) -> Self {
		match kind {
			MetricDefinitionKind::Counter => MetricKind::Counter,
			MetricDefinitionKind::UpDownCounter => MetricKind::UpDownCounter,
			MetricDefinitionKind::Histogram => MetricKind::Histogram,
		}
	}
}
