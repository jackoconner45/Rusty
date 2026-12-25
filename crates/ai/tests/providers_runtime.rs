//! Ports of provider/auth runtime tests (providers.test.ts, oauth-auth.test.ts, models-runtime
//! provider behaviors, and faux deferred tests). Loopback/no-network only.

#![allow(clippy::type_complexity)]

mod support;

use std::collections::BTreeMap;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use async_trait::async_trait;
use rusty_ai::auth::context::AuthContext;
use rusty_ai::auth::credential_store::AuthError;
use rusty_ai::auth::helpers::env_api_key_auth;
use rusty_ai::auth::types::{
	ApiKeyAuth, ApiKeyCredential, AuthResult, Credential, ModelAuth, OAuthCredential, ProviderAuth,
};
use rusty_ai::auth::{CredentialStore, InMemoryCredentialStore};
use rusty_ai::model_schema::ModelInputModality;
use rusty_ai::models::{
	CreateProviderOptions, Models, ModelsOptions, ProviderApi, create_provider, get_supported_thinking_levels,
	provider_streams,
};
use rusty_ai::models_store::{InMemoryModelsStore, ModelsStore};
use rusty_ai::providers::all::{
	builtin_models, get_all_builtin_models, get_builtin_classifier_models, get_builtin_image_models, get_builtin_model,
	get_builtin_models, get_builtin_providers,
};
use rusty_ai::providers::faux::{
	FauxDeferredOptions, FauxMessageOptions, FauxProviderOptions, faux_assistant_message, faux_provider, faux_text,
};
use rusty_ai::types::{
	AssistantMessage, AssistantMessageEvent, Context, DeferredFetchOptions, DeferredRequest, DoneReason, Model,
	SimpleStreamOptions, StopReason, StreamOptions,
};
use rusty_ai::utils::event_stream::{AssistantMessageEventStream, create_assistant_message_event_stream};
use rusty_ai::utils::transcript::normalize_context;
use support::{FakeAuthContext, RecordingInteraction};
use tokio_util::sync::CancellationToken;

fn test_model(provider: &str, api: &str, id: &str) -> Model {
	Model {
		id: id.to_string(),
		name: id.to_string(),
		api: api.to_string(),
		provider: provider.to_string(),
		base_url: String::from("https://example.test/v1"),
		input: vec![ModelInputModality::Text],
		context_window: 10000.0,
		max_tokens: 1000.0,
		..Model::default()
	}
}

fn user_context() -> Context {
	Context {
		messages: vec![rusty_ai::types::Message::User(rusty_ai::types::UserMessage {
			role: String::from("user"),
			content: String::from("hi").into(),
			timestamp: 1,
		})],
		..Context::default()
	}
}

fn respond(model: &Model) -> AssistantMessageEventStream {
	let (mut s, stream) = create_assistant_message_event_stream();
	let message = AssistantMessage {
		role: String::from("assistant"),
		content: vec![faux_text("ok")],
		api: model.api.clone(),
		provider: model.provider.clone(),
		model: model.id.clone(),
		usage: rusty_ai::types::Usage::zero(),
		stop_reason: StopReason::Stop,
		timestamp: 1,
		..AssistantMessage::default()
	};
	s.push(AssistantMessageEvent::Start {
		partial: message.clone(),
	});
	s.push(AssistantMessageEvent::Done {
		reason: DoneReason::Stop,
		message: message.clone(),
	});
	s.end(Some(message));
	stream
}

fn recording_streams(label: &'static str, calls: Arc<Mutex<Vec<String>>>) -> rusty_ai::types::ProviderStreams {
	let calls_stream = calls.clone();
	provider_streams(
		move |model, _context, _options| {
			calls_stream.lock().unwrap().push(format!("{label}:{}", model.id));
			respond(model)
		},
		move |model, _context, _options| {
			calls.lock().unwrap().push(format!("{label}:{}", model.id));
			respond(model)
		},
	)
}

struct StaticEnvAuth {
	name: String,
	api_key: Option<String>,
	env: Option<BTreeMap<String, String>>,
}

#[async_trait]
impl ApiKeyAuth for StaticEnvAuth {
	fn name(&self) -> &str {
		&self.name
	}
	async fn resolve(
		&self,
		_ctx: &dyn AuthContext,
		_credential: Option<&ApiKeyCredential>,
		_cancel: &CancellationToken,
	) -> Result<Option<AuthResult>, AuthError> {
		Ok(Some(AuthResult {
			auth: ModelAuth {
				api_key: self.api_key.clone(),
				..ModelAuth::default()
			},
			env: self.env.clone(),
			source: None,
		}))
	}
}

