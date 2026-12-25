//! Port of `packages/ai`: model catalog, providers, streaming, and authentication.
//!
//! Module paths mirror `packages/ai/src`; names are snake_case for functions and `PascalCase`
//! for types.

#![deny(unsafe_code)]
// Style lints that do not affect behavior; the port keeps the reference's control flow.
#![allow(
	clippy::collapsible_if,
	clippy::derivable_impls,
	clippy::explicit_counter_loop,
	clippy::extend_with_drain,
	clippy::if_same_then_else,
	clippy::large_enum_variant,
	clippy::manual_map,
	clippy::needless_return,
	clippy::never_loop,
	clippy::redundant_closure,
	clippy::too_many_arguments,
	clippy::type_complexity,
	clippy::unnecessary_filter_map,
	clippy::while_let_loop
)]

pub mod api;
pub mod auth;
pub mod bedrock_provider;
pub mod bun_oauth;
pub mod cache_warming;
pub mod classifier_api_registry;
pub mod cli;
pub mod compat;
pub mod env_api_keys;
pub mod hooks;
pub mod image_models;
pub mod images;
pub mod images_api_registry;
pub mod index;
pub mod lazy_bedrock_provider;
pub mod lazy_oauth;
pub mod legacy_api_aliases;
pub mod model_catalog;
pub mod model_schema;
pub mod models;
pub mod models_generated;
pub mod models_store;
pub mod oauth;
pub mod providers;
pub mod session_resources;
pub mod telemetry;
pub mod types;
pub mod utils;

pub use crate::auth::env_api_keys::*;
pub use crate::models::{Models, Provider, calculate_cost, clamp_thinking_level, get_supported_thinking_levels};
pub use crate::types::*;
pub use crate::utils::event_stream::{
	AssistantMessageEventStream, AssistantMessageEventStreamSender, create_assistant_message_event_stream,
};
