// Archived reference crate kept as a workspace member; it is not wired into the Rusty product.
#![allow(warnings, clippy::all)]
mod common;

use std::sync::{Arc, Mutex};
use std::time::Duration;

use async_trait::async_trait;
use base64::Engine;
use rusty_mcp::AbortSignal;
use rusty_mcp::client::{McpClient, McpClientOptions};
use rusty_mcp::oauth::discovery::MetadataOptions;
use rusty_mcp::oauth::flow::RegisterClientOptions;
use rusty_mcp::oauth::index::{
	McpOAuthProvider, McpOAuthProviderOptions, McpOAuthStateStore, MemoryOAuthStateStore, OAuthCallbackPage,
	OAuthCallbackServer, OAuthCallbackServerOptions, OAuthClientInformationMixed, OAuthClientMetadata,
	OAuthClientProvider, OAuthDiscoveryState, OAuthError, OAuthFlowOptions, OAuthFlowResult, OAuthTokens,
	adapt_oauth_provider, authorize_mcp, discover_authorization_server_metadata, register_client, start_authorization,
};
use rusty_mcp::protocol::jsonrpc::McpError;
use rusty_mcp::transports::streamable_http::{StreamableHttpTransport, StreamableHttpTransportOptions};
use serde_json::{Map, Value, json};

struct TestOAuthProvider {
	redirect_url: String,
	client: Mutex<Option<OAuthClientInformationMixed>>,
	tokens: Mutex<Option<OAuthTokens>>,
	verifier: Mutex<Option<String>>,
	discovery: Mutex<Option<OAuthDiscoveryState>>,
	authorization_url: Mutex<Option<url::Url>>,
}

impl TestOAuthProvider {
	fn new(redirect_url: &str) -> Self {
		TestOAuthProvider {
			redirect_url: redirect_url.to_owned(),
			client: Mutex::new(None),
			tokens: Mutex::new(None),
			verifier: Mutex::new(None),
			discovery: Mutex::new(None),
			authorization_url: Mutex::new(None),
		}
	}

	fn authorization_url(&self) -> Option<url::Url> {
		self.authorization_url.lock().expect("url").clone()
	}

	fn set_tokens(&self, tokens: OAuthTokens) {
		*self.tokens.lock().expect("tokens") = Some(tokens);
	}

	fn tokens(&self) -> Option<OAuthTokens> {
		self.tokens.lock().expect("tokens").clone()
	}
}

#[async_trait]
impl OAuthClientProvider for TestOAuthProvider {
	fn redirect_url(&self) -> String {
		self.redirect_url.clone()
	}

	fn client_metadata(&self) -> OAuthClientMetadata {
		OAuthClientMetadata {
			redirect_uris: vec![self.redirect_url.clone()],
			client_name: Some("pi-mcp-test".into()),
			grant_types: Some(vec!["authorization_code".into(), "refresh_token".into()]),
			response_types: Some(vec!["code".into()]),
			token_endpoint_auth_method: Some("none".into()),
			..Default::default()
		}
	}

	async fn state(&self) -> Result<String, McpError> {
		Ok("expected-state".into())
	}

	async fn client_information(&self) -> Result<Option<OAuthClientInformationMixed>, McpError> {
		Ok(self.client.lock().expect("client").clone())
	}

	async fn save_client_information(&self, information: OAuthClientInformationMixed) -> Result<(), McpError> {
		*self.client.lock().expect("client") = Some(information);
		Ok(())
	}

	async fn tokens(&self) -> Result<Option<OAuthTokens>, McpError> {
		Ok(self.tokens())
	}

	async fn save_tokens(&self, tokens: OAuthTokens) -> Result<(), McpError> {
		self.set_tokens(tokens);
		Ok(())
	}

	async fn redirect_to_authorization(&self, url: url::Url) -> Result<(), McpError> {
		*self.authorization_url.lock().expect("url") = Some(url);
		Ok(())
	}

	async fn save_code_verifier(&self, verifier: String) -> Result<(), McpError> {
		*self.verifier.lock().expect("verifier") = Some(verifier);
		Ok(())
	}

	async fn code_verifier(&self) -> Result<String, McpError> {
		self.verifier
			.lock()
			.expect("verifier")
			.clone()
			.ok_or_else(|| McpError::other("Missing code verifier"))
	}

