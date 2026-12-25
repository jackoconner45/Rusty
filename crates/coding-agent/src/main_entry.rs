//! Port of `packages/coding-agent/src/main.ts` (extension/package-manager commands omitted).

#![allow(unsafe_code)]

use std::collections::HashMap;
use std::io::IsTerminal;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use futures::FutureExt;
use rusty_ai::auth::CredentialStore;
use rusty_ai::models::{ModelsRefreshOptions, models_are_equal};
use rusty_tui::program_resume::{PROGRAM_RESUME_TOKEN_ENV, take_program_resume_token};
use rusty_tui::program_status::ProgramKind;
use serde_json::{Map, Value};
use tokio_util::sync::CancellationToken;

use crate::cli::agent_dir_arg::{AgentDirArg, apply_agent_dir_arg};
use crate::cli::args::{Args, ListModels, Mode, parse_args};
use crate::cli::auth_check::{
	AuthCheckReason, AuthCheckResult, AuthCheckStatus, check_provider_auth, create_auth_check_model_runtime,
	get_provider_credential,
};
use crate::cli::auth_command::{
	AuthCommandKind, get_auth_command_name, get_auth_command_usage, is_auth_command_help, parse_auth_command,
	print_auth_command_help, validate_auth_command_args,
};
use crate::cli::auth_login::{AuthLoginOptions, run_auth_login};
use crate::cli::auth_logout::run_auth_logout;
use crate::cli::auth_terminal::{AuthOutput, create_process_login_terminal};
use crate::cli::credential_print::{CredentialPrintError, CredentialPrintKind, resolve_credential_for_print};
use crate::cli::file_processor::{ProcessFileOptions, process_file_arguments};
use crate::cli::initial_message::{InitialMessageResult, build_initial_message_in_place};
use crate::cli::list_models::list_models;
use crate::cli::project_trust::{
	CreateProjectTrustContextOptions, ExtensionProjectTrustUiHost, create_project_trust_context,
};
use crate::cli::session_picker::{all_sessions_loader, current_sessions_loader, select_session};
use crate::cli::startup_ui::{
	apply_terminal_capability_overrides, should_run_first_time_setup, show_first_time_setup, show_startup_selector,
};
use crate::config::{APP_NAME, ENV_SESSION_DIR, VERSION, expand_tilde_path, get_agent_dir, get_package_dir};
use crate::core::agent_session::{ModelMutationOptions, ScopedModel};
use crate::core::agent_session_runtime::{
	CreateAgentSessionFromServicesOptions, CreateAgentSessionRuntimeFactory, CreateAgentSessionRuntimeFactoryOptions,
	CreateAgentSessionRuntimeResult, CreateAgentSessionServicesOptions, create_agent_session_from_services,
	create_agent_session_runtime, create_agent_session_services,
};
use crate::core::auth_guidance::format_no_models_available_message;
use crate::core::auth_storage::{AuthStorage, ReadOnlyAuthStorage};
use crate::core::diagnostics::AgentSessionRuntimeDiagnostic as RuntimeDiagnostic;
use crate::core::export_html::{ExportOptions, export_from_file};
use crate::core::http_dispatcher::{
	DEFAULT_HTTP_IDLE_TIMEOUT_MS, apply_http_proxy_settings, configure_http_dispatcher,
};
use crate::core::model_resolver::{
	ResolveCliModelOptions, ScopedModel as ResolverScopedModel, resolve_cli_model, resolve_model_scope_with_diagnostics,
};
use crate::core::model_runtime::{CreateModelRuntimeOptions, ModelRuntime};
use crate::core::output_guard::{restore_stdout, take_over_stdout};
use crate::core::project_trust::{AppMode, ResolveProjectTrustedOptions, TrustPromptFuture, resolve_project_trusted};
use crate::core::resource_loader::DefaultResourceLoaderOptions;
use crate::core::session_cwd::{
	MissingSessionCwdChoice, MissingSessionCwdError, assert_session_cwd_exists, format_missing_session_cwd_prompt,
	get_missing_session_cwd_issue, get_missing_session_cwd_options,
};
use crate::core::session_manager::{NewSessionOptions, SessionManager, assert_valid_session_id};
use crate::core::settings_diagnostics::{collect_settings_diagnostics, deduplicate_diagnostics};
use crate::core::settings_manager::SettingsManager;
use crate::core::timings::{TimingNamespace, print_timings, reset_timings, time};
use crate::core::trust::{ProjectTrustStore, has_trust_requiring_project_resources};
use crate::migrations::run_migrations;
use crate::modes::diagnostics_stderr::write_diagnostics_to_stderr;
use crate::modes::interactive::interactive_mode::{InteractiveMode, InteractiveModeOptions};
use crate::modes::interactive::theme::theme::{init_theme, set_theme_json_validator, stop_theme_watcher};
use crate::modes::interactive::theme::theme_schema::validate_theme_json;
use crate::modes::print_mode::{PrintModeMode, PrintModeOptions, run_print_mode};
use crate::modes::rpc::rpc_mode::run_rpc_mode;
use crate::utils::paths::{PathInputOptions, is_local_path, normalize_path, resolve_path};

#[derive(Debug, Clone, Default)]
pub struct MainOptions {}

fn set_env_var(name: &str, value: &str) {
	// Matches the reference's startup-time environment update.
	unsafe {
		std::env::set_var(name, value);
	}
}

fn remove_env_var(name: &str) {
	unsafe {
		std::env::remove_var(name);
	}
}

fn is_truthy_env_flag(value: Option<String>) -> bool {
	match value {
		None => false,
		Some(value) => value == "1" || value.eq_ignore_ascii_case("true") || value.eq_ignore_ascii_case("yes"),
	}
}

fn timeout_token() -> CancellationToken {
	let token = CancellationToken::new();
	let signal = token.clone();
	tokio::spawn(async move {
		tokio::time::sleep(Duration::from_secs(15)).await;
		signal.cancel();
	});
	token
}

fn resolve_app_mode(parsed: &Args, stdin_is_tty: bool, stdout_is_tty: bool) -> AppMode {
	if parsed.mode == Some(Mode::Rpc) {
		return AppMode::Rpc;
	}
	if parsed.mode == Some(Mode::Json) {
		return AppMode::Json;
	}
	if parsed.print == Some(true) || !stdin_is_tty || !stdout_is_tty {
		return AppMode::Print;
	}
	AppMode::Interactive
}

fn to_print_output_mode(app_mode: AppMode) -> PrintModeMode {
	if app_mode == AppMode::Json {
		PrintModeMode::Json
	} else {
		PrintModeMode::Text
	}
}

fn is_plain_runtime_metadata_command(parsed: &Args) -> bool {
	parsed.print != Some(true) && parsed.mode.is_none() && (parsed.help == Some(true) || parsed.list_models.is_some())
}

struct ProcessAuthOutput;

impl AuthOutput for ProcessAuthOutput {
	fn write(&self, line: &str) {
		println!("{line}");
	}

	fn error(&self, line: &str) {
		eprintln!("{line}");
	}
}

fn write_runtime_diagnostics(diagnostics: &[RuntimeDiagnostic]) {
	write_diagnostics_to_stderr(diagnostics);
}

