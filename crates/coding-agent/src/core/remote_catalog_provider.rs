//! Port of `packages/coding-agent/src/core/remote-catalog-provider.ts`.

use std::sync::{Arc, Mutex};

use async_trait::async_trait;
use futures::future::BoxFuture;
use indexmap::IndexMap;
use reqwest::Response;
use rusty_ai::models::{Provider, RefreshModelsContext, get_model_type, is_model_type};
use rusty_ai::models_store::ModelsStoreEntry;
use rusty_ai::types::{
	AssistantImages, ClassifierContext, ClassifierOptions, ClassifierResult, DeferredFetchOptions, DeferredHandle,
	ImagesContext, ImagesOptions, Model, SimpleStreamOptions, StreamOptions, TranscriptContext,
};
use rusty_ai::utils::event_stream::AssistantMessageEventStream;
use rusty_ai::utils::models_error::{ModelsError, ModelsErrorCode};
use serde_json::Value;

use crate::config::VERSION;
use crate::utils::management_http::{FetchInit, FetchRetryOptions, fetch_with_retry};
use crate::utils::pi_user_agent::get_pi_user_agent;

const DEFAULT_CATALOG_BASE_URL: &str = "https://pi.dev";
const REMOTE_CATALOG_ATTEMPT_TIMEOUT_MS: f64 = 4_000.0;
pub const REMOTE_CATALOG_REFRESH_INTERVAL_MS: i64 = 4 * 60 * 60 * 1000;
pub const REMOTE_CATALOG_MODEL_TYPES: [&str; 3] = ["chat", "image", "classifier"];

fn supported_model_type(model: &Model) -> bool {
	match model.model_type.as_deref() {
		None => true,
		Some(model_type) => REMOTE_CATALOG_MODEL_TYPES.contains(&model_type),
	}
}

fn merge_models(baseline: Vec<Model>, dynamic: Vec<Model>) -> Vec<Model> {
	let mut merged: IndexMap<String, Model> = IndexMap::new();
	for model in baseline.into_iter().chain(dynamic) {
		let key = format!("{}\0{}", get_model_type(&model), model.id);
		merged.insert(key, model);
	}
	merged.into_values().collect()
}

fn parse_catalog(provider_id: &str, value: &Value) -> Result<Vec<Model>, String> {
	let entries: Vec<Value> = match value {
		Value::Array(entries) => entries.clone(),
		Value::Object(object) => match object.get("models") {
			Some(Value::Array(entries)) => entries.clone(),
			_ => object.values().cloned().collect(),
		},
		_ => return Err(format!("Invalid model catalog for provider \"{provider_id}\"")),
	};
	let mut models = Vec::new();
	for entry in entries {
		let Some(object) = entry.as_object() else {
			continue;
		};
		if !object.contains_key("id") {
			continue;
		}
		let type_supported = match object.get("type") {
			None => true,
			Some(Value::String(model_type)) => REMOTE_CATALOG_MODEL_TYPES.contains(&model_type.as_str()),
			_ => false,
		};
		if !type_supported {
			continue;
		}
		let mut object = object.clone();
		object.insert("provider".to_string(), Value::String(provider_id.to_string()));
		let model = serde_json::from_value::<Model>(Value::Object(object))
			.map_err(|_| format!("Invalid model catalog for provider \"{provider_id}\""))?;
		if !supported_model_type(&model) {
			continue;
		}
		models.push(model);
	}
	Ok(models)
}

fn parse_month(month: &str) -> Option<i64> {
	Some(match month.to_ascii_lowercase().as_str() {
		"jan" => 1,
		"feb" => 2,
		"mar" => 3,
		"apr" => 4,
		"may" => 5,
		"jun" => 6,
		"jul" => 7,
		"aug" => 8,
		"sep" => 9,
		"oct" => 10,
		"nov" => 11,
		"dec" => 12,
		_ => return None,
	})
}

