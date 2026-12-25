//! Port of `packages/coding-agent/src/cli/startup-ui.ts`.
//!
//! Startup selectors use the same inert selector/input/editor components as interactive mode,
//! and load themes/resources through the resource loader including `.js` extensions (package resources remain out of scope).

use std::cell::RefCell;
use std::path::Path;
use std::rc::{Rc, Weak};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use rusty_tui::program_status::{ProgramKind, ProgramState, ProgramStatus};
use rusty_tui::terminal::{ProcessTerminal, Terminal};
use rusty_tui::terminal_colors::{TerminalColorScheme, TerminalColors};
use rusty_tui::terminal_image::{ImageProtocol, TerminalCapabilities};
use rusty_tui::tui::Component;
use rusty_tui::tui_main_screen::TuiMainScreen;

use crate::config::{APP_NAME, CONFIG_DIR_NAME, ENV_AGENT_DIR, PACKAGE_NAME, get_agent_dir, get_settings_path};
use crate::core::experimental::are_experimental_features_enabled;
use crate::core::keybindings::KeybindingsManager;
use crate::core::resource_loader::{DefaultResourceLoader, DefaultResourceLoaderOptions};
use crate::core::settings_manager::{SettingsManager, TerminalCapabilityOverrides};
use crate::modes::interactive::components::extension_input::{ExtensionInputComponent, ExtensionInputOptions};
use crate::modes::interactive::components::extension_selector::{ExtensionSelectorComponent, ExtensionSelectorOptions};
use crate::modes::interactive::components::first_time_setup::{
	FIRST_TIME_SETUP_QUESTION, FirstTimeSetupComponent, FirstTimeSetupOptions, FirstTimeSetupResult,
};
use crate::modes::interactive::program_status_reporter::dialog_blocked_status;
use crate::modes::interactive::theme::system_theme::SYSTEM_THEME_NAME;
use crate::modes::interactive::theme::theme::{
	TerminalTheme, get_terminal_theme, init_theme, mark_terminal_colors_pending, resolve_theme_setting,
	set_registered_themes, set_terminal_colors, set_theme,
};
use crate::modes::interactive::theme::theme_controller::{LocalBoxFuture, ThemeUi, request_terminal_colors};
use crate::modes::interactive::tui_host::TuiHost;
use crate::utils::flush_stdout::flush_stdout;

const OFFICIAL_PACKAGE_NAME: &str = PACKAGE_NAME;
const OFFICIAL_APP_NAME: &str = APP_NAME;
const OFFICIAL_CONFIG_DIR_NAME: &str = CONFIG_DIR_NAME;

fn is_official_distribution(package_name: &str, app_name: &str, config_dir_name: &str) -> bool {
	package_name == OFFICIAL_PACKAGE_NAME
		&& app_name == OFFICIAL_APP_NAME
		&& config_dir_name == OFFICIAL_CONFIG_DIR_NAME
}

fn merged_capabilities(overrides: TerminalCapabilityOverrides) -> Option<TerminalCapabilities> {
	if overrides.images.is_none() && overrides.true_color.is_none() && overrides.hyperlinks.is_none() {
		return None;
	}
	rusty_tui::terminal_image::set_capability_overrides(None);
	rusty_tui::terminal_image::reset_capabilities_cache();
	let mut capabilities = rusty_tui::terminal_image::get_capabilities();
	if let Some(images) = overrides.images {
		capabilities.images = images.unwrap_or(ImageProtocol::None);
	}
	if let Some(true_color) = overrides.true_color {
		capabilities.true_color = true_color;
	}
	if let Some(hyperlinks) = overrides.hyperlinks {
		capabilities.hyperlinks = hyperlinks;
	}
	Some(capabilities)
}

/// Apply the settings' partial terminal capability overrides to the TUI capability cache.
pub fn apply_terminal_capability_overrides(overrides: TerminalCapabilityOverrides) {
	rusty_tui::terminal_image::set_capability_overrides(merged_capabilities(overrides));
}

fn load_startup_themes(
	settings_manager: &Arc<Mutex<SettingsManager>>,
) -> Vec<Arc<crate::modes::interactive::theme::theme::Theme>> {
	let global_settings = {
		let manager = settings_manager.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
		manager.get_global_settings()
	};
	let map = global_settings.as_object().cloned().unwrap_or_default();
	let global_manager = Arc::new(Mutex::new(SettingsManager::in_memory(map, false)));
	let cwd = std::env::current_dir()
		.map(|dir| dir.to_string_lossy().into_owned())
		.unwrap_or_else(|_| ".".to_string());
	let loader = DefaultResourceLoader::new(DefaultResourceLoaderOptions {
		cwd,
		agent_dir: get_agent_dir(),
		settings_manager: Some(global_manager),
		..Default::default()
	});
	let mut loader = loader;
	loader.reload_sync();
	loader.get_themes().themes
}

