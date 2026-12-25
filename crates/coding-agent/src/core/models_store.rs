//! Port of `packages/coding-agent/src/core/models-store.ts`.
//!
//! The reference's `ModelsStore` is async; Rusty's trait is synchronous, so the
//! file store uses the synchronous `AuthStorageBackend` locking closure.

use std::collections::BTreeMap;
use std::path::Path;
use std::sync::Mutex;

use rusty_ai::models_store::{ModelsStore, ModelsStoreEntry, ModelsStoreOperationOptions};

use crate::config;
use crate::core::auth_storage::{AuthStorageBackend, FileAuthStorageBackend};
use crate::utils::paths::{PathInputOptions, get_file_revision, normalize_path};
use crate::utils::text::strip_bom;

type StoredModels = BTreeMap<String, ModelsStoreEntry>;

fn check_aborted(options: &ModelsStoreOperationOptions) -> Result<(), String> {
	if options.cancel.as_ref().is_some_and(|token| token.is_cancelled()) {
		return Err("Request was aborted".to_string());
	}
	Ok(())
}

pub struct InMemoryCodingAgentModelsStore {
	entries: Mutex<StoredModels>,
}

impl InMemoryCodingAgentModelsStore {
	pub fn new() -> Self {
		Self {
			entries: Mutex::new(StoredModels::new()),
		}
	}
}

impl Default for InMemoryCodingAgentModelsStore {
	fn default() -> Self {
		Self::new()
	}
}

impl ModelsStore for InMemoryCodingAgentModelsStore {
	fn read(
		&self,
		provider_id: &str,
		options: &ModelsStoreOperationOptions,
	) -> Result<Option<ModelsStoreEntry>, String> {
		check_aborted(options)?;
		Ok(self
			.entries
			.lock()
			.unwrap_or_else(|poisoned| poisoned.into_inner())
			.get(provider_id)
			.cloned())
	}

	fn write(
		&self,
		provider_id: &str,
		entry: ModelsStoreEntry,
		options: &ModelsStoreOperationOptions,
	) -> Result<(), String> {
		check_aborted(options)?;
		self.entries
			.lock()
			.unwrap_or_else(|poisoned| poisoned.into_inner())
			.insert(provider_id.to_string(), entry);
		Ok(())
	}

	fn delete(&self, provider_id: &str, options: &ModelsStoreOperationOptions) -> Result<(), String> {
		check_aborted(options)?;
		self.entries
			.lock()
			.unwrap_or_else(|poisoned| poisoned.into_inner())
			.remove(provider_id);
		Ok(())
	}
}

struct ModelsFileReadState {
	data: StoredModels,
	revision: Option<String>,
}

/// Locked JSON-backed storage for dynamically refreshed provider catalogs.
pub struct FileModelsStore {
	storage: Box<dyn AuthStorageBackend>,
	path: String,
	read_state: Mutex<ModelsFileReadState>,
}

impl FileModelsStore {
	pub fn new(path: Option<&str>) -> Self {
		let path = path.map(str::to_string).unwrap_or_else(|| {
			Path::new(&config::get_agent_dir())
				.join("models-store.json")
				.to_string_lossy()
				.into_owned()
		});
		let normalized = normalize_path(&path, &PathInputOptions::default());
		let storage = FileAuthStorageBackend::new(normalized.clone());
		Self {
			storage: Box::new(storage),
			path: normalized,
			read_state: Mutex::new(ModelsFileReadState {
				data: StoredModels::new(),
				revision: None,
			}),
		}
	}

	fn parse(content: Option<&str>) -> Result<StoredModels, String> {
		let Some(content) = content else {
			return Ok(StoredModels::new());
		};
		serde_json::from_str::<StoredModels>(strip_bom(content)).map_err(|error| error.to_string())
	}

	fn snapshot(&self) -> StoredModels {
		self.read_state
			.lock()
			.unwrap_or_else(|poisoned| poisoned.into_inner())
			.data
			.clone()
	}

	fn update_state(&self, data: StoredModels, revision: Option<String>) {
		let mut state = self.read_state.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
		state.data = data;
		state.revision = revision;
	}

	fn reload_from_storage(&self, options: &ModelsStoreOperationOptions) -> Result<StoredModels, String> {
		check_aborted(options)?;
		let mut parsed: Option<StoredModels> = None;
		self.storage.with_lock(&mut |content| {
			check_aborted(options)?;
			parsed = Some(Self::parse(content)?);
			Ok(None)
		})?;
		let data = parsed.unwrap_or_default();
		let revision = get_file_revision(&self.path);
		self.update_state(data.clone(), revision);
		Ok(data)
	}

	fn read_latest(&self, options: &ModelsStoreOperationOptions) -> Result<StoredModels, String> {
		check_aborted(options)?;
		let revision = get_file_revision(&self.path);
		let state_revision = self
			.read_state
			.lock()
			.unwrap_or_else(|poisoned| poisoned.into_inner())
			.revision
			.clone();
		if revision.is_some() && revision == state_revision {
			return Ok(self.snapshot());
		}
		self.reload_from_storage(options)
	}
}

impl ModelsStore for FileModelsStore {
	fn read(
		&self,
		provider_id: &str,
		options: &ModelsStoreOperationOptions,
	) -> Result<Option<ModelsStoreEntry>, String> {
		let data = self.read_latest(options)?;
		check_aborted(options)?;
		Ok(data.get(provider_id).cloned())
	}

