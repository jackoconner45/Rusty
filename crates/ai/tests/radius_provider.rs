//! Ports of \`radius-provider.test.ts\` (loopback HTTP only).

mod support;

use std::collections::BTreeMap;
use std::sync::Arc;

use rusty_ai::auth::types::{Credential, OAuthCredential};
use rusty_ai::auth::{CredentialStore, InMemoryCredentialStore};
use rusty_ai::models::{Models, ModelsOptions, ModelsRefreshOptions};
use rusty_ai::models_store::{InMemoryModelsStore, ModelsStore, ModelsStoreEntry, ModelsStoreOperationOptions};
use rusty_ai::providers::radius::{RadiusProviderOptions, radius_provider, radius_provider_with_options};
use rusty_ai::providers::radius_config::{
	RadiusGatewayConfig, get_radius_all_models_from_config, get_radius_models_from_config,
};
use rusty_ai::types::{
	ClassifierAnswer, ClassifierContext, ClassifierQuestion, ClassifierStopReason, ContentBlock, ImagesContext,
};
use rusty_ai::utils::models_error::ModelsErrorCode;
use support::{MockResponse, start_mock_server, start_mock_server_with};

fn models_json() -> Vec<serde_json::Value> {
	vec![
		serde_json::json!({
			"id": "balanced",
			"name": "Fresh Balanced",
			"reasoning": true,
			"input": ["text"],
			"cost": { "input": 1, "output": 2, "cacheRead": 0.1, "cacheWrite": 0 },
			"contextWindow": 424242,
			"maxTokens": 32000
		}),
		serde_json::json!({
			"id": "organization-only",
			"name": "Organization Only",
			"reasoning": false,
			"input": ["text"],
			"cost": { "input": 0, "output": 0, "cacheRead": 0, "cacheWrite": 0 },
			"contextWindow": 128000,
			"maxTokens": 16000
		}),
	]
}

fn config(base_url: Option<&str>, default_model: Option<&str>) -> RadiusGatewayConfig {
	RadiusGatewayConfig {
		base_url: base_url
			.map(|value| format!("{value}/v1"))
			.unwrap_or_else(|| String::from("https://radius.example/v1")),
		models: models_json(),
		default_model: default_model.map(str::to_string),
		decision: None,
		images: None,
	}
}

fn config_value(config: &RadiusGatewayConfig) -> serde_json::Value {
	let mut object = serde_json::Map::new();
	object.insert(String::from("baseUrl"), serde_json::json!(config.base_url));
	object.insert(String::from("models"), serde_json::Value::Array(config.models.clone()));
	if let Some(default_model) = &config.default_model {
		object.insert(String::from("defaultModel"), serde_json::json!(default_model));
	}
	if let Some(decision) = &config.decision {
		object.insert(String::from("decision"), serde_json::Value::Array(decision.clone()));
	}
	if let Some(images) = &config.images {
		object.insert(String::from("images"), serde_json::Value::Array(images.clone()));
	}
	serde_json::Value::Object(object)
}

async fn api_key_credentials(key: &str) -> Arc<InMemoryCredentialStore> {
	let credentials = Arc::new(InMemoryCredentialStore::new());
	credentials
		.modify("radius", &mut |_| {
			Ok(Some(Credential::ApiKey(rusty_ai::auth::types::ApiKeyCredential {
				key: Some(key.to_string()),
				env: None,
			})))
		})
		.unwrap();
	credentials
}

#[test]
fn radius_default_catalog_and_custom_gateway() {
	let provider = radius_provider();
	assert!(!provider.get_models().is_empty());
	assert!(provider.get_models().iter().any(|model| {
		model.id == "deepseek-v4.1-flash" && model.provider == "radius" && model.api == "pi-messages"
	}));
	let custom = radius_provider_with_options(RadiusProviderOptions {
		id: Some(String::from("radius-dev")),
		gateway: Some(String::from("http://localhost:8788")),
		..RadiusProviderOptions::default()
	});
	assert!(custom.get_models().is_empty());
	assert_eq!(custom.id(), "radius-dev");
}

