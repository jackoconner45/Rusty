//! Ported from `packages/telemetry/test/propagation.test.ts`: carriers across contexts and links.

use std::sync::Arc;

use rusty_telemetry::{
	AttributeValue, InMemoryTelemetryContext, NOOP_TELEMETRY_CONTEXT, NOOP_TELEMETRY_PROPAGATION, SpanAttributes,
	SpanLink, SpanOptions, TelemetryCarrier, TelemetryContext, TelemetryPropagation,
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

fn options(name: &str) -> SpanOptions {
	SpanOptions {
		name: name.to_owned(),
		..SpanOptions::default()
	}
}

#[test]
fn continues_a_parent_in_another_process_without_shared_recorder_state() {
	let telemetry = InMemoryTelemetryContext::new();
	let caller = telemetry.start_span(options("caller"));
	let carrier = telemetry.inject(&*caller).expect("carrier");
	caller.end();
	let wire_text = serde_json::to_string(&carrier).expect("carrier json");
	let wire: TelemetryCarrier = serde_json::from_str(&wire_text).expect("carrier");
	let remote = InMemoryTelemetryContext::new();
	let parent = remote.extract(Some(&wire));
	let context: &dyn TelemetryContext = &*parent;
	let remote_span = context.start_span(options("remote"));
	remote_span.end();
	let recorded = remote.get_spans();
	assert_eq!(recorded.len(), 1);
	assert_eq!(recorded[0].parent_context, Some(carrier));
	assert_eq!(recorded[0].parent_id, None);
	assert_ne!(recorded[0].context, wire);
}

#[test]
fn isolates_crossed_remote_parents_and_links_shared_roots() {
	let caller = InMemoryTelemetryContext::new();
	let provider = InMemoryTelemetryContext::new();
	let first_root = caller.start_span(options("first"));
	let later_root = caller.start_span(options("later"));
	let first_carrier = caller.inject(&*first_root).expect("first carrier");
	let later_carrier = caller.inject(&*later_root).expect("later carrier");
	let first_parent = provider.extract(Some(&first_carrier));
	let later_parent = provider.extract(Some(&later_carrier));
	let first_parent_context: &dyn TelemetryContext = &*first_parent;
	let later_parent_context: &dyn TelemetryContext = &*later_parent;
	let first_method = first_parent_context.start_span(options("first.method"));
	let later_method = later_parent_context.start_span(options("later.method"));
	let activation = provider.start_span(SpanOptions {
		name: "activation".into(),
		attributes: SpanAttributes::new(),
		links: vec![SpanLink {
			context: first_method.carrier(),
			attributes: SpanAttributes::new(),
		}],
	});
	later_method.add_link(SpanLink {
		context: activation.carrier(),
		attributes: SpanAttributes::new(),
	});
	later_method.end();
	first_method.end();
	activation.end();
	first_root.end();
	later_root.end();
	let spans = provider.get_spans();
	let root = spans.iter().find(|span| span.name == "activation").expect("activation");
	assert_eq!(root.parent_context, None);
	let first = spans.iter().find(|span| span.name == "first.method").expect("first");
	let later = spans.iter().find(|span| span.name == "later.method").expect("later");
	assert_eq!(first.parent_context, Some(caller.get_spans()[0].context.clone()));
	assert_eq!(later.parent_context, Some(caller.get_spans()[1].context.clone()));
	assert_eq!(root.links[0].context, first.context);
	assert_eq!(later.links[0].context, root.context);
}

#[test]
fn detaches_carrier_and_link_snapshots_and_retains_settled_target_identities() {
	let telemetry = InMemoryTelemetryContext::new();
	let target = telemetry.start_span(options("target"));
	target.end();
	let original = telemetry.inject(&*target).expect("original");
	let mut injected = telemetry.inject(&*target).expect("injected");
	injected.insert("rusty-memory-span".into(), "999".into());
	assert_eq!(telemetry.inject(&*target), Some(original.clone()));
	let link_attributes = attributes(&[("tags", AttributeValue::StringArray(vec!["original".into()]))]);
	let linked = telemetry.start_span(SpanOptions {
		name: "linked".into(),
		attributes: SpanAttributes::new(),
		links: vec![SpanLink {
			context: Some(original.clone()),
			attributes: link_attributes.clone(),
		}],
	});
	linked.end();
	let mut spans = telemetry.get_spans();
	let mut linked_snapshot = spans[1].clone();
	if let Some(context) = spans[0].context.get_mut("rusty-memory-span") {
		*context = "123".into();
	}
	if let Some(context) = linked_snapshot.links[0].context.get_mut("rusty-memory-span") {
		*context = "456".into();
	}
	linked_snapshot.links[0]
		.attributes
		.insert("tags".into(), AttributeValue::StringArray(vec!["mutated".into()]));
	assert_eq!(
		telemetry.get_spans()[1].links,
		vec![rusty_telemetry::RecordedTelemetryLink {
			context: original,
			attributes: link_attributes,
		}]
	);
	let _ = Arc::new(spans);
}

#[test]
fn links_a_new_root_to_an_extracted_remote_target() {
	let sender = InMemoryTelemetryContext::new();
	let receiver = InMemoryTelemetryContext::new();
	let trigger = sender.start_span(options("trigger"));
	let carrier = sender.inject(&*trigger).expect("carrier");
	trigger.end();
	let wire: TelemetryCarrier =
		serde_json::from_str(&serde_json::to_string(&carrier).expect("json")).expect("carrier");
	let target = receiver.extract(Some(&wire));
	let target_context: &dyn TelemetryContext = &*target;
	let target_carrier = target_context.carrier().expect("target carrier");
	let background = receiver.start_span(SpanOptions {
		name: "background".into(),
		attributes: SpanAttributes::new(),
		links: vec![SpanLink {
			context: Some(target_carrier.clone()),
			attributes: attributes(&[("reason", text("restart"))]),
		}],
	});
	background.add_link(SpanLink {
		context: Some(target_carrier),
		attributes: SpanAttributes::new(),
	});
	background.end();
	let recorded = receiver.get_spans();
	assert_eq!(recorded[0].parent_context, None);
	assert_eq!(
		recorded[0].links,
		vec![
			rusty_telemetry::RecordedTelemetryLink {
				context: carrier.clone(),
				attributes: attributes(&[("reason", text("restart"))]),
			},
			rusty_telemetry::RecordedTelemetryLink {
				context: carrier,
				attributes: SpanAttributes::new(),
			},
		]
	);
}

#[test]
fn uses_the_root_for_absent_and_unknown_carriers() {
	let telemetry = InMemoryTelemetryContext::new();
	let carriers: Vec<Option<TelemetryCarrier>> = vec![
		None,
		Some(TelemetryCarrier::new()),
		Some(TelemetryCarrier::from([("unknown".to_owned(), "format".to_owned())])),
	];
	for (index, carrier) in carriers.iter().enumerate() {
		let extracted = telemetry.extract(carrier.as_ref());
		let context: &dyn TelemetryContext = &*extracted;
		let span = context.start_span(options(&format!("fallback-{index}")));
		span.end();
	}
	let spans = telemetry.get_spans();
	assert_eq!(spans.len(), 3);
	for span in &spans {
		assert_eq!(span.parent_context, None);
		let trace = span.context.get("rusty-memory-trace").expect("trace");
		let scope = span.context.get("rusty-memory-scope").expect("scope");
		let id = span.context.get("rusty-memory-span").expect("span");
		assert_eq!(trace, &format!("{scope}:{id}"));
	}
	assert_eq!(NOOP_TELEMETRY_PROPAGATION.inject(&NOOP_TELEMETRY_CONTEXT), None);
	let noop = NOOP_TELEMETRY_PROPAGATION.extract(Some(&TelemetryCarrier::from([(
		"unknown".to_owned(),
		"format".to_owned(),
	)])));
	let noop_context: &dyn TelemetryContext = &*noop;
	let span = noop_context.start_span(options("noop"));
	span.add_link(SpanLink {
		context: span.carrier(),
		attributes: SpanAttributes::new(),
	});
	span.end();
	assert_eq!(span.span_id(), "");
}

#[test]
fn treats_recognized_carrier_identifiers_as_opaque_strings() {
	let telemetry = InMemoryTelemetryContext::new();
	let carrier = TelemetryCarrier::from([
		("rusty-memory-scope".to_owned(), "external-recorder".to_owned()),
		("rusty-memory-span".to_owned(), "external-span".to_owned()),
		("rusty-memory-trace".to_owned(), "external-trace".to_owned()),
	]);
	let parent = telemetry.extract(Some(&carrier));
	let context: &dyn TelemetryContext = &*parent;
	let span = context.start_span(options("receiver"));
	span.end();
	assert_eq!(telemetry.get_spans()[0].parent_context, Some(carrier));
}
