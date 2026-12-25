//! Port of `packages/coding-agent/src/core/trust-manager.ts`.
//!
//! The reference guards the trust store with `proper-lockfile`; the port uses an
//! advisory `.lock` file created with `O_EXCL` and the same 10-attempt / 20ms
//! retry cadence.

use std::fs;
use std::path::{Path, PathBuf};
use std::time::Duration;

use serde_json::{Map, Value};

use crate::config::CONFIG_DIR_NAME;
use crate::utils::paths::{PathInputOptions, canonicalize_path, home_dir, paths_equal, resolve_path};
use crate::utils::text::strip_bom;

/// A project trust decision: trusted, untrusted, or unset (`None`).
pub type ProjectTrustDecision = Option<bool>;

/// One entry in the trust store as found on disk.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProjectTrustStoreEntry {
	pub path: String,
	pub decision: bool,
}

/// A pending update to the trust store.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProjectTrustUpdate {
	pub path: String,
	pub decision: ProjectTrustDecision,
}

/// A selectable project-trust option, mirroring `ProjectTrustOption`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProjectTrustOption {
	pub label: String,
	pub trusted: bool,
	pub updates: Vec<ProjectTrustUpdate>,
	pub saved_path: Option<String>,
}

const TRUST_REQUIRING_PROJECT_CONFIG_RESOURCES: [&str; 6] = [
	"settings.json",
	"skills",
	"prompts",
	"themes",
	"SYSTEM.md",
	"APPEND_SYSTEM.md",
];

fn normalize_cwd(cwd: &str) -> String {
	canonicalize_path(&resolve_path(cwd, cwd, &PathInputOptions::default()))
}

fn trust_file_keys(data: &Map<String, Value>, path: &str) -> Vec<String> {
	data.keys().filter(|key| paths_equal(key, path)).cloned().collect()
}

fn find_nearest_trust_entry(data: &Map<String, Value>, cwd: &str) -> Option<ProjectTrustStoreEntry> {
	let mut current_dir = normalize_cwd(cwd);
	loop {
		for key in trust_file_keys(data, &current_dir) {
			if let Some(Value::Bool(decision)) = data.get(&key) {
				return Some(ProjectTrustStoreEntry {
					path: key,
					decision: *decision,
				});
			}
		}
		let path = PathBuf::from(&current_dir);
		let parent = path.parent()?.to_path_buf();
		if parent == path {
			return None;
		}
		current_dir = parent.to_string_lossy().into_owned();
	}
}

/// Parent directory of `cwd`, or `None` at the filesystem root.
pub fn get_project_trust_parent_path(cwd: &str) -> Option<String> {
	let trust_path = normalize_cwd(cwd);
	let path = PathBuf::from(&trust_path);
	let parent = path.parent()?;
	if parent == path {
		None
	} else {
		Some(parent.to_string_lossy().into_owned())
	}
}

/// Build the trust option list shown by the trust selector.
pub fn get_project_trust_options(cwd: &str, include_session_only: bool) -> Vec<ProjectTrustOption> {
	let trust_path = normalize_cwd(cwd);
	let mut trust_options = vec![ProjectTrustOption {
		label: "Trust".to_string(),
		trusted: true,
		updates: vec![ProjectTrustUpdate {
			path: trust_path.clone(),
			decision: Some(true),
		}],
		saved_path: Some(trust_path.clone()),
	}];

	if let Some(parent_path) = get_project_trust_parent_path(cwd) {
		trust_options.push(ProjectTrustOption {
			label: format!("Trust parent folder ({parent_path})"),
			trusted: true,
			updates: vec![
				ProjectTrustUpdate {
					path: parent_path.clone(),
					decision: Some(true),
				},
				ProjectTrustUpdate {
					path: trust_path.clone(),
					decision: None,
				},
			],
			saved_path: Some(parent_path),
		});
	}
	if include_session_only {
		trust_options.push(ProjectTrustOption {
			label: "Trust (this session only)".to_string(),
			trusted: true,
			updates: Vec::new(),
			saved_path: None,
		});
	}

	trust_options.push(ProjectTrustOption {
		label: "Do not trust".to_string(),
		trusted: false,
		updates: vec![ProjectTrustUpdate {
			path: trust_path.clone(),
			decision: Some(false),
		}],
		saved_path: Some(trust_path),
	});
	if include_session_only {
		trust_options.push(ProjectTrustOption {
			label: "Do not trust (this session only)".to_string(),
			trusted: false,
			updates: Vec::new(),
			saved_path: None,
		});
	}
	trust_options
}

fn read_trust_file(path: &Path) -> Result<Map<String, Value>, String> {
	if !path.exists() {
		return Ok(Map::new());
	}
	let content =
		fs::read_to_string(path).map_err(|e| format!("Failed to read trust store {}: {e}", path.display()))?;
	let parsed: Value = serde_json::from_str(strip_bom(&content))
		.map_err(|e| format!("Failed to read trust store {}: {e}", path.display()))?;
	let Value::Object(data) = parsed else {
		return Err(format!("Invalid trust store {}: expected an object", path.display()));
	};
	for (key, value) in &data {
		if !(value.is_boolean() || value.is_null()) {
			return Err(format!(
				"Invalid trust store {}: value for {} must be true, false, or null",
				path.display(),
				serde_json::to_string(key).unwrap_or_default()
			));
		}
	}
	Ok(data)
}

