//! Ported from `packages/telemetry/test/metrics.test.ts`: typed metric definitions, snapshots and no-op sharing.

use std::collections::BTreeMap;
use std::sync::Arc;

use rusty_telemetry::{
	AttributeValue, HistogramOptions, InMemoryTelemetryContext, InstrumentOptions, MetricDefinitionKind, MetricKind,
	NOOP_TELEMETRY_CONTEXT, NOOP_TELEMETRY_METRICS, SpanAttributes, SpanOptions, TelemetryContext,
	TelemetryMetricAttributeDefinition, TelemetryMetricDefinition, TelemetryMetrics, create_typed_metrics,
};

fn attributes(pairs: &[(&str, AttributeValue)]) -> SpanAttributes {
	pairs
		.iter()
		.map(|(key, value)| ((*key).to_owned(), value.clone()))
		.collect()
}

fn text(value: &str) -> AttributeValue {
	AttributeValue::String(value.to_owned())
}

fn attribute_definition(required: bool) -> TelemetryMetricAttributeDefinition {
	TelemetryMetricAttributeDefinition {
		description: "Attribute".into(),
		required,
		attribute_type: Some("string".into()),
		cardinality: None,
	}
}

fn metric_definitions() -> Vec<(String, TelemetryMetricDefinition)> {
	vec![
		(
			"network.bytes".into(),
			TelemetryMetricDefinition {
				description: "Encoded bytes".into(),
				unit: Some("By".into()),
				attributes: BTreeMap::from([("direction".to_owned(), attribute_definition(true))]),
				kind: MetricDefinitionKind::Counter,
				boundaries: None,
			},
		),
		(
			"network.active".into(),
			TelemetryMetricDefinition {
				description: "Open links".into(),
				unit: None,
				attributes: BTreeMap::new(),
				kind: MetricDefinitionKind::UpDownCounter,
				boundaries: None,
			},
		),
		(
			"call.duration".into(),
			TelemetryMetricDefinition {
				description: "Call duration".into(),
				unit: Some("ms".into()),
				attributes: BTreeMap::from([("method".to_owned(), attribute_definition(false))]),
				kind: MetricDefinitionKind::Histogram,
				boundaries: Some(vec![1.0, 10.0, 100.0]),
			},
		),
	]
}

#[test]
fn binds_schema_names_kinds_metadata_and_exact_measurement_attributes() {
	let adapter = Arc::new(InMemoryTelemetryContext::new());
	let metrics = create_typed_metrics(adapter.clone(), metric_definitions());
	metrics
		.counter("network.bytes")
		.add(128.0, attributes(&[("direction", text("out"))]));
	metrics
		.up_down_counter("network.active")
		.add(1.0, SpanAttributes::new());
	metrics
		.up_down_counter("network.active")
		.add(-1.0, SpanAttributes::new());
	let span = adapter.start_span(SpanOptions {
		name: "request".into(),
		..SpanOptions::default()
	});
	metrics.histogram("call.duration").record(
		12.0,
		attributes(&[("method", text("read"))]),
		Some(&*span as &dyn TelemetryContext),
	);
	metrics
		.histogram("call.duration")
		.record(13.0, SpanAttributes::new(), None);
	metrics
		.histogram("call.duration")
		.record(14.0, SpanAttributes::new(), Some(&*span as &dyn TelemetryContext));
	let measurements = adapter.get_metrics();
	assert_eq!(measurements[0].kind, MetricKind::Counter);
	assert_eq!(measurements[0].name, "network.bytes");
	assert_eq!(measurements[0].description.as_deref(), Some("Encoded bytes"));
	assert_eq!(measurements[0].unit.as_deref(), Some("By"));
	assert_eq!(measurements[0].value, 128.0);
	assert_eq!(measurements[0].attributes.get("direction"), Some(&text("out")));
	assert_eq!(measurements[3].kind, MetricKind::Histogram);
	assert_eq!(measurements[3].boundaries, Some(vec![1.0, 10.0, 100.0]));
	let span_context = adapter.get_spans()[0].context.clone();
	assert_eq!(measurements[3].context, Some(span_context.clone()));
	assert_eq!(measurements[4].context, None);
	assert_eq!(measurements[5].context, Some(span_context));
	let serialized = serde_json::to_string(&metric_definitions()).expect("metric definitions serialize");
	assert!(!serialized.is_empty());
	span.end();
	// The schema definitions are ordinary serializable data.
	let _ = HistogramOptions {
		instrument: InstrumentOptions::default(),
		boundaries: Some(vec![1.0]),
	};
}

