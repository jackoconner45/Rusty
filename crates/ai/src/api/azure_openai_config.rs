//! Port of `packages/ai/src/api/azure-openai-config.ts`.

pub use crate::api::azure_openai_responses::{
	AzureOpenAIResponsesOptions as AzureEndpointOptions, resolve_azure_base_url, resolve_azure_config,
	resolve_deployment_name,
};

use crate::types::Model;

/// Resolve the Azure deployment name using a plain options table (non-stream callers).
pub fn resolve_deployment_name_with_env(model: &Model, options: Option<&AzureEndpointOptions>) -> String {
	match options {
		Some(options) => resolve_deployment_name(model, options),
		None => resolve_deployment_name(model, &AzureEndpointOptions::default()),
	}
}
