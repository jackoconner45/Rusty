//! Tests for compat helpers: strict schemas, cache warming, stores, and registries.

use std::sync::Arc;

use futures::future::BoxFuture;
use rusty_ai::api::constrained_sampling::{make_strict_json_schema, resolve_json_schema_strict_sampling};
use rusty_ai::cache_warming::{
	CacheWarmingAction, CacheWarmingPhase, evaluate_cache_warming, get_cache_warming_delay_ms, get_prompt_cache_ttl_ms,
};
use rusty_ai::images::generate_images;
use rusty_ai::images_api_registry::{ImagesApiProvider, register_images_api_provider};
use rusty_ai::model_catalog::get_builtin_model;
use rusty_ai::models_store::{InMemoryModelsStore, ModelsStore, ModelsStoreEntry, ModelsStoreOperationOptions};
use rusty_ai::types::{
	ConstrainedSamplingConfig, ContentBlock, ImagesContext, ImagesOptions, ImagesStopReason, Model,
	SimpleStreamOptions, StrictMode, Tool,
};

fn tool_schema(schema: serde_json::Value, strict: StrictMode) -> Tool {
	Tool {
		name: String::from("lookup"),
		description: String::from("Look up a value"),
		parameters: schema,
		constrained_sampling: Some(ConstrainedSamplingConfig::JsonSchema { strict }),
	}
}

#[test]
fn strict_schema_requires_every_property_and_forbids_extra() {
	let schema = serde_json::json!({
		"type": "object",
		"properties": {
			"query": { "type": "string" },
			"limit": { "type": "integer" }
		},
		"required": ["query"]
	});
	let strict = make_strict_json_schema(&schema, None).unwrap();
	assert_eq!(strict["additionalProperties"], false);
	assert_eq!(strict["required"], serde_json::json!(["query", "limit"]));
	assert_eq!(
		strict["properties"]["limit"],
		serde_json::json!({ "anyOf": [{ "type": "integer" }, { "type": "null" }] })
	);
	assert_eq!(strict["properties"]["query"], serde_json::json!({ "type": "string" }));
}

#[test]
fn strict_schema_rejects_unsupported_keywords_loudly() {
	let schema = serde_json::json!({
		"type": "object",
		"properties": { "query": { "$ref": "#/definitions/q" } }
	});
	let error = make_strict_json_schema(&schema, None).unwrap_err();
	assert!(error.to_string().contains("$ref"));
	let require = tool_schema(schema, StrictMode::Require);
	let error = resolve_json_schema_strict_sampling(&require, true, None).unwrap_err();
	assert!(error.contains("requires JSON-schema constrained sampling"));
	let prefer = tool_schema(
		serde_json::json!({ "type": "object", "properties": { "q": { "oneOf": [1, 2] } } }),
		StrictMode::Prefer,
	);
	assert_eq!(resolve_json_schema_strict_sampling(&prefer, true, None).unwrap(), None);
}

#[test]
fn cache_warming_policy_numbers() {
	assert_eq!(get_cache_warming_delay_ms(5_000.0), None);
	assert_eq!(get_cache_warming_delay_ms(100_000.0), Some(90_000.0));
	assert_eq!(get_cache_warming_delay_ms(12_000.0), Some(2_000.0));

	let model = get_builtin_model("anthropic", "claude-opus-4-5").expect("model");
	let ttl = get_prompt_cache_ttl_ms(model, None);
	assert!(ttl.is_none() || ttl.unwrap() > 0.0);

	let decision = evaluate_cache_warming(model, 100_000.0, CacheWarmingPhase::Streaming);
	assert!(decision.economics_available);
	assert_eq!(decision.action, CacheWarmingAction::Warm);
	let idle = evaluate_cache_warming(model, 1.0, CacheWarmingPhase::Idle);
	assert_eq!(idle.continuation_probability, 0.15);
	assert_eq!(idle.action, CacheWarmingAction::Stop);
}

