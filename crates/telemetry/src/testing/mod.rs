//! Port of `packages/telemetry/src/testing`: adapter conformance cases.

pub mod conformance;
pub mod index;
pub mod types;

pub use index::{
	create_telemetry_adapter_conformance, TelemetryAdapterConformanceCase, TelemetryAdapterFixture,
	TelemetryAdapterFixtureFactory,
};
