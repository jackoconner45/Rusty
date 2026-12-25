//! Port of `packages/mcp/src/oauth/types.ts`: OAuth wire types and structural validation.
//!
//! Adapted from modelcontextprotocol/typescript-sdk v1.29.0 (MIT, Anthropic, PBC); see
//! THIRD_PARTY_NOTICES. Rewritten with dependency-free validation in the reference.

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use url::Url;

use crate::protocol::jsonrpc::McpError;

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub struct OAuthProtectedResourceMetadata {
	pub resource: String,
	#[serde(default, skip_serializing_if = "Option::is_none")]
	pub authorization_servers: Option<Vec<String>>,
	#[serde(default, skip_serializing_if = "Option::is_none")]
	pub scopes_supported: Option<Vec<String>>,
	#[serde(flatten)]
	pub extra: Map<String, Value>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub struct AuthorizationServerMetadata {
	pub issuer: String,
	pub authorization_endpoint: String,
	pub token_endpoint: String,
	#[serde(default, skip_serializing_if = "Option::is_none")]
	pub registration_endpoint: Option<String>,
	#[serde(default, skip_serializing_if = "Option::is_none")]
	pub scopes_supported: Option<Vec<String>>,
	pub response_types_supported: Vec<String>,
	#[serde(default, skip_serializing_if = "Option::is_none")]
	pub grant_types_supported: Option<Vec<String>>,
	#[serde(default, skip_serializing_if = "Option::is_none")]
	pub token_endpoint_auth_methods_supported: Option<Vec<String>>,
	#[serde(default, skip_serializing_if = "Option::is_none")]
	pub code_challenge_methods_supported: Option<Vec<String>>,
	#[serde(default, skip_serializing_if = "Option::is_none")]
	pub client_id_metadata_document_supported: Option<bool>,
	/// Whether authorization responses carry an `iss` parameter (RFC 9207).
	#[serde(default, skip_serializing_if = "Option::is_none")]
	pub authorization_response_iss_parameter_supported: Option<bool>,
	#[serde(flatten)]
	pub extra: Map<String, Value>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct OAuthTokens {
	pub access_token: String,
	pub token_type: String,
	#[serde(default, skip_serializing_if = "Option::is_none")]
	pub expires_in: Option<f64>,
	#[serde(default, skip_serializing_if = "Option::is_none")]
	pub scope: Option<String>,
	#[serde(default, skip_serializing_if = "Option::is_none")]
	pub refresh_token: Option<String>,
	#[serde(default, skip_serializing_if = "Option::is_none")]
	pub id_token: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, Default)]
pub struct OAuthClientMetadata {
	pub redirect_uris: Vec<String>,
	#[serde(default, skip_serializing_if = "Option::is_none")]
	pub token_endpoint_auth_method: Option<String>,
	#[serde(default, skip_serializing_if = "Option::is_none")]
	pub grant_types: Option<Vec<String>>,
	#[serde(default, skip_serializing_if = "Option::is_none")]
	pub response_types: Option<Vec<String>>,
	/// OpenID Connect client type, `native` or `web`.
	#[serde(default, skip_serializing_if = "Option::is_none")]
	pub application_type: Option<String>,
	#[serde(default, skip_serializing_if = "Option::is_none")]
	pub client_name: Option<String>,
	#[serde(default, skip_serializing_if = "Option::is_none")]
	pub client_uri: Option<String>,
	#[serde(default, skip_serializing_if = "Option::is_none")]
	pub logo_uri: Option<String>,
	#[serde(default, skip_serializing_if = "Option::is_none")]
	pub scope: Option<String>,
	#[serde(default, skip_serializing_if = "Option::is_none")]
	pub contacts: Option<Vec<String>>,
	#[serde(default, skip_serializing_if = "Option::is_none")]
	pub tos_uri: Option<String>,
	#[serde(default, skip_serializing_if = "Option::is_none")]
	pub policy_uri: Option<String>,
	#[serde(default, skip_serializing_if = "Option::is_none")]
	pub jwks_uri: Option<String>,
	#[serde(default, skip_serializing_if = "Option::is_none")]
	pub jwks: Option<Value>,
	#[serde(default, skip_serializing_if = "Option::is_none")]
	pub software_id: Option<String>,
	#[serde(default, skip_serializing_if = "Option::is_none")]
	pub software_version: Option<String>,
	#[serde(default, skip_serializing_if = "Option::is_none")]
	pub software_statement: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, Default)]
