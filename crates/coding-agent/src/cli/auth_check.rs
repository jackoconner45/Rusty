//! Port of `packages/coding-agent/src/cli/auth-check.ts`.

use std::sync::Arc;

use rusty_ai::auth::{AuthType, Credential, CredentialStore};

use crate::cli::args::Args;
use crate::cli::auth_command::{AuthCommandError, AuthCommandKind, get_auth_credential, validate_auth_command_args};
use crate::core::model_resolver::{ResolveCliModelOptions, resolve_cli_model};
use crate::core::model_runtime::{CreateModelRuntimeOptions, ModelRuntime};
use crate::core::models_store::InMemoryCodingAgentModelsStore;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AuthCheckStatus {
	Ready,
	NotReady,
	Invalid,
}

impl AuthCheckStatus {
	pub fn as_str(self) -> &'static str {
		match self {
			Self::Ready => "ready",
			Self::NotReady => "not_ready",
			Self::Invalid => "invalid",
		}
	}
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AuthCheckReason {
	ProviderNotFound,
	CredentialsNotConfigured,
	CredentialNotAvailable,
	InvalidState,
}

impl AuthCheckReason {
	pub fn as_str(self) -> &'static str {
		match self {
			Self::ProviderNotFound => "provider_not_found",
			Self::CredentialsNotConfigured => "credentials_not_configured",
			Self::CredentialNotAvailable => "credential_not_available",
			Self::InvalidState => "invalid_state",
		}
	}
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AuthCheckResult {
	pub status: AuthCheckStatus,
	pub provider: String,
	pub reason: Option<AuthCheckReason>,
	pub auth_type: Option<&'static str>,
}

impl AuthCheckResult {
	fn ready(provider: String, auth_type: &'static str) -> Self {
		Self {
			status: AuthCheckStatus::Ready,
			provider,
			reason: None,
			auth_type: Some(auth_type),
		}
	}

	fn not_ready(provider: String, reason: AuthCheckReason) -> Self {
		Self {
			status: AuthCheckStatus::NotReady,
			provider,
			reason: Some(reason),
			auth_type: None,
		}
	}

	fn invalid(provider: String) -> Self {
		Self {
			status: AuthCheckStatus::Invalid,
			provider,
			reason: Some(AuthCheckReason::InvalidState),
			auth_type: None,
		}
	}
}

fn auth_error(message: impl Into<String>) -> AuthCommandError {
	AuthCommandError {
		message: message.into(),
	}
}

pub async fn check_provider_auth(
	args: &Args,
	model_runtime: &ModelRuntime,
	refresh: bool,
) -> Result<AuthCheckResult, AuthCommandError> {
	let (cli_provider, cli_model) = validate_auth_command_args(args, AuthCommandKind::Check)?;
	let mut provider = cli_provider;
	if let Some(cli_model) = cli_model {
		let resolved = resolve_cli_model(&ResolveCliModelOptions {
			cli_provider: provider.as_deref(),
			cli_model: Some(&cli_model),
			cli_thinking: None,
			inline_api_key: false,
			model_runtime,
		});
		if resolved.error.is_some() || resolved.model.is_none() {
			return Err(auth_error(
				resolved
					.error
					.unwrap_or_else(|| format!("Unable to resolve model \"{cli_model}\"")),
			));
		}
		let model = resolved.model.expect("model resolved when no error");
		provider = Some(model.provider);
	}
	let Some(provider) = provider else {
		return Err(auth_error("Unable to resolve an auth provider"));
	};
	if model_runtime.get_error().is_some() {
		return Ok(AuthCheckResult::invalid(provider));
	}
	if model_runtime.get_provider(&provider).is_none() {
		return Ok(AuthCheckResult::not_ready(provider, AuthCheckReason::ProviderNotFound));
	}
	let Ok(auth) = model_runtime.check_auth(&provider, None).await else {
		return Ok(AuthCheckResult::invalid(provider));
	};
	let Some(auth_check) = auth else {
		return Ok(AuthCheckResult::not_ready(
			provider,
			AuthCheckReason::CredentialsNotConfigured,
		));
	};
	if refresh {
		match model_runtime.get_auth(&provider, None).await {
			Ok(Some(_)) => {}
			Ok(None) => {
				return Ok(AuthCheckResult::not_ready(
					provider,
					AuthCheckReason::CredentialsNotConfigured,
				));
			}
			Err(_) => return Ok(AuthCheckResult::invalid(provider)),
		}
	}
	let auth_type = match auth_check.credential_type {
		AuthType::ApiKey => "api_key",
		AuthType::OAuth => "oauth",
	};
	Ok(AuthCheckResult::ready(provider, auth_type))
}

