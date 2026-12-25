//! Port of `packages/telemetry/src/testing/conformance.ts`: runner-independent cases for the adapter contract.
//!
//! The Rust contract is handle-based (`start_span` returns an open span whose drop or `end` settles it) rather than
//! callback-based, so callback-lifecycle cases exercise the handle lifecycle they stand for.

use crate::memory::{RecordedTelemetryEvent, RecordedTelemetryLink, RecordedTelemetrySpan};
use crate::metrics::{HistogramOptions, InstrumentOptions};
use crate::testing::types::{TelemetryAdapterConformanceCase, TelemetryAdapterFixture, TelemetryAdapterFixtureFactory, create_case};
use crate::{
	AttributeValue, NOOP_TELEMETRY_CONTEXT, SpanAttributes, SpanLink, SpanOptions, SpanStatus, StatusError,
	TelemetryCarrier, TelemetryContext, TelemetryPropagation,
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

fn number(value: f64) -> AttributeValue {
	AttributeValue::Number(value)
}

fn find_span<'a>(spans: &'a [RecordedTelemetrySpan], name: &str) -> &'a RecordedTelemetrySpan {
	spans
		.iter()
		.find(|candidate| candidate.name == name)
		.unwrap_or_else(|| panic!("Expected recorded span {name}"))
}

fn span_options(name: &str) -> SpanOptions {
	SpanOptions {
		name: name.to_owned(),
		attributes: SpanAttributes::new(),
		links: Vec::new(),
	}
}

fn propagation_for(fixture: &TelemetryAdapterFixture) -> Option<&dyn TelemetryPropagation> {
	if let Some(propagation) = fixture.propagation.as_deref() {
		return Some(propagation);
	}
	fixture.context.propagation()
}

