//! Ports of preferred providers, cloudflare stream, openrouter cost/user models,
//! radius config, and model metadata helpers (loopback HTTP only).

mod support;

use std::collections::BTreeMap;

use rusty_ai::api::cloudflare_ai_binding::CLOUDFLARE_GATEWAY_BINDING_AUTH_SENTINEL;
use rusty_ai::auth::types::{ApiKeyCredential, Credential};
use rusty_ai::model_catalog::get_builtin_classifier_models;
use rusty_ai::model_schema::ModelCost;
use rusty_ai::model_schema::ModelInputModality;
use rusty_ai::models::get_model_type;
use rusty_ai::providers::cloudflare_stream::resolve_cloudflare_model;
use rusty_ai::providers::model_data_generated_at::get_builtin_model_data_generated_at;
use rusty_ai::providers::openrouter_api::{OpenRouterPricing, open_router_cost, open_router_image_cost};
use rusty_ai::providers::openrouter_user_models::{PersonalizeContext, personalize_openrouter_catalog};
use rusty_ai::providers::preferred::{PREFERRED_PROVIDER_IDS, compare_providers, is_preferred_provider};
use rusty_ai::types::{Model, Usage, UsageCost};
use rusty_ai::utils::openrouter::{
	OpenRouterCostDetails, OpenRouterUsageAccounting, apply_open_router_reported_cost, is_openrouter_model,
};
use support::{MockResponse, start_mock_server};

#[test]
fn preferred_provider_order() {
	assert_eq!(PREFERRED_PROVIDER_IDS, ["radius", "openrouter"]);
	assert!(is_preferred_provider("radius"));
	assert!(is_preferred_provider("openrouter"));
	assert!(!is_preferred_provider("anthropic"));
	let mut providers = vec!["zai", "openrouter", "anthropic", "radius", "google"];
	providers.sort_by(|left, right| {
		compare_providers(
			(
				left,
				match *left {
					"zai" => "Z.AI",
					"openrouter" => "OpenRouter",
					"anthropic" => "Anthropic",
					"radius" => "Radius",
					_ => "Google",
				},
			),
			(
				right,
				match *right {
					"zai" => "Z.AI",
					"openrouter" => "OpenRouter",
					"anthropic" => "Anthropic",
					"radius" => "Radius",
					_ => "Google",
				},
			),
		)
	});
	assert_eq!(providers, ["radius", "openrouter", "anthropic", "google", "zai"]);
}

#[test]
fn cloudflare_stream_materializes_placeholders() {
	let model = Model {
		id: String::from("model"),
		name: String::from("model"),
		api: String::from("openai-completions"),
		provider: String::from("cloudflare-ai-gateway"),
		base_url: String::from(
			"https://gateway.ai.cloudflare.com/v1/{CLOUDFLARE_ACCOUNT_ID}/{CLOUDFLARE_GATEWAY_ID}/openai",
		),
		..Model::default()
	};
	let mut env = BTreeMap::new();
	env.insert(String::from("CLOUDFLARE_ACCOUNT_ID"), String::from("account"));
	env.insert(String::from("CLOUDFLARE_GATEWAY_ID"), String::from("gateway"));
	let resolved = resolve_cloudflare_model(&model, Some(&env));
	assert_eq!(
		resolved.base_url,
		"https://gateway.ai.cloudflare.com/v1/account/gateway/openai"
	);
	assert_eq!(resolve_cloudflare_model(&model, None), model);
	assert_eq!(resolve_cloudflare_model(&model, Some(&BTreeMap::new())), model);
	assert_eq!(CLOUDFLARE_GATEWAY_BINDING_AUTH_SENTINEL, "cloudflare-gateway-binding");
}

