//! Port of `packages/tui/src/native-module-path.ts`.

use std::path::{Path, PathBuf};

pub const TUI_PACKAGE_NAME: &str = "@earendil-works/pi-tui";

/// Build candidate native module paths, de-duplicated while preserving order.
pub fn get_native_module_candidates(
	native_path: &str,
	module_dir: &Path,
	exec_path: Option<&Path>,
	resolve_package: impl Fn(&str) -> Option<PathBuf>,
) -> Vec<PathBuf> {
	let mut candidates: Vec<PathBuf> = Vec::new();
	if let Some(entry) = resolve_package(TUI_PACKAGE_NAME) {
		candidates.push(
			entry
				.parent()
				.map(|p| p.join("..").join(native_path))
				.unwrap_or_else(|| PathBuf::from(native_path)),
		);
	}
	candidates.push(module_dir.join("..").join(native_path));
	candidates.push(module_dir.join(native_path));
	if let Some(exec) = exec_path
		&& let Some(dir) = exec.parent()
	{
		candidates.push(dir.join(native_path));
	}

	let mut seen: Vec<PathBuf> = Vec::new();
	let mut result = Vec::new();
	for candidate in candidates {
		if !seen.contains(&candidate) {
			seen.push(candidate.clone());
			result.push(candidate);
		}
	}
	result
}
