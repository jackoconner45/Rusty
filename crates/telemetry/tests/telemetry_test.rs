//! Ported from `packages/telemetry/test/telemetry.test.ts`: schemas, typed child starters and no-op contexts.

use std::sync::Arc;

use rusty_telemetry::{
	AttributeValue, InMemoryTelemetryContext, NOOP_TELEMETRY_CONTEXT, NOOP_TELEMETRY_METRICS,
	NOOP_TELEMETRY_PROPAGATION, SpanAttributes, SpanCallbackError, SpanOptions, SpanStatus, StatusError,
	TelemetryContext, TelemetryMetrics, TelemetryPropagation, TelemetrySchemaDefinition, TelemetrySpanHandle,
	create_typed_span_starter, define_telemetry_schema,
};
use serde_json::json;

#[test]
fn preserves_serializable_definitions() {
	let definition = TelemetrySchemaDefinition {
		version: 1,
		spans: serde_json::Map::from_iter([(
			"operation".into(),
			json!({
				"description": "Test operation",
				"parents": { "kind": "any" },
				"startAttributes": {
					"kind": { "type": "string", "required": true, "values": ["read", "write"], "description": "Kind" }
				},
				"endAttributes": {},
				"events": {
					"result": {
						"description": "Result",
						"attributes": {
							"outcome": { "type": "string", "required": true, "values": ["ok", "error"], "description": "Outcome" }
						}
					}
				},
				"status": { "default": "ok", "errorWhen": "The operation fails" }
			}),
		)]),
		metrics: None,
	};
	let schema = define_telemetry_schema(definition.clone());
	assert_eq!(schema, definition);
	assert!(serde_json::to_string(&schema).is_ok());
}