fn ambient_auth() -> ProviderAuth {
	ProviderAuth {
		api_key: Some(Arc::new(StaticEnvAuth {
			name: String::from("Test"),
			api_key: None,
			env: None,
		})),
		oauth: None,
	}
}

#[test]
fn builtin_models_registers_every_provider_with_all_model_types() {
	let models = builtin_models();
	let providers = models.get_providers();
	assert_eq!(providers.len(), 43);
	assert!(providers.iter().any(|provider| provider.id() == "anthropic"));
	assert_eq!(
		models.get_model("anthropic", "claude-haiku-4-5").map(|model| model.api),
		Some(String::from("anthropic-messages"))
	);
	assert!(models.get_models(None).len() > 500);
	for provider in &providers {
		let all = models.get_all_models(Some(provider.id()));
		assert!(!all.is_empty(), "{} has no models", provider.id());
		assert!(all.iter().all(|model| model.provider == provider.id()));
	}
	let radius = get_builtin_model("radius", "deepseek-v4.1-flash").unwrap();
	assert_eq!(radius.api, "pi-messages");
	assert_eq!(radius.provider, "radius");
	assert!(get_builtin_providers().contains(&"google-ai-ultra"));
	assert!(get_builtin_image_models("openrouter").len() > 80);
	assert!(get_builtin_classifier_models("typesafe").len() == 1);
	assert!(!get_all_builtin_models("nope").len() > 0);
	assert!(get_builtin_model("nope", "x").is_none());
	assert!(get_builtin_models("nope").is_empty());
}

#[test]
fn thinking_levels_follow_catalog_maps() {
	for provider in ["google", "google-vertex"] {
		let model = get_builtin_model(provider, "gemini-3.6-flash").unwrap();
		assert!(get_supported_thinking_levels(model).contains(&rusty_ai::model_schema::ModelThinkingLevel::Minimal));
		let model = get_builtin_model(provider, "gemini-3.8-flash").unwrap();
		assert_eq!(
			get_supported_thinking_levels(model),
			vec![
				rusty_ai::model_schema::ModelThinkingLevel::Low,
				rusty_ai::model_schema::ModelThinkingLevel::Medium,
				rusty_ai::model_schema::ModelThinkingLevel::High
			]
		);
		let model = get_builtin_model(provider, "gemini-3.1-pro-preview").unwrap();
		assert_eq!(
			get_supported_thinking_levels(model),
			vec![
				rusty_ai::model_schema::ModelThinkingLevel::Low,
				rusty_ai::model_schema::ModelThinkingLevel::Medium,
				rusty_ai::model_schema::ModelThinkingLevel::High
			]
		);
	}
	let model = get_builtin_model("opencode", "gemini-3.8-flash").unwrap();
	assert_eq!(get_supported_thinking_levels(model).len(), 3);
	let model = get_builtin_model("google", "gemma-4-31b-it").unwrap();
	assert_eq!(
		get_supported_thinking_levels(model),
		vec![
			rusty_ai::model_schema::ModelThinkingLevel::Minimal,
			rusty_ai::model_schema::ModelThinkingLevel::High
		]
	);
}

fn models_with_auth(env: &[(&str, &str)], files: &[&str]) -> Models {
	Models::with_options(ModelsOptions {
		auth_context: Some(Arc::new(FakeAuthContext::new(env, files))),
		..ModelsOptions::default()
	})
}

#[tokio::test]
async fn anthropic_auth_precedence() {
	let mut models = models_with_auth(
		&[
			("ANTHROPIC_AUTH_TOKEN", "auth-token"),
			("ANTHROPIC_OAUTH_TOKEN", "oauth-token"),
			("ANTHROPIC_API_KEY", "api-key"),
		],
		&[],
	);
	models.set_provider(rusty_ai::providers::anthropic::anthropic_provider());
	let result = models.get_auth("anthropic", None).await.unwrap().unwrap();
	assert_eq!(
		result
			.auth
			.headers
			.as_ref()
			.and_then(|headers| headers.get("Authorization").cloned())
			.flatten()
			.as_deref(),
		Some("Bearer auth-token")
	);
	assert_eq!(result.source.as_deref(), Some("ANTHROPIC_AUTH_TOKEN"));

	let mut models = models_with_auth(
		&[("ANTHROPIC_API_KEY", "key"), ("ANTHROPIC_OAUTH_TOKEN", "oauth-token")],
		&[],
	);
	models.set_provider(rusty_ai::providers::anthropic::anthropic_provider());
	let result = models.get_auth("anthropic", None).await.unwrap().unwrap();
	assert_eq!(result.auth.api_key.as_deref(), Some("oauth-token"));
	assert_eq!(result.source.as_deref(), Some("ANTHROPIC_OAUTH_TOKEN"));
}