pub async fn get_provider_credential(
	provider_id: &str,
	model_runtime: &ModelRuntime,
	credentials: &dyn CredentialStore,
	refresh: bool,
) -> Result<Option<String>, String> {
	let credential = credentials.read(provider_id).map_err(|error| error.to_string())?;
	if !refresh && let Some(Credential::OAuth(oauth)) = credential {
		return Ok(Some(oauth.access));
	}
	let auth = model_runtime.get_auth(provider_id, None).await?;
	Ok(get_auth_credential(auth.as_ref()))
}

pub async fn create_auth_check_model_runtime(credentials: Arc<dyn CredentialStore>) -> ModelRuntime {
	ModelRuntime::create(CreateModelRuntimeOptions {
		credentials: Some(credentials),
		models_store: Some(Arc::new(InMemoryCodingAgentModelsStore::new())),
		allow_model_network: Some(false),
		refresh_on_create: Some(false),
		..Default::default()
	})
	.await
}

#[cfg(test)]
mod tests {
	use super::*;

	#[test]
	fn status_and_reason_strings_match_cli_json() {
		assert_eq!(AuthCheckStatus::Ready.as_str(), "ready");
		assert_eq!(AuthCheckStatus::NotReady.as_str(), "not_ready");
		assert_eq!(AuthCheckStatus::Invalid.as_str(), "invalid");
		assert_eq!(AuthCheckReason::ProviderNotFound.as_str(), "provider_not_found");
		assert_eq!(
			AuthCheckReason::CredentialsNotConfigured.as_str(),
			"credentials_not_configured"
		);
		assert_eq!(
			AuthCheckReason::CredentialNotAvailable.as_str(),
			"credential_not_available"
		);
		assert_eq!(AuthCheckReason::InvalidState.as_str(), "invalid_state");
	}

	#[tokio::test]
	async fn validation_errors_are_auth_command_errors() {
		let args = Args::default();
		let runtime = create_auth_check_model_runtime(Arc::new(rusty_ai::auth::InMemoryCredentialStore::new())).await;
		let error = check_provider_auth(&args, &runtime, false).await.unwrap_err();
		assert!(error.message.contains("require --provider"));
	}

	fn credential_store(data: &[(&str, rusty_ai::auth::Credential)]) -> Arc<dyn CredentialStore> {
		let mut map = std::collections::BTreeMap::new();
		for (provider, credential) in data {
			map.insert((*provider).to_string(), credential.clone());
		}
		Arc::new(crate::core::auth_storage::AuthStorage::in_memory(map))
	}

	fn args_for(values: &[&str]) -> Args {
		crate::cli::args::parse_args(&values.iter().map(|value| value.to_string()).collect::<Vec<_>>())
	}

	fn api_key_credential(key: &str) -> rusty_ai::auth::Credential {
		rusty_ai::auth::Credential::ApiKey(rusty_ai::auth::types::ApiKeyCredential {
			key: Some(key.to_string()),
			env: None,
		})
	}

	fn oauth_credential(access: &str, refresh: &str, expires: f64) -> rusty_ai::auth::Credential {
		rusty_ai::auth::Credential::OAuth(rusty_ai::auth::types::OAuthCredential {
			access: access.to_string(),
			refresh: refresh.to_string(),
			expires,
			..Default::default()
		})
	}

	#[tokio::test]
	async fn reports_a_configured_provider_as_ready() {
		let runtime =
			create_auth_check_model_runtime(credential_store(&[("openai", api_key_credential("test-key"))])).await;
		let result = check_provider_auth(&args_for(&["--provider", "openai"]), &runtime, false)
			.await
			.unwrap();
		assert_eq!(result.status, AuthCheckStatus::Ready);
		assert_eq!(result.provider, "openai");
		assert_eq!(result.auth_type, Some("api_key"));
		assert_eq!(result.reason, None);
	}

	#[tokio::test]
	async fn resolves_the_provider_from_model() {
		let runtime =
			create_auth_check_model_runtime(credential_store(&[("openai", api_key_credential("test-key"))])).await;
		let result = check_provider_auth(&args_for(&["--model", "openai/gpt-5.5"]), &runtime, false)
			.await
			.unwrap();
		assert_eq!(result.status, AuthCheckStatus::Ready);
		assert_eq!(result.provider, "openai");
		assert_eq!(result.auth_type, Some("api_key"));
		let result = check_provider_auth(
			&args_for(&["--provider", "openai", "--model", "gpt-5.5"]),
			&runtime,
			false,
		)
		.await
		.unwrap();
		assert_eq!(result.status, AuthCheckStatus::Ready);
		assert_eq!(result.provider, "openai");
	}

