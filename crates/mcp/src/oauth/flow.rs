//! Port of `packages/mcp/src/oauth/flow.ts`: the OAuth 2.1 authorization-code flow with PKCE.
//!
//! Adapted from modelcontextprotocol/typescript-sdk v1.29.0 `src/client/auth.ts` (MIT, Anthropic,
//! PBC); see THIRD_PARTY_NOTICES. No SDK/Zod dependencies; PKCE uses WebCrypto-equivalent hashing.

use std::sync::{Arc, Mutex};

use async_trait::async_trait;
use base64::Engine;
use futures::FutureExt;
use futures::future::{BoxFuture, Shared};
use rand::RngCore;
use reqwest::Method;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use tokio_util::sync::CancellationToken;
use url::Url;

use crate::auth_provider::{AuthProvider, FetchHandle, FetchRequest, UnauthorizedContext, default_fetch};
use crate::protocol::jsonrpc::{McpError, OAuthError};

use super::discovery::{
	MetadataOptions, ServerInfoOptions, discover_authorization_server_metadata, discover_oauth_server_info,
	parse_www_authenticate, select_resource,
};
use super::types::{
	AuthorizationServerMetadata, OAuthClientInformation, OAuthClientInformationMixed, OAuthClientMetadata,
	OAuthDiscoveryState, OAuthTokens, is_http_url, parse_client_information, parse_oauth_tokens,
};

/// A Client ID Metadata Document: an https URL used as `client_id`, and a redirect URI it lists.
#[derive(Clone, Debug, PartialEq)]
pub struct OAuthClientMetadataDocument {
	pub url: String,
	pub redirect_url: String,
}

#[async_trait]
pub trait OAuthClientProvider: Send + Sync {
	fn redirect_url(&self) -> String;
	fn client_metadata(&self) -> OAuthClientMetadata;

	/// Client ID Metadata Document to identify as instead of registering, or None to register.
	fn client_metadata_document(
		&self,
		_metadata: Option<&AuthorizationServerMetadata>,
	) -> Result<Option<OAuthClientMetadataDocument>, McpError> {
		Ok(None)
	}

	async fn state(&self) -> Result<String, McpError> {
		Ok(String::new())
	}

	async fn client_information(&self) -> Result<Option<OAuthClientInformationMixed>, McpError>;

	async fn save_client_information(&self, _information: OAuthClientInformationMixed) -> Result<(), McpError> {
		Ok(())
	}

	async fn tokens(&self) -> Result<Option<OAuthTokens>, McpError>;

	async fn save_tokens(&self, _tokens: OAuthTokens) -> Result<(), McpError> {
		Ok(())
	}

	async fn redirect_to_authorization(&self, _url: Url) -> Result<(), McpError> {
		Ok(())
	}

	async fn save_code_verifier(&self, _verifier: String) -> Result<(), McpError> {
		Ok(())
	}

	async fn code_verifier(&self) -> Result<String, McpError> {
		Err(McpError::other("No OAuth PKCE code verifier is stored"))
	}

	async fn invalidate_credentials(&self, _kind: &str) -> Result<(), McpError> {
		Ok(())
	}

	async fn save_discovery_state(&self, _state: OAuthDiscoveryState) -> Result<(), McpError> {
		Ok(())
	}

	async fn discovery_state(&self) -> Result<Option<OAuthDiscoveryState>, McpError> {
		Ok(None)
	}
}

#[derive(Clone)]
pub struct OAuthFlowOptions {
	pub server_url: Url,
	pub authorization_code: Option<String>,
	/// `iss` parameter of the authorization response that delivered `authorization_code` (RFC 9207).
	pub iss: Option<String>,
	pub scope: Option<String>,
	pub resource_metadata_url: Option<Url>,
	/// Metadata document to use instead of discovery. Trusted as configured.
	pub authorization_server_metadata_url: Option<Url>,
	pub fetch: Option<FetchHandle>,
	pub signal: Option<CancellationToken>,
	pub skip_issuer_validation: bool,
	pub skip_refresh: bool,
	pub refresh_only: bool,
	/// With `authorization_code`: the redirect URI the authorization request used.
	pub authorization_redirect_url: Option<String>,
}

