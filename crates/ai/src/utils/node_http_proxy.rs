//! Port of `packages/ai/src/utils/node-http-proxy.ts`.

use std::collections::BTreeMap;

use crate::types::ProviderEnv;
use crate::utils::provider_env::get_provider_env_value;

pub const UNSUPPORTED_PROXY_PROTOCOL_MESSAGE: &str =
	"Unsupported proxy protocol. SOCKS and PAC proxy URLs are not supported; use an HTTP or HTTPS proxy URL.";

fn default_proxy_port(protocol: &str) -> u16 {
	match protocol {
		"ftp" => 21,
		"gopher" => 70,
		"http" | "ws" => 80,
		"https" | "wss" => 443,
		_ => 0,
	}
}

fn get_proxy_env(key: &str, env: Option<&ProviderEnv>) -> String {
	let lowercase = key.to_lowercase();
	let uppercase = key.to_uppercase();
	for candidate in [lowercase.as_str(), uppercase.as_str()] {
		if let Some(value) = env.and_then(|env| env.get(candidate)).filter(|value| !value.is_empty()) {
			return value.clone();
		}
		if let Some(value) = get_provider_env_value(candidate, None).filter(|value| !value.is_empty()) {
			return value;
		}
	}
	String::new()
}

fn strip_brackets(host: &str) -> &str {
	if host.starts_with('[') && host.ends_with(']') {
		&host[1..host.len() - 1]
	} else {
		host
	}
}

fn parse_no_proxy_entry(entry: &str) -> Option<(String, u16)> {
	let trimmed = entry.trim().to_lowercase();
	if trimmed.is_empty() {
		return None;
	}
	if trimmed.starts_with('[') {
		if let Some(closing) = trimmed.find(']') {
			let host = trimmed[1..closing].to_string();
			let rest = &trimmed[closing + 1..];
			if let Some(port) = rest.strip_prefix(':') {
				return Some((host, port.parse().unwrap_or(0)));
			}
			return Some((host, 0));
		}
	}
	if trimmed.matches(':').count() > 1 {
		return Some((trimmed, 0));
	}
	if let Some((host, port)) = trimmed.rsplit_once(':') {
		if let Ok(port) = port.parse::<u16>() {
			return Some((host.to_string(), port));
		}
	}
	Some((trimmed, 0))
}

fn should_proxy_hostname(hostname: &str, port: u16, env: Option<&ProviderEnv>) -> bool {
	let no_proxy = get_proxy_env("no_proxy", env).to_lowercase();
	if no_proxy.is_empty() {
		return true;
	}
	if no_proxy == "*" {
		return false;
	}
	let lowercase_hostname = hostname.to_lowercase();
	let normalized_target_host = strip_brackets(&lowercase_hostname);
	no_proxy.split([',', ' ', '\t', '\n']).all(|entry| {
		let Some((parsed_host, parsed_port)) = parse_no_proxy_entry(entry) else {
			return true;
		};
		if parsed_port != 0 && parsed_port != port {
			return true;
		}
		let mut domain = strip_brackets(&parsed_host).to_string();
		if let Some(rest) = domain.strip_prefix("*.") {
			domain = rest.to_string();
		} else if domain.starts_with('.') || domain.starts_with('*') {
			domain = domain[1..].to_string();
		}
		if domain.is_empty() {
			return true;
		}
		normalized_target_host != domain && !normalized_target_host.ends_with(&format!(".{domain}"))
	})
}

/// The proxy URL for a target, or an empty string when it should be reached directly.
pub fn get_proxy_for_url(target_url: &str, env: Option<&ProviderEnv>) -> String {
	let Ok(url) = reqwest::Url::parse(target_url) else {
		return String::new();
	};
	let protocol = url.scheme();
	if protocol.is_empty() || url.host_str().is_none() {
		return String::new();
	}
	let hostname = strip_brackets(url.host_str().unwrap_or_default()).to_string();
	let port = url.port().unwrap_or_else(|| default_proxy_port(protocol));
	if !should_proxy_hostname(&hostname, port, env) {
		return String::new();
	}
	let mut proxy = get_proxy_env(&format!("{protocol}_proxy"), env);
	if proxy.is_empty() {
		proxy = get_proxy_env("all_proxy", env);
	}
	if !proxy.is_empty() && !proxy.contains("://") {
		proxy = format!("{protocol}://{proxy}");
	}
	proxy
}

/// Resolves the HTTP(S) proxy for a target, rejecting unsupported protocols like SOCKS.
pub fn resolve_http_proxy_url_for_target(
	target_url: &str,
	env: Option<&ProviderEnv>,
) -> Result<Option<reqwest::Url>, String> {
	let proxy = get_proxy_for_url(target_url, env);
	if proxy.is_empty() {
		return Ok(None);
	}
	let proxy_url = reqwest::Url::parse(&proxy)
		.map_err(|error| format!("Invalid proxy URL {}: {error}", serde_json::json!(proxy)))?;
	if proxy_url.scheme() != "http" && proxy_url.scheme() != "https" {
		return Err(format!(
			"{UNSUPPORTED_PROXY_PROTOCOL_MESSAGE} Got {}:",
			proxy_url.scheme()
		));
	}
	Ok(Some(proxy_url))
}

/// Proxy environment variables that reqwest honors, merged for tests and diagnostics.
pub fn proxy_env_snapshot(env: Option<&ProviderEnv>) -> BTreeMap<String, String> {
	let mut snapshot = BTreeMap::new();
	for key in ["http_proxy", "https_proxy", "all_proxy", "no_proxy"] {
		let value = get_proxy_env(key, env);
		if !value.is_empty() {
			snapshot.insert(key.to_string(), value);
		}
	}
	snapshot
}
