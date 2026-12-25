//! Port of `packages/coding-agent/src/utils/windows-self-update.ts`.
//!
//! The reference quarantines loaded Node native addons before a Windows self-update.
//! Rusty has no Node addons, so the quarantine step has nothing to move; cleanup of a
//! previous quarantine directory still runs.

use std::path::PathBuf;

use crate::config::CONFIG_DIR_NAME;

fn quarantine_dir_name() -> String {
	format!("{CONFIG_DIR_NAME}-native-quarantine")
}

fn get_quarantine_root(package_dir: &str) -> Option<PathBuf> {
	let mut current = PathBuf::from(package_dir);
	loop {
		let basename = current.file_name().and_then(|name| name.to_str()).unwrap_or("");
		if basename.eq_ignore_ascii_case("node_modules") {
			return Some(current.join(quarantine_dir_name()));
		}
		let parent = current.parent()?;
		if parent == current {
			return None;
		}
		current = parent.to_path_buf();
	}
}

/// Remove a quarantine directory left by an earlier process.
pub fn cleanup_windows_self_update_quarantine(package_dir: &str) {
	let Some(quarantine_root) = get_quarantine_root(package_dir) else {
		return;
	};
	let _ = std::fs::remove_dir_all(quarantine_root);
}

/// Quarantine native Node dependencies before a Windows self-update.
///
/// Rusty loads no `.node` addons, so no loaded shared objects need moving.
pub fn quarantine_windows_native_dependencies(package_dir: &str) {
	let _ = package_dir;
}

#[cfg(test)]
mod tests {
	use super::*;

	#[test]
	fn finds_node_modules_ancestor_and_cleans_quarantine() {
		let dir = std::env::temp_dir().join(format!("rusty-winself-{}", rand::random::<u64>()));
		let package = dir.join("node_modules").join("@scope").join("pkg");
		let quarantine = dir.join("node_modules").join(quarantine_dir_name());
		std::fs::create_dir_all(&package).unwrap();
		std::fs::create_dir_all(quarantine.join("old")).unwrap();
		std::fs::write(quarantine.join("old").join("x"), "x").unwrap();
		cleanup_windows_self_update_quarantine(&package.to_string_lossy());
		assert!(!quarantine.exists());
		assert!(package.exists());
		let _ = std::fs::remove_dir_all(&dir);
		assert!(get_quarantine_root("/tmp/no-node-modules/pkg").is_none());
	}
}