impl OAuthFlowOptions {
	pub fn new(server_url: Url) -> Self {
		OAuthFlowOptions {
			server_url,
			authorization_code: None,
			iss: None,
			scope: None,
			resource_metadata_url: None,
			authorization_server_metadata_url: None,
			fetch: None,
			signal: None,
			skip_issuer_validation: false,
			skip_refresh: false,
			refresh_only: false,
			authorization_redirect_url: None,
		}
	}

	fn fetch(&self) -> FetchHandle {
		self.fetch.clone().unwrap_or_else(default_fetch)
	}
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum OAuthFlowResult {
	Authorized,
	Redirect,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ClientAuthMethod {
	ClientSecretBasic,
	ClientSecretPost,
	None,
}

fn loopback(hostname: &str) -> bool {
	matches!(hostname, "localhost" | "127.0.0.1" | "[::1]" | "::1")
}

/// The OpenID Connect `application_type` for `redirect_uris` (MCP SEP-837).
fn application_type(redirect_uris: &[String]) -> &'static str {
	let native = redirect_uris.iter().any(|uri| match Url::parse(uri) {
		Ok(url) => !matches!(url.scheme(), "http" | "https") || url.host_str().is_some_and(loopback),
		Err(_) => false,
	});
	if native { "native" } else { "web" }
}

fn secure_endpoint(value: &Url) -> Result<Url, McpError> {
	if value.scheme() != "https" && !value.host_str().is_some_and(loopback) {
		return Err(OAuthError::InsecureEndpoint(value.to_string()).into());
	}
	Ok(value.clone())
}

fn select_client_auth_method(information: &OAuthClientInformationMixed, supported: &[String]) -> ClientAuthMethod {
	let hinted = information.token_endpoint_auth_method.as_deref();
	if let Some(hinted) = hinted {
		let known = match hinted {
			"client_secret_basic" => Some(ClientAuthMethod::ClientSecretBasic),
			"client_secret_post" => Some(ClientAuthMethod::ClientSecretPost),
			"none" => Some(ClientAuthMethod::None),
			_ => None,
		};
		if let Some(method) = known {
			if supported.is_empty() || supported.iter().any(|value| value == hinted) {
				return method;
			}
		}
	}
	if supported.is_empty() {
		return if information.client_secret.is_some() {
			ClientAuthMethod::ClientSecretBasic
		} else {
			ClientAuthMethod::None
		};
	}
	if information.client_secret.is_some() && supported.iter().any(|value| value == "client_secret_basic") {
		return ClientAuthMethod::ClientSecretBasic;
	}
	if information.client_secret.is_some() && supported.iter().any(|value| value == "client_secret_post") {
		return ClientAuthMethod::ClientSecretPost;
	}
	if supported.iter().any(|value| value == "none") {
		return ClientAuthMethod::None;
	}
	if information.client_secret.is_some() {
		ClientAuthMethod::ClientSecretPost
	} else {
		ClientAuthMethod::None
	}
}

fn apply_client_authentication(
	method: ClientAuthMethod,
	information: &OAuthClientInformation,
	headers: &mut Vec<(String, String)>,
	params: &mut Vec<(String, String)>,
) -> Result<(), McpError> {
	if method == ClientAuthMethod::ClientSecretBasic {
		let Some(secret) = &information.client_secret else {
			return Err(McpError::other("client_secret_basic requires a client secret"));
		};
		let encoded = base64::engine::general_purpose::STANDARD
			.encode(format!("{}:{}", information.client_id, secret).as_bytes());
		headers.push(("Authorization".into(), format!("Basic {encoded}")));
	} else {
		params.push(("client_id".into(), information.client_id.clone()));
		if method == ClientAuthMethod::ClientSecretPost {
			if let Some(secret) = &information.client_secret {
				params.push(("client_secret".into(), secret.clone()));
			}
		}
	}
	Ok(())
}

fn base64url(bytes: &[u8]) -> String {
	base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(bytes)
}

struct Pkce {
	verifier: String,
	challenge: String,
}

fn pkce() -> Pkce {
	let mut bytes = [0u8; 32];
	rand::rng().fill_bytes(&mut bytes);
	let verifier = base64url(&bytes);
	let digest = Sha256::digest(verifier.as_bytes());
	Pkce {
		verifier,
		challenge: base64url(&digest),
	}
}

pub struct StartAuthorizationOptions {
	pub metadata: Option<AuthorizationServerMetadata>,
	pub client_information: OAuthClientInformationMixed,
	pub redirect_url: String,
	pub scope: Option<String>,
	pub state: Option<String>,
	pub resource: Option<String>,
}

pub struct StartAuthorization {
	pub authorization_url: Url,
	pub code_verifier: String,
}

pub async fn start_authorization(
	authorization_server_url: &Url,
	options: StartAuthorizationOptions,
) -> Result<StartAuthorization, McpError> {
	let metadata = options.metadata.as_ref();
	if let Some(metadata) = metadata {
		if !metadata.response_types_supported.iter().any(|value| value == "code") {
			return Err(McpError::other(
				"Authorization server does not support authorization codes",
			));
		}
	}
	if let Some(methods) = metadata.and_then(|metadata| metadata.code_challenge_methods_supported.as_ref()) {
		if !methods.iter().any(|value| value == "S256") {
			return Err(McpError::other("Authorization server does not support PKCE S256"));
		}
	}
	let mut url = match metadata {
		Some(metadata) => Url::parse(&metadata.authorization_endpoint)?,
		None => {
			let mut url = authorization_server_url.clone();
			url.set_path("/authorize");
			url
		}
	};
	if !is_http_url(&url) {
		return Err(McpError::other(format!("Invalid authorization endpoint {url}")));
	}
	let Pkce { verifier, challenge } = pkce();
	{
		let mut query = url.query_pairs_mut();
		query.append_pair("response_type", "code");
		query.append_pair("client_id", &options.client_information.client_id);
		query.append_pair("code_challenge", &challenge);
		query.append_pair("code_challenge_method", "S256");
		query.append_pair("redirect_uri", &options.redirect_url);
		if let Some(state) = &options.state {
			query.append_pair("state", state);
		}
		if let Some(scope) = &options.scope {
			query.append_pair("scope", scope);
		}
		if options
			.scope
			.as_deref()
			.is_some_and(|scope| scope.split_whitespace().any(|part| part == "offline_access"))
		{
			query.append_pair("prompt", "consent");
		}
		if let Some(resource) = &options.resource {
			query.append_pair("resource", resource);
		}
	}
	Ok(StartAuthorization {
		authorization_url: url,
		code_verifier: verifier,
	})
}

pub struct TokenRequestOptions {
	pub metadata: Option<AuthorizationServerMetadata>,
	pub client_information: OAuthClientInformationMixed,
	pub resource: Option<String>,
	pub add_client_authentication: Option<AddClientAuthentication>,
	pub fetch: Option<FetchHandle>,
	pub signal: Option<CancellationToken>,
}

pub type AddClientAuthentication = Arc<
	dyn Fn(
			&mut Vec<(String, String)>,
			&mut Vec<(String, String)>,
			&Url,
			Option<&AuthorizationServerMetadata>,
		) -> BoxFuture<'static, Result<(), McpError>>
		+ Send
		+ Sync,
>;

fn encode_form(params: &[(String, String)]) -> String {
	let mut serializer = url::form_urlencoded::Serializer::new(String::new());
	for (key, value) in params {
		serializer.append_pair(key, value);
	}
	serializer.finish()
}

async fn token_request(
	authorization_server_url: &Url,
	options: &TokenRequestOptions,
	mut params: Vec<(String, String)>,
) -> Result<OAuthTokens, McpError> {
	let endpoint = match &options.metadata {
		Some(metadata) => Url::parse(&metadata.token_endpoint)?,
		None => {
			let mut url = authorization_server_url.clone();
			url.set_path("/token");
			url
		}
	};
	let url = secure_endpoint(&endpoint)?;
	let mut headers = vec![
		("Accept".to_owned(), "application/json".to_owned()),
		(
			"content-type".to_owned(),
			"application/x-www-form-urlencoded".to_owned(),
		),
	];
	if let Some(resource) = &options.resource {
		params.push(("resource".into(), resource.clone()));
	}
	if let Some(add) = &options.add_client_authentication {
		add(&mut headers, &mut params, &url, options.metadata.as_ref()).await?;
	} else {
		let supported = options
			.metadata
			.as_ref()
			.and_then(|metadata| metadata.token_endpoint_auth_methods_supported.clone())
			.unwrap_or_default();
		apply_client_authentication(
			select_client_auth_method(&options.client_information, &supported),
			&options.client_information,
			&mut headers,
			&mut params,
		)?;
	}
	let fetch = options.fetch.clone().unwrap_or_else(default_fetch);
	let mut request = FetchRequest::new(Method::POST, url)
		.body(encode_form(&params))
		.signal(options.signal.clone());
	for (name, value) in headers {
		request = request.header(&name, &value);
	}
	let response = fetch.fetch(request).await?;
	let status = response.status;
	let success = response.is_success();
	let text = response.text(None).await?;
	let value: Option<Value> = serde_json::from_str(&text).ok();
	// Servers may report OAuth errors with any status, so check the body before the status.
	if let Some(object) = value.as_ref().and_then(Value::as_object) {
		if let Some(error) = object.get("error").and_then(Value::as_str) {
			return Err(OAuthError::Token {
				code: error.to_owned(),
				message: object
					.get("error_description")
					.and_then(Value::as_str)
					.unwrap_or(error)
					.to_owned(),
				error_uri: object.get("error_uri").and_then(Value::as_str).map(str::to_owned),
			}
			.into());
		}
	}
	if !success {
		return Err(OAuthError::Token {
			code: "server_error".into(),
			message: format!("HTTP {status}: {text}"),
			error_uri: None,
		}
		.into());
	}
	match value {
		Some(value) => parse_oauth_tokens(&value),
		None => Err(McpError::other("Invalid OAuth token response")),
	}
}

pub struct RegisterClientOptions {
	pub metadata: Option<AuthorizationServerMetadata>,
	pub client_metadata: OAuthClientMetadata,
	pub scope: Option<String>,
	pub fetch: Option<FetchHandle>,
	pub signal: Option<CancellationToken>,
}

pub async fn register_client(
	authorization_server_url: &Url,
	options: RegisterClientOptions,
) -> Result<OAuthClientInformation, McpError> {
	let endpoint = options
		.metadata
		.as_ref()
		.and_then(|metadata| metadata.registration_endpoint.clone());
	if options.metadata.is_some() && endpoint.is_none() {
		return Err(McpError::other(
			"Authorization server does not support dynamic client registration",
		));
	}
	let url = match endpoint {
		Some(endpoint) => Url::parse(&endpoint)?,
		None => {
			let mut url = authorization_server_url.clone();
			url.set_path("/register");
			url
		}
	};
	let mut body = serde_json::to_value(&options.client_metadata)?;
	if let Some(object) = body.as_object_mut() {
		let application_type = object
			.get("application_type")
			.cloned()
			.unwrap_or_else(|| json!(application_type(&options.client_metadata.redirect_uris)));
		object.insert("application_type".into(), application_type);
		if let Some(scope) = &options.scope {
			object.insert("scope".into(), Value::String(scope.clone()));
		}
	}
	let fetch = options.fetch.clone().unwrap_or_else(default_fetch);
	let request = FetchRequest::new(Method::POST, url)
		.header("Accept", "application/json")
		.header("content-type", "application/json")
		.body(serde_json::to_string(&body)?)
		.signal(options.signal.clone());
	let response = fetch.fetch(request).await?;
	if !response.is_success() {
		let status = response.status;
		let body = response.text(None).await.unwrap_or_default();
		return Err(OAuthError::Registration { status, body }.into());
	}
	let value: Value = serde_json::from_str(&response.text(None).await?)?;
	parse_client_information(&value)
}

pub struct ExchangeOptions {
	pub token: TokenRequestOptions,
	pub code: String,
	pub code_verifier: String,
	pub redirect_url: String,
}

pub async fn exchange_authorization_code(
	authorization_server_url: &Url,
	options: ExchangeOptions,
) -> Result<OAuthTokens, McpError> {
	let params = vec![
		("grant_type".to_owned(), "authorization_code".to_owned()),
		("code".to_owned(), options.code),
		("code_verifier".to_owned(), options.code_verifier),
		("redirect_uri".to_owned(), options.redirect_url),
	];
	token_request(authorization_server_url, &options.token, params).await
}

pub struct RefreshOptions {
	pub token: TokenRequestOptions,
	pub refresh_token: String,
}

pub async fn refresh_authorization(
	authorization_server_url: &Url,
	options: RefreshOptions,
) -> Result<OAuthTokens, McpError> {
	let params = vec![
		("grant_type".to_owned(), "refresh_token".to_owned()),
		("refresh_token".to_owned(), options.refresh_token.clone()),
	];
	let mut tokens = token_request(authorization_server_url, &options.token, params).await?;
	if tokens.refresh_token.is_none() {
		tokens.refresh_token = Some(options.refresh_token);
	}
	Ok(tokens)
}

fn with_scope(tokens: OAuthTokens, scope: Option<&str>) -> OAuthTokens {
	if tokens.scope.is_none() {
		if let Some(scope) = scope {
			let mut tokens = tokens;
			tokens.scope = Some(scope.to_owned());
			return tokens;
		}
	}
	tokens
}

/// Scopes for a step-up authorization: the challenged scopes plus the ones granted so far.
pub fn step_up_scope(granted: Option<&str>, challenged: Option<&str>) -> Option<String> {
	let challenged = challenged?;
	let mut scopes: Vec<String> = Vec::new();
	for scope in [granted, Some(challenged)].into_iter().flatten() {
		for part in scope.split_whitespace().filter(|part| !part.is_empty()) {
			if !scopes.iter().any(|existing| existing == part) {
				scopes.push(part.to_owned());
			}
		}
	}
	if scopes.is_empty() {
		None
	} else {
		Some(scopes.join(" "))
	}
}

#[derive(Default)]
struct FlowUse {
	stored_client_id: Option<String>,
}

async fn run_flow(
	provider: &Arc<dyn OAuthClientProvider>,
	options: &OAuthFlowOptions,
	use_: &mut FlowUse,
) -> Result<OAuthFlowResult, McpError> {
	let metadata_url = match &options.authorization_server_metadata_url {
		Some(url) => Some(secure_endpoint(url)?),
		None => None,
	};
	// With a configured metadata URL, discovery is not cached, so changing the URL applies at once.
	let cached = if metadata_url.is_some() {
		None
	} else {
		provider.discovery_state().await?
	};
	let discovered = match cached.filter(|cached| !cached.authorization_server_url.is_empty()) {
		Some(cached) => {
			let metadata = match cached.authorization_server_metadata.clone() {
				Some(metadata) => Some(metadata),
				None => {
					let url = Url::parse(&cached.authorization_server_url)?;
					discover_authorization_server_metadata(
						&url,
						MetadataOptions {
							fetch: options.fetch(),
							protocol_version: None,
							skip_issuer_validation: options.skip_issuer_validation,
							signal: options.signal.clone(),
						},
					)
					.await?
				}
			};
			super::types::OAuthServerInfo {
				authorization_server_url: cached.authorization_server_url,
				authorization_server_metadata: metadata,
				resource_metadata: cached.resource_metadata,
			}
		}
		None => {
			discover_oauth_server_info(
				&options.server_url,
				ServerInfoOptions {
					resource_metadata_url: options.resource_metadata_url.clone(),
					authorization_server_metadata_url: metadata_url.clone(),
					fetch: options.fetch(),
					skip_issuer_validation: options.skip_issuer_validation,
					signal: options.signal.clone(),
				},
			)
			.await?
		}
	};
	if metadata_url.is_none() {
		provider
			.save_discovery_state(OAuthDiscoveryState {
				authorization_server_url: discovered.authorization_server_url.clone(),
				authorization_server_metadata: discovered.authorization_server_metadata.clone(),
				resource_metadata: discovered.resource_metadata.clone(),
				resource_metadata_url: options.resource_metadata_url.as_ref().map(|url| url.to_string()),
			})
			.await?;
	}
	let metadata = discovered.authorization_server_metadata.clone();
	let resource = select_resource(&options.server_url, discovered.resource_metadata.as_ref())?;
	let client_metadata = provider.client_metadata();
	// `||`: an empty scope falls through to the next source.
	let scope = options
		.scope
		.clone()
		.filter(|scope| !scope.is_empty())
		.or_else(|| {
			discovered
				.resource_metadata
				.as_ref()
				.and_then(|metadata| metadata.scopes_supported.as_ref())
				.map(|scopes| scopes.join(" "))
				.filter(|scope| !scope.is_empty())
		})
		.or_else(|| client_metadata.scope.clone().filter(|scope| !scope.is_empty()));
	let stored = provider.client_information().await?;
	use_.stored_client_id = stored.as_ref().map(|client| client.client_id.clone());
	let client_document = if stored.is_none() {
		provider.client_metadata_document(metadata.as_ref())?
	} else {
		None
	};
	if let Some(document) = &client_document {
		let url = Url::parse(&document.url)?;
		if url.scheme() != "https" || url.path() == "/" {
			return Err(McpError::other("Invalid OAuth client metadata URL"));
		}
	}
	let redirect_url = client_document
		.as_ref()
		.map(|document| document.redirect_url.clone())
		.unwrap_or_else(|| provider.redirect_url());
	if options.authorization_code.is_some() {
		if let Some(used) = &options.authorization_redirect_url {
			if &redirect_url != used {
				return Err(McpError::other(format!(
					"The code exchange would use the redirect URI {redirect_url}, but the authorization request used {used}"
				)));
			}
		}
	}
	let mut client = stored.clone().or_else(|| {
		client_document.as_ref().map(|document| OAuthClientInformationMixed {
			client_id: document.url.clone(),
			..OAuthClientInformationMixed::default()
		})
	});
	if client.is_none() {
		if options.refresh_only {
			return Ok(OAuthFlowResult::Redirect);
		}
		if options.authorization_code.is_some() {
			return Err(McpError::other(
				"OAuth client information is missing during code exchange: the authorization request's client was removed, or the client settings changed",
			));
		}
		let server_url = Url::parse(&discovered.authorization_server_url)?;
		let registered = register_client(
			&server_url,
			RegisterClientOptions {
				metadata: metadata.clone(),
				client_metadata: client_metadata.clone(),
				scope: scope.clone(),
				fetch: options.fetch.clone(),
				signal: options.signal.clone(),
			},
		)
		.await?;
		provider.save_client_information(registered.clone()).await?;
		client = Some(registered);
	}
	let client = client.expect("client is present");
	let token_options = TokenRequestOptions {
		metadata: metadata.clone(),
		client_information: client.clone(),
		resource: resource.clone(),
		add_client_authentication: None,
		fetch: options.fetch.clone(),
		signal: options.signal.clone(),
	};
	if let Some(code) = &options.authorization_code {
		// RFC 9207: never send a code from another authorization server to this one.
		let iss = options.iss.as_deref();
		if iss.is_some()
			|| metadata
				.as_ref()
				.is_some_and(|metadata| metadata.authorization_response_iss_parameter_supported == Some(true))
		{
			let expected = metadata.as_ref().map(|metadata| metadata.issuer.as_str());
			if iss != expected {
				return Err(OAuthError::IssuerMismatch {
					expected: expected.map(str::to_owned),
					received: iss.map(str::to_owned),
				}
				.into());
			}
		}
		let server_url = Url::parse(&discovered.authorization_server_url)?;
		let tokens = exchange_authorization_code(
			&server_url,
			ExchangeOptions {
				token: token_options,
				code: code.clone(),
				code_verifier: provider.code_verifier().await?,
				redirect_url: redirect_url.clone(),
			},
		)
		.await?;
		provider.save_tokens(with_scope(tokens, scope.as_deref())).await?;
		return Ok(OAuthFlowResult::Authorized);
	}
	let existing = if options.skip_refresh {
		None
	} else {
		provider.tokens().await?
	};
	if let Some(existing) = existing.filter(|tokens| tokens.refresh_token.is_some()) {
		let server_url = Url::parse(&discovered.authorization_server_url)?;
		let refresh_token = existing.refresh_token.clone().expect("checked");
		let refreshed = refresh_authorization(
			&server_url,
			RefreshOptions {
				token: token_options,
				refresh_token,
			},
		)
		.await;
		match refreshed {
			Ok(tokens) => {
				provider
					.save_tokens(with_scope(tokens, existing.scope.as_deref()))
					.await?;
				return Ok(OAuthFlowResult::Authorized);
			}
			Err(error) => {
				if options.signal.as_ref().is_some_and(CancellationToken::is_cancelled)
					|| matches!(error, McpError::OAuth(OAuthError::InsecureEndpoint(_)))
				{
					return Err(error);
				}
				if matches!(&error, McpError::OAuth(OAuthError::Token { code, .. }) if code != "server_error") {
					return Err(error);
				}
			}
		}
	}
	if options.refresh_only {
		return Ok(OAuthFlowResult::Redirect);
	}
	let state = provider.state().await?;
	let server_url = Url::parse(&discovered.authorization_server_url)?;
	let authorization = start_authorization(
		&server_url,
		StartAuthorizationOptions {
			metadata: metadata.clone(),
			client_information: client,
			redirect_url,
			scope,
			state: Some(state),
			resource,
		},
	)
	.await?;
	provider.save_code_verifier(authorization.code_verifier).await?;
	provider
		.redirect_to_authorization(authorization.authorization_url)
		.await?;
	Ok(OAuthFlowResult::Redirect)
}

pub async fn authorize_mcp(
	provider: Arc<dyn OAuthClientProvider>,
	options: OAuthFlowOptions,
) -> Result<OAuthFlowResult, McpError> {
	let mut use_ = FlowUse::default();
	match run_flow(&provider, &options, &mut use_).await {
		Ok(result) => Ok(result),
		Err(error) => {
			let code = match &error {
				McpError::OAuth(OAuthError::Token { code, .. }) => Some(code.as_str()),
				_ => None,
			};
			if matches!(code, Some("invalid_client") | Some("unauthorized_client")) {
				// A refresh keeps a pending authorization's `state` and verifier: they are the user's sign-in.
				if options.refresh_only {
					let current = provider.client_information().await?;
					if current.as_ref().map(|client| &client.client_id) == use_.stored_client_id.as_ref() {
						for kind in ["client", "tokens", "discovery"] {
							provider.invalidate_credentials(kind).await?;
						}
					}
				} else {
					provider.invalidate_credentials("all").await?;
				}
				return run_flow(&provider, &options, &mut FlowUse::default()).await;
			}
			if code == Some("invalid_grant") {
				provider.invalidate_credentials("tokens").await?;
				return run_flow(&provider, &options, &mut FlowUse::default()).await;
			}
			Err(error)
		}
	}
}

type SharedRefresh = Shared<BoxFuture<'static, Result<(), McpError>>>;

/// Auth provider for `StreamableHttpTransport`. After a 401 it refreshes the tokens, or reports that
/// the user has to authorize (again). Concurrent 401s share one refresh.
pub fn adapt_oauth_provider(provider: Arc<dyn OAuthClientProvider>) -> Arc<dyn AuthProvider> {
	Arc::new(OAuthAdapter {
		provider,
		in_flight: Mutex::new(None),
	})
}

struct OAuthAdapter {
	provider: Arc<dyn OAuthClientProvider>,
	in_flight: Mutex<Option<SharedRefresh>>,
}

#[async_trait]
impl AuthProvider for OAuthAdapter {
	async fn token(&self) -> Option<String> {
		self.provider
			.tokens()
			.await
			.ok()
			.flatten()
			.map(|tokens| tokens.access_token)
	}