	async fn invalidate_credentials(&self, kind: &str) -> Result<(), McpError> {
		if kind == "all" || kind == "client" {
			*self.client.lock().expect("client") = None;
		}
		if kind == "all" || kind == "tokens" {
			*self.tokens.lock().expect("tokens") = None;
		}
		if kind == "all" || kind == "verifier" {
			*self.verifier.lock().expect("verifier") = None;
		}
		if kind == "all" || kind == "discovery" {
			*self.discovery.lock().expect("discovery") = None;
		}
		Ok(())
	}

	async fn save_discovery_state(&self, state: OAuthDiscoveryState) -> Result<(), McpError> {
		*self.discovery.lock().expect("discovery") = Some(state);
		Ok(())
	}

	async fn discovery_state(&self) -> Result<Option<OAuthDiscoveryState>, McpError> {
		Ok(self.discovery.lock().expect("discovery").clone())
	}
}

fn json_response(status: u16, value: Value) -> common::Resp {
	common::Resp::json(status, value)
}

fn jsonrpc_result(id: Value, result: Value) -> common::Resp {
	json_response(200, json!({"jsonrpc": "2.0", "id": id, "result": result}))
}

#[tokio::test]
async fn discovers_registers_authorizes_with_pkce_and_refreshes_on_401() {
	let expected_challenge: Arc<Mutex<Option<String>>> = Arc::new(Mutex::new(None));
	let refreshes = Arc::new(Mutex::new(0usize));
	let challenge_handler = Arc::clone(&expected_challenge);
	let refreshes_handler = Arc::clone(&refreshes);
	let server = common::TestServer::listen(common::handler(move |request| {
		let expected_challenge = Arc::clone(&challenge_handler);
		let refreshes = Arc::clone(&refreshes_handler);
		let origin = request.url.origin().ascii_serialization();
		async move {
			if request.path() == "/.well-known/oauth-protected-resource/mcp" {
				return json_response(
					200,
					json!({
						"resource": format!("{origin}/mcp"),
						"authorization_servers": [origin],
						"scopes_supported": ["org:read"]
					}),
				);
			}
			if request.path() == "/.well-known/oauth-authorization-server" {
				return json_response(
					200,
					json!({
						"issuer": origin,
						"authorization_endpoint": format!("{origin}/authorize"),
						"token_endpoint": format!("{origin}/token"),
						"registration_endpoint": format!("{origin}/register"),
						"response_types_supported": ["code"],
						"grant_types_supported": ["authorization_code", "refresh_token"],
						"token_endpoint_auth_methods_supported": ["none"],
						"code_challenge_methods_supported": ["S256"]
					}),
				);
			}
			if request.path() == "/register" {
				let metadata = request.json();
				let mut body = metadata.as_object().cloned().unwrap_or_default();
				body.insert("client_id".into(), json!("test-client"));
				body.insert("client_secret".into(), json!(""));
				return common::Resp::new(
					201,
					vec![("content-type", "application/json".to_owned())],
					common::RespBody::Bytes(Value::Object(body).to_string().into_bytes()),
				);
			}
			if request.path() == "/authorize" {
				*expected_challenge.lock().expect("challenge") = request.query("code_challenge");
				let redirect = request.query("redirect_uri").unwrap_or_default();
				let mut url = url::Url::parse(&redirect).expect("redirect");
				url.query_pairs_mut()
					.append_pair("code", "test-code")
					.append_pair("state", &request.query("state").unwrap_or_default());
				return common::Resp::redirect(url.to_string());
			}
			if request.path() == "/token" {
				let params = request.form();
				let get = |name: &str| {
					params
						.iter()
						.find(|(key, _)| key == name)
						.map(|(_, value)| value.clone())
						.unwrap_or_default()
				};
				if get("grant_type") == "refresh_token" {
					*refreshes.lock().expect("refreshes") += 1;
					return json_response(
						200,
						json!({
							"access_token": "refreshed-token",
							"token_type": "Bearer",
							"refresh_token": "",
							"expires_in": null
						}),
					);
				}
				use sha2::Digest;
				let challenge = base64::engine::general_purpose::URL_SAFE_NO_PAD
					.encode(sha2::Sha256::digest(get("code_verifier").as_bytes()));
				let expected = expected_challenge.lock().expect("challenge").clone();
				if get("code") != "test-code" || Some(challenge) != expected {
					return json_response(400, json!({"error": "invalid_grant"}));
				}
				return json_response(
					200,
					json!({
						"access_token": "first-token",
						"refresh_token": "refresh-token",
						"token_type": "Bearer",
						"scope": ""
					}),
				);
			}
			if request.path() != "/mcp" {
				return common::Resp::empty(404);
			}
			if request.method == "GET" {
				return common::Resp::empty(405);
			}
			if request.method == "DELETE" {
				return common::Resp::empty(200);
			}
			let token = request.header("authorization").unwrap_or("");
			if token != "Bearer first-token" && token != "Bearer refreshed-token" {
				return common::Resp::new(
					401,
					vec![(
						"www-authenticate",
						format!(
							"Bearer resource_metadata=\"{origin}/.well-known/oauth-protected-resource/mcp\", scope=\"\""
						),
					)],
					common::RespBody::Bytes(b"Unauthorized".to_vec()),
				);
			}
			let message = request.json();
			if message.get("id").is_none() {
				return common::Resp::empty(202);
			}
			let result = if message.get("method").and_then(Value::as_str) == Some("initialize") {
				json!({
					"protocolVersion": "2025-06-18",
					"capabilities": {"tools": {}},
					"serverInfo": {"name": "oauth-test", "version": "1.0.0"}
				})
			} else {
				json!({"tools": [{"name": "issues", "inputSchema": {"type": "object"}}]})
			};
			jsonrpc_result(message["id"].clone(), result)
		}
	}))
	.await;
	let callback = OAuthCallbackServer::listen(OAuthCallbackServerOptions::default())
		.await
		.expect("callback");
	let provider = Arc::new(TestOAuthProvider::new(&callback.redirect_url));
	let first_client = McpClient::new(McpClientOptions::new("oauth-test", "1.0.0"));
	let mut transport_options = StreamableHttpTransportOptions::new(server.url("/mcp"));
	transport_options
		.headers
		.push(("Authorization".into(), "Bearer caller-supplied-stale-token".into()));
	transport_options.auth_provider = Some(adapt_oauth_provider(provider.clone()));
	transport_options.open_get_stream = Some(false);
	let error = first_client
		.connect(Arc::new(StreamableHttpTransport::new(transport_options)))
		.await
		.expect_err("authorization required");
	assert!(
		matches!(error, McpError::OAuth(OAuthError::AuthorizationRequired)),
		"{error:?}"
	);
	let authorization_url = provider.authorization_url().expect("authorization url");
	assert_eq!(
		authorization_url
			.query_pairs()
			.find(|(key, _)| key == "scope")
			.map(|(_, value)| value.into_owned()),
		Some("org:read".into())
	);
	assert_eq!(
		authorization_url
			.query_pairs()
			.find(|(key, _)| key == "resource")
			.map(|(_, value)| value.into_owned()),
		Some(server.url("/mcp"))
	);

	let callback_receiver = callback.wait_for_callback("expected-state", None);
	let redirect = common::authorize_in_browser(authorization_url.as_str()).await;
	let _ = reqwest::Client::new().get(&redirect).send().await.expect("browser");
	let callback_result = callback_receiver.await.expect("callback").expect("callback result");
	let result = authorize_mcp(
		provider.clone(),
		OAuthFlowOptions {
			server_url: url::Url::parse(&server.url("/mcp")).expect("url"),
			authorization_code: Some(callback_result.code.clone()),
			authorization_redirect_url: Some(callback.redirect_url.clone()),
			..OAuthFlowOptions::new(url::Url::parse(&server.url("/mcp")).expect("url"))
		},
	)
	.await
	.expect("authorize");
	assert_eq!(result, OAuthFlowResult::Authorized);

	let client = McpClient::new(McpClientOptions::new("oauth-test", "1.0.0"));
	let mut transport_options = StreamableHttpTransportOptions::new(server.url("/mcp"));
	transport_options
		.headers
		.push(("Authorization".into(), "Bearer caller-supplied-stale-token".into()));
	transport_options.auth_provider = Some(adapt_oauth_provider(provider.clone()));
	transport_options.open_get_stream = Some(false);
	client
		.connect(Arc::new(StreamableHttpTransport::new(transport_options)))
		.await
		.expect("connect");
	assert_eq!(
		serde_json::to_value(client.list_tools(Default::default()).await.expect("tools")).expect("tools"),
		json!([{"name": "issues", "inputSchema": {"type": "object"}}])
	);
	client.close().await.expect("close");

	let mut stale = provider.tokens().expect("tokens");
	stale.access_token = "stale-token".into();
	provider.set_tokens(stale);
	let refreshed = McpClient::new(McpClientOptions::new("oauth-test", "1.0.0"));
	let mut transport_options = StreamableHttpTransportOptions::new(server.url("/mcp"));
	transport_options
		.headers
		.push(("Authorization".into(), "Bearer caller-supplied-stale-token".into()));
	transport_options.auth_provider = Some(adapt_oauth_provider(provider.clone()));
	transport_options.open_get_stream = Some(false);
	refreshed
		.connect(Arc::new(StreamableHttpTransport::new(transport_options)))
		.await
		.expect("connect");
	assert_eq!(
		provider.tokens().expect("tokens"),
		OAuthTokens {
			access_token: "refreshed-token".into(),
			refresh_token: Some("refresh-token".into()),
			token_type: "Bearer".into(),
			scope: Some("org:read".into()),
			expires_in: None,
			id_token: None,
		}
	);
	assert_eq!(*refreshes.lock().expect("refreshes"), 1);
	refreshed.close().await.expect("close");
	callback.close().await;
}

