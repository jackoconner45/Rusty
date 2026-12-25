//! Port of `packages/coding-agent/src/utils/changelog.ts`.

use std::path::Path;
use std::sync::OnceLock;

use regex::Regex;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ChangelogEntry {
	pub major: u64,
	pub minor: u64,
	pub patch: u64,
	pub content: String,
}

const GITHUB_REPO: &str = "earendil-works/pi";
const CHANGELOG_LINK_BASE_PATH: &str = "packages/coding-agent";

fn replace_legacy_repo(target: &str, repo_url: &str) -> String {
	for owner in ["badlogic", "earendil-works"] {
		let prefix = format!("https://github.com/{owner}/pi-mono");
		if let Some(rest) = target.strip_prefix(&prefix)
			&& (rest.is_empty() || rest.starts_with('/'))
		{
			return format!("{repo_url}{rest}");
		}
	}
	target.to_string()
}

fn url_scheme_re() -> &'static Regex {
	static RE: OnceLock<Regex> = OnceLock::new();
	RE.get_or_init(|| Regex::new(r"^[a-z][a-z0-9+.-]*:").unwrap())
}

fn inline_markdown_link_re() -> &'static Regex {
	static RE: OnceLock<Regex> = OnceLock::new();
	RE.get_or_init(|| Regex::new(r"(!?\[[^\]\n]+\]\()([^\s)]+)((?:\s+[^)]*)?\))").unwrap())
}

fn version_header_re() -> &'static Regex {
	static RE: OnceLock<Regex> = OnceLock::new();
	RE.get_or_init(|| Regex::new(r"##\s+\[?(\d+)\.(\d+)\.(\d+)\]?").unwrap())
}

fn last_version_re() -> &'static Regex {
	static RE: OnceLock<Regex> = OnceLock::new();
	RE.get_or_init(|| Regex::new(r"^v?(\d+)\.(\d+)\.(\d+)").unwrap())
}

fn normalize_tag(version: &str) -> String {
	if version.starts_with('v') {
		version.to_string()
	} else {
		format!("v{version}")
	}
}

fn split_local_target(target: &str) -> (String, String, String) {
	let hash_index = target.find('#');
	let (before_hash, fragment) = match hash_index {
		Some(index) => (&target[..index], &target[index..]),
		None => (target, ""),
	};
	match before_hash.find('?') {
		Some(index) => (
			before_hash[..index].to_string(),
			fragment.to_string(),
			before_hash[index..].to_string(),
		),
		None => (before_hash.to_string(), fragment.to_string(), String::new()),
	}
}

fn resolve_repository_path(target_path: &str) -> Option<String> {
	let normalized_target = target_path.replace('\\', "/");
	let joined = if normalized_target.starts_with('/') {
		normalize_posix(normalized_target.trim_start_matches('/'))
	} else {
		normalize_posix(&format!("{CHANGELOG_LINK_BASE_PATH}/{normalized_target}"))
	}?;
	if joined == "." || joined == ".." || joined.starts_with("../") {
		return None;
	}
	Some(joined)
}

fn normalize_posix(path: &str) -> Option<String> {
	let mut segments: Vec<&str> = Vec::new();
	for segment in path.split('/') {
		match segment {
			"" | "." => {}
			".." => {
				segments.pop()?;
			}
			other => segments.push(other),
		}
	}
	Some(segments.join("/"))
}

fn is_directory_target(original_path: &str, repository_path: &str) -> bool {
	if original_path.ends_with('/') {
		return true;
	}
	let basename = repository_path.rsplit('/').next().unwrap_or(repository_path);
	!basename.contains('.')
}

fn encode_uri_path(path: &str) -> String {
	let mut out = String::with_capacity(path.len());
	for byte in path.bytes() {
		let is_unreserved = byte.is_ascii_alphanumeric()
			|| matches!(
				byte,
				b'-' | b'.'
					| b'_' | b'~' | b'/'
					| b'!' | b'$' | b'&'
					| b'\'' | b'(' | b')'
					| b'*' | b'+' | b','
					| b';' | b'=' | b':'
					| b'@'
			);
		if is_unreserved {
			out.push(byte as char);
		} else {
			out.push_str(&format!("%{byte:02X}"));
		}
	}
	out
}

