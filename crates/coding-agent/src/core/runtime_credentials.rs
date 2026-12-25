//! Port of `packages/coding-agent/src/core/runtime-credentials.ts`.

use std::sync::Mutex;

use indexmap::IndexMap;
use rusty_ai::auth::credential_store::AuthResult;
use rusty_ai::auth::types::ApiKeyCredential;
use rusty_ai::auth::{Credential, CredentialInfo, CredentialStore};

/// Async credential store overlay for non-persistent runtime API keys.
///
/// The Rust `CredentialStore` trait is synchronous, so modifications are written
/// before returning and `settled` is a no-op kept for parity with callers that
/// await pending OAuth refresh writes.
pub struct RuntimeCredentials {
	store: Box<dyn CredentialStore>,
	overrides: Mutex<IndexMap<String, String>>,
}

impl RuntimeCredentials {
	pub fn new(store: Box<dyn CredentialStore>) -> Self {
		Self {
			store,
			overrides: Mutex::new(IndexMap::new()),
		}
	}

	pub fn set_runtime_api_key(&self, provider_id: &str, api_key: &str) {
		self.overrides
			.lock()
			.unwrap_or_else(|poisoned| poisoned.into_inner())
			.insert(provider_id.to_string(), api_key.to_string());
	}

	pub fn remove_runtime_api_key(&self, provider_id: &str) {
		self.overrides
			.lock()
			.unwrap_or_else(|poisoned| poisoned.into_inner())
			.shift_remove(provider_id);
	}

	pub fn has_runtime_api_key(&self, provider_id: &str) -> bool {
		self.overrides
			.lock()
			.unwrap_or_else(|poisoned| poisoned.into_inner())
			.contains_key(provider_id)
	}

	/// Resolves once every modification started so far has been written or failed.
	pub async fn settled(&self) {}
}

impl CredentialStore for RuntimeCredentials {
	fn read(&self, provider_id: &str) -> AuthResult<Option<Credential>> {
		let override_key = self
			.overrides
			.lock()
			.unwrap_or_else(|poisoned| poisoned.into_inner())
			.get(provider_id)
			.cloned();
		if let Some(key) = override_key {
			return Ok(Some(Credential::ApiKey(ApiKeyCredential {
				key: Some(key),
				env: None,
			})));
		}
		self.store.read(provider_id)
	}

	fn list(&self) -> AuthResult<Vec<CredentialInfo>> {
		let entries = self.store.list()?;
		let mut by_provider: IndexMap<String, CredentialInfo> = entries
			.into_iter()
			.map(|info| (info.provider_id.clone(), info))
			.collect();
		let overrides = self.overrides.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
		for provider_id in overrides.keys() {
			by_provider.insert(
				provider_id.clone(),
				CredentialInfo {
					provider_id: provider_id.clone(),
					credential_type: "api_key".to_string(),
				},
			);
		}
		Ok(by_provider.into_values().collect())
	}

	fn modify(
		&self,
		provider_id: &str,
		change: &mut dyn FnMut(Option<Credential>) -> AuthResult<Option<Credential>>,
	) -> AuthResult<Option<Credential>> {
		self.store.modify(provider_id, change)
	}

	fn delete(&self, provider_id: &str) -> AuthResult<()> {
		self.store.delete(provider_id)?;
		self.overrides
			.lock()
			.unwrap_or_else(|poisoned| poisoned.into_inner())
			.shift_remove(provider_id);
		Ok(())
	}
}

#[cfg(test)]
mod tests {
	use super::*;
	use rusty_ai::auth::{InMemoryCredentialStore, types::OAuthCredential};

	fn oauth(refresh: &str) -> Credential {
		Credential::OAuth(OAuthCredential {
			refresh: refresh.to_string(),
			access: "access".to_string(),
			expires: 123.0,
			extra: Default::default(),
		})
	}

	fn store() -> InMemoryCredentialStore {
		InMemoryCredentialStore::new()
	}

	#[test]
	fn runtime_key_overrides_store_and_is_listed() {
		let inner = store();
		inner.modify("anthropic", &mut |_| Ok(Some(oauth("refresh")))).unwrap();
		let credentials = RuntimeCredentials::new(Box::new(inner));

		assert!(!credentials.has_runtime_api_key("anthropic"));
		credentials.set_runtime_api_key("anthropic", "runtime-key");
		assert!(credentials.has_runtime_api_key("anthropic"));
		let credential = credentials.read("anthropic").unwrap().unwrap();
		assert_eq!(
			credential,
			Credential::ApiKey(ApiKeyCredential {
				key: Some("runtime-key".into()),
				env: None,
			})
		);

		credentials.set_runtime_api_key("openai", "other-key");
		let entries = credentials.list().unwrap();
		assert_eq!(entries.len(), 2);
		assert_eq!(
			entries
				.iter()
				.find(|entry| entry.provider_id == "anthropic")
				.unwrap()
				.credential_type,
			"api_key"
		);
		assert_eq!(
			entries
				.iter()
				.find(|entry| entry.provider_id == "openai")
				.unwrap()
				.credential_type,
			"api_key"
		);
	}

	#[test]
	fn removing_runtime_key_restores_store_value() {
		let inner = store();
		inner.modify("anthropic", &mut |_| Ok(Some(oauth("refresh")))).unwrap();
		let credentials = RuntimeCredentials::new(Box::new(inner));
		credentials.set_runtime_api_key("anthropic", "runtime-key");
		credentials.remove_runtime_api_key("anthropic");
		assert!(!credentials.has_runtime_api_key("anthropic"));
		assert_eq!(credentials.read("anthropic").unwrap(), Some(oauth("refresh")));
	}

	#[tokio::test]
	async fn modify_delegates_and_delete_drops_override() {
		let credentials = RuntimeCredentials::new(Box::new(store()));
		credentials
			.modify("anthropic", &mut |current| {
				assert!(current.is_none());
				Ok(Some(oauth("refresh")))
			})
			.unwrap();
		credentials.set_runtime_api_key("anthropic", "runtime-key");
		credentials.delete("anthropic").unwrap();
		assert!(!credentials.has_runtime_api_key("anthropic"));
		assert_eq!(credentials.read("anthropic").unwrap(), None);
		credentials.settled().await;
	}
}
