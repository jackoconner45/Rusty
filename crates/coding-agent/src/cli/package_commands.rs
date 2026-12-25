//! Port of the applicable parts of `packages/coding-agent/src/package-manager-cli.ts`.
//!
//! Rusty supports local `.js` extensions but no npm/git package manager. Command parsing, help, error reporting,
//! `update --models`, and the empty `list` result match the reference; package operations and
//! self-update are reported as unsupported rather than pretending to succeed. The `config` TUI is
//! wired through `cli::config_selector` and the local/global resource loader paths.

use std::collections::BTreeMap;
use std::io::IsTerminal;
use std::sync::{Arc, Mutex};

use rusty_ai::models::ModelsRefreshOptions;
use rusty_ai::utils::models_error::ModelsErrorCode;
use tokio_util::sync::CancellationToken;

use crate::cli::config_selector::ConfigSelectorOptions;
use crate::cli::project_trust::{CreateProjectTrustContextOptions, create_project_trust_context};
use crate::config::{
	APP_NAME, CONFIG_DIR_NAME, InstallMethod, PACKAGE_NAME, VERSION, detect_install_method,
	get_configured_self_update_argv, make_configured_self_update_command,
};
use crate::core::model_runtime::{CreateModelRuntimeOptions, ModelRuntime};
use crate::core::project_trust::{AppMode, ResolveProjectTrustedOptions, TrustPromptFuture, resolve_project_trusted};
use crate::core::resource_loader::{DefaultResourceLoader, DefaultResourceLoaderOptions};
use crate::core::settings_manager::SettingsManager;
use crate::core::trust::ProjectTrustStore;
use crate::modes::interactive::components::config_selector::{
	ConfigWriteScope, ResolvedPaths, ScopedResolvedPaths, resolved_paths_from_loader,
};
use crate::utils::child_process::{SpawnProcessOptions, spawn_process_sync};
use crate::utils::version_check::{LatestVersionOptions, get_latest_pi_release, is_newer_package_version};

const CONFIG_COMMAND_USAGE: &str = "rusty config [-l] [--approve|--no-approve]";

fn config_command_usage() -> String {
	format!("{APP_NAME} config [-l] [--approve|--no-approve]")
}

/// Update targets supported by the in-scope `rusty update` command.
/// Package management (install/remove/update/list) is out of scope for Rusty.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum UpdateTarget {
	SelfUpdate,
	Models,
}

/// Parsed `update` command options, including deferred validation errors.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct PackageCommandOptions {
	pub update_target: Option<UpdateTarget>,
	pub force: bool,
	pub project_trust_override: Option<bool>,
	pub help: bool,
	pub invalid_option: Option<String>,
	pub invalid_argument: Option<String>,
	pub conflicting_options: Option<String>,
}

fn get_package_command_usage() -> String {
	format!("{APP_NAME} update [self|rusty] [--self|--models] [--approve|--no-approve] [--force]")
}

/// Parse `update` arguments. Returns `None` when argv is not `update`.
pub fn parse_package_command(args: &[String]) -> Option<PackageCommandOptions> {
	let raw_command = args.first()?.as_str();
	if raw_command != "update" {
		return None;
	}
	let mut options = PackageCommandOptions::default();
	let mut self_flag = false;
	let mut models_flag = false;
	let mut source: Option<String> = None;
	for arg in &args[1..] {
		if arg == "-h" || arg == "--help" {
			options.help = true;
		} else if arg == "--self" {
			self_flag = true;
		} else if arg == "--models" {
			models_flag = true;
		} else if arg == "--approve" || arg == "-a" {
			options.project_trust_override = Some(true);
		} else if arg == "--no-approve" || arg == "-na" {
			options.project_trust_override = Some(false);
		} else if arg == "--force" {
			options.force = true;
		} else if arg.starts_with('-') {
			if options.invalid_option.is_none() {
				options.invalid_option = Some(arg.clone());
			}
		} else if source.is_none() {
			source = Some(arg.clone());
		} else if options.invalid_argument.is_none() {
			options.invalid_argument = Some(arg.clone());
		}
	}

	let source_is_self = match source.as_deref() {
		Some("self") | Some("rusty") => true,
		Some(value) => {
			if options.invalid_argument.is_none() {
				options.invalid_argument = Some(value.to_string());
			}
			false
		}
		None => false,
	};
	let target = if models_flag {
		if self_flag && options.conflicting_options.is_none() {
			options.conflicting_options = Some("--models cannot be combined with --self".to_string());
		}
		if source_is_self && options.conflicting_options.is_none() {
			options.conflicting_options = Some("--models cannot be combined with a positional source".to_string());
		}
		UpdateTarget::Models
	} else {
		UpdateTarget::SelfUpdate
	};
	options.update_target = Some(target);
	Some(options)
}