#[tokio::test]
async fn bedrock_login_and_resolution() {
	let provider = rusty_ai::providers::amazon_bedrock::amazon_bedrock_provider();
	let auth = provider.auth().api_key.clone().expect("api key auth");
	let interaction = RecordingInteraction::new(vec!["bearer-token", "bedrock-token"]);
	let credential = auth.login(&interaction).await.unwrap();
	assert_eq!(credential.key.as_deref(), Some("bedrock-token"));

	let interaction = RecordingInteraction::new(vec!["aws-profile", "work"]);
	let profile_credential = auth.login(&interaction).await.unwrap();
	assert_eq!(
		profile_credential
			.env
			.as_ref()
			.and_then(|env| env.get("AWS_PROFILE"))
			.map(String::as_str),
		Some("work")
	);
	assert!(
		matches!(interaction.events().first(), Some(rusty_ai::auth::types::AuthEvent::Info { links, .. }) if links[0].label.as_deref() == Some("AWS credential provider chain"))
	);

	let resolved = auth
		.resolve(
			&FakeAuthContext::new(&[], &[]),
			Some(&profile_credential),
			&CancellationToken::new(),
		)
		.await
		.unwrap()
		.unwrap();
	assert_eq!(resolved.env, profile_credential.env);
	assert_eq!(resolved.source.as_deref(), Some("stored credential"));

	let mut configured = models_with_auth(&[("AWS_PROFILE", "dev")], &[]);
	configured.set_provider(provider.clone());
	let result = configured.get_auth("amazon-bedrock", None).await.unwrap().unwrap();
	assert_eq!(result.auth, ModelAuth::default());
	assert_eq!(result.source.as_deref(), Some("AWS_PROFILE"));
	let mut unconfigured = models_with_auth(&[], &[]);
	unconfigured.set_provider(provider);
	assert!(unconfigured.get_auth("amazon-bedrock", None).await.unwrap().is_none());
}

#[tokio::test]
async fn cloudflare_auth_requires_scoped_config() {
	let workers = rusty_ai::providers::cloudflare_workers_ai::cloudflare_workers_ai_provider();
	let mut missing_account = models_with_auth(&[("CLOUDFLARE_API_KEY", "cf-key")], &[]);
	missing_account.set_provider(workers.clone());
	assert!(
		missing_account
			.get_auth("cloudflare-workers-ai", None)
			.await
			.unwrap()
			.is_none()
	);
	let mut configured = models_with_auth(
		&[
			("CLOUDFLARE_API_KEY", "cf-key"),
			("CLOUDFLARE_ACCOUNT_ID", "account-id"),
		],
		&[],
	);
	configured.set_provider(workers);
	let result = configured
		.get_auth("cloudflare-workers-ai", None)
		.await
		.unwrap()
		.unwrap();
	assert_eq!(result.auth.api_key.as_deref(), Some("cf-key"));
	assert_eq!(
		result
			.env
			.as_ref()
			.and_then(|env| env.get("CLOUDFLARE_ACCOUNT_ID"))
			.map(String::as_str),
		Some("account-id")
	);

	let gateway = rusty_ai::providers::cloudflare_ai_gateway::cloudflare_ai_gateway_provider();
	let mut missing_gateway = models_with_auth(
		&[
			("CLOUDFLARE_API_KEY", "cf-key"),
			("CLOUDFLARE_ACCOUNT_ID", "account-id"),
		],
		&[],
	);
	missing_gateway.set_provider(gateway.clone());
	assert!(
		missing_gateway
			.get_auth("cloudflare-ai-gateway", None)
			.await
			.unwrap()
			.is_none()
	);
	let mut configured = models_with_auth(
		&[
			("CLOUDFLARE_API_KEY", "cf-key"),
			("CLOUDFLARE_ACCOUNT_ID", "account-id"),
			("CLOUDFLARE_GATEWAY_ID", "gateway-id"),
		],
		&[],
	);
	configured.set_provider(gateway);
	let result = configured
		.get_auth("cloudflare-ai-gateway", None)
		.await
		.unwrap()
		.unwrap();
	let headers = result.auth.headers.expect("headers");
	assert_eq!(
		headers.get("cf-aig-authorization").and_then(|v| v.as_deref()),
		Some("Bearer cf-key")
	);
	assert_eq!(headers.get("Authorization"), Some(&None));
	assert_eq!(headers.get("x-api-key"), Some(&None));
	let env = result.env.expect("env");
	assert_eq!(env.get("CLOUDFLARE_ACCOUNT_ID").map(String::as_str), Some("account-id"));
	assert_eq!(env.get("CLOUDFLARE_GATEWAY_ID").map(String::as_str), Some("gateway-id"));
}