#[tokio::test]
async fn refresh_replaces_static_catalog_with_gateway_models() {
	let (server, captured) = start_mock_server(vec![MockResponse::json(200, config_value(&config(None, None)))]).await;
	let credentials = api_key_credentials("radius-key").await;
	let mut models = Models::with_options(ModelsOptions {
		credentials: Some(credentials),
		..ModelsOptions::default()
	});
	models.set_provider(radius_provider_with_options(RadiusProviderOptions {
		gateway: Some(server.clone()),
		..RadiusProviderOptions::default()
	}));
	let result = models
		.refresh(ModelsRefreshOptions {
			providers: Some(vec![String::from("radius")]),
			..ModelsRefreshOptions::default()
		})
		.await;
	assert!(result.errors.is_empty());
	let balanced = models.get_model("radius", "balanced").unwrap();
	assert_eq!(balanced.name, "Fresh Balanced");
	assert_eq!(balanced.base_url, "https://radius.example/v1");
	assert_eq!(balanced.context_window, 424242.0);
	assert!(models.get_model("radius", "organization-only").is_some());
	assert_eq!(
		models
			.get_models(Some("radius"))
			.into_iter()
			.map(|model| model.id)
			.collect::<Vec<_>>(),
		vec!["balanced", "organization-only"]
	);
	let request = captured.lock().unwrap()[0].clone();
	assert_eq!(request.path, "/v1/config");
	assert_eq!(
		request.headers.get("authorization").map(String::as_str),
		Some("Bearer radius-key")
	);
}

#[tokio::test]
async fn default_model_recommendation_only_survives_successful_authenticated_refresh() {
	let cfg = config(None, Some("organization-only"));
	let (server, _) = start_mock_server(vec![
		MockResponse::json(200, config_value(&cfg)),
		MockResponse::json(200, config_value(&cfg)),
	])
	.await;
	let credentials = api_key_credentials("first").await;
	let store = Arc::new(InMemoryModelsStore::new());
	let provider = radius_provider_with_options(RadiusProviderOptions {
		gateway: Some(server.clone()),
		..RadiusProviderOptions::default()
	});
	let mut models = Models::with_options(ModelsOptions {
		credentials: Some(credentials.clone()),
		models_store: Some(store.clone()),
		..ModelsOptions::default()
	});
	models.set_provider(provider.clone());
	models.refresh(ModelsRefreshOptions::default()).await;
	assert_eq!(provider.get_default_model_id().as_deref(), Some("organization-only"));
	models
		.refresh(ModelsRefreshOptions {
			allow_network: Some(false),
			..ModelsRefreshOptions::default()
		})
		.await;
	assert!(provider.get_default_model_id().is_none());
	assert!(models.get_model("radius", "organization-only").is_some());
	models.refresh(ModelsRefreshOptions::default()).await;
	assert_eq!(provider.get_default_model_id().as_deref(), Some("organization-only"));
	credentials
		.modify("radius", &mut |_| {
			Ok(Some(Credential::ApiKey(rusty_ai::auth::types::ApiKeyCredential {
				key: Some(String::from("second")),
				env: None,
			})))
		})
		.unwrap();
	let failed = models.refresh(ModelsRefreshOptions::default()).await;
	assert!(failed.errors.contains_key("radius"));
	assert!(provider.get_default_model_id().is_none());
}

#[tokio::test]
async fn refuses_catalog_for_another_gateways_credential() {
	let (server, captured) = start_mock_server(vec![]).await;
	let credentials = Arc::new(InMemoryCredentialStore::new());
	credentials
		.modify("radius", &mut |_| {
			let mut extra = serde_json::Map::new();
			extra.insert(
				String::from("gateway"),
				serde_json::json!("https://other-radius.example"),
			);
			Ok(Some(Credential::OAuth(OAuthCredential {
				access: String::from("secret-access"),
				refresh: String::from("secret-refresh"),
				expires: (rusty_ai::utils::diagnostics::now_ms() + 60 * 60_000) as f64,
				extra,
			})))
		})
		.unwrap();
	let mut models = Models::with_options(ModelsOptions {
		credentials: Some(credentials),
		..ModelsOptions::default()
	});
	models.set_provider(radius_provider_with_options(RadiusProviderOptions {
		gateway: Some(server.clone()),
		..RadiusProviderOptions::default()
	}));
	let result = models
		.refresh(ModelsRefreshOptions {
			providers: Some(vec![String::from("radius")]),
			..ModelsRefreshOptions::default()
		})
		.await;
	let error = result.errors.get("radius").expect("error");
	assert_eq!(error.code, ModelsErrorCode::OAuth);
	assert!(error.message.contains("Sign in to Radius again"), "{}", error.message);
	assert!(captured.lock().unwrap().is_empty());
}