#[test]
fn openrouter_cost_helpers() {
	let mut usage = Usage {
		input: 1.0,
		output: 1.0,
		cache_read: 0.0,
		cache_write: 0.0,
		total_tokens: 2.0,
		cost: UsageCost {
			input: 0.25,
			output: 0.75,
			..UsageCost::default()
		},
		..Usage::zero()
	};
	usage.cost.total = 1.0;
	apply_open_router_reported_cost(
		&mut usage,
		&OpenRouterUsageAccounting {
			cost: Some(0.0),
			is_byok: Some(false),
			cost_details: Some(OpenRouterCostDetails {
				upstream_inference_cost: Some(0.0),
				upstream_inference_prompt_cost: Some(0.0),
				upstream_inference_completions_cost: Some(0.0),
				server_tool_cost: None,
			}),
		},
	);
	assert_eq!(usage.cost.total, 0.0);
	assert_eq!(usage.cost.total_from_provider, Some(true));

	let mut usage = Usage {
		input: 1.0,
		output: 1.0,
		total_tokens: 2.0,
		cost: UsageCost {
			total: 1.0,
			..UsageCost::default()
		},
		..Usage::zero()
	};
	apply_open_router_reported_cost(
		&mut usage,
		&OpenRouterUsageAccounting {
			cost: Some(0.1),
			is_byok: Some(true),
			cost_details: Some(OpenRouterCostDetails {
				upstream_inference_cost: Some(0.9),
				upstream_inference_prompt_cost: Some(0.6),
				upstream_inference_completions_cost: Some(0.3),
				server_tool_cost: None,
			}),
		},
	);
	assert_eq!(usage.cost.total, 1.0);
	assert_eq!(usage.cost.total_from_provider, Some(true));

	let mut usage = Usage { ..usage.clone() };
	usage.cost.total_from_provider = Some(false);
	apply_open_router_reported_cost(
		&mut usage,
		&OpenRouterUsageAccounting {
			cost: Some(0.1),
			is_byok: Some(true),
			cost_details: Some(OpenRouterCostDetails {
				upstream_inference_cost: None,
				upstream_inference_prompt_cost: Some(0.6),
				upstream_inference_completions_cost: Some(0.3),
				server_tool_cost: None,
			}),
		},
	);
	assert!((usage.cost.total - 1.0).abs() < 1e-12);
	assert_eq!(usage.cost.total_from_provider, Some(true));
	let mut usage = Usage { ..usage.clone() };
	usage.cost.total = 1.0;
	usage.cost.total_from_provider = Some(false);
	apply_open_router_reported_cost(
		&mut usage,
		&OpenRouterUsageAccounting {
			cost: None,
			is_byok: Some(false),
			cost_details: None,
		},
	);
	apply_open_router_reported_cost(
		&mut usage,
		&OpenRouterUsageAccounting {
			cost: Some(0.1),
			is_byok: Some(true),
			cost_details: None,
		},
	);
	assert_eq!(usage.cost.total, 1.0);
	assert_eq!(usage.cost.total_from_provider, Some(false));

	assert!(is_openrouter_model("openrouter", "https://example.com"));
	assert!(is_openrouter_model("openrouter-work", "https://openrouter.ai/api/v1"));
	assert!(!is_openrouter_model("custom", "https://example.com/v1"));

	let pricing: OpenRouterPricing = serde_json::from_value(serde_json::json!({
		"prompt": "0.000003",
		"completion": "0.000002",
		"input_cache_read": "0.000001",
		"input_cache_write": "0.000004",
		"image_output": "0.00001",
		"overrides": [
			{ "min_prompt_tokens": 272000, "prompt": "0.000005", "completion": "0.000003" },
			{ "utc_start": 1, "prompt": "0.9" }
		]
	}))
	.unwrap();
	let cost = open_router_cost(Some(&pricing));
	assert_eq!(cost.input, 3.0);
	assert_eq!(cost.output, 2.0);
	assert_eq!(cost.cache_read, 1.0);
	assert_eq!(cost.cache_write, 4.0);
	let tiers = cost.tiers.unwrap();
	assert_eq!(tiers.len(), 1);
	assert_eq!(tiers[0].input_tokens_above, 272000.0);
	assert_eq!(tiers[0].input, 5.0);
	assert_eq!(tiers[0].output, 3.0);
	assert_eq!(tiers[0].cache_read, 1.0);
	let image = open_router_image_cost(Some(&pricing));
	assert_eq!(image.image_output, Some(10.0));
	let zero = open_router_cost(Some(&OpenRouterPricing {
		prompt: Some(String::from("-1")),
		completion: Some(String::from("invalid")),
		..OpenRouterPricing::default()
	}));
	assert_eq!(zero.input, 0.0);
	assert_eq!(zero.output, 0.0);
}

fn chat_model(id: &str) -> Model {
	Model {
		id: id.to_string(),
		name: id.to_string(),
		api: String::from("openai-completions"),
		provider: String::from("openrouter"),
		base_url: String::from("https://openrouter.ai/api/v1"),
		input: vec![ModelInputModality::Text],
		cost: ModelCost {
			input: 1.0,
			output: 2.0,
			cache_read: 0.1,
			cache_write: 0.0,
			..ModelCost::default()
		},
		context_window: 200_000.0,
		max_tokens: 50_000.0,
		..Model::default()
	}
}