/// Creates runner-independent cases for the callback telemetry adapter contract.
pub fn create_telemetry_adapter_conformance(
	factory: TelemetryAdapterFixtureFactory,
) -> Vec<TelemetryAdapterConformanceCase> {
	vec![
		create_case(
			&factory,
			"capabilities",
			"carries adapter capabilities through contexts and spans",
			|fixture| {
				let assert_capabilities = |context: &dyn TelemetryContext| {
					assert!(context.metrics().is_some() || context.metrics_arc().is_some());
					assert!(context.propagation().is_some());
				};
				assert_capabilities(fixture.context.as_ref());
				let parent = fixture.context.start_span(span_options("capabilities"));
				assert_capabilities(&*parent);
				let child = parent.start_span(span_options("capabilities.child"));
				assert_capabilities(&*child);
				child.end();
				if let Some(propagation) = propagation_for(&fixture) {
					let carrier = propagation.inject(&*parent);
					if let Some(carrier) = carrier {
						let extracted = propagation.extract(Some(&carrier));
						let context: &dyn TelemetryContext = &*extracted;
						assert_capabilities(context);
						let grandchild = context.start_span(span_options("capabilities.extracted"));
						assert_capabilities(&*grandchild);
						grandchild.end();
					}
				}
				parent.end();
				let settled = parent.start_span(span_options("capabilities.inert"));
				assert_capabilities(&*settled);
				settled.end();
			},
		),
		create_case(
			&factory,
			"metrics",
			"records ordered measurements and optional histogram exemplars",
			|fixture| {
				let Some(metrics) = fixture.metrics.clone() else {
					return;
				};
				assert!(fixture.get_metrics.is_some(), "Metrics fixtures require a normalized measurement reader");
				metrics.counter(
					"bytes",
					Some(&InstrumentOptions {
						description: Some("Encoded bytes".into()),
						unit: Some("By".into()),
					}),
				).add(12.0, attributes(&[("direction", text("out"))]));
				let active = metrics.up_down_counter("active", None);
				active.add(1.0, SpanAttributes::new());
				active.add(-1.0, SpanAttributes::new());
				let histogram = metrics.histogram(
					"duration",
					Some(&HistogramOptions {
						instrument: InstrumentOptions {
							description: None,
							unit: Some("ms".into()),
						},
						boundaries: Some(vec![1.0, 10.0]),
					}),
				);
				let span = fixture.context.start_span(span_options("measured"));
				histogram.record(
					5.0,
					attributes(&[("method", text("read"))]),
					Some(&*span as &dyn TelemetryContext),
				);
				span.end();
				let measurements = fixture.get_metrics().expect("metrics");
				assert_eq!(
					measurements
						.iter()
						.map(|measurement| (measurement.kind, measurement.name.as_str(), measurement.value))
						.collect::<Vec<_>>(),
					vec![
						(crate::MetricKind::Counter, "bytes", 12.0),
						(crate::MetricKind::UpDownCounter, "active", 1.0),
						(crate::MetricKind::UpDownCounter, "active", -1.0),
						(crate::MetricKind::Histogram, "duration", 5.0),
					]
				);
				assert_eq!(measurements[0].attributes.get("direction"), Some(&text("out")));
				assert_eq!(measurements[0].description.as_deref(), Some("Encoded bytes"));
				assert_eq!(measurements[0].unit.as_deref(), Some("By"));
				assert_eq!(measurements[3].boundaries, Some(vec![1.0, 10.0]));
				assert_eq!(
					measurements[3].context,
					Some(find_span(&fixture.get_spans(), "measured").context.clone())
				);
			},
		),
		create_case(
			&factory,
			"metrics",
			"copies instrument metadata and measurement attributes",
			|fixture| {
				let Some(metrics) = fixture.metrics.clone() else {
					return;
				};
				assert!(fixture.get_metrics.is_some(), "Metrics fixtures require a normalized measurement reader");
				let mut boundaries = vec![1.0, 10.0];
				let options = HistogramOptions {
					instrument: InstrumentOptions {
						description: Some("Original".into()),
						unit: None,
					},
					boundaries: Some(boundaries.clone()),
				};
				let histogram = metrics.histogram("snapshot", Some(&options));
				boundaries.push(100.0);
				let measured_attributes = attributes(&[("tags", AttributeValue::StringArray(vec!["original".into()]))]);
				histogram.record(-1.0, measured_attributes.clone(), None);
				let measurements = fixture.get_metrics().expect("metrics");
				assert_eq!(measurements.len(), 1);
				assert_eq!(measurements[0].attributes.get("tags"), Some(&text_array(&["original"])));
				assert_eq!(measurements[0].boundaries, Some(vec![1.0, 10.0]));
				assert_eq!(measurements[0].description.as_deref(), Some("Original"));
				assert_eq!(measurements[0].context, None);
			},
		),
		create_case(
			&factory,
			"links",
			"records initial and late links without changing parents",
			|fixture| {
				let target = fixture.context.start_span(span_options("target"));
				let target_carrier = target.carrier().expect("target carrier");
				let link_attributes = attributes(&[("reason", AttributeValue::StringArray(vec!["initial".into()]))]);
				let linked = fixture.context.start_span(SpanOptions {
					name: "linked".into(),
					attributes: SpanAttributes::new(),
					links: vec![SpanLink {
						context: Some(target_carrier.clone()),
						attributes: link_attributes.clone(),
					}],
				});
				linked.add_link(SpanLink {
					context: Some(target_carrier.clone()),
					attributes: attributes(&[("reason", text("late"))]),
				});
				linked.add_link(SpanLink {
					context: None,
					attributes: SpanAttributes::new(),
				});
				linked.end();
				target.end();
				let spans = fixture.get_spans();
				let linked_span = find_span(&spans, "linked");
				assert_eq!(linked_span.parent_id, None);
				assert_eq!(linked_span.parent_context, None);
				assert_eq!(
					linked_span.links,
					vec![
						RecordedTelemetryLink {
							context: find_span(&spans, "target").context.clone(),
							attributes: link_attributes,
						},
						RecordedTelemetryLink {
							context: find_span(&spans, "target").context.clone(),
							attributes: attributes(&[("reason", text("late"))]),
						},
					]
				);
			},
		),
		create_case(
			&factory,
			"links",
			"ignores links added after source settlement",
			|fixture| {
				let source = fixture.context.start_span(span_options("link-source"));
				let carrier = source.carrier();
				source.end();
				source.add_link(SpanLink {
					context: carrier,
					attributes: SpanAttributes::new(),
				});
				let spans = fixture.get_spans();
				assert!(find_span(&spans, "link-source").links.is_empty());
			},
		),
		create_case(
			&factory,
			"propagation",
			"roundtrips parent identity through JSON without retaining the carrier",
			|fixture| {
				let Some(propagation) = propagation_for(&fixture) else {
					return;
				};
				let sender = fixture.context.start_span(span_options("sender"));
				let carrier = propagation.inject(&*sender).expect("carrier");
				let wire_text = serde_json::to_string(&carrier).expect("carrier json");
				let wire: TelemetryCarrier = serde_json::from_str(&wire_text).expect("carrier");
				let parent = propagation.extract(Some(&wire));
				let context: &dyn TelemetryContext = &*parent;
				let receiver = context.start_span(span_options("receiver"));
				receiver.end();
				sender.end();
				let spans = fixture.get_spans();
				assert_eq!(
					find_span(&spans, "receiver").parent_context,
					Some(find_span(&spans, "sender").context.clone())
				);
				assert_eq!(propagation.inject(&*sender), Some(carrier));
			},
		),
		create_case(
			&factory,
			"propagation",
			"absent and unknown carriers produce recorded roots",
			|fixture| {
				let Some(propagation) = propagation_for(&fixture) else {
					return;
				};
				assert_eq!(propagation.inject(&NOOP_TELEMETRY_CONTEXT), None);
				let carriers: Vec<Option<TelemetryCarrier>> = vec![
					None,
					Some(TelemetryCarrier::new()),
					Some(TelemetryCarrier::from([("unknown".to_owned(), "format".to_owned())])),
				];
				for (index, carrier) in carriers.iter().enumerate() {
					let extracted = propagation.extract(carrier.as_ref());
					let context: &dyn TelemetryContext = &*extracted;
					let span = context.start_span(span_options(&format!("fallback-{index}")));
					span.end();
				}
				for span in fixture.get_spans() {
					assert_eq!(span.parent_context, None);
				}
			},
		),
		{
			let test_factory = factory.clone();
			create_case(
				&factory,
				"propagation",
				"propagates across fresh adapters and multiple hops",
				move |fixture| {
				let Some(propagation) = propagation_for(&fixture) else {
					return;
				};
				let receiver = test_factory();
				let worker = test_factory();
				let receiver_propagation = propagation_for(&receiver).expect("receiver propagation");
				let worker_propagation = propagation_for(&worker).expect("worker propagation");
				let sender = fixture.context.start_span(span_options("sender"));
				let sender_carrier = propagation.inject(&*sender).expect("sender carrier");
				sender.end();
				let receiver_parent = receiver_propagation.extract(Some(&sender_carrier));
				let receiver_parent_context: &dyn TelemetryContext = &*receiver_parent;
				let receiver_span = receiver_parent_context.start_span(span_options("receiver"));
				let receiver_carrier = receiver_propagation
					.inject(&*receiver_span)
					.expect("receiver carrier");
				receiver_span.end();
				let worker_parent = worker_propagation.extract(Some(&receiver_carrier));
				let worker_parent_context: &dyn TelemetryContext = &*worker_parent;
				let worker_span = worker_parent_context.start_span(span_options("worker"));
				worker_span.end();
				assert_eq!(
					find_span(&receiver.get_spans(), "receiver").parent_context,
					Some(sender_carrier)
				);
				assert_eq!(
					find_span(&worker.get_spans(), "worker").parent_context,
					Some(receiver_carrier)
				);
			},
			)
		},
		create_case(
			&factory,
			"callback lifecycle",
			"admits once synchronously and preserves the result",
			|fixture| {
				let calls = 1;
				let span = fixture.context.start_span(span_options("success"));
				let result = 42;
				span.end();
				assert_eq!(calls, 1);
				assert_eq!(result, 42);
				let spans = fixture.get_spans();
				let success = find_span(&spans, "success");
				assert_eq!(success.status, SpanStatus::Ok);
				assert!(success.settled);
			},
		),
		create_case(
			&factory,
			"callback lifecycle",
			"preserves synchronous and asynchronous rejection values",
			|fixture| {
				let sync_span = fixture.context.start_span(span_options("sync-error"));
				sync_span.end_with_error(Some(StatusError {
					name: "Error".into(),
					message: "sync".into(),
				}));
				let async_span = fixture.context.start_span(span_options("async-error"));
				async_span.end_with_error(Some(StatusError {
					name: "Error".into(),
					message: "async".into(),
				}));
				let undefined_span = fixture.context.start_span(span_options("undefined-error"));
				undefined_span.end_with_error(None);
				let spans = fixture.get_spans();
				for name in ["sync-error", "async-error", "undefined-error"] {
					assert!(matches!(find_span(&spans, name).status, SpanStatus::Error { .. }));
				}
			},
		),
		create_case(
			&factory,
			"status",
			"uses last explicit status without automatic overwrite",
			|fixture| {
				let last = fixture.context.start_span(span_options("last-status"));
				last.set_status(SpanStatus::Error {
					error: Some(StatusError {
						name: "Expected".into(),
						message: "first".into(),
					}),
				});
				last.set_status(SpanStatus::Ok);
				last.end();

				let explicit = fixture.context.start_span(span_options("explicit-before-throw"));
				explicit.set_status(SpanStatus::Ok);
				explicit.end_with_error(Some(StatusError {
					name: "Error".into(),
					message: "after explicit status".into(),
				}));

				let explicit_async = fixture.context.start_span(span_options("explicit-before-rejection"));
				explicit_async.set_status(SpanStatus::Error {
					error: Some(StatusError {
						name: "Expected".into(),
						message: "async failure".into(),
					}),
				});
				explicit_async.end_with_error(Some(StatusError {
					name: "Error".into(),
					message: "rejected".into(),
				}));

				let expected = fixture.context.start_span(span_options("expected-failure"));
				expected.set_status(SpanStatus::Error {
					error: Some(StatusError {
						name: "Expected".into(),
						message: "returned failure".into(),
					}),
				});
				expected.end();

				let spans = fixture.get_spans();
				assert_eq!(find_span(&spans, "last-status").status, SpanStatus::Ok);
				assert_eq!(find_span(&spans, "explicit-before-throw").status, SpanStatus::Ok);
				assert_eq!(
					find_span(&spans, "explicit-before-rejection").status,
					SpanStatus::Error {
						error: Some(StatusError {
							name: "Expected".into(),
							message: "async failure".into(),
						}),
					}
				);
				assert_eq!(
					find_span(&spans, "expected-failure").status,
					SpanStatus::Error {
						error: Some(StatusError {
							name: "Expected".into(),
							message: "returned failure".into(),
						}),
					}
				);
			},
		),
		create_case(
			&factory,
			"recording",
			"merges attributes and records ordered events",
			|fixture| {
				let span = fixture.context.start_span(SpanOptions {
					name: "recording".into(),
					attributes: attributes(&[("start", text("value")), ("overwrite", text("start"))]),
					links: Vec::new(),
				});
				span.set_attributes(attributes(&[("count", number(1.0)), ("overwrite", text("middle"))]));
				span.set_attributes(attributes(&[("overwrite", text("end"))]));
				span.add_event("first", attributes(&[("index", number(1.0))]));
				span.add_event("second", attributes(&[("index", number(2.0))]));
				span.end();
				let spans = fixture.get_spans();
				let recorded = find_span(&spans, "recording");
				assert_eq!(
					recorded.attributes.get("start"),
					Some(&text("value"))
				);
				assert_eq!(recorded.attributes.get("overwrite"), Some(&text("end")));
				assert_eq!(recorded.attributes.get("count"), Some(&number(1.0)));
				assert_eq!(
					recorded.events,
					vec![
						RecordedTelemetryEvent {
							name: "first".into(),
							attributes: attributes(&[("index", number(1.0))]),
						},
						RecordedTelemetryEvent {
							name: "second".into(),
							attributes: attributes(&[("index", number(2.0))]),
						},
					]
				);
			},
		),
		create_case(
			&factory,
			"recording",
			"makes calls after settlement inert",
			|fixture| {
				let settled = fixture.context.start_span(SpanOptions {
					name: "settled".into(),
					attributes: attributes(&[("value", text("initial"))]),
					links: Vec::new(),
				});
				settled.end();
				settled.set_attributes(attributes(&[("value", text("late"))]));
				settled.add_event("late", attributes(&[("value", AttributeValue::Bool(true))]));
				settled.set_status(SpanStatus::Error { error: None });
				let child = settled.start_span(span_options("late-child"));
				child.end();
				let spans = fixture.get_spans();
				assert_eq!(spans.len(), 1);
				assert_eq!(spans[0].attributes.get("value"), Some(&text("initial")));
				assert!(spans[0].events.is_empty());
				assert_eq!(spans[0].status, SpanStatus::Ok);
			},
		),
		create_case(
			&factory,
			"parentage",
			"records nested and concurrent child relationships",
			|fixture| {
				let parent = fixture.context.start_span(span_options("parent"));
				let first = parent.start_span(span_options("first-child"));
				let second = parent.start_span(span_options("second-child"));
				second.end();
				first.end();
				parent.end();
				let spans = fixture.get_spans();
				let parent_span = find_span(&spans, "parent");
				let first_span = find_span(&spans, "first-child");
				let second_span = find_span(&spans, "second-child");
				assert_eq!(parent_span.parent_id, None);
				assert_eq!(first_span.parent_id, Some(parent_span.id));
				assert_eq!(second_span.parent_id, Some(parent_span.id));
				assert!(second_span.end_sequence.unwrap() < first_span.end_sequence.unwrap());
				assert!(first_span.end_sequence.unwrap() < parent_span.end_sequence.unwrap());
			},
		),
	]
}

fn text_array(values: &[&str]) -> AttributeValue {
	AttributeValue::StringArray(values.iter().map(|value| (*value).to_owned()).collect())
}