fn error_diagnostic(message: impl Into<String>) -> RuntimeDiagnostic {
	RuntimeDiagnostic {
		diagnostic_type: "error".to_string(),
		message: message.into(),
	}
}

fn warning_diagnostic(message: impl Into<String>) -> RuntimeDiagnostic {
	RuntimeDiagnostic {
		diagnostic_type: "warning".to_string(),
		message: message.into(),
	}
}

fn auth_check_result_json(result: &AuthCheckResult, credential: Option<&str>) -> Value {
	let mut map = Map::new();
	map.insert("status".to_string(), Value::String(result.status.as_str().to_string()));
	map.insert("provider".to_string(), Value::String(result.provider.clone()));
	if let Some(reason) = result.reason {
		map.insert("reason".to_string(), Value::String(reason.as_str().to_string()));
	}
	if let Some(auth_type) = result.auth_type {
		map.insert("authType".to_string(), Value::String(auth_type.to_string()));
	}
	if let Some(credential) = credential {
		map.insert("credentials".to_string(), Value::String(credential.to_string()));
	}
	Value::Object(map)
}

async fn run_auth_command(args: &[String], agent_dir: &str) -> Option<i32> {
	if is_auth_command_help(args) {
		print_auth_command_help();
		return Some(0);
	}
	if args.first().map(String::as_str) == Some("auth") && args.get(1).map(String::as_str) == Some("login") {
		let login_args: Vec<String> = args
			.iter()
			.skip(2)
			.filter(|arg| arg.as_str() != "--offline")
			.cloned()
			.collect();
		let cwd = std::env::current_dir()
			.map(|dir| dir.to_string_lossy().into_owned())
			.unwrap_or_else(|_| ".".to_string());
		let settings = SettingsManager::create(&cwd, agent_dir, false);
		let proxy = settings
			.get_global_settings()
			.get("httpProxy")
			.and_then(Value::as_str)
			.map(str::to_string);
		apply_http_proxy_settings(proxy.as_deref());
		let _ = configure_http_dispatcher(
			settings
				.get_http_idle_timeout_ms()
				.unwrap_or(DEFAULT_HTTP_IDLE_TIMEOUT_MS),
		);
		let settings = Arc::new(Mutex::new(settings));
		let model_runtime = create_model_runtime_no_network(Some(timeout_token())).await;
		let signal = CancellationToken::new();
		let interrupt_signal = signal.clone();
		let terminal = create_process_login_terminal(move || interrupt_signal.cancel());
		let ctrl_c = tokio::spawn({
			let signal = signal.clone();
			async move {
				if tokio::signal::ctrl_c().await.is_ok() {
					signal.cancel();
				}
			}
		});
		let settings_for_device = Arc::clone(&settings);
		let get_device_id: Arc<dyn Fn() -> String + Send + Sync> = Arc::new(move || {
			settings_for_device
				.lock()
				.unwrap_or_else(|poisoned| poisoned.into_inner())
				.get_or_create_device_id()
		});
		let code = run_auth_login(
			&login_args,
			AuthLoginOptions {
				model_runtime: &model_runtime,
				terminal: &terminal,
				agent_dir: agent_dir.to_string(),
				cwd,
				get_device_id,
				signal,
			},
		)
		.await;
		ctrl_c.abort();
		return Some(code);
	}
	if args.first().map(String::as_str) == Some("auth") && args.get(1).map(String::as_str) == Some("logout") {
		let logout_args: Vec<String> = args
			.iter()
			.skip(2)
			.filter(|arg| arg.as_str() != "--offline")
			.cloned()
			.collect();
		let signal = timeout_token();
		let model_runtime = create_model_runtime_no_network(Some(signal.clone())).await;
		let terminal = ProcessAuthOutput;
		let code = run_auth_logout(&logout_args, &model_runtime, &terminal, Some(signal)).await;
		return Some(code);
	}

	let command = match parse_auth_command(args) {
		Ok(Some(command)) => command,
		Ok(None) => return None,
		Err(error) => {
			eprintln!("Error: {}", error.message);
			return Some(1);
		}
	};
	let parsed = parse_args(&command.args);
	if let Some((option, _)) = parsed.unknown_flags.first() {
		eprintln!(
			"Unknown option --{option} for \"{}\".",
			get_auth_command_name(command.kind)
		);
		eprintln!(
			"Use \"{APP_NAME} --help\" or \"{}\".",
			get_auth_command_usage(command.kind)
		);
		return Some(1);
	}
	let run_result: Result<i32, Result<String, String>> = async {
		if !parsed.diagnostics.is_empty() {
			let messages = parsed
				.diagnostics
				.iter()
				.map(|diagnostic| diagnostic.message.clone())
				.collect::<Vec<_>>()
				.join("\n");
			return Err(Err(messages));
		}
		if command.kind != AuthCommandKind::Check {
			let kind = match command.kind {
				AuthCommandKind::ApiKey => CredentialPrintKind::ApiKey,
				AuthCommandKind::BearerToken => CredentialPrintKind::BearerToken,
				AuthCommandKind::Check => unreachable!(),
			};
			let signal = timeout_token();
			let model_runtime = create_model_runtime_no_network(Some(signal.clone())).await;
			match resolve_credential_for_print(&parsed, &model_runtime, kind, command.min_expiry_ms, Some(signal)).await
			{
				Ok(credential) => {
					println!("{credential}");
					return Ok(0);
				}
				Err(CredentialPrintError::AuthCommand(error)) => return Err(Err(error.message)),
				Err(CredentialPrintError::Other(_)) => return Err(Err(String::new())),
			}
		}
		let requested_auth = match validate_auth_command_args(&parsed, command.kind) {
			Ok(auth) => auth,
			Err(error) => return Err(Err(error.message)),
		};
		let mut credential: Option<String> = None;
		let refresh = !command.no_refresh;
		let inner: Result<AuthCheckResult, String> = async {
			let credentials: Arc<dyn CredentialStore> = if command.no_refresh {
				Arc::new(ReadOnlyAuthStorage::new(None))
			} else {
				Arc::new(AuthStorage::create(None))
			};
			let model_runtime = create_auth_check_model_runtime(Arc::clone(&credentials)).await;
			let result = check_provider_auth(&parsed, &model_runtime, refresh)
				.await
				.map_err(|error| error.message)?;
			if command.credentials && result.status == AuthCheckStatus::Ready {
				let value =
					get_provider_credential(&result.provider, &model_runtime, credentials.as_ref(), refresh).await?;
				if let Some(value) = value {
					credential = Some(value);
				} else {
					return Ok(AuthCheckResult {
						status: AuthCheckStatus::NotReady,
						provider: result.provider,
						reason: Some(AuthCheckReason::CredentialNotAvailable),
						auth_type: None,
					});
				}
			}
			Ok(result)
		}
		.await;
		let result = match inner {
			Ok(result) => result,
			Err(_) => AuthCheckResult {
				status: AuthCheckStatus::Invalid,
				provider: requested_auth.0.or(requested_auth.1).unwrap_or_default(),
				reason: Some(AuthCheckReason::InvalidState),
				auth_type: None,
			},
		};
		let output = if command.json {
			serde_json::to_string(&auth_check_result_json(&result, credential.as_deref())).unwrap_or_default()
		} else {
			credential.unwrap_or_else(|| result.status.as_str().to_string())
		};
		println!("{output}");
		Ok(match result.status {
			AuthCheckStatus::Ready => 0,
			AuthCheckStatus::NotReady => 1,
			AuthCheckStatus::Invalid => 2,
		})
	}
	.await;
	match run_result {
		Ok(code) => Some(code),
		Err(Err(message)) if !message.is_empty() => {
			eprintln!("Error: {message}");
			Some(if command.kind == AuthCommandKind::Check { 2 } else { 1 })
		}
		Err(Err(_)) => {
			eprintln!("Error: Failed to resolve credential");
			Some(if command.kind == AuthCommandKind::Check { 2 } else { 1 })
		}
		Err(Ok(_)) => Some(1),
	}
}

