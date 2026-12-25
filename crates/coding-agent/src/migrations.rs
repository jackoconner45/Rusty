//! Port of `packages/coding-agent/src/migrations.ts`.
//!
//! One-time migrations that run on startup. Extension-system migrations and
//! hook/tool deprecation warnings use loaded `.js` extension metadata where available (otherwise
//! support; the `commands/` -> `prompts/`, auth, session, and managed-binary
//! migrations still run.

use std::fs;
use std::path::{Path, PathBuf};

use serde_json::Value;

use crate::config::{self, CONFIG_DIR_NAME};
use crate::utils::text::strip_bom;

fn join(base: &str, child: &str) -> PathBuf {
	Path::new(base).join(child)
}

fn read_to_string(path: &Path) -> Option<String> {
	fs::read_to_string(path).ok()
}

/// Compute the session directory component for a cwd, matching
/// `session-manager.ts`: `/` -> `--`, then strip a leading separator and map
/// `/`, `\`, and `:` to `-`.
pub fn encode_session_path_component(cwd: &str) -> String {
	let stripped = cwd.strip_prefix('/').or_else(|| cwd.strip_prefix('\\')).unwrap_or(cwd);
	let replaced: String = stripped
		.chars()
		.map(|c| if c == '/' || c == '\\' || c == ':' { '-' } else { c })
		.collect();
	format!("--{replaced}--")
}

/// Migrate legacy `oauth.json` and `settings.json` apiKeys to `auth.json`.
///
/// Returns the provider names that were migrated.
pub fn migrate_auth_to_auth_json() -> Vec<String> {
	let agent_dir = config::get_agent_dir();
	let auth_path = join(&agent_dir, "auth.json");
	let oauth_path = join(&agent_dir, "oauth.json");
	let settings_path = join(&agent_dir, "settings.json");

	// Skip if auth.json already exists.
	if auth_path.exists() {
		return Vec::new();
	}

	let mut migrated = serde_json::Map::new();
	let mut providers: Vec<String> = Vec::new();

	if oauth_path.exists()
		&& let Some(content) = read_to_string(&oauth_path)
		&& let Ok(Value::Object(oauth)) = serde_json::from_str::<Value>(strip_bom(&content))
	{
		for (provider, cred) in oauth {
			let mut entry = serde_json::Map::new();
			entry.insert("type".to_string(), Value::String("oauth".to_string()));
			if let Value::Object(cred) = cred {
				for (key, value) in cred {
					entry.insert(key, value);
				}
			}
			migrated.insert(provider.clone(), Value::Object(entry));
			providers.push(provider);
		}
		let _ = fs::rename(&oauth_path, format!("{}.migrated", oauth_path.display()));
	}

	if settings_path.exists()
		&& let Some(content) = read_to_string(&settings_path)
		&& let Ok(Value::Object(mut settings)) = serde_json::from_str::<Value>(strip_bom(&content))
		&& let Some(api_keys) = settings.remove("apiKeys")
		&& let Value::Object(api_keys) = api_keys
	{
		for (provider, key) in api_keys {
			if !migrated.contains_key(&provider)
				&& let Value::String(key) = key
			{
				let mut entry = serde_json::Map::new();
				entry.insert("type".to_string(), Value::String("api_key".to_string()));
				entry.insert("key".to_string(), Value::String(key));
				migrated.insert(provider.clone(), Value::Object(entry));
				providers.push(provider);
			}
		}
		let pretty = serde_json::to_string_pretty(&Value::Object(settings)).unwrap_or_else(|_| "{}".to_string());
		let _ = fs::write(&settings_path, pretty);
	}

	if !migrated.is_empty() {
		if let Some(parent) = auth_path.parent() {
			let _ = fs::create_dir_all(parent);
		}
		let pretty = serde_json::to_string_pretty(&Value::Object(migrated)).unwrap_or_else(|_| "{}".to_string());
		let _ = write_private(&auth_path, &pretty);
	}

	providers
}

fn write_private(path: &Path, content: &str) -> std::io::Result<()> {
	use std::io::Write;
	let mut options = fs::OpenOptions::new();
	options.write(true).create(true).truncate(true);
	#[cfg(unix)]
	{
		use std::os::unix::fs::OpenOptionsExt;
		options.mode(0o600);
	}
	let mut file = options.open(path)?;
	file.write_all(content.as_bytes())
}

