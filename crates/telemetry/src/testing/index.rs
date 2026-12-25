//! Port of `packages/telemetry/src/testing/index.ts`: conformance entry points.

pub use super::conformance::create_telemetry_adapter_conformance;
pub use super::types::{
	TelemetryAdapterConformanceCase, TelemetryAdapterFixture, TelemetryAdapterFixtureFactory,
};