#[tokio::test]
async fn personalizes_openrouter_catalog() {
	let (server, captured) = start_mock_server(vec![MockResponse::json(
		200,
		serde_json::json!({
			"data": [
				{
					"id": "listed",
					"context_length": 1_000_000,
					"top_provider": { "context_length": 262_144, "max_completion_tokens": 32_768 },
					"pricing": { "prompt": "0.000003", "completion": "0.000015" }
				},
				{ "id": "no-limits", "context_length": 0, "top_provider": { "context_length": null, "max_completion_tokens": null } },
				{ "id": "router", "pricing": { "prompt": "-1", "completion": "-1" } }
			]
		}),
	)])
	.await;
	let image = Model {
		model_type: Some(String::from("image")),
		api: String::from("openrouter-chat-images"),
		output: Some(vec![String::from("image")]),
		id: String::from("image"),
		name: String::from("image"),
		provider: String::from("openrouter"),
		base_url: String::from("https://openrouter.ai/api/v1"),
		..Model::default()
	};
	let classifier = Model {
		model_type: Some(String::from("classifier")),
		api: String::from("typesafe-system-one"),
		id: String::from("classifier"),
		name: String::from("classifier"),
		provider: String::from("openrouter"),
		base_url: String::from("https://openrouter.ai/api/v1"),
		context_window: 64_000.0,
		..Model::default()
	};
	let catalog = vec![
		chat_model("listed"),
		chat_model("no-limits"),
		chat_model("router"),
		chat_model("blocked"),
		image.clone(),
		classifier.clone(),
	];
	let result = personalize_openrouter_catalog(
		catalog.clone(),
		&PersonalizeContext {
			credential: Some(Credential::ApiKey(ApiKeyCredential {
				key: Some(String::from("sk-or-test")),
				env: None,
			})),
			base_url: Some(server.clone()),
			cancel: None,
		},
	)
	.await
	.unwrap();
	assert_eq!(captured.lock().unwrap()[0].path, "/models/user");
	assert_eq!(
		result.iter().map(|model| model.id.clone()).collect::<Vec<_>>(),
		vec!["listed", "no-limits", "router", "image", "classifier"]
	);
	assert_eq!(result[0].context_window, 262_144.0);
	assert_eq!(result[0].max_tokens, 32_768.0);
	assert_eq!(result[0].cost.input, 3.0);
	assert_eq!(result[0].cost.output, 15.0);
	assert_eq!(result[0].cost.cache_read, 0.0);
	assert_eq!(result[1].context_window, 200_000.0);
	assert_eq!(result[1].max_tokens, 50_000.0);
	assert_eq!(result[1].cost, chat_model("x").cost);
	assert_eq!(result[2].cost.total(), 0.0);
	assert_eq!(get_model_type(&result[3]), "image");
	assert_eq!(get_model_type(&result[4]), "classifier");
	assert!(is_openrouter_model(&result[0].provider, &result[0].base_url));

	for status in [401u16, 403, 404] {
		let (server, _) = start_mock_server(vec![MockResponse::text(status, "text/plain", "")]).await;
		let catalog = vec![chat_model("a")];
		let result = personalize_openrouter_catalog(
			catalog.clone(),
			&PersonalizeContext {
				credential: Some(Credential::ApiKey(ApiKeyCredential {
					key: Some(String::from("sk-or-test")),
					env: None,
				})),
				base_url: Some(server),
				cancel: None,
			},
		)
		.await
		.unwrap();
		assert_eq!(result, catalog, "status {status}");
	}
	let unchanged = personalize_openrouter_catalog(
		catalog.clone(),
		&PersonalizeContext {
			credential: None,
			base_url: Some(String::from("http://127.0.0.1:1")),
			cancel: None,
		},
	)
	.await
	.unwrap();
	assert_eq!(unchanged, catalog);
}

#[test]
fn generated_at_matches_manifest() {
	assert_eq!(get_builtin_model_data_generated_at(), Some(1798056987666));
}

#[test]
fn catalog_classifier_helpers_and_model_metadata() {
	assert!(!get_builtin_classifier_models("openai").is_empty());
}

trait CostExt {
	fn total(&self) -> f64;
}
impl CostExt for ModelCost {
	fn total(&self) -> f64 {
		self.input + self.output + self.cache_read + self.cache_write
	}
}
