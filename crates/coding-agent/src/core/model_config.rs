//! Port of `packages/coding-agent/src/core/model-config.ts`.

use indexmap::IndexMap;
use rusty_schema::{ValidationError, Validator, compile};
use serde_json::{Value, json};

use crate::utils::json::strip_json_comments;
use crate::utils::paths::{PathInputOptions, normalize_path};
use crate::utils::text::strip_bom;

const MODELS_SCHEMA_JSON: &str = include_str!("../../schemas/models.schema.json");

pub type ModelsJsonModel = Value;
pub type ModelsJsonModelOverride = Value;
pub type ModelsJsonImageModelOverride = Value;
pub type ModelsJsonClassifierModelOverride = Value;
pub type ModelsJsonProvider = Value;

#[derive(Debug, Clone, Default)]
pub struct ModelConfig {
	providers: IndexMap<String, Value>,
	error: Option<String>,
}

fn root_schema() -> Result<Value, String> {
	serde_json::from_str(MODELS_SCHEMA_JSON).map_err(|error| error.to_string())
}

fn shape_schema(root: &Value) -> Option<Value> {
	let mut shape = root.clone();
	{
		let root_obj = shape.as_object_mut()?;
		let properties = root_obj.get_mut("properties")?.as_object_mut()?;
		let providers = properties.get_mut("providers")?.as_object_mut()?;
		let patterns = providers.get_mut("patternProperties")?.as_object_mut()?;
		let provider_schema = patterns.get_mut("^.*$")?.as_object_mut()?;
		let provider_properties = provider_schema.get_mut("properties")?.as_object_mut()?;
		let models = provider_properties.get_mut("models")?.as_object_mut()?;
		models.insert("items".to_string(), json!({}));
	}
	Some(shape)
}

fn model_branch_schemas(root: &Value) -> Option<(Value, Value, Value)> {
	let branches = root
		.get("properties")?
		.get("providers")?
		.get("patternProperties")?
		.get("^.*$")?
		.get("properties")?
		.get("models")?
		.get("items")?
		.get("anyOf")?
		.as_array()?;
	if branches.len() != 3 {
		return None;
	}
	let defs = root.get("$defs").cloned();
	let prepare = |branch: &Value| -> Value {
		let mut schema = branch.clone();
		if let (Some(object), Some(defs)) = (schema.as_object_mut(), defs.clone()) {
			object.insert("$defs".to_string(), defs);
		}
		schema
	};
	Some((prepare(&branches[0]), prepare(&branches[1]), prepare(&branches[2])))
}

fn dotted_path(pointer_path: &str) -> String {
	let trimmed = pointer_path.trim_start_matches('/');
	if trimmed.is_empty() {
		"root".to_string()
	} else {
		trimmed.replace('/', ".")
	}
}

fn format_error_line(path: &str, error: &ValidationError) -> String {
	format!("  - {path}: {}", error.message)
}

fn shape_errors(shape_validator: &Validator, parsed: &Value) -> Vec<String> {
	let value = rusty_schema::Value::from(parsed);
	shape_validator
		.errors(&value)
		.iter()
		.map(|error| format_error_line(&dotted_path(&error.path), error))
		.collect()
}

fn model_entry_errors(
	entry: &Value,
	provider_id: &str,
	index: usize,
	chat: &Validator,
	image: &Validator,
	classifier: &Validator,
) -> Vec<String> {
	let escaped_id = provider_id.replace('~', "~0").replace('/', "~1");
	let path_prefix = format!("/providers/{escaped_id}/models/{index}");
	let dotted_base = format!("providers.{escaped_id}.models.{index}");
	let selected = match entry {
		Value::Object(object) => match object.get("type") {
			None => "chat",
			Some(Value::String(value)) if value == "chat" => "chat",
			Some(Value::String(value)) if value == "image" => "image",
			Some(Value::String(value)) if value == "classifier" => "classifier",
			_ => {
				return vec![format!(
					"  - {dotted_base}.type: must be \"chat\", \"image\" or \"classifier\""
				)];
			}
		},
		_ => "chat",
	};
	let validator = match selected {
		"chat" => chat,
		"image" => image,
		_ => classifier,
	};
	let value = rusty_schema::Value::from(entry);
	validator
		.errors(&value)
		.iter()
		.map(|error| {
			let full_path = format!("{path_prefix}{}", error.path);
			format_error_line(&dotted_path(&full_path), error)
		})
		.collect()
}