#[tokio::test]
async fn restores_cached_catalog_only_for_its_gateway() {
	let cfg = config(None, None);
	let store = Arc::new(InMemoryModelsStore::new());
	store
		.write(
			"radius",
			ModelsStoreEntry {
				models: get_radius_models_from_config("radius", &cfg),
				checked_at: Some(rusty_ai::utils::diagnostics::now_ms()),
				source: Some(String::from("https://radius.pi.dev")),
				..ModelsStoreEntry::default()
			},
			&ModelsStoreOperationOptions::default(),
		)
		.unwrap();
	let mut models = Models::with_options(ModelsOptions {
		models_store: Some(store),
		..ModelsOptions::default()
	});
	models.set_provider(radius_provider());
	models
		.refresh(ModelsRefreshOptions {
			providers: Some(vec![String::from("radius")]),
			allow_network: Some(false),
			..ModelsRefreshOptions::default()
		})
		.await;
	let ids = models
		.get_models(Some("radius"))
		.into_iter()
		.map(|model| model.id)
		.collect::<Vec<_>>();
	assert_eq!(ids, vec!["balanced", "organization-only"]);
	assert_eq!(models.get_model("radius", "balanced").unwrap().name, "Fresh Balanced");
}

#[tokio::test]
async fn restores_gateway_tagged_cache_and_discards_unmarked_or_foreign_caches() {
	let cfg = config(None, None);
	let (server_a, _) = start_mock_server(vec![MockResponse::json(200, config_value(&cfg))]).await;
	let (server_b, _) = start_mock_server(vec![]).await;
	let credentials = api_key_credentials("radius-key").await;
	let store = Arc::new(InMemoryModelsStore::new());
	{
		let mut models = Models::with_options(ModelsOptions {
			credentials: Some(credentials.clone()),
			models_store: Some(store.clone()),
			..ModelsOptions::default()
		});
		models.set_provider(radius_provider_with_options(RadiusProviderOptions {
			gateway: Some(server_a.clone()),
			..RadiusProviderOptions::default()
		}));
		models
			.refresh(ModelsRefreshOptions {
				providers: Some(vec![String::from("radius")]),
				..ModelsRefreshOptions::default()
			})
			.await;
	}
	let entry = store
		.read("radius", &ModelsStoreOperationOptions::default())
		.unwrap()
		.unwrap();
	assert_eq!(entry.source.as_deref(), Some(server_a.as_str()));

	let mut at_b = Models::with_options(ModelsOptions {
		credentials: Some(credentials.clone()),
		models_store: Some(store.clone()),
		..ModelsOptions::default()
	});
	at_b.set_provider(radius_provider_with_options(RadiusProviderOptions {
		gateway: Some(server_b),
		..RadiusProviderOptions::default()
	}));
	at_b.refresh(ModelsRefreshOptions {
		providers: Some(vec![String::from("radius")]),
		allow_network: Some(false),
		..ModelsRefreshOptions::default()
	})
	.await;
	assert!(at_b.get_all_models(Some("radius")).is_empty());

	let mut at_a = Models::with_options(ModelsOptions {
		credentials: Some(credentials),
		models_store: Some(store.clone()),
		..ModelsOptions::default()
	});
	at_a.set_provider(radius_provider_with_options(RadiusProviderOptions {
		gateway: Some(server_a),
		..RadiusProviderOptions::default()
	}));
	at_a.refresh(ModelsRefreshOptions {
		providers: Some(vec![String::from("radius")]),
		allow_network: Some(false),
		..ModelsRefreshOptions::default()
	})
	.await;
	assert_eq!(
		at_a.get_models(Some("radius"))
			.into_iter()
			.map(|model| model.id)
			.collect::<Vec<_>>(),
		vec!["balanced", "organization-only"]
	);

	// Unmarked cache is discarded.
	let store = Arc::new(InMemoryModelsStore::new());
	store
		.write(
			"radius",
			ModelsStoreEntry {
				models: get_radius_models_from_config("radius", &cfg),
				checked_at: Some(rusty_ai::utils::diagnostics::now_ms()),
				source: None,
				..ModelsStoreEntry::default()
			},
			&ModelsStoreOperationOptions::default(),
		)
		.unwrap();
	let (server, _) = start_mock_server(vec![]).await;
	let mut unmarked = Models::with_options(ModelsOptions {
		models_store: Some(store),
		..ModelsOptions::default()
	});
	unmarked.set_provider(radius_provider_with_options(RadiusProviderOptions {
		gateway: Some(server),
		..RadiusProviderOptions::default()
	}));
	unmarked
		.refresh(ModelsRefreshOptions {
			providers: Some(vec![String::from("radius")]),
			allow_network: Some(false),
			..ModelsRefreshOptions::default()
		})
		.await;
	assert!(unmarked.get_all_models(Some("radius")).is_empty());
}

