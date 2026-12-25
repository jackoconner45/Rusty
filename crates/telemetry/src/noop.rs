//! Port of `packages/telemetry/src/noop.ts`.

use std::sync::{Arc, LazyLock};

use crate::metrics::{
	HistogramOptions, InstrumentOptions, TelemetryCounter, TelemetryHistogram, TelemetryMetrics, TelemetryUpDownCounter,
};
use crate::{
	SpanAttributes, SpanLink, SpanOptions, SpanStatus, StatusError, TelemetryCarrier, TelemetryContext,
	TelemetryContextHandle, TelemetryPropagation, TelemetrySpanHandle,
};

pub struct NoopMetrics;

static NOOP_COUNTER: LazyLock<Arc<dyn TelemetryCounter>> =
	LazyLock::new(|| Arc::new(NoopCounter) as Arc<dyn TelemetryCounter>);
static NOOP_UP_DOWN_COUNTER: LazyLock<Arc<dyn TelemetryUpDownCounter>> =
	LazyLock::new(|| Arc::new(NoopCounter) as Arc<dyn TelemetryUpDownCounter>);
static NOOP_HISTOGRAM: LazyLock<Arc<dyn TelemetryHistogram>> =
	LazyLock::new(|| Arc::new(NoopHistogram) as Arc<dyn TelemetryHistogram>);
static NOOP_METRICS_HANDLE: LazyLock<Arc<dyn TelemetryMetrics>> =
	LazyLock::new(|| Arc::new(NoopMetrics) as Arc<dyn TelemetryMetrics>);

impl TelemetryMetrics for NoopMetrics {
	fn counter(&self, _name: &str, _options: Option<&InstrumentOptions>) -> Arc<dyn TelemetryCounter> {
		NOOP_COUNTER.clone()
	}
	fn up_down_counter(&self, _name: &str, _options: Option<&InstrumentOptions>) -> Arc<dyn TelemetryUpDownCounter> {
		NOOP_UP_DOWN_COUNTER.clone()
	}
	fn histogram(&self, _name: &str, _options: Option<&HistogramOptions>) -> Arc<dyn TelemetryHistogram> {
		NOOP_HISTOGRAM.clone()
	}
}

pub struct NoopCounter;
impl TelemetryCounter for NoopCounter {
	fn add(&self, _value: f64, _attributes: SpanAttributes) {}
}
impl TelemetryUpDownCounter for NoopCounter {
	fn add(&self, _value: f64, _attributes: SpanAttributes) {}
}

pub struct NoopHistogram;
impl TelemetryHistogram for NoopHistogram {
	fn record(&self, _value: f64, _attributes: SpanAttributes, _context: Option<&dyn TelemetryContext>) {}
}

/// Shared instruments that never retain metadata or measurements.
pub static NOOP_TELEMETRY_METRICS: NoopMetrics = NoopMetrics;

pub struct NoopPropagation;
impl TelemetryPropagation for NoopPropagation {
	fn inject(&self, _context: &dyn TelemetryContext) -> Option<TelemetryCarrier> {
		None
	}
	fn extract(&self, _carrier: Option<&TelemetryCarrier>) -> Box<dyn TelemetryContextHandle> {
		Box::new(NoopSpan)
	}
}

/// Shared propagation capability that neither inspects nor retains its inputs.
pub static NOOP_TELEMETRY_PROPAGATION: NoopPropagation = NoopPropagation;

pub struct NoopSpan;

impl TelemetryContext for NoopSpan {
	fn metrics(&self) -> Option<&dyn TelemetryMetrics> {
		Some(&NOOP_TELEMETRY_METRICS)
	}
	fn metrics_arc(&self) -> Option<Arc<dyn TelemetryMetrics>> {
		Some(NOOP_METRICS_HANDLE.clone())
	}
	fn propagation(&self) -> Option<&dyn TelemetryPropagation> {
		Some(&NOOP_TELEMETRY_PROPAGATION)
	}
	fn start_span(&self, _options: SpanOptions) -> Box<dyn TelemetrySpanHandle> {
		Box::new(NoopSpan)
	}
}

impl TelemetrySpanHandle for NoopSpan {
	fn span_id(&self) -> String {
		String::new()
	}
	fn add_link(&self, _link: SpanLink) {}
	fn add_event(&self, _name: &str, _attributes: SpanAttributes) {}
	fn set_attributes(&self, _attributes: SpanAttributes) {}
	fn set_status(&self, _status: SpanStatus) {}
	fn is_settled(&self) -> bool {
		true
	}
	fn end(&self) {}
	fn end_with_error(&self, _error: Option<StatusError>) {}
}

/// Shared telemetry context used when an application does not provide one.
pub static NOOP_TELEMETRY_CONTEXT: NoopSpan = NoopSpan;