struct StartupHost {
	ui: Weak<RefCell<TuiMainScreen>>,
}

impl StartupHost {
	fn with_screen(&self, f: impl FnOnce(&mut TuiMainScreen)) {
		if let Some(screen) = self.ui.upgrade()
			&& let Ok(mut screen) = screen.try_borrow_mut()
		{
			f(&mut screen);
		}
	}
}

impl TuiHost for StartupHost {
	fn request_render(&self) {
		self.with_screen(|screen| screen.request_render(true));
	}

	fn terminal_rows(&self) -> usize {
		self.ui
			.upgrade()
			.and_then(|screen| screen.try_borrow().ok().map(|screen| screen.terminal_rows()))
			.unwrap_or(24)
	}

	fn terminal_columns(&self) -> usize {
		self.ui
			.upgrade()
			.and_then(|screen| screen.try_borrow().ok().map(|screen| screen.terminal_columns()))
			.unwrap_or(80)
	}

	fn invalidate(&self) {
		self.with_screen(|screen| screen.invalidate());
	}

	fn set_program_status(&self, status: ProgramStatus) {
		self.with_screen(|screen| screen.set_program_status(status));
	}
}

impl ThemeUi for StartupHost {
	fn invalidate(&self) {
		self.with_screen(|screen| screen.invalidate());
	}

	fn request_render(&self) {
		self.with_screen(|screen| screen.request_render(true));
	}

	fn set_terminal_color_scheme_notifications(&self, enabled: bool) {
		self.with_screen(|screen| screen.set_terminal_color_scheme_notifications(enabled));
	}

	fn add_terminal_color_scheme_listener(&self, mut listener: Box<dyn FnMut(TerminalTheme)>) -> u64 {
		if let Some(screen) = self.ui.upgrade()
			&& let Ok(mut screen) = screen.try_borrow_mut()
		{
			return screen.add_terminal_color_scheme_listener(Box::new(move |scheme: TerminalColorScheme| {
				let theme = match scheme {
					TerminalColorScheme::Dark => TerminalTheme::Dark,
					TerminalColorScheme::Light => TerminalTheme::Light,
				};
				listener(theme);
			}));
		}
		0
	}

	fn remove_terminal_color_scheme_listener(&self, id: u64) {
		self.with_screen(|screen| screen.remove_terminal_color_scheme_listener(id));
	}

	fn query_terminal_colors(
		&self,
		timeout_ms: u64,
		on_late_reply: Option<Box<dyn FnMut(TerminalColors)>>,
	) -> LocalBoxFuture<Result<TerminalColors, ()>> {
		let future = self.ui.upgrade().and_then(|screen| {
			screen
				.try_borrow_mut()
				.ok()
				.map(|mut screen| screen.query_terminal_colors(timeout_ms, on_late_reply))
		});
		Box::pin(async move {
			match future {
				Some(future) => Ok(future.await),
				None => Err(()),
			}
		})
	}
}

/// Startup main-screen TUI with its component host adapter.
pub struct StartupTui {
	screen: Rc<RefCell<TuiMainScreen>>,
	host: Rc<StartupHost>,
}

impl StartupTui {
	pub fn start(&mut self) {
		self.screen.borrow_mut().start();
	}

	pub fn stop(&mut self) {
		self.screen.borrow_mut().stop();
	}

	pub fn clear(&mut self) {
		self.screen.borrow_mut().clear();
	}

	pub fn request_render(&mut self) {
		self.screen.borrow_mut().request_render(true);
	}

	pub fn add_child(&mut self, component: Box<dyn Component>) {
		self.screen.borrow_mut().add_child(component);
	}

	pub fn set_focus(&mut self, index: Option<usize>) {
		self.screen.borrow_mut().set_focus(index);
	}

	fn host(&self) -> Rc<dyn TuiHost> {
		self.host.clone() as Rc<dyn TuiHost>
	}
}

fn should_run_first_time_setup_with(
	official_distribution: bool,
	experimental_features_enabled: bool,
	custom_agent_dir: bool,
	settings_exists: bool,
) -> bool {
	official_distribution && experimental_features_enabled && !custom_agent_dir && !settings_exists
}

/// First-time setup runs only for the official distribution, with experimental features enabled,
/// the default agent directory, and no existing settings file.
pub fn should_run_first_time_setup(settings_path: Option<&str>) -> bool {
	let settings_path = settings_path.map(str::to_string).unwrap_or_else(get_settings_path);
	should_run_first_time_setup_with(
		is_official_distribution(PACKAGE_NAME, APP_NAME, CONFIG_DIR_NAME),
		are_experimental_features_enabled(),
		std::env::var(ENV_AGENT_DIR).ok().is_some_and(|value| !value.is_empty()),
		Path::new(&settings_path).exists(),
	)
}