#[test]
fn ttl_honors_explicit_retention_and_prompt_cache() {
	let mut model = get_builtin_model("anthropic", "claude-opus-4-5")
		.expect("model")
		.clone();
	model.prompt_cache = Some(rusty_ai::model_schema::ModelPromptCache {
		short: Some(300.0),
		long: Some(3600.0),
	});
	let mut options = SimpleStreamOptions::default();
	options.stream.cache_retention = Some(rusty_ai::model_schema::CacheRetention::Short);
	assert_eq!(get_prompt_cache_ttl_ms(&model, Some(&options)), Some(300_000.0));
	options.stream.cache_retention = Some(rusty_ai::model_schema::CacheRetention::None);
	assert_eq!(get_prompt_cache_ttl_ms(&model, Some(&options)), None);
}

#[test]
fn in_memory_models_store_roundtrips() {
	let store = InMemoryModelsStore::new();
	let options = ModelsStoreOperationOptions::default();
	assert_eq!(store.read("anthropic", &options).unwrap(), None);
	let entry = ModelsStoreEntry {
		models: vec![get_builtin_model("anthropic", "claude-opus-4-5").unwrap().clone()],
		etag: Some(String::from("\"etag\"")),
		..ModelsStoreEntry::default()
	};
	store.write("anthropic", entry.clone(), &options).unwrap();
	assert_eq!(store.read("anthropic", &options).unwrap(), Some(entry));
	store.delete("anthropic", &options).unwrap();
	assert_eq!(store.read("anthropic", &options).unwrap(), None);
}

#[tokio::test]
async fn images_registry_dispatches_and_reports_mismatch() {
	register_images_api_provider(
		ImagesApiProvider {
			api: String::from("test-images"),
			generate_images: Arc::new(
				|model: &Model, _context: &ImagesContext, _options: Option<&ImagesOptions>| {
					let model = model.clone();
					Box::pin(async move {
						rusty_ai::types::AssistantImages {
							api: model.api.clone(),
							provider: model.provider.clone(),
							model: model.id.clone(),
							output: vec![ContentBlock::Text(rusty_ai::types::TextContent {
								text: String::from("generated"),
								text_signature: None,
							})],
							response_id: None,
							usage: None,
							stop_reason: ImagesStopReason::Stop,
							error_message: None,
							timestamp: 1,
						}
					}) as BoxFuture<'static, rusty_ai::types::AssistantImages>
				},
			),
		},
		Some("test"),
	);
	let mut model = get_builtin_model("anthropic", "claude-opus-4-5").unwrap().clone();
	model.api = String::from("test-images");
	let result = generate_images(&model, &ImagesContext::default(), None).await;
	assert_eq!(result.stop_reason, ImagesStopReason::Stop);
	assert_eq!(result.output.len(), 1);

	model.api = String::from("test-images");
	let mut other = model.clone();
	other.api = String::from("nope");
	let result = generate_images(&other, &ImagesContext::default(), None).await;
	assert_eq!(result.stop_reason, ImagesStopReason::Error);
	assert!(result.error_message.unwrap().contains("No API provider registered"));
}

#[test]
fn image_catalog_helpers() {
	let providers = rusty_ai::image_models::get_image_providers();
	assert!(providers.contains(&"openrouter"));
	let models = rusty_ai::image_models::get_image_models("openrouter");
	assert!(!models.is_empty());
	assert_eq!(
		rusty_ai::image_models::get_image_model("openrouter", models[0].id.as_str())
			.unwrap()
			.id,
		models[0].id
	);
}

