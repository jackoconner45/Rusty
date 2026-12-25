//! Port of \`packages/coding-agent/src/core/provider-composer.ts\`.

#![allow(clippy::collapsible_if, clippy::type_complexity, clippy::too_many_arguments)]

use std::collections::{BTreeMap, HashMap, HashSet};
use std::sync::{Arc, Mutex};

use async_trait::async_trait;
use futures::future::BoxFuture;
use rusty_ai::api::lazy::lazy_stream;
use rusty_ai::auth::AuthError;
use rusty_ai::auth::context::AuthContext;
use rusty_ai::auth::types::{
	ApiKeyAuth, ApiKeyCredential, AuthCheck, AuthInteraction, AuthResult, AuthType, Credential, ModelAuth, OAuthAuth,
	OAuthCredential, ProviderAuth,
};
use rusty_ai::compat::extension_oauth_types::{
	OAuthAuthInfo, OAuthDeviceCodeInfo, OAuthLoginCallbacks, OAuthPrompt, OAuthSelectPrompt,
};
use rusty_ai::compat::{get_api_provider, get_classifier_api_provider, get_images_api_provider};
use rusty_ai::model_schema::{ModelCompat, ModelCost, ModelInputLimits, ModelPromptCache, ThinkingLevelMap};
use rusty_ai::models::{ModelsPublication, Provider, RefreshModelsContext, is_model_type};
use rusty_ai::types::{
	AssistantImages, ClassifierContext, ClassifierOptions, ClassifierResult, DeferredFetchOptions, DeferredHandle,
	ImagesContext, ImagesOptions, Model, ProviderClassifierFunction, ProviderHeaders, ProviderImagesFunction,
	ProviderSimpleStreamFunction, SimpleStreamOptions, StreamOptions, TranscriptContext,
};
use rusty_ai::utils::event_stream::AssistantMessageEventStream;
use rusty_ai::utils::model_operations::{classifier_error_result, image_error_result};
use rusty_ai::utils::models_error::{ModelsError, ModelsErrorCode};
use serde_json::{Map, Value, json};
use tokio_util::sync::CancellationToken;

use crate::core::model_config::ModelConfig;
use crate::core::resolve_config_value::{
	clear_config_value_cache, get_config_value_env_var_names, is_command_config_value, is_config_value_configured,
	resolve_config_value_or_throw, resolve_headers_or_throw,
};

/// Extension OAuth configuration (legacy extension compatibility surface).
#[async_trait]
pub trait ExtensionOAuth: Send + Sync {
	fn name(&self) -> &str;
	fn is_subscription(&self) -> bool {
		false
	}
	fn uses_callback_server(&self) -> bool {
		false
	}
	async fn login(&self, callbacks: &dyn OAuthLoginCallbacks) -> Result<OAuthCredential, String>;
	async fn refresh_token(
		&self,
		credentials: &OAuthCredential,
		cancel: &CancellationToken,
	) -> Result<OAuthCredential, String>;
	fn get_api_key(&self, credentials: &OAuthCredential) -> String;
	fn has_modify_models(&self) -> bool {
		false
	}
	fn modify_models(&self, _models: Vec<Model>, _credentials: &OAuthCredential) -> Option<Vec<Model>> {
		None
	}
}

pub type ProviderModelConfig = Value;

/// Input type for extension-style provider registration.
#[derive(Default, Clone)]
pub struct ProviderConfigInput {
	pub name: Option<String>,
	pub base_url: Option<String>,
	pub api_key: Option<String>,
	pub api: Option<String>,
	pub stream_simple: Option<ProviderSimpleStreamFunction>,
	pub images: Option<BTreeMap<String, ProviderImagesFunction>>,
	pub classifiers: Option<BTreeMap<String, ProviderClassifierFunction>>,
	pub headers: Option<BTreeMap<String, String>>,
	pub auth_header: Option<bool>,
	pub oauth: Option<Arc<dyn ExtensionOAuth>>,
	pub models: Option<Vec<Value>>,
	pub refresh_models:
		Option<Arc<dyn Fn(RefreshModelsContext) -> BoxFuture<'static, Result<Vec<Value>, String>> + Send + Sync>>,
	pub get_default_model_id: Option<Arc<dyn Fn() -> Option<String> + Send + Sync>>,
}

impl std::fmt::Debug for ProviderConfigInput {
	fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
		formatter
			.debug_struct("ProviderConfigInput")
			.field("name", &self.name)
			.field("base_url", &self.base_url)
			.finish()
	}
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct AuthStatus {
	pub configured: bool,
	pub source: Option<String>,
	pub label: Option<String>,
}

pub fn clear_api_key_cache() {
	clear_config_value_cache();
}

fn get_all_provider_models(provider: Option<&Arc<dyn Provider>>) -> Vec<Model> {
	provider.map(|provider| provider.get_all_models()).unwrap_or_default()
}

fn object_get<'a>(value: Option<&'a Value>, key: &str) -> Option<&'a Value> {
	value.and_then(Value::as_object).and_then(|object| object.get(key))
}

fn object_str<'a>(value: Option<&'a Value>, key: &str) -> Option<&'a str> {
	object_get(value, key).and_then(Value::as_str)
}

fn object_bool(value: Option<&Value>, key: &str) -> Option<bool> {
	object_get(value, key).and_then(Value::as_bool)
}

fn strings_to_object(value: Option<&Value>) -> Option<BTreeMap<String, String>> {
	let map = value?.as_object()?;
	let mut result = BTreeMap::new();
	for (key, value) in map {
		if let Some(value) = value.as_str() {
			result.insert(key.clone(), value.to_string());
		}
	}
	if result.is_empty() { None } else { Some(result) }
}

fn merge_json_objects(base: &Value, override_: &Value, nested_keys: &[&str]) -> Value {
	let mut merged = base.as_object().cloned().unwrap_or_default();
	if let Some(override_object) = override_.as_object() {
		for (key, value) in override_object {
			if nested_keys.contains(&key.as_str()) {
				let base_value = merged.get(key).cloned().unwrap_or(Value::Null);
				if let (Some(base_obj), Some(override_obj)) = (base_value.as_object(), value.as_object()) {
					let mut nested = base_obj.clone();
					for (nested_key, nested_value) in override_obj {
						nested.insert(nested_key.clone(), nested_value.clone());
					}
					merged.insert(key.clone(), Value::Object(nested));
					continue;
				}
			}
			merged.insert(key.clone(), value.clone());
		}
	}
	Value::Object(merged)
}

fn compat_from_value(value: Option<&Value>) -> Option<ModelCompat> {
	let value = value?;
	if !value.is_object() {
		return None;
	}
	serde_json::from_value::<ModelCompat>(value.clone()).ok()
}

fn merge_compat(base: Option<ModelCompat>, override_value: Option<&Value>) -> Option<ModelCompat> {
	let Some(override_value) = override_value.filter(|value| value.is_object()) else {
		return base;
	};
	let base_value = base
		.as_ref()
		.and_then(|compat| serde_json::to_value(compat).ok())
		.unwrap_or(Value::Object(Map::new()));
	let merged = merge_json_objects(
		&base_value,
		override_value,
		&[
			"openRouterRouting",
			"vercelGatewayRouting",
			"chatTemplateKwargs",
			"chatTemplateArgs",
		],
	);
	compat_from_value(Some(&merged)).or(base)
}

fn system_one_compat(compat: Option<&Value>) -> Option<ModelCompat> {
	let object = compat?.as_object()?;
	let image_input = object.get("imageInput").and_then(Value::as_str).map(str::to_string);
	let send_header = object.get("sendImageOptInHeader").and_then(Value::as_bool);
	if image_input.is_none() && send_header.is_none() {
		return None;
	}
	Some(ModelCompat {
		image_input,
		send_image_opt_in_header: send_header,
		..ModelCompat::default()
	})
}

fn merge_cost(base: &ModelCost, override_value: &Value) -> ModelCost {
	let Some(object) = override_value.as_object() else {
		return base.clone();
	};
	let number = |key: &str| object.get(key).and_then(Value::as_f64);
	let base_value = serde_json::to_value(base).unwrap_or(Value::Null);
	let merged = merge_json_objects(&base_value, override_value, &[]);
	serde_json::from_value::<ModelCost>(merged).unwrap_or_else(|_| ModelCost {
		input: number("input").unwrap_or(base.input),
		output: number("output").unwrap_or(base.output),
		cache_read: number("cacheRead").unwrap_or(base.cache_read),
		cache_write: number("cacheWrite").unwrap_or(base.cache_write),
		image_output: number("imageOutput").or(base.image_output),
		tiers: base.tiers.clone(),
	})
}