fn parse_last_modified(value: &str) -> i64 {
	let trimmed = value.trim();
	if let Some(ms) = crate::utils::time::parse_iso_ms(trimmed) {
		return ms;
	}
	let parts: Vec<&str> = trimmed.split_whitespace().collect();
	let mut index = 0;
	if parts.first().is_some_and(|part| part.ends_with(',')) {
		index = 1;
	}
	let Some(day) = parts.get(index).and_then(|part| part.parse::<i64>().ok()) else {
		return 0;
	};
	let Some(month) = parts.get(index + 1).and_then(|part| parse_month(part)) else {
		return 0;
	};
	let Some(year) = parts.get(index + 2).and_then(|part| part.parse::<i64>().ok()) else {
		return 0;
	};
	let Some(time) = parts.get(index + 3) else {
		return 0;
	};
	let time_parts: Vec<&str> = time.split(':').collect();
	let Some(hour) = time_parts.first().and_then(|part| part.parse::<i64>().ok()) else {
		return 0;
	};
	let Some(minute) = time_parts.get(1).and_then(|part| part.parse::<i64>().ok()) else {
		return 0;
	};
	let Some(second) = time_parts.get(2).and_then(|part| part.parse::<i64>().ok()) else {
		return 0;
	};
	let y = year - i64::from(month <= 2);
	let era = if y >= 0 { y } else { y - 399 } / 400;
	let yoe = y - era * 400;
	let mp = month + if month > 2 { -3 } else { 9 };
	let doy = (153 * mp + 2) / 5 + day - 1;
	let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
	let days = era * 146097 + doe - 719468;
	(days * 86_400 + hour * 3_600 + minute * 60 + second) * 1000
}

struct CatalogData {
	models: Vec<Model>,
	last_modified: i64,
	etag: Option<String>,
}

async fn read_catalog(provider_id: &str, response: Response) -> Result<CatalogData, String> {
	let last_modified = response
		.headers()
		.get("last-modified")
		.and_then(|value| value.to_str().ok())
		.map(parse_last_modified)
		.unwrap_or(0);
	let etag = response
		.headers()
		.get("etag")
		.and_then(|value| value.to_str().ok())
		.map(str::to_string);
	let value: Value = response.json().await.map_err(|error| error.to_string())?;
	Ok(CatalogData {
		models: parse_catalog(provider_id, &value)?,
		last_modified,
		etag,
	})
}

fn is_newer(last_modified: Option<i64>, local_generated_at: Option<i64>) -> bool {
	local_generated_at.is_none()
		|| last_modified.is_some_and(|last_modified| last_modified > local_generated_at.unwrap_or(i64::MAX))
}

fn remote_models(entry: Option<&ModelsStoreEntry>, local_generated_at: Option<i64>) -> Vec<Model> {
	match entry {
		Some(entry) if is_newer(entry.last_modified, local_generated_at) => entry.models.clone(),
		_ => Vec::new(),
	}
}

fn encode_uri_component(value: &str) -> String {
	let mut encoded = String::new();
	for byte in value.as_bytes() {
		if byte.is_ascii_alphanumeric()
			|| matches!(*byte, b'-' | b'_' | b'.' | b'!' | b'~' | b'*' | b'\'' | b'(' | b')')
		{
			encoded.push(*byte as char);
		} else {
			encoded.push_str(&format!("%{byte:02X}"));
		}
	}
	encoded
}

async fn request_catalog(
	provider_id: &str,
	catalog_base_url: &str,
	cancel: &tokio_util::sync::CancellationToken,
	validator: Option<&str>,
) -> Result<Response, String> {
	let url = format!(
		"{}/api/models/providers/{}?types={}",
		catalog_base_url.trim_end_matches('/'),
		encode_uri_component(provider_id),
		encode_uri_component(&REMOTE_CATALOG_MODEL_TYPES.join(",")),
	);
	let mut headers = vec![
		("accept".to_string(), "application/json".to_string()),
		("User-Agent".to_string(), get_pi_user_agent(VERSION)),
	];
	if let Some(validator) = validator {
		headers.push(("if-none-match".to_string(), validator.to_string()));
	}
	fetch_with_retry(
		&url,
		Some(&FetchInit {
			headers,
			..FetchInit::default()
		}),
		&FetchRetryOptions {
			attempt_timeout_ms: Some(REMOTE_CATALOG_ATTEMPT_TIMEOUT_MS),
			..FetchRetryOptions::default()
		},
		Some(cancel),
	)
	.await
}