#[tokio::test]
async fn vertex_login_and_adc_resolution() {
	let provider = rusty_ai::providers::google_vertex::google_vertex_provider();
	let auth = provider.auth().api_key.clone().expect("api key auth");
	let interaction = RecordingInteraction::new(vec!["api-key", "vertex-key"]);
	let credential = auth.login(&interaction).await.unwrap();
	assert_eq!(credential.key.as_deref(), Some("vertex-key"));
	let interaction = RecordingInteraction::new(vec!["adc", "project-id", "us-central1"]);
	let adc_credential = auth.login(&interaction).await.unwrap();
	assert_eq!(
		adc_credential
			.env
			.as_ref()
			.and_then(|env| env.get("GOOGLE_CLOUD_PROJECT"))
			.map(String::as_str),
		Some("project-id")
	);
	assert_eq!(
		adc_credential
			.env
			.as_ref()
			.and_then(|env| env.get("GOOGLE_CLOUD_LOCATION"))
			.map(String::as_str),
		Some("us-central1")
	);
	assert!(
		matches!(interaction.events().first(), Some(rusty_ai::auth::types::AuthEvent::Info { links, .. }) if links[0].label.as_deref() == Some("Application Default Credentials"))
	);

	let resolved = auth
		.resolve(
			&FakeAuthContext::new(&[], &["~/.config/gcloud/application_default_credentials.json"]),
			Some(&adc_credential),
			&CancellationToken::new(),
		)
		.await
		.unwrap()
		.unwrap();
	assert_eq!(resolved.auth, ModelAuth::default());
	assert_eq!(resolved.env, adc_credential.env);

	let adc = "~/.config/gcloud/application_default_credentials.json";
	let mut configured = models_with_auth(
		&[
			("GOOGLE_CLOUD_PROJECT", "proj"),
			("GOOGLE_CLOUD_LOCATION", "us-central1"),
		],
		&[adc],
	);
	configured.set_provider(provider.clone());
	let result = configured.get_auth("google-vertex", None).await.unwrap().unwrap();
	assert_eq!(result.auth, ModelAuth::default());
	assert!(result.source.unwrap_or_default().contains("application default"));

	let mut partial = models_with_auth(&[("GOOGLE_CLOUD_PROJECT", "proj")], &[adc]);
	partial.set_provider(provider.clone());
	assert!(partial.get_auth("google-vertex", None).await.unwrap().is_none());
	let mut keyed = models_with_auth(&[("GOOGLE_CLOUD_API_KEY", "vertex-key")], &[]);
	keyed.set_provider(provider);
	let result = keyed.get_auth("google-vertex", None).await.unwrap().unwrap();
	assert_eq!(result.auth.api_key.as_deref(), Some("vertex-key"));
}