fn merge_input_limits(base: Option<ModelInputLimits>, override_value: Option<&Value>) -> Option<ModelInputLimits> {
	let Some(override_value) = override_value.filter(|value| value.is_object()) else {
		return base;
	};
	let base_value = base
		.as_ref()
		.and_then(|limits| serde_json::to_value(limits).ok())
		.unwrap_or(Value::Object(Map::new()));
	let mut merged = merge_json_objects(&base_value, override_value, &[]);
	if let (Some(merged_obj), Some(override_obj)) = (merged.as_object_mut(), override_value.as_object()) {
		if let (Some(base_images), Some(override_images)) = (
			base.as_ref()
				.and_then(|limits| limits.images.as_ref())
				.and_then(|images| serde_json::to_value(images).ok())
				.and_then(|value| value.as_object().cloned()),
			override_obj.get("images").and_then(Value::as_object),
		) {
			let mut images = base_images;
			for (key, value) in override_images {
				if key == "resize" {
					if let (Some(base_resize), Some(override_resize)) = (
						images.get("resize").and_then(Value::as_object).cloned(),
						value.as_object(),
					) {
						let mut resize = base_resize;
						for (resize_key, resize_value) in override_resize {
							resize.insert(resize_key.clone(), resize_value.clone());
						}
						images.insert(key.clone(), Value::Object(resize));
						continue;
					}
				}
				images.insert(key.clone(), value.clone());
			}
			merged_obj.insert(String::from("images"), Value::Object(images));
		}
	}
	serde_json::from_value::<ModelInputLimits>(merged).ok().or(base)
}

fn input_from_value(value: Option<&Value>) -> Vec<rusty_ai::model_schema::ModelInputModality> {
	use rusty_ai::model_schema::ModelInputModality;
	value
		.and_then(Value::as_array)
		.map(|items| {
			items
				.iter()
				.filter_map(|item| match item.as_str() {
					Some("text") => Some(ModelInputModality::Text),
					Some("image") => Some(ModelInputModality::Image),
					_ => None,
				})
				.collect()
		})
		.unwrap_or_else(|| vec![ModelInputModality::Text])
}

fn apply_shared_override(model: &Model, override_value: &Value) -> Model {
	let mut updated = model.clone();
	if let Some(name) = override_value.get("name").and_then(Value::as_str) {
		updated.name = name.to_string();
	}
	if let Some(input) = override_value.get("input").filter(|value| value.is_array()) {
		updated.input = input_from_value(Some(input));
	}
	updated.input_limits = merge_input_limits(model.input_limits.clone(), override_value.get("inputLimits"));
	if let Some(cost) = override_value.get("cost").filter(|value| value.is_object()) {
		updated.cost = merge_cost(&model.cost, cost);
	}
	updated
}

fn merge_optional_object_value(base: Option<Value>, override_value: Option<&Value>) -> Option<Value> {
	let override_value = override_value.filter(|value| value.is_object())?;
	let base = base.unwrap_or(Value::Object(Map::new()));
	Some(merge_json_objects(&base, override_value, &[]))
}

fn apply_model_override(model: &Model, override_value: &Value) -> Model {
	if !is_model_type(model, "chat") {
		return model.clone();
	}
	let mut updated = apply_shared_override(model, override_value);
	if let Some(reasoning) = override_value.get("reasoning").and_then(Value::as_bool) {
		updated.reasoning = reasoning;
	}
	if override_value.get("thinkingLevelMap").is_some_and(Value::is_object) {
		let base = model
			.thinking_level_map
			.as_ref()
			.and_then(|map| serde_json::to_value(map).ok());
		if let Some(merged) = merge_optional_object_value(base, override_value.get("thinkingLevelMap")) {
			if let Ok(map) = serde_json::from_value::<ThinkingLevelMap>(merged) {
				updated.thinking_level_map = Some(map);
			}
		}
	}
	if override_value.get("promptCache").is_some_and(Value::is_object) {
		let base = model
			.prompt_cache
			.as_ref()
			.and_then(|cache| serde_json::to_value(cache).ok());
		if let Some(merged) = merge_optional_object_value(base, override_value.get("promptCache")) {
			if let Ok(cache) = serde_json::from_value::<ModelPromptCache>(merged) {
				updated.prompt_cache = Some(cache);
			}
		}
	}
	if let Some(context_window) = override_value.get("contextWindow").and_then(Value::as_f64) {
		updated.context_window = context_window;
	}
	if let Some(max_tokens) = override_value.get("maxTokens").and_then(Value::as_f64) {
		updated.max_tokens = max_tokens;
	}
	if override_value.get("samplingParams").is_some_and(Value::is_object) {
		let base = model
			.sampling_params
			.as_ref()
			.and_then(|params| serde_json::to_value(params).ok());
		if let Some(merged) = merge_optional_object_value(base, override_value.get("samplingParams")) {
			if let Ok(params) = serde_json::from_value(merged) {
				updated.sampling_params = Some(params);
			}
		}
	}
	if override_value
		.get("samplingParamsByThinkingLevel")
		.is_some_and(Value::is_object)
	{
		let base = model
			.sampling_params_by_thinking_level
			.as_ref()
			.and_then(|params| serde_json::to_value(params).ok());
		if let Some(merged) = merge_optional_object_value(base, override_value.get("samplingParamsByThinkingLevel")) {
			if let Ok(params) = serde_json::from_value(merged) {
				updated.sampling_params_by_thinking_level = Some(params);
			}
		}
	}
	if override_value.get("compat").is_some_and(Value::is_object) {
		updated.compat = merge_compat(model.compat.clone(), override_value.get("compat"));
	}
	updated
}

fn apply_image_model_override(model: &Model, override_value: &Value) -> Model {
	let mut updated = apply_shared_override(model, override_value);
	if let Some(output) = override_value.get("output").and_then(Value::as_array) {
		updated.output = Some(
			output
				.iter()
				.filter_map(|item| item.as_str().map(str::to_string))
				.collect(),
		);
	}
	updated
}

fn apply_classifier_model_override(model: &Model, override_value: &Value) -> Model {
	let mut updated = apply_shared_override(model, override_value);
	if let Some(context_window) = override_value.get("contextWindow").and_then(Value::as_f64) {
		updated.context_window = context_window;
	}
	if override_value.get("compat").is_some_and(Value::is_object) {
		updated.compat = merge_compat(model.compat.clone(), override_value.get("compat"));
	}
	updated
}

fn apply_model_overrides(model: &Model, config: Option<&Value>) -> Model {
	let Some(config_value) = config else {
		return model.clone();
	};
	if is_model_type(model, "image") {
		return object_get(object_get(Some(config_value), "imageModelOverrides"), &model.id)
			.map(|override_value| apply_image_model_override(model, override_value))
			.unwrap_or_else(|| model.clone());
	}
	if is_model_type(model, "classifier") {
		return object_get(object_get(Some(config_value), "classifierModelOverrides"), &model.id)
			.map(|override_value| apply_classifier_model_override(model, override_value))
			.unwrap_or_else(|| model.clone());
	}
	object_get(object_get(Some(config_value), "modelOverrides"), &model.id)
		.map(|override_value| apply_model_override(model, override_value))
		.unwrap_or_else(|| model.clone())
}

fn find_model_defaults<'a>(
	models: &'a [Model],
	model_type: &str,
	model_id: &str,
	api: Option<&str>,
) -> Option<&'a Model> {
	let candidates: Vec<&Model> = models.iter().filter(|model| is_model_type(model, model_type)).collect();
	candidates
		.iter()
		.find(|model| model.id == model_id)
		.copied()
		.or_else(|| api.and_then(|api| candidates.iter().find(|model| model.api == api).copied()))
		.or_else(|| {
			if model_type == "chat" {
				candidates
					.iter()
					.find(|model| model.api == "openai-completions")
					.copied()
			} else {
				None
			}
		})
		.or_else(|| candidates.first().copied())
}

fn api_implements_for(api: &str, model_type: &str, extension: Option<&ProviderConfigInput>) -> bool {
	match model_type {
		"chat" => {
			get_api_provider(api).is_some()
				|| extension
					.is_some_and(|extension| extension.stream_simple.is_some() && extension.api.as_deref() == Some(api))
		}
		"image" => {
			get_images_api_provider(api).is_some()
				|| extension
					.is_some_and(|extension| extension.images.as_ref().is_some_and(|images| images.contains_key(api)))
		}
		_ => {
			get_classifier_api_provider(api).is_some()
				|| extension.is_some_and(|extension| {
					extension
						.classifiers
						.as_ref()
						.is_some_and(|classifiers| classifiers.contains_key(api))
				})
		}
	}
}

fn check_api_type(
	provider_id: &str,
	model_id: &str,
	model_type: &str,
	api: &str,
	extension: Option<&ProviderConfigInput>,
) -> Result<(), String> {
	if api_implements_for(api, model_type, extension) {
		return Ok(());
	}
	let other_type = ["chat", "image", "classifier"]
		.into_iter()
		.find(|candidate| *candidate != model_type && api_implements_for(api, candidate, extension));
	let Some(other_type) = other_type else {
		return Ok(());
	};
	let article = if other_type == "image" {
		String::from("an image")
	} else {
		format!("a {other_type}")
	};
	let hint = if other_type == "chat" {
		String::from("Remove \"type\" or set it to \"chat\"")
	} else {
		format!("Set \"type\": \"{other_type}\"")
	};
	Err(format!(
		"Provider {provider_id}, model {model_id}: \"{api}\" is {article} API. {hint}."
	))
}