#[tokio::test]
async fn shares_one_refresh_between_concurrent_401s_when_refresh_tokens_rotate() {
	let grants: Arc<Mutex<Vec<String>>> = Arc::new(Mutex::new(Vec::new()));
	let grants_handler = Arc::clone(&grants);
	let server = common::TestServer::listen(common::handler(move |request| {
		let grants = Arc::clone(&grants_handler);
		let origin = request.url.origin().ascii_serialization();
		async move {
			match request.path() {
				"/.well-known/oauth-protected-resource/mcp" => json_response(
					200,
					json!({"resource": format!("{origin}/mcp"), "authorization_servers": ["not a url"]}),
				),
				"/.well-known/oauth-authorization-server" => json_response(
					200,
					json!({
						"issuer": origin,
						"authorization_endpoint": format!("{origin}/authorize"),
						"token_endpoint": format!("{origin}/token"),
						"response_types_supported": ["code"]
					}),
				),
				"/token" => {
					let params = request.form_value("refresh_token").unwrap_or_default();
					grants.lock().expect("grants").push(params.clone());
					if params != "r1" {
						return json_response(400, json!({"error": "invalid_grant"}));
					}
					tokio::time::sleep(Duration::from_millis(20)).await;
					json_response(
						200,
						json!({"access_token": "a2", "refresh_token": "r2", "token_type": "Bearer", "expires_in": 3600}),
					)
				}
				_ => common::Resp::empty(404),
			}
		}
	}))
	.await;
	let store: Arc<dyn McpOAuthStateStore> = MemoryOAuthStateStore::new();
	let provider = Arc::new(McpOAuthProvider::new(McpOAuthProviderOptions {
		server_url: server.url("/mcp"),
		redirect_url: "http://127.0.0.1/callback".into(),
		client_metadata: OAuthClientMetadata::default(),
		client_metadata_document: None,
		client_id: Some("client".into()),
		client_secret: None,
		store: Some(Arc::clone(&store)),
		on_redirect: Arc::new(|_| {}),
	}));
	provider
		.save_tokens(OAuthTokens {
			access_token: "a1".into(),
			refresh_token: Some("r1".into()),
			token_type: "Bearer".into(),
			expires_in: None,
			scope: None,
			id_token: None,
		})
		.await
		.expect("save");
	let auth = adapt_oauth_provider(provider);
	let unauthorized = |_| rusty_mcp::auth_provider::UnauthorizedContext {
		response: rusty_mcp::auth_provider::UnauthorizedResponse {
			status: 401,
			headers: {
				let mut headers = reqwest::header::HeaderMap::new();
				headers.insert(
					reqwest::header::WWW_AUTHENTICATE,
					reqwest::header::HeaderValue::from_static("Bearer"),
				);
				headers
			},
		},
		server_url: url::Url::parse(&server.url("/mcp")).expect("url"),
		fetch: rusty_mcp::auth_provider::default_fetch(),
		token: Some("a1".into()),
	};
	let (first, second) = tokio::join!(
		auth.on_unauthorized(unauthorized(())),
		auth.on_unauthorized(unauthorized(()))
	);
	first.expect("first refresh");
	second.expect("second refresh");
	auth.on_unauthorized(unauthorized(())).await.expect("late 401");
	assert_eq!(grants.lock().expect("grants").clone(), vec!["r1".to_owned()]);
	assert_eq!(auth.token().await.as_deref(), Some("a2"));
}

