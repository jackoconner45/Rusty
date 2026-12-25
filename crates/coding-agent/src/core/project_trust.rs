//! Port of `packages/coding-agent/src/core/project-trust.ts`.
//!
//! Extension `project_trust` handlers are part of the inert extension host in
//! this port, so the extension event step is skipped.

use std::future::Future;
use std::pin::Pin;

use crate::config::{APP_NAME, CONFIG_DIR_NAME};
use crate::core::settings_defaults::settings_defaults;
use crate::core::settings_schema::DefaultProjectTrust;
use crate::core::trust::{ProjectTrustStore, get_project_trust_options, has_trust_requiring_project_resources};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AppMode {
	Interactive,
	Print,
	Json,
	Rpc,
}

/// Prompts the user for a trust decision (`None` cancels).
pub type TrustPromptFuture<'a> = Pin<Box<dyn Future<Output = Option<String>> + 'a>>;
pub type TrustPrompt<'a> = dyn Fn(&str, &[String]) -> TrustPromptFuture<'a> + 'a;

pub struct ResolveProjectTrustedOptions<'a> {
	pub cwd: String,
	pub trust_store: &'a ProjectTrustStore,
	pub trust_override: Option<bool>,
	pub default_project_trust: Option<DefaultProjectTrust>,
	pub has_ui: bool,
	pub prompt: Option<&'a TrustPrompt<'a>>,
	pub on_extension_error: Option<&'a dyn Fn(&str)>,
}

fn format_project_trust_prompt(cwd: &str) -> String {
	format!(
		"Trust project folder?\n{cwd}\n\nThis allows {APP_NAME} to load {CONFIG_DIR_NAME} settings and resources, install missing project packages, and execute project extensions."
	)
}

pub async fn resolve_project_trusted(options: ResolveProjectTrustedOptions<'_>) -> bool {
	if let Some(trusted) = options.trust_override {
		return trusted;
	}

	let mut decision = options.trust_store.get(&options.cwd).ok().flatten();
	if !has_trust_requiring_project_resources(&options.cwd) {
		return decision.unwrap_or(true);
	}

	if let Some(decision) = decision.take() {
		return decision;
	}

	let default_project_trust =
		options
			.default_project_trust
			.unwrap_or_else(|| match settings_defaults()["defaultProjectTrust"].as_str() {
				Some("always") => DefaultProjectTrust::Always,
				Some("never") => DefaultProjectTrust::Never,
				_ => DefaultProjectTrust::Ask,
			});
	match default_project_trust {
		DefaultProjectTrust::Always => return true,
		DefaultProjectTrust::Never => return false,
		DefaultProjectTrust::Ask => {}
	}

	if !options.has_ui {
		return false;
	}
	let Some(prompt) = options.prompt else {
		return false;
	};

	let prompt_text = format_project_trust_prompt(&options.cwd);
	let trust_options = get_project_trust_options(&options.cwd, true);
	let labels: Vec<String> = trust_options.iter().map(|option| option.label.clone()).collect();
	let Some(selected) = prompt(&prompt_text, &labels).await else {
		return false;
	};
	let Some(option) = trust_options.iter().find(|option| option.label == selected) else {
		return false;
	};
	if !option.updates.is_empty() {
		let _ = options.trust_store.set_many(&option.updates);
	}
	option.trusted
}

#[cfg(test)]
mod tests {
	use super::*;

	fn store_in(dir: &std::path::Path) -> ProjectTrustStore {
		ProjectTrustStore::new(&dir.to_string_lossy())
	}

	fn temp_dir() -> std::path::PathBuf {
		let dir = std::env::temp_dir().join(format!("rusty-trust-{}", rand::random::<u64>()));
		std::fs::create_dir_all(&dir).unwrap();
		dir
	}

	#[tokio::test]
	async fn explicit_override_wins() {
		let dir = temp_dir();
		let store = store_in(&dir);
		let options = ResolveProjectTrustedOptions {
			cwd: "/tmp".into(),
			trust_store: &store,
			trust_override: Some(true),
			default_project_trust: None,
			has_ui: false,
			prompt: None,
			on_extension_error: None,
		};
		assert!(resolve_project_trusted(options).await);
		let _ = std::fs::remove_dir_all(&dir);
	}

	#[tokio::test]
	async fn no_trust_requiring_resources_defaults_to_trusted() {
		let dir = temp_dir();
		let store = store_in(&dir);
		let options = ResolveProjectTrustedOptions {
			cwd: dir.to_string_lossy().into_owned(),
			trust_store: &store,
			trust_override: None,
			default_project_trust: None,
			has_ui: false,
			prompt: None,
			on_extension_error: None,
		};
		assert!(resolve_project_trusted(options).await);
		let _ = std::fs::remove_dir_all(&dir);
	}

	#[tokio::test]
	async fn ask_without_ui_is_untrusted_when_resources_exist() {
		let dir = temp_dir();
		std::fs::create_dir_all(dir.join(".rusty")).unwrap();
		std::fs::write(dir.join(".rusty").join("settings.json"), "{}").unwrap();
		let store = store_in(&dir);
		let cwd = dir.to_string_lossy().into_owned();
		let options = ResolveProjectTrustedOptions {
			cwd: cwd.clone(),
			trust_store: &store,
			trust_override: None,
			default_project_trust: None,
			has_ui: false,
			prompt: None,
			on_extension_error: None,
		};
		assert!(!resolve_project_trusted(options).await);

		let _ = std::fs::remove_dir_all(&dir);
	}

	#[tokio::test]
	async fn saved_decision_applies_before_auto_trust() {
		let dir = temp_dir();
		let project = dir.join("project");
		std::fs::create_dir_all(&project).unwrap();
		std::fs::write(project.join("AGENTS.md"), "# untrusted\n").unwrap();
		let store = store_in(&dir);
		let cwd = project.to_string_lossy().into_owned();
		let resolve = || ResolveProjectTrustedOptions {
			cwd: cwd.clone(),
			trust_store: &store,
			trust_override: None,
			default_project_trust: None,
			has_ui: false,
			prompt: None,
			on_extension_error: None,
		};
		assert!(resolve_project_trusted(resolve()).await);
		store.set(&cwd, Some(false)).unwrap();
		assert!(!resolve_project_trusted(resolve()).await);
		store.set(&cwd, Some(true)).unwrap();
		assert!(resolve_project_trusted(resolve()).await);
		let _ = std::fs::remove_dir_all(&dir);
	}

	#[tokio::test]
	async fn explicit_saved_false_decision_overrides_no_requiring_resources() {
		let dir = temp_dir();
		let project = dir.join("project");
		std::fs::create_dir_all(&project).unwrap();
		let store = store_in(&dir);
		let cwd = project.to_string_lossy().into_owned();
		store.set(&cwd, Some(false)).unwrap();
		let options = ResolveProjectTrustedOptions {
			cwd,
			trust_store: &store,
			trust_override: None,
			default_project_trust: None,
			has_ui: false,
			prompt: None,
			on_extension_error: None,
		};
		assert!(!resolve_project_trusted(options).await);
		let _ = std::fs::remove_dir_all(&dir);
	}
}
