//! OAuth primitive tests: PKCE, redirect parsing, callback server, landing pages, refresh dispatch.

use rusty_ai::auth::oauth::callback_server::{OAuthCallbackServerOptions, start_oauth_callback_server};
use rusty_ai::auth::oauth::oauth_page::{oauth_error_html, oauth_success_html};
use rusty_ai::auth::oauth::pkce::{generate_pkce, pkce_challenge};
use rusty_ai::auth::oauth::{parse_authorization_input, refresh_oauth_credential};
use rusty_ai::auth::types::OAuthCredential;
use tokio_util::sync::CancellationToken;

#[test]
fn pkce_matches_rfc7636_vector() {
	let verifier = "dBjftJeZ4CVP-mB92K27uhbUJU1p1r_wW1gFWFOEjXk";
	assert_eq!(pkce_challenge(verifier), "E9Melhoa2OwvFrEMTJguCHaoeK1t8URWbuGJSstw-cM");
	let (verifier, challenge) = generate_pkce();
	assert_eq!(verifier.len(), 43);
	assert_eq!(pkce_challenge(&verifier), challenge);
}

#[test]
fn parses_pasted_authorization_inputs() {
	assert_eq!(
		parse_authorization_input("http://localhost:53692/callback?code=abc&state=xyz"),
		(Some(String::from("abc")), Some(String::from("xyz")))
	);
	assert_eq!(
		parse_authorization_input("abc#xyz"),
		(Some(String::from("abc")), Some(String::from("xyz")))
	);
	assert_eq!(
		parse_authorization_input("code=abc&state=xyz"),
		(Some(String::from("abc")), Some(String::from("xyz")))
	);
	assert_eq!(parse_authorization_input("abc"), (Some(String::from("abc")), None));
	assert_eq!(parse_authorization_input("  "), (None, None));
}

#[tokio::test]
async fn callback_server_returns_code_and_serves_page() {
	let server = start_oauth_callback_server(OAuthCallbackServerOptions {
		provider_name: String::from("Test"),
		host: String::from("127.0.0.1"),
		port: 0,
		path: String::from("/callback"),
		redirect_host: None,
		state: Some(String::from("state-1")),
		signal: None,
		timeout_ms: Some(10_000),
	})
	.await
	.expect("server");
	let redirect_uri = server.redirect_uri.clone();
	let wait = tokio::spawn(async move { server.wait().await });
	let response = reqwest::get(format!("{redirect_uri}?code=the-code&state=state-1"))
		.await
		.expect("callback request");
	assert_eq!(response.status(), 200);
	let html = response.text().await.unwrap();
	assert!(html.contains("Authentication successful"));
	assert_eq!(wait.await.unwrap().unwrap().as_deref(), Some("the-code"));
}

#[tokio::test]
async fn callback_server_rejects_state_mismatch() {
	let server = start_oauth_callback_server(OAuthCallbackServerOptions {
		provider_name: String::from("Test"),
		host: String::from("127.0.0.1"),
		port: 0,
		path: String::from("/callback"),
		redirect_host: None,
		state: Some(String::from("expected")),
		signal: None,
		timeout_ms: Some(5_000),
	})
	.await
	.expect("server");
	let redirect_uri = server.redirect_uri.clone();
	let wait = tokio::spawn(async move { server.wait().await });
	let response = reqwest::get(format!("{redirect_uri}?code=x&state=wrong"))
		.await
		.expect("callback request");
	assert_eq!(response.status(), 400);
	let response = reqwest::get(format!("{redirect_uri}?code=right&state=expected"))
		.await
		.expect("callback request");
	assert_eq!(response.status(), 200);
	assert_eq!(wait.await.unwrap().unwrap().as_deref(), Some("right"));
}

#[test]
fn pages_escape_text() {
	let html = oauth_error_html("Failed <script>", Some("a & b"));
	assert!(html.contains("Failed &lt;script&gt;"));
	assert!(html.contains("a &amp; b"));
	assert!(!html.contains("<script>"));
	assert!(oauth_success_html("ok").contains("Authentication successful"));
}