async fn create_model_runtime_no_network(signal: Option<CancellationToken>) -> ModelRuntime {
	ModelRuntime::create(CreateModelRuntimeOptions {
		allow_model_network: Some(false),
		cancel: signal,
		..Default::default()
	})
	.await
}

async fn resolve_session_path(session_arg: &str, cwd: &str, session_dir: Option<&str>) -> ResolvedSession {
	if session_arg.contains('/') || session_arg.contains('\\') || session_arg.ends_with(".jsonl") {
		return ResolvedSession::Path(resolve_path(session_arg, cwd, &PathInputOptions::default()));
	}
	if let Some(path) = SessionManager::find_by_id(cwd, session_arg, session_dir) {
		return ResolvedSession::Local(path);
	}
	let local = SessionManager::list(cwd, session_dir, None, None)
		.await
		.unwrap_or_default();
	if let Some(session) = local.iter().find(|session| session.id.starts_with(session_arg)) {
		return ResolvedSession::Local(session.path.clone());
	}
	let all = SessionManager::list_all(session_dir, None, None)
		.await
		.unwrap_or_default();
	if let Some(session) = all
		.iter()
		.find(|session| session.id == session_arg)
		.or_else(|| all.iter().find(|session| session.id.starts_with(session_arg)))
	{
		return ResolvedSession::Global {
			path: session.path.clone(),
			cwd: session.cwd.clone(),
		};
	}
	ResolvedSession::NotFound(session_arg.to_string())
}

enum ResolvedSession {
	Path(String),
	Local(String),
	Global { path: String, cwd: String },
	NotFound(String),
}

fn prompt_confirm(message: &str) -> bool {
	print!("{message} [y/N] ");
	use std::io::Write;
	let _ = std::io::stdout().flush();
	let mut answer = String::new();
	if std::io::stdin().read_line(&mut answer).is_err() {
		return false;
	}
	let answer = answer.trim().to_lowercase();
	answer == "y" || answer == "yes"
}

fn open_session_or_exit(path: &str, session_dir: Option<&str>) -> Result<SessionManager, i32> {
	match SessionManager::open_with(path, session_dir, None) {
		Ok(manager) => Ok(manager),
		Err(error) => {
			eprintln!("Error: {error}");
			Err(1)
		}
	}
}

fn fork_session_or_exit(
	source_path: &str,
	cwd: &str,
	session_dir: Option<&str>,
	session_id: Option<String>,
) -> Result<SessionManager, i32> {
	let options = NewSessionOptions {
		id: session_id,
		parent_session: None,
	};
	match SessionManager::fork_from(source_path, cwd, session_dir, &options) {
		Ok(manager) => Ok(manager),
		Err(error) => {
			eprintln!("Error: {error}");
			Err(1)
		}
	}
}

fn validate_fork_flags(parsed: &Args) -> Result<(), i32> {
	if parsed.fork.is_none() {
		return Ok(());
	}
	let mut conflicting = Vec::new();
	if parsed.session.is_some() {
		conflicting.push("--session");
	}
	if parsed.continue_session == Some(true) {
		conflicting.push("--continue");
	}
	if parsed.resume == Some(true) {
		conflicting.push("--resume");
	}
	if parsed.no_session == Some(true) {
		conflicting.push("--no-session");
	}
	if !conflicting.is_empty() {
		eprintln!("Error: --fork cannot be combined with {}", conflicting.join(", "));
		return Err(1);
	}
	Ok(())
}

fn validate_session_id_flags(parsed: &Args) -> Result<(), i32> {
	let Some(session_id) = parsed.session_id.as_deref() else {
		return Ok(());
	};
	let mut conflicting = Vec::new();
	if parsed.session.is_some() {
		conflicting.push("--session");
	}
	if parsed.continue_session == Some(true) {
		conflicting.push("--continue");
	}
	if parsed.resume == Some(true) {
		conflicting.push("--resume");
	}
	if !conflicting.is_empty() {
		eprintln!("Error: --session-id cannot be combined with {}", conflicting.join(", "));
		return Err(1);
	}
	if let Err(error) = assert_valid_session_id(session_id) {
		eprintln!("Error: {error}");
		return Err(1);
	}
	Ok(())
}

async fn create_session_manager(
	parsed: &Args,
	cwd: &str,
	session_dir: Option<&str>,
	settings_manager: &Arc<Mutex<SettingsManager>>,
) -> Result<Option<SessionManager>, i32> {
	if parsed.no_session == Some(true) || parsed.help == Some(true) || parsed.list_models.is_some() {
		let mut manager = match SessionManager::in_memory(cwd) {
			Ok(manager) => manager,
			Err(error) => {
				eprintln!("Error: {error}");
				return Err(1);
			}
		};
		if let Some(id) = &parsed.session_id
			&& let Err(error) = manager.new_session(&NewSessionOptions {
				id: Some(id.clone()),
				parent_session: None,
			}) {
			eprintln!("Error: {error}");
			return Err(1);
		}
		return Ok(Some(manager));
	}
	if let Some(fork_arg) = &parsed.fork {
		if let Some(session_id) = &parsed.session_id
			&& SessionManager::find_by_id(cwd, session_id, session_dir).is_some()
		{
			eprintln!("Session already exists with id '{session_id}'");
			return Err(1);
		}
		let resolved = resolve_session_path(fork_arg, cwd, session_dir).await;
		match resolved {
			ResolvedSession::Path(path) | ResolvedSession::Local(path) | ResolvedSession::Global { path, .. } => {
				return fork_session_or_exit(&path, cwd, session_dir, parsed.session_id.clone()).map(Some);
			}
			ResolvedSession::NotFound(arg) => {
				eprintln!("No session found matching '{arg}'");
				return Err(1);
			}
		}
	}
	if let Some(session_arg) = &parsed.session {
		match resolve_session_path(session_arg, cwd, session_dir).await {
			ResolvedSession::Path(path) | ResolvedSession::Local(path) => {
				return open_session_or_exit(&path, session_dir).map(Some);
			}
			ResolvedSession::Global { path, cwd: other_cwd } => {
				println!("Session found in different project: {other_cwd}");
				if !prompt_confirm("Fork this session into current directory?") {
					println!("Aborted.");
					return Ok(None);
				}
				return fork_session_or_exit(&path, cwd, session_dir, None).map(Some);
			}
			ResolvedSession::NotFound(arg) => {
				eprintln!("No session found matching '{arg}'");
				return Err(1);
			}
		}
	}
	if parsed.resume == Some(true) {
		let selected = select_session(
			current_sessions_loader(cwd.to_string(), session_dir.map(str::to_string)),
			all_sessions_loader(session_dir.map(str::to_string)),
			settings_manager,
		)
		.await;
		stop_theme_watcher();
		let Some(path) = selected else {
			println!("No session selected");
			return Ok(None);
		};
		return open_session_or_exit(&path, session_dir).map(Some);
	}
	if parsed.continue_session == Some(true) {
		return match SessionManager::continue_recent(cwd, session_dir) {
			Ok(manager) => Ok(Some(manager)),
			Err(error) => {
				eprintln!("Error: {error}");
				Err(1)
			}
		};
	}
	if let Some(session_id) = &parsed.session_id {
		if let Some(path) = SessionManager::find_by_id(cwd, session_id, session_dir) {
			return open_session_or_exit(&path, session_dir).map(Some);
		}
		eprintln!("Warning: No project session found with id '{session_id}'; creating a new session with that id.");
		let options = NewSessionOptions {
			id: Some(session_id.clone()),
			parent_session: None,
		};
		return match SessionManager::create_with(cwd, session_dir, Some(&options)) {
			Ok(manager) => Ok(Some(manager)),
			Err(error) => {
				eprintln!("Error: {error}");
				Err(1)
			}
		};
	}
	SessionManager::create_with(cwd, session_dir, None)
		.map(Some)
		.map_err(|error| {
			eprintln!("Error: {error}");
			1
		})
}