fn definition_cost(value: Option<&Value>) -> Value {
	let Some(object) = value.and_then(Value::as_object) else {
		return json!({ "input": 0, "output": 0, "cacheRead": 0, "cacheWrite": 0 });
	};
	let mut cost = Map::new();
	for (key, default) in [("input", 0.0), ("output", 0.0), ("cacheRead", 0.0), ("cacheWrite", 0.0)] {
		cost.insert(
			key.to_string(),
			json!(object.get(key).and_then(Value::as_f64).unwrap_or(default)),
		);
	}
	if let Some(image_output) = object.get("imageOutput").and_then(Value::as_f64) {
		cost.insert(String::from("imageOutput"), json!(image_output));
	}
	if let Some(tiers) = object.get("tiers").filter(|value| value.is_array()) {
		cost.insert(String::from("tiers"), tiers.clone());
	}
	Value::Object(cost)
}

fn shared_definition_fields(provider_id: &str, definition: &Value, base_url: &str) -> Map<String, Value> {
	let mut fields = Map::new();
	let id = definition
		.get("id")
		.and_then(Value::as_str)
		.unwrap_or_default()
		.to_string();
	fields.insert(String::from("id"), json!(id));
	fields.insert(
		String::from("name"),
		json!(definition.get("name").and_then(Value::as_str).unwrap_or(&id)),
	);
	fields.insert(String::from("provider"), json!(provider_id));
	fields.insert(String::from("baseUrl"), json!(base_url));
	fields.insert(
		String::from("input"),
		definition
			.get("input")
			.filter(|value| value.is_array())
			.cloned()
			.unwrap_or_else(|| json!(["text"])),
	);
	if let Some(input_limits) = definition.get("inputLimits").filter(|value| value.is_object()) {
		fields.insert(String::from("inputLimits"), input_limits.clone());
	}
	fields.insert(String::from("cost"), definition_cost(definition.get("cost")));
	fields
}

fn model_from_json(
	provider_id: &str,
	definition: &Value,
	provider_config: &Value,
	models: &[Model],
	extension: Option<&ProviderConfigInput>,
) -> Result<Model, String> {
	let model_type = definition.get("type").and_then(Value::as_str).unwrap_or("chat");
	if model_type == "image" || model_type == "classifier" {
		return non_chat_model_from_json(provider_id, definition, provider_config, models, extension);
	}
	let model_id = definition.get("id").and_then(Value::as_str).unwrap_or_default();
	let default_api = object_str(Some(provider_config), "api");
	let explicit_api = definition.get("api").and_then(Value::as_str).or(default_api);
	let defaults = find_model_defaults(models, "chat", model_id, explicit_api);
	let api = definition
		.get("api")
		.and_then(Value::as_str)
		.or(default_api)
		.or_else(|| defaults.map(|model| model.api.as_str()))
		.ok_or_else(|| {
			format!("Provider {provider_id}, model {model_id}: no \"api\" specified. Set at provider or model level.")
		})?
		.to_string();
	check_api_type(provider_id, model_id, "chat", &api, extension)?;
	let base_url = definition
		.get("baseUrl")
		.and_then(Value::as_str)
		.or_else(|| object_str(Some(provider_config), "baseUrl"))
		.or_else(|| defaults.map(|model| model.base_url.as_str()))
		.ok_or_else(|| format!("Provider {provider_id}: \"baseUrl\" is required when defining custom models."))?
		.to_string();
	if let Some(context_window) = definition.get("contextWindow").and_then(Value::as_f64) {
		if context_window <= 0.0 {
			return Err(format!(
				"Provider {provider_id}, model {model_id}: invalid contextWindow"
			));
		}
	}
	if let Some(max_tokens) = definition.get("maxTokens").and_then(Value::as_f64) {
		if max_tokens <= 0.0 {
			return Err(format!("Provider {provider_id}, model {model_id}: invalid maxTokens"));
		}
	}
	let mut object = shared_definition_fields(provider_id, definition, &base_url);
	object.insert(String::from("api"), json!(api));
	object.insert(
		String::from("reasoning"),
		json!(object_bool(Some(definition), "reasoning").unwrap_or(false)),
	);
	if let Some(map) = definition.get("thinkingLevelMap").filter(|value| value.is_object()) {
		object.insert(String::from("thinkingLevelMap"), map.clone());
	}
	if let Some(cache) = definition.get("promptCache").filter(|value| value.is_object()) {
		object.insert(String::from("promptCache"), cache.clone());
	}
	object.insert(
		String::from("contextWindow"),
		json!(
			definition
				.get("contextWindow")
				.and_then(Value::as_f64)
				.unwrap_or(128_000.0)
		),
	);
	object.insert(
		String::from("maxTokens"),
		json!(definition.get("maxTokens").and_then(Value::as_f64).unwrap_or(16_384.0)),
	);
	if let Some(params) = definition.get("samplingParams").filter(|value| value.is_object()) {
		object.insert(String::from("samplingParams"), params.clone());
	}
	if let Some(params) = definition
		.get("samplingParamsByThinkingLevel")
		.filter(|value| value.is_object())
	{
		object.insert(String::from("samplingParamsByThinkingLevel"), params.clone());
	}
	let compat = merge_compat(
		compat_from_value(object_get(Some(provider_config), "compat")),
		definition.get("compat"),
	);
	if let Some(compat) = compat {
		object.insert(
			String::from("compat"),
			serde_json::to_value(compat).unwrap_or(Value::Null),
		);
	}
	serde_json::from_value::<Model>(Value::Object(object)).map_err(|error| error.to_string())
}

fn non_chat_model_from_json(
	provider_id: &str,
	definition: &Value,
	provider_config: &Value,
	models: &[Model],
	extension: Option<&ProviderConfigInput>,
) -> Result<Model, String> {
	let model_type = definition.get("type").and_then(Value::as_str).unwrap_or("classifier");
	let model_id = definition.get("id").and_then(Value::as_str).unwrap_or_default();
	let replaced = models
		.iter()
		.find(|model| is_model_type(model, model_type) && model.id == model_id);
	let api = definition
		.get("api")
		.and_then(Value::as_str)
		.or_else(|| replaced.map(|model| model.api.as_str()))
		.ok_or_else(|| {
			format!("Provider {provider_id}, model {model_id}: no \"api\" specified. Set it on the {model_type} model.")
		})?
		.to_string();
	check_api_type(provider_id, model_id, model_type, &api, extension)?;
	let base_url = definition
		.get("baseUrl")
		.and_then(Value::as_str)
		.or_else(|| object_str(Some(provider_config), "baseUrl"))
		.or_else(|| replaced.map(|model| model.base_url.as_str()))
		.ok_or_else(|| {
			format!(
				"Provider {provider_id}, model {model_id}: no \"baseUrl\" specified. Set it on the model or the provider."
			)
		})?
		.to_string();
	let mut object = shared_definition_fields(provider_id, definition, &base_url);
	object.insert(String::from("api"), json!(api));
	if model_type == "image" {
		object.insert(String::from("type"), json!("image"));
		object.insert(
			String::from("output"),
			definition
				.get("output")
				.filter(|value| value.is_array())
				.cloned()
				.unwrap_or_else(|| json!(["image"])),
		);
	} else {
		object.insert(String::from("type"), json!("classifier"));
		object.insert(
			String::from("contextWindow"),
			json!(definition.get("contextWindow").and_then(Value::as_f64).unwrap_or(0.0)),
		);
		let provider_compat = system_one_compat(object_get(Some(provider_config), "compat"));
		let merged_compat = if provider_compat.is_some() || definition.get("compat").is_some() {
			merge_compat(provider_compat, definition.get("compat"))
		} else {
			None
		};
		if let Some(compat) = merged_compat {
			object.insert(
				String::from("compat"),
				serde_json::to_value(compat).unwrap_or(Value::Null),
			);
		}
	}
	serde_json::from_value::<Model>(Value::Object(object)).map_err(|error| error.to_string())
}

