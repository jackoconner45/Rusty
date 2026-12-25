//! Port of `packages/coding-agent/src/utils/paths.ts`.
//!
//! Windows-specific branches (`win32` path rules, drive-letter normalization)
//! are gated behind `cfg(windows)` to preserve parity on the platform the
//! reference selects at runtime.

use std::path::{Component, Path, PathBuf};
use std::sync::OnceLock;

/// Options controlling [`normalize_path`], mirroring `PathInputOptions`.
#[derive(Debug, Clone, Default)]
pub struct PathInputOptions {
	/// Trim leading/trailing whitespace before normalization.
	pub trim: bool,
	/// Expand leading `~` to a home directory. Defaults to true.
	pub expand_tilde: Option<bool>,
	/// Home directory used for `~` expansion. Defaults to the OS home.
	pub home_dir: Option<String>,
}

impl PathInputOptions {
	fn expand_tilde(&self) -> bool {
		self.expand_tilde.unwrap_or(true)
	}
}

/// Return the current user's home directory, matching `os.homedir()`.
pub fn home_dir() -> String {
	if let Ok(home) = std::env::var("HOME")
		&& !home.is_empty()
	{
		return home;
	}
	#[cfg(windows)]
	{
		if let Ok(profile) = std::env::var("USERPROFILE") {
			if !profile.is_empty() {
				return profile;
			}
		}
	}
	String::new()
}

/// Resolve a path to its canonical (real) form, following symlinks.
/// Falls back to the raw path if resolution fails.
pub fn canonicalize_path(path: &str) -> String {
	std::fs::canonicalize(path)
		.map(|resolved| resolved.to_string_lossy().into_owned())
		.unwrap_or_else(|_| path.to_string())
}

fn resolve_lexically(path: &str) -> String {
	let path = if path.is_empty() { "." } else { path };
	let absolute = if Path::new(path).is_absolute() {
		PathBuf::from(path)
	} else {
		std::env::current_dir()
			.map(|cwd| cwd.join(path))
			.unwrap_or_else(|_| PathBuf::from(path))
	};
	let mut normalized = PathBuf::new();
	for component in absolute.components() {
		match component {
			Component::CurDir => {}
			Component::ParentDir => {
				if !normalized.pop() {
					normalized.push("..");
				}
			}
			other => normalized.push(other.as_os_str()),
		}
	}
	if normalized.as_os_str().is_empty() {
		normalized.push("/");
	}
	normalized.to_string_lossy().into_owned()
}

/// Key for comparing filesystem paths (resolved, case-folded on Windows).
pub fn get_path_comparison_key(path: &str) -> String {
	let resolved = resolve_lexically(path);
	#[cfg(windows)]
	{
		resolved.to_lowercase()
	}
	#[cfg(not(windows))]
	{
		resolved
	}
}

/// True when both paths name the same location.
pub fn paths_equal(left: &str, right: &str) -> bool {
	get_path_comparison_key(left) == get_path_comparison_key(right)
}

/// True when `child` is `parent` or inside it.
pub fn is_path_within(parent: &str, child: &str) -> bool {
	let parent_key = get_path_comparison_key(parent);
	let child_key = get_path_comparison_key(child);
	if child_key == parent_key {
		return true;
	}
	let sep = std::path::MAIN_SEPARATOR;
	let prefix = if parent_key.ends_with(sep) {
		parent_key
	} else {
		format!("{parent_key}{sep}")
	};
	child_key.starts_with(&prefix)
}

/// Replace a leading home directory with `~` for display.
pub fn shorten_home_path(path: &str, home_dir: Option<&str>) -> String {
	let home = home_dir.map(str::to_string).unwrap_or_else(self::home_dir);
	if home.is_empty() || !Path::new(path).is_absolute() || !is_path_within(&home, path) {
		return path.to_string();
	}
	let relative = Path::new(path)
		.strip_prefix(&home)
		.map(|p| p.to_string_lossy().into_owned())
		.unwrap_or_default();
	if relative.is_empty() {
		"~".to_string()
	} else {
		format!("~{}{}", std::path::MAIN_SEPARATOR, relative)
	}
}

/// Opaque file revision string used to detect on-disk changes.
pub fn get_file_revision(path: &str) -> Option<String> {
	let metadata = std::fs::metadata(path).ok()?;
	let nanos = metadata
		.modified()
		.ok()
		.and_then(|modified| modified.duration_since(std::time::UNIX_EPOCH).ok())
		.map(|duration| duration.as_nanos())
		.unwrap_or(0);
	Some(format!("{}:{}", metadata.len(), nanos))
}

/// True unless the value is a package source, built-in extension, or remote URL.
pub fn is_local_path(value: &str) -> bool {
	let trimmed = value.trim();
	!["npm:", "git:", "github:", "http:", "https:", "ssh:", "builtin:"]
		.iter()
		.any(|prefix| trimmed.starts_with(prefix))
}