pub type PersonalizeCatalog =
	Arc<dyn Fn(Vec<Model>, RefreshModelsContext) -> BoxFuture<'static, Result<Vec<Model>, ModelsError>> + Send + Sync>;

fn migrate_open_router_chat_image_api(models: Vec<Model>) -> Vec<Model> {
	if !models.iter().any(|model| model.api == "openrouter-images") {
		return models;
	}
	if models.iter().any(|model| model.api == "openrouter-chat-images") {
		return models;
	}
	models
		.into_iter()
		.map(|mut model| {
			if model.api == "openrouter-images" {
				model.api = "openrouter-chat-images".to_string();
			}
			model
		})
		.collect()
}

enum CatalogState {
	Remote { dynamic_models: Vec<Model> },
	Personalized { personal_models: Vec<Model> },
}

struct RemoteCatalogProvider {
	inner: Arc<dyn Provider>,
	state: Arc<Mutex<CatalogState>>,
	catalog_base_url: String,
	local_generated_at: Option<i64>,
	personalize: Option<PersonalizeCatalog>,
}

fn now_ms() -> i64 {
	rusty_ai::utils::diagnostics::now_ms()
}

impl RemoteCatalogProvider {
	fn models_snapshot(&self) -> Vec<Model> {
		match &*self.state.lock().unwrap_or_else(|poisoned| poisoned.into_inner()) {
			CatalogState::Remote { dynamic_models } => dynamic_models.clone(),
			CatalogState::Personalized { personal_models } => personal_models.clone(),
		}
	}

	fn is_personalized(&self) -> bool {
		self.personalize.is_some()
	}
}