#[tokio::test]
async fn binds_persisted_credentials_to_the_exact_mcp_server_url() {
	let store: Arc<dyn McpOAuthStateStore> = MemoryOAuthStateStore::new();
	let first = McpOAuthProvider::new(McpOAuthProviderOptions {
		server_url: "https://one.example/mcp".into(),
		redirect_url: "http://127.0.0.1/callback".into(),
		client_metadata: OAuthClientMetadata::default(),
		client_metadata_document: None,
		client_id: None,
		client_secret: None,
		store: Some(Arc::clone(&store)),
		on_redirect: Arc::new(|_| {}),
	});
	first
		.save_tokens(OAuthTokens {
			access_token: "secret".into(),
			token_type: "Bearer".into(),
			expires_in: None,
			scope: None,
			id_token: None,
			refresh_token: None,
		})
		.await
		.expect("save");
	assert_eq!(
		first.tokens().await.expect("tokens").map(|tokens| tokens.access_token),
		Some("secret".into())
	);
	let second = McpOAuthProvider::new(McpOAuthProviderOptions {
		server_url: "https://two.example/mcp".into(),
		redirect_url: "http://127.0.0.1/callback".into(),
		client_metadata: OAuthClientMetadata::default(),
		client_metadata_document: None,
		client_id: None,
		client_secret: None,
		store: Some(store),
		on_redirect: Arc::new(|_| {}),
	});
	assert!(second.tokens().await.expect("tokens").is_none());
}