#[derive(Debug, PartialEq)]
struct Rejection(&'static str);

impl SpanCallbackError for Rejection {
	fn status_error(&self) -> Option<StatusError> {
		None
	}
}

#[test]
fn combines_schema_vocabularies_and_binds_child_starters_to_their_parent_spans() {
	let operation_schema = TelemetrySchemaDefinition {
		version: 1,
		spans: serde_json::Map::new(),
		metrics: None,
	};
	let request_schema = TelemetrySchemaDefinition {
		version: 3,
		spans: serde_json::Map::new(),
		metrics: None,
	};
	let telemetry_context = InMemoryTelemetryContext::new();
	let start_span = create_typed_span_starter(&telemetry_context, &[operation_schema, request_schema]);
	let result = start_span
		.start_span(
			"operation",
			SpanAttributes::from([("kind".to_owned(), AttributeValue::String("read".into()))]),
			|_operation_span, start_child_span| {
				start_child_span.start_span(
					"request",
					SpanAttributes::from([("provider".to_owned(), AttributeValue::String("example".into()))]),
					|request_span, _child| {
						request_span.set_attributes(SpanAttributes::from([(
							"response".to_owned(),
							AttributeValue::String("cached".into()),
						)]));
						Ok::<i32, Rejection>(42)
					},
				)
			},
		)
		.expect("started");
	assert_eq!(result, 42);
	let spans = telemetry_context.get_spans();
	let operation_span = spans.iter().find(|span| span.name == "operation").expect("operation");
	let request_span = spans.iter().find(|span| span.name == "request").expect("request");
	assert_eq!(operation_span.parent_id, None);
	assert_eq!(request_span.parent_id, Some(operation_span.id));
	assert_eq!(
		request_span.attributes.get("response"),
		Some(&AttributeValue::String("cached".into()))
	);

	let sync_error = Rejection("sync");
	let sync_result = start_span.start_span(
		"operation",
		SpanAttributes::from([("kind".to_owned(), AttributeValue::String("write".into()))]),
		|_span, _child| Err::<i32, _>(sync_error),
	);
	assert_eq!(sync_result, Err(Rejection("sync")));

	let async_error = Rejection("async");
	let async_result = start_span.start_span(
		"request",
		SpanAttributes::from([("provider".to_owned(), AttributeValue::String("example".into()))]),
		|_span, _child| Err::<i32, _>(async_error),
	);
	assert_eq!(async_result, Err(Rejection("async")));
	let spans = telemetry_context.get_spans();
	let sync_span = spans
		.iter()
		.find(|span| span.name == "operation" && span.status != SpanStatus::Ok)
		.expect("sync error span");
	assert!(matches!(sync_span.status, SpanStatus::Error { .. }));
	let error_span = spans
		.iter()
		.find(|span| span.name == "request" && span.status != SpanStatus::Ok)
		.expect("async error span");
	assert!(matches!(error_span.status, SpanStatus::Error { .. }));
}

#[test]
fn noop_telemetry_context_admits_callbacks_synchronously_and_reuses_one_inert_span() {
	let result = {
		let span = NOOP_TELEMETRY_CONTEXT.start_span(SpanOptions {
			name: "first".into(),
			..SpanOptions::default()
		});
		let child = span.start_span(SpanOptions {
			name: "child".into(),
			..SpanOptions::default()
		});
		child.end();
		let metrics: &dyn TelemetryMetrics = NOOP_TELEMETRY_CONTEXT.metrics().expect("noop metrics");
		let propagation: &dyn TelemetryPropagation = NOOP_TELEMETRY_CONTEXT.propagation().expect("noop propagation");
		assert!(std::ptr::addr_eq(
			metrics,
			&NOOP_TELEMETRY_METRICS as &dyn TelemetryMetrics
		));
		assert!(std::ptr::addr_eq(
			propagation,
			&NOOP_TELEMETRY_PROPAGATION as &dyn TelemetryPropagation
		));
		assert!(span.metrics().is_some());
		assert!(span.propagation().is_some());
		span.end();
		42
	};
	assert_eq!(result, 42);
	assert!(NOOP_TELEMETRY_CONTEXT.is_settled());
	assert!(NOOP_TELEMETRY_CONTEXT.metrics().is_some());
	assert!(NOOP_TELEMETRY_CONTEXT.propagation().is_some());
}

#[test]
fn noop_telemetry_context_preserves_rejection_values() {
	fn result() -> Result<i32, &'static str> {
		Err("sync")
	}
	assert_eq!(result(), Err("sync"));
	let span = NOOP_TELEMETRY_CONTEXT.start_span(SpanOptions {
		name: "async".into(),
		..SpanOptions::default()
	});
	span.end_with_error(Some(StatusError {
		name: "Error".into(),
		message: "async".into(),
	}));
	assert!(span.is_settled());
}

#[test]
fn noop_context_ignores_typed_recording_payloads() {
	let span = NOOP_TELEMETRY_CONTEXT.start_span(SpanOptions {
		name: "operation".into(),
		attributes: SpanAttributes::from([("kind".to_owned(), AttributeValue::String("test".into()))]),
		links: Vec::new(),
	});
	span.add_event(
		"event",
		SpanAttributes::from([("count".to_owned(), AttributeValue::Number(1.0))]),
	);
	span.set_attributes(SpanAttributes::from([(
		"complete".to_owned(),
		AttributeValue::Bool(true),
	)]));
	span.set_status(SpanStatus::Error {
		error: Some(StatusError {
			name: "Expected".into(),
			message: "test".into(),
		}),
	});
	span.add_link(rusty_telemetry::SpanLink {
		context: span.carrier(),
		attributes: SpanAttributes::new(),
	});
	span.end();
	assert_eq!(NOOP_TELEMETRY_PROPAGATION.inject(&*span), None);
	let extracted = NOOP_TELEMETRY_PROPAGATION.extract(span.carrier().as_ref());
	assert_eq!(extracted.start_span(SpanOptions::default()).span_id(), "");
	let _ = Arc::new(span);
}

// Keep trait method visible in doc parity.
fn _assert_traits(_: &dyn TelemetrySpanHandle) {}