#[tokio::test]
async fn legacy_oauth_credential_restores_nothing_offline_and_stores_catalog_online() {
	let cfg = config(None, None);
	let (server, captured) = start_mock_server(vec![MockResponse::json(200, config_value(&cfg))]).await;
	let credentials = Arc::new(InMemoryCredentialStore::new());
	credentials
		.modify("radius", &mut |_| {
			Ok(Some(Credential::OAuth(OAuthCredential {
				access: String::from("legacy-access"),
				refresh: String::from("legacy-refresh"),
				expires: (rusty_ai::utils::diagnostics::now_ms() + 60 * 60_000) as f64,
				extra: serde_json::Map::new(),
			})))
		})
		.unwrap();
	let store = Arc::new(InMemoryModelsStore::new());
	let mut models = Models::with_options(ModelsOptions {
		credentials: Some(credentials),
		models_store: Some(store.clone()),
		..ModelsOptions::default()
	});
	models.set_provider(radius_provider_with_options(RadiusProviderOptions {
		gateway: Some(server.clone()),
		..RadiusProviderOptions::default()
	}));
	models
		.refresh(ModelsRefreshOptions {
			providers: Some(vec![String::from("radius")]),
			allow_network: Some(false),
			..ModelsRefreshOptions::default()
		})
		.await;
	assert!(models.get_all_models(Some("radius")).is_empty());
	assert_eq!(
		store.read("radius", &ModelsStoreOperationOptions::default()).unwrap(),
		None
	);

	let result = models
		.refresh(ModelsRefreshOptions {
			providers: Some(vec![String::from("radius")]),
			..ModelsRefreshOptions::default()
		})
		.await;
	assert!(result.errors.is_empty());
	assert_eq!(
		models
			.get_models(Some("radius"))
			.into_iter()
			.map(|model| model.id)
			.collect::<Vec<_>>(),
		vec!["balanced", "organization-only"]
	);
	assert_eq!(
		store
			.read("radius", &ModelsStoreOperationOptions::default())
			.unwrap()
			.unwrap()
			.source
			.as_deref(),
		Some(server.as_str())
	);
	let captured = captured.lock().unwrap();
	assert_eq!(captured.len(), 1);
	assert_eq!(captured[0].path, "/v1/config");
}

#[tokio::test]
async fn empty_catalog_exposes_no_chat_models() {
	let mut cfg = config(None, None);
	cfg.models = Vec::new();
	let (server, _) = start_mock_server(vec![MockResponse::json(200, config_value(&cfg))]).await;
	let credentials = api_key_credentials("radius-key").await;
	let mut models = Models::with_options(ModelsOptions {
		credentials: Some(credentials),
		..ModelsOptions::default()
	});
	models.set_provider(radius_provider_with_options(RadiusProviderOptions {
		gateway: Some(server),
		..RadiusProviderOptions::default()
	}));
	let result = models.refresh(ModelsRefreshOptions::default()).await;
	assert!(result.errors.is_empty());
	assert!(models.get_models(Some("radius")).is_empty());
}

