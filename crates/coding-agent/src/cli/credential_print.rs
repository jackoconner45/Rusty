//! Port of `packages/coding-agent/src/cli/credential-print.ts`.

use std::collections::HashMap;
use std::fmt;

use rusty_ai::auth::CredentialInfo;
use rusty_ai::auth::types::AuthOperationOptions;
use rusty_ai::models::Provider;
use rusty_ai::types::Model;
use tokio_util::sync::CancellationToken;

use crate::cli::args::Args;
use crate::cli::auth_command::{AuthCommandError, AuthCommandKind, get_auth_credential, validate_auth_command_args};
use crate::core::model_resolver::{
	ModelReferenceRequest, ModelReferenceResult, ResolveCliModelOptions, ThinkingSuffix, resolve_cli_model,
	resolve_model_reference,
};
use crate::core::model_runtime::{ModelRuntime, ModelRuntimeAuthOverrides};

const DEFAULT_BEARER_TOKEN_MIN_EXPIRY_MS: f64 = 30.0 * 60_000.0;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CredentialPrintKind {
	ApiKey,
	BearerToken,
}

impl CredentialPrintKind {
	fn auth_kind(self) -> AuthCommandKind {
		match self {
			Self::ApiKey => AuthCommandKind::ApiKey,
			Self::BearerToken => AuthCommandKind::BearerToken,
		}
	}
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CredentialPrintError {
	AuthCommand(AuthCommandError),
	Other(String),
}

impl From<AuthCommandError> for CredentialPrintError {
	fn from(error: AuthCommandError) -> Self {
		Self::AuthCommand(error)
	}
}

impl fmt::Display for CredentialPrintError {
	fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
		match self {
			Self::AuthCommand(error) => f.write_str(&error.message),
			Self::Other(message) => f.write_str(message),
		}
	}
}

impl std::error::Error for CredentialPrintError {}

fn auth_error(message: impl Into<String>) -> CredentialPrintError {
	CredentialPrintError::AuthCommand(AuthCommandError {
		message: message.into(),
	})
}

