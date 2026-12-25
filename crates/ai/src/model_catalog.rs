//! Port of `packages/ai/src/model-catalog.ts` and the generated provider catalogs.
//!
//! The catalog data is the same JSON the reference ships (`packages/ai/src/providers/data`),
//! embedded verbatim and flattened at first use, so model data is never hand-edited.

#![allow(
	clippy::while_let_loop,
	clippy::explicit_counter_loop,
	clippy::never_loop,
	clippy::needless_return
)]

use std::sync::OnceLock;

use indexmap::IndexMap;
use serde_json::Value;

use crate::types::Model;

/// Provider catalog JSON shipped by the reference repository.
pub const MODEL_DATA: &[(&str, &str)] = &[
	("amazon-bedrock", include_str!("../data/models/amazon-bedrock.json")),
	("ant-ling", include_str!("../data/models/ant-ling.json")),
	("anthropic", include_str!("../data/models/anthropic.json")),
	("azure", include_str!("../data/models/azure.json")),
	("baseten", include_str!("../data/models/baseten.json")),
	("cerebras", include_str!("../data/models/cerebras.json")),
	(
		"cloudflare-ai-gateway",
		include_str!("../data/models/cloudflare-ai-gateway.json"),
	),
	(
		"cloudflare-workers-ai",
		include_str!("../data/models/cloudflare-workers-ai.json"),
	),
	("deepseek", include_str!("../data/models/deepseek.json")),
	("fireworks", include_str!("../data/models/fireworks.json")),
	("github-copilot", include_str!("../data/models/github-copilot.json")),
	("google-ai-ultra", include_str!("../data/models/google-ai-ultra.json")),
	("google-vertex", include_str!("../data/models/google-vertex.json")),
	("google", include_str!("../data/models/google.json")),
	("groq", include_str!("../data/models/groq.json")),
	("huggingface", include_str!("../data/models/huggingface.json")),
	("kimi-coding", include_str!("../data/models/kimi-coding.json")),
	("meta", include_str!("../data/models/meta.json")),
	("minimax-cn", include_str!("../data/models/minimax-cn.json")),
	("minimax", include_str!("../data/models/minimax.json")),
	("mistral", include_str!("../data/models/mistral.json")),
	("moonshotai-cn", include_str!("../data/models/moonshotai-cn.json")),
	("moonshotai", include_str!("../data/models/moonshotai.json")),
	("nvidia", include_str!("../data/models/nvidia.json")),
	("openai-codex", include_str!("../data/models/openai-codex.json")),
	("openai", include_str!("../data/models/openai.json")),
	("opencode-go", include_str!("../data/models/opencode-go.json")),
	("opencode", include_str!("../data/models/opencode.json")),
	("openrouter", include_str!("../data/models/openrouter.json")),
	(
		"qwen-token-plan-cn",
		include_str!("../data/models/qwen-token-plan-cn.json"),
	),
	(
		"qwen-token-plan-individual-cn",
		include_str!("../data/models/qwen-token-plan-individual-cn.json"),
	),
	(
		"qwen-token-plan-individual",
		include_str!("../data/models/qwen-token-plan-individual.json"),
	),
	("qwen-token-plan", include_str!("../data/models/qwen-token-plan.json")),
	("radius", include_str!("../data/models/radius.json")),
	("together", include_str!("../data/models/together.json")),
	("typesafe", include_str!("../data/models/typesafe.json")),
	(
		"vercel-ai-gateway",
		include_str!("../data/models/vercel-ai-gateway.json"),
	),
	("xai", include_str!("../data/models/xai.json")),
	(
		"xiaomi-token-plan-ams",
		include_str!("../data/models/xiaomi-token-plan-ams.json"),
	),
	(
		"xiaomi-token-plan-cn",
		include_str!("../data/models/xiaomi-token-plan-cn.json"),
	),
	(
		"xiaomi-token-plan-sgp",
		include_str!("../data/models/xiaomi-token-plan-sgp.json"),
	),
	("xiaomi", include_str!("../data/models/xiaomi.json")),
	("zai-coding-cn", include_str!("../data/models/zai-coding-cn.json")),
	("zai", include_str!("../data/models/zai.json")),
];