fn write_trust_file(path: &Path, data: &Map<String, Value>) -> std::io::Result<()> {
	let mut sorted = Map::new();
	let mut keys: Vec<&String> = data.keys().collect();
	keys.sort();
	for key in keys {
		let value = data.get(key).cloned().unwrap_or(Value::Null);
		if value.is_boolean() || value.is_null() {
			sorted.insert(key.clone(), value);
		}
	}
	if let Some(parent) = path.parent() {
		fs::create_dir_all(parent)?;
	}
	let pretty = serde_json::to_string_pretty(&Value::Object(sorted)).unwrap_or_else(|_| "{}".to_string());
	fs::write(path, format!("{pretty}\n"))
}

struct LockGuard {
	path: PathBuf,
}

impl Drop for LockGuard {
	fn drop(&mut self) {
		let _ = fs::remove_file(&self.path);
	}
}

fn acquire_trust_lock_sync(path: &Path) -> Result<LockGuard, String> {
	let trust_dir = path.parent().unwrap_or_else(|| Path::new("."));
	fs::create_dir_all(trust_dir).map_err(|e| e.to_string())?;
	let lock_path = PathBuf::from(format!("{}.lock", path.display()));
	let max_attempts = 10;
	for attempt in 1..=max_attempts {
		match fs::OpenOptions::new().write(true).create_new(true).open(&lock_path) {
			Ok(_) => return Ok(LockGuard { path: lock_path }),
			Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => {
				if attempt == max_attempts {
					return Err("Failed to acquire trust store lock".to_string());
				}
				std::thread::sleep(Duration::from_millis(20));
			}
			Err(error) => return Err(error.to_string()),
		}
	}
	Err("Failed to acquire trust store lock".to_string())
}

fn with_trust_file_lock<T>(path: &Path, f: impl FnOnce() -> T) -> Result<T, String> {
	let _guard = acquire_trust_lock_sync(path)?;
	Ok(f())
}

/// True when `cwd` has project-local resources that must be gated by trust.
pub fn has_trust_requiring_project_resources(cwd: &str) -> bool {
	let home = std::env::var("HOME").unwrap_or_else(|_| home_dir());
	has_trust_requiring_project_resources_with_home(cwd, &home)
}

fn has_trust_requiring_project_resources_with_home(cwd: &str, home: &str) -> bool {
	let home = canonicalize_path(&resolve_path(home, home, &PathInputOptions::default()));
	let user_agents_skills_dir = Path::new(&home).join(".agents").join("skills");
	let mut current_dir = canonicalize_path(&resolve_path(cwd, cwd, &PathInputOptions::default()));

	let config_dir = Path::new(&current_dir).join(CONFIG_DIR_NAME);
	if TRUST_REQUIRING_PROJECT_CONFIG_RESOURCES
		.iter()
		.any(|entry| config_dir.join(entry).exists())
	{
		return true;
	}

	loop {
		let agents_skills_dir = Path::new(&current_dir).join(".agents").join("skills");
		if !paths_equal(
			&agents_skills_dir.to_string_lossy(),
			&user_agents_skills_dir.to_string_lossy(),
		) && agents_skills_dir.exists()
		{
			return true;
		}
		let path = PathBuf::from(&current_dir);
		let Some(parent) = path.parent() else {
			return false;
		};
		if parent == path {
			return false;
		}
		current_dir = parent.to_string_lossy().into_owned();
	}
}

/// Trust store backed by `<agent_dir>/trust.json`.
pub struct ProjectTrustStore {
	trust_path: PathBuf,
}

impl ProjectTrustStore {
	/// Create a store rooted at `agent_dir`.
	pub fn new(agent_dir: &str) -> Self {
		let resolved = resolve_path(agent_dir, agent_dir, &PathInputOptions::default());
		Self {
			trust_path: Path::new(&resolved).join("trust.json"),
		}
	}

	/// The direct decision for `cwd` (not walking ancestors), or `None`.
	pub fn get(&self, cwd: &str) -> Result<ProjectTrustDecision, String> {
		Ok(self.get_entry(cwd)?.map(|entry| entry.decision))
	}

	/// Nearest trust entry at or above `cwd`, if any.
	pub fn get_entry(&self, cwd: &str) -> Result<Option<ProjectTrustStoreEntry>, String> {
		with_trust_file_lock(&self.trust_path, || {
			read_trust_file(&self.trust_path).map(|data| find_nearest_trust_entry(&data, cwd))
		})?
	}

	/// Set a decision for one path.
	pub fn set(&self, cwd: &str, decision: ProjectTrustDecision) -> Result<(), String> {
		self.set_many(&[ProjectTrustUpdate {
			path: cwd.to_string(),
			decision,
		}])
	}