#[test]
fn anthropic_env_token_rules() {
	use rusty_ai::auth::env_api_keys::{get_api_key_env_vars, get_env_api_key};
	use rusty_ai::types::ProviderEnv;

	let mut env = ProviderEnv::new();
	env.insert(String::from("ANTHROPIC_AUTH_TOKEN"), String::from("auth-token"));
	assert_eq!(get_env_api_key("anthropic", Some(&env)), None);

	env.insert(String::from("ANTHROPIC_OAUTH_TOKEN"), String::from("oauth-token"));
	assert_eq!(get_env_api_key("anthropic", Some(&env)).as_deref(), Some("oauth-token"));

	env.insert(String::from("ANTHROPIC_API_KEY"), String::from("api-key"));
	assert_eq!(get_env_api_key("anthropic", Some(&env)).as_deref(), Some("oauth-token"));

	assert_eq!(
		get_api_key_env_vars("anthropic").unwrap(),
		vec!["ANTHROPIC_AUTH_TOKEN", "ANTHROPIC_OAUTH_TOKEN", "ANTHROPIC_API_KEY"]
	);
	assert_eq!(
		get_api_key_env_vars("github-copilot").unwrap(),
		vec!["COPILOT_GITHUB_TOKEN"]
	);
}

#[test]
fn builtin_models_registry_registers_providers() {
	let models = rusty_ai::providers::builtin::create_builtin_models();
	let anthropic = models.get_models(Some("anthropic"));
	assert!(anthropic.iter().any(|model| model.id == "claude-fable-5"));
	let deepseek = models.get_models(Some("deepseek"));
	assert!(!deepseek.is_empty());
	assert!(models.get_model("anthropic", "claude-fable-5").is_some());
}

#[test]
fn provider_auth_descriptors_match_catalog() {
	let anthropic = rusty_ai::providers::auth::auth_for("anthropic");
	let api_key = anthropic.api_key.expect("api key auth");
	assert_eq!(api_key.name(), "Anthropic API key");
	assert_eq!(
		api_key.env_vars(),
		vec!["ANTHROPIC_AUTH_TOKEN", "ANTHROPIC_OAUTH_TOKEN", "ANTHROPIC_API_KEY"]
	);
	let oauth = anthropic.oauth.expect("oauth");
	assert_eq!(oauth.name(), "Anthropic (Claude Pro/Max)");
	assert!(oauth.is_subscription());

	let openai = rusty_ai::providers::auth::auth_for("openai");
	assert_eq!(openai.api_key.unwrap().env_vars(), vec!["OPENAI_API_KEY"]);
	assert_eq!(
		openai.oauth.unwrap().login_label().map(str::to_string),
		Some(String::from("Sign in with ChatGPT"))
	);

	let deepseek = rusty_ai::providers::auth::auth_for("deepseek");
	assert!(deepseek.oauth.is_none());
	assert_eq!(deepseek.api_key.unwrap().env_vars(), vec!["DEEPSEEK_API_KEY"]);
}

#[test]
fn oauth_credentials_resolve_request_auth() {
	use rusty_ai::auth::types::OAuthCredential;
	use rusty_ai::providers::auth::{github_copilot_base_url, model_auth_for_oauth};

	assert_eq!(
		github_copilot_base_url(Some("tid=1;exp=2;proxy-ep=proxy.individual.githubcopilot.com;"), None),
		"https://api.individual.githubcopilot.com"
	);
	assert_eq!(
		github_copilot_base_url(None, Some("company.ghe.com")),
		"https://copilot-api.company.ghe.com"
	);

	let credential = OAuthCredential {
		access: String::from("copilot-token"),
		refresh: String::from("gh"),
		expires: 1.0,
		extra: serde_json::Map::new(),
	};
	let auth = model_auth_for_oauth("github-copilot", &credential);
	assert_eq!(auth.api_key.as_deref(), Some("copilot-token"));
	assert_eq!(
		auth.base_url.as_deref(),
		Some("https://api.individual.githubcopilot.com")
	);

	let kimi = model_auth_for_oauth("kimi-coding", &credential);
	assert!(kimi.api_key.is_none());
	assert_eq!(
		kimi.headers.unwrap().get("Authorization").cloned().flatten().as_deref(),
		Some("Bearer copilot-token")
	);

	let anthropic = model_auth_for_oauth("anthropic", &credential);
	assert_eq!(anthropic.api_key.as_deref(), Some("copilot-token"));
}

