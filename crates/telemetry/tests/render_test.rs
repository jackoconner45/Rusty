//! Ported from `packages/telemetry/test/render.test.ts`: chronological trace rendering and escaping.

use indexmap::IndexMap;
use rusty_telemetry::{
	AttributeValue, SpanAttributes, SpanStatus, StatusError, StoredEvent, StoredLink, StoredSpan, render_trace,
};

fn attributes(pairs: Vec<(&str, AttributeValue)>) -> SpanAttributes {
	pairs
		.into_iter()
		.map(|(key, value)| (key.to_owned(), value))
		.collect::<IndexMap<_, _>>()
}

fn span(id: &str, overrides: StoredSpanOverrides) -> StoredSpan {
	StoredSpan {
		id: id.to_owned(),
		trace_id: "trace".into(),
		parent_id: overrides.parent_id,
		name: overrides.name.unwrap_or_else(|| id.to_owned()),
		started_ms: overrides.started_ms.unwrap_or(0.0),
		ended_ms: overrides.ended_ms.unwrap_or(10.0),
		attributes: overrides.attributes,
		events: overrides.events,
		links: overrides.links,
		status: overrides.status.unwrap_or(SpanStatus::Ok),
	}
}

#[derive(Default)]
struct StoredSpanOverrides {
	parent_id: Option<String>,
	name: Option<String>,
	started_ms: Option<f64>,
	ended_ms: Option<f64>,
	attributes: SpanAttributes,
	events: Vec<StoredEvent>,
	links: Vec<StoredLink>,
	status: Option<SpanStatus>,
}

fn default_span(id: &str) -> StoredSpan {
	span(id, StoredSpanOverrides::default())
}

#[test]
fn renders_an_unordered_trace_with_attributes_durations_errors_events_and_links() {
	let mut root_overrides = StoredSpanOverrides {
		started_ms: Some(1000.0),
		ended_ms: Some(1020.0),
		attributes: attributes(vec![
			("request", AttributeValue::String("a b".into())),
			("attempt", AttributeValue::Number(2.0)),
			("cached", AttributeValue::Bool(false)),
			("tags", AttributeValue::StringArray(vec!["a".into(), "b".into()])),
			("sizes", AttributeValue::NumberArray(vec![1.0, 2.0])),
			("flags", AttributeValue::BoolArray(vec![true, false])),
		]),
		events: vec![
			StoredEvent {
				name: "checkpoint".into(),
				time_ms: 2.0,
				attributes: attributes(vec![("phase", AttributeValue::String("tools".into()))]),
			},
			StoredEvent {
				name: "tick".into(),
				time_ms: 3.5,
				attributes: attributes(vec![]),
			},
		],
		links: vec![
			StoredLink {
				trace_id: "remote-trace".into(),
				span_id: "remote".into(),
				attributes: attributes(vec![("reason", AttributeValue::String("steer".into()))]),
			},
			StoredLink {
				trace_id: "other-trace".into(),
				span_id: "other".into(),
				attributes: attributes(vec![]),
			},
		],
		..StoredSpanOverrides::default()
	};
	root_overrides.status = None;
	let root = span("root", root_overrides);
	let first = span(
		"first",
		StoredSpanOverrides {
			parent_id: Some("root".into()),
			started_ms: Some(1005.0),
			ended_ms: Some(1009.5),
			status: Some(SpanStatus::Error {
				error: Some(StatusError {
					name: "Error".into(),
					message: "failed call".into(),
				}),
			}),
			..StoredSpanOverrides::default()
		},
	);
	let nested = span(
		"nested",
		StoredSpanOverrides {
			parent_id: Some("first".into()),
			started_ms: Some(1006.0),
			ended_ms: Some(1007.0),
			..StoredSpanOverrides::default()
		},
	);
	let second = span(
		"second",
		StoredSpanOverrides {
			parent_id: Some("root".into()),
			started_ms: Some(1010.0),
			ended_ms: Some(1012.0),
			status: Some(SpanStatus::Error { error: None }),
			..StoredSpanOverrides::default()
		},
	);
	let spans = vec![second, nested, first, root];
	let before = spans.clone();
	assert_eq!(
		render_trace(&spans),
		[
			"root request=\"a b\" attempt=2 cached=false tags=[\"a\",\"b\"] sizes=[1,2] flags=[true,false] (20ms)",
			"  · checkpoint phase=\"tools\" (+2ms)",
			"  · tick (+3.5ms)",
			"  → link trace remote-trace span remote reason=\"steer\"",
			"  → link trace other-trace span other",
			"  first (4.5ms) error Error: failed call",
			"    nested (1ms)",
			"  second (2ms) error",
		]
		.join("\n")
	);
	assert_eq!(spans, before);
}

