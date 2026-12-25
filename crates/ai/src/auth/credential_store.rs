//! Port of `packages/ai/src/auth/credential-store.ts`.

#![allow(
	clippy::while_let_loop,
	clippy::explicit_counter_loop,
	clippy::never_loop,
	clippy::needless_return
)]

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::Mutex;

use thiserror::Error;

use crate::auth::types::{Credential, CredentialInfo};

#[derive(Debug, Error)]
pub enum AuthError {
	#[error("auth storage error: {0}")]
	Storage(String),
	#[error("unsupported auth operation: {0}")]
	Unsupported(String),
	#[error("auth aborted")]
	Aborted,
	#[error("{0}")]
	Message(String),
}

pub type AuthResult<T> = Result<T, AuthError>;

/// App-owned credential storage, keyed by `Provider.id`, one credential per provider.
pub trait CredentialStore: Send + Sync {
	fn read(&self, provider_id: &str) -> AuthResult<Option<Credential>>;
	fn list(&self) -> AuthResult<Vec<CredentialInfo>>;
	/// Serialized read-modify-write. Return `None` to leave the entry unchanged.
	fn modify(
		&self,
		provider_id: &str,
		change: &mut dyn FnMut(Option<Credential>) -> AuthResult<Option<Credential>>,
	) -> AuthResult<Option<Credential>>;
	fn delete(&self, provider_id: &str) -> AuthResult<()>;
}

/// Default in-memory credential store, for tests and ephemeral runs.
#[derive(Debug, Default)]
pub struct InMemoryCredentialStore {
	credentials: Mutex<BTreeMap<String, Credential>>,
}

impl InMemoryCredentialStore {
	pub fn new() -> Self {
		Self::default()
	}
}

impl CredentialStore for InMemoryCredentialStore {
	fn read(&self, provider_id: &str) -> AuthResult<Option<Credential>> {
		Ok(self
			.credentials
			.lock()
			.map_err(|_| AuthError::Storage(String::from("credential store poisoned")))?
			.get(provider_id)
			.cloned())
	}

	fn list(&self) -> AuthResult<Vec<CredentialInfo>> {
		let credentials = self
			.credentials
			.lock()
			.map_err(|_| AuthError::Storage(String::from("credential store poisoned")))?;
		Ok(credentials
			.iter()
			.map(|(provider_id, credential)| CredentialInfo {
				provider_id: provider_id.clone(),
				credential_type: credential.api_key_type().to_string(),
			})
			.collect())
	}

	fn modify(
		&self,
		provider_id: &str,
		change: &mut dyn FnMut(Option<Credential>) -> AuthResult<Option<Credential>>,
	) -> AuthResult<Option<Credential>> {
		let mut credentials = self
			.credentials
			.lock()
			.map_err(|_| AuthError::Storage(String::from("credential store poisoned")))?;
		let current = credentials.get(provider_id).cloned();
		let next = change(current.clone())?;
		if let Some(next) = next {
			credentials.insert(provider_id.to_string(), next.clone());
			return Ok(Some(next));
		}
		Ok(current)
	}

	fn delete(&self, provider_id: &str) -> AuthResult<()> {
		self.credentials
			.lock()
			.map_err(|_| AuthError::Storage(String::from("credential store poisoned")))?
			.remove(provider_id);
		Ok(())
	}
}

/// Persistent credential store at `<home>/.rusty/auth.json`.
#[derive(Debug)]
pub struct FileCredentialStore {
	path: PathBuf,
	cache: Mutex<BTreeMap<String, Credential>>,
}

impl FileCredentialStore {
	/// Open the default store under `$RUSTY_HOME` or `$HOME/.rusty`.
	pub fn open_default() -> AuthResult<Self> {
		let home = std::env::var("RUSTY_HOME").ok().map(PathBuf::from).or_else(|| {
			std::env::var("HOME")
				.ok()
				.map(|home| PathBuf::from(home).join(".rusty"))
		});
		let dir = home.ok_or_else(|| AuthError::Storage(String::from("no home directory for .rusty")))?;
		Self::open(dir.join("auth.json"))
	}

	pub fn open(path: impl AsRef<Path>) -> AuthResult<Self> {
		let path = path.as_ref().to_path_buf();
		let cache = load(&path)?;
		Ok(Self {
			path,
			cache: Mutex::new(cache),
		})
	}

	pub fn path(&self) -> &Path {
		&self.path
	}

	fn persist(&self, cache: &BTreeMap<String, Credential>) -> AuthResult<()> {
		if let Some(parent) = self.path.parent() {
			std::fs::create_dir_all(parent).map_err(|error| AuthError::Storage(error.to_string()))?;
		}
		let json = serde_json::to_vec_pretty(cache).map_err(|error| AuthError::Storage(error.to_string()))?;
		std::fs::write(&self.path, json).map_err(|error| AuthError::Storage(error.to_string()))
	}
}

fn load(path: &Path) -> AuthResult<BTreeMap<String, Credential>> {
	match std::fs::read(path) {
		Ok(bytes) => serde_json::from_slice(&bytes).map_err(|error| AuthError::Storage(error.to_string())),
		Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(BTreeMap::new()),
		Err(error) => Err(AuthError::Storage(error.to_string())),
	}
}

impl CredentialStore for FileCredentialStore {
	fn read(&self, provider_id: &str) -> AuthResult<Option<Credential>> {
		Ok(self
			.cache
			.lock()
			.map_err(|_| AuthError::Storage(String::from("credential store poisoned")))?
			.get(provider_id)
			.cloned())
	}

	fn list(&self) -> AuthResult<Vec<CredentialInfo>> {
		let cache = self
			.cache
			.lock()
			.map_err(|_| AuthError::Storage(String::from("credential store poisoned")))?;
		Ok(cache
			.iter()
			.map(|(provider_id, credential)| CredentialInfo {
				provider_id: provider_id.clone(),
				credential_type: credential.api_key_type().to_string(),
			})
			.collect())
	}

	fn modify(
		&self,
		provider_id: &str,
		change: &mut dyn FnMut(Option<Credential>) -> AuthResult<Option<Credential>>,
	) -> AuthResult<Option<Credential>> {
		let mut cache = self
			.cache
			.lock()
			.map_err(|_| AuthError::Storage(String::from("credential store poisoned")))?;
		let current = cache.get(provider_id).cloned();
		let next = change(current.clone())?;
		let Some(next) = next else { return Ok(current) };
		cache.insert(provider_id.to_string(), next.clone());
		self.persist(&cache)?;
		Ok(Some(next))
	}

	fn delete(&self, provider_id: &str) -> AuthResult<()> {
		let mut cache = self
			.cache
			.lock()
			.map_err(|_| AuthError::Storage(String::from("credential store poisoned")))?;
		cache.remove(provider_id);
		self.persist(&cache)
	}
}
