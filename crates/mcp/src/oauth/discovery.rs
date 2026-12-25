//! Port of `packages/mcp/src/oauth/discovery.ts`: OAuth discovery through the MCP server and
//! `WWW-Authenticate` parsing.
//!
//! Adapted from modelcontextprotocol/typescript-sdk v1.29.0 `src/client/auth.ts` (MIT, Anthropic,
//! PBC); see THIRD_PARTY_NOTICES. Enforces authorization-server issuer validation.

use regex::Regex;
use reqwest::Method;
use serde_json::Value;
use url::Url;

use crate::auth_provider::{FetchHandle, FetchRequest, FetchResponse};
use crate::protocol::jsonrpc::McpError;
use crate::protocol::types::LATEST_PROTOCOL_VERSION;

use super::errors::OAuthError;
use super::types::{
	AuthorizationServerMetadata, OAuthChallenge, OAuthProtectedResourceMetadata, OAuthServerInfo,
	parse_authorization_server_metadata, parse_protected_resource_metadata,
};

/// 4xx and 502 mean "not here", so discovery tries the next candidate URL.
fn is_discovery_miss(status: u16) -> bool {
	(400..500).contains(&status) || status == 502
}

/// Path suffix for `/.well-known/<kind><path>`; empty for the root path.
fn path_suffix(pathname: &str) -> &str {
	pathname.strip_suffix('/').unwrap_or(pathname)
}

fn origin(url: &Url) -> String {
	let mut origin = format!("{}://{}", url.scheme(), url.host_str().unwrap_or(""));
	if let Some(port) = url.port() {
		origin.push_str(&format!(":{port}"));
	}
	origin
}

fn url_at(server: &Url, path: &str) -> Result<Url, McpError> {
	Url::parse(&format!("{}{}", origin(server), path)).map_err(McpError::from)
}

fn field(header: &str, name: &str) -> Option<String> {
	let pattern = format!(r#"(?i)(?:^|[,\s]){}=(?:"([^"]*)"|([^\s,]+))"#, regex::escape(name));
	let regex = Regex::new(&pattern).ok()?;
	let captures = regex.captures(header)?;
	let quoted = captures.get(1).map(|group| group.as_str()).unwrap_or("");
	let bare = captures.get(2).map(|group| group.as_str()).unwrap_or("");
	let value = if !quoted.is_empty() { quoted } else { bare };
	if value.is_empty() { None } else { Some(value.to_owned()) }
}

pub fn parse_www_authenticate(header: Option<&str>) -> OAuthChallenge {
	let Some(header) = header else {
		return OAuthChallenge::default();
	};
	let scheme = header.trim_start().split_whitespace().next().map(str::to_lowercase);
	if !matches!(scheme.as_deref(), Some("bearer") | Some("dpop")) {
		return OAuthChallenge::default();
	}
	let resource_metadata_url = field(header, "resource_metadata").and_then(|value| Url::parse(&value).ok());
	OAuthChallenge {
		resource_metadata_url,
		scope: field(header, "scope"),
		error: field(header, "error"),
		error_description: field(header, "error_description"),
	}
}

async fn fetch_metadata(
	url: Url,
	fetch: &FetchHandle,
	protocol_version: &str,
	signal: Option<&tokio_util::sync::CancellationToken>,
) -> Result<FetchResponse, McpError> {
	fetch
		.fetch(
			FetchRequest::new(Method::GET, url)
				.header("Accept", "application/json")
				.header("MCP-Protocol-Version", protocol_version)
				.signal(signal.cloned()),
		)
		.await
}

fn is_network_failure(error: &McpError) -> bool {
	matches!(error, McpError::Other(message) if message.starts_with("fetch failed"))
}

pub struct ProtectedResourceOptions<'a> {
	pub resource_metadata_url: Option<Url>,
	pub protocol_version: Option<String>,
	pub fetch: FetchHandle,
	pub signal: Option<&'a tokio_util::sync::CancellationToken>,
}

pub async fn discover_protected_resource_metadata(
	server_url: &Url,
	options: ProtectedResourceOptions<'_>,
) -> Result<OAuthProtectedResourceMetadata, McpError> {
	let server = server_url.clone();
	let version = options.protocol_version.as_deref().unwrap_or(LATEST_PROTOCOL_VERSION);
	let first = match &options.resource_metadata_url {
		Some(url) => url.clone(),
		None => url_at(
			&server,
			&format!("/.well-known/oauth-protected-resource{}", path_suffix(server.path())),
		)?,
	};
	let mut response = fetch_metadata(first, &options.fetch, version, options.signal).await?;
	if options.resource_metadata_url.is_none() && server.path() != "/" && is_discovery_miss(response.status) {
		response = fetch_metadata(
			url_at(&server, "/.well-known/oauth-protected-resource")?,
			&options.fetch,
			version,
			options.signal,
		)
		.await?;
	}
	if !response.is_success() {
		return Err(McpError::other(format!(
			"HTTP {} loading OAuth protected resource metadata",
			response.status
		)));
	}
	let body: Value = parse_json_body(response).await?;
	parse_protected_resource_metadata(&body)
}

async fn parse_json_body(response: FetchResponse) -> Result<Value, McpError> {
	let text = response.text(None).await?;
	serde_json::from_str(&text).map_err(|_| McpError::other("Invalid JSON"))
}

