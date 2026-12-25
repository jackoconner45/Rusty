//! Port of `packages/mcp/src/oauth/callback.ts`: the loopback callback server that receives an
//! authorization response.

use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::oneshot;
use tokio_util::sync::CancellationToken;
use url::Url;

use crate::protocol::jsonrpc::McpError;

#[derive(Clone, Debug, PartialEq)]
pub struct OAuthCallback {
	pub code: String,
	pub state: String,
	pub iss: Option<String>,
}

/// Outcome shown on the browser page after the redirect.
#[derive(Clone, Debug, PartialEq)]
pub enum OAuthCallbackPage {
	Ok,
	Error { message: String, details: Option<String> },
}

impl OAuthCallbackPage {
	fn message(&self) -> String {
		match self {
			OAuthCallbackPage::Ok => "Authorization complete. You may close this window.".to_owned(),
			OAuthCallbackPage::Error { message, details } => match details {
				Some(details) => format!("{message}\n\n{details}"),
				None => message.clone(),
			},
		}
	}
}

fn plain_text(page: &OAuthCallbackPage) -> String {
	page.message()
}

#[derive(Clone, Default)]
pub struct OAuthCallbackServerOptions {
	/// Address to listen on. Default: `127.0.0.1`.
	pub host: Option<String>,
	/// Host name in `redirect_url`. Default: `host`.
	pub redirect_host: Option<String>,
	pub port: Option<u16>,
	pub path: Option<String>,
	/// More paths that receive the callback.
	pub extra_paths: Vec<String>,
	pub timeout_ms: Option<u64>,
	/// Render the browser page as HTML. Default: a plain-text message.
	pub render_page: Option<Arc<dyn Fn(&OAuthCallbackPage) -> String + Send + Sync>>,
}

struct Pending {
	sender: oneshot::Sender<Result<OAuthCallback, McpError>>,
	path: Option<String>,
}

pub struct OAuthCallbackServer {
	pub redirect_url: String,
	paths: Vec<String>,
	timeout_ms: u64,
	render_page: Option<Arc<dyn Fn(&OAuthCallbackPage) -> String + Send + Sync>>,
	pending: Arc<Mutex<HashMap<String, Pending>>>,
	shutdown: CancellationToken,
}

impl OAuthCallbackServer {
	pub async fn listen(options: OAuthCallbackServerOptions) -> Result<Arc<Self>, McpError> {
		let host = options.host.clone().unwrap_or_else(|| "127.0.0.1".to_owned());
		let redirect_host = options.redirect_host.clone().unwrap_or_else(|| host.clone());
		let path = options.path.clone().unwrap_or_else(|| "/callback".to_owned());
		let listener = TcpListener::bind((host.as_str(), options.port.unwrap_or(0)))
			.await
			.map_err(|error| McpError::other(error.to_string()))?;
		let address = listener
			.local_addr()
			.map_err(|error| McpError::other(error.to_string()))?;
		let mut paths = vec![path.clone()];
		paths.extend(options.extra_paths.iter().cloned());
		let server = Arc::new(OAuthCallbackServer {
			redirect_url: format!(
				"http://{}:{}{path}",
				if redirect_host.contains(':') {
					format!("[{redirect_host}]")
				} else {
					redirect_host
				},
				address.port()
			),
			paths,
			timeout_ms: options.timeout_ms.unwrap_or(5 * 60_000),
			render_page: options.render_page.clone(),
			pending: Arc::new(Mutex::new(HashMap::new())),
			shutdown: CancellationToken::new(),
		});
		let accept_server = Arc::clone(&server);
		tokio::spawn(async move {
			loop {
				let accepted = tokio::select! {
					accepted = listener.accept() => accepted,
					_ = accept_server.shutdown.cancelled() => return,
				};
				let Ok((stream, _)) = accepted else {
					continue;
				};
				let connection = Arc::clone(&accept_server);
				let shutdown = accept_server.shutdown.clone();
				tokio::spawn(async move {
					tokio::select! {
						_ = connection.handle(stream) => {}
						_ = shutdown.cancelled() => {}
					}
				});
			}
		});
		Ok(server)
	}

	/// Wait for the authorization response with `state`.
	pub fn wait_for_callback(
		&self,
		state: &str,
		path: Option<String>,
	) -> oneshot::Receiver<Result<OAuthCallback, McpError>> {
		let (sender, receiver) = oneshot::channel();
		let pending = self.pending.clone();
		let state = state.to_owned();
		let timeout_ms = self.timeout_ms;
		if pending.lock().expect("oauth pending").contains_key(&state) {
			tokio::spawn(async move {
				let _ = sender.send(Err(McpError::other("OAuth state is already pending")));
			});
			return receiver;
		}
		pending
			.lock()
			.expect("oauth pending")
			.insert(state.clone(), Pending { sender, path });
		let timer_pending = self.pending.clone();
		tokio::spawn(async move {
			tokio::time::sleep(Duration::from_millis(timeout_ms)).await;
			let removed = timer_pending.lock().expect("oauth pending").remove(&state);
			if let Some(pending) = removed {
				let _ = pending.sender.send(Err(McpError::other("OAuth callback timed out")));
			}
		});
		receiver
	}