/// Convert Git Bash, MSYS, Cygwin, and WSL drive paths to native Windows form.
#[cfg(windows)]
pub fn normalize_windows_shell_path(file_path: &str) -> String {
	if !file_path.starts_with('/') || file_path.starts_with("//") || file_path.contains('\\') {
		return file_path.to_string();
	}
	// `/mnt/c/x`, `/cygdrive/c/x`, `/c/x` -> `C:\x`
	let body = file_path
		.trim_start_matches('/')
		.strip_prefix("mnt/")
		.or_else(|| file_path.trim_start_matches('/').strip_prefix("cygdrive/"))
		.unwrap_or_else(|| file_path.trim_start_matches('/'));
	let mut chars = body.chars();
	if let Some(drive) = chars.next() {
		if drive.is_ascii_alphabetic() {
			let rest: String = chars.collect();
			let rest = rest.strip_prefix('/').unwrap_or("");
			return format!("{}:\\{}", drive.to_ascii_uppercase(), rest.replace('/', "\\"));
		}
	}
	file_path.to_string()
}

#[cfg(not(windows))]
pub fn normalize_windows_shell_path(file_path: &str) -> String {
	file_path.to_string()
}

/// Expand `~`, strip `file://` schemes, and optionally trim. Mirrors `normalizePath`.
pub fn normalize_path(input: &str, options: &PathInputOptions) -> String {
	let trimmed_input = if options.trim { input.trim() } else { input };
	#[cfg(windows)]
	let normalized = {
		let mut normalized = trimmed_input.to_string();
		normalized = normalize_windows_shell_path(&normalized);
		normalized
	};
	#[cfg(not(windows))]
	let normalized = trimmed_input.to_string();

	if options.expand_tilde() {
		let home = options.home_dir.clone().unwrap_or_else(self::home_dir);
		if normalized == "~" {
			return home;
		}
		let tilde_prefix = format!("~{}", std::path::MAIN_SEPARATOR);
		if normalized.starts_with(&tilde_prefix) || normalized.starts_with("~/") {
			return Path::new(&home).join(&normalized[2..]).to_string_lossy().into_owned();
		}
	}

	if let Some(rest) = normalized.strip_prefix("file://") {
		return file_url_to_path(rest);
	}

	normalized
}

fn file_url_to_path(url: &str) -> String {
	// Minimal `file://` handling: drop an empty authority, percent-decode common chars.
	let without_authority = if let Some(rest) = url.strip_prefix("localhost/") {
		format!("/{rest}")
	} else {
		url.to_string()
	};
	percent_decode(&without_authority)
}

fn percent_decode(input: &str) -> String {
	let bytes = input.as_bytes();
	let mut out: Vec<u8> = Vec::with_capacity(bytes.len());
	let mut i = 0;
	while i < bytes.len() {
		if bytes[i] == b'%'
			&& i + 2 < bytes.len()
			&& let (Some(high), Some(low)) = (hex_value(bytes[i + 1]), hex_value(bytes[i + 2]))
		{
			out.push(high * 16 + low);
			i += 3;
			continue;
		}
		out.push(bytes[i]);
		i += 1;
	}
	String::from_utf8(out).unwrap_or_else(|_| input.to_string())
}

fn hex_value(byte: u8) -> Option<u8> {
	match byte {
		b'0'..=b'9' => Some(byte - b'0'),
		b'a'..=b'f' => Some(byte - b'a' + 10),
		b'A'..=b'F' => Some(byte - b'A' + 10),
		_ => None,
	}
}

/// Resolve `input` against `base_dir`, after normalization. Mirrors `resolvePath`.
pub fn resolve_path(input: &str, base_dir: &str, options: &PathInputOptions) -> String {
	let normalized = normalize_path(input, options);
	let normalized_base = normalize_path(base_dir, &PathInputOptions::default());
	let candidate = if Path::new(&normalized).is_absolute() {
		PathBuf::from(&normalized)
	} else {
		Path::new(&normalized_base).join(&normalized)
	};
	resolve_lexically(&candidate.to_string_lossy())
}

fn link_suffix_regex() -> &'static regex::Regex {
	static RE: OnceLock<regex::Regex> = OnceLock::new();
	RE.get_or_init(|| regex::Regex::new(r"(:\d+(:\d+)?|#L\d+(-L?\d+)?)$").expect("link suffix regex"))
}

/// URL a terminal can open for a Markdown link href, resolving file paths against cwd.
pub fn resolve_link_url(href: &str, cwd: &str) -> Option<String> {
	let lower = href.to_ascii_lowercase();
	if lower.starts_with("http://")
		|| lower.starts_with("https://")
		|| lower.starts_with("mailto:")
		|| lower.starts_with("file:")
	{
		return Some(href.to_string());
	}
	let stripped = link_suffix_regex().replace(href, "");
	if stripped.is_empty() {
		return None;
	}
	let absolute = resolve_path(&stripped, cwd, &PathInputOptions::default());
	if !Path::new(&absolute).exists() {
		return None;
	}
	reqwest::Url::from_file_path(&absolute).ok().map(|url| url.to_string())
}