#[tokio::test]
async fn cli_lists_oauth_providers() {
	let providers = rusty_ai::cli::oauth_providers();
	let ids: Vec<&str> = providers.iter().map(|(id, _)| id.as_str()).collect();
	for expected in [
		"anthropic",
		"openai",
		"github-copilot",
		"openrouter",
		"openai-codex",
		"xai",
		"radius",
	] {
		assert!(ids.contains(&expected), "missing {expected}");
	}
	rusty_ai::cli::run(&[String::from("list")]).await.unwrap();
	assert!(rusty_ai::cli::run(&[String::from("nope")]).await.is_err());
}

fn echo_tool(schema: serde_json::Value) -> Tool {
	Tool {
		name: String::from("echo"),
		description: String::from("Echo tool"),
		parameters: serde_json::json!({
			"type": "object",
			"properties": { "value": schema },
			"required": ["value"],
		}),
		constrained_sampling: None,
	}
}

fn echo_call(value: serde_json::Value) -> rusty_ai::types::ToolCall {
	let mut arguments = serde_json::Map::new();
	arguments.insert(String::from("value"), value);
	rusty_ai::types::ToolCall {
		id: String::from("tool-1"),
		name: String::from("echo"),
		arguments,
		..rusty_ai::types::ToolCall::default()
	}
}

#[test]
fn tool_validation_coerces_like_typebox() {
	use rusty_ai::utils::validation::validate_tool_arguments;
	let cases = [
		(
			serde_json::json!({ "type": "number" }),
			serde_json::json!("42"),
			serde_json::json!(42),
		),
		(
			serde_json::json!({ "type": "number" }),
			serde_json::json!(true),
			serde_json::json!(1),
		),
		(
			serde_json::json!({ "type": "number" }),
			serde_json::json!(null),
			serde_json::json!(0),
		),
		(
			serde_json::json!({ "type": "integer" }),
			serde_json::json!("42.1"),
			serde_json::json!(42),
		),
		(
			serde_json::json!({ "type": "boolean" }),
			serde_json::json!("false"),
			serde_json::json!(false),
		),
		(
			serde_json::json!({ "type": "boolean" }),
			serde_json::json!(1),
			serde_json::json!(true),
		),
		(
			serde_json::json!({ "type": "string" }),
			serde_json::json!(null),
			serde_json::json!("null"),
		),
		(
			serde_json::json!({ "type": "string" }),
			serde_json::json!(true),
			serde_json::json!("true"),
		),
		(
			serde_json::json!({ "type": "null" }),
			serde_json::json!(0),
			serde_json::Value::Null,
		),
		(
			serde_json::json!({ "type": ["number", "string"] }),
			serde_json::json!("1"),
			serde_json::json!("1"),
		),
		(
			serde_json::json!({ "type": ["boolean", "number"] }),
			serde_json::json!("1"),
			serde_json::json!(1),
		),
		(
			serde_json::json!({ "type": "array", "items": { "type": "number" } }),
			serde_json::json!("7"),
			serde_json::json!([7]),
		),
	];
	for (schema, input, expected) in cases {
		let tool = echo_tool(schema);
		let output = validate_tool_arguments(&tool, &echo_call(input.clone())).unwrap();
		assert_eq!(output["value"], expected, "input {input}");
	}
}

