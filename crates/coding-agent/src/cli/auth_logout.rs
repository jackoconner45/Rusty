//! Port of `packages/coding-agent/src/cli/auth-logout.ts`.

use rusty_ai::auth::types::AuthOperationOptions;
use rusty_tui::utils::replace_control_characters;
use tokio_util::sync::CancellationToken;

use crate::cli::auth_terminal::AuthOutput;
use crate::config::APP_NAME;
use crate::core::model_runtime::ModelRuntime;

pub async fn run_auth_logout(
	args: &[String],
	model_runtime: &ModelRuntime,
	terminal: &dyn AuthOutput,
	signal: Option<CancellationToken>,
) -> i32 {
	let usage = format!("{APP_NAME} auth logout <provider>");
	let Some(provider_ref) = args.first() else {
		terminal.error(&format!("Usage: {usage}"));
		return 1;
	};
	if provider_ref.starts_with('-') || args.len() > 1 {
		terminal.error(&format!("Usage: {usage}"));
		return 1;
	}

	let stored = match model_runtime
		.list_credentials(Some(AuthOperationOptions { cancel: signal.clone() }))
		.await
	{
		Ok(stored) => stored,
		Err(error) => {
			terminal.error(&format!("Could not read stored credentials: {error}"));
			return 1;
		}
	};
	let normalized = provider_ref.trim().to_lowercase();
	let provider = if normalized.is_empty() {
		None
	} else {
		model_runtime
			.get_providers()
			.into_iter()
			.find(|provider| provider.id().to_lowercase() == normalized || provider.name().to_lowercase() == normalized)
	};
	let credential_provider_id = provider
		.as_ref()
		.map(|provider| provider.id().to_string())
		.unwrap_or_else(|| provider_ref.clone());
	let credential = stored
		.iter()
		.find(|credential| credential.provider_id == credential_provider_id);
	if provider.is_none() && credential.is_none() {
		terminal.error(&format!(
			"Unknown provider \"{}\".",
			replace_control_characters(provider_ref)
		));
		let mut stored_ids: Vec<String> = stored.iter().map(|credential| credential.provider_id.clone()).collect();
		stored_ids.sort();
		let list = if stored_ids.is_empty() {
			"none".to_string()
		} else {
			stored_ids.join(", ")
		};
		terminal.error(&format!("Stored credentials: {list}"));
		return 1;
	}
	let provider_name = provider
		.as_ref()
		.map(|provider| provider.name().to_string())
		.unwrap_or_else(|| provider_ref.clone());
	let Some(credential) = credential else {
		terminal.write(&format!(
			"No stored credentials for {provider_name}. Environment variables and models.json config are unchanged."
		));
		return 0;
	};

	if let Err(message) = model_runtime
		.logout(
			&credential.provider_id,
			Some(AuthOperationOptions { cancel: signal.clone() }),
		)
		.await
	{
		// The runtime exposes the synchronization error's display text; recognize it to keep the
		// reference's distinct partial-success message.
		if message.starts_with("Credential logout committed for ") {
			terminal.error(&format!(
				"Credentials removed for {provider_name}, but local model state could not be synchronized: {message}"
			));
		} else {
			terminal.error(&format!("Logout failed: {message}"));
		}
		return 1;
	}
	if credential.credential_type == "oauth" {
		terminal.write(&format!("Logged out of {provider_name}."));
	} else {
		terminal.write(&format!(
			"Removed stored API key for {provider_name}. Environment variables and models.json config are unchanged."
		));
	}
	0
}

#[cfg(test)]
mod tests {
	use super::*;
	use crate::core::model_runtime::CreateModelRuntimeOptions;
	use crate::core::models_store::InMemoryCodingAgentModelsStore;
	use rusty_ai::auth::Credential;
	use rusty_ai::auth::CredentialStore;
	use rusty_ai::auth::types::{ApiKeyCredential, OAuthCredential};
	use std::cell::RefCell;
	use std::sync::Arc;

	#[derive(Default)]
	struct RecordingTerminal {
		lines: RefCell<Vec<String>>,
		errors: RefCell<Vec<String>>,
	}

	impl AuthOutput for RecordingTerminal {
		fn write(&self, line: &str) {
			self.lines.borrow_mut().push(line.to_string());
		}

		fn error(&self, line: &str) {
			self.errors.borrow_mut().push(line.to_string());
		}
	}