fn print_config_command_help() {
	println!(
		"Usage:
  {CONFIG_COMMAND_USAGE}

Open the resource configuration TUI to enable or disable package resources.
Without -l, starts in global settings (~/{CONFIG_DIR_NAME}/agent/settings.json).
Press Tab in the TUI to switch between global and project-local modes.

Options:
  -l, --local       Edit project overrides ({CONFIG_DIR_NAME}/settings.json)
  -a, --approve     Trust project-local files for this command with -l
  -na, --no-approve Ignore project-local files for this command with -l"
	);
}

fn print_update_command_help() {
	println!(
		"Usage:
  {}

Update Rusty or model catalogs.

Options:
  --self                  Update Rusty only (default when no target is given)
  --models                Refresh model catalogs only
  -a, --approve           Trust project-local files for this command
  -na, --no-approve       Ignore project-local files for this command
  --force                 Reinstall Rusty even if the current version is latest

Short forms:
  {APP_NAME} update                Update Rusty only
  {APP_NAME} update --models       Refresh model catalogs only
  {APP_NAME} update rusty          Update Rusty only (self works as alias to rusty)",
		get_package_command_usage()
	);
}

fn print_package_usage_line() {
	eprintln!("Use \"{APP_NAME} --help\" or \"{}\".", get_package_command_usage());
}

async fn refresh_model_catalogs(agent_dir: &str) -> Result<(), String> {
	let signal = CancellationToken::new();
	let timer_signal = signal.clone();
	let timer = tokio::spawn(async move {
		tokio::time::sleep(std::time::Duration::from_millis(15_000)).await;
		timer_signal.cancel();
	});
	let runtime = ModelRuntime::create(CreateModelRuntimeOptions {
		auth_path: Some(
			std::path::Path::new(agent_dir)
				.join("auth.json")
				.to_string_lossy()
				.into_owned(),
		),
		models_path: Some(Some(
			std::path::Path::new(agent_dir)
				.join("models.json")
				.to_string_lossy()
				.into_owned(),
		)),
		allow_model_network: Some(false),
		cancel: Some(signal.clone()),
		..Default::default()
	})
	.await;
	let result = runtime
		.refresh(ModelsRefreshOptions {
			allow_network: Some(true),
			providers: None,
			force: Some(true),
			cancel: Some(signal),
		})
		.await;
	timer.abort();
	if result.aborted {
		return Err("Model catalog refresh timed out.".to_string());
	}
	let mut failures = Vec::new();
	for (provider, error) in &result.errors {
		if error.code == ModelsErrorCode::OAuth {
			eprintln!(
				"Warning: skipped model catalog for {provider}: {}\nLog in again with `{APP_NAME} auth login {provider}` to refresh it.",
				error.message
			);
		} else {
			failures.push(format!("{provider}: {}", error.message));
		}
	}
	if !failures.is_empty() {
		return Err(format!("Could not refresh model catalogs: {}", failures.join("; ")));
	}
	Ok(())
}

struct SelfUpdatePlan {
	package_name: String,
	install_spec: String,
	version: String,
	should_run: bool,
	note: Option<String>,
}