struct SessionOptionBuild {
	options: crate::core::sdk::CreateAgentSessionOptions,
	cli_thinking_from_model: bool,
	diagnostics: Vec<RuntimeDiagnostic>,
}

fn build_session_options(
	parsed: &Args,
	scoped_models: &[ResolverScopedModel],
	has_existing_session: bool,
	model_runtime: &ModelRuntime,
	settings_manager: &SettingsManager,
) -> SessionOptionBuild {
	let mut options = crate::core::sdk::CreateAgentSessionOptions::default();
	let mut diagnostics = Vec::new();
	let mut cli_thinking_from_model = false;
	if parsed.provider.is_some() && parsed.model.is_none() {
		diagnostics.push(error_diagnostic(format!(
			"--provider requires --model (for example: --provider {} --model <pattern>)",
			parsed.provider.as_deref().unwrap_or("")
		)));
	}
	if let Some(cli_model) = parsed.model.as_deref() {
		let resolved = resolve_cli_model(&ResolveCliModelOptions {
			cli_provider: parsed.provider.as_deref(),
			cli_model: Some(cli_model),
			cli_thinking: parsed.thinking,
			inline_api_key: parsed.api_key.is_some(),
			model_runtime,
		});
		if let Some(warning) = resolved.warning {
			diagnostics.push(warning_diagnostic(warning));
		}
		if let Some(error) = resolved.error {
			diagnostics.push(error_diagnostic(error));
		}
		if let Some(model) = resolved.model {
			options.model = Some(model);
			if parsed.thinking.is_none()
				&& let Some(thinking) = resolved.thinking_level
			{
				options.thinking_level = Some(thinking);
				cli_thinking_from_model = true;
			}
		}
	}
	if options.model.is_none() && !scoped_models.is_empty() && !has_existing_session {
		let saved_provider = settings_manager.get_default_provider();
		let saved_model_id = settings_manager.get_default_model();
		let saved_model = match (saved_provider.as_deref(), saved_model_id.as_deref()) {
			(Some(provider), Some(id)) => model_runtime.get_model(provider, id),
			_ => None,
		};
		let saved_in_scope = saved_model.as_ref().and_then(|saved_model| {
			scoped_models
				.iter()
				.find(|scoped| models_are_equal(Some(&scoped.model), Some(saved_model)))
		});
		if let Some(saved_in_scope) = saved_in_scope {
			options.model = Some(saved_in_scope.model.clone());
			if parsed.thinking.is_none()
				&& let Some(thinking) = saved_in_scope.thinking_level
			{
				options.thinking_level = Some(thinking);
			}
		} else if let Some(first) = scoped_models.first() {
			options.model = Some(first.model.clone());
			if parsed.thinking.is_none()
				&& let Some(thinking) = first.thinking_level
			{
				options.thinking_level = Some(thinking);
			}
		}
	}
	if let Some(thinking) = parsed.thinking {
		options.thinking_level = Some(thinking);
	}
	if !scoped_models.is_empty() {
		options.scoped_models = Some(
			scoped_models
				.iter()
				.map(|scoped| ScopedModel {
					model: scoped.model.clone(),
					thinking_level: scoped.thinking_level,
				})
				.collect(),
		);
	}
	if parsed.no_tools == Some(true) {
		options.no_tools = Some(crate::core::sdk::NoToolsMode::All);
	} else if parsed.no_builtin_tools == Some(true) {
		options.no_tools = Some(crate::core::sdk::NoToolsMode::Builtin);
	}
	if let Some(tools) = &parsed.tools {
		options.tools = Some(tools.clone());
	}
	if let Some(exclude_tools) = &parsed.exclude_tools {
		options.exclude_tools = Some(exclude_tools.clone());
	}
	SessionOptionBuild {
		options,
		cli_thinking_from_model,
		diagnostics,
	}
}

fn resolve_cli_paths(cwd: &str, paths: Option<&Vec<String>>) -> Vec<String> {
	paths
		.map(|paths| {
			paths
				.iter()
				.map(|value| {
					if is_local_path(value) {
						resolve_path(value, cwd, &PathInputOptions::default())
					} else {
						value.clone()
					}
				})
				.collect()
		})
		.unwrap_or_default()
}

#[derive(Clone)]
struct RuntimeFactoryContext {
	parsed: Args,
	app_mode: AppMode,
	trust_prompt_mode: AppMode,
	startup_settings_manager: Arc<Mutex<SettingsManager>>,
	startup_settings_diagnostics: Vec<RuntimeDiagnostic>,
	trust_store: Arc<ProjectTrustStore>,
	project_trust_by_cwd: Arc<Mutex<HashMap<String, bool>>>,
	resolved_skill_paths: Vec<String>,
	resolved_prompt_template_paths: Vec<String>,
	resolved_theme_paths: Vec<String>,
}

enum PreparedRuntime {
	Metadata(i32),
	Session(Box<PreparedSessionRuntime>),
}

struct PreparedSessionRuntime {
	services: crate::core::agent_session_services::AgentSessionServices,
	diagnostics: Vec<RuntimeDiagnostic>,
	options: crate::core::sdk::CreateAgentSessionOptions,
	cli_thinking_from_model: bool,
	session_manager: SessionManager,
}

