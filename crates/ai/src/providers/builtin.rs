//! Built-in provider registry, porting `packages/ai/src/providers/all.ts` and the provider
//! factories under `packages/ai/src/providers/*.ts`.

#![allow(
	clippy::collapsible_if,
	clippy::type_complexity,
	clippy::extend_with_drain,
	clippy::large_enum_variant,
	clippy::manual_map,
	clippy::unnecessary_filter_map
)]

use std::collections::{BTreeMap, HashSet};
use std::sync::Arc;

use crate::api::anthropic_messages::{AnthropicOptions, stream as anthropic_stream, stream_simple as anthropic_simple};
use crate::api::azure_openai_responses::{
	AzureOpenAIResponsesOptions, resolve_azure_base_url, stream as azure_stream, stream_simple as azure_simple,
};
use crate::api::bedrock_converse_stream::{BedrockOptions, stream as bedrock_stream, stream_simple as bedrock_simple};
use crate::api::google_generative_ai::{GoogleOptions, stream as google_stream, stream_simple as google_simple};
use crate::api::google_interactions::{
	GoogleInteractionsOptions, stream as interactions_stream, stream_simple as interactions_simple,
};
use crate::api::google_vertex::{GoogleVertexOptions, stream as vertex_stream, stream_simple as vertex_simple};
use crate::api::mistral_conversations::{MistralOptions, stream as mistral_stream, stream_simple as mistral_simple};
use crate::api::openai_codex_responses::{
	OpenAICodexResponsesOptions, stream as codex_stream, stream_simple as codex_simple,
};
use crate::api::openai_completions::{
	OpenAICompletionsOptions, stream as completions_stream, stream_simple as completions_simple,
};
use crate::api::openai_responses::{
	OpenAIResponsesOptions, stream as responses_stream, stream_simple as responses_simple,
};
use crate::api::pi_messages::{PiMessagesOptions, stream as pi_messages_stream, stream_simple as pi_messages_simple};
use crate::auth::types::{Credential, ProviderAuth};
use crate::model_catalog::get_all_builtin_models;
use crate::models::{
	CreateProviderOptions, Models, Provider, ProviderApi, create_provider, get_model_type, is_model_type,
	provider_streams,
};
use crate::providers::auth::auth_for;
use crate::providers::cloudflare_stream::resolve_cloudflare_model;
use crate::providers::opencode_headers::with_open_code_session_header;
use crate::types::{
	ClassifierContext, ClassifierOptions, ClassifierResult, ImagesContext, ImagesOptions, SimpleStreamOptions,
	StreamOptions, TranscriptContext,
};
use indexmap::IndexMap;

/// APIs this build implements directly.
pub const SUPPORTED_APIS: [&str; 11] = [
	"anthropic-messages",
	"openai-completions",
	"openai-responses",
	"azure-openai-responses",
	"openai-codex-responses",
	"bedrock-converse-stream",
	"google-generative-ai",
	"google-vertex",
	"google-interactions",
	"mistral-conversations",
	"pi-messages",
];

const BUILTIN_PROVIDER_IDS: [&str; 43] = [
	"amazon-bedrock",
	"ant-ling",
	"anthropic",
	"azure",
	"baseten",
	"cerebras",
	"cloudflare-ai-gateway",
	"cloudflare-workers-ai",
	"deepseek",
	"fireworks",
	"github-copilot",
	"google",
	"google-vertex",
	"groq",
	"huggingface",
	"kimi-coding",
	"meta",
	"minimax",
	"minimax-cn",
	"mistral",
	"moonshotai",
	"moonshotai-cn",
	"nvidia",
	"openai",
	"openai-codex",
	"opencode",
	"opencode-go",
	"openrouter",
	"qwen-token-plan",
	"qwen-token-plan-cn",
	"qwen-token-plan-individual",
	"qwen-token-plan-individual-cn",
	"radius",
	"together",
	"typesafe",
	"vercel-ai-gateway",
	"xai",
	"xiaomi",
	"xiaomi-token-plan-ams",
	"xiaomi-token-plan-cn",
	"xiaomi-token-plan-sgp",
	"zai",
	"zai-coding-cn",
];