/// One provider's models grouped by API and key (`chat:<id>`, `image:<id>`, `classifier:<id>`).
pub type ModelGroups = IndexMap<String, IndexMap<String, Model>>;

/// All built-in models, grouped by provider and model id.
#[derive(Debug, Default)]
pub struct ModelCatalog {
	/// Chat models keyed by provider then model id.
	pub chat: IndexMap<String, IndexMap<String, Model>>,
	/// Image models keyed by provider then model id.
	pub image: IndexMap<String, IndexMap<String, Model>>,
	/// Classifier models keyed by provider then model id.
	pub classifier: IndexMap<String, IndexMap<String, Model>>,
}

fn flatten(groups: &ModelGroups, model_type: &str) -> IndexMap<String, Model> {
	let mut result = IndexMap::new();
	for models in groups.values() {
		for model in models.values() {
			let is_type = model.model_type.as_deref().unwrap_or("chat") == model_type;
			if is_type {
				result.insert(model.id.clone(), model.clone());
			}
		}
	}
	result
}

fn parse_provider(name: &str, json: &str) -> ModelGroups {
	let raw: IndexMap<String, IndexMap<String, Value>> =
		serde_json::from_str(json).unwrap_or_else(|error| panic!("invalid catalog JSON for {name}: {error}"));
	let mut groups = ModelGroups::new();
	for (api, entries) in raw {
		let mut models = IndexMap::new();
		for (key, value) in entries {
			let model: Model =
				serde_json::from_value(value).unwrap_or_else(|error| panic!("invalid model {key} for {name}: {error}"));
			models.insert(key, model);
		}
		groups.insert(api, models);
	}
	groups
}

/// The built-in catalog, parsed once.
pub fn builtin_catalog() -> &'static ModelCatalog {
	static CATALOG: OnceLock<ModelCatalog> = OnceLock::new();
	CATALOG.get_or_init(|| {
		let mut catalog = ModelCatalog::default();
		for (name, json) in MODEL_DATA {
			let groups = parse_provider(name, json);
			let chat = flatten(&groups, "chat");
			if !chat.is_empty() {
				catalog.chat.insert((*name).to_string(), chat);
			}
			let image = flatten(&groups, "image");
			if !image.is_empty() {
				catalog.image.insert((*name).to_string(), image);
			}
			let classifier = flatten(&groups, "classifier");
			if !classifier.is_empty() {
				catalog.classifier.insert((*name).to_string(), classifier);
			}
		}
		catalog
	})
}

/// Providers present in the generated catalog.
pub fn get_builtin_providers() -> Vec<&'static str> {
	MODEL_DATA.iter().map(|(name, _)| *name).collect()
}

pub fn get_builtin_model(provider: &str, model_id: &str) -> Option<&'static Model> {
	builtin_catalog().chat.get(provider)?.get(model_id)
}

pub fn get_builtin_image_model(provider: &str, model_id: &str) -> Option<&'static Model> {
	builtin_catalog().image.get(provider)?.get(model_id)
}

pub fn get_builtin_classifier_model(provider: &str, model_id: &str) -> Option<&'static Model> {
	builtin_catalog().classifier.get(provider)?.get(model_id)
}

pub fn get_builtin_models(provider: &str) -> Vec<&'static Model> {
	builtin_catalog()
		.chat
		.get(provider)
		.map(|models| models.values().collect())
		.unwrap_or_default()
}

pub fn get_builtin_image_models(provider: &str) -> Vec<&'static Model> {
	builtin_catalog()
		.image
		.get(provider)
		.map(|models| models.values().collect())
		.unwrap_or_default()
}

pub fn get_builtin_classifier_models(provider: &str) -> Vec<&'static Model> {
	builtin_catalog()
		.classifier
		.get(provider)
		.map(|models| models.values().collect())
		.unwrap_or_default()
}

/// Every built-in model of every type for one provider.
pub fn get_all_builtin_models(provider: &str) -> Vec<&'static Model> {
	let mut models = get_builtin_models(provider);
	models.extend(get_builtin_image_models(provider));
	models.extend(get_builtin_classifier_models(provider));
	models
}
