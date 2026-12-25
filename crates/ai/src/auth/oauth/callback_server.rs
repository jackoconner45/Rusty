//! Port of `packages/ai/src/auth/oauth/callback-server.ts` (loopback redirect handler).

#![allow(
	clippy::collapsible_if,
	clippy::type_complexity,
	clippy::extend_with_drain,
	clippy::large_enum_variant,
	clippy::manual_map,
	clippy::unnecessary_filter_map,
	clippy::while_let_loop,
	clippy::explicit_counter_loop,
	clippy::never_loop,
	clippy::needless_return
)]

use std::collections::HashMap;

use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;
use tokio::sync::oneshot;
use tokio_util::sync::CancellationToken;

use crate::auth::oauth::oauth_page::{oauth_error_html, oauth_success_html};
use crate::auth::types::{AuthInteraction, AuthRedirectAccepts, AuthRedirectRequest};

#[derive(Clone, Debug)]
pub struct OAuthCallbackServerOptions {
	pub provider_name: String,
	pub host: String,
	pub port: u16,
	pub path: String,
	pub redirect_host: Option<String>,
	pub state: Option<String>,
	pub signal: Option<CancellationToken>,
	pub timeout_ms: Option<u64>,
}

#[derive(Debug)]
pub struct OAuthCallbackServer {
	pub redirect_uri: String,
	receiver: oneshot::Receiver<Result<Option<String>, String>>,
	cancel: CancellationToken,
	close: CancellationToken,
	watch_close: bool,
}

impl OAuthCallbackServer {
	/// Waits for the authorization code; `Ok(None)` after `cancel()`.
	pub async fn wait(mut self) -> Result<Option<String>, String> {
		loop {
			match self.receiver.try_recv() {
				Ok(Ok(code)) => return Ok(code),
				Ok(Err(error)) => return Err(error),
				Err(oneshot::error::TryRecvError::Closed) => return Err(String::from("OAuth callback server closed")),
				Err(oneshot::error::TryRecvError::Empty) => {}
			}
			if self.cancel.is_cancelled() {
				return Ok(None);
			}
			let watch_close = self.watch_close;
			tokio::select! {
				biased;
				_ = self.close.cancelled(), if watch_close => return Err(String::from("OAuth callback server closed")),
				result = &mut self.receiver => {
					return match result {
						Ok(Ok(code)) => Ok(code),
						Ok(Err(error)) => Err(error),
						Err(_) => Ok(None),
					};
				}
				_ = self.cancel.cancelled() => return Ok(None),
			}
		}
	}

	pub fn cancel(&self) {
		self.cancel.cancel();
	}

	pub fn close(&self) {
		self.close.cancel();
	}

	pub(crate) fn cancel_token(&self) -> CancellationToken {
		self.cancel.clone()
	}
}

/// The authorization code in a redirect address, rejecting state mismatch, provider errors, or a missing code.
pub fn authorization_code_from_redirect(
	address: &str,
	provider_name: &str,
	state: Option<&str>,
) -> Result<String, String> {
	let url = reqwest::Url::parse(address.trim())
		.map_err(|_| String::from("Expected the full address from the browser's address bar"))?;
	let params: HashMap<String, String> = url.query_pairs().into_owned().collect();
	if let Some(expected) = state {
		if params.get("state").map(String::as_str) != Some(expected) {
			return Err(String::from("State mismatch"));
		}
	}
	if let Some(error) = params.get("error") {
		let description = params
			.get("error_description")
			.cloned()
			.unwrap_or_else(|| error.clone());
		return Err(format!("{provider_name} authorization failed: {description}"));
	}
	params
		.get("code")
		.cloned()
		.ok_or_else(|| String::from("Missing authorization code"))
}

/// Options for an app-owned redirect catcher.
#[derive(Clone, Debug)]
pub struct AppOAuthRedirectOptions {
	pub provider_name: String,
	pub accepts: AuthRedirectAccepts,
	pub state: Option<String>,
}

/// Ask the app to catch the browser redirect; `Ok(None)` falls back to a loopback server.
pub async fn catch_oauth_redirect_in_app(
	interaction: &dyn AuthInteraction,
	options: AppOAuthRedirectOptions,
) -> Result<Option<OAuthCallbackServer>, String> {
	let stop = CancellationToken::new();
	let request_signal = interaction.signal().child_token();
	let stop_for_request = stop.clone();
	let request_signal_for_watch = request_signal.clone();
	tokio::spawn(async move {
		stop_for_request.cancelled().await;
		request_signal_for_watch.cancel();
	});
	let redirect = interaction
		.catch_redirect(AuthRedirectRequest {
			accepts: options.accepts,
			state: options.state.clone(),
			signal: request_signal,
		})
		.await?;
	let Some(redirect) = redirect else {
		stop.cancel();
		return Ok(None);
	};
	let redirect_uri = redirect.uri();
	let (sender, receiver) = oneshot::channel::<Result<Option<String>, String>>();
	let cancel = CancellationToken::new();
	let close = CancellationToken::new();
	let provider_name = options.provider_name;
	let expected_state = options.state;
	let interaction_signal = interaction.signal();
	let cancel_for_task = cancel.clone();
	let close_for_task = close.clone();
	let stop_for_task = stop;
	tokio::spawn(async move {
		let result = tokio::select! {
			result = redirect.wait() => match result {
				Ok(address) => authorization_code_from_redirect(&address, &provider_name, expected_state.as_deref()).map(Some),
				Err(error) => Err(error),
			},
			_ = cancel_for_task.cancelled() => Ok(None),
			_ = interaction_signal.cancelled() => Err(String::from("Login cancelled")),
			_ = close_for_task.cancelled() => Err(if interaction_signal.is_cancelled() {
				String::from("Login cancelled")
			} else {
				String::from("OAuth redirect closed")
			}),
		};
		stop_for_task.cancel();
		let _ = sender.send(result);
	});
	Ok(Some(OAuthCallbackServer {
		redirect_uri,
		receiver,
		cancel,
		close,
		watch_close: false,
	}))
}