	/// Apply several trust updates atomically.
	pub fn set_many(&self, decisions: &[ProjectTrustUpdate]) -> Result<(), String> {
		with_trust_file_lock(&self.trust_path, || {
			let mut data = read_trust_file(&self.trust_path)?;
			for update in decisions {
				let key = normalize_cwd(&update.path);
				for existing_key in trust_file_keys(&data, &key) {
					data.remove(&existing_key);
				}
				if let Some(decision) = update.decision {
					data.insert(key, Value::Bool(decision));
				}
			}
			write_trust_file(&self.trust_path, &data).map_err(|e| e.to_string())
		})?
	}
}

#[cfg(test)]
mod tests {
	use super::*;

	#[test]
	fn trust_options_order() {
		let options = get_project_trust_options("/tmp/proj", true);
		let labels: Vec<&str> = options.iter().map(|o| o.label.as_str()).collect();
		assert_eq!(labels[0], "Trust");
		assert!(labels.contains(&"Trust (this session only)"));
		assert!(labels.contains(&"Do not trust"));
		assert!(labels.contains(&"Do not trust (this session only)"));
	}

	#[test]
	fn parent_path_detection() {
		assert_eq!(get_project_trust_parent_path("/"), None);
		assert!(get_project_trust_parent_path("/tmp/proj").is_some());
	}

	#[test]
	fn store_round_trips_decisions() {
		let dir = std::env::temp_dir().join(format!("rusty-trust-{}", std::process::id()));
		let _ = fs::remove_dir_all(&dir);
		fs::create_dir_all(&dir).unwrap();
		let store = ProjectTrustStore::new(dir.to_str().unwrap());
		assert_eq!(store.get("/tmp/a").unwrap(), None);
		store.set("/tmp/a", Some(true)).unwrap();
		assert_eq!(store.get("/tmp/a").unwrap(), Some(true));
		store.set("/tmp/a", None).unwrap();
		assert_eq!(store.get("/tmp/a").unwrap(), None);
		let _ = fs::remove_dir_all(&dir);
	}

	#[test]
	fn stores_decisions_and_inherits_from_parent_directories() {
		let root = std::env::temp_dir().join(format!("rusty-trust-inherit-{}", rand::random::<u64>()));
		let _ = fs::remove_dir_all(&root);
		let agent_dir = root.join("agent");
		let parent_dir = root.join("trusted-parent");
		let child_dir = parent_dir.join("project");
		fs::create_dir_all(&agent_dir).unwrap();
		fs::create_dir_all(&child_dir).unwrap();
		let store = ProjectTrustStore::new(&agent_dir.to_string_lossy());
		assert_eq!(store.get(&child_dir.to_string_lossy()).unwrap(), None);
		store.set(&parent_dir.to_string_lossy(), Some(true)).unwrap();
		assert_eq!(store.get(&child_dir.to_string_lossy()).unwrap(), Some(true));
		store.set(&child_dir.to_string_lossy(), Some(false)).unwrap();
		assert_eq!(store.get(&child_dir.to_string_lossy()).unwrap(), Some(false));
		store.set(&child_dir.to_string_lossy(), None).unwrap();
		assert_eq!(store.get(&child_dir.to_string_lossy()).unwrap(), Some(true));
		let _ = fs::remove_dir_all(&root);
	}

	#[test]
	fn detects_trust_requiring_project_resources() {
		let base_dir = if Path::new("/tmp").is_dir() {
			PathBuf::from("/tmp")
		} else {
			std::env::temp_dir()
		};
		let root = base_dir.join(format!("rusty-trust-resources-{}", rand::random::<u64>()));
		let _ = fs::remove_dir_all(&root);
		let home = root.join("home");
		let project = root.join("project");
		fs::create_dir_all(home.join(CONFIG_DIR_NAME).join("agent")).unwrap();
		fs::create_dir_all(home.join(".agents").join("skills")).unwrap();
		fs::create_dir_all(&project).unwrap();
		assert!(!has_trust_requiring_project_resources_with_home(
			&home.to_string_lossy(),
			&home.to_string_lossy()
		));
		assert!(!has_trust_requiring_project_resources_with_home(
			&project.to_string_lossy(),
			&home.to_string_lossy()
		));

		let home_settings = home.join(CONFIG_DIR_NAME).join("settings.json");
		fs::write(&home_settings, "{}").unwrap();
		assert!(has_trust_requiring_project_resources_with_home(
			&home.to_string_lossy(),
			&home.to_string_lossy()
		));
		fs::remove_file(&home_settings).unwrap();

		let project_config = project.join(CONFIG_DIR_NAME);
		fs::create_dir_all(&project_config).unwrap();
		fs::write(project_config.join("settings.json"), "{}").unwrap();
		assert!(has_trust_requiring_project_resources_with_home(
			&project.to_string_lossy(),
			&home.to_string_lossy()
		));
		fs::remove_dir_all(&project_config).unwrap();
		fs::create_dir_all(project.join(".agents").join("skills")).unwrap();
		assert!(has_trust_requiring_project_resources_with_home(
			&project.to_string_lossy(),
			&home.to_string_lossy()
		));
		let _ = fs::remove_dir_all(&root);
	}
}