#[tokio::test]
async fn env_api_key_auth_precedence_and_login() {
	let auth = env_api_key_auth("Test key", &["FIRST_KEY", "SECOND_KEY"]);
	let stored = auth
		.resolve(
			&FakeAuthContext::new(&[("FIRST_KEY", "env")], &[]),
			Some(&ApiKeyCredential {
				key: Some(String::from("stored")),
				env: None,
			}),
			&CancellationToken::new(),
		)
		.await
		.unwrap()
		.unwrap();
	assert_eq!(stored.auth.api_key.as_deref(), Some("stored"));
	assert_eq!(stored.source.as_deref(), Some("stored credential"));
	let second = auth
		.resolve(
			&FakeAuthContext::new(&[("SECOND_KEY", "second")], &[]),
			None,
			&CancellationToken::new(),
		)
		.await
		.unwrap()
		.unwrap();
	assert_eq!(second.auth.api_key.as_deref(), Some("second"));
	assert_eq!(second.source.as_deref(), Some("SECOND_KEY"));
	assert!(
		auth.resolve(&FakeAuthContext::new(&[], &[]), None, &CancellationToken::new())
			.await
			.unwrap()
			.is_none()
	);
	let interaction = RecordingInteraction::new(vec!["entered-key"]);
	let credential = auth.login(&interaction).await.unwrap();
	assert_eq!(credential.key.as_deref(), Some("entered-key"));
	assert!(matches!(
		interaction.prompts().first(),
		Some(rusty_ai::auth::types::AuthPrompt::Secret { .. })
	));
}

#[tokio::test]
async fn oauth_descriptors_and_to_auth_helpers() {
	let openai = rusty_ai::providers::openai::openai_provider();
	let oauth = openai.auth().oauth.clone().unwrap();
	assert_eq!(oauth.name(), "OpenAI (ChatGPT subscription)");
	assert!(oauth.is_subscription());
	assert_eq!(oauth.login_label(), Some("Sign in with ChatGPT"));
	let credential = OAuthCredential {
		access: String::from("token"),
		refresh: String::from("r"),
		expires: 0.0,
		extra: serde_json::Map::new(),
	};
	assert_eq!(
		oauth.to_auth(&credential).await.unwrap(),
		ModelAuth {
			api_key: Some(String::from("token")),
			headers: None,
			base_url: None,
		}
	);

	let openrouter = rusty_ai::providers::openrouter::openrouter_provider();
	let oauth = openrouter.auth().oauth.clone().unwrap();
	assert!(!oauth.is_subscription());
	assert_eq!(
		oauth.refresh(&credential, &CancellationToken::new()).await.unwrap(),
		credential
	);

	let copilot = rusty_ai::providers::github_copilot::github_copilot_provider();
	let oauth = copilot.auth().oauth.clone().unwrap();
	let access = "tid=abc;exp=123;proxy-ep=proxy.enterprise.example;rest";
	let auth = oauth
		.to_auth(&OAuthCredential {
			access: access.to_string(),
			..credential.clone()
		})
		.await
		.unwrap();
	assert_eq!(auth.api_key.as_deref(), Some(access));
	assert_eq!(auth.base_url.as_deref(), Some("https://api.enterprise.example"));

	let kimi = rusty_ai::providers::kimi_coding::kimi_coding_provider();
	let oauth = kimi.auth().oauth.clone().unwrap();
	assert!(oauth.is_subscription());
	let auth = oauth.to_auth(&credential).await.unwrap();
	assert_eq!(
		auth.headers
			.as_ref()
			.and_then(|headers| headers.get("Authorization").cloned())
			.flatten()
			.as_deref(),
		Some("Bearer token")
	);
}

#[tokio::test]
async fn resolves_stored_oauth_credentials_through_models() {
	let credentials = Arc::new(InMemoryCredentialStore::new());
	credentials
		.modify("anthropic", &mut |_| {
			Ok(Some(Credential::OAuth(OAuthCredential {
				access: String::from("oauth-access-token"),
				refresh: String::from("r"),
				expires: (rusty_ai::utils::diagnostics::now_ms() + 10 * 60_000) as f64,
				extra: serde_json::Map::new(),
			})))
		})
		.unwrap();
	let mut models = Models::with_options(ModelsOptions {
		credentials: Some(credentials.clone()),
		..ModelsOptions::default()
	});
	models.set_provider(rusty_ai::providers::anthropic::anthropic_provider());
	let result = models.get_auth("anthropic", None).await.unwrap().unwrap();
	assert_eq!(result.auth.api_key.as_deref(), Some("oauth-access-token"));
	assert_eq!(result.source.as_deref(), Some("OAuth"));

	let credentials = Arc::new(InMemoryCredentialStore::new());
	let access = "tid=abc;exp=123;proxy-ep=proxy.business.githubcopilot.com;rest";
	credentials
		.modify("github-copilot", &mut |_| {
			Ok(Some(Credential::OAuth(OAuthCredential {
				access: access.to_string(),
				refresh: String::from("r"),
				expires: (rusty_ai::utils::diagnostics::now_ms() + 10 * 60_000) as f64,
				extra: serde_json::Map::new(),
			})))
		})
		.unwrap();
	let mut models = Models::with_options(ModelsOptions {
		credentials: Some(credentials),
		..ModelsOptions::default()
	});
	models.set_provider(rusty_ai::providers::github_copilot::github_copilot_provider());
	let result = models.get_auth("github-copilot", None).await.unwrap().unwrap();
	assert_eq!(result.auth.api_key.as_deref(), Some(access));
	assert_eq!(
		result.auth.base_url.as_deref(),
		Some("https://api.business.githubcopilot.com")
	);
}