#[async_trait]
impl Provider for RemoteCatalogProvider {
	fn id(&self) -> &str {
		self.inner.id()
	}
	fn name(&self) -> &str {
		self.inner.name()
	}
	fn base_url(&self) -> Option<&str> {
		self.inner.base_url()
	}
	fn headers(&self) -> Option<&rusty_ai::types::ProviderHeaders> {
		self.inner.headers()
	}
	fn auth(&self) -> &rusty_ai::auth::ProviderAuth {
		self.inner.auth()
	}
	fn get_models(&self) -> Vec<Model> {
		let dynamic = self.models_snapshot();
		if self.is_personalized() {
			let all = if dynamic.is_empty() {
				self.inner.get_all_models()
			} else {
				dynamic
			};
			all.into_iter().filter(|model| is_model_type(model, "chat")).collect()
		} else {
			let chat_dynamic = dynamic
				.into_iter()
				.filter(|model| is_model_type(model, "chat"))
				.collect();
			merge_models(self.inner.get_models(), chat_dynamic)
		}
	}
	fn get_all_models(&self) -> Vec<Model> {
		let dynamic = self.models_snapshot();
		if self.is_personalized() {
			if dynamic.is_empty() {
				self.inner.get_all_models()
			} else {
				dynamic
			}
		} else {
			merge_models(self.inner.get_all_models(), dynamic)
		}
	}
	fn get_default_model_id(&self) -> Option<String> {
		self.inner.get_default_model_id()
	}
	fn chat_apis(&self) -> Vec<String> {
		self.inner.chat_apis()
	}
	fn image_apis(&self) -> Vec<String> {
		self.inner.image_apis()
	}
	fn classifier_apis(&self) -> Vec<String> {
		self.inner.classifier_apis()
	}
	fn filter_models(&self, models: Vec<Model>, credential: Option<&rusty_ai::auth::Credential>) -> Vec<Model> {
		self.inner.filter_models(models, credential)
	}
	fn filter_all_models(&self, models: Vec<Model>, credential: Option<&rusty_ai::auth::Credential>) -> Vec<Model> {
		self.inner.filter_all_models(models, credential)
	}
	fn has_refresh_models(&self) -> bool {
		true
	}
	async fn refresh_models(&self, context: RefreshModelsContext) -> Result<(), ModelsError> {
		let provider_id = self.inner.id().to_string();
		if self.is_personalized() {
			let restored = migrate_open_router_chat_image_api(
				context
					.stored
					.as_ref()
					.map(|stored| stored.models.clone())
					.unwrap_or_default()
					.into_iter()
					.filter(|model| model.provider == provider_id)
					.collect(),
			);
			let restored_for_state = restored.clone();
			let state = self.state.clone();
			let updated = (context.publish)(rusty_ai::models::ModelsPublication {
				persist: None,
				update: Some(Arc::new(move || {
					if let Ok(mut catalog) = state.lock()
						&& let CatalogState::Personalized { personal_models } = &mut *catalog
					{
						*personal_models = restored_for_state.clone();
					}
				})),
			})
			.await?;
			if !updated || !context.allow_network || context.cancel.is_cancelled() {
				return Ok(());
			}
			let response = request_catalog(&provider_id, &self.catalog_base_url, &context.cancel, None)
				.await
				.map_err(|error| ModelsError::new(ModelsErrorCode::ModelSource, error, None))?;
			if context.cancel.is_cancelled() {
				return Ok(());
			}
			let status = response.status().as_u16();
			let mut remote = Vec::new();
			if status != 404 && status != 501 {
				if !(200..300).contains(&status) {
					return Err(ModelsError::new(
						ModelsErrorCode::Provider,
						format!("Model catalog request failed for {provider_id}: {status}"),
						None,
					));
				}
				let catalog = read_catalog(&provider_id, response)
					.await
					.map_err(|error| ModelsError::new(ModelsErrorCode::ModelSource, error, None))?;
				if is_newer(Some(catalog.last_modified), self.local_generated_at) {
					remote = migrate_open_router_chat_image_api(catalog.models);
				}
			}
			let merged = merge_models(self.inner.get_all_models(), remote);
			let personalize = self.personalize.clone().expect("personalized mode");
			let personalized = personalize(merged, context.clone()).await?;
			if context.cancel.is_cancelled() {
				return Ok(());
			}
			let personalized_for_state = personalized.clone();
			let state = self.state.clone();
			(context.publish)(rusty_ai::models::ModelsPublication {
				persist: Some(Some(ModelsStoreEntry {
					models: personalized,
					last_modified: None,
					checked_at: Some(now_ms()),
					etag: None,
					source: None,
				})),
				update: Some(Arc::new(move || {
					if let Ok(mut catalog) = state.lock()
						&& let CatalogState::Personalized { personal_models } = &mut *catalog
					{
						*personal_models = personalized_for_state.clone();
					}
				})),
			})
			.await?;
			return Ok(());
		}

		let stored = context.stored.clone();
		let restored: Vec<Model> = remote_models(stored.as_ref(), self.local_generated_at)
			.into_iter()
			.filter(|model| model.provider == provider_id)
			.collect();
		let restored_for_state = restored.clone();
		let state = self.state.clone();
		let updated = (context.publish)(rusty_ai::models::ModelsPublication {
			persist: None,
			update: Some(Arc::new(move || {
				if let Ok(mut catalog) = state.lock()
					&& let CatalogState::Remote { dynamic_models } = &mut *catalog
				{
					*dynamic_models = restored_for_state.clone();
				}
			})),
		})
		.await?;
		if !updated || !context.allow_network || context.cancel.is_cancelled() {
			return Ok(());
		}
		let checked_at = now_ms();
		if !context.force.unwrap_or(false)
			&& let Some(stored) = &stored
			&& stored.checked_at.is_some()
			&& stored.last_modified.is_some()
			&& checked_at - stored.checked_at.unwrap_or(0) < REMOTE_CATALOG_REFRESH_INTERVAL_MS
		{
			return Ok(());
		}
		let validator = stored
			.as_ref()
			.filter(|stored| !stored.models.is_empty())
			.and_then(|stored| stored.etag.as_deref());
		let response = request_catalog(&provider_id, &self.catalog_base_url, &context.cancel, validator)
			.await
			.map_err(|error| ModelsError::new(ModelsErrorCode::ModelSource, error, None))?;
		if context.cancel.is_cancelled() {
			return Ok(());
		}
		let status = response.status().as_u16();
		if status == 304
			&& let Some(mut entry) = stored.clone()
		{
			entry.checked_at = Some(checked_at);
			(context.publish)(rusty_ai::models::ModelsPublication {
				persist: Some(Some(entry)),
				update: None,
			})
			.await?;
			return Ok(());
		}
		if status == 404 || status == 501 {
			let mut entry = stored.clone().unwrap_or_default();
			entry.checked_at = Some(checked_at);
			entry.last_modified = Some(0);
			entry.etag = None;
			(context.publish)(rusty_ai::models::ModelsPublication {
				persist: Some(Some(entry)),
				update: None,
			})
			.await?;
			return Ok(());
		}
		if !(200..300).contains(&status) {
			let mut entry = stored.clone().unwrap_or_default();
			entry.checked_at = Some(checked_at);
			(context.publish)(rusty_ai::models::ModelsPublication {
				persist: Some(Some(entry)),
				update: None,
			})
			.await?;
			return Err(ModelsError::new(
				ModelsErrorCode::Provider,
				format!("Model catalog request failed for {provider_id}: {status}"),
				None,
			));
		}
		let catalog = read_catalog(&provider_id, response)
			.await
			.map_err(|error| ModelsError::new(ModelsErrorCode::ModelSource, error, None))?;
		if context.cancel.is_cancelled() {
			return Ok(());
		}
		let entry = ModelsStoreEntry {
			models: catalog.models,
			last_modified: Some(catalog.last_modified),
			checked_at: Some(checked_at),
			etag: catalog.etag,
			source: None,
		};
		let published = remote_models(Some(&entry), self.local_generated_at);
		let published_for_state = published.clone();
		let state = self.state.clone();
		(context.publish)(rusty_ai::models::ModelsPublication {
			persist: Some(Some(entry)),
			update: Some(Arc::new(move || {
				if let Ok(mut catalog) = state.lock()
					&& let CatalogState::Remote { dynamic_models } = &mut *catalog
				{
					*dynamic_models = published_for_state.clone();
				}
			})),
		})
		.await?;
		Ok(())
	}
	fn stream(&self, model: &Model, context: TranscriptContext, options: StreamOptions) -> AssistantMessageEventStream {
		self.inner.stream(model, context, options)
	}
	fn stream_simple(
		&self,
		model: &Model,
		context: TranscriptContext,
		options: SimpleStreamOptions,
	) -> AssistantMessageEventStream {
		self.inner.stream_simple(model, context, options)
	}
	fn has_fetch_deferred(&self) -> bool {
		self.inner.has_fetch_deferred()
	}
	fn fetch_deferred(
		&self,
		model: &Model,
		handle: &DeferredHandle,
		options: DeferredFetchOptions,
	) -> Option<AssistantMessageEventStream> {
		self.inner.fetch_deferred(model, handle, options)
	}
	async fn cancel_deferred(
		&self,
		model: &Model,
		handle: &DeferredHandle,
		options: StreamOptions,
	) -> Result<(), ModelsError> {
		self.inner.cancel_deferred(model, handle, options).await
	}
	fn supports_generate_images(&self) -> bool {
		self.inner.supports_generate_images()
	}
	async fn generate_images(
		&self,
		model: &Model,
		context: &ImagesContext,
		options: Option<&ImagesOptions>,
	) -> AssistantImages {
		self.inner.generate_images(model, context, options).await
	}
	fn supports_classify(&self) -> bool {
		self.inner.supports_classify()
	}
	async fn classify(
		&self,
		model: &Model,
		context: &ClassifierContext,
		options: Option<&ClassifierOptions>,
	) -> ClassifierResult {
		self.inner.classify(model, context, options).await
	}
}