fn collect_errors(parsed: &Value) -> Result<Vec<String>, String> {
	let root = root_schema()?;
	let shape = shape_schema(&root).ok_or_else(|| "Unknown schema error".to_string())?;
	let shape_validator = compile(&shape).map_err(|error| error.to_string())?;
	let (chat, image, classifier) = model_branch_schemas(&root).ok_or_else(|| "Unknown schema error".to_string())?;
	let chat_validator = compile(&chat).map_err(|error| error.to_string())?;
	let image_validator = compile(&image).map_err(|error| error.to_string())?;
	let classifier_validator = compile(&classifier).map_err(|error| error.to_string())?;
	let mut lines = shape_errors(&shape_validator, parsed);
	if let Some(Value::Object(providers)) = parsed.get("providers") {
		for (provider_id, provider) in providers {
			if let Some(Value::Array(models)) = provider.get("models") {
				for (index, entry) in models.iter().enumerate() {
					lines.extend(model_entry_errors(
						entry,
						provider_id,
						index,
						&chat_validator,
						&image_validator,
						&classifier_validator,
					));
				}
			}
		}
	}
	Ok(lines)
}

impl ModelConfig {
	pub async fn load(models_json_path: Option<&str>) -> Self {
		let Some(models_json_path) = models_json_path.filter(|path| !path.is_empty()) else {
			return Self::default();
		};
		let path = normalize_path(models_json_path, &PathInputOptions::default());
		let content = match tokio::fs::read_to_string(&path).await {
			Ok(content) => content,
			Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Self::default(),
			Err(error) => {
				return Self {
					providers: IndexMap::new(),
					error: Some(format!("Failed to load models.json: {error}\n\nFile: {path}")),
				};
			}
		};
		let parsed: Value = match serde_json::from_str(&strip_json_comments(strip_bom(&content))) {
			Ok(parsed) => parsed,
			Err(error) => {
				return Self {
					providers: IndexMap::new(),
					error: Some(format!("Failed to parse models.json: {error}\n\nFile: {path}")),
				};
			}
		};
		let validation = match collect_errors(&parsed) {
			Ok(errors) => {
				if errors.is_empty() {
					None
				} else {
					Some(errors.join("\n"))
				}
			}
			Err(detail) => Some(detail),
		};
		if let Some(detail) = validation {
			return Self {
				providers: IndexMap::new(),
				error: Some(format!("Invalid models.json schema:\n{detail}\n\nFile: {path}")),
			};
		}
		let mut providers = IndexMap::new();
		if let Some(Value::Object(entries)) = parsed.get("providers") {
			for (provider_id, provider) in entries {
				providers.insert(provider_id.clone(), provider.clone());
			}
		}
		Self { providers, error: None }
	}

	pub fn get_provider(&self, provider_id: &str) -> Option<&ModelsJsonProvider> {
		self.providers.get(provider_id)
	}

	pub fn get_provider_ids(&self) -> Vec<String> {
		self.providers.keys().cloned().collect()
	}

	pub fn get_error(&self) -> Option<&str> {
		self.error.as_deref()
	}
}

#[cfg(test)]
mod tests {
	use super::*;
	use std::fs;
	use std::time::{SystemTime, UNIX_EPOCH};

	fn temp_dir(name: &str) -> std::path::PathBuf {
		let nanos = SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_nanos();
		let dir = std::env::temp_dir().join(format!("rusty-model-config-{name}-{}-{nanos}", std::process::id()));
		let _ = fs::remove_dir_all(&dir);
		fs::create_dir_all(&dir).unwrap();
		dir
	}