	fn oauth_credential() -> Credential {
		Credential::OAuth(OAuthCredential {
			access: "access".into(),
			refresh: "refresh".into(),
			expires: 9_999_999_999_999.0,
			..Default::default()
		})
	}

	fn api_key_credential(key: &str) -> Credential {
		Credential::ApiKey(ApiKeyCredential {
			key: Some(key.into()),
			env: None,
		})
	}

	async fn setup(
		data: &[(&str, Credential)],
	) -> (
		Arc<crate::core::auth_storage::AuthStorage>,
		ModelRuntime,
		RecordingTerminal,
	) {
		let mut map = std::collections::BTreeMap::new();
		for (provider, credential) in data {
			map.insert((*provider).to_string(), credential.clone());
		}
		let storage = Arc::new(crate::core::auth_storage::AuthStorage::in_memory(map));
		let runtime = ModelRuntime::create(CreateModelRuntimeOptions {
			credentials: Some(Arc::clone(&storage) as Arc<dyn CredentialStore>),
			models_store: Some(Arc::new(InMemoryCodingAgentModelsStore::new())),
			allow_model_network: Some(false),
			refresh_on_create: Some(false),
			..Default::default()
		})
		.await;
		(storage, runtime, RecordingTerminal::default())
	}

	fn args(values: &[&str]) -> Vec<String> {
		values.iter().map(|value| value.to_string()).collect()
	}

	#[tokio::test]
	async fn requires_exactly_one_provider() {
		let (_storage, runtime, terminal) = setup(&[]).await;
		for values in [&[][..], &["--api-key"], &["radius", "extra"]] {
			let code = run_auth_logout(&args(values), &runtime, &terminal, None).await;
			assert_eq!(code, 1);
			assert_eq!(
				terminal.errors.borrow().as_slice(),
				["Usage: rusty auth logout <provider>"]
			);
			terminal.errors.borrow_mut().clear();
		}
	}

	#[tokio::test]
	async fn removes_a_stored_account_login() {
		let (storage, runtime, terminal) = setup(&[("radius", oauth_credential())]).await;
		let code = run_auth_logout(&args(&["radius"]), &runtime, &terminal, None).await;
		assert_eq!(code, 0);
		assert_eq!(terminal.lines.borrow().as_slice(), ["Logged out of Radius."]);
		assert_eq!(storage.read("radius").unwrap(), None);
	}

	#[tokio::test]
	async fn removes_a_stored_api_key_by_provider_name_and_keeps_others() {
		let (storage, runtime, terminal) = setup(&[
			("openai", api_key_credential("sk-test")),
			("radius", oauth_credential()),
		])
		.await;
		let code = run_auth_logout(&args(&[" OpenAI "]), &runtime, &terminal, None).await;
		assert_eq!(code, 0);
		assert_eq!(
			terminal.lines.borrow().as_slice(),
			["Removed stored API key for OpenAI. Environment variables and models.json config are unchanged."]
		);
		assert_eq!(storage.read("openai").unwrap(), None);
		assert!(matches!(storage.read("radius").unwrap(), Some(Credential::OAuth(_))));
	}

	#[tokio::test]
	async fn succeeds_when_nothing_is_stored() {
		let (_storage, runtime, terminal) = setup(&[]).await;
		let code = run_auth_logout(&args(&["radius"]), &runtime, &terminal, None).await;
		assert_eq!(code, 0);
		assert_eq!(
			terminal.lines.borrow().as_slice(),
			["No stored credentials for Radius. Environment variables and models.json config are unchanged."]
		);
	}

	#[tokio::test]
	async fn removes_credentials_of_providers_that_are_not_loaded_matched_by_id() {
		let (storage, runtime, terminal) = setup(&[("extension-provider", oauth_credential())]).await;
		let code = run_auth_logout(&args(&["extension-provider"]), &runtime, &terminal, None).await;
		assert_eq!(code, 0);
		assert_eq!(
			terminal.lines.borrow().as_slice(),
			["Logged out of extension-provider."]
		);
		assert_eq!(storage.read("extension-provider").unwrap(), None);
	}

	#[tokio::test]
	async fn rejects_an_unknown_provider_and_lists_stored_credentials() {
		let (_storage, runtime, terminal) = setup(&[("radius", oauth_credential())]).await;
		let code = run_auth_logout(&args(&["nope"]), &runtime, &terminal, None).await;
		assert_eq!(code, 1);
		assert_eq!(
			terminal.errors.borrow().as_slice(),
			["Unknown provider \"nope\".", "Stored credentials: radius"]
		);
	}
}