fn extension_model_from_definition(
	provider_id: &str,
	models: &[Model],
	config: &ProviderConfigInput,
	definition: &Value,
) -> Result<Model, String> {
	let model_type = definition.get("type").and_then(Value::as_str).unwrap_or("chat");
	let model_id = definition.get("id").and_then(Value::as_str).unwrap_or_default();
	let explicit_api = definition.get("api").and_then(Value::as_str);
	let defaults = find_model_defaults(models, model_type, model_id, explicit_api);
	let api = explicit_api
		.or_else(|| {
			if model_type == "chat" {
				config.api.as_deref()
			} else {
				None
			}
		})
		.or_else(|| defaults.map(|model| model.api.as_str()))
		.ok_or_else(|| {
			let suffix = if model_type == "chat" { " or provider level" } else { "" };
			format!("Provider {provider_id}, model {model_id}: no \"api\" specified. Set it at model level{suffix}.")
		})?
		.to_string();
	check_api_type(provider_id, model_id, model_type, &api, Some(config))?;
	let base_url = definition
		.get("baseUrl")
		.and_then(Value::as_str)
		.or(config.base_url.as_deref())
		.or_else(|| defaults.map(|model| model.base_url.as_str()))
		.ok_or_else(|| format!("Provider {provider_id}: \"baseUrl\" is required when defining custom models."))?
		.to_string();
	let mut object = definition.as_object().cloned().unwrap_or_default();
	object.insert(String::from("id"), json!(model_id));
	object.insert(
		String::from("name"),
		json!(definition.get("name").and_then(Value::as_str).unwrap_or(model_id)),
	);
	object.insert(String::from("provider"), json!(provider_id));
	object.insert(String::from("baseUrl"), json!(base_url));
	object.insert(String::from("api"), json!(api));
	object.remove("headers");
	if !object.contains_key("cost") {
		object.insert(String::from("cost"), definition_cost(None));
	}
	if model_type == "image" {
		object.insert(String::from("type"), json!("image"));
		if !object.contains_key("output") {
			object.insert(String::from("output"), json!(["image"]));
		}
		if !object.contains_key("input") {
			object.insert(String::from("input"), json!(["text"]));
		}
	} else if model_type == "classifier" {
		object.insert(String::from("type"), json!("classifier"));
		if !object.contains_key("input") {
			object.insert(String::from("input"), json!(["text"]));
		}
	} else {
		if !object.contains_key("reasoning") {
			object.insert(String::from("reasoning"), json!(false));
		}
		if !object.contains_key("input") {
			object.insert(String::from("input"), json!(["text"]));
		}
		if !object.contains_key("contextWindow") {
			object.insert(String::from("contextWindow"), json!(128_000.0));
		}
		if !object.contains_key("maxTokens") {
			object.insert(String::from("maxTokens"), json!(16_384.0));
		}
	}
	serde_json::from_value::<Model>(Value::Object(object)).map_err(|error| error.to_string())
}

fn apply_models_json(
	provider_id: &str,
	base_models: &[Model],
	config: Option<&Value>,
	extension: Option<&ProviderConfigInput>,
) -> Result<Vec<Model>, String> {
	let Some(config_value) = config else {
		return Ok(base_models.to_vec());
	};
	let config_is_object = config_value.as_object();
	let configured_oauth = object_get(Some(config_value), "oauth");
	let oauth_truthy = configured_oauth.is_some_and(|value| match value {
		Value::Null => false,
		Value::Bool(flag) => *flag,
		Value::String(text) => !text.is_empty(),
		_ => true,
	});
	let configured_base_url = object_str(Some(config_value), "baseUrl").filter(|value| !value.is_empty());
	if oauth_truthy && configured_base_url.is_none() {
		return Err(format!(
			"Provider {provider_id}: \"baseUrl\" is required when \"oauth\" is set."
		));
	}
	let has_overrides = ["modelOverrides", "imageModelOverrides", "classifierModelOverrides"]
		.into_iter()
		.any(|key| {
			object_get(Some(config_value), key)
				.and_then(Value::as_object)
				.is_some_and(|map| !map.is_empty())
		});
	let has_models = object_get(Some(config_value), "models")
		.and_then(Value::as_array)
		.is_some_and(|models| !models.is_empty());
	let has_headers = object_get(Some(config_value), "headers")
		.and_then(Value::as_object)
		.is_some_and(|map| !map.is_empty());
	let has_compat = object_get(Some(config_value), "compat").is_some_and(Value::is_object);
	let has_api_key = object_str(Some(config_value), "apiKey").is_some();
	let has_auth_header = object_get(Some(config_value), "authHeader").is_some();
	if !has_models
		&& configured_base_url.is_none()
		&& !has_headers
		&& !has_compat
		&& !has_overrides
		&& !has_api_key
		&& !oauth_truthy
		&& !has_auth_header
	{
		return Err(format!(
			"Provider {provider_id}: must specify \"baseUrl\", \"headers\", \"compat\", \"modelOverrides\", \"imageModelOverrides\", \"classifierModelOverrides\", or \"models\"."
		));
	}
	if config_is_object.is_none() {
		return Err(format!("Provider {provider_id}: invalid provider configuration."));
	}
	let classifier_compat = system_one_compat(object_get(Some(config_value), "compat"));
	let mut models: Vec<Model> = base_models
		.iter()
		.map(|model| {
			let mut updated = model.clone();
			let is_radius_oauth = configured_oauth.and_then(Value::as_str) == Some("radius");
			if !is_radius_oauth {
				if let Some(base_url) = configured_base_url {
					updated.base_url = base_url.to_string();
				}
			}
			if is_model_type(model, "chat") {
				updated.compat = merge_compat(model.compat.clone(), object_get(Some(config_value), "compat"));
			} else if is_model_type(model, "classifier") {
				if let Some(classifier_compat) = classifier_compat.clone() {
					let base = model
						.compat
						.as_ref()
						.and_then(|compat| serde_json::to_value(compat).ok())
						.unwrap_or(Value::Object(Map::new()));
					let override_value = serde_json::to_value(&classifier_compat).unwrap_or(Value::Null);
					updated.compat = compat_from_value(Some(&merge_json_objects(&base, &override_value, &[])));
				}
			}
			updated
		})
		.collect();
	if let Some(definitions) = object_get(Some(config_value), "models").and_then(Value::as_array) {
		for definition in definitions {
			let model_type = definition.get("type").and_then(Value::as_str).unwrap_or("chat");
			let model_id = definition.get("id").and_then(Value::as_str).unwrap_or_default();
			let existing_index = models
				.iter()
				.position(|model| is_model_type(model, model_type) && model.id == model_id);
			let model = model_from_json(provider_id, definition, config_value, &models, extension)?;
			match existing_index {
				Some(index) => models[index] = model,
				None => models.push(model),
			}
		}
	}
	Ok(models)
}

fn apply_extension(
	provider_id: &str,
	models: &[Model],
	config: Option<&ProviderConfigInput>,
) -> Result<Vec<Model>, String> {
	let Some(config) = config else {
		return Ok(models.to_vec());
	};
	let Some(definitions) = &config.models else {
		return Ok(match &config.base_url {
			Some(base_url) => models
				.iter()
				.cloned()
				.map(|mut model| {
					model.base_url = base_url.clone();
					model
				})
				.collect(),
			None => models.to_vec(),
		});
	};
	definitions
		.iter()
		.map(|definition| extension_model_from_definition(provider_id, models, config, definition))
		.collect()
}

fn adapt_oauth(config: Arc<dyn ExtensionOAuth>) -> Arc<dyn OAuthAuth> {
	Arc::new(ExtensionOAuthAdapter { config })
}

struct CallbackAdapter<'a> {
	interaction: &'a dyn AuthInteraction,
}

#[async_trait]
impl OAuthLoginCallbacks for CallbackAdapter<'_> {
	fn on_auth(&self, info: OAuthAuthInfo) {
		self.interaction.notify(rusty_ai::auth::types::AuthEvent::AuthUrl {
			url: info.url,
			instructions: info.instructions,
		});
	}
	fn on_device_code(&self, info: OAuthDeviceCodeInfo) {
		self.interaction.notify(rusty_ai::auth::types::AuthEvent::DeviceCode {
			user_code: info.user_code,
			verification_uri: info.verification_uri,
			open_browser_on_confirm: None,
			copy_code_on_confirm: None,
			interval_seconds: info.interval_seconds,
			expires_in_seconds: info.expires_in_seconds.unwrap_or(600.0),
		});
	}
	async fn on_prompt(&self, prompt: OAuthPrompt) -> Result<String, String> {
		self.interaction
			.prompt(rusty_ai::auth::types::AuthPrompt::Text {
				message: prompt.message,
				placeholder: prompt.placeholder,
				signal: None,
			})
			.await
	}
	fn on_progress(&self, message: &str) {
		self.interaction.notify(rusty_ai::auth::types::AuthEvent::Progress {
			message: message.to_string(),
		});
	}
	async fn on_manual_code_input(&self) -> Result<String, String> {
		self.interaction
			.prompt(rusty_ai::auth::types::AuthPrompt::ManualCode {
				message: String::from("Paste the authorization code"),
				placeholder: String::new(),
				signal: None,
			})
			.await
	}
	async fn on_select(&self, prompt: OAuthSelectPrompt) -> Option<String> {
		self.interaction
			.prompt(rusty_ai::auth::types::AuthPrompt::Select {
				message: prompt.message,
				options: prompt
					.options
					.into_iter()
					.map(|option| rusty_ai::auth::types::AuthSelectOption {
						id: option.id,
						label: option.label,
						description: None,
					})
					.collect(),
				default: None,
				signal: None,
			})
			.await
			.ok()
	}
	fn signal(&self) -> Option<CancellationToken> {
		Some(self.interaction.signal())
	}
}

struct ExtensionOAuthAdapter {
	config: Arc<dyn ExtensionOAuth>,
}