impl RuntimeFactoryContext {
	async fn resolve_project_trust(&self, options: &CreateAgentSessionRuntimeFactoryOptions) -> bool {
		let cwd = options.cwd.clone();
		let cached = self
			.project_trust_by_cwd
			.lock()
			.unwrap_or_else(|poisoned| poisoned.into_inner())
			.get(&cwd)
			.copied();
		let has_resources = has_trust_requiring_project_resources(&cwd);
		let should_resolve = self.parsed.project_trust_override.is_none() && cached.is_none() && has_resources;
		if should_resolve {
			let is_initial = options.session_start_event.is_none();
			let mode = if is_initial {
				self.trust_prompt_mode
			} else {
				self.app_mode
			};
			let has_ui = is_initial && self.trust_prompt_mode == AppMode::Interactive;
			let default_trust = self
				.startup_settings_manager
				.lock()
				.unwrap_or_else(|poisoned| poisoned.into_inner())
				.get_default_project_trust();
			let extension_decision = {
				let global_entries = {
					let manager = self
						.startup_settings_manager
						.lock()
						.unwrap_or_else(|poisoned| poisoned.into_inner());
					manager
						.get_global_settings()
						.get("extensions")
						.and_then(serde_json::Value::as_array)
						.map(|items| {
							items
								.iter()
								.filter_map(serde_json::Value::as_str)
								.map(str::to_string)
								.collect()
						})
						.unwrap_or_default()
				};
				let extension_paths = self
					.parsed
					.extensions
					.clone()
					.unwrap_or_default()
					.into_iter()
					.map(|path| {
						crate::utils::paths::resolve_path(
							&path,
							&cwd,
							&crate::utils::paths::PathInputOptions::default(),
						)
					})
					.collect();
				let pretrust =
					crate::core::extensions::load_extensions(crate::core::extensions::ExtensionLoadOptions {
						cwd: cwd.clone(),
						agent_dir: options.agent_dir.clone(),
						extension_paths,
						no_extensions: self.parsed.no_extensions.unwrap_or(false),
						project_trusted: false,
						global_extension_entries: global_entries,
						project_extension_entries: Vec::new(),
					});
				if let Some(runner) = pretrust.runner()
					&& runner.has_handlers("project_trust")
				{
					let context = create_project_trust_context(CreateProjectTrustContextOptions {
						cwd: cwd.clone(),
						mode,
						settings_manager: Arc::clone(&self.startup_settings_manager),
						has_ui,
					});
					let handle = tokio::runtime::Handle::current();
					runner.set_ui_host(Some(Arc::new(ExtensionProjectTrustUiHost::new(context, handle))));
					let mode_str = match mode {
						AppMode::Interactive => "tui",
						AppMode::Print => "print",
						AppMode::Json => "json",
						AppMode::Rpc => "rpc",
					};
					let outcome = runner.emit_project_trust(&cwd, mode_str, has_ui).await;
					for error in outcome.errors {
						eprintln!("Warning: {error}");
					}
					if let Some(trusted) = outcome.trusted {
						if outcome.remember == Some(true) {
							let _ = self.trust_store.set(&cwd, Some(trusted));
						}
						Some(trusted)
					} else {
						None
					}
				} else {
					None
				}
			};
			let trusted = if let Some(trusted) = extension_decision {
				trusted
			} else if has_ui {
				let project_trust_context = create_project_trust_context(CreateProjectTrustContextOptions {
					cwd: cwd.clone(),
					mode,
					settings_manager: Arc::clone(&self.startup_settings_manager),
					has_ui: true,
				});
				let prompt = |title: &str, labels: &[String]| -> TrustPromptFuture<'_> {
					let context = project_trust_context.clone();
					let title = title.to_string();
					let labels = labels.to_vec();
					Box::pin(async move { context.select(&title, &labels, None).await })
				};
				resolve_project_trusted(ResolveProjectTrustedOptions {
					cwd: cwd.clone(),
					trust_store: self.trust_store.as_ref(),
					trust_override: self.parsed.project_trust_override,
					default_project_trust: Some(default_trust),
					has_ui: true,
					prompt: Some(&prompt),
					on_extension_error: None,
				})
				.await
			} else {
				resolve_project_trusted(ResolveProjectTrustedOptions {
					cwd: cwd.clone(),
					trust_store: self.trust_store.as_ref(),
					trust_override: self.parsed.project_trust_override,
					default_project_trust: Some(default_trust),
					has_ui: false,
					prompt: None,
					on_extension_error: None,
				})
				.await
			};
			self.project_trust_by_cwd
				.lock()
				.unwrap_or_else(|poisoned| poisoned.into_inner())
				.insert(cwd.clone(), trusted);
			trusted
		} else {
			cached
				.or(self.parsed.project_trust_override)
				.or_else(|| self.trust_store.get(&cwd).ok().flatten())
				.unwrap_or(!has_resources)
		}
	}

	async fn prepare(
		&self,
		options: CreateAgentSessionRuntimeFactoryOptions,
		metadata_mode: bool,
	) -> Result<PreparedRuntime, String> {
		let is_initial_runtime = options.session_start_event.is_none();
		let project_trusted = self.resolve_project_trust(&options).await;
		let runtime_settings = Arc::new(Mutex::new(SettingsManager::create(
			&options.cwd,
			&options.agent_dir,
			project_trusted,
		)));
		let mut loader_options = DefaultResourceLoaderOptions {
			additional_skill_paths: self.resolved_skill_paths.clone(),
			additional_prompt_template_paths: self.resolved_prompt_template_paths.clone(),
			additional_theme_paths: self.resolved_theme_paths.clone(),
			no_skills: self.parsed.no_skills.unwrap_or(false),
			no_prompt_templates: self.parsed.no_prompt_templates.unwrap_or(false),
			no_themes: self.parsed.no_themes.unwrap_or(false),
			no_context_files: self.parsed.no_context_files.unwrap_or(false),
			system_prompt: self.parsed.system_prompt.clone(),
			append_system_prompt: self.parsed.append_system_prompt.clone(),
			..Default::default()
		};
		loader_options.cwd = options.cwd.clone();
		loader_options.agent_dir = options.agent_dir.clone();
		loader_options.settings_manager = Some(Arc::clone(&runtime_settings));
		loader_options.extension_paths = self
			.parsed
			.extensions
			.clone()
			.unwrap_or_default()
			.into_iter()
			.map(|path| {
				crate::utils::paths::resolve_path(
					&path,
					&options.cwd,
					&crate::utils::paths::PathInputOptions::default(),
				)
			})
			.collect();
		loader_options.no_extensions = self.parsed.no_extensions.unwrap_or(false);
		let services = create_agent_session_services(CreateAgentSessionServicesOptions {
			cwd: options.cwd.clone(),
			agent_dir: Some(options.agent_dir.clone()),
			settings_manager: Some(Arc::clone(&runtime_settings)),
			model_runtime: None,
			model_runtime_signal: Some(timeout_token()),
			resource_loader_options: Some(loader_options),
			extension_flag_values: self
				.parsed
				.unknown_flags
				.iter()
				.map(|(name, value)| {
					let value = match value {
						crate::cli::args::UnknownFlagValue::Bool(flag) => Value::Bool(*flag),
						crate::cli::args::UnknownFlagValue::String(value) => Value::String(value.clone()),
					};
					(name.clone(), value)
				})
				.collect(),
		})
		.await;
		let settings_manager = Arc::clone(&services.settings_manager);
		let model_runtime = Arc::clone(&services.model_runtime);
		let mut diagnostics: Vec<RuntimeDiagnostic> = Vec::new();
		diagnostics.extend(services.diagnostics.clone());
		{
			let mut manager = settings_manager.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
			diagnostics.extend(collect_settings_diagnostics(&mut manager));
		}

		let model_patterns = self.parsed.models.clone().or_else(|| {
			settings_manager
				.lock()
				.unwrap_or_else(|poisoned| poisoned.into_inner())
				.get_enabled_models()
		});
		let (scoped_models, scope_result) = match model_patterns.as_deref().filter(|patterns| !patterns.is_empty()) {
			Some(patterns) => {
				let token = timeout_token();
				let result = resolve_model_scope_with_diagnostics(
					patterns,
					model_runtime.as_ref(),
					Some(rusty_ai::auth::types::AuthOperationOptions { cancel: Some(token) }),
				)
				.await;
				(result.scoped_models, Some(result.diagnostics))
			}
			None => (Vec::new(), None),
		};
		if let Some(scope_diagnostics) = scope_result {
			for diagnostic in scope_diagnostics {
				diagnostics.push(RuntimeDiagnostic {
					diagnostic_type: diagnostic.kind,
					message: diagnostic.message,
				});
			}
		}
		let has_existing_session = !options.session_manager.build_session_context().messages.is_empty();
		let session_build = {
			let settings = settings_manager.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
			build_session_options(
				&self.parsed,
				&scoped_models,
				has_existing_session,
				model_runtime.as_ref(),
				&settings,
			)
		};
		diagnostics.extend(session_build.diagnostics);
		if let Some(api_key) = &self.parsed.api_key {
			if let Some(model) = &session_build.options.model {
				model_runtime
					.set_runtime_api_key(&model.provider, api_key, None)
					.await?;
			} else {
				diagnostics.push(error_diagnostic(
					"--api-key requires a model to be specified via --model, --provider/--model, or --models",
				));
			}
		}
		if is_initial_runtime {
			let settings = settings_manager.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
			apply_terminal_capability_overrides(settings.get_terminal_capability_overrides());
			let proxy = settings
				.get_global_settings()
				.get("httpProxy")
				.and_then(Value::as_str)
				.map(str::to_string);
			apply_http_proxy_settings(proxy.as_deref());
			let _ = configure_http_dispatcher(
				settings
					.get_http_idle_timeout_ms()
					.unwrap_or(DEFAULT_HTTP_IDLE_TIMEOUT_MS),
			);
		}
		if metadata_mode {
			let combined = deduplicate_diagnostics(
				self.startup_settings_diagnostics
					.iter()
					.cloned()
					.chain(diagnostics)
					.collect(),
			);
			write_runtime_diagnostics(&combined);
			if self.parsed.help == Some(true) {
				let flags = services
					.extensions_result
					.runtime
					.as_ref()
					.map(|runner| runner.flags())
					.unwrap_or_default();
				print!("{}", crate::cli::args::help_text_with_extension_flags(&flags));
			} else if let Some(list) = &self.parsed.list_models {
				let pattern = match list {
					ListModels::All => None,
					ListModels::Search(pattern) => Some(pattern.as_str()),
				};
				let token = timeout_token();
				if let Err(error) = list_models(model_runtime.as_ref(), pattern, Some(token)).await {
					eprintln!("Error: {error}");
					return Ok(PreparedRuntime::Metadata(1));
				}
			}
			return Ok(PreparedRuntime::Metadata(0));
		}
		Ok(PreparedRuntime::Session(Box::new(PreparedSessionRuntime {
			services,
			diagnostics,
			options: session_build.options,
			cli_thinking_from_model: session_build.cli_thinking_from_model,
			session_manager: options.session_manager,
		})))
	}
}