#[tokio::test]
async fn exposes_and_caches_classifier_models_from_config() {
	let (server, captured) = start_mock_server_with(|base| {
		vec![
			MockResponse::json(
				200,
				serde_json::json!({
					"baseUrl": format!("{base}/v1"),
					"models": models_json(),
					"decision": [{
						"id": "jev-latest",
						"name": "TypeSafe: Jev Latest",
						"input": ["text"],
						"cost": { "input": 0.1, "output": 0.2, "cacheRead": 0, "cacheWrite": 0 },
						"contextWindow": 262144
					}]
				}),
			),
			MockResponse::json(
				200,
				serde_json::json!({
					"answers": { "approved": { "type": "bool", "probability": 0.91 } },
					"usage": { "input": 50, "output": 1, "cacheRead": 0, "cacheWrite": 0, "totalTokens": 51,
						"cost": { "input": 0.00001, "output": 0, "cacheRead": 0, "cacheWrite": 0, "total": 0.00001 } }
				}),
			),
		]
	})
	.await;
	let mut cfg = config(Some(&server), None);
	cfg.decision = Some(vec![serde_json::json!({
		"id": "jev-latest",
		"name": "TypeSafe: Jev Latest",
		"input": ["text"],
		"cost": { "input": 0.1, "output": 0.2, "cacheRead": 0, "cacheWrite": 0 },
		"contextWindow": 262144
	})]);
	let store = Arc::new(InMemoryModelsStore::new());
	let credentials = api_key_credentials("radius-key").await;
	let mut models = Models::with_options(ModelsOptions {
		credentials: Some(credentials.clone()),
		models_store: Some(store.clone()),
		..ModelsOptions::default()
	});
	models.set_provider(radius_provider_with_options(RadiusProviderOptions {
		gateway: Some(server.clone()),
		..RadiusProviderOptions::default()
	}));
	models.refresh(ModelsRefreshOptions::default()).await;
	assert_eq!(
		models
			.get_models(Some("radius"))
			.into_iter()
			.map(|model| model.id)
			.collect::<Vec<_>>(),
		vec!["balanced", "organization-only"]
	);
	let classifier = models.get_model_of_type("classifier", "radius", "jev-latest").unwrap();
	assert_eq!(classifier.model_type.as_deref(), Some("classifier"));
	assert_eq!(classifier.api, "pi-decision");
	assert_eq!(classifier.provider, "radius");
	assert_eq!(classifier.base_url, format!("{server}/v1"));
	assert_eq!(classifier.context_window, 262144.0);
	let mut state = serde_json::Map::new();
	state.insert(String::from("ok"), serde_json::json!(true));
	let mut criteria = BTreeMap::new();
	criteria.insert(String::from("true"), String::from("yes"));
	criteria.insert(String::from("false"), String::from("no"));
	let mut questions = BTreeMap::new();
	questions.insert(
		String::from("approved"),
		ClassifierQuestion::Bool {
			instructions: String::from("Approved?"),
			criteria,
		},
	);
	let classified = models
		.classify(
			&classifier,
			&ClassifierContext {
				state,
				images: None,
				questions,
			},
			None,
		)
		.await;
	assert_eq!(classified.stop_reason, ClassifierStopReason::Stop);
	assert_eq!(
		classified.answers.get("approved"),
		Some(&ClassifierAnswer::Bool { probability: 0.91 })
	);
	{
		let captured = captured.lock().unwrap();
		assert_eq!(captured.len(), 2);
		assert_eq!(captured[0].path, "/v1/config");
		assert_eq!(captured[1].path, "/v1/decision");
		assert_eq!(
			captured[1].headers.get("authorization").map(String::as_str),
			Some("Bearer radius-key")
		);
	}

	let mut cached = Models::with_options(ModelsOptions {
		credentials: Some(credentials),
		models_store: Some(store),
		..ModelsOptions::default()
	});
	cached.set_provider(radius_provider_with_options(RadiusProviderOptions {
		gateway: Some(server),
		..RadiusProviderOptions::default()
	}));
	cached
		.refresh(ModelsRefreshOptions {
			allow_network: Some(false),
			..ModelsRefreshOptions::default()
		})
		.await;
	let expected = get_radius_all_models_from_config("radius", &cfg)
		.into_iter()
		.find(|model| model.id == "jev-latest")
		.unwrap();
	assert_eq!(
		cached.get_model_of_type("classifier", "radius", "jev-latest"),
		Some(expected)
	);
}

