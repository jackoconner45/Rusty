//! Ported reference tests for the in-memory telemetry adapter.

use std::sync::Arc;

use rusty_telemetry::{
	AttributeValue, InMemoryTelemetryContext, MetricQuery, SpanAttributes, SpanLink, SpanOptions, SpanStatus,
	StatusError, TelemetryContext, TelemetryMetrics, TelemetryStore, TraceQuery, render_trace,
};

fn attributes(pairs: &[(&str, AttributeValue)]) -> SpanAttributes {
	pairs
		.iter()
		.map(|(name, value)| (name.to_string(), value.clone()))
		.collect()
}

fn text(value: &str) -> AttributeValue {
	AttributeValue::String(value.to_string())
}

#[test]
fn records_nested_spans_events_links_and_status() {
	let context = InMemoryTelemetryContext::new();
	let parent = context.start_span(SpanOptions {
		name: String::from("parent"),
		attributes: attributes(&[("start", text("value"))]),
		links: Vec::new(),
	});
	parent.set_attributes(attributes(&[("count", AttributeValue::Number(1.0))]));
	parent.add_event("first", attributes(&[("index", AttributeValue::Number(1.0))]));
	let child = parent.start_span(SpanOptions {
		name: String::from("child"),
		..SpanOptions::default()
	});
	child.add_link(SpanLink {
		context: parent.carrier(),
		attributes: attributes(&[("reason", text("test"))]),
	});
	child.end();
	parent.set_status(SpanStatus::Error {
		error: Some(StatusError {
			name: String::from("Expected"),
			message: String::from("boom"),
		}),
	});
	parent.end();

	let spans = context.get_spans();
	assert_eq!(spans.len(), 2);
	assert_eq!(spans[0].name, "parent");
	assert_eq!(spans[0].parent_id, None);
	assert_eq!(spans[0].attributes.get("count"), Some(&AttributeValue::Number(1.0)));
	assert_eq!(spans[0].events.len(), 1);
	assert!(matches!(spans[0].status, SpanStatus::Error { .. }));
	assert_eq!(spans[1].parent_id, Some(spans[0].id));
	assert_eq!(spans[1].links.len(), 1);
	assert_eq!(spans[1].links[0].context, spans[0].context);
}

#[test]
fn calls_after_settlement_are_inert() {
	let context = InMemoryTelemetryContext::new();
	let span = context.start_span(SpanOptions {
		name: String::from("settled"),
		attributes: attributes(&[("value", text("initial"))]),
		links: Vec::new(),
	});
	span.end();
	span.set_attributes(attributes(&[("value", text("late"))]));
	span.add_event("late", SpanAttributes::new());
	span.set_status(SpanStatus::Error { error: None });
	let _late_child = span.start_span(SpanOptions {
		name: String::from("late-child"),
		..SpanOptions::default()
	});
	let spans = context.get_spans();
	assert_eq!(spans.len(), 1);
	assert_eq!(spans[0].attributes.get("value"), Some(&text("initial")));
	assert!(spans[0].events.is_empty());
	assert_eq!(spans[0].status, SpanStatus::Ok);
}

#[test]
fn drop_settles_span_and_explicit_error_is_kept() {
	let context = InMemoryTelemetryContext::new();
	{
		let _open = context.start_span(SpanOptions {
			name: String::from("dropped"),
			..SpanOptions::default()
		});
	}
	let span = context.start_span(SpanOptions {
		name: String::from("explicit"),
		..SpanOptions::default()
	});
	span.set_status(SpanStatus::Ok);
	span.end_with_error(Some(StatusError {
		name: String::from("E"),
		message: String::from("m"),
	}));
	let spans = context.get_spans();
	assert!(spans.iter().all(|span| span.settled));
	assert_eq!(spans[1].status, SpanStatus::Ok);
}