async fn create_factory_runtime(
	context: &RuntimeFactoryContext,
	options: CreateAgentSessionRuntimeFactoryOptions,
) -> Result<CreateAgentSessionRuntimeResult, String> {
	let session_start_event = options.session_start_event.clone();
	let prepared = context.prepare(options, false).await?;
	let PreparedRuntime::Session(prepared) = prepared else {
		return Err("metadata mode reached session runtime creation".to_string());
	};
	let prepared = *prepared;
	let services = prepared.services.clone();
	let services_for_result = services.clone();
	let created = create_agent_session_from_services(CreateAgentSessionFromServicesOptions {
		services,
		session_manager: prepared.session_manager,
		model: prepared.options.model.clone(),
		thinking_level: prepared.options.thinking_level,
		scoped_models: prepared.options.scoped_models.clone(),
		tools: prepared.options.tools.clone(),
		exclude_tools: prepared.options.exclude_tools.clone(),
		no_tools: prepared.options.no_tools,
		custom_tools: prepared.options.custom_tools.clone(),
	})
	.await?;
	let cli_thinking_override = context.parsed.thinking.is_some() || prepared.cli_thinking_from_model;
	if created.session.model().is_some() && cli_thinking_override {
		created.session.set_thinking_level(
			created.session.thinking_level(),
			Some(ModelMutationOptions { persist: false }),
		);
	}
	let mut diagnostics = prepared.diagnostics;
	if let Some(message) = &created.model_fallback_message
		&& created.session.model().is_some()
	{
		diagnostics.push(warning_diagnostic(message.clone()));
	}
	if let Some(runner) = created.session.extension_runner() {
		if let Some(event) = session_start_event.clone()
			&& runner.has_handlers("session_start")
		{
			let _ = runner
				.emit_event(&serde_json::json!({
					"type": "session_start",
					"reason": event.reason,
					"previousSessionFile": event.previous_session_file,
				}))
				.await;
		}
		if runner.has_handlers("resources_discover") {
			let resources = runner.discover_resources(&created.session.cwd(), "startup").await;
			if !resources.is_empty() {
				let _ = created.session.apply_discovered_resources(resources);
			}
		}
	}
	Ok(CreateAgentSessionRuntimeResult {
		session: created.session,
		extensions_result: created.extensions_result,
		model_fallback_message: created.model_fallback_message,
		services: services_for_result,
		diagnostics,
	})
}

async fn read_piped_stdin() -> Option<String> {
	if std::io::stdin().is_terminal() {
		return None;
	}
	let mut content = String::new();
	if tokio::io::AsyncReadExt::read_to_string(&mut tokio::io::stdin(), &mut content)
		.await
		.is_err()
	{
		return None;
	}
	let trimmed = content.trim().to_string();
	(!trimmed.is_empty()).then_some(trimmed)
}

async fn prepare_initial_message(
	parsed: &mut Args,
	stdin_content: Option<String>,
) -> Result<InitialMessageResult, String> {
	if parsed.file_args.is_empty() {
		return Ok(build_initial_message_in_place(parsed, None, None, stdin_content));
	}
	let processed = process_file_arguments(
		&parsed.file_args,
		Some(&ProcessFileOptions {
			auto_resize_images: Some(false),
		}),
	)
	.await?;
	Ok(build_initial_message_in_place(
		parsed,
		Some(processed.text),
		Some(processed.images),
		stdin_content,
	))
}