#[tokio::test]
async fn refresh_dispatch_matches_provider_support() {
	let credential = OAuthCredential {
		refresh: String::from("r"),
		access: String::from("a"),
		expires: f64::MAX / 2.0,
		extra: serde_json::Map::new(),
	};
	let refreshed = refresh_oauth_credential("openrouter", &credential, CancellationToken::new())
		.await
		.expect("openrouter refresh returns the credential");
	assert_eq!(refreshed, credential);
	let error = refresh_oauth_credential("unknown", &credential, CancellationToken::new())
		.await
		.expect_err("unknown provider");
	assert!(error.to_string().contains("no OAuth flow"));
}

#[test]
fn credential_wire_tags_match_reference() {
	use rusty_ai::auth::types::{ApiKeyCredential, Credential};
	let oauth = Credential::OAuth(OAuthCredential {
		refresh: String::from("r"),
		access: String::from("a"),
		expires: 1.0,
		extra: serde_json::Map::new(),
	});
	let value = serde_json::to_value(&oauth).unwrap();
	assert_eq!(value["type"], "oauth");
	assert_eq!(serde_json::from_value::<Credential>(value).unwrap(), oauth);
	let api_key = Credential::ApiKey(ApiKeyCredential {
		key: Some(String::from("k")),
		env: None,
	});
	let value = serde_json::to_value(&api_key).unwrap();
	assert_eq!(value["type"], "api_key");
	assert_eq!(serde_json::from_value::<Credential>(value).unwrap(), api_key);
}

struct FakeRedirect {
	uri: String,
	receiver: std::sync::Arc<tokio::sync::Mutex<Option<tokio::sync::oneshot::Receiver<String>>>>,
	waited: std::sync::Arc<std::sync::atomic::AtomicBool>,
}

impl rusty_ai::auth::types::AuthRedirect for FakeRedirect {
	fn uri(&self) -> String {
		self.uri.clone()
	}
	fn wait(&self) -> futures::future::BoxFuture<'static, Result<String, String>> {
		let receiver = std::sync::Arc::clone(&self.receiver);
		let waited = std::sync::Arc::clone(&self.waited);
		Box::pin(async move {
			waited.store(true, std::sync::atomic::Ordering::SeqCst);
			let receiver = receiver
				.lock()
				.await
				.take()
				.ok_or_else(|| String::from("already waited"))?;
			receiver.await.map_err(|_| String::from("redirect closed"))
		})
	}
}

struct CatchInteraction {
	cancel: CancellationToken,
	redirect: std::sync::Mutex<Option<std::sync::Arc<dyn rusty_ai::auth::types::AuthRedirect>>>,
	request_signal: std::sync::Mutex<Option<CancellationToken>>,
}

#[async_trait::async_trait]
impl rusty_ai::auth::types::AuthInteraction for CatchInteraction {
	fn signal(&self) -> CancellationToken {
		self.cancel.clone()
	}
	async fn prompt(&self, _prompt: rusty_ai::auth::types::AuthPrompt) -> Result<String, String> {
		Err(String::from("no prompt"))
	}
	fn notify(&self, _event: rusty_ai::auth::types::AuthEvent) {}
	async fn catch_redirect(
		&self,
		request: rusty_ai::auth::types::AuthRedirectRequest,
	) -> Result<Option<std::sync::Arc<dyn rusty_ai::auth::types::AuthRedirect>>, String> {
		*self.request_signal.lock().unwrap() = Some(request.signal.clone());
		Ok(self.redirect.lock().unwrap().clone())
	}
}

#[test]
fn redirect_authorization_code_parses_errors_and_state() {
	use rusty_ai::auth::oauth::callback_server::authorization_code_from_redirect;
	assert_eq!(
		authorization_code_from_redirect("http://localhost/cb?code=abc&state=s", "Test", Some("s")).unwrap(),
		"abc"
	);
	assert_eq!(
		authorization_code_from_redirect("http://localhost/cb?code=abc", "Test", None).unwrap(),
		"abc"
	);
	assert_eq!(
		authorization_code_from_redirect("http://localhost/cb?code=abc&state=x", "Test", Some("s")).unwrap_err(),
		"State mismatch"
	);
	assert_eq!(
		authorization_code_from_redirect(
			"http://localhost/cb?error=denied&error_description=nope",
			"Example",
			None
		)
		.unwrap_err(),
		"Example authorization failed: nope"
	);
	assert_eq!(
		authorization_code_from_redirect("http://localhost/cb", "Test", None).unwrap_err(),
		"Missing authorization code"
	);
	assert_eq!(
		authorization_code_from_redirect("not a url", "Test", None).unwrap_err(),
		"Expected the full address from the browser's address bar"
	);
}

