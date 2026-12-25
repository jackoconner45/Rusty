//! Port of `packages/telemetry/src/testing/types.ts`: the callback-free fixture contract for adapter conformance.

use std::sync::Arc;

use crate::memory::{RecordedTelemetryMeasurement, RecordedTelemetrySpan};
use crate::{TelemetryContext, TelemetryMetrics, TelemetryPropagation};

/// A fresh adapter instance and normalized snapshot readers owned by one conformance case.
pub struct TelemetryAdapterFixture {
	pub context: Arc<dyn TelemetryContext>,
	pub propagation: Option<Arc<dyn TelemetryPropagation>>,
	pub metrics: Option<Arc<dyn TelemetryMetrics>>,
	pub get_metrics: Option<Arc<dyn Fn() -> Vec<RecordedTelemetryMeasurement> + Send + Sync>>,
	pub get_spans: Arc<dyn Fn() -> Vec<RecordedTelemetrySpan> + Send + Sync>,
	pub dispose: Option<Arc<dyn Fn() + Send + Sync>>,
}

impl TelemetryAdapterFixture {
	pub fn get_metrics(&self) -> Option<Vec<RecordedTelemetryMeasurement>> {
		self.get_metrics.as_ref().map(|read| read())
	}

	pub fn get_spans(&self) -> Vec<RecordedTelemetrySpan> {
		(self.get_spans)()
	}
}

/// Creates an isolated adapter fixture for one conformance case.
pub type TelemetryAdapterFixtureFactory = Arc<dyn Fn() -> TelemetryAdapterFixture + Send + Sync>;

/// A runner-independent conformance case that can be registered with any test framework.
pub struct TelemetryAdapterConformanceCase {
	pub group: &'static str,
	pub name: &'static str,
	run: Arc<dyn Fn() + Send + Sync>,
}

impl TelemetryAdapterConformanceCase {
	pub fn run(&self) {
		(self.run)();
	}
}

pub(crate) fn create_case(
	factory: &TelemetryAdapterFixtureFactory,
	group: &'static str,
	name: &'static str,
	test: impl Fn(TelemetryAdapterFixture) + Send + Sync + 'static,
) -> TelemetryAdapterConformanceCase {
	let factory = factory.clone();
	TelemetryAdapterConformanceCase {
		group,
		name,
		run: Arc::new(move || {
			let fixture = factory();
			test(fixture);
		}),
	}
}