async fn get_self_update_plan(force: bool) -> Result<SelfUpdatePlan, String> {
	let release = get_latest_pi_release(
		VERSION,
		Some(&LatestVersionOptions {
			timeout_ms: None,
			retry: true,
		}),
	)
	.await
	.map_err(|error| format!("Could not determine latest {APP_NAME} version: {error}"))?
	.ok_or_else(|| format!("Could not determine latest {APP_NAME} version."))?;
	let package_name = release.package_name.unwrap_or_else(|| PACKAGE_NAME.to_string());
	let install_spec = format!("{package_name}@{}", release.version);
	let should_run = force || package_name != PACKAGE_NAME || is_newer_package_version(&release.version, VERSION);
	if !should_run {
		println!("{APP_NAME} is already up to date (v{VERSION})");
	}
	Ok(SelfUpdatePlan {
		package_name,
		install_spec,
		version: release.version,
		should_run,
		note: release.note,
	})
}

fn print_self_update_note(note: &str) {
	let trimmed = note.trim();
	if trimmed.is_empty() {
		return;
	}
	println!();
	println!("Update note");
	println!("{trimmed}");
	println!();
}

fn command_display(tokens: &[String]) -> String {
	tokens
		.iter()
		.map(|arg| {
			if arg.chars().any(char::is_whitespace) {
				format!("\"{arg}\"")
			} else {
				arg.clone()
			}
		})
		.collect::<Vec<_>>()
		.join(" ")
}

async fn run_self_update_step(tokens: &[String]) -> Result<(), String> {
	let Some((command, args)) = tokens.split_first() else {
		return Err("Unknown self-update command error".to_string());
	};
	let display = command_display(tokens);
	let status = tokio::process::Command::new(command)
		.args(args)
		.status()
		.await
		.map_err(|error| error.to_string())?;
	if status.success() {
		return Ok(());
	}
	match status.code() {
		Some(code) => Err(format!("{display} exited with code {code}")),
		None => Err(format!("{display} terminated by signal")),
	}
}

fn read_version_on_path() -> Option<String> {
	let mut env = BTreeMap::new();
	for (key, value) in std::env::vars() {
		if key != "RUSTY_PACKAGE_DIR" {
			env.insert(key, value);
		}
	}
	let options = SpawnProcessOptions {
		cwd: None,
		env: Some(env),
	};
	let result = spawn_process_sync(APP_NAME, &["--version".to_string()], Some(&options));
	if result.status != Some(0) {
		return None;
	}
	let text = String::from_utf8_lossy(&result.stdout).trim().to_string();
	(!text.is_empty()).then_some(text)
}

async fn run_configured_self_update(argv: &[String], plan: &SelfUpdatePlan) -> i32 {
	let tokens = make_configured_self_update_command(argv, &plan.package_name, &plan.version);
	let display = command_display(&tokens);
	if let Some(note) = &plan.note {
		print_self_update_note(note);
	}
	println!("Updating {APP_NAME} with {display}...");
	if let Err(message) = run_self_update_step(&tokens).await {
		eprintln!("Error: {message}");
		return 1;
	}
	let installed_version = read_version_on_path();
	if installed_version.as_deref() == Some(plan.version.as_str()) {
		println!("Updated {APP_NAME} from {VERSION} to {}", plan.version);
	} else {
		println!(
			"Ran {display}, but `{APP_NAME} --version` reports {}, not {}.",
			installed_version.as_deref().unwrap_or("no version"),
			plan.version
		);
	}
	0
}

fn global_self_update_setting(settings_manager: &Arc<Mutex<SettingsManager>>) -> Option<Vec<String>> {
	let manager = settings_manager.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
	let value = manager.get_global_settings();
	value
		.get("selfUpdateCommand")
		.and_then(serde_json::Value::as_array)
		.map(|items| {
			items
				.iter()
				.filter_map(|item| item.as_str().map(str::to_string))
				.collect::<Vec<_>>()
		})
		.filter(|items| !items.is_empty())
}

fn print_self_update_unavailable(plan: &SelfUpdatePlan) {
	eprintln!("error: {APP_NAME} cannot self-update this installation.");
	eprintln!(
		"Update {} using the package manager, wrapper, or source checkout that provides this installation.",
		plan.install_spec
	);
	eprintln!(
		"To make `{APP_NAME} update` run your own update command, set RUSTY_SELF_UPDATE_COMMAND or the selfUpdateCommand setting."
	);
	if let Some(entrypoint) = std::env::args().next() {
		eprintln!();
		eprintln!("Location of {APP_NAME} executable: {entrypoint}");
	}
}