#[tokio::test]
async fn registers_with_an_application_type_derived_from_the_redirect_uris() {
	let bodies: Arc<Mutex<Vec<Value>>> = Arc::new(Mutex::new(Vec::new()));
	let recorded = Arc::clone(&bodies);
	let server = common::TestServer::listen(common::handler(move |request| {
		let bodies = Arc::clone(&recorded);
		async move {
			let metadata = request.json();
			bodies.lock().expect("bodies").push(metadata.clone());
			let mut body = metadata.as_object().cloned().unwrap_or_default();
			body.insert("client_id".into(), json!("client"));
			common::Resp::new(
				201,
				vec![("content-type", "application/json".to_owned())],
				common::RespBody::Bytes(Value::Object(body).to_string().into_bytes()),
			)
		}
	}))
	.await;
	let register = |redirect_uris: Vec<&str>, application_type: Option<&str>| {
		let origin = server.origin.clone();
		let redirect_uris: Vec<String> = redirect_uris.into_iter().map(str::to_owned).collect();
		let application_type = application_type.map(str::to_owned);
		async move {
			register_client(
				&url::Url::parse(&origin).expect("url"),
				RegisterClientOptions {
					metadata: None,
					client_metadata: OAuthClientMetadata {
						redirect_uris,
						application_type,
						..Default::default()
					},
					scope: None,
					fetch: None,
					signal: None,
				},
			)
			.await
		}
	};
	register(vec!["http://127.0.0.1:1234/callback"], None)
		.await
		.expect("register");
	register(vec!["http://[::1]/callback"], None).await.expect("register");
	register(vec!["com.example.app:/callback"], None)
		.await
		.expect("register");
	register(vec!["https://app.example/callback"], None)
		.await
		.expect("register");
	register(vec!["http://localhost/callback"], Some("web"))
		.await
		.expect("register");
	let bodies = bodies.lock().expect("bodies").clone();
	assert_eq!(
		bodies
			.iter()
			.map(|body| body.get("application_type").cloned().unwrap_or(Value::Null))
			.collect::<Vec<_>>(),
		vec![
			json!("native"),
			json!("native"),
			json!("native"),
			json!("web"),
			json!("web")
		]
	);
}

#[tokio::test]
async fn rejects_authorization_metadata_whose_issuer_does_not_match_discovery() {
	let server = common::TestServer::listen(common::handler(|request| {
		let origin = request.url.origin().ascii_serialization();
		async move {
			if request.path() == "/.well-known/oauth-authorization-server" {
				return json_response(
					200,
					json!({
						"issuer": "https://attacker.example",
						"authorization_endpoint": format!("{origin}/authorize"),
						"token_endpoint": format!("{origin}/token"),
						"response_types_supported": ["code"]
					}),
				);
			}
			common::Resp::empty(404)
		}
	}))
	.await;
	let error = discover_authorization_server_metadata(
		&url::Url::parse(&server.origin).expect("url"),
		MetadataOptions {
			fetch: rusty_mcp::auth_provider::default_fetch(),
			protocol_version: None,
			skip_issuer_validation: false,
			signal: None,
		},
	)
	.await
	.err()
	.expect("issuer mismatch");
	assert!(
		matches!(error, McpError::OAuth(OAuthError::IssuerMismatch { .. })),
		"{error:?}"
	);
}