pub struct OAuthClientInformation {
	pub client_id: String,
	#[serde(default, skip_serializing_if = "Option::is_none")]
	pub client_secret: Option<String>,
	#[serde(default, skip_serializing_if = "Option::is_none")]
	pub client_id_issued_at: Option<f64>,
	#[serde(default, skip_serializing_if = "Option::is_none")]
	pub client_secret_expires_at: Option<f64>,
	/// `redirect_uris` of a stored client (its full metadata).
	#[serde(default, skip_serializing_if = "Option::is_none")]
	pub redirect_uris: Option<Vec<String>>,
	#[serde(default, skip_serializing_if = "Option::is_none")]
	pub token_endpoint_auth_method: Option<String>,
	#[serde(default, skip_serializing_if = "Option::is_none")]
	pub application_type: Option<String>,
	#[serde(default, skip_serializing_if = "Option::is_none")]
	pub client_name: Option<String>,
	#[serde(flatten)]
	pub extra: Map<String, Value>,
}

/// A stored client, with or without its registration metadata.
pub type OAuthClientInformationMixed = OAuthClientInformation;
pub type OAuthClientInformationFull = OAuthClientInformation;

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct OAuthDiscoveryState {
	pub authorization_server_url: String,
	#[serde(default, skip_serializing_if = "Option::is_none")]
	pub authorization_server_metadata: Option<AuthorizationServerMetadata>,
	#[serde(default, skip_serializing_if = "Option::is_none")]
	pub resource_metadata: Option<OAuthProtectedResourceMetadata>,
	#[serde(default, skip_serializing_if = "Option::is_none")]
	pub resource_metadata_url: Option<String>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct OAuthServerInfo {
	pub authorization_server_url: String,
	pub authorization_server_metadata: Option<AuthorizationServerMetadata>,
	pub resource_metadata: Option<OAuthProtectedResourceMetadata>,
}

#[derive(Clone, Debug, PartialEq, Default)]
pub struct OAuthChallenge {
	pub resource_metadata_url: Option<Url>,
	pub scope: Option<String>,
	pub error: Option<String>,
	pub error_description: Option<String>,
}

fn object<'a>(value: &'a Value, name: &str) -> Result<&'a Map<String, Value>, McpError> {
	value
		.as_object()
		.ok_or_else(|| McpError::other(format!("Invalid {name}")))
}

fn required_string(value: Option<&Value>, name: &str) -> Result<String, McpError> {
	match value.and_then(Value::as_str) {
		Some(text) if !text.is_empty() => Ok(text.to_owned()),
		_ => Err(McpError::other(format!("Invalid {name}"))),
	}
}

/// Treats `null` and `""` as absent: servers send them for fields they have no value for.
fn is_absent(value: Option<&Value>) -> bool {
	matches!(value, None | Some(Value::Null)) || matches!(value, Some(Value::String(text)) if text.is_empty())
}

fn optional_string(value: Option<&Value>, name: &str) -> Result<Option<String>, McpError> {
	if is_absent(value) {
		return Ok(None);
	}
	required_string(value, name).map(Some)
}

fn optional_strings(value: Option<&Value>, name: &str) -> Result<Option<Vec<String>>, McpError> {
	match value {
		None | Some(Value::Null) => Ok(None),
		Some(Value::Array(items)) => {
			let mut strings = Vec::new();
			for item in items {
				match item.as_str() {
					Some(text) => strings.push(text.to_owned()),
					None => return Err(McpError::other(format!("Invalid {name}"))),
				}
			}
			Ok(Some(strings))
		}
		Some(_) => Err(McpError::other(format!("Invalid {name}"))),
	}
}

pub fn is_http_url(url: &Url) -> bool {
	url.scheme() == "http" || url.scheme() == "https"
}

/// Accepts only `http:` and `https:` URLs: the authorization endpoint is opened with the platform
/// URL handler, so another protocol would launch local programs.
fn safe_url(value: Option<&Value>, name: &str) -> Result<String, McpError> {
	let text = required_string(value, name)?;
	match Url::parse(&text) {
		Ok(url) if is_http_url(&url) => Ok(text),
		_ => Err(McpError::other(format!("Invalid {name}"))),
	}
}

fn optional_url(value: Option<&Value>, name: &str) -> Result<Option<String>, McpError> {
	if is_absent(value) {
		Ok(None)
	} else {
		safe_url(value, name).map(Some)
	}
}

