//! Port of `packages/ai/src/models-store.ts`.

use std::collections::BTreeMap;
use std::sync::Mutex;

use serde::{Deserialize, Serialize};
use tokio_util::sync::CancellationToken;

use crate::types::Model;

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ModelsStoreEntry {
	#[serde(default)]
	pub models: Vec<Model>,
	#[serde(default, skip_serializing_if = "Option::is_none")]
	pub last_modified: Option<i64>,
	#[serde(default, skip_serializing_if = "Option::is_none")]
	pub checked_at: Option<i64>,
	#[serde(default, skip_serializing_if = "Option::is_none")]
	pub etag: Option<String>,
	#[serde(default, skip_serializing_if = "Option::is_none")]
	pub source: Option<String>,
}

#[derive(Clone, Debug, Default)]
pub struct ModelsStoreOperationOptions {
	pub cancel: Option<CancellationToken>,
}

impl ModelsStoreOperationOptions {
	fn check(&self) -> Result<(), String> {
		if self.cancel.as_ref().is_some_and(CancellationToken::is_cancelled) {
			return Err(String::from("Request was aborted"));
		}
		Ok(())
	}
}

/// Persistent model catalogs keyed by provider ID.
pub trait ModelsStore: Send + Sync {
	fn read(
		&self,
		provider_id: &str,
		options: &ModelsStoreOperationOptions,
	) -> Result<Option<ModelsStoreEntry>, String>;
	fn write(
		&self,
		provider_id: &str,
		entry: ModelsStoreEntry,
		options: &ModelsStoreOperationOptions,
	) -> Result<(), String>;
	fn delete(&self, provider_id: &str, options: &ModelsStoreOperationOptions) -> Result<(), String>;
}

#[derive(Default)]
pub struct InMemoryModelsStore {
	entries: Mutex<BTreeMap<String, ModelsStoreEntry>>,
}

impl InMemoryModelsStore {
	pub fn new() -> Self {
		Self::default()
	}
}

impl ModelsStore for InMemoryModelsStore {
	fn read(
		&self,
		provider_id: &str,
		options: &ModelsStoreOperationOptions,
	) -> Result<Option<ModelsStoreEntry>, String> {
		options.check()?;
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
		options.check()?;
		self.entries
			.lock()
			.unwrap_or_else(|poisoned| poisoned.into_inner())
			.insert(provider_id.to_string(), entry);
		Ok(())
	}

	fn delete(&self, provider_id: &str, options: &ModelsStoreOperationOptions) -> Result<(), String> {
		options.check()?;
		self.entries
			.lock()
			.unwrap_or_else(|poisoned| poisoned.into_inner())
			.remove(provider_id);
		Ok(())
	}
}