#[test]
fn records_metrics_and_finds_them() {
	let context = InMemoryTelemetryContext::new();
	let counter = context.counter("requests", None);
	counter.add(2.0, attributes(&[("route", text("/x"))]));
	let histogram = context.histogram(
		"latency",
		Some(&rusty_telemetry::HistogramOptions {
			instrument: rusty_telemetry::InstrumentOptions {
				description: Some(String::from("Latency")),
				unit: Some(String::from("ms")),
			},
			boundaries: Some(vec![1.0, 10.0]),
		}),
	);
	histogram.record(4.5, SpanAttributes::new(), None);

	let metrics = context.get_metrics();
	assert_eq!(metrics.len(), 2);
	assert_eq!(metrics[0].name, "requests");
	assert_eq!(metrics[1].boundaries.as_ref().map(Vec::len), Some(2));
	let found = context.find_metrics(MetricQuery {
		name: String::from("requests"),
		attributes: attributes(&[("route", text("/x"))]),
		..MetricQuery::default()
	});
	assert_eq!(found.len(), 1);
	assert_eq!(found[0].sum, 2.0);
	assert_eq!(found[0].count, 1.0);
}

#[test]
fn propagation_roundtrips_parent_identity() {
	let context = InMemoryTelemetryContext::new();
	let sender = context.start_span(SpanOptions {
		name: String::from("sender"),
		..SpanOptions::default()
	});
	let carrier = context.inject(sender.as_ref()).expect("carrier");
	let parent = context.extract(Some(&carrier));
	let receiver = parent.start_span(SpanOptions {
		name: String::from("receiver"),
		..SpanOptions::default()
	});
	receiver.end();
	sender.end();
	let spans = context.get_spans();
	let sender_span = spans.iter().find(|span| span.name == "sender").unwrap();
	let receiver_span = spans.iter().find(|span| span.name == "receiver").unwrap();
	assert_eq!(receiver_span.parent_context.as_ref(), Some(&sender_span.context));
	assert_eq!(context.inject(sender.as_ref()), Some(carrier));
	assert!(context.inject(&rusty_telemetry::NOOP_TELEMETRY_CONTEXT).is_none());
}

#[test]
fn find_traces_filters_orders_and_pages() {
	let context = InMemoryTelemetryContext::new();
	for name in ["a", "b", "c"] {
		let span = context.start_span(SpanOptions {
			name: name.to_string(),
			attributes: attributes(&[("key", text(name))]),
			links: Vec::new(),
		});
		span.end();
	}
	let (traces, _) = context.find_traces(TraceQuery::default());
	assert_eq!(traces.len(), 3);
	assert_eq!(traces[0].spans[0].name, "c");

	let (traces, cursor) = context.find_traces(TraceQuery {
		limit: Some(2),
		..TraceQuery::default()
	});
	assert_eq!(traces.len(), 2);
	assert!(cursor.is_some());
	let (next, cursor) = context.find_traces(TraceQuery {
		limit: Some(2),
		cursor,
		..TraceQuery::default()
	});
	assert_eq!(next.len(), 1);
	assert!(cursor.is_none());

	let (filtered, _) = context.find_traces(TraceQuery {
		attributes: attributes(&[("key", text("b"))]),
		..TraceQuery::default()
	});
	assert_eq!(filtered.len(), 1);
	assert_eq!(filtered[0].spans[0].name, "b");
}

#[test]
fn render_trace_is_chronological_and_escapes_control_characters() {
	let context = InMemoryTelemetryContext::new();
	let parent = context.start_span(SpanOptions {
		name: String::from("parent"),
		attributes: attributes(&[("k", text("v"))]),
		links: Vec::new(),
	});
	let child = parent.start_span(SpanOptions {
		name: String::from("child\u{7}"),
		..SpanOptions::default()
	});
	child.add_event("evt", attributes(&[("i", AttributeValue::Number(1.0))]));
	child.end();
	parent.end();
	let spans: Vec<_> = context
		.get_trace(&context.get_spans()[0].context["rusty-memory-trace"])
		.unwrap()
		.spans;
	let rendered = render_trace(&spans);
	let lines: Vec<&str> = rendered.lines().collect();
	assert!(lines[0].starts_with("parent k=\"v\" ("));
	assert!(lines[1].starts_with("  child\\u0007 ("));
	assert!(lines[2].starts_with("    · evt i=1 (+"));
}

#[test]
fn shared_metrics_handle_from_context_records() {
	let context = InMemoryTelemetryContext::new();
	let metrics: Arc<dyn TelemetryMetrics> = context.metrics_arc().expect("metrics");
	metrics.counter("shared", None).add(1.0, SpanAttributes::new());
	assert_eq!(context.get_metrics().len(), 1);
}
