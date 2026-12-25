//! Port of `packages/coding-agent/src/core/auth-storage.ts`.
//!
//! The reference's credential store is async; Rusty's `CredentialStore` trait is
//! synchronous, so the backend exposes a synchronous `with_lock` closure that
//! reads the file, invokes the caller, and writes the returned next content.

use std::collections::{BTreeMap, HashMap};
use std::fs::{self, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::Duration;

use rusty_ai::auth::credential_store::{AuthError, AuthResult};
use rusty_ai::auth::types::{ApiKeyCredential, OAuthCredential};
use rusty_ai::auth::{Credential, CredentialInfo, CredentialStore};
use serde_json::Value;

use crate::config;
use crate::core::resolve_config_value::{
	clear_config_value_cache_entry, is_command_config_value, resolve_config_value,
};
use crate::utils::paths::{PathInputOptions, get_file_revision, normalize_path};
use crate::utils::text::strip_bom;

type AuthStorageData = BTreeMap<String, Credential>;

const MAX_EPERM_RETRIES: usize = 5;

fn resolve_stored_key(key: &str, env: Option<&BTreeMap<String, String>>) -> Option<String> {
	let env_map: Option<HashMap<String, String>> =
		env.map(|env| env.iter().map(|(name, value)| (name.clone(), value.clone())).collect());
	resolve_config_value(key, env_map.as_ref())
}

/// Result of a locked file operation: the caller's value plus optional new file contents.
pub struct LockResult<T> {
	pub result: T,
	pub next: Option<String>,
}

/// Callback passed to storage `with_lock`: read the current file and return updated contents.
pub type AuthStorageLockCallback<'a> = &'a mut dyn FnMut(Option<&str>) -> Result<Option<String>, String>;

/// Abstraction over the storage lock used by `AuthStorage` and `FileModelsStore`.
///
/// The closure reads the current file contents and returns the updated contents
/// to write, or `None` to leave the file unchanged.
pub trait AuthStorageBackend: Send + Sync {
	fn with_lock(&self, f: AuthStorageLockCallback<'_>) -> Result<(), String>;
}

pub struct FileAuthStorageBackend {
	auth_path: String,
}

struct LockGuard {
	path: PathBuf,
}

impl Drop for LockGuard {
	fn drop(&mut self) {
		let _ = fs::remove_dir(&self.path);
	}
}

fn acquire_lock_sync(lock_path: &Path) -> Result<LockGuard, String> {
	let mut eperm_retries = 0usize;
	for attempt in 1..=10 {
		match fs::create_dir(lock_path) {
			Ok(()) => {
				return Ok(LockGuard {
					path: lock_path.to_path_buf(),
				});
			}
			Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => {
				if attempt == 10 {
					return Err("Failed to acquire auth storage lock: ELOCKED".to_string());
				}
				std::thread::sleep(Duration::from_millis(20));
			}
			Err(error) if cfg!(windows) && error.kind() == std::io::ErrorKind::PermissionDenied => {
				eperm_retries += 1;
				if eperm_retries > MAX_EPERM_RETRIES || attempt == 10 {
					return Err(error.to_string());
				}
				std::thread::sleep(Duration::from_millis(20));
			}
			Err(error) => return Err(error.to_string()),
		}
	}
	Err("Failed to acquire auth storage lock: ELOCKED".to_string())
}

fn write_private(path: &Path, content: &str) -> std::io::Result<()> {
	let mut options = OpenOptions::new();
	options.write(true).create(true).truncate(true);
	#[cfg(unix)]
	{
		use std::os::unix::fs::OpenOptionsExt;
		options.mode(0o600);
	}
	let mut file = options.open(path)?;
	file.write_all(content.as_bytes())?;
	file.flush()
}

impl FileAuthStorageBackend {
	pub fn new(auth_path: impl Into<String>) -> Self {
		let path = normalize_path(&auth_path.into(), &PathInputOptions::default());
		Self { auth_path: path }
	}

	pub fn default_path() -> Self {
		Self::new(config::get_auth_path())
	}

	pub fn path(&self) -> &str {
		&self.auth_path
	}

	fn ensure_parent_dir(&self) -> Result<(), String> {
		let path = Path::new(&self.auth_path);
		let Some(dir) = path.parent() else {
			return Ok(());
		};
		if dir.as_os_str().is_empty() || dir.exists() {
			return Ok(());
		}
		#[cfg(unix)]
		{
			use std::os::unix::fs::DirBuilderExt;
			let mut builder = fs::DirBuilder::new();
			builder.recursive(true).mode(0o700);
			builder.create(dir).map_err(|error| error.to_string())?;
		}
		#[cfg(not(unix))]
		{
			fs::create_dir_all(dir).map_err(|error| error.to_string())?;
		}
		Ok(())
	}

	fn ensure_file_exists(&self) -> Result<(), String> {
		if Path::new(&self.auth_path).exists() {
			return Ok(());
		}
		let mut options = OpenOptions::new();
		options.write(true).create_new(true);
		#[cfg(unix)]
		{
			use std::os::unix::fs::OpenOptionsExt;
			options.mode(0o600);
		}
		match options.open(&self.auth_path) {
			Ok(mut file) => file.write_all(b"{}").map_err(|error| error.to_string()),
			Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => Ok(()),
			Err(error) => Err(error.to_string()),
		}
	}

	fn lock_path(&self) -> String {
		let resolved = fs::canonicalize(&self.auth_path)
			.map(|path| path.to_string_lossy().into_owned())
			.unwrap_or_else(|_| self.auth_path.clone());
		format!("{resolved}.lock")
	}
}

impl AuthStorageBackend for FileAuthStorageBackend {
	fn with_lock(&self, f: AuthStorageLockCallback<'_>) -> Result<(), String> {
		self.ensure_parent_dir()?;
		self.ensure_file_exists()?;
		let lock = acquire_lock_sync(Path::new(&self.lock_path()))?;
		let result = (|| -> Result<(), String> {
			let current = match fs::read_to_string(&self.auth_path) {
				Ok(content) => Some(content),
				Err(error) if error.kind() == std::io::ErrorKind::NotFound => None,
				Err(error) => return Err(error.to_string()),
			};
			let next = f(current.as_deref())?;
			if let Some(next) = next {
				write_private(Path::new(&self.auth_path), &next).map_err(|error| error.to_string())?;
			}
			Ok(())
		})();
		drop(lock);
		result
	}
}

pub struct ReadOnlyAuthStorage {
	auth_path: String,
	data: Mutex<Option<AuthStorageData>>,
}

fn invalid_credential(provider_id: &str) -> AuthError {
	AuthError::Storage(format!("Invalid auth.json credential for provider \"{provider_id}\""))
}

impl ReadOnlyAuthStorage {
	pub fn new(auth_path: Option<&str>) -> Self {
		let path = auth_path.map(str::to_string).unwrap_or_else(config::get_auth_path);
		Self {
			auth_path: normalize_path(&path, &PathInputOptions::default()),
			data: Mutex::new(None),
		}
	}

	fn load(&self) -> AuthResult<AuthStorageData> {
		{
			let guard = self.data.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
			if let Some(data) = guard.as_ref() {
				return Ok(data.clone());
			}
		}

		let content = match fs::read_to_string(&self.auth_path) {
			Ok(content) => content,
			Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
				let data = AuthStorageData::new();
				*self.data.lock().unwrap_or_else(|poisoned| poisoned.into_inner()) = Some(data.clone());
				return Ok(data);
			}
			Err(error) => return Err(AuthError::Storage(format!("Failed to read auth.json: {error}"))),
		};

		let parsed: Value = serde_json::from_str(strip_bom(&content))
			.map_err(|error| AuthError::Storage(format!("Failed to read auth.json: {error}")))?;
		let Value::Object(entries) = parsed else {
			return Err(AuthError::Storage("Invalid auth.json: expected an object".to_string()));
		};

		let mut data = AuthStorageData::new();
		for (provider_id, credential) in entries {
			let Value::Object(value) = &credential else {
				return Err(invalid_credential(&provider_id));
			};
			match value.get("type").and_then(Value::as_str) {
				Some("api_key") => {
					let valid_key = matches!(value.get("key"), None | Some(Value::String(_)));
					let valid_env = match value.get("env") {
						None => true,
						Some(Value::Object(env)) => env.values().all(Value::is_string),
						_ => false,
					};
					if !(valid_key && valid_env) {
						return Err(invalid_credential(&provider_id));
					}
				}
				Some("oauth") => {
					let valid_access = value.get("access").and_then(Value::as_str).is_some();
					let valid_refresh = value.get("refresh").and_then(Value::as_str).is_some();
					let valid_expires = value.get("expires").and_then(Value::as_f64).is_some_and(f64::is_finite);
					if !(valid_access && valid_refresh && valid_expires) {
						return Err(invalid_credential(&provider_id));
					}
				}
				_ => return Err(invalid_credential(&provider_id)),
			}
			let parsed_credential =
				serde_json::from_value::<Credential>(credential).map_err(|_| invalid_credential(&provider_id))?;
			data.insert(provider_id, parsed_credential);
		}

		*self.data.lock().unwrap_or_else(|poisoned| poisoned.into_inner()) = Some(data.clone());
		Ok(data)
	}
}

impl CredentialStore for ReadOnlyAuthStorage {
	fn read(&self, provider_id: &str) -> AuthResult<Option<Credential>> {
		let credential = self.load()?.remove(provider_id);
		let Some(credential) = credential else {
			return Ok(None);
		};
		match credential {
			Credential::ApiKey(mut api_key) if api_key.key.as_deref().is_some_and(|key| !key.is_empty()) => {
				if is_command_config_value(api_key.key.as_deref().unwrap_or("")) {
					return Ok(Some(Credential::ApiKey(api_key)));
				}
				api_key.key = resolve_stored_key(api_key.key.as_deref().unwrap_or(""), api_key.env.as_ref());
				Ok(Some(Credential::ApiKey(api_key)))
			}
			other => Ok(Some(other)),
		}
	}

	fn list(&self) -> AuthResult<Vec<CredentialInfo>> {
		let data = self.load()?;
		Ok(data
			.into_iter()
			.map(|(provider_id, credential)| CredentialInfo {
				provider_id,
				credential_type: credential.api_key_type().to_string(),
			})
			.collect())
	}

	fn modify(
		&self,
		_provider_id: &str,
		_change: &mut dyn FnMut(Option<Credential>) -> AuthResult<Option<Credential>>,
	) -> AuthResult<Option<Credential>> {
		Err(AuthError::Storage(
			"Read-only credential storage cannot modify auth.json".to_string(),
		))
	}

	fn delete(&self, _provider_id: &str) -> AuthResult<()> {
		Err(AuthError::Storage(
			"Read-only credential storage cannot modify auth.json".to_string(),
		))
	}
}

pub struct InMemoryAuthStorageBackend {
	value: Mutex<Option<String>>,
}

impl InMemoryAuthStorageBackend {
	pub fn new() -> Self {
		Self {
			value: Mutex::new(None),
		}
	}
}

impl Default for InMemoryAuthStorageBackend {
	fn default() -> Self {
		Self::new()
	}
}

impl AuthStorageBackend for InMemoryAuthStorageBackend {
	fn with_lock(&self, f: AuthStorageLockCallback<'_>) -> Result<(), String> {
		let mut guard = self.value.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
		let current = guard.clone();
		let next = f(current.as_deref())?;
		if let Some(next) = next {
			*guard = Some(next);
		}
		Ok(())
	}
}

struct AuthFileReadState {
	data: AuthStorageData,
	revision: Option<String>,
}

pub struct AuthStorage {
	storage: Box<dyn AuthStorageBackend>,
	auth_path: Option<String>,
	read_state: Mutex<AuthFileReadState>,
}

fn parse_storage_data(content: Option<&str>) -> Result<AuthStorageData, String> {
	let Some(content) = content else {
		return Ok(AuthStorageData::new());
	};
	serde_json::from_str::<AuthStorageData>(strip_bom(content)).map_err(|error| error.to_string())
}

impl AuthStorage {
	pub fn create(auth_path: Option<&str>) -> Self {
		let path = auth_path.map(str::to_string).unwrap_or_else(config::get_auth_path);
		let normalized = normalize_path(&path, &PathInputOptions::default());
		let backend = FileAuthStorageBackend::new(normalized.clone());
		let storage = Self::new(Box::new(backend), Some(normalized));
		storage.reload();
		storage
	}

	pub fn from_storage(storage: Box<dyn AuthStorageBackend>) -> Self {
		Self::new(storage, None)
	}

	pub fn in_memory(data: BTreeMap<String, Credential>) -> Self {
		let backend = InMemoryAuthStorageBackend::new();
		let json = serde_json::to_string_pretty(&data).unwrap_or_else(|_| "{}".to_string());
		backend
			.with_lock(&mut |_| Ok(Some(json.clone())))
			.expect("in-memory backend");
		Self::from_storage(Box::new(backend))
	}

	fn new(storage: Box<dyn AuthStorageBackend>, auth_path: Option<String>) -> Self {
		Self {
			storage,
			auth_path,
			read_state: Mutex::new(AuthFileReadState {
				data: AuthStorageData::new(),
				revision: None,
			}),
		}
	}

	fn snapshot(&self) -> AuthStorageData {
		self.read_state
			.lock()
			.unwrap_or_else(|poisoned| poisoned.into_inner())
			.data
			.clone()
	}

	fn update_state(&self, data: AuthStorageData, revision: Option<String>) {
		let mut state = self.read_state.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
		state.data = data;
		state.revision = revision;
	}

	fn reload_from_storage(&self) -> Result<AuthStorageData, String> {
		let mut parsed: Option<AuthStorageData> = None;
		self.storage.with_lock(&mut |content| {
			parsed = Some(parse_storage_data(content)?);
			Ok(None)
		})?;
		Ok(parsed.unwrap_or_default())
	}

	/// Reload credentials from storage, preserving the last valid snapshot on failure.
	pub fn reload(&self) {
		if let Ok(data) = self.reload_from_storage() {
			let revision = self.auth_path.as_ref().and_then(|path| get_file_revision(path));
			self.update_state(data, revision);
		}
	}

	fn read_latest_data(&self) -> AuthResult<AuthStorageData> {
		if let Some(path) = &self.auth_path {
			let revision = get_file_revision(path);
			let state_revision = self
				.read_state
				.lock()
				.unwrap_or_else(|poisoned| poisoned.into_inner())
				.revision
				.clone();
			if revision.is_some() && revision == state_revision {
				return Ok(self.snapshot());
			}
			return match self.reload_from_storage() {
				Ok(data) => {
					let revision = get_file_revision(path);
					self.update_state(data.clone(), revision);
					Ok(data)
				}
				Err(_) => Ok(self.snapshot()),
			};
		}
		match self.reload_from_storage() {
			Ok(data) => {
				self.update_state(data.clone(), None);
				Ok(data)
			}
			Err(_) => Ok(self.snapshot()),
		}
	}
}

impl CredentialStore for AuthStorage {
	fn read(&self, provider_id: &str) -> AuthResult<Option<Credential>> {
		let mut data = self.read_latest_data()?;
		let credential = data.remove(provider_id);
		let Some(credential) = credential else {
			return Ok(None);
		};
		match credential {
			Credential::ApiKey(mut api_key) => {
				let Some(key) = api_key.key.take() else {
					return Ok(Some(Credential::ApiKey(api_key)));
				};
				api_key.key = resolve_stored_key(&key, api_key.env.as_ref());
				Ok(Some(Credential::ApiKey(api_key)))
			}
			other => Ok(Some(other)),
		}
	}

	fn list(&self) -> AuthResult<Vec<CredentialInfo>> {
		let data = self.read_latest_data()?;
		Ok(data
			.into_iter()
			.map(|(provider_id, credential)| CredentialInfo {
				provider_id,
				credential_type: credential.api_key_type().to_string(),
			})
			.collect())
	}

	fn modify(
		&self,
		provider_id: &str,
		change: &mut dyn FnMut(Option<Credential>) -> AuthResult<Option<Credential>>,
	) -> AuthResult<Option<Credential>> {
		let mut latest_data = self.snapshot();
		let mut written: Option<Credential> = None;
		let mut result: Option<Credential> = None;
		let mut change_error: Option<AuthError> = None;

		let outcome = self.storage.with_lock(&mut |content| {
			let mut current_data = parse_storage_data(content)?;
			let current = current_data.get(provider_id).cloned();
			let next = match change(current.clone()) {
				Ok(next) => next,
				Err(error) => {
					change_error = Some(error);
					return Err("credential modification failed".to_string());
				}
			};
			let Some(next) = next else {
				latest_data = current_data;
				result = current;
				return Ok(None);
			};
			current_data.insert(provider_id.to_string(), next.clone());
			let json = serde_json::to_string_pretty(&current_data).map_err(|error| error.to_string())?;
			latest_data = current_data;
			written = Some(next.clone());
			result = Some(next);
			Ok(Some(json))
		});

		if let Err(error) = outcome {
			return Err(change_error.unwrap_or(AuthError::Storage(error)));
		}
		let revision = self.auth_path.as_ref().and_then(|path| get_file_revision(path));
		self.update_state(latest_data, revision);
		if let Some(Credential::ApiKey(ApiKeyCredential { key: Some(key), .. })) = &written {
			clear_config_value_cache_entry(key);
		}
		Ok(result)
	}

	fn delete(&self, provider_id: &str) -> AuthResult<()> {
		let mut latest_data = AuthStorageData::new();
		let outcome = self.storage.with_lock(&mut |content| {
			let mut current_data = parse_storage_data(content)?;
			current_data.remove(provider_id);
			latest_data = current_data;
			let json = serde_json::to_string_pretty(&latest_data).map_err(|error| error.to_string())?;
			Ok(Some(json))
		});
		outcome.map_err(AuthError::Storage)?;
		let revision = self.auth_path.as_ref().and_then(|path| get_file_revision(path));
		self.update_state(latest_data, revision);
		Ok(())
	}
}

/// One-off read of a stored credential from an auth.json file without resolving configured key values.
pub fn read_stored_credential(provider_id: &str, auth_path: Option<&str>) -> Option<Credential> {
	let path = auth_path.map(str::to_string).unwrap_or_else(config::get_auth_path);
	let path = normalize_path(&path, &PathInputOptions::default());
	let content = fs::read_to_string(path).ok()?;
	let parsed: Value = serde_json::from_str(strip_bom(&content)).ok()?;
	let credential = parsed.get(provider_id)?.clone();
	serde_json::from_value::<Credential>(credential).ok()
}

/// Re-exported helper used by tests/callers that supplied the reference's OAuth type.
pub fn oauth_credential(refresh: &str, access: &str, expires: f64) -> Credential {
	Credential::OAuth(OAuthCredential {
		refresh: refresh.to_string(),
		access: access.to_string(),
		expires,
		extra: serde_json::Map::new(),
	})
}

#[cfg(test)]
mod tests {
	use super::*;
	use serde_json::json;
	use std::time::{SystemTime, UNIX_EPOCH};

	fn temp_dir(name: &str) -> PathBuf {
		let nanos = SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_nanos();
		let dir = std::env::temp_dir().join(format!("rusty-auth-storage-{name}-{}-{nanos}", std::process::id()));
		let _ = fs::remove_dir_all(&dir);
		fs::create_dir_all(&dir).unwrap();
		dir
	}

	fn credential(value: Value) -> Credential {
		serde_json::from_value::<Credential>(value).unwrap()
	}

	fn api_key(key: &str) -> Credential {
		Credential::ApiKey(ApiKeyCredential {
			key: Some(key.to_string()),
			env: None,
		})
	}

	#[test]
	fn reads_and_resolves_stored_api_key_credentials() {
		let dir = temp_dir("resolve");
		let path = dir.join("auth.json");
		fs::write(
			&path,
			json!({
				"anthropic": {
					"type": "api_key",
					"key": "$SCOPED_KEY",
					"env": { "SCOPED_KEY": "scoped-value", "REGION": "test-region" }
				}
			})
			.to_string(),
		)
		.unwrap();
		let storage = AuthStorage::create(Some(path.to_str().unwrap()));
		let credential = storage.read("anthropic").unwrap().unwrap();
		assert_eq!(
			serde_json::to_value(&credential).unwrap(),
			json!({
				"type": "api_key",
				"key": "scoped-value",
				"env": { "SCOPED_KEY": "scoped-value", "REGION": "test-region" }
			})
		);
		let _ = fs::remove_dir_all(&dir);
	}

	#[test]
	fn returns_oauth_credentials_unchanged() {
		let original = oauth_credential("refresh-token", "access-token", 1234.0);
		let mut data = BTreeMap::new();
		data.insert("anthropic".to_string(), original.clone());
		let storage = AuthStorage::in_memory(data);
		assert_eq!(storage.read("anthropic").unwrap(), Some(original));
	}

	#[test]
	fn modify_persists_preserving_unrelated_external_edits() {
		let dir = temp_dir("modify");
		let path = dir.join("auth.json");
		fs::write(
			&path,
			json!({
				"anthropic": { "type": "api_key", "key": "old" },
				"openai": { "type": "api_key", "key": "openai-key" }
			})
			.to_string(),
		)
		.unwrap();
		let storage = AuthStorage::create(Some(path.to_str().unwrap()));
		let updated = storage.modify("anthropic", &mut |_| Ok(Some(api_key("new")))).unwrap();
		assert_eq!(updated, Some(api_key("new")));
		let raw: Value = serde_json::from_str(&fs::read_to_string(&path).unwrap()).unwrap();
		assert_eq!(raw["anthropic"]["key"], "new");
		assert_eq!(raw["openai"]["key"], "openai-key");
		assert_eq!(storage.read("anthropic").unwrap(), Some(api_key("new")));
		let _ = fs::remove_dir_all(&dir);
	}

	#[test]
	fn modify_with_none_leaves_current_credential_unchanged() {
		let dir = temp_dir("modify-none");
		let path = dir.join("auth.json");
		fs::write(
			&path,
			json!({ "anthropic": { "type": "api_key", "key": "current" } }).to_string(),
		)
		.unwrap();
		let storage = AuthStorage::create(Some(path.to_str().unwrap()));
		let result = storage.modify("anthropic", &mut |_| Ok(None)).unwrap();
		assert_eq!(result, Some(api_key("current")));
		assert_eq!(storage.read("anthropic").unwrap(), Some(api_key("current")));
		let _ = fs::remove_dir_all(&dir);
	}

	#[test]
	fn delete_removes_one_credential_preserving_others() {
		let dir = temp_dir("delete");
		let path = dir.join("auth.json");
		fs::write(
			&path,
			json!({
				"anthropic": { "type": "api_key", "key": "anthropic-key" },
				"openai": { "type": "api_key", "key": "openai-key" }
			})
			.to_string(),
		)
		.unwrap();
		let storage = AuthStorage::create(Some(path.to_str().unwrap()));
		storage.delete("anthropic").unwrap();
		assert_eq!(storage.read("anthropic").unwrap(), None);
		assert_eq!(storage.read("openai").unwrap(), Some(api_key("openai-key")));
		let raw: Value = serde_json::from_str(&fs::read_to_string(&path).unwrap()).unwrap();
		assert!(raw.get("anthropic").is_none());
		assert_eq!(raw["openai"]["key"], "openai-key");
		let _ = fs::remove_dir_all(&dir);
	}

	#[test]
	fn in_memory_storage_implements_credential_store_behavior() {
		let mut data = BTreeMap::new();
		data.insert("anthropic".to_string(), api_key("one"));
		data.insert(
			"openai".to_string(),
			credential(json!({
				"type": "oauth",
				"refresh": "r",
				"access": "a",
				"expires": 1.0
			})),
		);
		let storage = AuthStorage::in_memory(data);
		let list = storage.list().unwrap();
		assert_eq!(list.len(), 2);
		assert_eq!(
			storage.modify("anthropic", &mut |_| Ok(Some(api_key("two")))).unwrap(),
			Some(api_key("two"))
		);
		assert_eq!(storage.read("anthropic").unwrap(), Some(api_key("two")));
		storage.delete("openai").unwrap();
		assert_eq!(storage.read("openai").unwrap(), None);
	}

	#[test]
	fn malformed_auth_files_are_not_overwritten() {
		let dir = temp_dir("malformed");
		let path = dir.join("auth.json");
		fs::write(&path, "{not json").unwrap();
		let storage = AuthStorage::create(Some(path.to_str().unwrap()));
		assert!(storage.modify("anthropic", &mut |_| Ok(Some(api_key("x")))).is_err());
		assert_eq!(fs::read_to_string(&path).unwrap(), "{not json");
		let _ = fs::remove_dir_all(&dir);
	}

	#[test]
	fn read_only_storage_validates_credentials_and_reads_stored_credentials() {
		let dir = temp_dir("readonly");
		let path = dir.join("auth.json");
		fs::write(
			&path,
			json!({ "anthropic": { "type": "api_key", "key": "!printf ok" } }).to_string(),
		)
		.unwrap();
		let read_only = ReadOnlyAuthStorage::new(Some(path.to_str().unwrap()));
		assert_eq!(read_only.list().unwrap().len(), 1);
		assert_eq!(
			read_stored_credential("anthropic", Some(path.to_str().unwrap())),
			Some(api_key("!printf ok"))
		);

		fs::write(
			&path,
			json!({ "anthropic": { "type": "api_key", "key": 1 } }).to_string(),
		)
		.unwrap();
		let invalid = ReadOnlyAuthStorage::new(Some(path.to_str().unwrap()));
		assert!(invalid.list().is_err());
		let _ = fs::remove_dir_all(&dir);
	}
}
