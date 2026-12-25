//! Port of `packages/telemetry/src/metrics.ts`.

use std::collections::BTreeMap;
use std::sync::Arc;

use serde::{Deserialize, Serialize};

use crate::{SpanAttributes, TelemetryContext};

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct InstrumentOptions {
	#[serde(default, skip_serializing_if = "Option::is_none")]
	pub description: Option<String>,
	#[serde(default, skip_serializing_if = "Option::is_none")]
	pub unit: Option<String>,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HistogramOptions {
	#[serde(flatten)]
	pub instrument: InstrumentOptions,
	/// Bucket hints; callers supply finite, strictly increasing values.
	#[serde(default, skip_serializing_if = "Option::is_none")]
	pub boundaries: Option<Vec<f64>>,
}

pub trait TelemetryCounter: Send + Sync {
	fn add(&self, value: f64, attributes: SpanAttributes);
}

pub trait TelemetryUpDownCounter: Send + Sync {
	fn add(&self, value: f64, attributes: SpanAttributes);
}

pub trait TelemetryHistogram: Send + Sync {
	fn record(&self, value: f64, attributes: SpanAttributes, context: Option<&dyn TelemetryContext>);
}

/// Optional adapter capability with synchronous factories and recording methods.
pub trait TelemetryMetrics: Send + Sync {
	fn counter(&self, name: &str, options: Option<&InstrumentOptions>) -> Arc<dyn TelemetryCounter>;
	fn up_down_counter(&self, name: &str, options: Option<&InstrumentOptions>) -> Arc<dyn TelemetryUpDownCounter>;
	fn histogram(&self, name: &str, options: Option<&HistogramOptions>) -> Arc<dyn TelemetryHistogram>;
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum MetricDefinitionKind {
	#[default]
	Counter,
	UpDownCounter,
	Histogram,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TelemetryMetricAttributeDefinition {
	pub description: String,
	pub required: bool,
	#[serde(rename = "type", default, skip_serializing_if = "Option::is_none")]
	pub attribute_type: Option<String>,
	#[serde(default, skip_serializing_if = "Option::is_none")]
	pub cardinality: Option<String>,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TelemetryMetricDefinition {
	pub description: String,
	#[serde(default, skip_serializing_if = "Option::is_none")]
	pub unit: Option<String>,
	#[serde(default)]
	pub attributes: BTreeMap<String, TelemetryMetricAttributeDefinition>,
	pub kind: MetricDefinitionKind,
	#[serde(default, skip_serializing_if = "Option::is_none")]
	pub boundaries: Option<Vec<f64>>,
}

/// Bind instrument names, kinds, metadata, and measurement attributes to schema definitions.
pub struct TypedTelemetryMetrics {
	metrics: Arc<dyn TelemetryMetrics>,
	definitions: BTreeMap<String, TelemetryMetricDefinition>,
}

impl TypedTelemetryMetrics {
	pub fn counter(&self, name: &str) -> Arc<dyn TelemetryCounter> {
		let options = self.options(name);
		self.metrics.counter(name, options.as_ref())
	}

	pub fn up_down_counter(&self, name: &str) -> Arc<dyn TelemetryUpDownCounter> {
		let options = self.options(name);
		self.metrics.up_down_counter(name, options.as_ref())
	}

	pub fn histogram(&self, name: &str) -> Arc<dyn TelemetryHistogram> {
		let definition = self.definitions.get(name);
		let options = definition.map(|definition| HistogramOptions {
			instrument: InstrumentOptions {
				description: Some(definition.description.clone()),
				unit: definition.unit.clone(),
			},
			boundaries: definition.boundaries.clone(),
		});
		self.metrics.histogram(name, options.as_ref())
	}

	fn options(&self, name: &str) -> Option<InstrumentOptions> {
		self.definitions.get(name).map(|definition| InstrumentOptions {
			description: Some(definition.description.clone()),
			unit: definition.unit.clone(),
		})
	}
}

/// Create typed metrics over an adapter and a set of metric definitions.
pub fn create_typed_metrics(
	metrics: Arc<dyn TelemetryMetrics>,
	definitions: impl IntoIterator<Item = (String, TelemetryMetricDefinition)>,
) -> TypedTelemetryMetrics {
	TypedTelemetryMetrics {
		metrics,
		definitions: definitions.into_iter().collect(),
	}
}