#[test]
fn tool_validation_drops_optional_nulls_and_reports_errors() {
	use rusty_ai::utils::validation::validate_tool_arguments;
	let tool = Tool {
		name: String::from("read"),
		description: String::from("Read"),
		parameters: serde_json::json!({
			"type": "object",
			"properties": {
				"path": { "type": "string" },
				"offset": { "type": "number" },
				"nullable": { "anyOf": [{ "type": "number" }, { "type": "null" }] },
			},
			"required": ["path"],
		}),
		constrained_sampling: None,
	};
	let mut arguments = serde_json::Map::new();
	arguments.insert(String::from("path"), serde_json::json!("file.txt"));
	arguments.insert(String::from("offset"), serde_json::Value::Null);
	arguments.insert(String::from("nullable"), serde_json::Value::Null);
	let call = rusty_ai::types::ToolCall {
		id: String::from("c"),
		name: String::from("read"),
		arguments,
		..Default::default()
	};
	let output = validate_tool_arguments(&tool, &call).unwrap();
	assert_eq!(output["path"], "file.txt");
	assert!(output.get("offset").is_none());
	assert_eq!(output["nullable"], serde_json::Value::Null);

	let mut bad = serde_json::Map::new();
	bad.insert(String::from("extra"), serde_json::json!(1));
	let call = rusty_ai::types::ToolCall {
		id: String::from("c"),
		name: String::from("read"),
		arguments: bad,
		..Default::default()
	};
	let error = validate_tool_arguments(&tool, &call).unwrap_err();
	assert!(error.contains("required property is missing"), "{error}");

	let mut bad_error = call.clone();
	bad_error.arguments_error = Some(String::from("not json"));
	let error = validate_tool_arguments(&tool, &bad_error).unwrap_err();
	assert!(error.contains("Invalid arguments for tool \"read\": not json"));
}

#[test]
fn proxy_resolution_respects_no_proxy_and_scoped_env() {
	use rusty_ai::types::ProviderEnv;
	use rusty_ai::utils::node_http_proxy::{UNSUPPORTED_PROXY_PROTOCOL_MESSAGE, resolve_http_proxy_url_for_target};

	let mut env = ProviderEnv::new();
	env.insert(
		String::from("HTTPS_PROXY"),
		String::from("http://scoped-proxy.example:8080"),
	);
	assert_eq!(
		resolve_http_proxy_url_for_target("https://bedrock-runtime.us-east-1.amazonaws.com", Some(&env))
			.unwrap()
			.unwrap()
			.to_string(),
		"http://scoped-proxy.example:8080/"
	);

	env.insert(
		String::from("NO_PROXY"),
		String::from("bedrock-runtime.us-east-1.amazonaws.com"),
	);
	assert!(
		resolve_http_proxy_url_for_target("https://bedrock-runtime.us-east-1.amazonaws.com", Some(&env))
			.unwrap()
			.is_none()
	);

	env.insert(
		String::from("NO_PROXY"),
		String::from("example.com, .wildcard.org, *.star.net, ::1, [2001:db8::1], 127.0.0.1:8080"),
	);
	for excluded in [
		"https://example.com",
		"https://api.example.com",
		"https://wildcard.org",
		"https://api.wildcard.org",
		"https://star.net",
		"https://api.star.net",
		"https://[::1]:80",
		"https://[2001:db8::1]",
		"https://127.0.0.1:8080",
	] {
		assert!(
			resolve_http_proxy_url_for_target(excluded, Some(&env))
				.unwrap()
				.is_none(),
			"expected direct for {excluded}"
		);
	}
	assert!(
		resolve_http_proxy_url_for_target("https://notexample.com", Some(&env))
			.unwrap()
			.is_some()
	);
	assert!(
		resolve_http_proxy_url_for_target("https://127.0.0.1:3000", Some(&env))
			.unwrap()
			.is_some()
	);

	env.insert(String::from("HTTPS_PROXY"), String::from("socks5://proxy.example:1080"));
	env.remove("NO_PROXY");
	let error = resolve_http_proxy_url_for_target("https://example.com", Some(&env)).unwrap_err();
	assert!(error.contains(UNSUPPORTED_PROXY_PROTOCOL_MESSAGE));
}