#[test]
fn requires_histogram_attributes_when_the_schema_declares_them() {
	let adapter = Arc::new(InMemoryTelemetryContext::new());
	let metrics = create_typed_metrics(
		adapter.clone(),
		vec![(
			"required".into(),
			TelemetryMetricDefinition {
				description: "Required tag".into(),
				unit: None,
				attributes: BTreeMap::from([("cache".to_owned(), attribute_definition(true))]),
				kind: MetricDefinitionKind::Histogram,
				boundaries: None,
			},
		)],
	);
	metrics
		.histogram("required")
		.record(1.0, attributes(&[("cache", AttributeValue::Bool(true))]), None);
	let measurements = adapter.get_metrics();
	assert_eq!(measurements.len(), 1);
	assert_eq!(
		measurements[0].attributes.get("cache"),
		Some(&AttributeValue::Bool(true))
	);
}

#[test]
fn returns_detached_measurement_snapshots_including_exemplars_and_boundaries() {
	let telemetry = InMemoryTelemetryContext::new();
	let histogram = telemetry.histogram(
		"duration",
		Some(&HistogramOptions {
			instrument: InstrumentOptions::default(),
			boundaries: Some(vec![1.0, 2.0]),
		}),
	);
	let span = telemetry.start_span(SpanOptions {
		name: "request".into(),
		..SpanOptions::default()
	});
	histogram.record(
		1.0,
		attributes(&[("tags", AttributeValue::StringArray(vec!["original".into()]))]),
		Some(&*span as &dyn TelemetryContext),
	);
	span.end();
	let mut measurement = telemetry.get_metrics()[0].clone();
	let context = measurement.context.clone().expect("measurement context");
	measurement.boundaries.as_mut().expect("boundaries").push(3.0);
	measurement
		.attributes
		.insert("tags".into(), AttributeValue::StringArray(vec!["mutated".into()]));
	let mut mutated_context = context;
	mutated_context.insert("rusty-memory-span".into(), "999".into());
	let fresh = &telemetry.get_metrics()[0];
	assert_eq!(fresh.boundaries, Some(vec![1.0, 2.0]));
	assert_eq!(
		fresh.attributes.get("tags"),
		Some(&AttributeValue::StringArray(vec!["original".into()]))
	);
	assert_eq!(fresh.context, Some(telemetry.get_spans()[0].context.clone()));
}

#[test]
fn shares_frozen_no_op_instruments() {
	let options = InstrumentOptions {
		description: None,
		unit: Some("By".into()),
	};
	let metrics: &dyn TelemetryMetrics = &NOOP_TELEMETRY_METRICS;
	let counter = metrics.counter("bytes", Some(&options));
	let active = metrics.up_down_counter("active", Some(&options));
	let histogram = metrics.histogram("duration", None);
	assert!(Arc::ptr_eq(&counter, &metrics.counter("other", None)));
	assert!(Arc::ptr_eq(&active, &metrics.up_down_counter("other", None)));
	assert!(Arc::ptr_eq(&histogram, &metrics.histogram("other", None)));
	let attrs = attributes(&[("direction", text("out"))]);
	counter.add(1.0, attrs.clone());
	active.add(-1.0, attrs.clone());
	histogram.record(1.0, attrs, Some(&NOOP_TELEMETRY_CONTEXT));
}