	async fn on_unauthorized(&self, context: UnauthorizedContext) -> Result<(), McpError> {
		let challenge = parse_www_authenticate(context.response.header("www-authenticate"));
		let insufficient_scope = challenge.error.as_deref() == Some("insufficient_scope");
		{
			let in_flight_empty = self.in_flight.lock().expect("oauth refresh").is_none();
			if !insufficient_scope && in_flight_empty {
				if let Some(token) = &context.token {
					let current = self
						.provider
						.tokens()
						.await
						.ok()
						.flatten()
						.map(|tokens| tokens.access_token);
					if current.as_ref().is_some_and(|current| current != token) {
						return Ok(());
					}
				}
			}
		}
		let granted = if insufficient_scope {
			self.provider.tokens().await.ok().flatten()
		} else {
			None
		};
		let refresh = {
			let mut in_flight = self.in_flight.lock().expect("oauth refresh");
			match in_flight.clone() {
				Some(refresh) => refresh,
				None => {
					let provider = Arc::clone(&self.provider);
					let scope = if insufficient_scope {
						step_up_scope(
							granted.as_ref().and_then(|tokens| tokens.scope.as_deref()),
							challenge.scope.as_deref(),
						)
					} else {
						challenge.scope.clone()
					};
					let options = OAuthFlowOptions {
						server_url: context.server_url.clone(),
						resource_metadata_url: challenge.resource_metadata_url.clone(),
						scope,
						fetch: Some(context.fetch),
						skip_refresh: insufficient_scope,
						..OAuthFlowOptions::new(context.server_url.clone())
					};
					let future = async move {
						match authorize_mcp(provider, options).await? {
							OAuthFlowResult::Authorized => Ok(()),
							OAuthFlowResult::Redirect => Err(McpError::OAuth(OAuthError::AuthorizationRequired)),
						}
					}
					.boxed()
					.shared();
					*in_flight = Some(future.clone());
					future
				}
			}
		};
		let result = refresh.await;
		*self.in_flight.lock().expect("oauth refresh") = None;
		result
	}
}

/// The default fetch of the OAuth flow, kept for callers that build their own providers.
pub fn oauth_fetch() -> FetchHandle {
	default_fetch()
}