#[test]
fn treats_missing_parents_as_roots_and_orders_roots_and_children_by_start_time() {
	let later = span(
		"later",
		StoredSpanOverrides {
			parent_id: Some("external".into()),
			started_ms: Some(20.0),
			ended_ms: Some(30.0),
			..StoredSpanOverrides::default()
		},
	);
	let child = span(
		"child",
		StoredSpanOverrides {
			parent_id: Some("later".into()),
			started_ms: Some(25.0),
			ended_ms: Some(30.0),
			..StoredSpanOverrides::default()
		},
	);
	let earlier = span(
		"earlier",
		StoredSpanOverrides {
			started_ms: Some(10.0),
			ended_ms: Some(15.0),
			links: vec![StoredLink {
				trace_id: "trace".into(),
				span_id: "later".into(),
				attributes: attributes(vec![]),
			}],
			..StoredSpanOverrides::default()
		},
	);
	assert_eq!(
		render_trace(&[later, child, earlier]),
		[
			"earlier (5ms)",
			"  → link trace trace span later",
			"later (10ms)",
			"  child (5ms)"
		]
		.join("\n")
	);
}

#[test]
fn prints_cross_trace_links_without_following_them_including_cycles() {
	let server = span(
		"server:1",
		StoredSpanOverrides {
			name: Some("server".into()),
			links: vec![StoredLink {
				trace_id: "worker-trace".into(),
				span_id: "worker:1".into(),
				attributes: attributes(vec![]),
			}],
			..StoredSpanOverrides::default()
		},
	);
	let mut server = server;
	server.trace_id = "server-trace".into();
	let worker = span(
		"worker:1",
		StoredSpanOverrides {
			name: Some("worker".into()),
			links: vec![StoredLink {
				trace_id: "server-trace".into(),
				span_id: "server:1".into(),
				attributes: attributes(vec![]),
			}],
			..StoredSpanOverrides::default()
		},
	);
	let mut worker = worker;
	worker.trace_id = "worker-trace".into();
	assert_eq!(
		render_trace(&[server, worker]),
		[
			"server (10ms)",
			"  → link trace worker-trace span worker:1",
			"worker (10ms)",
			"  → link trace server-trace span server:1",
		]
		.join("\n")
	);
}

#[test]
fn deduplicates_spans_merged_from_stores_by_global_id() {
	let root = span(
		"server:1",
		StoredSpanOverrides {
			name: Some("root".into()),
			..StoredSpanOverrides::default()
		},
	);
	let child = span(
		"worker:1",
		StoredSpanOverrides {
			name: Some("child".into()),
			parent_id: Some("server:1".into()),
			events: vec![StoredEvent {
				name: "done".into(),
				time_ms: 3.0,
				attributes: attributes(vec![]),
			}],
			..StoredSpanOverrides::default()
		},
	);
	let grandchild = span(
		"worker:2",
		StoredSpanOverrides {
			name: Some("grandchild".into()),
			parent_id: Some("worker:1".into()),
			..StoredSpanOverrides::default()
		},
	);
	assert_eq!(
		render_trace(&[child.clone(), root.clone(), grandchild, root.clone(), child]),
		"root (10ms)\n  child (10ms)\n    · done (+3ms)\n    grandchild (10ms)"
	);
}

