//! Port of `packages/ai/src/telemetry.ts`.

#![allow(
	clippy::while_let_loop,
	clippy::explicit_counter_loop,
	clippy::never_loop,
	clippy::needless_return
)]

use std::collections::BTreeMap;
use std::sync::Arc;
use std::time::Instant;

use rusty_telemetry::{
	AttributeValue, MetricDefinitionKind, SpanAttributes, SpanOptions, SpanStatus, StatusError,
	TelemetryAttributeDefinition, TelemetryAttributeMetadata, TelemetryAttributeType, TelemetryContext,
	TelemetryMetricAttributeDefinition, TelemetryMetricDefinition, TelemetrySchemaDefinition, TelemetrySpanHandle,
	define_telemetry_schema,
};
use serde_json::json;

use crate::api::lazy::LazyStreamObserver;
use crate::types::{AssistantMessage, AssistantMessageEvent, JsonValue, Model, StopReason};
use crate::utils::text::owned_slice;

fn attribute(name: &str, description: &str, attribute_type: TelemetryAttributeType) -> TelemetryAttributeDefinition {
	TelemetryAttributeDefinition {
		metadata: TelemetryAttributeMetadata {
			description: description.to_string(),
			sensitive: None,
			cardinality: None,
		},
		attribute_type,
		values: Some(match name {
			"stop" => json!(["pending", "stop", "length", "toolUse", "error", "aborted", "deferred"]),
			"type" => json!(["text", "thinking", "tool_call"]),
			"kind" => json!(["input", "output", "cache_read", "cache_write"]),
			_ => JsonValue::Null,
		}),
		element_values: None,
		examples: None,
	}
}

fn metric_attribute(name: &str, required: bool) -> TelemetryMetricAttributeDefinition {
	let definition = attribute(name, name, TelemetryAttributeType::String);
	TelemetryMetricAttributeDefinition {
		description: definition.metadata.description,
		required,
		attribute_type: Some(String::from("string")),
		cardinality: definition.metadata.cardinality,
	}
}

fn request_schema() -> serde_json::Value {
	json!({
		"description": "One logical model request, including authentication and provider setup.",
		"parents": { "kind": "any" },
		"startAttributes": {
			"provider": { "type": "string", "description": "Provider identifier.", "required": true },
			"api": { "type": "string", "description": "API identifier.", "required": true },
			"model": { "type": "string", "description": "Requested model identifier.", "required": true },
			"reasoning": { "type": "string", "description": "Scalar requested reasoning level.", "required": false }
		},
		"endAttributes": {
			"stop": { "type": "string", "description": "Normalized stop reason.", "values": ["pending", "stop", "length", "toolUse", "error", "aborted", "deferred"] },
			"usage.input": { "type": "number", "description": "Uncached input tokens." },
			"usage.output": { "type": "number", "description": "Output tokens." },
			"usage.cache_read": { "type": "number", "description": "Cache-read tokens." },
			"usage.cache_write": { "type": "number", "description": "Cache-write tokens." },
			"cost.total": { "type": "number", "description": "Total request cost in USD." },
			"response.id": { "type": "string", "description": "Provider response identifier.", "cardinality": "high" }
		},
		"events": {
			"pi.ai.first_chunk": { "description": "First normalized stream event delivered.", "attributes": {} },
			"pi.ai.block": {
				"description": "A completed content block; content is never recorded.",
				"attributes": {
					"type": { "type": "string", "description": "Block kind.", "values": ["text", "thinking", "tool_call"], "required": true },
					"index": { "type": "number", "description": "Content block index.", "required": true },
					"chars": { "type": "number", "description": "UTF-16 character count.", "required": true },
					"tool": { "type": "string", "description": "Tool name, for tool-call blocks only.", "required": false }
				}
			}
		},
		"status": { "default": "ok", "errorWhen": "Stop reason is error: provider_error with at most 500 error-message characters. Aborted stays ok." }
	})
}

/// Rusty-owned request metadata, bounded error status, events, and low-cardinality metrics.
pub fn ai_telemetry_schema() -> TelemetrySchemaDefinition {
	let mut spans = serde_json::Map::new();
	spans.insert(String::from("pi.ai.request"), request_schema());
	let mut poll = request_schema();
	poll["description"] = json!("One deferred-response poll, not the deferred request's lifetime.");
	spans.insert(String::from("pi.ai.poll"), poll);
	define_telemetry_schema(TelemetrySchemaDefinition {
		version: 1,
		spans,
		metrics: None,
	})
}