/// Handle the in-scope `update` command. Extension/package management commands
/// (`install`, `remove`, `uninstall`, `list`) have no behavior and fail loudly.
pub async fn handle_package_command(args: &[String], agent_dir: &str, _offline: bool) -> Option<i32> {
	let first = args.first()?.as_str();
	if matches!(first, "install" | "remove" | "uninstall" | "list") {
		eprintln!("Error: Package management is not supported: Rusty only loads local .js extensions.");
		return Some(1);
	}
	let options = parse_package_command(args)?;
	if options.help {
		print_update_command_help();
		return Some(0);
	}
	if let Some(option) = &options.invalid_option {
		eprintln!("Unknown option {option} for \"update\".");
		print_package_usage_line();
		return Some(1);
	}
	if let Some(argument) = &options.invalid_argument {
		eprintln!("Unexpected argument {argument}.");
		eprintln!("Usage: {}", get_package_command_usage());
		return Some(1);
	}
	if let Some(conflict) = &options.conflicting_options {
		eprintln!("{conflict}");
		eprintln!("Usage: {}", get_package_command_usage());
		return Some(1);
	}

	let target = options.update_target.clone().unwrap_or(UpdateTarget::SelfUpdate);
	if target == UpdateTarget::Models {
		return Some(match refresh_model_catalogs(agent_dir).await {
			Ok(()) => {
				println!("Model catalogs refreshed");
				0
			}
			Err(message) => {
				eprintln!("Error: {message}");
				1
			}
		});
	}

	let cwd = std::env::current_dir()
		.map(|dir| dir.to_string_lossy().into_owned())
		.unwrap_or_else(|_| ".".to_string());
	let settings_manager = create_command_settings_manager(&cwd, agent_dir, options.project_trust_override, true).await;
	report_settings_errors(&settings_manager, "package command");
	let setting = global_self_update_setting(&settings_manager);
	let configured = get_configured_self_update_argv(setting.as_deref());
	let plan = match get_self_update_plan(options.force).await {
		Ok(plan) => plan,
		Err(message) => {
			eprintln!("Error: {message}");
			return Some(1);
		}
	};
	if !plan.should_run {
		return Some(0);
	}
	if let Some(argv) = configured {
		return Some(run_configured_self_update(&argv, &plan).await);
	}
	let install_method = detect_install_method();
	if cfg!(windows) && !matches!(install_method, InstallMethod::Npm | InstallMethod::Pnpm) {
		eprintln!("{APP_NAME} self-update on Windows is only supported for npm and pnpm installs.");
		eprintln!(
			"Detected install method: {}. Update {APP_NAME} manually.",
			install_method.as_str()
		);
		return Some(1);
	}
	// Rusty is a standalone executable; there is no package-manager self-update command.
	print_self_update_unavailable(&plan);
	Some(1)
}

/// Report drained settings diagnostics for a command (reference `reportSettingsErrors`).
fn report_settings_errors(settings_manager: &Arc<Mutex<SettingsManager>>, context: &str) {
	let errors = {
		let mut manager = settings_manager.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
		manager.drain_errors()
	};
	for error in errors {
		eprintln!(
			"Warning ({context}, {} settings): {}",
			error.scope.as_str(),
			error.message
		);
	}
}

fn command_app_mode() -> AppMode {
	if std::io::stdin().is_terminal() && std::io::stdout().is_terminal() {
		AppMode::Interactive
	} else {
		AppMode::Print
	}
}

fn load_resolved_paths(
	cwd: &str,
	agent_dir: &str,
	settings_manager: Arc<Mutex<SettingsManager>>,
	scope: &str,
) -> ResolvedPaths {
	let mut loader = DefaultResourceLoader::new(DefaultResourceLoaderOptions {
		cwd: cwd.to_string(),
		agent_dir: agent_dir.to_string(),
		settings_manager: Some(settings_manager),
		..Default::default()
	});
	loader.reload_sync();
	resolved_paths_from_loader(&loader, scope)
}