	pub async fn close(&self) {
		self.shutdown.cancel();
		let pending = std::mem::take(&mut *self.pending.lock().expect("oauth pending"));
		for (_, pending) in pending {
			let _ = pending
				.sender
				.send(Err(McpError::other("OAuth callback server closed")));
		}
	}

	fn resolve(&self, status: u16, page: OAuthCallbackPage) -> Vec<u8> {
		let (body, content_type) = match &self.render_page {
			Some(render) => (render(&page), "text/html; charset=utf-8"),
			None => (plain_text(&page), "text/plain; charset=utf-8"),
		};
		let reason = match status {
			200 => "OK",
			400 => "Bad Request",
			404 => "Not Found",
			_ => "Error",
		};
		format!(
			"HTTP/1.1 {status} {reason}\r\ncontent-type: {content_type}\r\ncontent-length: {}\r\ncache-control: no-store\r\nconnection: close\r\n\r\n{body}",
			body.len()
		)
		.into_bytes()
	}

	fn reply(&self, status: u16, page: OAuthCallbackPage) -> Vec<u8> {
		self.resolve(status, page)
	}

	async fn handle(&self, mut stream: TcpStream) {
		let mut buffer = vec![0u8; 16 * 1024];
		let mut read = 0usize;
		loop {
			if read >= buffer.len() {
				break;
			}
			match stream.read(&mut buffer[read..]).await {
				Ok(0) => break,
				Ok(count) => {
					read += count;
					if buffer[..read].windows(4).any(|window| window == b"\r\n\r\n") {
						break;
					}
				}
				Err(_) => return,
			}
		}
		let request = String::from_utf8_lossy(&buffer[..read]).into_owned();
		let request_line = request.lines().next().unwrap_or("");
		let mut parts = request_line.split_whitespace();
		let _method = parts.next().unwrap_or("");
		let target = parts.next().unwrap_or("/");
		let response = self.handle_request(target);
		let _ = stream.write_all(&response).await;
		let _ = stream.shutdown().await;
	}

	fn handle_request(&self, target: &str) -> Vec<u8> {
		// Any local process can send a request target `URL` refuses; it must not fail the server.
		let Ok(url) = Url::parse(&self.redirect_url).and_then(|base| base.join(target)) else {
			return self.reply(
				400,
				OAuthCallbackPage::Error {
					message: "Bad request".into(),
					details: None,
				},
			);
		};
		if !self.paths.iter().any(|path| path == url.path()) {
			return self.reply(
				404,
				OAuthCallbackPage::Error {
					message: "Not found".into(),
					details: None,
				},
			);
		}
		let query: HashMap<String, String> = url.query_pairs().into_owned().collect();
		let Some(state) = query.get("state").cloned() else {
			return self.reply(
				400,
				OAuthCallbackPage::Error {
					message: "Invalid or expired OAuth state".into(),
					details: None,
				},
			);
		};
		let pending = self.pending.lock().expect("oauth pending").remove(&state);
		let Some(pending) = pending else {
			return self.reply(
				400,
				OAuthCallbackPage::Error {
					message: "Invalid or expired OAuth state".into(),
					details: None,
				},
			);
		};
		if let Some(expected) = &pending.path {
			if url.path() != expected {
				let _ = pending.sender.send(Err(McpError::other(
					"The authorization response arrived on another redirect URI",
				)));
				return self.reply(
					400,
					OAuthCallbackPage::Error {
						message: "Unexpected redirect URI".into(),
						details: None,
					},
				);
			}
		}
		if let Some(error) = query.get("error") {
			let description = query.get("error_description").cloned().unwrap_or_else(|| error.clone());
			let _ = pending.sender.send(Err(McpError::other(description.clone())));
			return self.reply(
				200,
				OAuthCallbackPage::Error {
					message: "Authorization failed. You may close this window.".into(),
					details: Some(description),
				},
			);
		}
		let Some(code) = query.get("code").cloned() else {
			let _ = pending.sender.send(Err(McpError::other(
				"OAuth callback did not include an authorization code",
			)));
			return self.reply(
				400,
				OAuthCallbackPage::Error {
					message: "Missing authorization code".into(),
					details: None,
				},
			);
		};
		let iss = query.get("iss").cloned().filter(|iss| !iss.is_empty());
		let _ = pending.sender.send(Ok(OAuthCallback { code, state, iss }));
		self.reply(200, OAuthCallbackPage::Ok)
	}
}