#[async_trait]
impl OAuthAuth for ExtensionOAuthAdapter {
	fn name(&self) -> &str {
		self.config.name()
	}
	fn is_subscription(&self) -> bool {
		self.config.is_subscription()
	}
	fn login_label(&self) -> Option<&str> {
		None
	}
	fn signed_in_label(&self) -> Option<&str> {
		None
	}
	async fn login(
		&self,
		interaction: &dyn AuthInteraction,
		_options: &rusty_ai::auth::types::LoginOptions,
	) -> Result<OAuthCredential, AuthError> {
		let callbacks = CallbackAdapter { interaction };
		self.config.login(&callbacks).await.map_err(AuthError::Message)
	}
	async fn refresh(
		&self,
		credential: &OAuthCredential,
		cancel: &CancellationToken,
	) -> Result<OAuthCredential, AuthError> {
		self.config
			.refresh_token(credential, cancel)
			.await
			.map_err(AuthError::Message)
	}
	async fn to_auth(&self, credential: &OAuthCredential) -> Result<ModelAuth, AuthError> {
		Ok(ModelAuth {
			api_key: Some(self.config.get_api_key(credential)),
			..ModelAuth::default()
		})
	}
}

fn with_configured_auth(
	mut auth: ModelAuth,
	headers: Option<BTreeMap<String, String>>,
	auth_header: bool,
) -> Result<ModelAuth, String> {
	let mut merged: Option<ProviderHeaders> = match (auth.headers.take(), headers) {
		(None, None) => None,
		(base, configured) => {
			let mut map = base.unwrap_or_default();
			if let Some(configured) = configured {
				for (name, value) in configured {
					map.insert(name, Some(value));
				}
			}
			Some(map)
		}
	};
	if auth_header {
		let Some(api_key) = auth.api_key.as_ref() else {
			return Err(String::from("authHeader requires a resolved API key"));
		};
		let map = merged.get_or_insert_with(ProviderHeaders::new);
		map.insert(String::from("Authorization"), Some(format!("Bearer {api_key}")));
	}
	auth.headers = merged;
	Ok(auth)
}

fn configured_api_key(config: Option<&Value>, extension: Option<&ProviderConfigInput>) -> Option<String> {
	extension
		.and_then(|extension| extension.api_key.clone())
		.or_else(|| object_str(config, "apiKey").map(str::to_string))
}

fn configured_headers(
	config: Option<&Value>,
	extension: Option<&ProviderConfigInput>,
) -> Option<BTreeMap<String, String>> {
	let from_config = object_get(config, "headers").and_then(|value| strings_to_object(Some(value)));
	let from_extension = extension.and_then(|extension| extension.headers.clone());
	if from_config.is_none() && from_extension.is_none() {
		return None;
	}
	let mut merged = from_config.unwrap_or_default();
	if let Some(from_extension) = from_extension {
		merged.extend(from_extension);
	}
	if merged.is_empty() { None } else { Some(merged) }
}

async fn config_context_env(
	values: &[String],
	ctx: &dyn AuthContext,
	explicit: Option<BTreeMap<String, String>>,
) -> Option<BTreeMap<String, String>> {
	let mut env = explicit.unwrap_or_default();
	let mut names = HashSet::new();
	for value in values {
		for name in get_config_value_env_var_names(value) {
			names.insert(name);
		}
	}
	for name in names {
		if env.contains_key(&name) {
			continue;
		}
		if let Some(value) = ctx.env(&name).await {
			env.insert(name, value);
		}
	}
	if env.is_empty() { None } else { Some(env) }
}

fn env_to_hash_map(env: Option<&BTreeMap<String, String>>) -> Option<HashMap<String, String>> {
	env.map(|env| env.iter().map(|(key, value)| (key.clone(), value.clone())).collect())
}

fn auth_header_flag(config: Option<&Value>, extension: Option<&ProviderConfigInput>) -> bool {
	extension
		.and_then(|extension| extension.auth_header)
		.or_else(|| object_bool(config, "authHeader"))
		.unwrap_or(false)
}

struct ComposedApiKeyAuth {
	name: String,
	inherited: Option<Arc<dyn ApiKeyAuth>>,
	provider_id: String,
	raw_key: Option<String>,
	raw_headers: Option<BTreeMap<String, String>>,
	auth_header: bool,
}

#[async_trait]
impl ApiKeyAuth for ComposedApiKeyAuth {
	fn name(&self) -> &str {
		&self.name
	}
	fn has_login(&self) -> bool {
		true
	}
	async fn login(&self, interaction: &dyn AuthInteraction) -> Result<ApiKeyCredential, AuthError> {
		if let Some(inherited) = &self.inherited {
			if inherited.has_login() {
				return inherited.login(interaction).await;
			}
		}
		let key = interaction
			.prompt(rusty_ai::auth::types::AuthPrompt::Secret {
				message: String::from("Enter API key"),
				placeholder: None,
				signal: None,
			})
			.await
			.map_err(AuthError::Message)?;
		Ok(ApiKeyCredential {
			key: Some(key),
			env: None,
		})
	}
	fn has_check(&self) -> bool {
		true
	}
	async fn check(
		&self,
		ctx: &dyn AuthContext,
		credential: Option<&ApiKeyCredential>,
		cancel: &CancellationToken,
	) -> Result<Option<AuthCheck>, AuthError> {
		if let Some(credential) = credential {
			if let Some(inherited) = &self.inherited {
				if inherited.has_check() {
					return inherited.check(ctx, Some(credential), cancel).await;
				}
			}
			if credential.key.as_deref().is_some_and(|key| !key.is_empty()) {
				return Ok(Some(AuthCheck {
					source: Some(String::from("stored credential")),
					credential_type: AuthType::ApiKey,
				}));
			}
			if let Some(inherited) = &self.inherited {
				let resolved = inherited.resolve(ctx, Some(credential), cancel).await?;
				return Ok(resolved.map(|resolved| AuthCheck {
					source: resolved.source,
					credential_type: AuthType::ApiKey,
				}));
			}
			return Ok(None);
		}
		if let Some(raw_key) = &self.raw_key {
			if is_command_config_value(raw_key) {
				return Ok(Some(AuthCheck {
					source: Some(String::from("configured API key")),
					credential_type: AuthType::ApiKey,
				}));
			}
			for name in get_config_value_env_var_names(raw_key) {
				if ctx.env(&name).await.is_none() {
					return Ok(None);
				}
			}
			return Ok(Some(AuthCheck {
				source: Some(String::from("configured API key")),
				credential_type: AuthType::ApiKey,
			}));
		}
		if let Some(inherited) = &self.inherited {
			if inherited.has_check() {
				return inherited.check(ctx, None, cancel).await;
			}
			let resolved = inherited.resolve(ctx, None, cancel).await?;
			return Ok(resolved.map(|resolved| AuthCheck {
				source: resolved.source,
				credential_type: AuthType::ApiKey,
			}));
		}
		Ok(None)
	}
	async fn resolve(
		&self,
		ctx: &dyn AuthContext,
		credential: Option<&ApiKeyCredential>,
		cancel: &CancellationToken,
	) -> Result<Option<AuthResult>, AuthError> {
		let mut result: Option<AuthResult> = if let Some(credential) = credential {
			if let Some(inherited) = &self.inherited {
				inherited.resolve(ctx, Some(credential), cancel).await?
			} else {
				credential
					.key
					.as_ref()
					.filter(|key| !key.is_empty())
					.map(|key| AuthResult {
						auth: ModelAuth {
							api_key: Some(key.clone()),
							..ModelAuth::default()
						},
						env: credential.env.clone(),
						source: Some(String::from("stored credential")),
					})
			}
		} else if let Some(raw_key) = &self.raw_key {
			let env = config_context_env(std::slice::from_ref(raw_key), ctx, None).await;
			let hash_env = env_to_hash_map(env.as_ref());
			let key = resolve_config_value_or_throw(
				raw_key,
				&format!("API key for provider \"{}\"", self.provider_id),
				hash_env.as_ref(),
			)
			.map_err(AuthError::Message)?;
			if let Some(inherited) = &self.inherited {
				let credentials = Some(ApiKeyCredential {
					key: Some(key.clone()),
					env: None,
				});
				inherited.resolve(ctx, credentials.as_ref(), cancel).await?
			} else {
				Some(AuthResult {
					auth: ModelAuth {
						api_key: Some(key),
						..ModelAuth::default()
					},
					env: None,
					source: Some(String::from("configured API key")),
				})
			}
		} else if let Some(inherited) = &self.inherited {
			inherited.resolve(ctx, None, cancel).await?
		} else {
			None
		};
		let Some(mut result) = result.take() else {
			return Ok(None);
		};
		let mut explicit_env = credential
			.and_then(|credential| credential.env.clone())
			.unwrap_or_default();
		if let Some(env) = &result.env {
			explicit_env.extend(env.clone());
		}
		let header_values: Vec<String> = self
			.raw_headers
			.as_ref()
			.map(|headers| headers.values().cloned().collect())
			.unwrap_or_default();
		let header_env = config_context_env(&header_values, ctx, Some(explicit_env)).await;
		let hash_env = env_to_hash_map(header_env.as_ref());
		let headers = resolve_headers_or_throw(
			self.raw_headers
				.as_ref()
				.map(|headers| {
					headers
						.iter()
						.map(|(key, value)| (key.clone(), value.clone()))
						.collect::<HashMap<_, _>>()
				})
				.as_ref(),
			&format!("provider \"{}\"", self.provider_id),
			hash_env.as_ref(),
		)
		.map_err(AuthError::Message)?;
		let headers = headers.map(|headers| headers.into_iter().collect::<BTreeMap<_, _>>());
		result.auth = with_configured_auth(result.auth, headers, self.auth_header).map_err(AuthError::Message)?;
		Ok(Some(result))
	}
}