/// Resolve one configured provider credential.
///
/// This intentionally calls `ModelRuntime.get_auth()`, which refreshes and persists OAuth
/// credentials with less than five minutes remaining through the normal request-auth path.
pub async fn resolve_credential_for_print(
	args: &Args,
	model_runtime: &ModelRuntime,
	kind: CredentialPrintKind,
	min_expiry_ms: Option<u64>,
	signal: Option<CancellationToken>,
) -> Result<String, CredentialPrintError> {
	let (cli_provider, cli_model) = validate_auth_command_args(args, kind.auth_kind())?;
	let stored = model_runtime
		.list_credentials(Some(AuthOperationOptions { cancel: signal.clone() }))
		.await
		.map_err(CredentialPrintError::Other)?;
	let credential_types: HashMap<String, String> = stored
		.into_iter()
		.map(|credential: CredentialInfo| (credential.provider_id, credential.credential_type))
		.collect();
	let mut providers: Vec<(String, Option<Model>)> = Vec::new();
	if let Some(cli_provider) = cli_provider.as_deref() {
		let Some(provider) = model_runtime.get_provider(cli_provider) else {
			return Err(auth_error(format!(
				"Unknown provider \"{cli_provider}\". Use --list-models to see available providers."
			)));
		};
		let provider_id = provider.id().to_string();
		if let Some(cli_model) = cli_model.as_deref() {
			let resolved = resolve_cli_model(&ResolveCliModelOptions {
				cli_provider: Some(provider.id()),
				cli_model: Some(cli_model),
				cli_thinking: None,
				inline_api_key: false,
				model_runtime,
			});
			let Some(model) = resolved.model else {
				return Err(auth_error(resolved.error.unwrap_or_else(|| {
					"Unable to resolve the requested provider/model".to_string()
				})));
			};
			providers.push((provider_id, Some(model)));
		} else {
			providers.push((provider_id, None));
		}
	} else {
		let Some(cli_model) = cli_model.as_deref() else {
			return Err(auth_error("Unable to resolve the requested provider/model"));
		};
		let models = model_runtime.get_models(None);
		for provider in model_runtime.get_providers() {
			if !credential_types.contains_key(provider.id()) && !model_runtime.has_configured_auth(provider.id()) {
				continue;
			}
			let resolved = resolve_model_reference(
				&ModelReferenceRequest {
					text: cli_model,
					provider: Some(provider.id()),
					thinking_suffix: ThinkingSuffix::Strict,
					fuzzy: true,
				},
				&models,
				|_| true,
			);
			if let ModelReferenceResult::Resolved { model, .. } = resolved {
				providers.push((provider.id().to_string(), Some(model)));
			}
		}
		if providers.is_empty() {
			return Err(auth_error(format!(
				"Model \"{cli_model}\" not found. Use --list-models to see available models."
			)));
		}
	}

	let mut credentials: Vec<(String, String)> = Vec::new();
	for (provider_id, model) in &providers {
		let credential_type = credential_types.get(provider_id).map(String::as_str);
		if kind == CredentialPrintKind::ApiKey && credential_type == Some("oauth") {
			continue;
		}
		if kind == CredentialPrintKind::BearerToken && credential_type != Some("oauth") {
			continue;
		}
		let overrides = ModelRuntimeAuthOverrides {
			api_key: None,
			env: None,
			min_oauth_validity_ms: (kind == CredentialPrintKind::BearerToken).then(|| {
				min_expiry_ms
					.map(|value| value as f64)
					.unwrap_or(DEFAULT_BEARER_TOKEN_MIN_EXPIRY_MS)
			}),
			cancel: signal.clone(),
		};
		let auth = match model {
			Some(model) => model_runtime.get_auth_for_model(model, Some(overrides)).await,
			None => model_runtime.get_auth(provider_id, Some(overrides)).await,
		}
		.map_err(CredentialPrintError::Other)?;
		if let Some(value) = get_auth_credential(auth.as_ref()) {
			credentials.push((provider_id.clone(), value));
		}
	}

	if credentials.len() == 1 {
		return Ok(credentials[0].1.clone());
	}
	if credentials.is_empty() {
		let provider_id = providers.first().map(|(id, _)| id.as_str());
		let credential_type = provider_id.and_then(|id| credential_types.get(id).map(String::as_str));
		if cli_provider.is_some() && kind == CredentialPrintKind::ApiKey && credential_type == Some("oauth") {
			return Err(auth_error(format!(
				"Provider \"{}\" is configured with OAuth, not an API key",
				provider_id.unwrap_or("")
			)));
		}
		if cli_provider.is_some() && kind == CredentialPrintKind::BearerToken && credential_type != Some("oauth") {
			return Err(auth_error(format!(
				"Provider \"{}\" is not configured with an OAuth bearer token",
				provider_id.unwrap_or("")
			)));
		}
		let credential_label = match kind {
			CredentialPrintKind::ApiKey => "API key",
			CredentialPrintKind::BearerToken => "OAuth bearer token",
		};
		return Err(auth_error(format!("No usable {credential_label} is configured")));
	}
	let ids = credentials
		.iter()
		.map(|(provider_id, _)| provider_id.as_str())
		.collect::<Vec<_>>()
		.join(", ");
	Err(auth_error(format!(
		"Multiple configured providers matched ({ids}). Specify --provider."
	)))
}

// Keep the Provider trait in scope for provider.id() calls on Arc<dyn Provider>.
#[allow(dead_code)]
fn _provider_trait_in_scope(provider: &dyn Provider) -> &str {
	provider.id()
}

#[cfg(test)]
mod tests {
	use super::*;
	use crate::cli::args::parse_args;
	use crate::core::model_runtime::CreateModelRuntimeOptions;
	use crate::core::models_store::InMemoryCodingAgentModelsStore;
	use rusty_ai::auth::Credential;
	use rusty_ai::auth::types::{ApiKeyCredential, OAuthCredential};
	use std::sync::Arc;

	fn parse(values: &[&str]) -> Args {
		parse_args(&values.iter().map(|value| value.to_string()).collect::<Vec<_>>())
	}

	fn credential_store(data: &[(&str, Credential)]) -> Arc<dyn rusty_ai::auth::CredentialStore> {
		let mut map = std::collections::BTreeMap::new();
		for (provider, credential) in data {
			map.insert((*provider).to_string(), credential.clone());
		}
		Arc::new(crate::core::auth_storage::AuthStorage::in_memory(map))
	}