pub fn build_authorization_server_discovery_urls(
	authorization_server_url: &Url,
) -> Result<Vec<(Url, &'static str)>, McpError> {
	let issuer = authorization_server_url;
	let path = path_suffix(issuer.path());
	let mut urls = vec![
		(
			url_at(issuer, &format!("/.well-known/oauth-authorization-server{path}"))?,
			"oauth",
		),
		(
			url_at(issuer, &format!("/.well-known/openid-configuration{path}"))?,
			"oidc",
		),
	];
	if !path.is_empty() {
		urls.push((
			url_at(issuer, &format!("{path}/.well-known/openid-configuration"))?,
			"oidc",
		));
	}
	Ok(urls)
}

pub struct MetadataOptions {
	pub fetch: FetchHandle,
	pub protocol_version: Option<String>,
	pub skip_issuer_validation: bool,
	pub signal: Option<tokio_util::sync::CancellationToken>,
}

pub async fn discover_authorization_server_metadata(
	authorization_server_url: &Url,
	options: MetadataOptions,
) -> Result<Option<AuthorizationServerMetadata>, McpError> {
	let version = options.protocol_version.as_deref().unwrap_or(LATEST_PROTOCOL_VERSION);
	for (url, _kind) in build_authorization_server_discovery_urls(authorization_server_url)? {
		let response = fetch_metadata(url.clone(), &options.fetch, version, options.signal.as_ref()).await?;
		if !response.is_success() {
			if is_discovery_miss(response.status) {
				continue;
			}
			return Err(McpError::other(format!(
				"HTTP {} loading authorization server metadata from {url}",
				response.status
			)));
		}
		let body: Value = parse_json_body(response).await?;
		let metadata = parse_authorization_server_metadata(&body)?;
		if !options.skip_issuer_validation {
			let expected = authorization_server_url.to_string();
			let trim = |value: &str| value.strip_suffix('/').unwrap_or(value).to_owned();
			if trim(&metadata.issuer) != trim(&expected) {
				return Err(OAuthError::IssuerMismatch {
					expected: Some(expected),
					received: Some(metadata.issuer),
				}
				.into());
			}
		}
		return Ok(Some(metadata));
	}
	Ok(None)
}

pub struct ServerInfoOptions {
	pub resource_metadata_url: Option<Url>,
	/// Metadata document to use instead of discovery. Trusted as configured, so its issuer is not checked.
	pub authorization_server_metadata_url: Option<Url>,
	pub fetch: FetchHandle,
	pub skip_issuer_validation: bool,
	pub signal: Option<tokio_util::sync::CancellationToken>,
}

pub async fn discover_oauth_server_info(
	server_url: &Url,
	options: ServerInfoOptions,
) -> Result<OAuthServerInfo, McpError> {
	let mut resource_metadata: Option<OAuthProtectedResourceMetadata> = None;
	match discover_protected_resource_metadata(
		server_url,
		ProtectedResourceOptions {
			resource_metadata_url: options.resource_metadata_url.clone(),
			protocol_version: None,
			fetch: options.fetch.clone(),
			signal: options.signal.as_ref(),
		},
	)
	.await
	{
		Ok(metadata) => resource_metadata = Some(metadata),
		Err(error) => {
			if is_network_failure(&error) {
				return Err(error);
			}
		}
	}
	if let Some(url) = &options.authorization_server_metadata_url {
		let response = fetch_metadata(
			url.clone(),
			&options.fetch,
			LATEST_PROTOCOL_VERSION,
			options.signal.as_ref(),
		)
		.await?;
		if !response.is_success() {
			return Err(McpError::other(format!(
				"HTTP {} loading authorization server metadata from {url}",
				response.status
			)));
		}
		let body: Value = parse_json_body(response).await?;
		let metadata = parse_authorization_server_metadata(&body)?;
		return Ok(OAuthServerInfo {
			authorization_server_url: metadata.issuer.clone(),
			authorization_server_metadata: Some(metadata),
			resource_metadata,
		});
	}
	let authorization_server_url = resource_metadata
		.as_ref()
		.and_then(|metadata| metadata.authorization_servers.as_ref())
		.and_then(|servers| servers.first())
		.cloned()
		.unwrap_or_else(|| {
			let mut root = server_url.clone();
			root.set_path("/");
			root.to_string()
		});
	let issuer = Url::parse(&authorization_server_url)?;
	let metadata = discover_authorization_server_metadata(
		&issuer,
		MetadataOptions {
			fetch: options.fetch,
			protocol_version: None,
			skip_issuer_validation: options.skip_issuer_validation,
			signal: options.signal,
		},
	)
	.await?;
	Ok(OAuthServerInfo {
		authorization_server_url,
		authorization_server_metadata: metadata,
		resource_metadata,
	})
}

pub fn resource_url_from_server_url(value: &Url) -> Url {
	let mut url = value.clone();
	url.set_fragment(None);
	url
}

pub fn select_resource(
	server_url: &Url,
	metadata: Option<&OAuthProtectedResourceMetadata>,
) -> Result<Option<String>, McpError> {
	let Some(metadata) = metadata else {
		return Ok(None);
	};
	let requested = resource_url_from_server_url(server_url);
	let configured = Url::parse(&metadata.resource)?;
	if requested.origin() != configured.origin() {
		return Err(McpError::other(format!(
			"Protected resource {} does not match MCP server {requested}",
			metadata.resource
		)));
	}
	let requested_path = if requested.path().ends_with('/') {
		requested.path().to_owned()
	} else {
		format!("{}/", requested.path())
	};
	let configured_path = if configured.path().ends_with('/') {
		configured.path().to_owned()
	} else {
		format!("{}/", configured.path())
	};
	if !requested_path.starts_with(&configured_path) {
		return Err(McpError::other(format!(
			"Protected resource {} does not match MCP server {requested}",
			metadata.resource
		)));
	}
	Ok(Some(metadata.resource.clone()))
}