fn compose_api_key_auth(
	provider_id: &str,
	base: Option<&Arc<dyn Provider>>,
	config: Option<&Value>,
	extension: Option<&ProviderConfigInput>,
) -> Option<Arc<dyn ApiKeyAuth>> {
	let inherited = base.and_then(|provider| provider.auth().api_key.clone());
	let raw_key = configured_api_key(config, extension);
	let oauth = extension
		.and_then(|extension| extension.oauth.as_ref())
		.map(|oauth| oauth.name().to_string())
		.or_else(|| base.and_then(|provider| provider.auth().oauth.as_ref().map(|oauth| oauth.name().to_string())));
	if inherited.is_none() && raw_key.is_none() && oauth.is_some() {
		return None;
	}
	let raw_headers = configured_headers(config, extension);
	let auth_header = auth_header_flag(config, extension);
	let name = inherited
		.as_ref()
		.map(|inherited| inherited.name().to_string())
		.unwrap_or_else(|| String::from("API key"));
	Some(Arc::new(ComposedApiKeyAuth {
		name,
		inherited,
		provider_id: provider_id.to_string(),
		raw_key,
		raw_headers,
		auth_header,
	}))
}

struct ComposedOAuthAuth {
	inner: Arc<dyn OAuthAuth>,
	provider_id: String,
	raw_headers: Option<BTreeMap<String, String>>,
	auth_header: bool,
}

#[async_trait]
impl OAuthAuth for ComposedOAuthAuth {
	fn name(&self) -> &str {
		self.inner.name()
	}
	fn is_subscription(&self) -> bool {
		self.inner.is_subscription()
	}
	fn login_label(&self) -> Option<&str> {
		self.inner.login_label()
	}
	fn signed_in_label(&self) -> Option<&str> {
		self.inner.signed_in_label()
	}
	async fn login(
		&self,
		interaction: &dyn AuthInteraction,
		options: &rusty_ai::auth::types::LoginOptions,
	) -> Result<OAuthCredential, AuthError> {
		self.inner.login(interaction, options).await
	}
	async fn refresh(
		&self,
		credential: &OAuthCredential,
		cancel: &CancellationToken,
	) -> Result<OAuthCredential, AuthError> {
		self.inner.refresh(credential, cancel).await
	}
	async fn to_auth(&self, credential: &OAuthCredential) -> Result<ModelAuth, AuthError> {
		let auth = self.inner.to_auth(credential).await?;
		let env = credential.extra.get("env").and_then(Value::as_object).map(|env| {
			env.iter()
				.filter_map(|(key, value)| value.as_str().map(|value| (key.clone(), value.to_string())))
				.collect::<BTreeMap<_, _>>()
		});
		let hash_env = env_to_hash_map(env.as_ref());
		let headers = resolve_headers_or_throw(
			self.raw_headers
				.as_ref()
				.map(|headers| {
					headers
						.iter()
						.map(|(key, value)| (key.clone(), value.clone()))
						.collect::<HashMap<_, _>>()
				})
				.as_ref(),
			&format!("provider \"{}\"", self.provider_id),
			hash_env.as_ref(),
		)
		.map_err(AuthError::Message)?;
		let headers = headers.map(|headers| headers.into_iter().collect::<BTreeMap<_, _>>());
		with_configured_auth(auth, headers, self.auth_header).map_err(AuthError::Message)
	}
}

fn compose_oauth_auth(
	provider_id: &str,
	base: Option<&Arc<dyn Provider>>,
	config: Option<&Value>,
	extension: Option<&ProviderConfigInput>,
) -> Option<Arc<dyn OAuthAuth>> {
	let oauth: Arc<dyn OAuthAuth> = match extension.and_then(|extension| extension.oauth.clone()) {
		Some(oauth) => adapt_oauth(oauth),
		None => base?.auth().oauth.clone()?,
	};
	Some(Arc::new(ComposedOAuthAuth {
		inner: oauth,
		provider_id: provider_id.to_string(),
		raw_headers: configured_headers(config, extension),
		auth_header: auth_header_flag(config, extension),
	}))
}

fn raw_model_headers(
	model: &Model,
	config: Option<&Value>,
	extension: Option<&ProviderConfigInput>,
) -> Option<BTreeMap<String, String>> {
	let model_type = model.model_type.as_deref().unwrap_or("chat");
	let definition_headers = object_get(config, "models")
		.and_then(Value::as_array)
		.and_then(|models| {
			models.iter().rev().find(|entry| {
				entry.get("type").and_then(Value::as_str).unwrap_or("chat") == model_type
					&& entry.get("id").and_then(Value::as_str) == Some(model.id.as_str())
			})
		})
		.and_then(|entry| entry.get("headers"))
		.and_then(|value| strings_to_object(Some(value)));
	let extension_headers = extension
		.and_then(|extension| extension.models.as_ref())
		.and_then(|models| {
			models.iter().rev().find(|entry| {
				entry.get("type").and_then(Value::as_str).unwrap_or("chat") == model_type
					&& entry.get("id").and_then(Value::as_str) == Some(model.id.as_str())
			})
		})
		.and_then(|entry| entry.get("headers"))
		.and_then(|value| strings_to_object(Some(value)));
	let override_key = match model_type {
		"image" => "imageModelOverrides",
		"classifier" => "classifierModelOverrides",
		_ => "modelOverrides",
	};
	let override_headers = object_get(object_get(config, override_key), &model.id)
		.and_then(|entry| entry.get("headers"))
		.and_then(|value| strings_to_object(Some(value)));
	let mut headers = definition_headers.unwrap_or_default();
	if let Some(extension_headers) = extension_headers {
		headers.extend(extension_headers);
	}
	if let Some(override_headers) = override_headers {
		headers.extend(override_headers);
	}
	if headers.is_empty() { None } else { Some(headers) }
}

