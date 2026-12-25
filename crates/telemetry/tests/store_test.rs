//! Ported from `packages/telemetry/test/store.test.ts` and `store-conformance.ts`: read-store snapshots and queries.

use std::time::Duration;

use rusty_telemetry::{
	AttributeValue, InMemoryTelemetryContext, MetricKind, MetricQuery, SpanAttributes, SpanLink, SpanOptions,
	SpanStatus, StatusError, TelemetryCarrier, TelemetryContext, TelemetryMetrics, TelemetryStore, TraceQuery,
	telemetry_now,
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

fn options(name: &str) -> SpanOptions {
	SpanOptions {
		name: name.to_owned(),
		..SpanOptions::default()
	}
}

fn memory_id(id: &str) -> bool {
	let Some((scope, ordinal)) = id.split_once(':') else {
		return false;
	};
	let valid_scope = scope.len() == 36 && scope.chars().all(|c| c.is_ascii_hexdigit() || c == '-');
	let valid_ordinal = ordinal.starts_with(|c: char| c != '0') && ordinal.chars().all(|c| c.is_ascii_digit());
	valid_scope && valid_ordinal
}

#[test]
fn returns_only_settled_traces_complete_span_snapshots_and_detached_results() {
	let context = InMemoryTelemetryContext::new();
	let root = context.start_span(SpanOptions {
		name: "root".into(),
		attributes: attributes(&[("tags", AttributeValue::StringArray(vec!["original".into()]))]),
		links: Vec::new(),
	});
	root.add_event(
		"event",
		attributes(&[("tags", AttributeValue::StringArray(vec!["original".into()]))]),
	);
	assert!(context.find_traces(TraceQuery::default()).0.is_empty());
	assert!(context.get_trace("missing").is_none());
	let child = root.start_span(options("child"));
	child.end();
	root.end();
	let traces = context.find_traces(TraceQuery::default()).0;
	let trace = &traces[0];
	let root_span = trace.spans.iter().find(|span| span.name == "root").expect("root");
	let child_span = trace.spans.iter().find(|span| span.name == "child").expect("child");
	assert!(memory_id(&root_span.id));
	assert_eq!(root_span.trace_id, root_span.id);
	assert_eq!(root_span.parent_id, None);
	assert_eq!(child_span.parent_id.as_deref(), Some(root_span.id.as_str()));
	assert_eq!(child_span.trace_id, root_span.trace_id);
	assert!(root_span.ended_ms >= root_span.started_ms);
	assert!(root_span.events[0].time_ms >= 0.0);
	let mut fresh_root = context.get_trace(&trace.trace_id).expect("trace").spans[0].clone();
	fresh_root
		.attributes
		.insert("tags".into(), AttributeValue::StringArray(vec!["changed".into()]));
	fresh_root.events[0]
		.attributes
		.insert("tags".into(), AttributeValue::StringArray(vec!["changed".into()]));
	let fresh = context.get_trace(&trace.trace_id).expect("trace");
	let fresh_root = fresh.spans.iter().find(|span| span.name == "root").expect("fresh root");
	assert_eq!(
		fresh_root.attributes.get("tags"),
		Some(&AttributeValue::StringArray(vec!["original".into()]))
	);
	assert_eq!(
		fresh_root.events[0].attributes.get("tags"),
		Some(&AttributeValue::StringArray(vec!["original".into()]))
	);
}

#[test]
fn filters_by_first_span_name_and_start_any_error_and_all_attributes_on_one_span() {
	let context = InMemoryTelemetryContext::new();
	let old = context.start_span(options("old"));
	old.start_span(SpanOptions {
		name: "recent-child".into(),
		attributes: attributes(&[("left", number(1.0))]),
		links: Vec::new(),
	})
	.end();
	old.start_span(SpanOptions {
		name: "split".into(),
		attributes: attributes(&[("right", number(2.0))]),
		links: Vec::new(),
	})
	.end();
	old.end();
	std::thread::sleep(Duration::from_millis(2));
	let wanted = context.start_span(options("wanted"));
	wanted
		.start_span(SpanOptions {
			name: "failure".into(),
			attributes: attributes(&[
				("left", number(1.0)),
				("right", number(2.0)),
				("valid", AttributeValue::Bool(true)),
				("odd.\"key", text("value")),
			]),
			links: Vec::new(),
		})
		.set_status(SpanStatus::Error { error: None });
	// Finish the failure child via the handle owning it.
	wanted.end();
	// The failure span was dropped when its temporary handle ended, settling it as an error.
	std::thread::sleep(Duration::from_millis(2));
	let new = context.start_span(SpanOptions {
		name: "new".into(),
		attributes: attributes(&[("valid", number(1.0))]),
		links: Vec::new(),
	});
	assert!(!new.is_settled());
	new.end();
	let all = context
		.find_traces(TraceQuery {
			limit: Some(100),
			..TraceQuery::default()
		})
		.0;
	let first = |query: TraceQuery| -> Vec<String> {
		context
			.find_traces(query)
			.0
			.into_iter()
			.map(|trace| trace.spans[0].name.clone())
			.collect()
	};
	let wanted_start = all
		.iter()
		.find(|trace| trace.spans[0].name == "wanted")
		.expect("wanted")
		.spans[0]
		.started_ms;
	let old_start = all
		.iter()
		.find(|trace| trace.spans[0].name == "old")
		.expect("old")
		.spans[0]
		.started_ms;
	assert_eq!(
		first(TraceQuery {
			name: Some("wanted".into()),
			attributes: attributes(&[("left", number(1.0)), ("right", number(2.0))]),
			errors: true,
			start_min: Some(wanted_start),
			start_max: Some(wanted_start),
			..TraceQuery::default()
		}),
		vec!["wanted"]
	);
	assert!(
		first(TraceQuery {
			name: Some("failure".into()),
			..TraceQuery::default()
		})
		.is_empty()
	);
	assert_eq!(
		first(TraceQuery {
			attributes: attributes(&[("left", number(1.0)), ("right", number(2.0))]),
			..TraceQuery::default()
		}),
		vec!["wanted"]
	);
	assert_eq!(
		first(TraceQuery {
			attributes: attributes(&[("valid", AttributeValue::Bool(true)), ("odd.\"key", text("value"))]),
			..TraceQuery::default()
		}),
		vec!["wanted"]
	);
	assert_eq!(
		first(TraceQuery {
			attributes: attributes(&[("valid", number(1.0))]),
			..TraceQuery::default()
		}),
		vec!["new"]
	);
	assert_eq!(
		first(TraceQuery {
			errors: true,
			..TraceQuery::default()
		}),
		vec!["wanted"]
	);
	assert_eq!(
		first(TraceQuery {
			start_min: Some(wanted_start),
			..TraceQuery::default()
		}),
		vec!["new", "wanted"]
	);
	assert_eq!(
		first(TraceQuery {
			start_max: Some(old_start),
			..TraceQuery::default()
		}),
		vec!["old"]
	);
}

#[test]
fn pages_complete_traces_without_duplicates_when_trace_starts_tie() {
	let context = InMemoryTelemetryContext::new();
	for index in 0..25 {
		let root = context.start_span(SpanOptions {
			name: "root".into(),
			attributes: attributes(&[("index", number(index as f64))]),
			links: Vec::new(),
		});
		root.start_span(options("child")).end();
		root.end();
	}
	let first = context.find_traces(TraceQuery::default());
	assert_eq!(first.0.len(), 20);
	assert!(first.1.is_some());
	let rest = context.find_traces(TraceQuery {
		cursor: first.1.clone(),
		..TraceQuery::default()
	});
	assert_eq!(rest.0.len(), 5);
	assert!(rest.1.is_none());
	let all = context
		.find_traces(TraceQuery {
			limit: Some(100),
			..TraceQuery::default()
		})
		.0;
	let combined: Vec<_> = first.0.iter().chain(rest.0.iter()).cloned().collect();
	assert_eq!(combined, all);
	assert!(all.iter().all(|trace| trace.spans.len() == 2));
	let ids: Vec<String> = all.iter().map(|trace| trace.trace_id.clone()).collect();
	let mut paged_ids: Vec<String> = Vec::new();
	let mut cursor: Option<String> = None;
	loop {
		let page = context.find_traces(TraceQuery {
			name: Some("root".into()),
			limit: Some(3),
			cursor: cursor.clone(),
			..TraceQuery::default()
		});
		paged_ids.extend(page.0.into_iter().map(|trace| trace.trace_id));
		cursor = page.1;
		if cursor.is_none() {
			break;
		}
	}
	assert_eq!(paged_ids, ids);
}

#[test]
fn inherits_remote_trace_ids_and_preserves_remote_parents_and_cross_trace_links() {
	let sender = InMemoryTelemetryContext::new();
	let receiver = InMemoryTelemetryContext::new();
	let sender_span = sender.start_span(options("sender"));
	let carrier = sender.inject(&*sender_span).expect("carrier");
	sender_span.end();
	let sent = sender.find_traces(TraceQuery::default()).0[0].clone();
	let wire: TelemetryCarrier =
		serde_json::from_str(&serde_json::to_string(&carrier).expect("json")).expect("carrier");
	let remote = receiver.extract(Some(&wire));
	let remote_context: &dyn TelemetryContext = &*remote;
	let receiver_span = remote_context.start_span(options("receiver"));
	receiver_span.end();
	let target_carrier = remote_context.carrier().expect("target carrier");
	let linked = receiver.start_span(SpanOptions {
		name: "linked".into(),
		attributes: SpanAttributes::new(),
		links: vec![SpanLink {
			context: Some(target_carrier),
			attributes: attributes(&[("reason", text("background"))]),
		}],
	});
	linked.end();
	let continued = receiver.get_trace(&sent.trace_id).expect("continued trace");
	assert_eq!(continued.spans.len(), 1);
	let continued_span = &continued.spans[0];
	assert_eq!(continued_span.trace_id, sent.trace_id);
	assert_eq!(continued_span.parent_id, Some(sent.spans[0].id.clone()));
	assert_eq!(continued_span.name, "receiver");
	assert_ne!(continued_span.id, sent.spans[0].id);
	let linked_trace = receiver
		.find_traces(TraceQuery {
			name: Some("linked".into()),
			..TraceQuery::default()
		})
		.0
		.remove(0);
	assert_ne!(linked_trace.trace_id, sent.trace_id);
	assert_eq!(
		linked_trace.spans[0].links,
		vec![rusty_telemetry::StoredLink {
			trace_id: sent.trace_id.clone(),
			span_id: sent.spans[0].id.clone(),
			attributes: attributes(&[("reason", text("background"))]),
		}]
	);
	let keys: Vec<String> = carrier.keys().cloned().collect();
	for key in &keys {
		let mut incomplete = carrier.clone();
		incomplete.remove(key);
		let fallback_context = receiver.extract(Some(&incomplete));
		let context: &dyn TelemetryContext = &*fallback_context;
		let fallback = context.start_span(options("fallback"));
		fallback.end();
	}
	let fallbacks = receiver
		.find_traces(TraceQuery {
			name: Some("fallback".into()),
			limit: Some(100),
			..TraceQuery::default()
		})
		.0;
	assert_eq!(fallbacks.len(), keys.len());
	assert!(fallbacks.iter().all(|trace| {
		let span = &trace.spans[0];
		span.parent_id.is_none() && trace.trace_id == span.id
	}));
}

#[test]
fn accepts_external_string_identities_without_imposing_an_id_format() {
	let context = InMemoryTelemetryContext::new();
	let source = context.start_span(options("source"));
	let carrier = context.inject(&*source).expect("carrier");
	source.end();
	let external: TelemetryCarrier = carrier
		.keys()
		.map(|key| (key.clone(), format!("external-{key}")))
		.collect();
	let parent = context.extract(Some(&external));
	let parent_context: &dyn TelemetryContext = &*parent;
	assert_eq!(parent_context.carrier(), Some(external.clone()));
	let continued = parent_context.start_span(options("continued"));
	continued.end();
	let trace = context
		.find_traces(TraceQuery {
			name: Some("continued".into()),
			..TraceQuery::default()
		})
		.0
		.remove(0);
	assert!(trace.trace_id.starts_with("external-"));
	assert!(
		trace.spans[0]
			.parent_id
			.as_ref()
			.expect("parent")
			.starts_with("external-")
	);
}

#[test]
fn queries_metric_names_inclusive_interval_bounds_typed_attribute_equality_and_detached_values() {
	let context = InMemoryTelemetryContext::new();
	let counter = context.counter(
		"hits",
		Some(&rusty_telemetry::InstrumentOptions {
			description: None,
			unit: Some("By".into()),
		}),
	);
	counter.add(
		2.0,
		attributes(&[("method", text("read")), ("valid", AttributeValue::Bool(true))]),
	);
	counter.add(
		3.0,
		attributes(&[("valid", AttributeValue::Bool(true)), ("method", text("read"))]),
	);
	counter.add(11.0, attributes(&[("method", text("write")), ("valid", number(1.0))]));
	context.counter("other", None).add(
		100.0,
		attributes(&[("method", text("read")), ("valid", AttributeValue::Bool(true))]),
	);
	let interval = (telemetry_now() / 10_000.0).floor() * 10_000.0;
	let query = MetricQuery {
		name: "hits".into(),
		start_min: Some(interval),
		start_max: Some(interval),
		attributes: attributes(&[("method", text("read")), ("valid", AttributeValue::Bool(true))]),
	};
	let rows = context.find_metrics(query.clone());
	assert_eq!(rows.iter().map(|row| row.count).sum::<f64>(), 2.0);
	assert_eq!(rows.iter().map(|row| row.sum).sum::<f64>(), 5.0);
	assert_eq!(rows.iter().map(|row| row.min).fold(f64::INFINITY, f64::min), 2.0);
	assert_eq!(rows.iter().map(|row| row.max).fold(f64::NEG_INFINITY, f64::max), 3.0);
	assert!(rows.iter().all(|row| {
		row.kind == MetricKind::Counter && row.unit.as_deref() == Some("By") && row.interval_ms == interval
	}));
	let mut mutated = rows[0].clone();
	mutated.attributes.insert("method".into(), text("changed"));
	assert_eq!(
		context.find_metrics(query.clone())[0].attributes.get("method"),
		Some(&text("read"))
	);
	assert!(
		context
			.find_metrics(MetricQuery {
				name: "missing".into(),
				..MetricQuery::default()
			})
			.is_empty()
	);
	let valid_number_rows = context.find_metrics(MetricQuery {
		name: "hits".into(),
		attributes: attributes(&[("valid", number(1.0))]),
		..MetricQuery::default()
	});
	assert_eq!(valid_number_rows.iter().map(|row| row.sum).sum::<f64>(), 11.0);
	let future_rows = context.find_metrics(MetricQuery {
		name: "hits".into(),
		start_min: Some(interval + 10_000.0),
		..MetricQuery::default()
	});
	assert!(future_rows.is_empty());
}

#[test]
fn records_wall_clock_boundaries_and_relative_event_times_without_changing_event_snapshots() {
	let telemetry = InMemoryTelemetryContext::new();
	let span = telemetry.start_span(options("timed"));
	let carrier = telemetry.inject(&*span).expect("carrier");
	let id = format!("{}:{}", carrier["rusty-memory-scope"], carrier["rusty-memory-span"]);
	span.add_event("event", attributes(&[("count", number(1.0))]));
	span.end();
	let trace = telemetry.get_trace(&id).expect("trace");
	assert_eq!(trace.trace_id, id);
	assert_eq!(trace.spans.len(), 1);
	let recorded = &trace.spans[0];
	assert_eq!(recorded.id, id);
	assert_eq!(recorded.trace_id, id);
	assert_eq!(recorded.name, "timed");
	assert!(recorded.ended_ms >= recorded.started_ms);
	assert_eq!(
		telemetry.get_spans()[0].events,
		vec![rusty_telemetry::RecordedTelemetryEvent {
			name: "event".into(),
			attributes: attributes(&[("count", number(1.0))]),
		}]
	);
}

#[test]
fn traces_of_spans_one_millisecond_apart_keep_their_order() {
	let telemetry = InMemoryTelemetryContext::new();
	let first = telemetry.start_span(options("first"));
	std::thread::sleep(Duration::from_millis(2));
	first.end();
	let second = telemetry.start_span(options("second"));
	std::thread::sleep(Duration::from_millis(2));
	second.end();
	let spans: Vec<_> = telemetry
		.find_traces(TraceQuery::default())
		.0
		.into_iter()
		.flat_map(|trace| trace.spans)
		.collect();
	let names: Vec<_> = spans.iter().map(|span| span.name.as_str()).collect();
	assert_eq!(names, vec!["second", "first"]);
	assert!(spans[1].started_ms < spans[0].started_ms);
}

#[test]
fn maps_raw_metric_measurements_to_count_one_rows() {
	let telemetry = InMemoryTelemetryContext::new();
	telemetry.counter("calls", None).add(2.0, SpanAttributes::new());
	telemetry.counter("calls", None).add(3.0, SpanAttributes::new());
	let rows: Vec<_> = telemetry
		.find_metrics(MetricQuery {
			name: "calls".into(),
			..MetricQuery::default()
		})
		.into_iter()
		.map(|row| (row.count, row.sum))
		.collect();
	assert_eq!(rows, vec![(1.0, 2.0), (1.0, 3.0)]);
	let measurements = telemetry.get_metrics();
	assert_eq!(measurements.len(), 2);
	assert_eq!(measurements[0].name, "calls");
	assert_eq!(measurements[0].value, 2.0);
	assert_eq!(measurements[0].attributes.len(), 0);
	assert_eq!(measurements[0].context, None);
}

#[test]
fn detaches_link_attributes_and_error_details() {
	let telemetry = InMemoryTelemetryContext::new();
	let target = telemetry.start_span(options("target"));
	let target_carrier = target.carrier();
	target.end();
	let source = telemetry.start_span(SpanOptions {
		name: "source".into(),
		attributes: SpanAttributes::new(),
		links: vec![SpanLink {
			context: target_carrier,
			attributes: attributes(&[("tags", AttributeValue::StringArray(vec!["original".into()]))]),
		}],
	});
	source.set_status(SpanStatus::Error {
		error: Some(StatusError {
			name: "Expected".into(),
			message: "original".into(),
		}),
	});
	source.end();
	let trace = telemetry
		.find_traces(TraceQuery {
			name: Some("source".into()),
			..TraceQuery::default()
		})
		.0
		.remove(0);
	let mut span = trace.spans[0].clone();
	span.links[0]
		.attributes
		.insert("tags".into(), AttributeValue::StringArray(vec!["changed".into()]));
	if let SpanStatus::Error { error: Some(error) } = &mut span.status {
		error.message = "changed".into();
	}
	let fresh = &telemetry.get_trace(&trace.trace_id).expect("trace").spans[0];
	assert_eq!(
		fresh.links[0].attributes.get("tags"),
		Some(&AttributeValue::StringArray(vec!["original".into()]))
	);
	assert_eq!(
		fresh.status,
		SpanStatus::Error {
			error: Some(StatusError {
				name: "Expected".into(),
				message: "original".into(),
			}),
		}
	);
}

#[test]
fn telemetry_now_rounds_to_the_microsecond_and_is_monotonic() {
	let first = telemetry_now();
	std::thread::sleep(Duration::from_micros(200));
	let second = telemetry_now();
	assert!(second >= first);
	assert!((first * 1000.0 - (first * 1000.0).round()).abs() < 1e-6);
	assert!((second * 1000.0 - (second * 1000.0).round()).abs() < 1e-6);
	let wall = std::time::SystemTime::now()
		.duration_since(std::time::UNIX_EPOCH)
		.expect("clock")
		.as_secs_f64()
		* 1000.0;
	assert!((wall - second).abs() < 1000.0);
}