/// Create the startup TUI, theme and keybindings used by startup selectors.
pub async fn create_startup_tui(settings_manager: &Arc<Mutex<SettingsManager>>) -> StartupTui {
	let (capability_overrides, theme_setting, show_hardware_cursor, clear_on_shrink) = {
		let manager = settings_manager.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
		(
			manager.get_terminal_capability_overrides(),
			manager.get_theme_setting(),
			manager.get_show_hardware_cursor(),
			manager.get_clear_on_shrink(),
		)
	};
	apply_terminal_capability_overrides(capability_overrides);
	let themes = load_startup_themes(settings_manager);
	set_registered_themes(themes);
	mark_terminal_colors_pending();
	let theme_name = resolve_theme_setting(theme_setting.as_deref(), get_terminal_theme())
		.unwrap_or_else(|| SYSTEM_THEME_NAME.to_string());
	init_theme(Some(&theme_name), false);
	let manager = KeybindingsManager::create(Some(&get_agent_dir()));
	rusty_tui::keybindings::set_keybindings(manager.tui_manager());
	let mut screen = TuiMainScreen::with_options(
		Box::new(ProcessTerminal::new()) as Box<dyn Terminal>,
		Some(show_hardware_cursor),
		Some(get_agent_dir()),
	);
	screen.set_clear_on_shrink(clear_on_shrink);
	let screen = Rc::new(RefCell::new(screen));
	let host = Rc::new(StartupHost {
		ui: Rc::downgrade(&screen),
	});
	StartupTui { screen, host }
}

/// Start the startup TUI and asynchronously-apply terminal colors when they arrive.
pub fn start_startup_tui(tui: &StartupTui, settings_manager: &Arc<Mutex<SettingsManager>>) {
	let mut tui_screen = tui.screen.borrow_mut();
	tui_screen.start();
	drop(tui_screen);
	let theme_setting = settings_manager
		.lock()
		.unwrap_or_else(|poisoned| poisoned.into_inner())
		.get_theme_setting();
	let screen_for_apply = Rc::clone(&tui.screen);
	let theme_ui: Rc<dyn ThemeUi> = tui.host.clone() as Rc<dyn ThemeUi>;
	let query = request_terminal_colors(
		theme_ui,
		Rc::new(move |colors| {
			set_terminal_colors(colors);
			let theme_name = resolve_theme_setting(theme_setting.as_deref(), get_terminal_theme())
				.unwrap_or_else(|| SYSTEM_THEME_NAME.to_string());
			let _ = set_theme(&theme_name, false);
			if let Ok(mut screen) = screen_for_apply.try_borrow_mut() {
				screen.invalidate();
				screen.request_render(true);
			}
		}),
	);
	futures::executor::block_on(query);
}

fn show_startup_dialog(
	tui: &mut StartupTui,
	component: Box<dyn Component>,
	blocked: crate::modes::interactive::program_status_reporter::BlockedStatus,
	settings_manager: &Arc<Mutex<SettingsManager>>,
) {
	tui.add_child(component);
	tui.set_focus(Some(0));
	{
		let mut screen = tui.screen.borrow_mut();
		screen.set_program_status(ProgramStatus {
			state: ProgramState::Blocked,
			app: Some(APP_NAME.to_string()),
			kind: Some(blocked.kind),
			message: Some(blocked.message),
		});
	}
	start_startup_tui(tui, settings_manager);
}

async fn clear_startup_tui(tui: &mut StartupTui) {
	tui.clear();
	tui.request_render();
	tokio::time::sleep(Duration::from_millis(25)).await;
}

/// Show a startup selector and return the selected value.
pub async fn show_startup_selector<T: 'static>(
	settings_manager: &Arc<Mutex<SettingsManager>>,
	title: &str,
	options: Vec<(String, T)>,
	blocked_kind: ProgramKind,
) -> Option<T> {
	let mut tui = create_startup_tui(settings_manager).await;
	let (sender, receiver) = futures::channel::oneshot::channel();
	let sender = Rc::new(RefCell::new(Some(sender)));
	let values = Rc::new(RefCell::new(
		options
			.into_iter()
			.map(|(label, value)| (label, Some(value)))
			.collect::<Vec<_>>(),
	));
	let labels: Vec<String> = values.borrow().iter().map(|(label, _)| label.clone()).collect();
	let host = tui.host();
	let on_select = {
		let sender = Rc::clone(&sender);
		let values = Rc::clone(&values);
		Box::new(move |label: String| {
			let value = values
				.borrow_mut()
				.iter_mut()
				.find(|(option_label, _)| option_label == &label)
				.and_then(|(_, value)| value.take());
			if let Some(sender) = sender.borrow_mut().take() {
				let _ = sender.send(value);
			}
		})
	};
	let on_cancel = {
		let sender = Rc::clone(&sender);
		Box::new(move || {
			if let Some(sender) = sender.borrow_mut().take() {
				let _ = sender.send(None);
			}
		})
	};
	let selector = ExtensionSelectorComponent::new(
		title,
		labels,
		on_select,
		on_cancel,
		Some(ExtensionSelectorOptions {
			ui: Some(host),
			timeout: None,
			on_toggle_tools_expanded: None,
			description: None,
		}),
	);
	show_startup_dialog(
		&mut tui,
		Box::new(selector),
		dialog_blocked_status(blocked_kind, title),
		settings_manager,
	);
	let result = receiver.await.ok().flatten();
	clear_startup_tui(&mut tui).await;
	tui.stop();
	flush_stdout().await;
	result
}