pub fn resolve_configured_model_headers(
	model: &Model,
	config: Option<&Value>,
	extension: Option<&ProviderConfigInput>,
	env: Option<&BTreeMap<String, String>>,
) -> Result<Option<BTreeMap<String, String>>, String> {
	let raw = raw_model_headers(model, config, extension);
	let hash_env = env_to_hash_map(env);
	let headers = resolve_headers_or_throw(
		raw.as_ref()
			.map(|headers| {
				headers
					.iter()
					.map(|(key, value)| (key.clone(), value.clone()))
					.collect::<HashMap<_, _>>()
			})
			.as_ref(),
		&format!("model \"{}/{}\"", model.provider, model.id),
		hash_env.as_ref(),
	)?;
	Ok(headers.map(|headers| headers.into_iter().collect()))
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct CompatibilityRequestConfig {
	pub headers: Option<ProviderHeaders>,
	pub auth_header: bool,
}

pub fn resolve_compatibility_request_config(
	model: &Model,
	config: Option<&Value>,
	extension: Option<&ProviderConfigInput>,
) -> Result<CompatibilityRequestConfig, String> {
	let configured_headers = configured_headers(config, extension);
	let model_headers = raw_model_headers(model, config, extension);
	let mut configured = configured_headers.unwrap_or_default();
	if let Some(model_headers) = model_headers {
		configured.extend(model_headers);
	}
	let headers = resolve_headers_or_throw(
		if configured.is_empty() {
			None
		} else {
			Some(
				configured
					.iter()
					.map(|(key, value)| (key.clone(), value.clone()))
					.collect(),
			)
		}
		.as_ref(),
		&format!("model \"{}/{}\"", model.provider, model.id),
		None,
	)?;
	let modeled: Option<ProviderHeaders> = if model.headers.is_some() || headers.is_some() {
		let mut merged = ProviderHeaders::new();
		if let Some(model_headers) = &model.headers {
			for (name, value) in model_headers {
				merged.insert(name.clone(), Some(value.clone()));
			}
		}
		if let Some(headers) = headers {
			for (name, value) in headers {
				merged.insert(name, Some(value));
			}
		}
		Some(merged)
	} else {
		None
	};
	Ok(CompatibilityRequestConfig {
		headers: modeled,
		auth_header: auth_header_flag(config, extension),
	})
}

pub fn configured_request_auth_status(
	config: Option<&Value>,
	extension: Option<&ProviderConfigInput>,
) -> Option<AuthStatus> {
	let value = configured_api_key(config, extension)?;
	if is_command_config_value(&value) {
		return Some(AuthStatus {
			configured: true,
			source: Some(String::from("models_json_command")),
			label: None,
		});
	}
	let names = get_config_value_env_var_names(&value);
	if !names.is_empty() {
		return Some(if is_config_value_configured(&value, None) {
			AuthStatus {
				configured: true,
				source: Some(String::from("environment")),
				label: Some(names.join(", ")),
			}
		} else {
			AuthStatus {
				configured: false,
				source: None,
				label: None,
			}
		});
	}
	Some(AuthStatus {
		configured: true,
		source: Some(
			if extension.and_then(|extension| extension.api_key.as_ref()).is_some() {
				String::from("fallback")
			} else {
				String::from("models_json_key")
			},
		),
		label: None,
	})
}

pub fn validate_extension_provider(
	provider_id: &str,
	base: Option<&Arc<dyn Provider>>,
	models_config: Option<&Value>,
	extension: &ProviderConfigInput,
) -> Result<(), String> {
	if extension.stream_simple.is_some() && extension.api.is_none() {
		return Err(format!(
			"Provider {provider_id}: \"api\" is required when registering streamSimple."
		));
	}
	let base_models = get_all_provider_models(base);
	let models = apply_models_json(provider_id, &base_models, models_config, Some(extension))?;
	let _ = apply_extension(provider_id, &models, Some(extension))?;
	Ok(())
}

struct ComposedProvider {
	provider_id: String,
	base: Option<Arc<dyn Provider>>,
	config: Option<Value>,
	extension: Option<ProviderConfigInput>,
	refreshed_extension_models: Arc<Mutex<Option<Vec<Value>>>>,
	extension_oauth_credential: Arc<Mutex<Option<OAuthCredential>>>,
	name: String,
	base_url: Option<String>,
	auth: ProviderAuth,
}

impl ComposedProvider {
	fn current_extension(&self) -> Option<ProviderConfigInput> {
		let extension = self.extension.as_ref()?;
		let refreshed = self
			.refreshed_extension_models
			.lock()
			.unwrap_or_else(|poisoned| poisoned.into_inner())
			.clone();
		match refreshed {
			Some(models) => {
				let mut current = extension.clone();
				current.models = Some(models);
				Some(current)
			}
			None => Some(extension.clone()),
		}
	}

	fn get_all_models_inner(&self) -> Result<Vec<Model>, String> {
		let base_models = get_all_provider_models(self.base.as_ref());
		let config = self.config.as_ref();
		let extension = self.current_extension();
		let models = apply_models_json(&self.provider_id, &base_models, config, extension.as_ref())?;
		let mut models = apply_extension(&self.provider_id, &models, extension.as_ref())?;
		let credential = self
			.extension_oauth_credential
			.lock()
			.unwrap_or_else(|poisoned| poisoned.into_inner())
			.clone();
		if let (Some(credential), Some(oauth)) = (&credential, extension.as_ref().and_then(|ext| ext.oauth.as_ref())) {
			if let Some(modified) = oauth.modify_models(
				models
					.iter()
					.filter(|model| is_model_type(model, "chat"))
					.cloned()
					.collect(),
				credential,
			) {
				let others: Vec<Model> = models
					.iter()
					.filter(|model| !is_model_type(model, "chat"))
					.cloned()
					.collect();
				let mut combined = modified;
				combined.extend(others);
				models = combined;
			}
		}
		Ok(models
			.into_iter()
			.map(|model| apply_model_overrides(&model, config))
			.collect())
	}

	fn get_all_models_or_empty(&self) -> Vec<Model> {
		self.get_all_models_inner().unwrap_or_default()
	}

	fn holds(&self, model_type: &str) -> bool {
		let config_models = object_get(self.config.as_ref(), "models")
			.and_then(Value::as_array)
			.is_some_and(|models| {
				models
					.iter()
					.any(|entry| entry.get("type").and_then(Value::as_str).unwrap_or("chat") == model_type)
			});
		let extension_models = self.extension.as_ref().is_some_and(|extension| {
			extension.models.as_ref().is_some_and(|models| {
				models
					.iter()
					.any(|entry| entry.get("type").and_then(Value::as_str).unwrap_or("chat") == model_type)
			})
		});
		let extension_refresh = self
			.extension
			.as_ref()
			.is_some_and(|extension| extension.refresh_models.is_some());
		config_models || extension_models || extension_refresh
	}

	fn base_implements(&self, model: &Model) -> bool {
		let Some(base) = &self.base else {
			return false;
		};
		let model_type = model.model_type.as_deref().unwrap_or("chat");
		let listed = match model_type {
			"image" => base.image_apis(),
			"classifier" => base.classifier_apis(),
			_ => base.chat_apis(),
		};
		if listed.contains(&model.api) {
			return true;
		}
		base.get_all_models()
			.iter()
			.any(|entry| entry.model_type.as_deref().unwrap_or("chat") == model_type && entry.api == model.api)
	}

	fn stream_with(
		&self,
		model: &Model,
		context: TranscriptContext,
		options: StreamOptions,
		simple: bool,
	) -> AssistantMessageEventStream {
		let this_base = self.base.clone();
		let this_extension = self.extension.clone();
		let model = model.clone();
		let stream_model = model.clone();
		let cancel = options.cancel.clone();
		let base_implements = self.base_implements(&model);
		let provider_id = self.provider_id.clone();
		lazy_stream(
			&stream_model,
			move || {
				let base = this_base.clone();
				let extension = this_extension.clone();
				let model = model.clone();
				let context = context.clone();
				let options = options.clone();
				async move {
					if let Some(extension) = &extension {
						if let (Some(stream_fn), Some(api)) = (&extension.stream_simple, &extension.api) {
							if model.api == *api {
								if simple {
									let simple_options = SimpleStreamOptions {
										stream: options,
										..SimpleStreamOptions::default()
									};
									return Ok(stream_fn(&model, &context, simple_options));
								}
								let mut simple_options = SimpleStreamOptions {
									stream: options,
									..SimpleStreamOptions::default()
								};
								simple_options.stream.api_key = simple_options.stream.api_key.clone();
								return Ok(stream_fn(&model, &context, simple_options));
							}
						}
					}
					if let Some(base) = &base {
						if base_implements {
							if simple {
								return Ok(base.stream_simple(
									&model,
									context,
									SimpleStreamOptions {
										stream: options,
										..SimpleStreamOptions::default()
									},
								));
							}
							return Ok(base.stream(&model, context, options));
						}
					}
					let Some(api) = get_api_provider(&model.api) else {
						return Err(format!("No API provider registered for api: {}", model.api));
					};
					if simple {
						Ok((api.stream_simple)(
							&model,
							&context,
							SimpleStreamOptions {
								stream: options,
								..SimpleStreamOptions::default()
							},
						))
					} else {
						let _ = provider_id;
						Ok((api.stream)(&model, &context, options))
					}
				}
			},
			cancel,
		)
	}
}

#[async_trait]
impl Provider for ComposedProvider {
	fn id(&self) -> &str {
		&self.provider_id
	}
	fn name(&self) -> &str {
		&self.name
	}
	fn base_url(&self) -> Option<&str> {
		self.base_url.as_deref()
	}
	fn headers(&self) -> Option<&ProviderHeaders> {
		self.base.as_ref().and_then(|base| base.headers())
	}
	fn auth(&self) -> &ProviderAuth {
		&self.auth
	}
	fn get_models(&self) -> Vec<Model> {
		self.get_all_models_or_empty()
			.into_iter()
			.filter(|model| is_model_type(model, "chat"))
			.collect()
	}
	fn get_all_models(&self) -> Vec<Model> {
		self.get_all_models_or_empty()
	}
	fn get_default_model_id(&self) -> Option<String> {
		if let Some(extension) = &self.extension {
			if let Some(get_default) = &extension.get_default_model_id {
				if let Some(id) = get_default() {
					return Some(id);
				}
			}
		}
		self.base.as_ref().and_then(|base| base.get_default_model_id())
	}
	fn chat_apis(&self) -> Vec<String> {
		self.base.as_ref().map(|base| base.chat_apis()).unwrap_or_default()
	}
	fn image_apis(&self) -> Vec<String> {
		self.base.as_ref().map(|base| base.image_apis()).unwrap_or_default()
	}
	fn classifier_apis(&self) -> Vec<String> {
		self.base
			.as_ref()
			.map(|base| base.classifier_apis())
			.unwrap_or_default()
	}
	fn filter_models(&self, models: Vec<Model>, credential: Option<&Credential>) -> Vec<Model> {
		match &self.base {
			Some(base) => base.filter_models(models, credential),
			None => models,
		}
	}
	fn filter_all_models(&self, models: Vec<Model>, credential: Option<&Credential>) -> Vec<Model> {
		match &self.base {
			Some(base) => base.filter_all_models(models, credential),
			None => models,
		}
	}
	fn has_refresh_models(&self) -> bool {
		let base_refresh = self.base.as_ref().is_some_and(|base| base.has_refresh_models());
		let extension_refresh = self.extension.as_ref().is_some_and(|extension| {
			extension.refresh_models.is_some()
				|| extension.oauth.as_ref().is_some_and(|oauth| oauth.has_modify_models())
		});
		base_refresh || extension_refresh
	}
	async fn refresh_models(&self, context: RefreshModelsContext) -> Result<(), ModelsError> {
		if let Some(base) = &self.base {
			if base.has_refresh_models() {
				base.refresh_models(context.clone()).await?;
			}
		}
		let mut refreshed: Option<Vec<Value>> = None;
		if let Some(extension) = &self.extension {
			if let Some(refresh) = &extension.refresh_models {
				match refresh(context.clone()).await {
					Ok(models) => refreshed = Some(models),
					Err(error) => {
						return Err(ModelsError::new(ModelsErrorCode::ModelValidation, error, None));
					}
				}
			}
		}
		if context.cancel.is_cancelled() {
			return Ok(());
		}
		let oauth_credential = match &context.credential {
			Some(Credential::OAuth(credential)) => Some(credential.clone()),
			_ => None,
		};
		let this_refreshed = self.refreshed_extension_models.clone();
		let this_credential = self.extension_oauth_credential.clone();
		let this_provider_id = self.provider_id.clone();
		let this_base = self.base.clone();
		let this_config = self.config.clone();
		let this_extension = self.extension.clone();
		let validation_error: Arc<Mutex<Option<String>>> = Arc::new(Mutex::new(None));
		let error_slot = validation_error.clone();
		(context.publish)(ModelsPublication {
			persist: None,
			update: Some(Arc::new(move || {
				if let Some(refreshed) = refreshed.clone() {
					let base_models = get_all_provider_models(this_base.as_ref());
					let mut extension = this_extension.clone().unwrap_or_default();
					extension.models = Some(refreshed.clone());
					let validated =
						apply_models_json(&this_provider_id, &base_models, this_config.as_ref(), Some(&extension))
							.and_then(|models| apply_extension(&this_provider_id, &models, Some(&extension)));
					if let Err(error) = validated {
						*error_slot.lock().unwrap_or_else(|poisoned| poisoned.into_inner()) = Some(error);
						return;
					}
					*this_refreshed.lock().unwrap_or_else(|poisoned| poisoned.into_inner()) = Some(refreshed);
				}
				*this_credential.lock().unwrap_or_else(|poisoned| poisoned.into_inner()) = oauth_credential.clone();
			})),
		})
		.await?;
		if let Some(error) = validation_error
			.lock()
			.unwrap_or_else(|poisoned| poisoned.into_inner())
			.clone()
		{
			return Err(ModelsError::new(ModelsErrorCode::ModelValidation, error, None));
		}
		Ok(())
	}
	fn stream(&self, model: &Model, context: TranscriptContext, options: StreamOptions) -> AssistantMessageEventStream {
		self.stream_with(model, context, options, false)
	}
	fn stream_simple(
		&self,
		model: &Model,
		context: TranscriptContext,
		options: SimpleStreamOptions,
	) -> AssistantMessageEventStream {
		// Simple stream routes through the same logic, preserving simple-only fields.
		let this_base = self.base.clone();
		let this_extension = self.extension.clone();
		let model = model.clone();
		let stream_model = model.clone();
		let cancel = options.stream.cancel.clone();
		let base_implements = self.base_implements(&model);
		lazy_stream(
			&stream_model,
			move || {
				let base = this_base.clone();
				let extension = this_extension.clone();
				let model = model.clone();
				let context = context.clone();
				async move {
					if let Some(extension) = &extension {
						if let (Some(stream_fn), Some(api)) = (&extension.stream_simple, &extension.api) {
							if model.api == *api {
								return Ok(stream_fn(&model, &context, options));
							}
						}
					}
					if let Some(base) = &base {
						if base_implements {
							return Ok(base.stream_simple(&model, context, options));
						}
					}
					let Some(api) = get_api_provider(&model.api) else {
						return Err(format!("No API provider registered for api: {}", model.api));
					};
					Ok((api.stream_simple)(&model, &context, options))
				}
			},
			cancel,
		)
	}
	fn has_fetch_deferred(&self) -> bool {
		self.base.as_ref().is_some_and(|base| base.has_fetch_deferred())
	}
	fn fetch_deferred(
		&self,
		model: &Model,
		handle: &DeferredHandle,
		options: DeferredFetchOptions,
	) -> Option<AssistantMessageEventStream> {
		self.base
			.as_ref()
			.and_then(|base| base.fetch_deferred(model, handle, options))
	}
	async fn cancel_deferred(
		&self,
		model: &Model,
		handle: &DeferredHandle,
		options: StreamOptions,
	) -> Result<(), ModelsError> {
		match &self.base {
			Some(base) => base.cancel_deferred(model, handle, options).await,
			None => Err(ModelsError::new(
				ModelsErrorCode::Provider,
				format!("Provider {} does not support deferred responses", self.provider_id),
				None,
			)),
		}
	}
	fn supports_generate_images(&self) -> bool {
		self.base.as_ref().is_some_and(|base| base.supports_generate_images())
			|| self
				.extension
				.as_ref()
				.and_then(|extension| extension.images.as_ref())
				.is_some_and(|images| !images.is_empty())
			|| self.holds("image")
	}
	async fn generate_images(
		&self,
		model: &Model,
		context: &ImagesContext,
		options: Option<&ImagesOptions>,
	) -> AssistantImages {
		if let Some(images) = self.extension.as_ref().and_then(|extension| extension.images.as_ref()) {
			if let Some(implementation) = images.get(&model.api) {
				return implementation(model, context, options).await;
			}
		}
		if let Some(base) = &self.base {
			if base.supports_generate_images() && self.base_implements(model) {
				return base.generate_images(model, context, options).await;
			}
		}
		if let Some(implementation) = get_images_api_provider(&model.api) {
			return (implementation.generate_images)(model, context, options).await;
		}
		image_error_result(
			model,
			&format!(
				"Provider {} has no image implementation for \"{}\"",
				self.provider_id, model.api
			),
			false,
		)
	}
	fn supports_classify(&self) -> bool {
		self.base.as_ref().is_some_and(|base| base.supports_classify())
			|| self
				.extension
				.as_ref()
				.and_then(|extension| extension.classifiers.as_ref())
				.is_some_and(|classifiers| !classifiers.is_empty())
			|| self.holds("classifier")
	}
	async fn classify(
		&self,
		model: &Model,
		context: &ClassifierContext,
		options: Option<&ClassifierOptions>,
	) -> ClassifierResult {
		if let Some(classifiers) = self
			.extension
			.as_ref()
			.and_then(|extension| extension.classifiers.as_ref())
		{
			if let Some(implementation) = classifiers.get(&model.api) {
				return implementation(model, context, options).await;
			}
		}
		if let Some(base) = &self.base {
			if base.supports_classify() && self.base_implements(model) {
				return base.classify(model, context, options).await;
			}
		}
		if let Some(implementation) = get_classifier_api_provider(&model.api) {
			return (implementation.classify)(model, context, options).await;
		}
		classifier_error_result(
			model,
			&format!(
				"Provider {} has no classifier implementation for \"{}\"",
				self.provider_id, model.api
			),
			false,
		)
	}
}

pub fn compose_model_provider(
	provider_id: &str,
	base: Option<Arc<dyn Provider>>,
	model_config: &ModelConfig,
	extension: Option<&ProviderConfigInput>,
) -> Result<Arc<dyn Provider>, String> {
	let config_value = model_config.get_provider(provider_id).cloned();
	let config = config_value.as_ref();
	let base_models = get_all_provider_models(base.as_ref());
	let models = apply_models_json(provider_id, &base_models, config, extension)?;
	let _ = apply_extension(provider_id, &models, extension)?;

	let api_key = compose_api_key_auth(provider_id, base.as_ref(), config, extension);
	let oauth = compose_oauth_auth(provider_id, base.as_ref(), config, extension);
	if api_key.is_none() && oauth.is_none() {
		return Err(format!("Provider {provider_id}: no authentication method configured."));
	}
	let name = extension
		.and_then(|extension| extension.name.clone())
		.or_else(|| object_str(config, "name").map(str::to_string))
		.or_else(|| base.as_ref().map(|base| base.name().to_string()))
		.or_else(|| {
			extension
				.and_then(|extension| extension.oauth.as_ref())
				.map(|oauth| oauth.name().to_string())
		})
		.unwrap_or_else(|| provider_id.to_string());
	let base_url = extension
		.and_then(|extension| extension.base_url.clone())
		.or_else(|| object_str(config, "baseUrl").map(str::to_string))
		.or_else(|| base.as_ref().and_then(|base| base.base_url().map(str::to_string)));
	let provider = ComposedProvider {
		provider_id: provider_id.to_string(),
		base,
		config: config_value.clone(),
		extension: extension.cloned(),
		refreshed_extension_models: Arc::new(Mutex::new(None)),
		extension_oauth_credential: Arc::new(Mutex::new(None)),
		name,
		base_url,
		auth: ProviderAuth { api_key, oauth },
	};
	// Validate eager model construction.
	provider.get_all_models_inner()?;
	Ok(Arc::new(provider))
}