	async fn runtime_with(data: &[(&str, Credential)]) -> ModelRuntime {
		ModelRuntime::create(CreateModelRuntimeOptions {
			credentials: Some(credential_store(data)),
			models_store: Some(Arc::new(InMemoryCodingAgentModelsStore::new())),
			allow_model_network: Some(false),
			refresh_on_create: Some(false),
			..Default::default()
		})
		.await
	}

	fn api_key(key: &str) -> Credential {
		Credential::ApiKey(ApiKeyCredential {
			key: Some(key.to_string()),
			env: None,
		})
	}

	fn oauth(access: &str, refresh: &str, expires: f64) -> Credential {
		Credential::OAuth(OAuthCredential {
			access: access.to_string(),
			refresh: refresh.to_string(),
			expires,
			..Default::default()
		})
	}

	const FAR_FUTURE_MS: f64 = 9_999_999_999_999.0;

	fn message(error: CredentialPrintError) -> String {
		match error {
			CredentialPrintError::AuthCommand(error) => error.message,
			CredentialPrintError::Other(message) => message,
		}
	}

	#[tokio::test]
	async fn prints_a_resolved_api_key() {
		let runtime = runtime_with(&[("openai", api_key("test-api-key"))]).await;
		let result = resolve_credential_for_print(
			&parse(&["--provider", "openai"]),
			&runtime,
			CredentialPrintKind::ApiKey,
			None,
			None,
		)
		.await
		.unwrap();
		assert_eq!(result, "test-api-key");
	}

	#[tokio::test]
	async fn resolves_model_without_provider_only_among_configured_providers() {
		let runtime = runtime_with(&[
			("openai", api_key("openai-test-key")),
			("anthropic", api_key("anthropic-test-key")),
		])
		.await;
		let result = resolve_credential_for_print(
			&parse(&["--model", "gpt-5.5"]),
			&runtime,
			CredentialPrintKind::ApiKey,
			None,
			None,
		)
		.await
		.unwrap();
		assert_eq!(result, "openai-test-key");
	}

	#[tokio::test]
	async fn prints_bearer_tokens_resolved_from_authorization_header() {
		let runtime = runtime_with(&[(
			"kimi-coding",
			oauth("header-test-token", "test-refresh-token", FAR_FUTURE_MS),
		)])
		.await;
		let result = resolve_credential_for_print(
			&parse(&["--provider", "kimi-coding"]),
			&runtime,
			CredentialPrintKind::BearerToken,
			None,
			None,
		)
		.await
		.unwrap();
		assert_eq!(result, "header-test-token");
	}

	#[tokio::test]
	async fn reports_invalid_arguments_and_credential_types() {
		let runtime = runtime_with(&[
			("openai", api_key("test-key")),
			("openai-codex", oauth("access", "refresh", FAR_FUTURE_MS)),
		])
		.await;
		let error = resolve_credential_for_print(&parse(&[]), &runtime, CredentialPrintKind::ApiKey, None, None)
			.await
			.unwrap_err();
		assert_eq!(
			message(error),
			"Credential printing requires --provider <provider> or --model <model>"
		);
		let error = resolve_credential_for_print(
			&parse(&["--provider", "openai-codex"]),
			&runtime,
			CredentialPrintKind::ApiKey,
			None,
			None,
		)
		.await
		.unwrap_err();
		assert_eq!(
			message(error),
			"Provider \"openai-codex\" is configured with OAuth, not an API key"
		);
		let error = resolve_credential_for_print(
			&parse(&["--provider", "openai"]),
			&runtime,
			CredentialPrintKind::BearerToken,
			None,
			None,
		)
		.await
		.unwrap_err();
		assert_eq!(
			message(error),
			"Provider \"openai\" is not configured with an OAuth bearer token"
		);
		let error = resolve_credential_for_print(
			&parse(&["--provider", "nope"]),
			&runtime,
			CredentialPrintKind::ApiKey,
			None,
			None,
		)
		.await
		.unwrap_err();
		assert_eq!(
			message(error),
			"Unknown provider \"nope\". Use --list-models to see available providers."
		);
		let empty = runtime_with(&[]).await;
		let error = resolve_credential_for_print(
			&parse(&["--model", "totally-missing-model"]),
			&empty,
			CredentialPrintKind::ApiKey,
			None,
			None,
		)
		.await
		.unwrap_err();
		assert_eq!(
			message(error),
			"Model \"totally-missing-model\" not found. Use --list-models to see available models."
		);
	}
}