fn metric_definitions() -> Vec<(String, TelemetryMetricDefinition)> {
	vec![
		(
			String::from("pi.ai.request.duration"),
			TelemetryMetricDefinition {
				description: String::from("Logical request or poll duration."),
				unit: Some(String::from("ms")),
				attributes: BTreeMap::from([
					(String::from("provider"), metric_attribute("provider", true)),
					(String::from("model"), metric_attribute("model", true)),
					(String::from("stop"), metric_attribute("stop", true)),
				]),
				kind: MetricDefinitionKind::Histogram,
				boundaries: None,
			},
		),
		(
			String::from("pi.ai.first_chunk.duration"),
			TelemetryMetricDefinition {
				description: String::from("Time to the first normalized stream event."),
				unit: Some(String::from("ms")),
				attributes: BTreeMap::from([
					(String::from("provider"), metric_attribute("provider", false)),
					(String::from("model"), metric_attribute("model", false)),
				]),
				kind: MetricDefinitionKind::Histogram,
				boundaries: None,
			},
		),
		(
			String::from("pi.ai.tokens"),
			TelemetryMetricDefinition {
				description: String::from("Reported model token usage; pending and deferred polls are excluded."),
				unit: Some(String::from("token")),
				attributes: BTreeMap::from([
					(String::from("provider"), metric_attribute("provider", true)),
					(String::from("model"), metric_attribute("model", true)),
					(String::from("kind"), metric_attribute("kind", true)),
				]),
				kind: MetricDefinitionKind::Counter,
				boundaries: None,
			},
		),
		(
			String::from("pi.ai.cost"),
			TelemetryMetricDefinition {
				description: String::from("Reported model cost; pending and deferred polls are excluded."),
				unit: Some(String::from("USD")),
				attributes: BTreeMap::from([
					(String::from("provider"), metric_attribute("provider", true)),
					(String::from("model"), metric_attribute("model", true)),
				]),
				kind: MetricDefinitionKind::Counter,
				boundaries: None,
			},
		),
	]
}

fn stop_name(stop: StopReason) -> &'static str {
	match stop {
		StopReason::Pending => "pending",
		StopReason::Stop => "stop",
		StopReason::Length => "length",
		StopReason::ToolUse => "toolUse",
		StopReason::Error => "error",
		StopReason::Aborted => "aborted",
		StopReason::Deferred => "deferred",
	}
}

struct ModelRequestObserver {
	span: Box<dyn TelemetrySpanHandle>,
	started: Instant,
	attributes: SpanAttributes,
	first: bool,
	tool_chars: BTreeMap<usize, usize>,
	request_duration: Option<Arc<dyn rusty_telemetry::TelemetryHistogram>>,
	first_chunk_duration: Option<Arc<dyn rusty_telemetry::TelemetryHistogram>>,
	tokens: Option<Arc<dyn rusty_telemetry::TelemetryCounter>>,
	cost: Option<Arc<dyn rusty_telemetry::TelemetryCounter>>,
	finished: bool,
}

impl LazyStreamObserver for ModelRequestObserver {
	fn on_event(&mut self, event: &AssistantMessageEvent) {
		if self.finished {
			return;
		}
		if self.first {
			self.first = false;
			self.span.add_event("pi.ai.first_chunk", SpanAttributes::new());
			if let Some(histogram) = &self.first_chunk_duration {
				histogram.record(
					self.started.elapsed().as_secs_f64() * 1000.0,
					self.attributes.clone(),
					Some(self.span.as_ref()),
				);
			}
		}
		match event {
			AssistantMessageEvent::ToolcallDelta {
				content_index, delta, ..
			} => {
				*self.tool_chars.entry(*content_index).or_insert(0) += delta.chars().count();
			}
			AssistantMessageEvent::TextEnd {
				content_index, content, ..
			} => {
				self.record_block("text", *content_index, content.chars().count(), None);
			}
			AssistantMessageEvent::ThinkingEnd {
				content_index, content, ..
			} => {
				self.record_block("thinking", *content_index, content.chars().count(), None);
			}
			AssistantMessageEvent::ToolcallEnd {
				content_index,
				tool_call,
				..
			} => {
				let chars = self.tool_chars.remove(content_index).unwrap_or(0);
				self.record_block("tool_call", *content_index, chars, Some(&tool_call.name));
			}
			_ => {}
		}
	}