fn provider_name(provider_id: &str) -> &'static str {
	match provider_id {
		"amazon-bedrock" => "Amazon Bedrock",
		"ant-ling" => "Ant Ling",
		"anthropic" => "Anthropic",
		"azure" => "Azure",
		"baseten" => "Baseten",
		"cerebras" => "Cerebras",
		"cloudflare-ai-gateway" => "Cloudflare AI Gateway",
		"cloudflare-workers-ai" => "Cloudflare Workers AI",
		"deepseek" => "DeepSeek",
		"fireworks" => "Fireworks",
		"github-copilot" => "GitHub Copilot",
		"google" => "Google",
		"google-ai-ultra" => "Google AI Ultra plan",
		"google-vertex" => "Google Vertex AI",
		"groq" => "Groq",
		"huggingface" => "Hugging Face",
		"kimi-coding" => "Kimi For Coding",
		"meta" => "Meta",
		"minimax" => "MiniMax",
		"minimax-cn" => "MiniMax CN",
		"mistral" => "Mistral",
		"moonshotai" => "Moonshot AI",
		"moonshotai-cn" => "Moonshot AI CN",
		"nvidia" => "NVIDIA",
		"openai" => "OpenAI",
		"openai-codex" => "OpenAI Codex",
		"opencode" => "OpenCode Zen",
		"opencode-go" => "OpenCode Go",
		"openrouter" => "OpenRouter",
		"qwen-token-plan" => "Qwen Token Plan Team",
		"qwen-token-plan-cn" => "Qwen Token Plan Team CN",
		"qwen-token-plan-individual" => "Qwen Token Plan Individual",
		"qwen-token-plan-individual-cn" => "Qwen Token Plan Individual CN",
		"radius" => "Radius",
		"together" => "Together",
		"typesafe" => "TypeSafe",
		"vercel-ai-gateway" => "Vercel AI Gateway",
		"xai" => "xAI",
		"xiaomi" => "Xiaomi",
		"xiaomi-token-plan-ams" => "Xiaomi Token Plan AMS",
		"xiaomi-token-plan-cn" => "Xiaomi Token Plan CN",
		"xiaomi-token-plan-sgp" => "Xiaomi Token Plan SGP",
		"zai" => "Z.AI",
		"zai-coding-cn" => "Z.AI Coding CN",
		_ => "",
	}
}