/// Add a persisted pi.dev catalog overlay to a static built-in provider.
pub fn with_remote_catalog(
	provider: Arc<dyn Provider>,
	catalog_base_url: Option<&str>,
	local_generated_at: Option<i64>,
) -> Arc<dyn Provider> {
	Arc::new(RemoteCatalogProvider {
		inner: provider,
		state: Arc::new(Mutex::new(CatalogState::Remote {
			dynamic_models: Vec::new(),
		})),
		catalog_base_url: catalog_base_url.unwrap_or(DEFAULT_CATALOG_BASE_URL).to_string(),
		local_generated_at,
		personalize: None,
	})
}

/// Like `with_remote_catalog`, but personalizes the merged catalog and persists that list.
pub fn with_personalized_catalog(
	provider: Arc<dyn Provider>,
	personalize: PersonalizeCatalog,
	catalog_base_url: Option<&str>,
	local_generated_at: Option<i64>,
) -> Arc<dyn Provider> {
	Arc::new(RemoteCatalogProvider {
		inner: provider,
		state: Arc::new(Mutex::new(CatalogState::Personalized {
			personal_models: Vec::new(),
		})),
		catalog_base_url: catalog_base_url.unwrap_or(DEFAULT_CATALOG_BASE_URL).to_string(),
		local_generated_at,
		personalize: Some(personalize),
	})
}

