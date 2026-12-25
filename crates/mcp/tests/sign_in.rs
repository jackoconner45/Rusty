// Archived reference crate kept as a workspace member; it is not wired into the Rusty product.
#![allow(warnings, clippy::all)]
mod common;

use std::sync::Arc;

use common::auth_server::{AuthServer, MemoryServerStore, authorize_in_browser, start_authorization_server};
use rusty_mcp::McpError;
use rusty_mcp::oauth::index::{
	McpAuthorizationResponse, McpClientMetadataDocuments, McpOAuthClientOptions, McpOAuthSettings, McpSignInOptions,
	McpSignInRedirect, McpSignInStart, complete_mcp_sign_in, start_mcp_sign_in,
};

const ROUTE: &str = "https://app.example/mcp/callback";
const OTHER_ROUTE: &str = "https://relay.example/mcp/callback";

fn options(server: &AuthServer, redirect_url: &str) -> McpSignInOptions {
	McpSignInOptions {
		client: McpOAuthClientOptions {
			server_url: server.server_url(),
			store: MemoryServerStore::new(),
			settings: McpOAuthSettings::default(),
			client_name: "app".into(),
			client_metadata_documents: None,
		},
		redirect_url: redirect_url.into(),
		challenge: None,
		signal: None,
		fetch: None,
	}
}

async fn start_redirect(options: McpSignInOptions) -> McpSignInRedirect {
	match start_mcp_sign_in(options).await.expect("start") {
		McpSignInStart::Redirect(redirect) => redirect,
		McpSignInStart::Authorized => panic!("expected the browser step"),
	}
}

fn route_response(location: &str) -> McpAuthorizationResponse {
	let url = url::Url::parse(location.trim()).expect("redirect url");
	let param = |name: &str| {
		url.query_pairs()
			.find(|(key, _)| key == name)
			.map(|(_, value)| value.into_owned())
	};
	McpAuthorizationResponse {
		code: param("code").unwrap_or_default(),
		state: param("state").unwrap_or_default(),
		iss: param("iss"),
	}
}

async fn sign_in(options: McpSignInOptions) -> McpSignInRedirect {
	let authorization = start_redirect(options.clone()).await;
	let response = route_response(&authorize_in_browser(&authorization.authorization_url).await);
	let mut completing = options;
	completing.redirect_url = authorization.redirect_url.clone();
	complete_mcp_sign_in(completing, authorization.clone(), response)
		.await
		.expect("complete");
	authorization
}

#[tokio::test]
async fn completes_in_a_second_call_with_the_same_store_and_a_persisted_redirect() {
	let server = start_authorization_server(false, false).await;
	let mut options = options(&server, ROUTE);
	options.client.settings.scope = Some("issues:read".into());
	let authorization = start_redirect(options.clone()).await;
	assert_eq!(authorization.redirect_url, ROUTE);
	assert_eq!(authorization.scope.as_deref(), Some("issues:read"));
	let state = url::Url::parse(&authorization.authorization_url)
		.expect("url")
		.query_pairs()
		.find(|(key, _)| key == "state")
		.map(|(_, value)| value.into_owned());
	assert_eq!(state.as_deref(), Some(authorization.state.as_str()));
	assert_eq!(
		server.registration_values(),
		vec![serde_json::json!({
			"client_name": "app",
			"redirect_uris": [ROUTE],
			"application_type": "web",
			"grant_types": ["authorization_code", "refresh_token"],
			"response_types": ["code"],
			"token_endpoint_auth_method": "none",
			"scope": "issues:read"
		})]
	);
	let response = route_response(&authorize_in_browser(&authorization.authorization_url).await);
	complete_mcp_sign_in(options.clone(), authorization, response)
		.await
		.expect("complete");
	let stored = options.client.store.load().await.expect("load").expect("state");
	let tokens = stored.tokens.expect("tokens");
	assert_eq!(tokens.access_token, "access-1");
	assert_eq!(tokens.scope.as_deref(), Some("issues:read"));
	assert_eq!(server.token_param(0, "redirect_uri").as_deref(), Some(ROUTE));
	assert_eq!(server.token_param(0, "client_id").as_deref(), Some("client-1"));
}

#[tokio::test]
async fn refreshes_the_stored_tokens_instead_of_redirecting() {
	let server = start_authorization_server(false, false).await;
	let options = options(&server, ROUTE);
	sign_in(options.clone()).await;
	assert_eq!(
		start_mcp_sign_in(options.clone()).await.expect("start"),
		McpSignInStart::Authorized
	);
	assert_eq!(server.authorizations.lock().expect("authorizations").len(), 1);
	assert_eq!(server.grant_types(), vec!["authorization_code", "refresh_token"]);
	let stored = options.client.store.load().await.expect("load").expect("state");
	assert_eq!(stored.tokens.expect("tokens").access_token, "access-2");
}

#[tokio::test]
async fn refuses_to_complete_with_another_redirect_uri_than_the_authorization_request() {
	let server = start_authorization_server(true, true).await;
	let options = options(&server, "http://127.0.0.1:1/callback");
	let authorization = start_redirect(options.clone()).await;
	let response = route_response(&authorize_in_browser(&authorization.authorization_url).await);
	let mut wrong = options;
	wrong.redirect_url = "http://127.0.0.1:2/callback".into();
	let error = complete_mcp_sign_in(wrong, authorization.clone(), response)
		.await
		.expect_err("wrong redirect");
	assert!(
		error.to_string().contains(&format!(
			"but the authorization request used {}",
			authorization.redirect_url
		)),
		"{error}"
	);
	assert!(server.token_requests.lock().expect("requests").is_empty());
}