fn provider_base_url(provider_id: &str) -> Option<&'static str> {
	match provider_id {
		"ant-ling" => Some("https://api.ant-ling.com/v1"),
		"anthropic" => Some("https://api.anthropic.com"),
		"baseten" => Some("https://inference.baseten.co/v1"),
		"cerebras" => Some("https://api.cerebras.ai/v1"),
		"deepseek" => Some("https://api.deepseek.com"),
		"fireworks" => Some("https://api.fireworks.ai/inference"),
		"github-copilot" => Some("https://api.individual.githubcopilot.com"),
		"google" => Some("https://generativelanguage.googleapis.com/v1beta"),
		"google-ai-ultra" => Some("https://generativelanguage.googleapis.com/v1beta"),
		"groq" => Some("https://api.groq.com/openai/v1"),
		"huggingface" => Some("https://router.huggingface.co/v1"),
		"kimi-coding" => Some("https://api.kimi.com/coding/v1"),
		"meta" => Some("https://api.meta.ai/v1"),
		"minimax" => Some("https://api.minimax.io/anthropic"),
		"minimax-cn" => Some("https://api.minimaxi.com/anthropic"),
		"mistral" => Some("https://api.mistral.ai"),
		"moonshotai" => Some("https://api.moonshot.ai/v1"),
		"moonshotai-cn" => Some("https://api.moonshot.cn/v1"),
		"nvidia" => Some("https://integrate.api.nvidia.com/v1"),
		"openai" => Some("https://api.openai.com/v1"),
		"openai-codex" => Some("https://chatgpt.com/backend-api"),
		"openrouter" => Some("https://openrouter.ai/api/v1"),
		"qwen-token-plan" | "qwen-token-plan-individual" => {
			Some("https://token-plan.maas.qwencloudapi.com/compatible-mode/v1")
		}
		"qwen-token-plan-cn" | "qwen-token-plan-individual-cn" => {
			Some("https://token-plan.maas.qianwenaiapi.com/compatible-mode/v1")
		}
		"together" => Some("https://api.together.ai/v1"),
		"vercel-ai-gateway" => Some("https://ai-gateway.vercel.sh"),
		"xai" => Some("https://api.x.ai/v1"),
		"xiaomi" => Some("https://api.xiaomimimo.com/v1"),
		"xiaomi-token-plan-ams" => Some("https://token-plan-ams.xiaomimimo.com/v1"),
		"xiaomi-token-plan-cn" => Some("https://token-plan-cn.xiaomimimo.com/v1"),
		"xiaomi-token-plan-sgp" => Some("https://token-plan-sgp.xiaomimimo.com/v1"),
		"zai" => Some("https://api.z.ai/api/coding/paas/v4"),
		"zai-coding-cn" => Some("https://open.bigmodel.cn/api/coding/paas/v4"),
		_ => None,
	}
}

fn chat_apis_for(provider_id: &str) -> &'static [&'static str] {
	match provider_id {
		"amazon-bedrock" => &["bedrock-converse-stream"],
		"ant-ling"
		| "baseten"
		| "cerebras"
		| "cloudflare-workers-ai"
		| "deepseek"
		| "groq"
		| "huggingface"
		| "kimi-coding"
		| "moonshotai"
		| "moonshotai-cn"
		| "nvidia"
		| "qwen-token-plan"
		| "qwen-token-plan-cn"
		| "qwen-token-plan-individual"
		| "qwen-token-plan-individual-cn"
		| "together"
		| "xiaomi"
		| "xiaomi-token-plan-ams"
		| "xiaomi-token-plan-cn"
		| "xiaomi-token-plan-sgp"
		| "zai"
		| "zai-coding-cn" => &["openai-completions"],
		"anthropic" | "minimax" | "minimax-cn" | "vercel-ai-gateway" => &["anthropic-messages"],
		"azure" => &["azure-openai-responses", "openai-completions"],
		"cloudflare-ai-gateway" => &["anthropic-messages", "openai-completions", "openai-responses"],
		"fireworks" | "openrouter" => &["anthropic-messages", "openai-completions"],
		"github-copilot" => &["anthropic-messages", "openai-completions", "openai-responses"],
		"google" => &["google-generative-ai"],
		"google-ai-ultra" => &["google-interactions"],
		"google-vertex" => &["google-vertex"],
		"meta" | "openai" | "xai" => &["openai-responses"],
		"mistral" => &["mistral-conversations"],
		"openai-codex" => &["openai-codex-responses"],
		"opencode" | "opencode-go" => &[
			"anthropic-messages",
			"google-generative-ai",
			"openai-completions",
			"openai-responses",
		],
		"radius" => &["pi-messages"],
		"typesafe" => &[],
		_ => &[],
	}
}