#[cfg(test)]
mod tests {
	use super::*;
	use serde_json::json;

	#[allow(clippy::field_reassign_with_default)]
	fn model(provider: &str, id: &str, model_type: Option<&str>) -> Model {
		let mut model = Model::default();
		model.id = id.to_string();
		model.name = id.to_string();
		model.api = "openai-completions".to_string();
		model.provider = provider.to_string();
		model.base_url = "https://example.invalid".to_string();
		model.model_type = model_type.map(str::to_string);
		model
	}

	#[test]
	fn parses_catalog_arrays_objects_and_filters_types() {
		let models = parse_catalog(
			"demo",
			&json!([
				{ "id": "m1", "name": "M1", "api": "openai-completions", "baseUrl": "http://x" },
				{ "id": "m2", "name": "M2", "api": "openai-completions", "type": "video", "baseUrl": "http://x" },
				{ "id": "m3", "name": "M3", "api": "openai-completions", "type": "image", "baseUrl": "http://x" }
			]),
		)
		.unwrap();
		assert_eq!(models.len(), 2);
		assert!(models.iter().all(|model| model.provider == "demo"));
		assert_eq!(models[1].model_type.as_deref(), Some("image"));

		let models = parse_catalog(
			"demo",
			&json!({ "models": [{ "id": "m1", "name": "M1", "api": "openai-completions", "baseUrl": "http://x" }] }),
		)
		.unwrap();
		assert_eq!(models.len(), 1);
		assert!(parse_catalog("demo", &json!("bad")).is_err());
	}

	#[test]
	fn merges_models_by_type_and_id_and_migrates_openrouter_images() {
		let baseline = vec![model("p", "same", Some("chat")), model("p", "old", Some("chat"))];
		let dynamic = vec![model("p", "same", Some("chat")), model("p", "new", Some("chat"))];
		let merged = merge_models(baseline, dynamic);
		assert_eq!(merged.len(), 3);

		let migrated = migrate_open_router_chat_image_api(vec![
			Model {
				api: "openrouter-images".into(),
				..model("openrouter", "a", None)
			},
			Model {
				api: "openai-completions".into(),
				..model("openrouter", "b", None)
			},
		]);
		assert_eq!(migrated[0].api, "openrouter-chat-images");

		let modern = migrate_open_router_chat_image_api(vec![
			Model {
				api: "openrouter-chat-images".into(),
				..model("openrouter", "a", None)
			},
			Model {
				api: "openrouter-images".into(),
				..model("openrouter", "b", None)
			},
		]);
		assert_eq!(modern[1].api, "openrouter-images");
	}

	#[test]
	fn parses_http_dates_and_encodes_uri_components() {
		assert_eq!(parse_last_modified("Wed, 21 Oct 2015 07:28:00 GMT"), 1_445_412_480_000);
		assert_eq!(parse_last_modified("1970-01-01T00:00:01.000Z"), 1000);
		assert_eq!(encode_uri_component("a/b c"), "a%2Fb%20c");
		assert!(is_newer(None, None));
		assert!(!is_newer(None, Some(1)));
		assert!(is_newer(Some(2), Some(1)));
		assert!(!is_newer(Some(1), Some(1)));
	}
}