#[tokio::test]
async fn exposes_and_caches_image_models_from_config() {
	let (server, captured) = start_mock_server_with(|base| {
		vec![
			MockResponse::json(
				200,
				serde_json::json!({
					"baseUrl": format!("{base}/v1"),
					"models": models_json(),
					"images": [{
						"id": "nano-banana",
						"name": "Nano Banana",
						"input": ["text", "image"],
						"output": ["image", "text"],
						"cost": { "input": 0.3, "output": 2.5, "cacheRead": 0.03, "cacheWrite": 0.083333 }
					}]
				}),
			),
			MockResponse::json(
				200,
				serde_json::json!({
					"output": [{ "type": "image", "data": "iVBORw0KGgo=", "mimeType": "image/png" }],
					"usage": {
						"input": 12, "output": 1290, "cacheRead": 0, "cacheWrite": 0, "totalTokens": 1302,
						"cost": { "input": 0.000004, "output": 0.003225, "cacheRead": 0, "cacheWrite": 0,
							"total": 0.003229, "totalFromProvider": true }
					},
					"responseId": "gen-img-radius-1"
				}),
			),
		]
	})
	.await;
	let mut cfg = config(Some(&server), None);
	cfg.images = Some(vec![serde_json::json!({
		"id": "nano-banana",
		"name": "Nano Banana",
		"input": ["text", "image"],
		"output": ["image", "text"],
		"cost": { "input": 0.3, "output": 2.5, "cacheRead": 0.03, "cacheWrite": 0.083333 }
	})]);
	let store = Arc::new(InMemoryModelsStore::new());
	let credentials = api_key_credentials("radius-key").await;
	let mut models = Models::with_options(ModelsOptions {
		credentials: Some(credentials.clone()),
		models_store: Some(store.clone()),
		..ModelsOptions::default()
	});
	models.set_provider(radius_provider_with_options(RadiusProviderOptions {
		gateway: Some(server.clone()),
		..RadiusProviderOptions::default()
	}));
	models.refresh(ModelsRefreshOptions::default()).await;
	let image_model = models.get_model_of_type("image", "radius", "nano-banana").unwrap();
	assert_eq!(image_model.model_type.as_deref(), Some("image"));
	assert_eq!(image_model.api, "pi-image");
	assert_eq!(image_model.provider, "radius");
	assert_eq!(image_model.base_url, format!("{server}/v1"));
	let generated = models
		.generate_images(
			&image_model,
			&ImagesContext {
				input: vec![ContentBlock::text("A fox")],
			},
			None,
		)
		.await;
	assert_eq!(generated.stop_reason, rusty_ai::types::ImagesStopReason::Stop);
	assert_eq!(
		generated.output,
		vec![ContentBlock::Image(rusty_ai::types::ImageContent {
			data: String::from("iVBORw0KGgo="),
			mime_type: String::from("image/png"),
		})]
	);
	assert_eq!(generated.response_id.as_deref(), Some("gen-img-radius-1"));
	{
		let captured = captured.lock().unwrap();
		assert_eq!(captured.len(), 2);
		assert_eq!(captured[1].path, "/v1/image");
	}

	let mut cached = Models::with_options(ModelsOptions {
		credentials: Some(credentials),
		models_store: Some(store),
		..ModelsOptions::default()
	});
	cached.set_provider(radius_provider_with_options(RadiusProviderOptions {
		gateway: Some(server),
		..RadiusProviderOptions::default()
	}));
	cached
		.refresh(ModelsRefreshOptions {
			allow_network: Some(false),
			..ModelsRefreshOptions::default()
		})
		.await;
	let expected = get_radius_all_models_from_config("radius", &cfg)
		.into_iter()
		.find(|model| model.id == "nano-banana")
		.unwrap();
	assert_eq!(
		cached.get_model_of_type("image", "radius", "nano-banana"),
		Some(expected)
	);
}

#[tokio::test]
async fn filters_invalid_image_models_and_unknown_modalities() {
	let (server, _) = start_mock_server_with(|base| {
		vec![MockResponse::json(
			200,
			serde_json::json!({
				"baseUrl": format!("{base}/v1"),
				"models": models_json(),
				"images": [
					{ "id": "text-only-bad", "name": "Not An Image Model", "input": ["text"], "output": ["text"],
						"cost": { "input": 0, "output": 0, "cacheRead": 0, "cacheWrite": 0 } },
					{ "id": "valid-with-extra", "name": "Valid Image Model", "input": ["text", "audio", "image"], "output": ["image", "video", "text"],
						"cost": { "input": 0.3, "output": 2.5, "cacheRead": 0, "cacheWrite": 0 } }
				]
			}),
		)]
	})
	.await;
	let credentials = api_key_credentials("radius-key").await;
	let mut models = Models::with_options(ModelsOptions {
		credentials: Some(credentials),
		..ModelsOptions::default()
	});
	models.set_provider(radius_provider_with_options(RadiusProviderOptions {
		gateway: Some(server),
		..RadiusProviderOptions::default()
	}));
	models.refresh(ModelsRefreshOptions::default()).await;
	assert!(models.get_model_of_type("image", "radius", "text-only-bad").is_none());
	let valid = models.get_model_of_type("image", "radius", "valid-with-extra").unwrap();
	let inputs: Vec<_> = valid
		.input
		.iter()
		.map(|input| match input {
			rusty_ai::model_schema::ModelInputModality::Image => "image",
			rusty_ai::model_schema::ModelInputModality::Text => "text",
		})
		.collect();
	assert_eq!(inputs, vec!["text", "image"]);
	assert_eq!(valid.output, Some(vec![String::from("image"), String::from("text")]));
}