/// Stream contract for one built-in API implementation.
pub(crate) fn api_streams(api: &str) -> Option<crate::types::ProviderStreams> {
	let streams = match api {
		"anthropic-messages" => provider_streams(
			|model, context, options| {
				anthropic_stream(
					model,
					context,
					Some(AnthropicOptions {
						stream: options,
						..AnthropicOptions::default()
					}),
				)
			},
			|model, context, options| anthropic_simple(model, context, Some(options)),
		),
		"openai-completions" => provider_streams(
			|model, context, options| {
				completions_stream(
					model,
					context,
					Some(OpenAICompletionsOptions {
						stream: options,
						..OpenAICompletionsOptions::default()
					}),
				)
			},
			|model, context, options| completions_simple(model, context, Some(options)),
		),
		"openai-responses" => provider_streams(
			|model, context, options| {
				responses_stream(
					model,
					context,
					Some(OpenAIResponsesOptions {
						stream: options,
						..OpenAIResponsesOptions::default()
					}),
				)
			},
			|model, context, options| responses_simple(model, context, Some(options)),
		),
		"azure-openai-responses" => provider_streams(
			|model, context, options| {
				let azure_options = AzureOpenAIResponsesOptions {
					stream: options,
					azure_api_version: None,
					azure_resource_name: None,
					azure_base_url: None,
					azure_deployment_name: None,
					..AzureOpenAIResponsesOptions::default()
				};
				azure_stream(model, context, Some(azure_options))
			},
			|model, context, options| azure_simple(model, context, Some(options)),
		),
		"openai-codex-responses" => provider_streams(
			|model, context, options| {
				codex_stream(
					model,
					context,
					Some(OpenAICodexResponsesOptions {
						stream: options,
						..OpenAICodexResponsesOptions::default()
					}),
				)
			},
			|model, context, options| codex_simple(model, context, Some(options)),
		),
		"bedrock-converse-stream" => provider_streams(
			|model, context, options| {
				bedrock_stream(
					model,
					context,
					Some(BedrockOptions {
						stream: options,
						..BedrockOptions::default()
					}),
				)
			},
			|model, context, options| bedrock_simple(model, context, Some(options)),
		),
		"google-generative-ai" => provider_streams(
			|model, context, options| {
				google_stream(
					model,
					context,
					Some(GoogleOptions {
						stream: options,
						..GoogleOptions::default()
					}),
				)
			},
			|model, context, options| google_simple(model, context, Some(options)),
		),
		"google-vertex" => provider_streams(
			|model, context, options| {
				vertex_stream(
					model,
					context,
					Some(GoogleVertexOptions {
						stream: options,
						..GoogleVertexOptions::default()
					}),
				)
			},
			|model, context, options| vertex_simple(model, context, Some(options)),
		),
		"google-interactions" => provider_streams(
			|model, context, options| {
				interactions_stream(model, context, Some(GoogleInteractionsOptions::from_stream(options)))
			},
			|model, context, options| interactions_simple(model, context, Some(options)),
		),
		"mistral-conversations" => provider_streams(
			|model, context, options| {
				mistral_stream(
					model,
					context,
					Some(MistralOptions {
						stream: options,
						..MistralOptions::default()
					}),
				)
			},
			|model, context, options| mistral_simple(model, context, Some(options)),
		),
		"pi-messages" => provider_streams(
			|model, context, options| {
				pi_messages_stream(
					model,
					context,
					Some(PiMessagesOptions {
						stream: options,
						..PiMessagesOptions::default()
					}),
				)
			},
			|model, context, options| pi_messages_simple(model, context, Some(options)),
		),
		_ => return None,
	};
	Some(streams)
}

fn wrap_cloudflare_streams(streams: crate::types::ProviderStreams) -> crate::types::ProviderStreams {
	let orig_stream = streams.stream.clone();
	let orig_simple = streams.stream_simple.clone();
	crate::types::ProviderStreams {
		stream: Arc::new(move |model, context, options| {
			let env = options.env.clone();
			let resolved = resolve_cloudflare_model(model, env.as_ref());
			orig_stream(&resolved, context, options)
		}),
		stream_simple: Arc::new(move |model, context, options| {
			let env = options.stream.env.clone();
			let resolved = resolve_cloudflare_model(model, env.as_ref());
			orig_simple(&resolved, context, options)
		}),
		fetch_deferred: streams.fetch_deferred.clone(),
		cancel_deferred: streams.cancel_deferred.clone(),
	}
}

