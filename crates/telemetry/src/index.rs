// Ported from `packages/telemetry/src/index.ts`: public telemetry contracts and typed schema utilities.
pub mod memory;
pub mod metrics;
pub mod noop;
pub mod render;
pub mod testing;

use std::collections::BTreeMap;

use indexmap::IndexMap;
use serde::{Deserialize, Serialize};

pub use memory::{
	InMemoryTelemetryContext, RecordedTelemetryEvent, RecordedTelemetryLink, RecordedTelemetryMeasurement,
	RecordedTelemetrySpan, telemetry_now,
};
pub use metrics::{
	HistogramOptions, InstrumentOptions, MetricDefinitionKind, TelemetryCounter, TelemetryHistogram,
	TelemetryMetricAttributeDefinition, TelemetryMetricDefinition, TelemetryMetrics, TelemetryUpDownCounter,
	TypedTelemetryMetrics, create_typed_metrics,
};
pub use noop::{NOOP_TELEMETRY_CONTEXT, NOOP_TELEMETRY_METRICS, NOOP_TELEMETRY_PROPAGATION};
pub use render::render_trace;

/// One attribute value.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum AttributeValue {
	Bool(bool),
	Number(f64),
	String(String),
	BoolArray(Vec<bool>),
	NumberArray(Vec<f64>),
	StringArray(Vec<String>),
}

impl AttributeValue {
	/// JSON value with whole numbers serialized as integers, matching `JSON.stringify`.
	pub fn to_json(&self) -> serde_json::Value {
		match self {
			AttributeValue::Bool(value) => serde_json::Value::Bool(*value),
			AttributeValue::Number(value) => number_to_json(*value),
			AttributeValue::String(value) => serde_json::Value::String(value.clone()),
			AttributeValue::BoolArray(values) => {
				serde_json::Value::Array(values.iter().map(|value| serde_json::Value::Bool(*value)).collect())
			}
			AttributeValue::NumberArray(values) => {
				serde_json::Value::Array(values.iter().map(|value| number_to_json(*value)).collect())
			}
			AttributeValue::StringArray(values) => {
				serde_json::Value::Array(values.iter().cloned().map(serde_json::Value::String).collect())
			}
		}
	}

	/// The scalar form used by query equality.
	pub fn as_scalar(&self) -> Option<AttributeValue> {
		match self {
			AttributeValue::Bool(_) | AttributeValue::Number(_) | AttributeValue::String(_) => Some(self.clone()),
			_ => None,
		}
	}
}

fn number_to_json(value: f64) -> serde_json::Value {
	if value.is_finite() && value.fract() == 0.0 && value.abs() < 9_007_199_254_740_992.0 {
		serde_json::Value::from(value as i64)
	} else {
		serde_json::Number::from_f64(value)
			.map(serde_json::Value::Number)
			.unwrap_or(serde_json::Value::Null)
	}
}

pub type SpanAttributes = IndexMap<String, AttributeValue>;
/// Opaque, JSON-serializable adapter-owned propagation data.
pub type TelemetryCarrier = BTreeMap<String, String>;

/// A link to another span. The carrier is captured when the link is created.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct SpanLink {
	pub context: Option<TelemetryCarrier>,
	pub attributes: SpanAttributes,
}

impl SpanLink {
	pub fn new(context: &dyn TelemetryContext, attributes: SpanAttributes) -> Self {
		Self {
			context: context.carrier(),
			attributes,
		}
	}
}

#[derive(Clone, Debug, Default)]
pub struct SpanOptions {
	pub name: String,
	pub attributes: SpanAttributes,
	pub links: Vec<SpanLink>,
}