async fn create_command_settings_manager(
	cwd: &str,
	agent_dir: &str,
	project_trust_override: Option<bool>,
	use_saved_project_trust_only: bool,
) -> Arc<Mutex<SettingsManager>> {
	let settings_manager = Arc::new(Mutex::new(SettingsManager::create(cwd, agent_dir, false)));
	let trust_store = ProjectTrustStore::new(agent_dir);
	if use_saved_project_trust_only {
		let saved = trust_store.get(cwd).ok().flatten().unwrap_or(false);
		settings_manager
			.lock()
			.unwrap_or_else(|poisoned| poisoned.into_inner())
			.set_project_trusted(project_trust_override.unwrap_or(saved));
		return settings_manager;
	}
	let app_mode = command_app_mode();
	let default_project_trust = settings_manager
		.lock()
		.unwrap_or_else(|poisoned| poisoned.into_inner())
		.get_default_project_trust();
	let context = create_project_trust_context(CreateProjectTrustContextOptions {
		cwd: cwd.to_string(),
		mode: app_mode,
		settings_manager: Arc::clone(&settings_manager),
		has_ui: app_mode == AppMode::Interactive,
	});
	let prompt = |title: &str, options: &[String]| -> TrustPromptFuture<'_> {
		let context = context.clone();
		let title = title.to_string();
		let options = options.to_vec();
		Box::pin(async move { context.select(&title, &options, None).await })
	};
	let project_trusted = resolve_project_trusted(ResolveProjectTrustedOptions {
		cwd: cwd.to_string(),
		trust_store: &trust_store,
		trust_override: project_trust_override,
		default_project_trust: Some(default_project_trust),
		has_ui: app_mode == AppMode::Interactive,
		prompt: Some(&prompt),
		on_extension_error: None,
	})
	.await;
	settings_manager
		.lock()
		.unwrap_or_else(|poisoned| poisoned.into_inner())
		.set_project_trusted(project_trusted);
	settings_manager
}

/// Handle `config --help` and the interactive resource configuration TUI.
pub async fn handle_config_command(args: &[String], agent_dir: &str, offline: bool) -> Option<i32> {
	if args.first().map(String::as_str) != Some("config") {
		return None;
	}
	let _ = offline;
	if args.iter().skip(1).any(|arg| arg == "-h" || arg == "--help") {
		print_config_command_help();
		return Some(0);
	}
	let mut local = false;
	let mut project_trust_override = None;
	for arg in args.iter().skip(1) {
		match arg.as_str() {
			"-l" | "--local" => local = true,
			"-a" | "--approve" => project_trust_override = Some(true),
			"-na" | "--no-approve" => project_trust_override = Some(false),
			other if other.starts_with('-') => {
				eprintln!("Unknown option {other} for \"config\".");
				eprintln!("Use \"{APP_NAME} --help\" or \"{}\".", config_command_usage());
				return Some(1);
			}
			other => {
				eprintln!("Unexpected argument {other}.");
				eprintln!("Usage: {}", config_command_usage());
				return Some(1);
			}
		}
	}
	let cwd = std::env::current_dir()
		.map(|dir| dir.to_string_lossy().into_owned())
		.unwrap_or_else(|_| ".".to_string());
	let settings_manager = create_command_settings_manager(&cwd, agent_dir, project_trust_override, false).await;
	let project_trusted = settings_manager
		.lock()
		.unwrap_or_else(|poisoned| poisoned.into_inner())
		.is_project_trusted();
	if local && !project_trusted {
		eprintln!("Project is not trusted. Use --approve to modify local resource config.");
		return Some(1);
	}
	report_settings_errors(&settings_manager, "config command");

	let global_settings = Arc::new(Mutex::new(SettingsManager::create(&cwd, agent_dir, false)));
	let global_paths = load_resolved_paths(&cwd, agent_dir, Arc::clone(&global_settings), "user");
	let project_paths = if project_trusted {
		load_resolved_paths(&cwd, agent_dir, Arc::clone(&settings_manager), "project")
	} else {
		global_paths.clone()
	};
	let options = ConfigSelectorOptions {
		resolved_paths: ScopedResolvedPaths {
			global: global_paths,
			project: project_paths,
		},
		settings_manager,
		cwd,
		agent_dir: agent_dir.to_string(),
		write_scope: if local {
			ConfigWriteScope::Project
		} else {
			ConfigWriteScope::Global
		},
		project_mode_available: project_trusted,
	};
	match crate::cli::config_selector::select_config(options).await {
		Ok(()) => Some(0),
		Err(error) => {
			eprintln!("Error: {error}");
			Some(1)
		}
	}
}