fn wrap_opencode_streams(streams: crate::types::ProviderStreams) -> crate::types::ProviderStreams {
	let orig_stream = streams.stream.clone();
	let orig_simple = streams.stream_simple.clone();
	crate::types::ProviderStreams {
		stream: Arc::new(move |model, context, options| {
			let options = with_open_code_session_header(Some(options)).unwrap_or_default();
			orig_stream(model, context, options)
		}),
		stream_simple: Arc::new(move |model, context, options| {
			let options = crate::providers::opencode_headers::with_session_header(Some(options)).unwrap_or_default();
			orig_simple(model, context, options)
		}),
		fetch_deferred: streams.fetch_deferred.clone(),
		cancel_deferred: streams.cancel_deferred.clone(),
	}
}

fn resolve_azure_completions_model(
	model: &crate::types::Model,
	options: &StreamOptions,
) -> Result<crate::types::Model, String> {
	let azure_options = AzureOpenAIResponsesOptions {
		stream: options.clone(),
		azure_api_version: options.azure_api_version.clone(),
		azure_resource_name: options.azure_resource_name.clone(),
		azure_base_url: options.azure_base_url.clone(),
		azure_deployment_name: options.azure_deployment_name.clone(),
		..AzureOpenAIResponsesOptions::default()
	};
	let base_url = resolve_azure_base_url(model, &azure_options)?;
	let mut resolved = model.clone();
	resolved.base_url = base_url;
	Ok(resolved)
}

fn wrap_azure_completions_streams(streams: crate::types::ProviderStreams) -> crate::types::ProviderStreams {
	let orig_stream = streams.stream.clone();
	let orig_simple = streams.stream_simple.clone();
	crate::types::ProviderStreams {
		stream: Arc::new(
			move |model, context, options| match resolve_azure_completions_model(model, &options) {
				Ok(resolved) => orig_stream(&resolved, context, options),
				Err(error) => crate::models::error_stream(model, error),
			},
		),
		stream_simple: Arc::new(move |model, context, options| {
			match resolve_azure_completions_model(model, &options.stream) {
				Ok(resolved) => orig_simple(&resolved, context, options),
				Err(error) => crate::models::error_stream(model, error),
			}
		}),
		fetch_deferred: streams.fetch_deferred.clone(),
		cancel_deferred: streams.cancel_deferred.clone(),
	}
}

fn classifier_for_api(api: &str) -> Option<crate::types::ProviderClassifierFunction> {
	let function: crate::types::ProviderClassifierFunction = match api {
		"typesafe-system-one" => Arc::new(|model, context, options| {
			Box::pin(crate::api::typesafe_system_one::classify(model, context, options))
		}),
		"cloudflare-workers-ai-system-one" => Arc::new(|model, context, options| {
			Box::pin(crate::api::cloudflare_workers_ai_system_one::classify(
				model, context, options,
			))
		}),
		"openai-decisions" => Arc::new(|model, context, options| {
			Box::pin(crate::api::openai_decisions::classify(model, context, options))
		}),
		"pi-decision" => {
			Arc::new(|model, context, options| Box::pin(crate::api::pi_decision::classify(model, context, options)))
		}
		_ => return None,
	};
	Some(function)
}

fn wrap_cloudflare_classifier(
	inner: crate::types::ProviderClassifierFunction,
) -> crate::types::ProviderClassifierFunction {
	Arc::new(move |model, context, options| {
		let inner = inner.clone();
		let env = options.and_then(|options| options.env.clone());
		let model = model.clone();
		Box::pin(async move {
			let resolved = resolve_cloudflare_model(&model, env.as_ref());
			inner(&resolved, context, options).await
		})
	})
}