/// Span outcome.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(tag = "status", rename_all = "lowercase")]
pub enum SpanStatus {
	#[default]
	Ok,
	Error {
		#[serde(default, skip_serializing_if = "Option::is_none")]
		error: Option<StatusError>,
	},
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct StatusError {
	pub name: String,
	pub message: String,
}

/// A settled span snapshot, independent of the recording adapter.
#[derive(Clone, Debug, PartialEq)]
pub struct StoredSpan {
	pub id: String,
	pub trace_id: String,
	pub parent_id: Option<String>,
	pub name: String,
	pub started_ms: f64,
	pub ended_ms: f64,
	pub attributes: SpanAttributes,
	pub events: Vec<StoredEvent>,
	pub links: Vec<StoredLink>,
	pub status: SpanStatus,
}

#[derive(Clone, Debug, PartialEq)]
pub struct StoredEvent {
	pub name: String,
	pub time_ms: f64,
	pub attributes: SpanAttributes,
}

#[derive(Clone, Debug, PartialEq)]
pub struct StoredLink {
	pub trace_id: String,
	pub span_id: String,
	pub attributes: SpanAttributes,
}

#[derive(Clone, Debug, PartialEq)]
pub struct StoredTrace {
	pub trace_id: String,
	pub spans: Vec<StoredSpan>,
}

#[derive(Clone, Debug, Default)]
pub struct TraceQuery {
	pub name: Option<String>,
	pub attributes: SpanAttributes,
	pub errors: bool,
	pub start_min: Option<f64>,
	pub start_max: Option<f64>,
	pub limit: Option<usize>,
	pub cursor: Option<String>,
}

#[derive(Clone, Debug, Default)]
pub struct MetricQuery {
	pub name: String,
	pub start_min: Option<f64>,
	pub start_max: Option<f64>,
	pub attributes: SpanAttributes,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum MetricKind {
	Counter,
	UpDownCounter,
	Histogram,
}

#[derive(Clone, Debug, PartialEq)]
pub struct StoredMetric {
	pub interval_ms: f64,
	pub name: String,
	pub kind: MetricKind,
	pub unit: Option<String>,
	pub attributes: SpanAttributes,
	pub count: f64,
	pub sum: f64,
	pub min: f64,
	pub max: f64,
}

/// Read settled traces without depending on a storage backend.
pub trait TelemetryStore {
	fn find_traces(&self, query: TraceQuery) -> (Vec<StoredTrace>, Option<String>);
	fn get_trace(&self, trace_id: &str) -> Option<StoredTrace>;
	fn find_metrics(&self, query: MetricQuery) -> Vec<StoredMetric>;
}

/// Transport capability implemented by an application adapter.
pub trait TelemetryPropagation: Send + Sync {
	fn inject(&self, context: &dyn TelemetryContext) -> Option<TelemetryCarrier>;
	fn extract(&self, carrier: Option<&TelemetryCarrier>) -> Box<dyn TelemetryContextHandle>;
}

/// Adapter contract for trusted typed inputs.
pub trait TelemetryContext: Send + Sync {
	fn metrics(&self) -> Option<&dyn TelemetryMetrics> {
		None
	}
	/// Owned metrics handle, for observers that outlive the borrow.
	fn metrics_arc(&self) -> Option<std::sync::Arc<dyn TelemetryMetrics>> {
		None
	}
	fn propagation(&self) -> Option<&dyn TelemetryPropagation> {
		None
	}
	fn start_span(&self, options: SpanOptions) -> Box<dyn TelemetrySpanHandle>;
	/// The adapter's carrier for this context, when it has one.
	fn carrier(&self) -> Option<TelemetryCarrier> {
		None
	}
}

/// An open span. Dropping it settles the span as successful.
pub trait TelemetrySpanHandle: TelemetryContext {
	fn span_id(&self) -> String;
	fn add_link(&self, link: SpanLink);
	fn add_event(&self, name: &str, attributes: SpanAttributes);
	fn set_attributes(&self, attributes: SpanAttributes);
	fn set_status(&self, status: SpanStatus);
	fn is_settled(&self) -> bool;
	/// Settle explicitly; dropping afterwards is inert.
	fn end(&self);
	/// Settle with an error status unless the caller set one explicitly.
	fn end_with_error(&self, error: Option<StatusError>);
}

/// Marker showing a value is usable as a context behind a trait object.
pub trait TelemetryContextHandle: TelemetryContext {}
impl<T: TelemetryContext + ?Sized> TelemetryContextHandle for T {}

/// A boxed context is itself a context.
impl TelemetryContext for Box<dyn TelemetryContextHandle> {
	fn metrics(&self) -> Option<&dyn TelemetryMetrics> {
		self.as_ref().metrics()
	}
	fn metrics_arc(&self) -> Option<std::sync::Arc<dyn TelemetryMetrics>> {
		self.as_ref().metrics_arc()
	}
	fn propagation(&self) -> Option<&dyn TelemetryPropagation> {
		self.as_ref().propagation()
	}
	fn start_span(&self, options: SpanOptions) -> Box<dyn TelemetrySpanHandle> {
		self.as_ref().start_span(options)
	}
	fn carrier(&self) -> Option<TelemetryCarrier> {
		self.as_ref().carrier()
	}
}

/// Attribute type names in a schema.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum TelemetryAttributeType {
	String,
	Number,
	Boolean,
	StringArray,
	NumberArray,
	BooleanArray,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TelemetryAttributeMetadata {
	pub description: String,
	#[serde(default, skip_serializing_if = "Option::is_none")]
	pub sensitive: Option<bool>,
	#[serde(default, skip_serializing_if = "Option::is_none")]
	pub cardinality: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TelemetryAttributeDefinition {
	#[serde(flatten)]
	pub metadata: TelemetryAttributeMetadata,
	#[serde(rename = "type")]
	pub attribute_type: TelemetryAttributeType,
	#[serde(default, skip_serializing_if = "Option::is_none")]
	pub values: Option<serde_json::Value>,
	#[serde(default, skip_serializing_if = "Option::is_none")]
	pub element_values: Option<serde_json::Value>,
	#[serde(default, skip_serializing_if = "Option::is_none")]
	pub examples: Option<serde_json::Value>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TelemetryStartAttributeDefinition {
	#[serde(flatten)]
	pub attribute: TelemetryAttributeDefinition,
	pub required: bool,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TelemetryEventDefinition {
	pub description: String,
	#[serde(default)]
	pub attributes: serde_json::Map<String, serde_json::Value>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum TelemetryParentDefinition {
	Any,
	RootOrExternal,
	Spans { spans: Vec<String> },
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TelemetrySpanDefinition {
	pub description: String,
	pub parents: TelemetryParentDefinition,
	#[serde(default)]
	pub start_attributes: serde_json::Map<String, serde_json::Value>,
	#[serde(default)]
	pub end_attributes: serde_json::Map<String, serde_json::Value>,
	#[serde(default, skip_serializing_if = "Option::is_none")]
	pub events: Option<serde_json::Map<String, serde_json::Value>>,
	#[serde(default)]
	pub status: serde_json::Value,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TelemetrySchemaDefinition {
	pub version: u32,
	#[serde(default)]
	pub spans: serde_json::Map<String, serde_json::Value>,
	#[serde(default, skip_serializing_if = "Option::is_none")]
	pub metrics: Option<serde_json::Map<String, serde_json::Value>>,
}

/// Typed identity helper for serializable telemetry schema data.
pub fn define_telemetry_schema<T>(schema: T) -> T {
	schema
}

/// Non-secret status helper for tests: attributes with `undefined` removed.
pub fn copy_attributes(attributes: Option<&SpanAttributes>) -> SpanAttributes {
	attributes.cloned().unwrap_or_default()
}

/// A callback error that becomes a span's automatic error status: `StatusError` keeps its details, while any
/// other rejection value settles as an error without details (a JavaScript non-`Error` throw).
pub trait SpanCallbackError {
	fn status_error(&self) -> Option<StatusError>;
}

impl SpanCallbackError for StatusError {
	fn status_error(&self) -> Option<StatusError> {
		Some(self.clone())
	}
}

impl SpanCallbackError for () {
	fn status_error(&self) -> Option<StatusError> {
		None
	}
}

/// A per-span starter bound to one explicit parent context, as `createTypedSpanStarter` returns.
pub struct TypedSpanStarter<'a> {
	context: &'a dyn TelemetryContext,
}

impl<'a> TypedSpanStarter<'a> {
	/// Starts `name`, runs `callback` with the span and a starter bound to it, and settles the span: an `Err`
	/// settles as an error status unless the callback set one explicitly.
	pub fn start_span<T, E>(
		&self,
		name: &str,
		attributes: SpanAttributes,
		callback: impl FnOnce(&dyn TelemetrySpanHandle, &TypedSpanStarter<'_>) -> Result<T, E>,
	) -> Result<T, E>
	where
		E: SpanCallbackError,
	{
		let span = self.context.start_span(SpanOptions {
			name: name.to_owned(),
			attributes,
			links: Vec::new(),
		});
		let child = TypedSpanStarter { context: &*span };
		match callback(&*span, &child) {
			Ok(value) => {
				span.end();
				Ok(value)
			}
			Err(error) => {
				span.end_with_error(error.status_error());
				Err(error)
			}
		}
	}
}

/// Bind an explicit parent context to the combined span vocabulary of one or more schemas. Schema values are used
/// only for type inference in the reference, where no runtime schema validation is performed.
pub fn create_typed_span_starter<'a>(
	telemetry_context: &'a dyn TelemetryContext,
	_schemas: &[TelemetrySchemaDefinition],
) -> TypedSpanStarter<'a> {
	TypedSpanStarter {
		context: telemetry_context,
	}
}