#[tokio::test]
async fn create_provider_dispatches_by_model_api() {
	let calls = Arc::new(Mutex::new(Vec::new()));
	let mut by_api = indexmap::IndexMap::new();
	by_api.insert(String::from("api-a"), recording_streams("a", calls.clone()));
	by_api.insert(String::from("api-b"), recording_streams("b", calls.clone()));
	let provider = create_provider(CreateProviderOptions {
		id: String::from("mixed"),
		auth: ambient_auth(),
		models: vec![
			test_model("mixed", "api-a", "model-a"),
			test_model("mixed", "api-b", "model-b"),
		],
		api: Some(ProviderApi::ByApi(by_api)),
		..CreateProviderOptions::default()
	})
	.unwrap();
	let mut models = Models::new();
	models.set_provider(provider);
	models
		.complete_simple(&test_model("mixed", "api-a", "model-a"), user_context(), None)
		.await;
	models
		.complete_simple(&test_model("mixed", "api-b", "model-b"), user_context(), None)
		.await;
	assert_eq!(calls.lock().unwrap().as_slice(), ["a:model-a", "b:model-b"]);
}

#[tokio::test]
async fn create_provider_merges_provider_resolved_env_and_request_overrides() {
	let captured_env: Arc<Mutex<Option<BTreeMap<String, String>>>> = Arc::new(Mutex::new(None));
	let captured_key: Arc<Mutex<Option<String>>> = Arc::new(Mutex::new(None));
	let model = test_model("env-provider", "api-a", "model-a");
	let mut provider_env = BTreeMap::new();
	provider_env.insert(String::from("PROVIDER_ONLY"), String::from("provider"));
	provider_env.insert(String::from("SHARED"), String::from("provider"));
	let auth = ProviderAuth {
		api_key: Some(Arc::new(StaticEnvAuth {
			name: String::from("Test"),
			api_key: Some(String::from("provider-key")),
			env: Some(provider_env),
		})),
		oauth: None,
	};
	let streams = provider_streams(
		{
			let captured_env = captured_env.clone();
			let captured_key = captured_key.clone();
			move |model, _context, options| {
				*captured_env.lock().unwrap() = options.env.clone();
				*captured_key.lock().unwrap() = options.api_key.clone();
				respond(model)
			}
		},
		{
			let captured_env = captured_env.clone();
			let captured_key = captured_key.clone();
			move |model, _context, options| {
				*captured_env.lock().unwrap() = options.stream.env.clone();
				*captured_key.lock().unwrap() = options.stream.api_key.clone();
				respond(model)
			}
		},
	);
	let provider = create_provider(CreateProviderOptions {
		id: String::from("env-provider"),
		auth,
		models: vec![model.clone()],
		api: Some(ProviderApi::Single(streams)),
		..CreateProviderOptions::default()
	})
	.unwrap();
	let mut models = Models::new();
	models.set_provider(provider);
	let mut request_env = BTreeMap::new();
	request_env.insert(String::from("REQUEST_ONLY"), String::from("request"));
	request_env.insert(String::from("SHARED"), String::from("request"));
	models
		.complete_simple(
			&model,
			user_context(),
			Some(SimpleStreamOptions {
				stream: StreamOptions {
					api_key: Some(String::from("request-key")),
					env: Some(request_env),
					..StreamOptions::default()
				},
				..SimpleStreamOptions::default()
			}),
		)
		.await;
	assert_eq!(captured_key.lock().unwrap().as_deref(), Some("request-key"));
	let env = captured_env.lock().unwrap().clone().expect("env");
	assert_eq!(env.get("PROVIDER_ONLY").map(String::as_str), Some("provider"));
	assert_eq!(env.get("REQUEST_ONLY").map(String::as_str), Some("request"));
	assert_eq!(env.get("SHARED").map(String::as_str), Some("request"));
}

