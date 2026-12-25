// Archived reference crate kept as a workspace member; it is not wired into the Rusty product.
#![allow(warnings, clippy::all)]
mod common;

use common::auth_server::{MemoryServerStore, authorize_in_browser, start_authorization_server};
use rusty_mcp::McpError;
use rusty_mcp::oauth::index::{
	LoopbackSignInOptions, McpOAuthClientOptions, McpOAuthSettings, McpOAuthStateStore, McpSignInRedirect,
	McpSignInStart, WaitForLoopbackOptions, complete_mcp_sign_in, listen_for_loopback_sign_in,
	response_from_redirect_url, start_mcp_sign_in,
};

fn pending(redirect_url: &str, state: &str) -> McpSignInRedirect {
	McpSignInRedirect {
		authorization_url: "https://auth.example/authorize".into(),
		redirect_url: redirect_url.into(),
		state: state.into(),
		scope: None,
	}
}

#[tokio::test]
async fn completes_through_the_loopback_callback_server() {
	let server = start_authorization_server(false, false).await;
	let store = MemoryServerStore::new();
	let loopback = listen_for_loopback_sign_in(LoopbackSignInOptions {
		server_url: server.server_url(),
		store: store.clone(),
		settings: McpOAuthSettings::default(),
		client_metadata_documents: None,
		render_page: None,
	})
	.await
	.expect("listen");
	assert!(
		regex::Regex::new(r"^http://127\.0\.0\.1:\d+/callback$")
			.expect("regex")
			.is_match(&loopback.redirect_url)
	);
	let options = rusty_mcp::oauth::index::McpSignInOptions {
		client: McpOAuthClientOptions {
			server_url: server.server_url(),
			store: store.clone(),
			settings: McpOAuthSettings::default(),
			client_name: "app".into(),
			client_metadata_documents: None,
		},
		redirect_url: loopback.redirect_url.clone(),
		challenge: None,
		signal: None,
		fetch: None,
	};
	let authorization = match start_mcp_sign_in(options.clone()).await.expect("start") {
		McpSignInStart::Redirect(redirect) => redirect,
		McpSignInStart::Authorized => panic!("expected the browser step"),
	};
	let response = tokio::spawn(rusty_mcp::oauth::index::wait_for_loopback_sign_in(
		WaitForLoopbackOptions {
			callback: loopback.callback.clone(),
			authorization: authorization.clone(),
			prompt_for_redirect_url: None,
			signal: None,
		},
	));
	let redirect = authorize_in_browser(&authorization.authorization_url).await;
	eprintln!("redirect={redirect}");
	match tokio::time::timeout(std::time::Duration::from_secs(5), reqwest::get(redirect)).await {
		Ok(result) => eprintln!("browser={status}", status = result.expect("browser").status()),
		Err(_) => panic!("browser request timed out"),
	}
	let response = response.await.expect("join").expect("response");
	complete_mcp_sign_in(options, authorization, response)
		.await
		.expect("complete");
	let stored = store.load().await.expect("load").expect("state");
	assert_eq!(stored.tokens.expect("tokens").access_token, "access-1");
	let registrations = server.registration_values();
	assert_eq!(
		registrations[0]["redirect_uris"],
		serde_json::json!([loopback.redirect_url])
	);
	assert_eq!(registrations[0]["application_type"], serde_json::json!("native"));
	loopback.callback.close().await;
}

#[tokio::test]
async fn takes_a_pasted_redirect_url_while_waiting_for_the_callback() {
	let loopback = listen_for_loopback_sign_in(LoopbackSignInOptions {
		server_url: "https://mcp.example/mcp".into(),
		store: MemoryServerStore::new(),
		settings: McpOAuthSettings::default(),
		client_metadata_documents: None,
		render_page: None,
	})
	.await
	.expect("listen");
	let redirect_url = loopback.redirect_url.clone();
	let authorization = pending(&redirect_url, "state-1");
	let pasted = format!("{redirect_url}?code=pasted&state=state-1");
	let response = rusty_mcp::oauth::index::wait_for_loopback_sign_in(WaitForLoopbackOptions {
		callback: loopback.callback.clone(),
		authorization,
		prompt_for_redirect_url: Some(std::sync::Arc::new(move |_| {
			let pasted = pasted.clone();
			Box::pin(async move { Ok(Some(pasted)) })
		})),
		signal: None,
	})
	.await
	.expect("response");
	assert_eq!(response.code, "pasted");
	assert_eq!(response.state, "state-1");
	loopback.callback.close().await;
}

