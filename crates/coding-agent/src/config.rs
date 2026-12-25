//! Port of `packages/coding-agent/src/config.ts`.
//!
//! Rusty does not ship as a Bun single-file binary, an esbuild-bundled Node
//! distribution, or an npm package, so the Node/Bun package-manager install
//! detection in the reference (`detectInstallMethod` and its helpers) has no
//! analogue. `detect_install_method` therefore reports [`InstallMethod::Standalone`]
//! unless a recognized wrapper is present, and self-update guidance degrades the
//! same way the reference does for an unwritable global install.

use std::path::{Path, PathBuf};
use std::sync::Mutex;

use crate::utils::paths::{self, PathInputOptions, normalize_path, paths_equal};

/// App identity constants (intentional differences: `rusty` / `.rusty` / `RUSTY_`).
pub const PACKAGE_NAME: &str = "rusty-coding-agent";
pub const APP_NAME: &str = "rusty";
pub const APP_TITLE: &str = "Rusty";
pub const CONFIG_DIR_NAME: &str = ".rusty";
pub const VERSION: &str = env!("CARGO_PKG_VERSION");

/// Environment variable the `--agent-dir` flag sets at startup.
pub const ENV_AGENT_DIR: &str = "RUSTY_CODING_AGENT_DIR";
/// Environment variable overriding the sessions directory.
pub const ENV_SESSION_DIR: &str = "RUSTY_CODING_AGENT_SESSION_DIR";

const DEFAULT_SHARE_VIEWER_URL: &str = "https://pi.dev/session/";

/// How this installation is delivered. Only `Standalone` is meaningful for the
/// Rust port; the other variants exist so callers porting reference call sites
/// keep their branch structure.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum InstallMethod {
	Standalone,
	Npm,
	Pnpm,
	Yarn,
	Bun,
	Unknown,
}

impl InstallMethod {
	/// Stable lowercase label, matching the reference's string union values where
	/// they overlap.
	pub fn as_str(self) -> &'static str {
		match self {
			InstallMethod::Standalone => "standalone",
			InstallMethod::Npm => "npm",
			InstallMethod::Pnpm => "pnpm",
			InstallMethod::Yarn => "yarn",
			InstallMethod::Bun => "bun",
			InstallMethod::Unknown => "unknown",
		}
	}
}

/// Detect how this binary was installed. The Rust binary is distributed as a
/// standalone executable, so this returns [`InstallMethod::Standalone`].
pub fn detect_install_method() -> InstallMethod {
	InstallMethod::Standalone
}

/// Expand a leading `~` in a path and normalize it.
pub fn expand_tilde_path(path: &str) -> String {
	normalize_path(path, &PathInputOptions::default())
}

/// Get the share viewer URL for a gist ID.
pub fn get_share_viewer_url(gist_id: &str) -> String {
	let base_url = std::env::var("RUSTY_SHARE_VIEWER_URL")
		.ok()
		.filter(|value| !value.is_empty())
		.unwrap_or_else(|| DEFAULT_SHARE_VIEWER_URL.to_string());
	format!("{base_url}#{gist_id}")
}

fn join(base: &str, child: &str) -> String {
	Path::new(base).join(child).to_string_lossy().into_owned()
}

fn home_agent_dir() -> String {
	join(&paths::home_dir(), CONFIG_DIR_NAME)
	// `join(".rusty")` -> "~/.rusty"; the agent dir is `.rusty/agent`.
}

/// Get the agent config directory (e.g., `~/.rusty/agent/`). `--agent-dir` sets
/// `RUSTY_CODING_AGENT_DIR` at startup, so this reads both — never cached.
/// Directory holding the installed package (overridable with `RUSTY_PACKAGE_DIR`).
pub fn get_package_dir() -> String {
	if let Some(dir) = std::env::var_os("RUSTY_PACKAGE_DIR") {
		return dir.to_string_lossy().into_owned();
	}
	let exe_dir = std::env::current_exe()
		.ok()
		.and_then(|exe| exe.parent().map(|parent| parent.to_path_buf()));
	if let Some(ref dir) = exe_dir
		&& dir.join("docs").is_dir()
	{
		return dir.to_string_lossy().into_owned();
	}
	let manifest_dir = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
	if manifest_dir.join("docs").is_dir() {
		return manifest_dir.to_string_lossy().into_owned();
	}
	exe_dir
		.map(|dir| dir.to_string_lossy().into_owned())
		.unwrap_or_default()
}

/// Path to the bundled `CHANGELOG.md`.
pub fn get_changelog_path() -> String {
	join(&get_package_dir(), "CHANGELOG.md")
}