/// Port of the reference `main()`: parse CLI arguments, set up runtime services, and run the
/// selected mode. Returns the process exit code.
pub async fn main(cli_args: Vec<String>, _options: Option<MainOptions>) -> i32 {
	reset_timings(TimingNamespace::Main);
	let agent_dir_arg = apply_agent_dir_arg(&cli_args);
	let args = match agent_dir_arg {
		AgentDirArg::Ok { args, .. } => args,
		AgentDirArg::Error { message } => {
			eprintln!("Error: {message}");
			return 1;
		}
	};
	let env: HashMap<String, String> = std::env::vars().collect();
	let mut env_for_resume = env;
	let program_resume_token = take_program_resume_token(&mut env_for_resume);
	if program_resume_token.is_some() {
		remove_env_var(PROGRAM_RESUME_TOKEN_ENV);
	}
	set_theme_json_validator(validate_theme_json);
	let offline_mode =
		args.iter().any(|arg| arg == "--offline") || is_truthy_env_flag(std::env::var("RUSTY_OFFLINE").ok());
	if offline_mode {
		set_env_var("RUSTY_OFFLINE", "1");
		set_env_var("RUSTY_SKIP_VERSION_CHECK", "1");
	}

	let agent_dir = get_agent_dir();
	let _ = crate::docs_assets::seed_bundled_docs_and_examples();
	if let Some(code) = run_auth_command(&args, &agent_dir).await {
		return code;
	}

	if cfg!(windows) {
		crate::utils::windows_self_update::cleanup_windows_self_update_quarantine(&get_package_dir());
	}

	let cwd = match std::env::current_dir() {
		Ok(dir) => dir.to_string_lossy().into_owned(),
		Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
			eprintln!(
				"Error: The current working directory no longer exists. Change to an existing directory and try again."
			);
			return 1;
		}
		Err(error) => {
			eprintln!("Error: {error}");
			return 1;
		}
	};
	let bootstrap_settings = SettingsManager::create(&cwd, &agent_dir, false);
	let proxy = bootstrap_settings
		.get_global_settings()
		.get("httpProxy")
		.and_then(Value::as_str)
		.map(str::to_string);
	apply_http_proxy_settings(proxy.as_deref());
	let _ = configure_http_dispatcher(DEFAULT_HTTP_IDLE_TIMEOUT_MS);

	if let Some(code) = crate::cli::package_commands::handle_package_command(&args, &agent_dir, offline_mode).await {
		return code;
	}
	if let Some(code) = crate::cli::package_commands::handle_config_command(&args, &agent_dir, offline_mode).await {
		return code;
	}

	if args.first().map(String::as_str) == Some("mcp") {
		eprintln!("Error: MCP is not supported: Rusty has no built-in MCP extension.");
		return 1;
	}

	let mut parsed = parse_args(&args);
	if !parsed.diagnostics.is_empty() {
		let mut had_error = false;
		for diagnostic in &parsed.diagnostics {
			match diagnostic.kind {
				crate::cli::args::DiagnosticKind::Error => {
					had_error = true;
					eprintln!("Error: {}", diagnostic.message);
				}
				crate::cli::args::DiagnosticKind::Warning => eprintln!("Warning: {}", diagnostic.message),
			}
		}
		if had_error {
			return 1;
		}
	}
	time("parseArgs", TimingNamespace::Main);

	if parsed.version == Some(true) {
		println!("{VERSION}");
		return 0;
	}
	if let Some(export_arg) = &parsed.export {
		let output_path = parsed.messages.first().cloned();
		match export_from_file(
			export_arg,
			Some(ExportOptions {
				output_path,
				..Default::default()
			}),
		)
		.await
		{
			Ok(result) => {
				println!("Exported to: {result}");
				return 0;
			}
			Err(error) => {
				eprintln!("Error: {error}");
				return 1;
			}
		}
	}

	let mut app_mode = resolve_app_mode(&parsed, std::io::stdin().is_terminal(), std::io::stdout().is_terminal());
	let should_take_over_stdout = app_mode != AppMode::Interactive && !is_plain_runtime_metadata_command(&parsed);
	if should_take_over_stdout {
		take_over_stdout();
	}
	if parsed.mode == Some(Mode::Rpc) && !parsed.file_args.is_empty() {
		eprintln!("Error: @file arguments are not supported in RPC mode");
		return 1;
	}
	if let Err(code) = validate_fork_flags(&parsed) {
		return code;
	}
	if let Err(code) = validate_session_id_flags(&parsed) {
		return code;
	}

	let migrations = run_migrations(&cwd);
	time("runMigrations", TimingNamespace::Main);

	let startup_settings_manager = Arc::new(Mutex::new(SettingsManager::create(&cwd, &agent_dir, true)));
	let startup_settings_diagnostics = {
		let mut manager = startup_settings_manager
			.lock()
			.unwrap_or_else(|poisoned| poisoned.into_inner());
		collect_settings_diagnostics(&mut manager)
	};

	if app_mode == AppMode::Interactive
		&& parsed.help != Some(true)
		&& parsed.list_models.is_none()
		&& should_run_first_time_setup(None)
	{
		show_first_time_setup(&startup_settings_manager).await;
		time("firstTimeSetup", TimingNamespace::Main);
	}
	if app_mode == AppMode::Interactive
		&& let Some(theme) = &parsed.use_theme
	{
		let mut overrides = Map::new();
		overrides.insert("theme".to_string(), Value::String(theme.clone()));
		startup_settings_manager
			.lock()
			.unwrap_or_else(|poisoned| poisoned.into_inner())
			.apply_overrides(overrides);
	}

	let env_session_dir = std::env::var(ENV_SESSION_DIR).ok();
	let session_dir = parsed
		.session_dir
		.as_deref()
		.filter(|dir| !dir.is_empty())
		.map(|dir| normalize_path(dir, &PathInputOptions::default()))
		.or_else(|| {
			env_session_dir
				.as_deref()
				.filter(|value| !value.is_empty())
				.map(expand_tilde_path)
		})
		.or_else(|| {
			startup_settings_manager
				.lock()
				.unwrap_or_else(|poisoned| poisoned.into_inner())
				.get_session_dir()
		});

	let mut session_manager =
		match create_session_manager(&parsed, &cwd, session_dir.as_deref(), &startup_settings_manager).await {
			Ok(Some(manager)) => manager,
			Ok(None) => return 0,
			Err(code) => return code,
		};
	let missing_cwd_issue = get_missing_session_cwd_issue(&session_manager, &cwd);
	if let Some(issue) = missing_cwd_issue {
		if app_mode == AppMode::Interactive {
			let session_file = issue.session_file.clone().unwrap_or_default();
			let choice = show_startup_selector(
				&startup_settings_manager,
				&format_missing_session_cwd_prompt(&issue),
				get_missing_session_cwd_options(&issue),
				ProgramKind::Question,
			)
			.await;
			match choice {
				Some(Some(MissingSessionCwdChoice::Continue)) => {
					session_manager = match SessionManager::open_with(&session_file, session_dir.as_deref(), Some(&cwd))
					{
						Ok(manager) => manager,
						Err(error) => {
							eprintln!("Error: {error}");
							return 1;
						}
					};
				}
				Some(Some(MissingSessionCwdChoice::Fork)) => {
					session_manager = match fork_session_or_exit(&session_file, &cwd, session_dir.as_deref(), None) {
						Ok(manager) => manager,
						Err(code) => return code,
					};
				}
				_ => return 0,
			}
		} else {
			let error = MissingSessionCwdError { issue };
			eprintln!("{}", error);
			return 1;
		}
	}
	if let Some(name) = &parsed.name {
		let Some(name) = crate::cli::args::normalize_session_name(name) else {
			eprintln!("Error: --name requires a non-empty value");
			return 1;
		};
		if let Err(error) = session_manager.append_session_info(Some(&name)) {
			eprintln!("Error: {error}");
			return 1;
		}
	}
	time("createSessionManager", TimingNamespace::Main);

	let trust_store = Arc::new(ProjectTrustStore::new(&agent_dir));
	let session_cwd = session_manager.get_cwd().to_string();
	let auto_trust_on_reload_cwd =
		if parsed.project_trust_override.is_none() && !has_trust_requiring_project_resources(&session_cwd) {
			Some(session_cwd)
		} else {
			None
		};
	let trust_prompt_mode = if parsed.help == Some(true) || parsed.list_models.is_some() {
		AppMode::Print
	} else {
		app_mode
	};
	let resolved_skill_paths = resolve_cli_paths(&cwd, parsed.skills.as_ref());
	let resolved_prompt_template_paths = resolve_cli_paths(&cwd, parsed.prompt_templates.as_ref());
	let resolved_theme_paths = resolve_cli_paths(&cwd, parsed.themes.as_ref());
	let factory_context = RuntimeFactoryContext {
		parsed: parsed.clone(),
		app_mode,
		trust_prompt_mode,
		startup_settings_manager: Arc::clone(&startup_settings_manager),
		startup_settings_diagnostics: startup_settings_diagnostics.clone(),
		trust_store,
		project_trust_by_cwd: Arc::new(Mutex::new(HashMap::new())),
		resolved_skill_paths,
		resolved_prompt_template_paths,
		resolved_theme_paths,
	};

	if parsed.help == Some(true) || parsed.list_models.is_some() {
		let initial_cwd = session_manager.get_cwd().to_string();
		if let Err(error) = assert_session_cwd_exists(&session_manager, &cwd) {
			eprintln!("{}", error);
			return 1;
		}
		let options = CreateAgentSessionRuntimeFactoryOptions {
			cwd: initial_cwd,
			agent_dir: agent_dir.clone(),
			session_manager,
			session_start_event: None,
			project_trust_context: None,
		};
		return match factory_context.prepare(options, true).await {
			Ok(PreparedRuntime::Metadata(code)) => code,
			Ok(_) => 0,
			Err(error) => {
				eprintln!("Error: {error}");
				1
			}
		};
	}

	let context_for_factory = factory_context.clone();
	let create_runtime: CreateAgentSessionRuntimeFactory = Arc::new(move |options| {
		let context = context_for_factory.clone();
		async move { create_factory_runtime(&context, options).await }.boxed_local()
	});
	let runtime_options = CreateAgentSessionRuntimeFactoryOptions {
		cwd: session_manager.get_cwd().to_string(),
		agent_dir: agent_dir.clone(),
		session_manager,
		session_start_event: None,
		project_trust_context: None,
	};
	time("createRuntime", TimingNamespace::Main);
	let mut runtime = match create_agent_session_runtime(create_runtime, runtime_options).await {
		Ok(runtime) => runtime,
		Err(error) => {
			eprintln!("Error: {error}");
			return 1;
		}
	};
	time("createAgentSessionRuntime", TimingNamespace::Main);

	let services = runtime.services().clone();
	let session = runtime.session().clone();
	let model_fallback_message = runtime.model_fallback_message().map(str::to_string);
	let settings_manager = Arc::clone(&services.settings_manager);
	let has_runtime_errors = runtime
		.diagnostics()
		.iter()
		.any(|diagnostic| diagnostic.diagnostic_type == "error");
	let startup_diagnostics = deduplicate_diagnostics(
		startup_settings_diagnostics
			.into_iter()
			.chain(runtime.take_unreported_diagnostics())
			.collect(),
	);

	let mut stdin_content = None;
	if app_mode != AppMode::Rpc {
		stdin_content = read_piped_stdin().await;
		if stdin_content.is_some() && app_mode == AppMode::Interactive {
			app_mode = AppMode::Print;
		}
	}
	time("readPipedStdin", TimingNamespace::Main);

	let prepared_message = match prepare_initial_message(&mut parsed, stdin_content).await {
		Ok(result) => result,
		Err(error) => {
			eprintln!("Error: {error}");
			return 1;
		}
	};
	time("prepareInitialMessage", TimingNamespace::Main);

	{
		let manager = settings_manager.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
		init_theme(manager.get_theme().as_deref(), app_mode == AppMode::Interactive);
	}
	time("initTheme", TimingNamespace::Main);

	if app_mode != AppMode::Interactive || has_runtime_errors {
		write_runtime_diagnostics(&startup_diagnostics);
	}
	if has_runtime_errors {
		return 1;
	}
	time("createAgentSession", TimingNamespace::Main);

	if app_mode != AppMode::Interactive && session.model().is_none() {
		eprintln!(
			"{}",
			model_fallback_message
				.clone()
				.unwrap_or_else(format_no_models_available_message)
		);
		return 1;
	}

	let startup_benchmark = is_truthy_env_flag(std::env::var("RUSTY_STARTUP_BENCHMARK").ok());
	if startup_benchmark && app_mode != AppMode::Interactive {
		eprintln!("Error: RUSTY_STARTUP_BENCHMARK only supports interactive mode");
		return 1;
	}

	if !offline_mode && app_mode == AppMode::Rpc {
		let model_runtime = Arc::clone(&services.model_runtime);
		tokio::spawn(async move {
			let token = timeout_token();
			let _ = model_runtime
				.refresh(ModelsRefreshOptions {
					allow_network: None,
					providers: None,
					force: None,
					cancel: Some(token),
				})
				.await;
		});
	}

	if app_mode == AppMode::Rpc {
		print_timings();
		let local = tokio::task::LocalSet::new();
		return local.run_until(run_rpc_mode(runtime)).await;
	}
	if app_mode == AppMode::Interactive {
		let options = InteractiveModeOptions {
			migrated_providers: migrations.migrated_auth_providers.clone(),
			startup_diagnostics,
			model_fallback_message: if session.model().is_some() {
				None
			} else {
				model_fallback_message.clone()
			},
			auto_trust_on_reload_cwd,
			initial_message: prepared_message.initial_message,
			initial_images: prepared_message.initial_images.unwrap_or_default(),
			initial_messages: parsed.messages.clone(),
			verbose: parsed.verbose.unwrap_or(false),
			tui_mode: parsed.tui_mode,
			initial_theme_setting: parsed.use_theme.clone(),
			terminal: None,
			program_resume_token,
			program_resume_flags: parsed.resume_flags.clone(),
		};
		let mut interactive_mode = InteractiveMode::new(runtime, options);
		if startup_benchmark {
			if let Err(error) = interactive_mode.init().await {
				eprintln!("Error: {error}");
				return 1;
			}
			time("interactiveMode.init", TimingNamespace::Main);
			tokio::time::sleep(Duration::from_millis(150)).await;
			interactive_mode.stop(None);
			stop_theme_watcher();
			print_timings();
			return 0;
		}
		print_timings();
		if let Err(error) = interactive_mode.run().await {
			eprintln!("Error: {error}");
			return 1;
		}
		return 0;
	}

	print_timings();
	let exit_code = run_print_mode(
		&mut runtime,
		PrintModeOptions {
			mode: to_print_output_mode(app_mode),
			messages: parsed.messages.clone(),
			initial_message: prepared_message.initial_message,
			initial_images: prepared_message.initial_images.unwrap_or_default(),
		},
	)
	.await;
	stop_theme_watcher();
	restore_stdout();
	if exit_code != 0 { exit_code } else { 0 }
}