fn normalize_changelog_link_target(target: &str, tag: &str) -> String {
	let repo_url = format!("https://github.com/{GITHUB_REPO}");
	let mut canonical = replace_legacy_repo(target, &repo_url);
	for route in ["blob", "tree"] {
		for branch in ["main", "master"] {
			let floating_ref_prefix = format!("{repo_url}/{route}/{branch}/");
			if let Some(rest) = canonical.strip_prefix(&floating_ref_prefix) {
				canonical = format!("{repo_url}/{route}/{tag}/{rest}");
			}
		}
	}
	if canonical.starts_with('#') || canonical.starts_with("//") || url_scheme_re().is_match(&canonical) {
		return canonical;
	}
	let (path_part, fragment, query) = split_local_target(&canonical);
	if path_part.is_empty() {
		return canonical;
	}
	let Some(repository_path) = resolve_repository_path(&path_part) else {
		return canonical;
	};
	let route = if is_directory_target(&path_part, &repository_path) {
		"tree"
	} else {
		"blob"
	};
	format!(
		"{repo_url}/{route}/{tag}/{}",
		format!("{}{fragment}", encode_uri_path(&repository_path)) + &query
	)
}

pub fn normalize_changelog_links(markdown: &str, version: &str) -> String {
	let tag = normalize_tag(version);
	inline_markdown_link_re()
		.replace_all(markdown, |captures: &regex::Captures| {
			let prefix = &captures[1];
			let target = &captures[2];
			let suffix = &captures[3];
			format!("{prefix}{}{suffix}", normalize_changelog_link_target(target, &tag))
		})
		.into_owned()
}

/// Parse changelog entries, collecting `## x.y.z` sections until the next `##`.
pub fn parse_changelog(changelog_path: &Path) -> Vec<ChangelogEntry> {
	let Ok(content) = std::fs::read_to_string(changelog_path) else {
		return Vec::new();
	};
	let mut entries = Vec::new();
	let mut current_lines: Vec<&str> = Vec::new();
	let mut current_version: Option<(u64, u64, u64)> = None;
	for line in content.split('\n') {
		if line.starts_with("## ") {
			if let Some((major, minor, patch)) = current_version
				&& !current_lines.is_empty()
			{
				entries.push(ChangelogEntry {
					major,
					minor,
					patch,
					content: current_lines.join("\n").trim().to_string(),
				});
			}
			if let Some(captures) = version_header_re().captures(line) {
				current_version = Some((
					captures[1].parse().unwrap_or(0),
					captures[2].parse().unwrap_or(0),
					captures[3].parse().unwrap_or(0),
				));
				current_lines = vec![line];
			} else {
				current_version = None;
				current_lines.clear();
			}
		} else if current_version.is_some() {
			current_lines.push(line);
		}
	}
	if let Some((major, minor, patch)) = current_version
		&& !current_lines.is_empty()
	{
		entries.push(ChangelogEntry {
			major,
			minor,
			patch,
			content: current_lines.join("\n").trim().to_string(),
		});
	}
	entries
}

pub fn compare_versions(v1: &ChangelogEntry, v2: &ChangelogEntry) -> i64 {
	if v1.major != v2.major {
		return v1.major as i64 - v2.major as i64;
	}
	if v1.minor != v2.minor {
		return v1.minor as i64 - v2.minor as i64;
	}
	v1.patch as i64 - v2.patch as i64
}

/// Entries newer than `last_version`, or `None` when it has no `major.minor.patch`.
pub fn get_new_entries(entries: &[ChangelogEntry], last_version: &str) -> Option<Vec<ChangelogEntry>> {
	let captures = last_version_re().captures(last_version.trim())?;
	let last = ChangelogEntry {
		major: captures[1].parse().ok()?,
		minor: captures[2].parse().ok()?,
		patch: captures[3].parse().ok()?,
		content: String::new(),
	};
	Some(
		entries
			.iter()
			.filter(|entry| compare_versions(entry, &last) > 0)
			.cloned()
			.collect(),
	)
}

pub use crate::config::get_changelog_path;

#[cfg(test)]
mod tests {
	use super::*;

	#[test]
	fn normalizes_local_links() {
		let markdown = "See [a](docs/readme.md) and [b](../../../../x).";
		let normalized = normalize_changelog_links(markdown, "1.2.3");
		assert!(
			normalized
				.contains("https://github.com/earendil-works/pi/blob/v1.2.3/packages/coding-agent/docs/readme.md")
		);
		assert!(normalized.contains("[b](../../../../x)"));
	}

	#[test]
	fn parses_entries() {
		let dir = std::env::temp_dir().join(format!("rusty-changelog-{}", rand::random::<u64>()));
		std::fs::create_dir_all(&dir).unwrap();
		let path = dir.join("CHANGELOG.md");
		std::fs::write(&path, "# log\n## [1.2.0] - x\n- a\n## 1.1.0\n- b\n").unwrap();
		let entries = parse_changelog(&path);
		assert_eq!(entries.len(), 2);
		assert_eq!(
			(format!("{}.{}.{}", entries[0].major, entries[0].minor, entries[0].patch)),
			"1.2.0"
		);
		assert!(entries[0].content.contains("- a"));
		let new_entries = get_new_entries(&entries, "1.1.5-beta.1").unwrap();
		assert_eq!(new_entries.len(), 1);
		let _ = std::fs::remove_dir_all(&dir);
	}
}