	fn on_result(&mut self, message: &AssistantMessage) {
		if self.finished {
			return;
		}
		self.finished = true;
		let mut attributes = SpanAttributes::new();
		attributes.insert(
			String::from("stop"),
			AttributeValue::String(stop_name(message.stop_reason).into()),
		);
		attributes.insert(String::from("usage.input"), AttributeValue::Number(message.usage.input));
		attributes.insert(
			String::from("usage.output"),
			AttributeValue::Number(message.usage.output),
		);
		attributes.insert(
			String::from("usage.cache_read"),
			AttributeValue::Number(message.usage.cache_read),
		);
		attributes.insert(
			String::from("usage.cache_write"),
			AttributeValue::Number(message.usage.cache_write),
		);
		attributes.insert(
			String::from("cost.total"),
			AttributeValue::Number(message.usage.cost.total),
		);
		if let Some(response_id) = &message.response_id {
			attributes.insert(String::from("response.id"), AttributeValue::String(response_id.clone()));
		}
		self.span.set_attributes(attributes.clone());
		if message.stop_reason == StopReason::Error {
			self.span.set_status(SpanStatus::Error {
				error: Some(StatusError {
					name: String::from("provider_error"),
					message: owned_slice(message.error_message.as_deref().unwrap_or(""), 0, 500),
				}),
			});
		}
		let mut duration_attributes = self.attributes.clone();
		duration_attributes.insert(
			String::from("stop"),
			AttributeValue::String(stop_name(message.stop_reason).into()),
		);
		if let Some(histogram) = &self.request_duration {
			histogram.record(
				self.started.elapsed().as_secs_f64() * 1000.0,
				duration_attributes,
				Some(self.span.as_ref()),
			);
		}
		if message.stop_reason != StopReason::Pending && message.stop_reason != StopReason::Deferred {
			if let Some(counter) = &self.tokens {
				for (kind, value) in [
					("input", message.usage.input),
					("output", message.usage.output),
					("cache_read", message.usage.cache_read),
					("cache_write", message.usage.cache_write),
				] {
					let mut attributes = self.attributes.clone();
					attributes.insert(String::from("kind"), AttributeValue::String(kind.to_string()));
					counter.add(value, attributes);
				}
			}
			if let Some(counter) = &self.cost {
				counter.add(message.usage.cost.total, self.attributes.clone());
			}
		}
		self.span.end();
	}
}

impl ModelRequestObserver {
	fn record_block(&self, kind: &str, index: usize, chars: usize, tool: Option<&str>) {
		let mut attributes = SpanAttributes::new();
		attributes.insert(String::from("type"), AttributeValue::String(kind.to_string()));
		attributes.insert(String::from("index"), AttributeValue::Number(index as f64));
		attributes.insert(String::from("chars"), AttributeValue::Number(chars as f64));
		if let Some(tool) = tool {
			attributes.insert(String::from("tool"), AttributeValue::String(tool.to_string()));
		}
		self.span.add_event("pi.ai.block", attributes);
	}
}

/// Observe one model request or deferred-response poll.
pub fn observe_model_request(
	requested_model: &Model,
	telemetry: Option<&dyn TelemetryContext>,
	reasoning: Option<&str>,
	poll: bool,
) -> Box<dyn LazyStreamObserver> {
	let started = Instant::now();
	let mut attributes = SpanAttributes::new();
	attributes.insert(
		String::from("provider"),
		AttributeValue::String(requested_model.provider.clone()),
	);
	attributes.insert(
		String::from("model"),
		AttributeValue::String(requested_model.id.clone()),
	);

	let mut start_attributes = attributes.clone();
	start_attributes.insert(String::from("api"), AttributeValue::String(requested_model.api.clone()));
	if let Some(reasoning) = reasoning {
		start_attributes.insert(String::from("reasoning"), AttributeValue::String(reasoning.to_string()));
	}
	let name = if poll { "pi.ai.poll" } else { "pi.ai.request" };
	let span = match telemetry {
		Some(context) => context.start_span(SpanOptions {
			name: String::from(name),
			attributes: start_attributes,
			links: Vec::new(),
		}),
		None => rusty_telemetry::NOOP_TELEMETRY_CONTEXT.start_span(SpanOptions {
			name: String::from(name),
			attributes: start_attributes,
			links: Vec::new(),
		}),
	};

	let (request_duration, first_chunk_duration, tokens, cost) =
		match telemetry.and_then(|context| context.metrics_arc()) {
			Some(metrics) => {
				let typed = rusty_telemetry::create_typed_metrics(metrics, metric_definitions());
				(
					Some(typed.histogram("pi.ai.request.duration")),
					Some(typed.histogram("pi.ai.first_chunk.duration")),
					Some(typed.counter("pi.ai.tokens")),
					Some(typed.counter("pi.ai.cost")),
				)
			}
			None => (None, None, None, None),
		};

	Box::new(ModelRequestObserver {
		span,
		started,
		attributes,
		first: true,
		tool_chars: BTreeMap::new(),
		request_duration,
		first_chunk_duration,
		tokens,
		cost,
		finished: false,
	})
}