	fn write(
		&self,
		provider_id: &str,
		entry: ModelsStoreEntry,
		options: &ModelsStoreOperationOptions,
	) -> Result<(), String> {
		check_aborted(options)?;
		let mut latest: Option<StoredModels> = None;
		self.storage.with_lock(&mut |content| {
			check_aborted(options)?;
			let mut current = Self::parse(content)?;
			current.insert(provider_id.to_string(), entry.clone());
			latest = Some(current.clone());
			let json = serde_json::to_string_pretty(&current).map_err(|error| error.to_string())?;
			Ok(Some(json))
		})?;
		if let Some(data) = latest {
			let revision = get_file_revision(&self.path);
			self.update_state(data, revision);
		}
		check_aborted(options)?;
		Ok(())
	}

	fn delete(&self, provider_id: &str, options: &ModelsStoreOperationOptions) -> Result<(), String> {
		check_aborted(options)?;
		let mut latest: Option<StoredModels> = None;
		self.storage.with_lock(&mut |content| {
			check_aborted(options)?;
			let mut current = Self::parse(content)?;
			current.remove(provider_id);
			latest = Some(current.clone());
			let json = serde_json::to_string_pretty(&current).map_err(|error| error.to_string())?;
			Ok(Some(json))
		})?;
		if let Some(data) = latest {
			let revision = get_file_revision(&self.path);
			self.update_state(data, revision);
		}
		check_aborted(options)?;
		Ok(())
	}
}

#[cfg(test)]
mod tests {
	use super::*;
	use rusty_ai::models_store::ModelsStoreOperationOptions;
	use serde_json::{Value, json};
	use std::fs;
	use std::path::PathBuf;
	use std::time::{SystemTime, UNIX_EPOCH};
	use tokio_util::sync::CancellationToken;

	fn temp_dir(name: &str) -> PathBuf {
		let nanos = SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_nanos();
		let dir = std::env::temp_dir().join(format!("rusty-models-store-{name}-{}-{nanos}", std::process::id()));
		let _ = fs::remove_dir_all(&dir);
		fs::create_dir_all(&dir).unwrap();
		dir
	}

	fn entry(provider: &str, id: &str, checked_at: Option<i64>) -> ModelsStoreEntry {
		let mut value = json!({
			"models": [{
				"id": id,
				"name": id,
				"api": "openai-completions",
				"provider": provider,
				"baseUrl": "https://example.test/v1",
				"reasoning": false,
				"input": ["text"],
				"cost": { "input": 0, "output": 0, "cacheRead": 0, "cacheWrite": 0 },
				"contextWindow": 1000,
				"maxTokens": 100
			}]
		});
		if let Some(checked_at) = checked_at {
			value["checkedAt"] = json!(checked_at);
		}
		serde_json::from_value(value).unwrap()
	}

	fn options() -> ModelsStoreOperationOptions {
		ModelsStoreOperationOptions::default()
	}

	#[test]
	fn persists_provider_catalogs_without_replacing_unrelated_providers() {
		let dir = temp_dir("persist");
		let path = dir.join("models-store.json");
		let path_str = path.to_str().unwrap().to_string();
		let store = FileModelsStore::new(Some(&path_str));

		store.write("one", entry("one", "m1", Some(100)), &options()).unwrap();
		store.write("two", entry("two", "m2", Some(200)), &options()).unwrap();

		let reloaded = FileModelsStore::new(Some(&path_str));
		let one = reloaded.read("one", &options()).unwrap().unwrap();
		assert_eq!(
			one.models.iter().map(|model| model.id.as_str()).collect::<Vec<_>>(),
			vec!["m1"]
		);
		assert_eq!(one.checked_at, Some(100));
		let two = reloaded.read("two", &options()).unwrap().unwrap();
		assert_eq!(
			two.models.iter().map(|model| model.id.as_str()).collect::<Vec<_>>(),
			vec!["m2"]
		);

		reloaded.delete("one", &options()).unwrap();
		assert!(reloaded.read("one", &options()).unwrap().is_none());
		let two = reloaded.read("two", &options()).unwrap().unwrap();
		assert_eq!(
			two.models.iter().map(|model| model.id.as_str()).collect::<Vec<_>>(),
			vec!["m2"]
		);
		let _ = fs::remove_dir_all(&dir);
	}

	#[cfg(unix)]
	#[test]
	fn preserves_mode_of_existing_models_file() {
		use std::os::unix::fs::PermissionsExt;
		let dir = temp_dir("mode");
		let path = dir.join("managed-mode.json");
		fs::write(&path, "{}").unwrap();
		fs::set_permissions(&path, fs::Permissions::from_mode(0o660)).unwrap();
		let store = FileModelsStore::new(Some(path.to_str().unwrap()));
		store.write("one", entry("one", "m1", Some(100)), &options()).unwrap();
		let mode = fs::metadata(&path).unwrap().permissions().mode() & 0o777;
		assert_eq!(mode, 0o660);
		let raw: Value = serde_json::from_str(&fs::read_to_string(&path).unwrap()).unwrap();
		assert_eq!(raw["one"]["checkedAt"], 100);
		let _ = fs::remove_dir_all(&dir);
	}

	#[test]
	fn cancels_catalog_operations_before_touching_storage() {
		let dir = temp_dir("cancel");
		let path = dir.join("models-store.json");
		let store = InMemoryCodingAgentModelsStore::new();
		let token = CancellationToken::new();
		token.cancel();
		let options = ModelsStoreOperationOptions { cancel: Some(token) };
		assert_eq!(
			store.write("one", entry("one", "m1", None), &options),
			Err("Request was aborted".to_string())
		);
		assert_eq!(store.read("one", &options), Err("Request was aborted".to_string()));
		let file_store = FileModelsStore::new(Some(path.to_str().unwrap()));
		assert_eq!(
			file_store.write("one", entry("one", "m1", None), &options),
			Err("Request was aborted".to_string())
		);
		assert!(!path.exists());
		let _ = fs::remove_dir_all(&dir);
	}
}