/// Mark a path ignored by Dropbox/cloud sync where the platform supports extended attributes.
pub fn mark_path_ignored_by_cloud_sync(path: &str) {
	if cfg!(target_os = "macos") {
		for attribute in ["com.dropbox.ignored", "com.apple.fileprovider.ignore#P"] {
			let _ = std::process::Command::new("xattr")
				.args(["-w", attribute, "1", path])
				.stdout(std::process::Stdio::null())
				.stderr(std::process::Stdio::null())
				.status();
		}
	} else if cfg!(target_os = "linux") {
		let _ = std::process::Command::new("setfattr")
			.args(["-n", "user.com.dropbox.ignored", "-v", "1", path])
			.stdout(std::process::Stdio::null())
			.stderr(std::process::Stdio::null())
			.status();
	}
}

/// Path relative to `cwd` when inside it, else `None`.
pub fn get_cwd_relative_path(file_path: &str, cwd: &str) -> Option<String> {
	let resolved_cwd = resolve_path(cwd, cwd, &PathInputOptions::default());
	let resolved_path = resolve_path(file_path, &resolved_cwd, &PathInputOptions::default());
	let relative = Path::new(&resolved_path).strip_prefix(&resolved_cwd).ok()?;
	let relative = relative.to_string_lossy().into_owned();
	if relative.is_empty() {
		Some(".".to_string())
	} else {
		Some(relative)
	}
}

/// Path relative to cwd (forward slashes) or the absolute path.
pub fn format_path_relative_to_cwd_or_absolute(file_path: &str, cwd: &str) -> String {
	let absolute = resolve_path(file_path, cwd, &PathInputOptions::default());
	get_cwd_relative_path(&absolute, cwd)
		.unwrap_or(absolute)
		.replace(std::path::MAIN_SEPARATOR, "/")
}

#[cfg(test)]
mod tests {
	use super::*;

	#[test]
	fn paths_equal_uses_resolution() {
		assert!(paths_equal("/a/b/../c", "/a/c"));
		assert!(!paths_equal("/a/c", "/a/d"));
	}

	#[test]
	fn is_path_within_handles_children() {
		assert!(is_path_within("/a/b", "/a/b/c"));
		assert!(is_path_within("/a/b", "/a/b"));
		assert!(!is_path_within("/a/b", "/a/bc"));
	}

	#[test]
	fn trim_and_tilde_normalization() {
		let options = PathInputOptions {
			trim: true,
			home_dir: Some("/home/test".to_string()),
			..PathInputOptions::default()
		};
		assert_eq!(normalize_path("  ~/x  ", &options), "/home/test/x");
		assert_eq!(normalize_path("~", &options), "/home/test");
	}

	#[test]
	fn local_path_classification() {
		assert!(is_local_path("src/a.ts"));
		assert!(is_local_path("file:///x"));
		assert!(!is_local_path("npm:pkg"));
		assert!(!is_local_path("https://x"));
	}

	#[test]
	fn file_url_decoding() {
		assert_eq!(
			normalize_path("file:///a/b%20c", &PathInputOptions::default()),
			"/a/b c"
		);
	}

	#[test]
	fn cwd_relative_paths() {
		assert_eq!(get_cwd_relative_path("/a/b/c", "/a/b"), Some("c".to_string()));
		assert_eq!(get_cwd_relative_path("/a/b", "/a/b"), Some(".".to_string()));
		assert_eq!(get_cwd_relative_path("/a/x", "/a/b"), None);
	}

	#[test]
	fn link_urls_resolve_files_and_keep_web_urls() {
		assert_eq!(
			resolve_link_url("https://pi.dev/", "/repo").as_deref(),
			Some("https://pi.dev/")
		);
		assert_eq!(
			resolve_link_url("mailto:a@b.c", "/repo").as_deref(),
			Some("mailto:a@b.c")
		);
		let dir = std::env::temp_dir().join(format!("rusty-paths-{}", std::process::id()));
		std::fs::create_dir_all(&dir).unwrap();
		let file = dir.join("notes.md");
		std::fs::write(&file, "x").unwrap();
		let expected = reqwest::Url::from_file_path(&file).unwrap().to_string();
		let cwd = dir.to_string_lossy().to_string();
		assert_eq!(resolve_link_url("notes.md", &cwd).as_deref(), Some(expected.as_str()));
		assert_eq!(
			resolve_link_url("notes.md:12", &cwd).as_deref(),
			Some(expected.as_str())
		);
		assert_eq!(
			resolve_link_url("notes.md#L3-L5", &cwd).as_deref(),
			Some(expected.as_str())
		);
		assert_eq!(
			resolve_link_url(&file.to_string_lossy(), "/elsewhere").as_deref(),
			Some(expected.as_str())
		);
		assert_eq!(resolve_link_url("missing.md", &cwd), None);
		assert_eq!(resolve_link_url("\u{2026}", &cwd), None);
		assert_eq!(resolve_link_url("#section", &cwd), None);
		assert_eq!(resolve_link_url("vscode://file/x", &cwd), None);
		let _ = std::fs::remove_dir_all(&dir);
	}
}