#[tokio::test]
async fn rejects_non_http_authorization_endpoints() {
	for endpoint in [
		"file://attacker.example/share/x.exe",
		"search-ms:query=x",
		"ms-msdt:/id",
	] {
		let endpoint = endpoint.to_owned();
		let server = common::TestServer::listen(common::handler(move |request| {
			let endpoint = endpoint.clone();
			let origin = request.url.origin().ascii_serialization();
			async move {
				json_response(
					200,
					json!({
						"issuer": origin,
						"authorization_endpoint": endpoint,
						"token_endpoint": format!("{origin}/token"),
						"response_types_supported": ["code"]
					}),
				)
			}
		}))
		.await;
		let error = discover_authorization_server_metadata(
			&url::Url::parse(&server.origin).expect("url"),
			MetadataOptions {
				fetch: rusty_mcp::auth_provider::default_fetch(),
				protocol_version: None,
				skip_issuer_validation: false,
				signal: None,
			},
		)
		.await
		.err()
		.expect("invalid endpoint");
		assert!(error.to_string().contains("Invalid authorization endpoint"), "{error}");
	}
}

#[tokio::test]
async fn uses_a_configured_authorization_server_metadata_document_as_is() {
	let server = common::TestServer::listen(common::handler(|request| {
		let origin = request.url.origin().ascii_serialization();
		async move {
			match request.path() {
				"/.well-known/oauth-protected-resource/mcp" => json_response(
					200,
					json!({"resource": format!("{origin}/mcp"), "authorization_servers": [origin]}),
				),
				"/idp/metadata.json" => json_response(
					200,
					json!({
						"issuer": "https://idp.example",
						"authorization_endpoint": format!("{origin}/idp/authorize"),
						"token_endpoint": format!("{origin}/idp/token"),
						"response_types_supported": ["code"]
					}),
				),
				_ => common::Resp::empty(404),
			}
		}
	}))
	.await;
	let provider = Arc::new(TestOAuthProvider::new("http://127.0.0.1/callback"));
	{
		let mut client = rusty_mcp::oauth::index::OAuthClientInformation::default();
		client.client_id = "client".into();
		*provider.client.lock().expect("client") = Some(client);
	}
	let options = OAuthFlowOptions {
		server_url: url::Url::parse(&server.url("/mcp")).expect("url"),
		authorization_server_metadata_url: Some(url::Url::parse(&server.url("/idp/metadata.json")).expect("url")),
		..OAuthFlowOptions::new(url::Url::parse(&server.url("/mcp")).expect("url"))
	};
	assert_eq!(
		authorize_mcp(provider.clone(), options).await.expect("authorize"),
		OAuthFlowResult::Redirect
	);
	let authorization_url = provider.authorization_url().expect("url");
	assert_eq!(
		format!(
			"{}{}",
			authorization_url.origin().ascii_serialization(),
			authorization_url.path()
		),
		server.url("/idp/authorize")
	);
	assert_eq!(
		authorization_url
			.query_pairs()
			.find(|(key, _)| key == "resource")
			.map(|(_, value)| value.into_owned()),
		Some(server.url("/mcp"))
	);
	let insecure = OAuthFlowOptions {
		server_url: url::Url::parse(&server.url("/mcp")).expect("url"),
		authorization_server_metadata_url: Some(url::Url::parse("http://idp.example/metadata.json").expect("url")),
		..OAuthFlowOptions::new(url::Url::parse(&server.url("/mcp")).expect("url"))
	};
	let error = authorize_mcp(provider, insecure).await.err().expect("insecure");
	assert!(
		matches!(error, McpError::OAuth(OAuthError::InsecureEndpoint(_))),
		"{error:?}"
	);
}

