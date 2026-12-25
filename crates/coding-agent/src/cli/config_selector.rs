//! Port of `packages/coding-agent/src/cli/config-selector.ts`.

use std::sync::{Arc, Mutex};

use crate::core::keybindings::KeybindingsManager;
use crate::core::settings_manager::SettingsManager;
use crate::modes::interactive::components::config_selector::{
	ConfigSelectorOptions as CoreConfigSelectorOptions, ConfigWriteScope, ScopedResolvedPaths,
};
use crate::modes::interactive::theme::theme::{init_theme, stop_theme_watcher};
use crate::utils::flush_stdout::flush_stdout;

/// Options for showing the resource-configuration selector.
pub struct ConfigSelectorOptions {
	pub resolved_paths: ScopedResolvedPaths,
	pub settings_manager: Arc<Mutex<SettingsManager>>,
	pub cwd: String,
	pub agent_dir: String,
	pub write_scope: ConfigWriteScope,
	pub project_mode_available: bool,
}

/// Initialize the theme/keybindings, show the config selector, and stop cleanly when it closes.
pub async fn select_config(options: ConfigSelectorOptions) -> Result<(), String> {
	let theme = {
		let manager = options
			.settings_manager
			.lock()
			.unwrap_or_else(|poisoned| poisoned.into_inner());
		manager.get_theme()
	};
	init_theme(theme.as_deref(), true);
	let keybindings = KeybindingsManager::create(Some(&options.agent_dir));
	rusty_tui::keybindings::set_keybindings(keybindings.tui_manager());
	let result = crate::modes::interactive::components::config_selector::select_config(CoreConfigSelectorOptions {
		resolved_paths: options.resolved_paths,
		settings_manager: options.settings_manager,
		cwd: options.cwd,
		agent_dir: options.agent_dir,
		write_scope: options.write_scope,
		project_mode_available: options.project_mode_available,
		terminal_height: None,
	})
	.await;
	stop_theme_watcher();
	let _ = flush_stdout().await;
	result
}