#[tokio::test]
async fn cancels_the_wait_and_an_empty_paste_cancels_too() {
	let loopback = listen_for_loopback_sign_in(LoopbackSignInOptions {
		server_url: "https://mcp.example/mcp".into(),
		store: MemoryServerStore::new(),
		settings: McpOAuthSettings::default(),
		client_metadata_documents: None,
		render_page: None,
	})
	.await
	.expect("listen");
	let signal = rusty_mcp::AbortSignal::new();
	let waiting = rusty_mcp::oauth::index::wait_for_loopback_sign_in(WaitForLoopbackOptions {
		callback: loopback.callback.clone(),
		authorization: pending(&loopback.redirect_url, "state-1"),
		prompt_for_redirect_url: None,
		signal: Some(signal.token()),
	});
	signal.abort("stop");
	let error = waiting.await.expect_err("cancelled");
	assert!(matches!(error, McpError::SignInCancelled), "{error:?}");
	let pasted = rusty_mcp::oauth::index::wait_for_loopback_sign_in(WaitForLoopbackOptions {
		callback: loopback.callback.clone(),
		authorization: pending(&loopback.redirect_url, "state-2"),
		prompt_for_redirect_url: Some(std::sync::Arc::new(|_| Box::pin(async { Ok(None) }))),
		signal: None,
	});
	let error = pasted.await.expect_err("cancelled");
	assert!(matches!(error, McpError::SignInCancelled), "{error:?}");
	loopback.callback.close().await;
}

#[tokio::test]
async fn rejects_a_response_on_another_redirect_path() {
	let loopback = listen_for_loopback_sign_in(LoopbackSignInOptions {
		server_url: "https://mcp.example/mcp".into(),
		store: MemoryServerStore::new(),
		settings: McpOAuthSettings::default(),
		client_metadata_documents: Some(rusty_mcp::oauth::index::McpClientMetadataDocuments {
			base_url: "https://app.example/oauth".into(),
			lists_redirect_url: std::sync::Arc::new(|_| true),
		}),
		render_page: None,
	})
	.await
	.expect("listen");
	let rejected = tokio::spawn(rusty_mcp::oauth::index::wait_for_loopback_sign_in(
		WaitForLoopbackOptions {
			callback: loopback.callback.clone(),
			authorization: pending(&format!("{}/server-id", loopback.redirect_url), "state-1"),
			prompt_for_redirect_url: None,
			signal: None,
		},
	));
	reqwest::get(format!("{}?code=c&state=state-1", loopback.redirect_url))
		.await
		.expect("browser");
	let error = rejected.await.expect("join").expect_err("wrong path");
	assert!(error.to_string().contains("arrived on another redirect URI"), "{error}");
	loopback.callback.close().await;
}

#[tokio::test]
async fn reads_pasted_redirect_urls() {
	let authorization = pending("http://127.0.0.1:1234/callback/server-id", "state-1");
	let redirect_url = authorization.redirect_url.clone();
	let response = response_from_redirect_url(&format!(" {redirect_url}?code=c&state=state-1&iss=x "), &authorization)
		.expect("response");
	assert_eq!(response.code, "c");
	assert_eq!(response.state, "state-1");
	assert_eq!(response.iss.as_deref(), Some("x"));
	let error =
		response_from_redirect_url(&format!("{redirect_url}?code=c&state=other"), &authorization).expect_err("state");
	assert!(error.to_string().contains("belongs to a different sign-in"), "{error}");
	let error = response_from_redirect_url("http://127.0.0.1:1234/callback?code=c&state=state-1", &authorization)
		.expect_err("path");
	assert!(
		error.to_string().contains("does not match this sign-in's redirect URI"),
		"{error}"
	);
	let error =
		response_from_redirect_url(&format!("{redirect_url}?error=access_denied"), &authorization).expect_err("error");
	assert!(error.to_string().contains("access_denied"), "{error}");
	let error = response_from_redirect_url("code=c", &authorization).expect_err("not a url");
	assert!(error.to_string().contains("Expected the full redirect URL"), "{error}");
}