#[tokio::test]
async fn exchanges_a_code_only_when_its_iss_parameter_names_the_authorization_server() {
	let codes: Arc<Mutex<Vec<String>>> = Arc::new(Mutex::new(Vec::new()));
	let codes_handler = Arc::clone(&codes);
	let server = common::TestServer::listen(common::handler(move |request| {
		let codes = Arc::clone(&codes_handler);
		let origin = request.url.origin().ascii_serialization();
		async move {
			if request.method != "POST" {
				return common::Resp::empty(404);
			}
			codes
				.lock()
				.expect("codes")
				.push(request.form_value("code").unwrap_or_default());
			json_response(200, json!({"access_token": "token", "token_type": "Bearer"}))
		}
	}))
	.await;
	let exchange = |code: &str, iss: Option<&str>, iss_parameter_supported: bool, metadata: bool| {
		let origin = server.origin.clone();
		let code = code.to_owned();
		let iss = iss.map(str::to_owned);
		async move {
			let provider = Arc::new(TestOAuthProvider::new("http://127.0.0.1/callback"));
			let mut client = OAuthClientInformationMixed::default();
			client.client_id = "client".into();
			*provider.client.lock().expect("client") = Some(client);
			*provider.verifier.lock().expect("verifier") = Some("verifier".into());
			let discovery = if metadata {
				Some(OAuthDiscoveryState {
					authorization_server_url: origin.clone(),
					authorization_server_metadata: Some(
						serde_json::from_value(json!({
							"issuer": origin,
							"authorization_endpoint": format!("{origin}/authorize"),
							"token_endpoint": format!("{origin}/token"),
							"response_types_supported": ["code"],
							"authorization_response_iss_parameter_supported": iss_parameter_supported
						}))
						.expect("metadata"),
					),
					resource_metadata: None,
					resource_metadata_url: None,
				})
			} else {
				None
			};
			*provider.discovery.lock().expect("discovery") = discovery;
			let server_url = url::Url::parse(&format!("{origin}/mcp")).expect("url");
			authorize_mcp(
				provider,
				OAuthFlowOptions {
					server_url: server_url.clone(),
					authorization_code: Some(code),
					iss,
					..OAuthFlowOptions::new(server_url)
				},
			)
			.await
		}
	};
	let mismatch = |result: Result<OAuthFlowResult, McpError>| {
		matches!(result, Err(McpError::OAuth(OAuthError::IssuerMismatch { .. })))
	};
	assert!(mismatch(
		exchange("other", Some("https://attacker.example"), false, true).await
	));
	assert!(mismatch(exchange("missing", None, true, true).await));
	assert_eq!(
		exchange("matching", Some(&server.origin), true, true)
			.await
			.expect("authorized"),
		OAuthFlowResult::Authorized
	);
	assert_eq!(
		exchange("omitted", None, false, true).await.expect("authorized"),
		OAuthFlowResult::Authorized
	);
	assert!(mismatch(
		exchange("unverifiable", Some("https://attacker.example"), false, false).await
	));
	assert_eq!(
		exchange("no-metadata", None, false, false).await.expect("authorized"),
		OAuthFlowResult::Authorized
	);
	assert_eq!(
		codes.lock().expect("codes").clone(),
		vec!["matching".to_owned(), "omitted".to_owned(), "no-metadata".to_owned()]
	);
}

#[tokio::test]
async fn stops_when_its_signal_aborts_without_falling_back_to_a_redirect() {
	let stalled: Arc<Mutex<Vec<String>>> = Arc::new(Mutex::new(Vec::new()));
	let stalled_handler = Arc::clone(&stalled);
	let server = common::TestServer::listen(common::handler(move |request| {
		let stalled = Arc::clone(&stalled_handler);
		async move {
			stalled.lock().expect("stalled").push(request.path().to_owned());
			std::future::pending::<common::Resp>().await
		}
	}))
	.await;
	let provider = Arc::new(TestOAuthProvider::new("http://127.0.0.1/callback"));
	let signal = AbortSignal::new();
	let abort = signal.clone();
	let flow_provider = Arc::clone(&provider);
	let server_url = url::Url::parse(&server.url("/mcp")).expect("url");
	let flow = tokio::spawn(async move {
		authorize_mcp(
			flow_provider,
			OAuthFlowOptions {
				server_url: server_url.clone(),
				signal: Some(abort.token()),
				..OAuthFlowOptions::new(server_url)
			},
		)
		.await
	});
	for _ in 0..200 {
		if !stalled.lock().expect("stalled").is_empty() {
			break;
		}
		tokio::time::sleep(Duration::from_millis(5)).await;
	}
	signal.abort("stop");
	let error = flow.await.expect("join").expect_err("aborted");
	assert!(matches!(error, McpError::Aborted(_)), "{error:?}");
	assert!(provider.authorization_url().is_none());
	assert_eq!(
		stalled.lock().expect("stalled").clone(),
		vec!["/.well-known/oauth-protected-resource/mcp".to_owned()]
	);
}

#[tokio::test]
async fn callback_pages_render_plain_text_by_default() {
	let callback = OAuthCallbackServer::listen(OAuthCallbackServerOptions::default())
		.await
		.expect("callback");
	let pending = callback.wait_for_callback("s1", None);
	let response = reqwest::get(format!("{}?code=abc&state=s1", callback.redirect_url))
		.await
		.expect("browser");
	assert_eq!(
		response
			.headers()
			.get("content-type")
			.and_then(|value| value.to_str().ok()),
		Some("text/plain; charset=utf-8")
	);
	assert_eq!(
		response.text().await.expect("text"),
		"Authorization complete. You may close this window."
	);
	assert_eq!(pending.await.expect("callback").expect("result").code, "abc");
	callback.close().await;
}