#[tokio::test]
async fn gives_every_sign_in_a_fresh_state_and_refuses_to_complete_a_superseded_one() {
	let server = start_authorization_server(false, false).await;
	let options = options(&server, ROUTE);
	let first = start_redirect(options.clone()).await;
	let first_response = route_response(&authorize_in_browser(&first.authorization_url).await);
	let second = start_redirect(options.clone()).await;
	assert_ne!(first.state, second.state);
	let error = complete_mcp_sign_in(options, first, first_response)
		.await
		.expect_err("superseded");
	assert!(
		error
			.to_string()
			.contains("Another sign-in to this MCP server started since"),
		"{error}"
	);
	assert!(server.token_requests.lock().expect("requests").is_empty());
}

#[tokio::test]
async fn refuses_a_response_with_another_state() {
	let server = start_authorization_server(false, false).await;
	let options = options(&server, ROUTE);
	let authorization = start_redirect(options.clone()).await;
	let mut response = route_response(&authorize_in_browser(&authorization.authorization_url).await);
	response.state = "other".into();
	let error = complete_mcp_sign_in(options, authorization, response)
		.await
		.expect_err("state");
	assert!(error.to_string().contains("belongs to a different sign-in"), "{error}");
	assert!(server.token_requests.lock().expect("requests").is_empty());
}

#[tokio::test]
async fn refreshes_with_the_stored_client_from_another_redirect_uri() {
	let server = start_authorization_server(false, false).await;
	let options = options(&server, ROUTE);
	sign_in(options.clone()).await;
	let mut other = options.clone();
	other.redirect_url = OTHER_ROUTE.into();
	assert_eq!(
		start_mcp_sign_in(other).await.expect("start"),
		McpSignInStart::Authorized
	);
	assert_eq!(server.registration_values().len(), 1);
	assert_eq!(server.token_param(1, "client_id").as_deref(), Some("client-1"));
	let stored = options.client.store.load().await.expect("load").expect("state");
	assert_eq!(
		stored.client_information.map(|client| client.client_id).as_deref(),
		Some("client-1")
	);
}

#[tokio::test]
async fn drops_the_client_and_its_tokens_for_a_browser_step_on_another_redirect_uri() {
	let server = start_authorization_server(false, false).await;
	let options = options(&server, ROUTE);
	sign_in(options.clone()).await;
	server.revoke_refresh_tokens();
	let mut other = options.clone();
	other.redirect_url = OTHER_ROUTE.into();
	let authorization = start_redirect(other).await;
	let client_id = url::Url::parse(&authorization.authorization_url)
		.expect("url")
		.query_pairs()
		.find(|(key, _)| key == "client_id")
		.map(|(_, value)| value.into_owned());
	assert_eq!(client_id.as_deref(), Some("client-2"));
	let registrations = server.registration_values();
	assert_eq!(registrations[1]["redirect_uris"], serde_json::json!([OTHER_ROUTE]));
	let stored = options.client.store.load().await.expect("load").expect("state");
	assert_eq!(
		stored.client_information.map(|client| client.client_id).as_deref(),
		Some("client-2")
	);
	assert!(stored.tokens.is_none());
}

#[tokio::test]
async fn asks_for_the_granted_scope_plus_the_challenged_one_on_a_step_up() {
	let server = start_authorization_server(false, false).await;
	let mut options = options(&server, ROUTE);
	options.client.settings.scope = Some("issues:read".into());
	sign_in(options.clone()).await;
	let stored = options.client.store.load().await.expect("load").expect("state");
	assert_eq!(stored.tokens.expect("tokens").scope.as_deref(), Some("issues:read"));
	let mut step_up = options.clone();
	step_up.challenge = Some(rusty_mcp::oauth::index::OAuthChallenge {
		error: Some("insufficient_scope".into()),
		scope: Some("issues:write".into()),
		error_description: None,
		resource_metadata_url: None,
	});
	let authorization = sign_in(step_up).await;
	assert_eq!(authorization.scope.as_deref(), Some("issues:read issues:write"));
	assert_eq!(server.grant_types(), vec!["authorization_code", "authorization_code"]);
	let stored = options.client.store.load().await.expect("load").expect("state");
	assert_eq!(
		stored.tokens.expect("tokens").scope.as_deref(),
		Some("issues:read issues:write")
	);
}

#[tokio::test]
async fn uses_a_client_metadata_document_when_the_server_supports_them() {
	let server = start_authorization_server(true, true).await;
	let mut options = options(&server, "http://127.0.0.1:1/callback");
	let documents = McpClientMetadataDocuments {
		base_url: "https://app.example/oauth".into(),
		lists_redirect_url: Arc::new(|_| true),
	};
	options.client.client_metadata_documents = Some(documents.clone());
	let authorization = sign_in(options.clone()).await;
	let client_id = url::Url::parse(&authorization.authorization_url)
		.expect("url")
		.query_pairs()
		.find(|(key, _)| key == "client_id")
		.map(|(_, value)| value.into_owned());
	assert_eq!(client_id.as_deref(), Some("https://app.example/oauth/client.json"));
	assert!(server.registration_values().is_empty());
	assert_eq!(
		server.token_param(0, "client_id").as_deref(),
		Some("https://app.example/oauth/client.json")
	);
	let stored = options.client.store.load().await.expect("load").expect("state");
	assert!(stored.client_information.is_none());
}

#[tokio::test]
async fn fails_at_once_with_an_aborted_signal() {
	let server = start_authorization_server(false, false).await;
	let mut options = options(&server, ROUTE);
	let signal = rusty_mcp::AbortSignal::new();
	options.signal = Some(signal.token());
	signal.abort("stop");
	let error = start_mcp_sign_in(options).await.expect_err("cancelled");
	assert!(matches!(error, McpError::SignInCancelled), "{error:?}");
	assert!(server.registration_values().is_empty());
}
