//! Port of `packages/coding-agent/src/core/source-info.ts`.

use crate::utils::paths::{canonicalize_path, get_path_comparison_key};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SourceScope {
	User,
	Project,
	Temporary,
}

impl SourceScope {
	pub fn as_str(self) -> &'static str {
		match self {
			SourceScope::User => "user",
			SourceScope::Project => "project",
			SourceScope::Temporary => "temporary",
		}
	}
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SourceOrigin {
	Package,
	TopLevel,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SourceInfo {
	pub path: String,
	pub source: String,
	pub scope: SourceScope,
	pub origin: SourceOrigin,
	pub base_dir: Option<String>,
	pub changelog_path: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SourcePackageIdentity {
	pub source: String,
	pub scope: SourceScope,
}

pub fn get_source_package_key(identity: &SourcePackageIdentity) -> String {
	serde_json::json!({ "source": identity.source, "scope": identity.scope.as_str() }).to_string()
}

/// Prefix of built-in tool and extension paths, such as `builtin:read`.
pub const BUILTIN_PATH_PREFIX: &str = "builtin:";

/// Source of a path that names no file.
pub fn get_synthetic_path_source(path: &str) -> Option<String> {
	if path.starts_with(BUILTIN_PATH_PREFIX) {
		return Some("builtin".into());
	}
	if path.starts_with('<') && path.ends_with('>') {
		let inner = &path[1..path.len() - 1];
		let head = inner.split(':').next().unwrap_or("");
		return Some(if head.is_empty() {
			"temporary".to_string()
		} else {
			head.to_string()
		});
	}
	None
}

pub fn is_synthetic_path(path: &str) -> bool {
	path.starts_with(BUILTIN_PATH_PREFIX) || path.starts_with('<')
}

/// Key for deduplicating resource paths.
pub fn get_resource_path_key(path: &str) -> String {
	if is_synthetic_path(path) {
		path.to_string()
	} else {
		get_path_comparison_key(&canonicalize_path(path))
	}
}

pub struct SyntheticSourceInfoOptions {
	pub source: String,
	pub scope: Option<SourceScope>,
	pub origin: Option<SourceOrigin>,
	pub base_dir: Option<String>,
	pub changelog_path: Option<String>,
}

pub fn create_synthetic_source_info(path: &str, options: SyntheticSourceInfoOptions) -> SourceInfo {
	SourceInfo {
		path: path.to_string(),
		source: options.source,
		scope: options.scope.unwrap_or(SourceScope::Temporary),
		origin: options.origin.unwrap_or(SourceOrigin::TopLevel),
		base_dir: options.base_dir,
		changelog_path: options.changelog_path,
	}
}

#[cfg(test)]
mod tests {
	use super::*;

	#[test]
	fn detects_synthetic_paths() {
		assert_eq!(get_synthetic_path_source("builtin:read").as_deref(), Some("builtin"));
		assert_eq!(get_synthetic_path_source("<inline:tool>").as_deref(), Some("inline"));
		assert!(!is_synthetic_path("/tmp/x"));
	}
}