/// Show the first-time setup dialog and persist the answer.
pub async fn show_first_time_setup(settings_manager: &Arc<Mutex<SettingsManager>>) {
	let mut tui = create_startup_tui(settings_manager).await;
	let (sender, receiver) = futures::channel::oneshot::channel::<Option<FirstTimeSetupResult>>();
	let sender = Rc::new(RefCell::new(Some(sender)));
	let on_submit = {
		let sender = Rc::clone(&sender);
		Box::new(move |result: FirstTimeSetupResult| {
			if let Some(sender) = sender.borrow_mut().take() {
				let _ = sender.send(Some(result));
			}
		})
	};
	let on_cancel = {
		let sender = Rc::clone(&sender);
		Box::new(move || {
			if let Some(sender) = sender.borrow_mut().take() {
				let _ = sender.send(None);
			}
		})
	};
	let component = FirstTimeSetupComponent::new(FirstTimeSetupOptions { on_submit, on_cancel });
	show_startup_dialog(
		&mut tui,
		Box::new(component),
		dialog_blocked_status(ProgramKind::Permission, FIRST_TIME_SETUP_QUESTION),
		settings_manager,
	);
	let result = receiver.await.ok().flatten();
	if let Some(result) = result {
		let mut manager = settings_manager.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
		manager.set_enable_analytics(result.share_analytics);
		futures::executor::block_on(manager.flush());
	}
	clear_startup_tui(&mut tui).await;
	tui.stop();
	flush_stdout().await;
}

/// Show a startup text input dialog and return the entered value.
pub async fn show_startup_input(
	settings_manager: &Arc<Mutex<SettingsManager>>,
	title: &str,
	placeholder: Option<&str>,
	blocked_kind: ProgramKind,
) -> Option<String> {
	let mut tui = create_startup_tui(settings_manager).await;
	let (sender, receiver) = futures::channel::oneshot::channel::<Option<String>>();
	let sender = Rc::new(RefCell::new(Some(sender)));
	let host = tui.host();
	let on_submit = {
		let sender = Rc::clone(&sender);
		Box::new(move |value: String| {
			if let Some(sender) = sender.borrow_mut().take() {
				let _ = sender.send(Some(value));
			}
		})
	};
	let on_cancel = {
		let sender = Rc::clone(&sender);
		Box::new(move || {
			if let Some(sender) = sender.borrow_mut().take() {
				let _ = sender.send(None);
			}
		})
	};
	let input = ExtensionInputComponent::new(
		title,
		placeholder,
		on_submit,
		on_cancel,
		Some(ExtensionInputOptions {
			ui: Some(host),
			timeout: None,
			initial_value: None,
			description: None,
		}),
	);
	show_startup_dialog(
		&mut tui,
		Box::new(input),
		dialog_blocked_status(blocked_kind, title),
		settings_manager,
	);
	let result = receiver.await.ok().flatten();
	clear_startup_tui(&mut tui).await;
	tui.stop();
	flush_stdout().await;
	result
}

#[cfg(test)]
mod tests {
	use super::*;

	#[test]
	fn official_distribution_requires_the_official_package_app_and_config_dir() {
		assert!(is_official_distribution(PACKAGE_NAME, APP_NAME, CONFIG_DIR_NAME));
		assert!(!is_official_distribution(
			"@example/rusty-coding-agent",
			APP_NAME,
			CONFIG_DIR_NAME
		));
		assert!(!is_official_distribution(PACKAGE_NAME, "other", CONFIG_DIR_NAME));
		assert!(!is_official_distribution(PACKAGE_NAME, APP_NAME, ".other"));
	}

	#[test]
	fn first_time_setup_requires_official_experimental_default_dir_and_no_settings() {
		assert!(should_run_first_time_setup_with(true, true, false, false));
		assert!(!should_run_first_time_setup_with(false, true, false, false));
		assert!(!should_run_first_time_setup_with(true, false, false, false));
		assert!(!should_run_first_time_setup_with(true, true, true, false));
		assert!(!should_run_first_time_setup_with(true, true, false, true));
	}
}