/// Path to the package JSON file, when an installation ships one.
pub fn get_package_json_path() -> String {
	join(&get_package_dir(), "package.json")
}

/// Directory containing the HTML export template assets.
pub fn get_export_template_dir() -> String {
	join(&join(&get_package_dir(), "src/core/export_html"), "assets")
}

/// Directory containing the interactive-mode bundled assets.
pub fn get_interactive_assets_dir() -> String {
	join(&get_package_dir(), "src/modes/interactive/assets")
}

/// Path to one bundled interactive-mode asset.
pub fn get_bundled_interactive_asset_path(name: &str) -> String {
	join(&get_interactive_assets_dir(), name)
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum InstallChange {
	Updated { version: String },
	Removed,
}

fn startup_package_json_path() -> Option<String> {
	static PATH: std::sync::OnceLock<Option<String>> = std::sync::OnceLock::new();
	PATH.get_or_init(|| {
		let path = get_package_json_path();
		Path::new(&path).is_file().then_some(path)
	})
	.clone()
}

/// Detect that the installation this process runs from changed on disk.
pub fn detect_install_change(package_json_path: Option<&str>) -> Option<InstallChange> {
	let path = match package_json_path {
		Some(path) if !path.is_empty() => path.to_string(),
		_ => startup_package_json_path()?,
	};
	let content = match std::fs::read_to_string(&path) {
		Ok(content) => content,
		Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Some(InstallChange::Removed),
		Err(_) => return None,
	};
	let parsed: serde_json::Value = serde_json::from_str(content.trim_start_matches('\u{feff}')).ok()?;
	let version = parsed.get("version").and_then(serde_json::Value::as_str)?;
	if !version.is_empty() && version != VERSION {
		Some(InstallChange::Updated {
			version: version.to_string(),
		})
	} else {
		None
	}
}

/// Path to the installed primary documentation (`<agentDir>/docs/README.md`).
pub fn get_readme_path() -> String {
	join(&get_docs_path(), "README.md")
}

/// Path to the installed documentation directory (`<agentDir>/docs`).
pub fn get_docs_path() -> String {
	join(&get_agent_dir(), "docs")
}

/// Path to the installed examples directory (`<agentDir>/examples`).
pub fn get_examples_path() -> String {
	join(&get_agent_dir(), "examples")
}

pub fn get_agent_dir() -> String {
	if let Some(override_dir) = agent_dir_override() {
		return override_dir;
	}
	if let Some(env_dir) = std::env::var(ENV_AGENT_DIR).ok().filter(|value| !value.is_empty()) {
		return expand_tilde_path(&env_dir);
	}
	get_home_agent_dir()
}

/// In-process override for `--agent-dir`. The reference sets `RUSTY_CODING_AGENT_DIR`,
/// which also reaches child processes; the port keeps the override in memory
/// because `std::env::set_var` is unsafe under `#![deny(unsafe_code)]`.
pub fn set_agent_dir_override(dir: Option<String>) {
	let cell = AGENT_DIR_OVERRIDE.get_or_init(|| Mutex::new(None));
	*cell.lock().expect("agent dir override lock") = dir;
}

fn agent_dir_override() -> Option<String> {
	AGENT_DIR_OVERRIDE
		.get_or_init(|| Mutex::new(None))
		.lock()
		.ok()
		.and_then(|guard| guard.clone())
}

static AGENT_DIR_OVERRIDE: std::sync::OnceLock<std::sync::Mutex<Option<String>>> = std::sync::OnceLock::new();

fn get_home_agent_dir() -> String {
	join(&home_agent_dir(), "agent")
}

/// True unless `--agent-dir` or `RUSTY_CODING_AGENT_DIR` moved the config dir.
pub fn uses_default_agent_dir() -> bool {
	paths_equal(&get_agent_dir(), &get_home_agent_dir())
}

/// Get path to user's custom themes directory.
pub fn get_custom_themes_dir() -> String {
	join(&get_agent_dir(), "themes")
}

/// Get path to models.json.
pub fn get_models_path() -> String {
	join(&get_agent_dir(), "models.json")
}

/// Get path to auth.json.
pub fn get_auth_path() -> String {
	join(&get_agent_dir(), "auth.json")
}

/// Get path to settings.json.
pub fn get_settings_path() -> String {
	join(&get_agent_dir(), "settings.json")
}

/// Get path to tools directory.
pub fn get_tools_dir() -> String {
	join(&get_agent_dir(), "tools")
}

/// Get path to managed binaries directory (fd, rg).
pub fn get_bin_dir() -> String {
	join(&get_agent_dir(), "bin")
}

/// Get path to prompt templates directory.
pub fn get_prompts_dir() -> String {
	join(&get_agent_dir(), "prompts")
}

/// Get path to sessions directory.
pub fn get_sessions_dir() -> String {
	join(&get_agent_dir(), "sessions")
}

/// Get path to debug log file.
pub fn get_debug_log_path() -> String {
	join(&get_agent_dir(), &format!("{APP_NAME}-debug.log"))
}

/// The configured self-update command: `RUSTY_SELF_UPDATE_COMMAND` (whitespace
/// separated argv), else the `selfUpdateCommand` setting.
pub fn get_configured_self_update_argv(setting: Option<&[String]>) -> Option<Vec<String>> {
	let from_env: Vec<String> = std::env::var("RUSTY_SELF_UPDATE_COMMAND")
		.map(|value| value.split_whitespace().map(str::to_string).collect())
		.unwrap_or_default();
	if !from_env.is_empty() {
		return Some(from_env);
	}
	setting.filter(|argv| !argv.is_empty()).map(<[String]>::to_vec)
}

/// Fill `{packageName}`, `{version}`, and `{installSpec}` placeholders.
pub fn make_configured_self_update_command(argv: &[String], package_name: &str, version: &str) -> Vec<String> {
	let install_spec = format!("{package_name}@{version}");
	argv.iter()
		.map(|arg| {
			arg.replace("{packageName}", package_name)
				.replace("{version}", version)
				.replace("{installSpec}", &install_spec)
		})
		.collect()
}

/// Guidance shown when no self-update path is available.
pub fn get_self_update_unavailable_instruction(package_name: &str) -> String {
	format!(
		"Update {package_name} using the package manager, wrapper, or source checkout that provides this installation."
	)
}

/// Update instruction for this installation.
pub fn get_update_instruction(package_name: &str) -> String {
	get_self_update_unavailable_instruction(package_name)
}

/// Resolution of the package root, mirroring `findNodePackageDir` but for a
/// binary distribution. Walks up from `start_dir` looking for `Cargo.toml`.
pub fn find_package_dir(start_dir: &str) -> String {
	let mut dir = PathBuf::from(start_dir);
	loop {
		if dir.join("Cargo.toml").exists() {
			return dir.to_string_lossy().into_owned();
		}
		match dir.parent() {
			Some(parent) if parent != dir => dir = parent.to_path_buf(),
			_ => break,
		}
	}
	start_dir.to_string()
}

/// Get path to built-in themes directory (shipped with the executable's assets).
pub fn get_themes_dir() -> String {
	let package_dir = crate::config::package_asset_dir();
	join(&join(&join(&package_dir, "share"), "modes"), "interactive/theme")
}

/// Directory holding runtime assets shipped next to the binary.
fn package_asset_dir() -> String {
	if let Ok(dir) = std::env::var("RUSTY_PACKAGE_DIR")
		&& !dir.is_empty()
	{
		return normalize_path(&dir, &PathInputOptions::default());
	}
	if let Ok(exe) = std::env::current_exe()
		&& let Some(parent) = exe.parent()
	{
		return parent.to_string_lossy().into_owned();
	}
	String::new()
}

#[cfg(test)]
mod tests {
	use super::*;

	#[test]
	fn config_dir_is_rusty() {
		assert_eq!(CONFIG_DIR_NAME, ".rusty");
		assert_eq!(APP_NAME, "rusty");
		assert_eq!(APP_TITLE, "Rusty");
	}

	#[test]
	fn expand_tilde_path_expands_home() {
		let home = paths::home_dir();
		assert_eq!(expand_tilde_path("~/x"), format!("{home}/x"));
	}

	#[test]
	fn configured_self_update_uses_setting_when_env_absent() {
		if std::env::var("RUSTY_SELF_UPDATE_COMMAND").is_ok() {
			return;
		}
		let setting = vec!["cargo".to_string(), "install".to_string()];
		assert_eq!(get_configured_self_update_argv(Some(&setting)), Some(setting));
		assert_eq!(get_configured_self_update_argv(None), None);
	}

	#[test]
	fn placeholder_filling() {
		let argv = vec!["install".to_string(), "{installSpec}".to_string()];
		assert_eq!(
			make_configured_self_update_command(&argv, "rusty", "1.2.3"),
			vec!["install".to_string(), "rusty@1.2.3".to_string()]
		);
	}

	#[test]
	fn detector_is_standalone() {
		assert_eq!(detect_install_method(), InstallMethod::Standalone);
	}
}