	#[tokio::test]
	async fn loads_valid_config_with_custom_compat_and_schema() {
		let dir = temp_dir("valid");
		let path = dir.join("models.json");
		fs::write(
			&path,
			r#"{
				// comment
				"$schema": "https://pi.dev/schemas/models.schema.json",
				"providers": {
					"demo": {
						"baseUrl": "http://localhost:9931/v1",
						"api": "custom-api",
						"compat": { "customOption": "value", "supportsStore": true, "supportsLongCacheRetention": true },
						"models": [{ "id": "demo" }],
						"modelOverrides": { "demo": { "contextWindow": 1000, "maxTokens": 100 } }
					}
				}
			}"#,
		)
		.unwrap();
		let config = ModelConfig::load(Some(path.to_str().unwrap())).await;
		assert!(config.get_error().is_none(), "{:?}", config.get_error());
		assert_eq!(config.get_provider_ids(), vec!["demo".to_string()]);
		assert_eq!(config.get_provider("demo").unwrap()["models"][0]["id"], "demo");
		assert!(config.get_provider("missing").is_none());
		let _ = fs::remove_dir_all(&dir);
	}

	#[tokio::test]
	async fn missing_file_and_empty_path_return_empty_config() {
		let config = ModelConfig::load(None).await;
		assert!(config.get_error().is_none());
		assert!(config.get_provider_ids().is_empty());
		let config = ModelConfig::load(Some("")).await;
		assert!(config.get_error().is_none());
		let config = ModelConfig::load(Some("/nonexistent/rusty/models.json")).await;
		assert!(config.get_error().is_none());
	}

	#[tokio::test]
	async fn parse_errors_are_reported_with_file() {
		let dir = temp_dir("parse");
		let path = dir.join("models.json");
		fs::write(&path, "not json").unwrap();
		let config = ModelConfig::load(Some(path.to_str().unwrap())).await;
		let error = config.get_error().unwrap();
		assert!(error.contains("Failed to parse models.json"));
		assert!(error.contains(path.to_str().unwrap()));
		let _ = fs::remove_dir_all(&dir);
	}

	#[tokio::test]
	async fn model_errors_are_grouped_by_selected_type() {
		let dir = temp_dir("errors");
		let path = dir.join("models.json");
		fs::write(
			&path,
			json!({
				"providers": {
					"local": {
						"models": [
							{ "type": "classifier", "id": "jev", "api": "typesafe-system-one" },
							{ "type": "video", "id": "clip" },
							{ "type": null, "id": "nothing" }
						],
						"classifierModelOverrides": { "jev-latest": { "contextWindow": 0 } }
					}
				}
			})
			.to_string(),
		)
		.unwrap();
		let config = ModelConfig::load(Some(path.to_str().unwrap())).await;
		let error = config.get_error().unwrap();
		assert!(error.contains("providers.local.models.0.contextWindow"), "{error}");
		assert!(
			error.contains("providers.local.models.1.type: must be \"chat\", \"image\" or \"classifier\""),
			"{error}"
		);
		assert!(
			error.contains("providers.local.models.2.type: must be \"chat\", \"image\" or \"classifier\""),
			"{error}"
		);
		assert!(
			error.contains("providers.local.classifierModelOverrides.jev-latest.contextWindow"),
			"{error}"
		);
		assert!(!error.contains("anyOf"));
		assert!(!error.contains("constant"));
		let _ = fs::remove_dir_all(&dir);
	}

	#[tokio::test]
	async fn rejects_invalid_fields_and_token_limits() {
		let dir = temp_dir("invalid");
		let path = dir.join("models.json");
		let path_text = path.to_str().unwrap().to_string();
		for value in [
			json!({ "providers": { "local": { "models": [{ "id": "model", "contextWindow": "32000" }] } } }),
			json!({ "providers": { "local": { "models": [{ "id": "model", "contextWindow": 0 }] } } }),
			json!({ "providers": { "local": { "modelOverrides": { "model": { "maxTokens": -1 } } } } }),
			json!({ "$schema": 42, "providers": {} }),
			json!({ "providers": { "demo": { "compat": { "supportsLongCacheRetention": "yes" } } } }),
		] {
			fs::write(&path, value.to_string()).unwrap();
			let config = ModelConfig::load(Some(&path_text)).await;
			assert!(
				config
					.get_error()
					.is_some_and(|error| error.contains("Invalid models.json schema")),
				"expected schema error for {value}"
			);
		}
		fs::write(
			&path,
			json!({ "providers": { "local": { "models": [{ "id": "model", "contextWindow": 1, "maxTokens": 1 }] } } })
				.to_string(),
		)
		.unwrap();
		assert!(ModelConfig::load(Some(&path_text)).await.get_error().is_none());
		let _ = fs::remove_dir_all(&dir);
	}
}