#[tokio::test]
async fn callback_rejects_a_request_target_that_is_no_url() {
	let callback = OAuthCallbackServer::listen(OAuthCallbackServerOptions::default())
		.await
		.expect("callback");
	let url = url::Url::parse(&callback.redirect_url).expect("url");
	let mut socket = tokio::net::TcpStream::connect((url.host_str().unwrap_or("127.0.0.1"), url.port().unwrap_or(80)))
		.await
		.expect("connect");
	use tokio::io::{AsyncReadExt, AsyncWriteExt};
	socket
		.write_all(b"GET http://[ HTTP/1.1\r\nHost: x\r\nConnection: close\r\n\r\n")
		.await
		.expect("write");
	let mut answer = Vec::new();
	let _ = socket.read_to_end(&mut answer).await;
	let answer = String::from_utf8_lossy(&answer);
	assert_eq!(answer.split("\r\n").next(), Some("HTTP/1.1 400 Bad Request"));
	callback.close().await;
}

#[tokio::test]
async fn callback_rejects_a_response_on_another_path_than_the_expected_one() {
	let callback = OAuthCallbackServer::listen(OAuthCallbackServerOptions {
		extra_paths: vec!["/callback/server-id".into()],
		..Default::default()
	})
	.await
	.expect("callback");
	let origin = url::Url::parse(&callback.redirect_url).expect("url");
	let mixed_up = callback.wait_for_callback("s1", Some("/callback/server-id".into()));
	let wrong = reqwest::get(format!(
		"{}://{}/callback?code=abc&state=s1",
		origin.scheme(),
		origin.authority()
	))
	.await
	.expect("browser");
	assert_eq!(wrong.status(), 400);
	let error = mixed_up.await.expect("callback").expect_err("wrong path");
	assert!(error.to_string().contains("arrived on another redirect URI"), "{error}");
	let pending = callback.wait_for_callback("s2", Some("/callback/server-id".into()));
	let right = reqwest::get(format!(
		"{}://{}/callback/server-id?code=abc&state=s2",
		origin.scheme(),
		origin.authority()
	))
	.await
	.expect("browser");
	assert_eq!(right.status(), 200);
	assert_eq!(pending.await.expect("callback").expect("result").code, "abc");
	callback.close().await;
}

#[tokio::test]
async fn callback_pages_render_through_the_page_renderer() {
	let pages: Arc<Mutex<Vec<OAuthCallbackPage>>> = Arc::new(Mutex::new(Vec::new()));
	let recorded = Arc::clone(&pages);
	let callback = OAuthCallbackServer::listen(OAuthCallbackServerOptions {
		render_page: Some(Arc::new(move |page: &OAuthCallbackPage| {
			recorded.lock().expect("pages").push(page.clone());
			match page {
				OAuthCallbackPage::Ok => "<p>ok</p>".into(),
				OAuthCallbackPage::Error { message, .. } => format!("<p>{message}</p>"),
			}
		})),
		..Default::default()
	})
	.await
	.expect("callback");
	let denied = callback.wait_for_callback("s1", None);
	let failure = reqwest::get(format!(
		"{}?error=access_denied&error_description=Denied&state=s1",
		callback.redirect_url
	))
	.await
	.expect("browser");
	assert_eq!(
		failure
			.headers()
			.get("content-type")
			.and_then(|value| value.to_str().ok()),
		Some("text/html; charset=utf-8")
	);
	let error = denied.await.expect("callback").expect_err("denied");
	assert!(error.to_string().contains("Denied"), "{error}");
	let pages = pages.lock().expect("pages").clone();
	match pages.last().expect("page") {
		OAuthCallbackPage::Error { message, details } => {
			assert_eq!(message, "Authorization failed. You may close this window.");
			assert_eq!(details.as_deref(), Some("Denied"));
		}
		other => panic!("expected an error page, got {other:?}"),
	}
	let pending = callback.wait_for_callback("s2", None);
	let success = reqwest::get(format!("{}?code=abc&state=s2", callback.redirect_url))
		.await
		.expect("browser");
	assert_eq!(success.text().await.expect("text"), "<p>ok</p>");
	assert_eq!(pending.await.expect("callback").expect("result").code, "abc");
	callback.close().await;
}

#[allow(dead_code)]
fn unused(map: Map<String, Value>) -> Map<String, Value> {
	map
}

#[allow(dead_code)]
fn store_kind(_: &dyn McpOAuthStateStore) {}