#[cfg(test)]
mod tests {
	use super::*;

	fn parse(values: &[&str]) -> Option<PackageCommandOptions> {
		parse_package_command(&values.iter().map(|value| value.to_string()).collect::<Vec<_>>())
	}

	#[test]
	fn parses_only_update_as_a_package_command() {
		assert!(parse(&["--version"]).is_none());
		assert!(parse(&["config", "-l"]).is_none());
		assert!(parse(&["install", "npm:foo"]).is_none());
		assert!(parse(&["remove", "npm:foo"]).is_none());
		assert!(parse(&["uninstall", "npm:foo"]).is_none());
		assert!(parse(&["list"]).is_none());
		assert!(parse(&["update"]).is_some());
		assert!(parse(&["update", "--help"]).unwrap().help);
	}

	#[test]
	fn validates_update_arguments_and_options() {
		let options = parse(&["update", "--self", "--force"]).unwrap();
		assert_eq!(options.invalid_option, None);
		assert!(options.force);
		assert_eq!(options.project_trust_override, None);
		let options = parse(&["update", "--approve"]).unwrap();
		assert_eq!(options.project_trust_override, Some(true));
		let options = parse(&["update", "-na"]).unwrap();
		assert_eq!(options.project_trust_override, Some(false));
		let options = parse(&["update", "--extensions"]).unwrap();
		assert_eq!(options.invalid_option.as_deref(), Some("--extensions"));
		let options = parse(&["update", "--all"]).unwrap();
		assert_eq!(options.invalid_option.as_deref(), Some("--all"));
		let options = parse(&["update", "--extension", "pkg"]).unwrap();
		assert_eq!(options.invalid_option.as_deref(), Some("--extension"));
		let options = parse(&["update", "some-pkg"]).unwrap();
		assert_eq!(options.invalid_argument.as_deref(), Some("some-pkg"));
		let options = parse(&["update", "self", "extra"]).unwrap();
		assert_eq!(options.invalid_argument.as_deref(), Some("extra"));
	}

	#[test]
	fn resolves_update_targets_and_conflicts() {
		let target = |values: &[&str]| parse(values).unwrap().update_target.unwrap();
		assert_eq!(target(&["update"]), UpdateTarget::SelfUpdate);
		assert_eq!(target(&["update", "--self"]), UpdateTarget::SelfUpdate);
		assert_eq!(target(&["update", "self"]), UpdateTarget::SelfUpdate);
		assert_eq!(target(&["update", "rusty"]), UpdateTarget::SelfUpdate);
		assert_eq!(target(&["update", "--models"]), UpdateTarget::Models);
		let conflict = |values: &[&str]| parse(values).unwrap().conflicting_options.unwrap();
		assert_eq!(
			conflict(&["update", "--models", "--self"]),
			"--models cannot be combined with --self"
		);
		assert_eq!(
			conflict(&["update", "--models", "self"]),
			"--models cannot be combined with a positional source"
		);
		assert_eq!(parse(&["update", "self", "--self"]).unwrap().conflicting_options, None);
	}

	#[test]
	fn help_and_usage_brand_rusty_and_omit_extension_updates() {
		assert_eq!(
			get_package_command_usage(),
			"rusty update [self|rusty] [--self|--models] [--approve|--no-approve] [--force]"
		);
		assert_eq!(config_command_usage(), "rusty config [-l] [--approve|--no-approve]");
	}
}