fn parse_query(query: &str) -> HashMap<String, String> {
	let mut params = HashMap::new();
	for pair in query.split('&') {
		if pair.is_empty() {
			continue;
		}
		let (key, value) = pair.split_once('=').unwrap_or((pair, ""));
		let key = urlencoding::decode(key)
			.map(|value| value.into_owned())
			.unwrap_or_else(|_| key.to_string());
		let value = urlencoding::decode(value)
			.map(|value| value.into_owned())
			.unwrap_or_else(|_| value.to_string());
		params.insert(key, value);
	}
	params
}

async fn send_page(socket: &mut tokio::net::TcpStream, status: u16, reason: &str, html: &str) {
	let response = format!(
		"HTTP/1.1 {status} {reason}\r\ncontent-type: text/html; charset=utf-8\r\ncache-control: no-store\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{html}",
		html.len()
	);
	let _ = socket.write_all(response.as_bytes()).await;
	let _ = socket.shutdown().await;
}

/// Starts a loopback server that resolves with the authorization code.
pub async fn start_oauth_callback_server(options: OAuthCallbackServerOptions) -> Option<OAuthCallbackServer> {
	if options.signal.as_ref().is_some_and(CancellationToken::is_cancelled) {
		return None;
	}
	let listener = TcpListener::bind((options.host.as_str(), options.port)).await.ok()?;
	let address = listener.local_addr().ok()?;
	let redirect_host = options.redirect_host.clone().unwrap_or_else(|| options.host.clone());
	let redirect_uri = format!(
		"http://{}:{}{}",
		if redirect_host.contains(':') {
			format!("[{redirect_host}]")
		} else {
			redirect_host
		},
		address.port(),
		options.path
	);
	let (code_tx, code_rx) = oneshot::channel::<Result<Option<String>, String>>();
	let internal_cancel = CancellationToken::new();
	let cancel = internal_cancel.clone();
	let close = CancellationToken::new();
	let close_for_task = close.clone();
	let signal = options.signal.clone();
	let provider_name = options.provider_name.clone();
	let path = options.path.clone();
	let expected_state = options.state.clone();
	let timeout_ms = options.timeout_ms;
	tokio::spawn(async move {
		let mut code_tx = Some(code_tx);
		let deadline = timeout_ms.map(|ms| tokio::time::Instant::now() + std::time::Duration::from_millis(ms));
		loop {
			let accept = tokio::select! {
				accept = listener.accept() => accept,
				_ = internal_cancel.cancelled() => break,
				_ = close_for_task.cancelled() => break,
				_ = async {
					match &signal {
						Some(signal) => signal.cancelled().await,
						None => std::future::pending().await,
					}
				} => break,
				_ = async {
					match deadline {
						Some(deadline) => tokio::time::sleep_until(deadline).await,
						None => std::future::pending().await,
					}
				} => {
					if let Some(tx) = code_tx.take() {
						let _ = tx.send(Err(format!("{provider_name} sign-in timed out")));
					}
					break;
				}
			};
			let Ok((mut socket, _)) = accept else { break };
			let mut buffer = Vec::new();
			let mut chunk = [0u8; 4096];
			loop {
				let read = match socket.read(&mut chunk).await {
					Ok(read) => read,
					Err(_) => break,
				};
				if read == 0 {
					break;
				}
				buffer.extend_from_slice(&chunk[..read]);
				if buffer.windows(4).any(|window| window == b"\r\n\r\n") {
					break;
				}
			}
			let request = String::from_utf8_lossy(&buffer);
			let Some(request_line) = request.lines().next() else {
				continue;
			};
			let mut parts = request_line.split_whitespace();
			let method = parts.next().unwrap_or_default();
			let target = parts.next().unwrap_or("/");
			let (request_path, query) = target.split_once('?').unwrap_or((target, ""));
			if method != "GET" || request_path != path {
				send_page(
					&mut socket,
					404,
					"Not Found",
					&oauth_error_html("Callback route not found.", None),
				)
				.await;
				continue;
			}
			let params = parse_query(query);
			if let Some(expected_state) = &expected_state {
				if params.get("state").map(String::as_str) != Some(expected_state.as_str()) {
					send_page(
						&mut socket,
						400,
						"Bad Request",
						&oauth_error_html("State mismatch.", None),
					)
					.await;
					continue;
				}
			}
			if let Some(error) = params.get("error") {
				let description = params
					.get("error_description")
					.cloned()
					.unwrap_or_else(|| error.clone());
				send_page(
					&mut socket,
					400,
					"Bad Request",
					&oauth_error_html(&format!("{provider_name} authorization failed."), Some(&description)),
				)
				.await;
				if let Some(tx) = code_tx.take() {
					let _ = tx.send(Err(format!("{provider_name} authorization failed: {description}")));
				}
				break;
			}
			let Some(code) = params.get("code").cloned() else {
				send_page(
					&mut socket,
					400,
					"Bad Request",
					&oauth_error_html("Missing authorization code.", None),
				)
				.await;
				continue;
			};
			send_page(
				&mut socket,
				200,
				"OK",
				&oauth_success_html(&format!("Signed in to {provider_name}. You may now close this page.")),
			)
			.await;
			if let Some(tx) = code_tx.take() {
				let _ = tx.send(Ok(Some(code)));
			}
			break;
		}
	});
	Some(OAuthCallbackServer {
		redirect_uri,
		receiver: code_rx,
		cancel,
		close,
		watch_close: true,
	})
}
