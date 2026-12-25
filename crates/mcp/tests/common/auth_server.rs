//! Port of `test/authorization-server.ts`: an authorization server for an MCP server at `<origin>/mcp`.

use std::collections::HashMap;
use std::sync::{Arc, Mutex};

use base64::Engine;
use futures::future::BoxFuture;
use rusty_mcp::McpError;
use rusty_mcp::oauth::client_settings::{McpOAuthServerStore, RefreshLockWork};
use rusty_mcp::oauth::provider::{McpOAuthState, McpOAuthStateStore, MemoryOAuthStateStore};
use serde_json::{Value, json};
use tokio::sync::Notify;

use super::{Resp, TestServer, handler};

pub struct AuthServer {
	pub server: TestServer,
	pub registrations: Arc<Mutex<Vec<Value>>>,
	pub authorizations: Arc<Mutex<Vec<Vec<(String, String)>>>>,
	pub token_requests: Arc<Mutex<Vec<Vec<(String, String)>>>>,
	pub revoked: Arc<Mutex<()>>,
	pub refresh_tokens: Arc<Mutex<Vec<String>>>,
}

impl AuthServer {
	pub fn server_url(&self) -> String {
		self.server.url("/mcp")
	}

	pub fn registration_values(&self) -> Vec<Value> {
		self.registrations.lock().expect("registrations").clone()
	}

	pub fn token_param(&self, index: usize, name: &str) -> Option<String> {
		self.token_requests
			.lock()
			.expect("token requests")
			.get(index)
			.and_then(|params| params.iter().find(|(key, _)| key == name))
			.map(|(_, value)| value.clone())
	}

	pub fn revoke_refresh_tokens(&self) {
		self.refresh_tokens.lock().expect("refresh tokens").clear();
	}

	pub fn grant_types(&self) -> Vec<String> {
		self.token_requests
			.lock()
			.expect("token requests")
			.iter()
			.filter_map(|params| {
				params
					.iter()
					.find(|(key, _)| key == "grant_type")
					.map(|(_, value)| value.clone())
			})
			.collect()
	}
}