#[tokio::test]
async fn create_provider_errors_for_unknown_api() {
	let calls = Arc::new(Mutex::new(Vec::new()));
	let mut by_api = indexmap::IndexMap::new();
	by_api.insert(String::from("api-a"), recording_streams("a", calls));
	let provider = create_provider(CreateProviderOptions {
		id: String::from("mixed"),
		auth: ambient_auth(),
		models: vec![test_model("mixed", "api-a", "model-a")],
		api: Some(ProviderApi::ByApi(by_api)),
		..CreateProviderOptions::default()
	})
	.unwrap();
	let message = provider
		.stream_simple(
			&test_model("mixed", "api-ghost", "model-x"),
			normalize_context(&Context::default()),
			SimpleStreamOptions::default(),
		)
		.result()
		.await;
	assert_eq!(message.stop_reason, StopReason::Error);
	assert!(message.error_message.unwrap().contains("no API implementation"));
}

#[tokio::test]
async fn faux_deferred_submit_poll_and_redeem() {
	let faux = faux_provider(FauxProviderOptions {
		deferred: FauxDeferredOptions {
			pending_fetches: Some(1),
			poll_after_ms: Some(25.0),
		},
		..FauxProviderOptions::default()
	});
	let mut models = Models::new();
	models.set_provider(Arc::new(faux.provider()));
	faux.set_responses(vec![rusty_ai::providers::faux::FauxResponseStep::Message(
		faux_assistant_message(vec![faux_text("ready")], FauxMessageOptions::default()),
	)]);
	let model = faux.get_model();
	let mut submission = models.stream_simple(
		&model,
		user_context(),
		Some(SimpleStreamOptions {
			deferred: Some(DeferredRequest::Window {
				window: Some(String::from("1h")),
			}),
			..SimpleStreamOptions::default()
		}),
	);
	let mut event_types = Vec::new();
	while let Some(event) = submission.next().await {
		event_types.push(match event {
			AssistantMessageEvent::Start { .. } => "start",
			AssistantMessageEvent::Done { .. } => "done",
			AssistantMessageEvent::Error { .. } => "error",
			_ => "other",
		});
	}
	assert_eq!(event_types, vec!["start", "done"]);
	let deferred = submission.result().await;
	assert_eq!(deferred.stop_reason, StopReason::Deferred);
	assert!(deferred.content.is_empty());
	let handle = deferred.deferred.clone().expect("deferred handle");
	assert_eq!(handle.provider, model.provider);
	assert_eq!(handle.model_id, model.id);
	assert_eq!(handle.api, model.api);
	assert_eq!(handle.poll_after_ms, Some(25.0));

	let pending = models.fetch_deferred(&model, handle.clone(), None).await;
	assert_eq!(pending.stop_reason, StopReason::Deferred);
	assert_eq!(pending.deferred, Some(handle.clone()));
	let ready = models
		.fetch_deferred(
			&model,
			handle.clone(),
			Some(DeferredFetchOptions {
				stream: StreamOptions::default(),
				wait: Some(0.0),
			}),
		)
		.await;
	assert_eq!(ready.stop_reason, StopReason::Stop);
	assert_eq!(ready.content, vec![faux_text("ready")]);
	assert!(ready.usage.total_tokens > 0.0);
	let state = faux.state();
	assert_eq!(state.call_count, 1);
	assert_eq!(state.deferred_fetch_count, 2);
}

#[tokio::test]
async fn faux_deferred_cancellation_records_and_fails_fetch() {
	let faux = faux_provider(FauxProviderOptions::default());
	let mut models = Models::new();
	models.set_provider(Arc::new(faux.provider()));
	faux.set_responses(vec![rusty_ai::providers::faux::FauxResponseStep::Message(
		faux_assistant_message(vec![faux_text("cancelled")], FauxMessageOptions::default()),
	)]);
	let model = faux.get_model();
	let submission = models
		.complete_simple(
			&model,
			user_context(),
			Some(SimpleStreamOptions {
				deferred: Some(DeferredRequest::Bool(true)),
				..SimpleStreamOptions::default()
			}),
		)
		.await;
	let handle = submission.deferred.expect("handle");
	models.cancel_deferred(&model, handle.clone(), None).await.unwrap();
	assert_eq!(faux.state().cancelled_deferred, vec![handle.clone()]);
	let cancelled = models.fetch_deferred(&model, handle, None).await;
	assert_eq!(cancelled.stop_reason, StopReason::Error);
	assert!(cancelled.error_message.unwrap().contains("was cancelled"));
}