fn wrap_copilot_v1_classifier(
	inner: crate::types::ProviderClassifierFunction,
) -> crate::types::ProviderClassifierFunction {
	Arc::new(move |model, context, options| {
		let inner = inner.clone();
		let mut model = model.clone();
		model.base_url = format!("{}/v1", model.base_url.trim_end_matches('/'));
		Box::pin(async move { inner(&model, context, options).await })
	})
}

fn classifier_map_for(provider_id: &str) -> Option<BTreeMap<String, crate::types::ProviderClassifierFunction>> {
	let apis: &[&str] = match provider_id {
		"baseten" | "opencode" | "opencode-go" | "openrouter" | "typesafe" | "vercel-ai-gateway" => {
			&["typesafe-system-one"]
		}
		"cloudflare-workers-ai" => &["cloudflare-workers-ai-system-one"],
		"github-copilot" => &["openai-decisions", "typesafe-system-one"],
		"openai" => &["openai-decisions"],
		"radius" => &["pi-decision"],
		_ => return None,
	};
	let mut map = BTreeMap::new();
	for api in apis {
		let Some(mut function) = classifier_for_api(api) else {
			continue;
		};
		if provider_id == "cloudflare-workers-ai" {
			function = wrap_cloudflare_classifier(function);
		}
		if provider_id == "github-copilot" {
			function = wrap_copilot_v1_classifier(function);
		}
		map.insert((*api).to_string(), function);
	}
	if map.is_empty() { None } else { Some(map) }
}

fn image_for_api(api: &str) -> Option<crate::types::ProviderImagesFunction> {
	let function: crate::types::ProviderImagesFunction = match api {
		"openrouter-chat-images" => Arc::new(|model, context, options| {
			Box::pin(crate::api::openrouter_chat_images::generate_images(
				model, context, options,
			))
		}),
		"openrouter-images" => Arc::new(|model, context, options| {
			Box::pin(crate::api::openrouter_images::generate_images(model, context, options))
		}),
		"pi-image" => {
			Arc::new(|model, context, options| Box::pin(crate::api::pi_image::generate_images(model, context, options)))
		}
		_ => return None,
	};
	Some(function)
}

fn image_map_for(provider_id: &str) -> Option<BTreeMap<String, crate::types::ProviderImagesFunction>> {
	let apis: &[&str] = match provider_id {
		"openrouter" => &["openrouter-chat-images", "openrouter-images"],
		"radius" => &["pi-image"],
		_ => return None,
	};
	let mut map = BTreeMap::new();
	for api in apis {
		if let Some(function) = image_for_api(api) {
			map.insert((*api).to_string(), function);
		}
	}
	if map.is_empty() { None } else { Some(map) }
}

fn oauth_model_ids(credential: Option<&Credential>, key: &str) -> Option<HashSet<String>> {
	let Some(Credential::OAuth(credential)) = credential else {
		return None;
	};
	let values = credential.extra.get(key)?.as_array()?;
	let mut ids = HashSet::new();
	for value in values {
		ids.insert(value.as_str()?.to_string());
	}
	Some(ids)
}

fn copilot_filter_models(
	models: Vec<crate::types::Model>,
	credential: Option<&Credential>,
) -> Vec<crate::types::Model> {
	match oauth_model_ids(credential, "availableModelIds") {
		Some(available) => models
			.into_iter()
			.filter(|model| available.contains(&model.id))
			.collect(),
		None => models,
	}
}

fn copilot_filter_all_models(
	models: Vec<crate::types::Model>,
	credential: Option<&Credential>,
) -> Vec<crate::types::Model> {
	let chat = oauth_model_ids(credential, "availableModelIds");
	let classifiers = oauth_model_ids(credential, "availableClassifierModelIds");
	models
		.into_iter()
		.filter(|model| {
			let available = if is_model_type(model, "classifier") {
				&classifiers
			} else {
				&chat
			};
			available.as_ref().map(|ids| ids.contains(&model.id)).unwrap_or(true)
		})
		.collect()
}

