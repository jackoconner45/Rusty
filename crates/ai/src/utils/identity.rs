//! Port of `packages/ai/src/utils/identity.ts`.

use crate::types::{ClientAttribution, ClientIdentity, ProviderHeaders, UserAgentMode};

pub use crate::utils::version::RUSTY_AI_VERSION;

/// Rusty's attribution, used by the coding agent.
pub fn attribution() -> ClientAttribution {
	ClientAttribution {
		name: String::from("rusty"),
		url: String::from("https://rusty.dev"),
		categories: Some(vec![String::from("cli-agent")]),
	}
}

const DEFAULT_CLIENT: &str = "rusty-ai";
const NVIDIA_NIM_HOST: &str = "integrate.api.nvidia.com";
const OPENCODE_HOST: &str = "opencode.ai";
// Kept external service domains (pi.dev and subdomains such as Radius) remain first-party for identity headers.
const FIRST_PARTY_HOST: &str = "pi.dev";

fn host_of(base_url: &str) -> Option<String> {
	let without_scheme = base_url.split_once("://").map(|(_, rest)| rest).unwrap_or(base_url);
	let authority = without_scheme.split(['/', '?', '#']).next().unwrap_or("");
	let host = authority.rsplit('@').next().unwrap_or(authority);
	let host = host.split(':').next().unwrap_or(host);
	if host.is_empty() { None } else { Some(host.to_string()) }
}

/// Merge identities field by field; later sources win and undefined fields are skipped.
pub fn merge_client_identity(sources: &[Option<&ClientIdentity>]) -> Option<ClientIdentity> {
	let mut merged: Option<ClientIdentity> = None;
	for source in sources.iter().flatten() {
		let merged = merged.get_or_insert_with(ClientIdentity::default);
		if source.user_agent.is_some() {
			merged.user_agent = source.user_agent.clone();
		}
		if source.attribution.is_some() {
			merged.attribution = source.attribution.clone();
		}
		if source.version.is_some() {
			merged.version = source.version.clone();
		}
		if source.client.is_some() {
			merged.client = source.client.clone();
		}
	}
	merged
}

pub fn get_client_version(identity: Option<&ClientIdentity>) -> String {
	identity
		.and_then(|identity| identity.version.clone())
		.unwrap_or_else(|| String::from(RUSTY_AI_VERSION))
}

fn runtime_description() -> String {
	format!("rust/{}", env!("CARGO_PKG_VERSION"))
}

/// The `User-Agent` value of an identity, with its client token.
pub fn format_user_agent(identity: Option<&ClientIdentity>) -> String {
	let client = identity
		.and_then(|identity| identity.client.clone())
		.unwrap_or_else(|| String::from(DEFAULT_CLIENT));
	format_user_agent_with_client(identity, &client)
}

fn format_user_agent_with_client(identity: Option<&ClientIdentity>, client: &str) -> String {
	let mode = identity.and_then(|identity| identity.user_agent.as_ref());
	if let Some(UserAgentMode::Custom { custom }) = mode {
		return custom.clone();
	}
	let suffix = if client.is_empty() {
		String::new()
	} else {
		format!(" {client}")
	};
	if matches!(mode, Some(UserAgentMode::Short)) {
		return format!("rusty{suffix}");
	}
	let product = format!("rusty/{}", get_client_version(identity));
	format!(
		"{product} ({}; {}; {}){suffix}",
		std::env::consts::OS,
		runtime_description(),
		std::env::consts::ARCH
	)
}

fn matches_host(base_url: &str, expected_host: &str) -> bool {
	host_of(base_url).as_deref() == Some(expected_host)
}

fn is_first_party(base_url: &str) -> bool {
	host_of(base_url).is_some_and(|host| host == FIRST_PARTY_HOST || host.ends_with(&format!(".{FIRST_PARTY_HOST}")))
}

fn is_openrouter_target(provider: &str, base_url: &str) -> bool {
	provider == "openrouter" || base_url.contains("openrouter.ai")
}

fn is_nvidia_nim(provider: &str, base_url: &str) -> bool {
	provider == "nvidia" || matches_host(base_url, NVIDIA_NIM_HOST)
}

fn is_opencode(provider: &str, base_url: &str) -> bool {
	provider == "opencode" || provider == "opencode-go" || matches_host(base_url, OPENCODE_HOST)
}

/// Provider attribution headers of an identity for a request target.
pub fn get_attribution_headers(
	provider: &str,
	base_url: &str,
	identity: Option<&ClientIdentity>,
) -> Vec<(String, String)> {
	let Some(attribution) = identity.and_then(|identity| identity.attribution.clone()).flatten() else {
		return Vec::new();
	};
	if is_openrouter_target(provider, base_url) {
		let mut headers = vec![
			(String::from("HTTP-Referer"), attribution.url.clone()),
			(String::from("X-OpenRouter-Title"), attribution.name.clone()),
		];
		if let Some(categories) = attribution.categories.filter(|value| !value.is_empty()) {
			headers.push((String::from("X-OpenRouter-Categories"), categories.join(",")));
		}
		return headers;
	}
	if is_nvidia_nim(provider, base_url) {
		let mut chars = attribution.name.chars();
		let origin = match chars.next() {
			Some(first) => format!("{}{}", first.to_uppercase(), chars.as_str()),
			None => String::new(),
		};
		return vec![(String::from("X-BILLING-INVOKE-ORIGIN"), origin)];
	}
	if is_opencode(provider, base_url) {
		return vec![(String::from("x-opencode-client"), attribution.name)];
	}
	Vec::new()
}

/// OpenCode's per-conversation routing header.
pub fn get_open_code_session_headers(
	provider: &str,
	base_url: &str,
	session_id: Option<&str>,
) -> Option<Vec<(String, String)>> {
	let session_id = session_id?;
	if !is_opencode(provider, base_url) {
		return None;
	}
	Some(vec![(String::from("x-opencode-session"), session_id.to_string())])
}

/// Default headers an identity adds to a request: `User-Agent` and provider attribution.
pub fn get_identity_headers(provider: &str, base_url: &str, identity: Option<&ClientIdentity>) -> ProviderHeaders {
	// Only rusty's own services learn which app built on rusty-ai sent a request.
	let client = if is_first_party(base_url) {
		identity
			.and_then(|identity| identity.client.clone())
			.unwrap_or_else(|| String::from(DEFAULT_CLIENT))
	} else {
		String::new()
	};
	let mut headers = ProviderHeaders::new();
	headers.insert(
		String::from("User-Agent"),
		Some(format_user_agent_with_client(identity, &client)),
	);
	for (name, value) in get_attribution_headers(provider, base_url, identity) {
		headers.insert(name, Some(value));
	}
	headers
}
