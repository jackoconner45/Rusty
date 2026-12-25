//! Port of `packages/coding-agent/src/utils/git.ts`.
//!
//! The port parses the git URL forms the reference accepts through `hosted-git-info`
//! (github, gitlab, bitbucket shorthand plus protocol URLs) and reports the same
//! normalized `GitSource`.

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GitSource {
	/// Clone URL, always valid for `git clone`, without a ref suffix.
	pub repo: String,
	pub host: String,
	pub path: String,
	pub ref_name: Option<String>,
	/// True when the ref was specified.
	pub pinned: bool,
}

fn split_ref(url: &str) -> (String, Option<String>) {
	if let Some(rest) = url.strip_prefix("git@")
		&& let Some((host, path_with_ref)) = rest.split_once(':')
	{
		if let Some((path, ref_name)) = path_with_ref.split_once('@')
			&& !path.is_empty()
			&& !ref_name.is_empty()
		{
			return (format!("git@{host}:{path}"), Some(ref_name.to_string()));
		}
		return (url.to_string(), None);
	}
	if url.contains("://")
		&& let Ok(mut parsed) = url::Url::parse(url)
	{
		let path_with_ref = parsed.path().trim_start_matches('/').to_string();
		if let Some((path, ref_name)) = path_with_ref.split_once('@')
			&& !path.is_empty()
			&& !ref_name.is_empty()
		{
			parsed.set_path(&format!("/{path}"));
			return (
				parsed.to_string().trim_end_matches('/').to_string(),
				Some(ref_name.to_string()),
			);
		}
		if let Some(fragment) = parsed.fragment().filter(|fragment| !fragment.is_empty()) {
			let ref_name = fragment.to_string();
			parsed.set_fragment(None);
			return (parsed.to_string().trim_end_matches('/').to_string(), Some(ref_name));
		}
		return (url.to_string(), None);
	}
	if let Some((host, path_with_ref)) = url.split_once('/')
		&& let Some((path, ref_name)) = path_with_ref.split_once('@')
		&& !path.is_empty()
		&& !ref_name.is_empty()
	{
		return (format!("{host}/{path}"), Some(ref_name.to_string()));
	}
	(url.to_string(), None)
}

fn has_unsafe_git_install_part(value: &str, allow_slash: bool) -> bool {
	let decoded = percent_decode(value).unwrap_or_else(|| value.to_string());
	for candidate in [value.to_string(), decoded] {
		if candidate.contains('\0') || candidate.contains('\\') || candidate.starts_with('/') {
			return true;
		}
		if !allow_slash && candidate.contains('/') {
			return true;
		}
		if candidate.split('/').any(|segment| segment == "..") {
			return true;
		}
	}
	false
}

fn percent_decode(value: &str) -> Option<String> {
	let bytes = value.as_bytes();
	let mut out = Vec::with_capacity(bytes.len());
	let mut index = 0;
	while index < bytes.len() {
		if bytes[index] == b'%' {
			let hex = value.get(index + 1..index + 3)?;
			let byte = u8::from_str_radix(hex, 16).ok()?;
			out.push(byte);
			index += 3;
		} else {
			out.push(bytes[index]);
			index += 1;
		}
	}
	String::from_utf8(out).ok()
}

fn build_git_source(repo: &str, host: &str, path: &str, ref_name: Option<String>) -> Option<GitSource> {
	if path.starts_with('/') {
		return None;
	}
	let normalized_path = path.trim_end_matches(".git").trim_start_matches('/').to_string();
	if host.is_empty() || normalized_path.is_empty() || normalized_path.split('/').count() < 2 {
		return None;
	}
	if has_unsafe_git_install_part(host, false) || has_unsafe_git_install_part(&normalized_path, true) {
		return None;
	}
	Some(GitSource {
		repo: repo.to_string(),
		host: host.to_string(),
		path: normalized_path,
		pinned: ref_name.is_some(),
		ref_name,
	})
}

fn hosted_shorthand(url: &str) -> Option<(String, String)> {
	for (prefix, host) in [
		("github:", "github.com"),
		("gitlab:", "gitlab.com"),
		("bitbucket:", "bitbucket.org"),
	] {
		if let Some(path) = url.strip_prefix(prefix)
			&& !path.is_empty()
		{
			return Some((host.to_string(), path.to_string()));
		}
	}
	None
}

fn protocol_host_and_path(url: &str) -> Option<(String, String)> {
	let parsed = url::Url::parse(url).ok()?;
	let host = parsed.host_str()?.to_string();
	let path = parsed.path().trim_start_matches('/').to_string();
	Some((host, path))
}

/// Parse a git source. With a `git:` prefix all shorthand forms are accepted;
/// without one only explicit protocol URLs are.
pub fn parse_git_url(source: &str) -> Option<GitSource> {
	let trimmed = source.trim();
	let has_git_prefix = trimmed.starts_with("git:");
	let url = if has_git_prefix {
		trimmed.trim_start_matches("git:").trim()
	} else {
		trimmed
	};
	let lower = url.to_ascii_lowercase();
	if !has_git_prefix
		&& !(lower.starts_with("http://")
			|| lower.starts_with("https://")
			|| lower.starts_with("ssh://")
			|| lower.starts_with("git://"))
	{
		return None;
	}

	let (repo, ref_from_url) = split_ref(url);
	if let Some((host, path)) = hosted_shorthand(&repo) {
		return build_git_source(&format!("https://{host}/{path}"), &host, &path, ref_from_url);
	}

	if let Some(rest) = repo.strip_prefix("git@")
		&& let Some((host, path)) = rest.split_once(':')
	{
		return build_git_source(&repo, host, path, ref_from_url);
	}

	if repo.contains("://") {
		let (host, path) = protocol_host_and_path(&repo)?;
		if let Some((path_part, ref_name)) = path.rsplit_once('#') {
			let ref_name = ref_name.to_string();
			let path = path_part.to_string();
			return build_git_source(&repo, &host, &path, Some(ref_name));
		}
		return build_git_source(&repo, &host, &path, ref_from_url);
	}

	let host = repo.clone();
	let path = "";
	if !host.contains('.') && host != "localhost" {
		return None;
	}
	build_git_source(&format!("https://{repo}"), &host, path, ref_from_url)
}

#[cfg(test)]
mod tests {
	use super::*;

	#[test]
	fn parses_github_https() {
		let source = parse_git_url("https://github.com/user/repo.git").unwrap();
		assert_eq!(source.repo, "https://github.com/user/repo.git");
		assert_eq!(source.host, "github.com");
		assert_eq!(source.path, "user/repo");
		assert!(!source.pinned);
	}

	#[test]
	fn parses_scp_like_with_ref() {
		let source = parse_git_url("git:git@github.com:user/repo@v1.2.3").unwrap();
		assert_eq!(source.repo, "git@github.com:user/repo");
		assert_eq!(source.ref_name.as_deref(), Some("v1.2.3"));
		assert!(source.pinned);
	}

	#[test]
	fn parses_shorthand_and_fragment() {
		let source = parse_git_url("git:github:user/repo").unwrap();
		assert_eq!(source.repo, "https://github.com/user/repo");
		let source = parse_git_url("https://github.com/user/repo#main").unwrap();
		assert_eq!(source.ref_name.as_deref(), Some("main"));
	}

	#[test]
	fn rejects_bare_paths_and_unsafe_parts() {
		assert!(parse_git_url("user/repo").is_none());
		assert!(parse_git_url("https://github.com/user/..").is_none());
		assert!(parse_git_url("not a url").is_none());
	}
}