	#[tokio::test]
	async fn reports_unknown_provider_and_missing_credentials() {
		let runtime = create_auth_check_model_runtime(Arc::new(rusty_ai::auth::InMemoryCredentialStore::new())).await;
		let result = check_provider_auth(&args_for(&["--provider", "not-installed"]), &runtime, false)
			.await
			.unwrap();
		assert_eq!(result.status, AuthCheckStatus::NotReady);
		assert_eq!(result.provider, "not-installed");
		assert_eq!(result.reason, Some(AuthCheckReason::ProviderNotFound));
		let result = check_provider_auth(&args_for(&["--provider", "openai"]), &runtime, false)
			.await
			.unwrap();
		assert_eq!(result.status, AuthCheckStatus::NotReady);
		assert_eq!(result.reason, Some(AuthCheckReason::CredentialsNotConfigured));
	}

	#[tokio::test]
	async fn reads_credentials_without_refreshing_oauth_when_requested() {
		let store = credential_store(&[
			("openai", api_key_credential("test-key")),
			("openai-codex", oauth_credential("old-token", "refresh-token", 0.0)),
		]);
		let runtime = ModelRuntime::create(CreateModelRuntimeOptions {
			credentials: Some(Arc::clone(&store)),
			models_store: Some(Arc::new(InMemoryCodingAgentModelsStore::new())),
			allow_model_network: Some(false),
			refresh_on_create: Some(false),
			..Default::default()
		})
		.await;
		assert_eq!(
			get_provider_credential("openai", &runtime, store.as_ref(), false)
				.await
				.unwrap()
				.as_deref(),
			Some("test-key")
		);
		assert_eq!(
			get_provider_credential("openai-codex", &runtime, store.as_ref(), false)
				.await
				.unwrap()
				.as_deref(),
			Some("old-token")
		);
	}

	fn temp_auth_path(name: &str) -> std::path::PathBuf {
		let nanos = std::time::SystemTime::now()
			.duration_since(std::time::UNIX_EPOCH)
			.unwrap()
			.as_nanos();
		let dir = std::env::temp_dir().join(format!("rusty-auth-check-{name}-{}-{nanos}", std::process::id()));
		std::fs::create_dir_all(&dir).unwrap();
		dir.join("auth.json")
	}

	#[tokio::test]
	async fn reports_malformed_auth_state_as_invalid() {
		let path = temp_auth_path("invalid");
		std::fs::write(&path, "{invalid-json").unwrap();
		let store: Arc<dyn CredentialStore> = Arc::new(crate::core::auth_storage::ReadOnlyAuthStorage::new(Some(
			&path.to_string_lossy(),
		)));
		let runtime = create_auth_check_model_runtime(store).await;
		let result = check_provider_auth(&args_for(&["--provider", "openai"]), &runtime, false)
			.await
			.unwrap();
		assert_eq!(result.status, AuthCheckStatus::Invalid);
		assert_eq!(result.provider, "openai");
		assert_eq!(result.reason, Some(AuthCheckReason::InvalidState));
		let _ = std::fs::remove_dir_all(path.parent().unwrap());
	}

	#[tokio::test]
	async fn does_not_create_an_auth_file_or_its_parent_directory() {
		let path = temp_auth_path("missing")
			.parent()
			.unwrap()
			.join("agent")
			.join("auth.json");
		let store: Arc<dyn CredentialStore> = Arc::new(crate::core::auth_storage::ReadOnlyAuthStorage::new(Some(
			&path.to_string_lossy(),
		)));
		let runtime = create_auth_check_model_runtime(store).await;
		let result = check_provider_auth(&args_for(&["--provider", "openai"]), &runtime, false)
			.await
			.unwrap();
		assert_eq!(result.status, AuthCheckStatus::NotReady);
		assert_eq!(result.reason, Some(AuthCheckReason::CredentialsNotConfigured));
		assert!(!path.exists());
		assert!(!path.parent().unwrap().exists());
		let _ = std::fs::remove_dir_all(path.parent().unwrap().parent().unwrap());
	}

	#[tokio::test]
	async fn creates_an_auth_check_runtime_without_catalog_storage() {
		let runtime = create_auth_check_model_runtime(Arc::new(rusty_ai::auth::InMemoryCredentialStore::new())).await;
		assert!(runtime.get_provider("openai").is_some());
	}
}