fn openai_filter_all_models(
	models: Vec<crate::types::Model>,
	credential: Option<&Credential>,
) -> Vec<crate::types::Model> {
	if matches!(credential, Some(Credential::OAuth(_))) {
		models
			.into_iter()
			.filter(|model| get_model_type(model) != "classifier")
			.collect()
	} else {
		models
	}
}

fn provider_options(provider_id: &str) -> CreateProviderOptions {
	let models = get_all_builtin_models(provider_id)
		.into_iter()
		.cloned()
		.collect::<Vec<_>>();
	let auth: ProviderAuth = auth_for(provider_id);
	let apis = chat_apis_for(provider_id);
	let mut api = IndexMap::new();
	for api_name in apis {
		let Some(mut streams) = api_streams(api_name) else {
			continue;
		};
		if matches!(provider_id, "cloudflare-ai-gateway" | "cloudflare-workers-ai") {
			streams = wrap_cloudflare_streams(streams);
		}
		if matches!(provider_id, "opencode" | "opencode-go") {
			streams = wrap_opencode_streams(streams);
		}
		if provider_id == "azure" && *api_name == "openai-completions" {
			streams = wrap_azure_completions_streams(streams);
		}
		api.insert((*api_name).to_string(), streams);
	}
	let api = if api.is_empty() {
		None
	} else {
		Some(ProviderApi::ByApi(api))
	};
	let images = image_map_for(provider_id);
	let classifiers = classifier_map_for(provider_id);
	let filter_models: Option<
		Arc<dyn Fn(Vec<crate::types::Model>, Option<&Credential>) -> Vec<crate::types::Model> + Send + Sync>,
	> = if provider_id == "github-copilot" {
		Some(Arc::new(copilot_filter_models))
	} else {
		None
	};
	let filter_all_models: Option<
		Arc<dyn Fn(Vec<crate::types::Model>, Option<&Credential>) -> Vec<crate::types::Model> + Send + Sync>,
	> = match provider_id {
		"github-copilot" => Some(Arc::new(copilot_filter_all_models)),
		"openai" => Some(Arc::new(openai_filter_all_models)),
		_ => None,
	};
	CreateProviderOptions {
		id: provider_id.to_string(),
		name: Some(provider_name(provider_id).to_string()),
		base_url: provider_base_url(provider_id).map(str::to_string),
		headers: None,
		auth,
		models,
		api,
		images,
		classifiers,
		get_default_model_id: None,
		filter_models,
		filter_all_models,
		fetch_models: None,
	}
}

/// Construct one built-in provider from its factory specification.
pub(crate) fn create_provider_from_spec(provider_id: &str) -> Arc<dyn Provider> {
	create_provider(provider_options(provider_id)).expect("built-in provider specification")
}

/// Whether the provider id is one of the built-in provider list (excluding google-ai-ultra).
pub fn is_builtin_provider(provider_id: &str) -> bool {
	BUILTIN_PROVIDER_IDS.contains(&provider_id)
}

/// All built-in providers in reference order, except `google-ai-ultra`.
pub fn builtin_providers() -> Vec<Arc<dyn Provider>> {
	BUILTIN_PROVIDER_IDS
		.iter()
		.map(|provider_id| {
			if *provider_id == "radius" {
				crate::providers::radius::radius_provider()
			} else {
				create_provider_from_spec(provider_id)
			}
		})
		.collect()
}

/// A `Models` registry with every built-in provider registered.
pub fn create_builtin_models() -> Models {
	let mut models = Models::new();
	for provider in builtin_providers() {
		models.set_provider(provider);
	}
	models
}

// Keep type markers used by provider-factory modules in this build.
#[allow(dead_code)]
fn _markers(
	_: Option<&TranscriptContext>,
	_: Option<&ClassifierContext>,
	_: Option<&ClassifierOptions>,
	_: Option<&ClassifierResult>,
	_: Option<&ImagesContext>,
	_: Option<&ImagesOptions>,
	_: Option<&SimpleStreamOptions>,
) {
}