pub fn parse_protected_resource_metadata(value: &Value) -> Result<OAuthProtectedResourceMetadata, McpError> {
	let input = object(value, "OAuth protected resource metadata")?;
	let mut extra = input.clone();
	extra.remove("resource");
	extra.remove("authorization_servers");
	extra.remove("scopes_supported");
	let authorization_servers = match optional_strings(input.get("authorization_servers"), "authorization_servers")? {
		Some(urls) => Some(
			urls.iter()
				.map(|url| safe_url(Some(&Value::String(url.clone())), "authorization server URL"))
				.collect::<Result<Vec<_>, _>>()?,
		),
		None => None,
	};
	Ok(OAuthProtectedResourceMetadata {
		resource: safe_url(input.get("resource"), "OAuth protected resource metadata resource")?,
		authorization_servers,
		scopes_supported: optional_strings(input.get("scopes_supported"), "scopes_supported")?,
		extra,
	})
}

pub fn parse_authorization_server_metadata(value: &Value) -> Result<AuthorizationServerMetadata, McpError> {
	let input = object(value, "authorization server metadata")?;
	let response_types = optional_strings(input.get("response_types_supported"), "response_types_supported")?;
	let Some(response_types) = response_types else {
		return Err(McpError::other("Invalid response_types_supported"));
	};
	let known = [
		"issuer",
		"authorization_endpoint",
		"token_endpoint",
		"registration_endpoint",
		"scopes_supported",
		"response_types_supported",
		"grant_types_supported",
		"token_endpoint_auth_methods_supported",
		"code_challenge_methods_supported",
		"client_id_metadata_document_supported",
		"authorization_response_iss_parameter_supported",
	];
	let mut extra = input.clone();
	for key in known {
		extra.remove(key);
	}
	Ok(AuthorizationServerMetadata {
		issuer: safe_url(input.get("issuer"), "authorization server issuer")?,
		authorization_endpoint: safe_url(input.get("authorization_endpoint"), "authorization endpoint")?,
		token_endpoint: safe_url(input.get("token_endpoint"), "token endpoint")?,
		registration_endpoint: optional_url(input.get("registration_endpoint"), "registration endpoint")?,
		scopes_supported: optional_strings(input.get("scopes_supported"), "scopes_supported")?,
		response_types_supported: response_types,
		grant_types_supported: optional_strings(input.get("grant_types_supported"), "grant_types_supported")?,
		token_endpoint_auth_methods_supported: optional_strings(
			input.get("token_endpoint_auth_methods_supported"),
			"token_endpoint_auth_methods_supported",
		)?,
		code_challenge_methods_supported: optional_strings(
			input.get("code_challenge_methods_supported"),
			"code_challenge_methods_supported",
		)?,
		client_id_metadata_document_supported: input
			.get("client_id_metadata_document_supported")
			.and_then(Value::as_bool),
		authorization_response_iss_parameter_supported: input
			.get("authorization_response_iss_parameter_supported")
			.and_then(Value::as_bool),
		extra,
	})
}

pub fn parse_oauth_tokens(value: &Value) -> Result<OAuthTokens, McpError> {
	let input = object(value, "OAuth token response")?;
	let expires = if is_absent(input.get("expires_in")) {
		None
	} else {
		match input.get("expires_in").and_then(Value::as_f64) {
			Some(expires) if expires.is_finite() => Some(expires),
			_ => return Err(McpError::other("Invalid expires_in")),
		}
	};
	Ok(OAuthTokens {
		access_token: required_string(input.get("access_token"), "access_token")?,
		token_type: required_string(input.get("token_type"), "token_type")?,
		expires_in: expires,
		scope: optional_string(input.get("scope"), "scope")?,
		refresh_token: optional_string(input.get("refresh_token"), "refresh_token")?,
		id_token: optional_string(input.get("id_token"), "id_token")?,
	})
}

pub fn parse_client_information(value: &Value) -> Result<OAuthClientInformationFull, McpError> {
	let input = object(value, "OAuth client registration response")?;
	let mut extra = input.clone();
	let known = [
		"client_id",
		"client_secret",
		"client_id_issued_at",
		"client_secret_expires_at",
		"redirect_uris",
		"token_endpoint_auth_method",
		"application_type",
		"client_name",
	];
	for key in known {
		extra.remove(key);
	}
	Ok(OAuthClientInformation {
		client_id: required_string(input.get("client_id"), "client_id")?,
		client_secret: optional_string(input.get("client_secret"), "client_secret")?,
		client_id_issued_at: input.get("client_id_issued_at").and_then(Value::as_f64),
		client_secret_expires_at: input.get("client_secret_expires_at").and_then(Value::as_f64),
		redirect_uris: Some(optional_strings(input.get("redirect_uris"), "redirect_uris")?.unwrap_or_default()),
		token_endpoint_auth_method: optional_string(
			input.get("token_endpoint_auth_method"),
			"token_endpoint_auth_method",
		)?,
		application_type: optional_string(input.get("application_type"), "application_type")?,
		client_name: optional_string(input.get("client_name"), "client_name")?,
		extra,
	})
}