#[test]
fn preserves_input_order_for_equal_start_times_without_mutating_the_input() {
	let spans = vec![
		default_span("root"),
		span(
			"z",
			StoredSpanOverrides {
				parent_id: Some("root".into()),
				..StoredSpanOverrides::default()
			},
		),
		span(
			"a",
			StoredSpanOverrides {
				parent_id: Some("root".into()),
				..StoredSpanOverrides::default()
			},
		),
		default_span("other"),
	];
	assert_eq!(
		render_trace(&spans),
		"root (10ms)\n  z (10ms)\n  a (10ms)\nother (10ms)"
	);
}

#[test]
fn escapes_string_attribute_values_without_hiding_their_contents() {
	let root = span(
		"root",
		StoredSpanOverrides {
			attributes: attributes(vec![("text", AttributeValue::String("line one\n\"line two\"".into()))]),
			..StoredSpanOverrides::default()
		},
	);
	assert_eq!(
		render_trace(&[root]),
		"root text=\"line one\\n\\\"line two\\\"\" (10ms)"
	);
}

#[test]
fn renders_deep_trees_without_recursive_calls() {
	let spans: Vec<StoredSpan> = (0..2000)
		.map(|index| StoredSpan {
			id: index.to_string(),
			trace_id: "trace".into(),
			parent_id: (index > 0).then(|| (index - 1).to_string()),
			name: index.to_string(),
			started_ms: 0.0,
			ended_ms: 10.0,
			attributes: attributes(vec![]),
			events: vec![],
			links: vec![],
			status: SpanStatus::Ok,
		})
		.collect();
	let rendered = render_trace(&spans);
	assert_eq!(rendered.split('\n').count(), spans.len());
	assert!(rendered.ends_with(&format!("{}1999 (10ms)", "  ".repeat(1999))));
}

#[test]
fn renders_lengths_of_time_to_the_microsecond_as_the_adapters_record_them() {
	let root = span(
		"root",
		StoredSpanOverrides {
			started_ms: Some(1_793_789_452_816.123),
			ended_ms: Some(1_793_789_452_816.431),
			events: vec![StoredEvent {
				name: "half".into(),
				time_ms: 0.15400000002,
				attributes: attributes(vec![]),
			}],
			..StoredSpanOverrides::default()
		},
	);
	assert_eq!(render_trace(&[root]), "root (0.308ms)\n  · half (+0.154ms)");
}

#[test]
fn renders_an_empty_input_as_an_empty_string() {
	assert_eq!(render_trace(&[]), "");
}

#[test]
fn escapes_control_characters_in_ids_names_attribute_keys_error_messages_and_links() {
	let hostile = "\u{1b}]0;PWNED\u{7}\u{1b}[2J";
	let root = span(
		"root",
		StoredSpanOverrides {
			name: Some(format!("name{hostile}")),
			attributes: attributes(vec![(&format!("key{hostile}"), AttributeValue::String(hostile.into()))]),
			events: vec![StoredEvent {
				name: format!("event{hostile}"),
				time_ms: 1.0,
				attributes: attributes(vec![]),
			}],
			links: vec![StoredLink {
				trace_id: hostile.into(),
				span_id: format!("span\u{9b}{hostile}"),
				attributes: attributes(vec![]),
			}],
			status: Some(SpanStatus::Error {
				error: Some(StatusError {
					name: format!("error{hostile}"),
					message: format!("message\u{7f}{hostile}"),
				}),
			}),
			..StoredSpanOverrides::default()
		},
	);
	let rendered = render_trace(&[root]);
	for line in rendered.split('\n') {
		assert!(!line.chars().any(|c| {
			let code = c as u32;
			code <= 0x1f || (0x7f..=0x9f).contains(&code)
		}));
	}
	assert!(rendered.contains("name\\u001b]0;PWNED\\u0007\\u001b[2J"));
	assert!(rendered.contains("→ link trace \\u001b]0;PWNED"));
	assert!(rendered.contains("span\\u009b"));
	assert!(rendered.contains("message\\u007f"));
	assert!(rendered.contains("key\\u001b]0;PWNED\\u0007\\u001b[2J=\"\\u001b]0;PWNED\\u0007\\u001b[2J\""));
}