#[tokio::test]
async fn in_app_redirect_catcher_returns_codes_and_handles_cancel_and_close() {
	use rusty_ai::auth::oauth::callback_server::{AppOAuthRedirectOptions, catch_oauth_redirect_in_app};
	use rusty_ai::auth::types::AuthInteraction;
	let cancel = CancellationToken::new();
	let (sender, receiver) = tokio::sync::oneshot::channel();
	let redirect = std::sync::Arc::new(FakeRedirect {
		uri: String::from("http://localhost:9999/cb"),
		receiver: std::sync::Arc::new(tokio::sync::Mutex::new(Some(receiver))),
		waited: std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false)),
	});
	let interaction = CatchInteraction {
		cancel: cancel.clone(),
		redirect: std::sync::Mutex::new(Some(redirect.clone())),
		request_signal: std::sync::Mutex::new(None),
	};
	let server = catch_oauth_redirect_in_app(
		&interaction,
		AppOAuthRedirectOptions {
			provider_name: String::from("Test"),
			accepts: rusty_ai::auth::types::AuthRedirectAccepts::Loopback { path: None },
			state: Some(String::from("s")),
		},
	)
	.await
	.unwrap()
	.expect("caught");
	assert_eq!(server.redirect_uri, "http://localhost:9999/cb");
	sender
		.send(String::from("http://localhost:9999/cb?code=the-code&state=s"))
		.unwrap();
	let code = server.wait().await.unwrap();
	assert_eq!(code.as_deref(), Some("the-code"));
	for _ in 0..5 {
		tokio::task::yield_now().await;
	}
	let signal = interaction.request_signal.lock().unwrap().clone().unwrap();
	assert!(signal.is_cancelled());

	// Missing app catcher falls back to the caller's loopback listener.
	struct NoCatch(CancellationToken);
	#[async_trait::async_trait]
	impl rusty_ai::auth::types::AuthInteraction for NoCatch {
		fn signal(&self) -> CancellationToken {
			self.0.clone()
		}
		async fn prompt(&self, _prompt: rusty_ai::auth::types::AuthPrompt) -> Result<String, String> {
			Err(String::from("no prompt"))
		}
		fn notify(&self, _event: rusty_ai::auth::types::AuthEvent) {}
	}
	let no_catch = NoCatch(CancellationToken::new());
	assert!(
		catch_oauth_redirect_in_app(
			&no_catch,
			AppOAuthRedirectOptions {
				provider_name: String::from("Test"),
				accepts: rusty_ai::auth::types::AuthRedirectAccepts::Any,
				state: None,
			}
		)
		.await
		.unwrap()
		.is_none()
	);

	// Cancellation resolves None; close rejects.
	for close in [false, true] {
		let (_sender, receiver) = tokio::sync::oneshot::channel();
		let redirect = std::sync::Arc::new(FakeRedirect {
			uri: String::from("http://localhost:9999/cb"),
			receiver: std::sync::Arc::new(tokio::sync::Mutex::new(Some(receiver))),
			waited: std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false)),
		});
		let interaction = CatchInteraction {
			cancel: CancellationToken::new(),
			redirect: std::sync::Mutex::new(Some(redirect)),
			request_signal: std::sync::Mutex::new(None),
		};
		let server = catch_oauth_redirect_in_app(
			&interaction,
			AppOAuthRedirectOptions {
				provider_name: String::from("Test"),
				accepts: rusty_ai::auth::types::AuthRedirectAccepts::Loopback { path: None },
				state: None,
			},
		)
		.await
		.unwrap()
		.expect("caught");
		if close {
			server.close();
		} else {
			server.cancel();
		}
		let result = server.wait().await;
		if close {
			assert_eq!(result.unwrap_err(), "OAuth redirect closed");
		} else {
			assert_eq!(result.unwrap(), None);
		}
	}
	// `cancel` is still trait-accessible through dyn interaction.
	let _ = AuthInteraction::signal(&interaction);
}
