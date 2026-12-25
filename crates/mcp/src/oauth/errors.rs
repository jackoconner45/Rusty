//! Port of `packages/mcp/src/oauth/errors.ts`: the errors of the OAuth flow.

use std::fmt;

/// An OAuth error, ported from the reference error classes.
#[derive(Clone, Debug, PartialEq)]
pub enum OAuthError {
	/// An OAuth error response (`error`, `error_description`, `error_uri`).
	Token {
		code: String,
		message: String,
		error_uri: Option<String>,
	},
	/// Discovered authorization server metadata names another issuer.
	IssuerMismatch {
		expected: Option<String>,
		received: Option<String>,
	},
	/// Credentials would go to a non-HTTPS, non-loopback endpoint.
	InsecureEndpoint(String),
	/// Dynamic client registration failed.
	Registration { status: u16, body: String },
	/// The user has to authorize (again) in a browser.
	AuthorizationRequired,
	/// Another process holds the store's refresh lock for the whole wait.
	RefreshLockBusy,
}

impl OAuthError {
	pub fn code(&self) -> Option<&str> {
		match self {
			OAuthError::Token { code, .. } => Some(code),
			_ => None,
		}
	}
}

fn format_issuer(issuer: &Option<String>) -> String {
	match issuer {
		None => "none".to_owned(),
		Some(value) => serde_json::to_string(value).unwrap_or_else(|_| format!("\"{value}\"")),
	}
}

impl fmt::Display for OAuthError {
	fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
		match self {
			OAuthError::Token {
				code,
				message,
				error_uri: _,
			} => {
				if message.is_empty() {
					write!(f, "{code}")
				} else {
					write!(f, "{message}")
				}
			}
			OAuthError::IssuerMismatch { expected, received } => write!(
				f,
				"OAuth issuer mismatch: expected {}, received {}",
				format_issuer(expected),
				format_issuer(received)
			),
			OAuthError::InsecureEndpoint(endpoint) => {
				write!(f, "Refusing to send OAuth credentials to non-HTTPS endpoint {endpoint}")
			}
			OAuthError::Registration { status, body } => {
				write!(
					f,
					"OAuth dynamic client registration failed with status {status}: {body}"
				)
			}
			OAuthError::AuthorizationRequired => {
				write!(f, "MCP OAuth authorization requires user interaction")
			}
			OAuthError::RefreshLockBusy => {
				write!(f, "Another process is refreshing the MCP server's tokens")
			}
		}
	}
}

impl std::error::Error for OAuthError {}
