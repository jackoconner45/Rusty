//! Ported from `packages/telemetry/test/conformance.test.ts`: the in-memory adapter against the shared suite.

use std::sync::Arc;

use rusty_telemetry::testing::{
	TelemetryAdapterFixture, TelemetryAdapterFixtureFactory, create_telemetry_adapter_conformance,
};
use rusty_telemetry::{
	AttributeValue, InMemoryTelemetryContext, SpanAttributes, SpanOptions, TelemetryContext, TelemetryMetrics,
	TelemetryPropagation,
};

fn fixture() -> TelemetryAdapterFixture {
	let context = Arc::new(InMemoryTelemetryContext::new());
	let context_for_spans = context.clone();
	let context_for_metrics = context.clone();
	let context_handle: Arc<dyn TelemetryContext> = context.clone();
	let propagation: Arc<dyn TelemetryPropagation> = context.clone();
	let metrics: Arc<dyn TelemetryMetrics> = context.clone();
	TelemetryAdapterFixture {
		context: context_handle,
		propagation: Some(propagation),
		metrics: Some(metrics),
		get_metrics: Some(Arc::new(move || context_for_metrics.get_metrics())),
		get_spans: Arc::new(move || context_for_spans.get_spans()),
		dispose: None,
	}
}

#[test]
fn in_memory_telemetry_context_conformance() {
	let factory: TelemetryAdapterFixtureFactory = Arc::new(fixture);
	let cases = create_telemetry_adapter_conformance(factory);
	assert!(!cases.is_empty());
	for case in &cases {
		eprintln!("{} > {}", case.group, case.name);
		case.run();
	}
}

#[test]
fn returns_detached_snapshots_without_exposing_mutable_recording_state() {
	let context = InMemoryTelemetryContext::new();
	let mut attributes = SpanAttributes::new();
	attributes.insert("tags".into(), AttributeValue::StringArray(vec!["initial".into()]));
	let span = context.start_span(SpanOptions {
		name: "snapshot".into(),
		attributes,
		links: Vec::new(),
	});
	span.add_event(
		"event",
		SpanAttributes::from([("value".to_string(), AttributeValue::Number(1.0))]),
	);
	let open = &context.get_spans()[0];
	assert!(!open.settled);
	assert_eq!(open.end_sequence, None);
	span.end();
	let first = context.get_spans()[0].clone();
	assert!(first.settled);
	assert_eq!(first.end_sequence, Some(1));
	let mut snapshot = context.get_spans();
	if let AttributeValue::StringArray(tags) = snapshot[0].attributes.get_mut("tags").expect("tags") {
		*tags = vec!["mutated".into()];
	}
	if let AttributeValue::Number(value) = snapshot[0].events[0].attributes.get_mut("value").expect("value") {
		*value = 2.0;
	}
	let second = &context.get_spans()[0];
	assert_eq!(
		second.attributes.get("tags"),
		Some(&AttributeValue::StringArray(vec!["initial".into()]))
	);
	assert_eq!(second.events.len(), 1);
	assert_eq!(
		second.events[0].attributes.get("value"),
		Some(&AttributeValue::Number(1.0))
	);
}