/// Move stray `~/.rusty/agent/*.jsonl` sessions into their cwd-keyed directory.
pub fn migrate_sessions_from_agent_root() {
	let agent_dir = config::get_agent_dir();
	let entries = match fs::read_dir(&agent_dir) {
		Ok(entries) => entries,
		Err(_) => return,
	};
	let files: Vec<PathBuf> = entries
		.filter_map(Result::ok)
		.map(|entry| entry.path())
		.filter(|path| path.extension().map(|ext| ext == "jsonl").unwrap_or(false))
		.collect();

	for file in files {
		let Some(content) = read_to_string(&file) else {
			continue;
		};
		let Some(first_line) = content.lines().next() else {
			continue;
		};
		if first_line.trim().is_empty() {
			continue;
		}
		let Ok(Value::Object(header)) = serde_json::from_str::<Value>(first_line) else {
			continue;
		};
		if header.get("type").and_then(Value::as_str) != Some("session") {
			continue;
		}
		let Some(cwd) = header.get("cwd").and_then(Value::as_str) else {
			continue;
		};
		let sessions_dir = join(&agent_dir, "sessions");
		let correct_dir = sessions_dir.join(encode_session_path_component(cwd));
		if fs::create_dir_all(&correct_dir).is_err() {
			continue;
		}
		let Some(file_name) = file.file_name() else {
			continue;
		};
		let new_path = correct_dir.join(file_name);
		if new_path.exists() {
			continue;
		}
		let _ = fs::rename(&file, &new_path);
	}
}

fn migrate_commands_to_prompts(base_dir: &str, label: &str) -> bool {
	let commands_dir = join(base_dir, "commands");
	let prompts_dir = join(base_dir, "prompts");
	if commands_dir.exists() && !prompts_dir.exists() {
		match fs::rename(&commands_dir, &prompts_dir) {
			Ok(()) => {
				println!("Migrated {label} commands/ → prompts/");
				return true;
			}
			Err(err) => {
				println!("Warning: Could not migrate {label} commands/ to prompts/: {err}");
			}
		}
	}
	false
}

fn migrate_tools_to_bin() {
	let agent_dir = config::get_agent_dir();
	let tools_dir = join(&agent_dir, "tools");
	let bin_dir = join(&agent_dir, "bin");
	if !tools_dir.exists() {
		return;
	}
	let mut moved_any = false;
	for bin in ["fd", "rg", "fd.exe", "rg.exe"] {
		let old_path = tools_dir.join(bin);
		let new_path = bin_dir.join(bin);
		if old_path.exists() {
			if !bin_dir.exists() {
				let _ = fs::create_dir_all(&bin_dir);
			}
			if !new_path.exists() {
				if fs::rename(&old_path, &new_path).is_ok() {
					moved_any = true;
				}
			} else {
				let _ = fs::remove_file(&old_path);
			}
		}
	}
	if moved_any {
		println!("Migrated managed binaries tools/ → bin/");
	}
}

/// Result of [`run_migrations`].
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct MigrationResult {
	pub migrated_auth_providers: Vec<String>,
}

/// Run all migrations. Called once on startup.
pub fn run_migrations(cwd: &str) -> MigrationResult {
	let migrated_auth_providers = migrate_auth_to_auth_json();
	migrate_sessions_from_agent_root();
	migrate_tools_to_bin();
	let agent_dir = config::get_agent_dir();
	let project_dir = join(cwd, CONFIG_DIR_NAME).to_string_lossy().into_owned();
	migrate_commands_to_prompts(&agent_dir, "Global");
	migrate_commands_to_prompts(&project_dir, "Project");
	MigrationResult {
		migrated_auth_providers,
	}
}

#[cfg(test)]
mod tests {
	use super::*;

	#[test]
	fn encodes_session_path() {
		assert_eq!(encode_session_path_component("/home/u/proj"), "--home-u-proj--");
		assert_eq!(encode_session_path_component("C:\\Users\\u"), "--C--Users-u--");
		assert_eq!(encode_session_path_component("/"), "----");
	}
}