#[tokio::test]
async fn newer_dynamic_refresh_supersedes_older_network_work() {
	let fetches = Arc::new(AtomicUsize::new(0));
	let (started_sender, started_rx) = tokio::sync::oneshot::channel::<()>();
	let started = Arc::new(Mutex::new(Some(started_sender)));
	let (finish_tx, finish_receiver) = tokio::sync::oneshot::channel::<()>();
	let finish = Arc::new(tokio::sync::Mutex::new(Some(finish_receiver)));
	let fetches_for_fetch = fetches.clone();
	let started_for_fetch = started.clone();
	let finish_for_fetch = finish.clone();
	let fetch_models: Arc<
		dyn Fn(
				rusty_ai::models::RefreshModelsContext,
			)
				-> futures::future::BoxFuture<'static, Result<Vec<Model>, rusty_ai::utils::models_error::ModelsError>>
			+ Send
			+ Sync,
	> = Arc::new(move |_context| {
		let fetches = fetches_for_fetch.clone();
		let started = started_for_fetch.clone();
		let finish = finish_for_fetch.clone();
		Box::pin(async move {
			let current = fetches.fetch_add(1, Ordering::SeqCst) + 1;
			if current == 1 {
				if let Some(sender) = started.lock().unwrap().take() {
					let _ = sender.send(());
				}
				let mut guard = finish.lock().await;
				if let Some(receiver) = guard.take() {
					let _ = receiver.await;
				}
			}
			Ok(vec![test_model("dynamic", "api-a", &format!("listed-{current}"))])
		})
	});
	let calls = Arc::new(Mutex::new(Vec::new()));
	let mut by_api = indexmap::IndexMap::new();
	by_api.insert(String::from("api-a"), recording_streams("a", calls));
	let provider = create_provider(CreateProviderOptions {
		id: String::from("dynamic"),
		auth: ambient_auth(),
		models: Vec::new(),
		api: Some(ProviderApi::ByApi(by_api)),
		fetch_models: Some(fetch_models),
		..CreateProviderOptions::default()
	})
	.unwrap();
	let store = Arc::new(InMemoryModelsStore::new());
	let mut models = Models::with_options(ModelsOptions {
		models_store: Some(store.clone()),
		..ModelsOptions::default()
	});
	models.set_provider(provider);
	let models = Arc::new(models);
	assert!(models.get_provider("dynamic").unwrap().get_models().is_empty());

	let first_models = models.clone();
	let first = tokio::spawn(async move {
		first_models
			.refresh(rusty_ai::models::ModelsRefreshOptions {
				providers: Some(vec![String::from("dynamic")]),
				..rusty_ai::models::ModelsRefreshOptions::default()
			})
			.await
	});
	started_rx.await.unwrap();
	let second = models
		.refresh(rusty_ai::models::ModelsRefreshOptions {
			providers: Some(vec![String::from("dynamic")]),
			..rusty_ai::models::ModelsRefreshOptions::default()
		})
		.await;
	assert!(!second.aborted);
	assert!(second.errors.is_empty());
	let first = first.await.unwrap();
	assert!(!first.aborted);
	assert_eq!(fetches.load(Ordering::SeqCst), 2);
	let provider_models = models.get_provider("dynamic").unwrap().get_models();
	assert_eq!(
		provider_models.iter().map(|model| model.id.clone()).collect::<Vec<_>>(),
		vec![String::from("listed-2")]
	);
	let entry = store
		.read(
			"dynamic",
			&rusty_ai::models_store::ModelsStoreOperationOptions::default(),
		)
		.unwrap()
		.unwrap();
	assert_eq!(entry.models[0].id, "listed-2");
	let _ = finish_tx.send(());
	tokio::time::sleep(std::time::Duration::from_millis(10)).await;
	let entry = store
		.read(
			"dynamic",
			&rusty_ai::models_store::ModelsStoreOperationOptions::default(),
		)
		.unwrap()
		.unwrap();
	assert_eq!(entry.models[0].id, "listed-2");
}