pub async fn start_authorization_server(cimd: bool, iss_parameter: bool) -> AuthServer {
	let registrations: Arc<Mutex<Vec<Value>>> = Arc::new(Mutex::new(Vec::new()));
	let authorizations: Arc<Mutex<Vec<Vec<(String, String)>>>> = Arc::new(Mutex::new(Vec::new()));
	let token_requests: Arc<Mutex<Vec<Vec<(String, String)>>>> = Arc::new(Mutex::new(Vec::new()));
	let challenges: Arc<Mutex<HashMap<String, String>>> = Arc::new(Mutex::new(HashMap::new()));
	let refresh_tokens: Arc<Mutex<Vec<String>>> = Arc::new(Mutex::new(Vec::new()));
	let issued = Arc::new(Mutex::new(0u32));
	let registrations_handler = Arc::clone(&registrations);
	let authorizations_handler = Arc::clone(&authorizations);
	let token_requests_handler = Arc::clone(&token_requests);
	let challenges_handler = Arc::clone(&challenges);
	let refresh_tokens_handler = Arc::clone(&refresh_tokens);
	let issued_handler = Arc::clone(&issued);
	let server = TestServer::listen(handler(move |request| {
		let registrations = Arc::clone(&registrations_handler);
		let authorizations = Arc::clone(&authorizations_handler);
		let token_requests = Arc::clone(&token_requests_handler);
		let challenges = Arc::clone(&challenges_handler);
		let refresh_tokens = Arc::clone(&refresh_tokens_handler);
		let issued = Arc::clone(&issued_handler);
		async move {
			let origin = request.url.origin().ascii_serialization();
			match request.path() {
				"/.well-known/oauth-protected-resource/mcp" => Resp::json(
					200,
					json!({"resource": format!("{origin}/mcp"), "authorization_servers": [origin]}),
				),
				"/.well-known/oauth-authorization-server" => {
					let mut metadata = json!({
						"issuer": origin,
						"authorization_endpoint": format!("{origin}/authorize"),
						"token_endpoint": format!("{origin}/token"),
						"registration_endpoint": format!("{origin}/register"),
						"response_types_supported": ["code"],
						"code_challenge_methods_supported": ["S256"],
						"token_endpoint_auth_methods_supported": ["none"]
					});
					let fields = metadata.as_object_mut().expect("metadata");
					if cimd {
						fields.insert("client_id_metadata_document_supported".into(), json!(true));
					}
					if iss_parameter {
						fields.insert("authorization_response_iss_parameter_supported".into(), json!(true));
					}
					Resp::json(200, metadata)
				}
				"/register" => {
					let metadata = request.json();
					registrations.lock().expect("registrations").push(metadata.clone());
					let mut body = metadata.as_object().cloned().unwrap_or_default();
					body.insert(
						"client_id".into(),
						json!(format!("client-{}", registrations.lock().expect("registrations").len())),
					);
					Resp::json(201, Value::Object(body))
				}
				"/authorize" => {
					let params = request.query_pairs();
					let count = {
						let mut authorizations = authorizations.lock().expect("authorizations");
						authorizations.push(params.clone());
						authorizations.len()
					};
					let code = format!("code-{count}");
					let challenge = params
						.iter()
						.find(|(key, _)| key == "code_challenge")
						.map(|(_, value)| value.clone())
						.unwrap_or_default();
					challenges.lock().expect("challenges").insert(code.clone(), challenge);
					let redirect = params
						.iter()
						.find(|(key, _)| key == "redirect_uri")
						.map(|(_, value)| value.clone())
						.unwrap_or_default();
					let state = params
						.iter()
						.find(|(key, _)| key == "state")
						.map(|(_, value)| value.clone())
						.unwrap_or_default();
					let mut url = url::Url::parse(&redirect).expect("redirect");
					url.query_pairs_mut()
						.append_pair("code", &code)
						.append_pair("state", &state);
					if iss_parameter {
						url.query_pairs_mut().append_pair("iss", &origin);
					}
					Resp::redirect(url.to_string())
				}
				"/token" => {
					let params = request.form();
					token_requests.lock().expect("token requests").push(params.clone());
					let get = |name: &str| {
						params
							.iter()
							.find(|(key, _)| key == name)
							.map(|(_, value)| value.clone())
							.unwrap_or_default()
					};
					if get("grant_type") == "authorization_code" {
						use sha2::Digest;
						let verifier = base64::engine::general_purpose::URL_SAFE_NO_PAD
							.encode(sha2::Sha256::digest(get("code_verifier").as_bytes()));
						let expected = challenges
							.lock()
							.expect("challenges")
							.remove(&get("code"))
							.unwrap_or_default();
						if expected != verifier {
							return Resp::json(400, json!({"error": "invalid_grant"}));
						}
					} else {
						let refresh = get("refresh_token");
						let mut tokens = refresh_tokens.lock().expect("refresh tokens");
						if let Some(index) = tokens.iter().position(|token| *token == refresh) {
							tokens.remove(index);
						} else {
							return Resp::json(400, json!({"error": "invalid_grant"}));
						}
					}
					let mut issued = issued.lock().expect("issued");
					*issued += 1;
					refresh_tokens
						.lock()
						.expect("refresh tokens")
						.push(format!("refresh-{issued}"));
					let tokens = json!({
						"access_token": format!("access-{issued}"),
						"refresh_token": format!("refresh-{issued}"),
						"token_type": "Bearer"
					});
					Resp::json(200, tokens)
				}
				_ => Resp::empty(404),
			}
		}
	}))
	.await;
	AuthServer {
		server,
		registrations,
		authorizations,
		token_requests,
		revoked: Arc::new(Mutex::new(())),
		refresh_tokens,
	}
}

/// Follows the authorization URL like a browser, up to the redirect back to the application.
pub async fn authorize_in_browser(authorization_url: &str) -> String {
	let response = reqwest::Client::builder()
		.redirect(reqwest::redirect::Policy::none())
		.build()
		.expect("client")
		.get(authorization_url)
		.send()
		.await
		.expect("authorize");
	response
		.headers()
		.get("location")
		.and_then(|value| value.to_str().ok())
		.unwrap_or_default()
		.to_owned()
}

#[derive(Default)]
pub struct MemoryServerStore {
	inner: Arc<MemoryOAuthStateStore>,
	lock: Arc<tokio::sync::Mutex<()>>,
}

impl MemoryServerStore {
	pub fn new() -> Arc<Self> {
		Arc::new(MemoryServerStore::default())
	}
}

#[async_trait::async_trait]
impl McpOAuthStateStore for MemoryServerStore {
	async fn load(&self) -> Result<Option<McpOAuthState>, McpError> {
		self.inner.load().await
	}

	async fn save(&self, state: McpOAuthState) -> Result<(), McpError> {
		self.inner.save(state).await
	}
}

#[async_trait::async_trait]
impl McpOAuthServerStore for MemoryServerStore {
	async fn with_refresh_lock(&self, work: RefreshLockWork) -> Result<(), McpError> {
		let _guard = self.lock.lock().await;
		work().await
	}
}

#[allow(dead_code)]
pub fn notify() -> Arc<Notify> {
	Arc::new(Notify::new())
}

#[allow(dead_code)]
fn lock_work<'a>(future: BoxFuture<'a, Result<(), McpError>>) -> RefreshLockWork
where
	'a: 'static,
{
	Box::new(move || future)
}
