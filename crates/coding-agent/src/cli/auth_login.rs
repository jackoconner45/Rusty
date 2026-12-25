//! Port of `packages/coding-agent/src/cli/auth-login.ts`.
//!
//! Radius MCP server configuration is intentionally omitted: MCP is out of scope for Rusty.

use std::sync::{Arc, Mutex};
use std::time::Duration;

use async_trait::async_trait;
use rusty_ai::auth::types::{AuthInfoLink, AuthSelectOption, ProviderAuth};
use rusty_ai::auth::{AuthEvent, AuthInteraction, AuthPrompt, AuthType, LoginOptions};
use rusty_ai::models::{ModelsRefreshOptions, Provider};
use rusty_tui::utils::replace_control_characters;
use tokio_util::sync::CancellationToken;

use crate::cli::auth_terminal::LoginTerminal;
use crate::config::{APP_NAME, get_auth_path};
use crate::core::model_runtime::ModelRuntime;
use crate::utils::web_url::{display_url, web_url};

pub struct AuthLoginOptions<'a> {
	pub model_runtime: &'a ModelRuntime,
	pub terminal: &'a dyn LoginTerminal,
	pub agent_dir: String,
	pub cwd: String,
	pub get_device_id: Arc<dyn Fn() -> String + Send + Sync>,
	pub signal: CancellationToken,
}

#[derive(Debug)]
struct LoginRequest {
	provider_ref: String,
	api_key: bool,
	browser: bool,
}

fn auth_login_usage() -> String {
	format!("{APP_NAME} auth login <provider> [--api-key] [--no-browser]")
}

fn parse_login_request(args: &[String]) -> Result<LoginRequest, String> {
	let usage = format!("Usage: {}", auth_login_usage());
	let mut request = LoginRequest {
		provider_ref: String::new(),
		api_key: false,
		browser: true,
	};
	for arg in args {
		if arg == "--api-key" {
			request.api_key = true;
		} else if arg == "--no-browser" {
			request.browser = false;
		} else if arg.starts_with('-') || !request.provider_ref.is_empty() {
			return Err(usage);
		} else {
			request.provider_ref = arg.clone();
		}
	}
	if request.provider_ref.is_empty() {
		return Err(usage);
	}
	if request.api_key && !request.browser {
		return Err("--no-browser only applies to account sign-in; omit it with --api-key.".to_string());
	}
	Ok(request)
}

fn select_auth_type(provider_name: &str, auth: &ProviderAuth, api_key: bool) -> Result<AuthType, String> {
	let has_api_key_login = auth.api_key.as_ref().is_some_and(|api_key| api_key.has_login());
	if !api_key && auth.oauth.is_some() {
		return Ok(AuthType::OAuth);
	}
	if has_api_key_login {
		return Ok(AuthType::ApiKey);
	}
	if api_key && auth.oauth.is_some() {
		return Err(format!(
			"{provider_name} has no API key login. Omit --api-key to sign in.",
		));
	}
	let method = auth
		.api_key
		.as_ref()
		.map(|api_key| api_key.name())
		.unwrap_or("ambient credentials");
	Err(format!("{provider_name} is configured outside {APP_NAME} ({method})."))
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum MethodChoice {
	Ask,
	Browser,
	Other,
}

struct LoginInteraction<'a> {
	provider_id: String,
	method_choice: MethodChoice,
	request_browser: bool,
	terminal: &'a dyn LoginTerminal,
	signal: CancellationToken,
	skipped_methods: Mutex<Vec<String>>,
}

impl<'a> LoginInteraction<'a> {
	fn prompt_message(message: &str, placeholder: Option<&str>) -> String {
		match placeholder.filter(|value| !value.is_empty()) {
			Some(placeholder) => format!("{message} ({placeholder}): "),
			None => format!("{message}: "),
		}
	}

	fn combined_signal(&self, prompt_signal: Option<CancellationToken>) -> CancellationToken {
		let Some(prompt_signal) = prompt_signal else {
			return self.signal.clone();
		};
		if self.signal.is_cancelled() || prompt_signal.is_cancelled() {
			let token = CancellationToken::new();
			token.cancel();
			return token;
		}
		let combined = CancellationToken::new();
		let output = combined.clone();
		let main = self.signal.clone();
		tokio::spawn(async move {
			tokio::select! {
				() = main.cancelled() => output.cancel(),
				() = prompt_signal.cancelled() => output.cancel(),
			}
		});
		combined
	}

	async fn select_method(
		&self,
		message: &str,
		options: &[AuthSelectOption],
		signal: CancellationToken,
	) -> Result<String, String> {
		let Some(first) = options.first() else {
			return self.select_in_terminal(message, options, signal).await;
		};
		if self.method_choice == MethodChoice::Ask {
			return self.select_in_terminal(message, options, signal).await;
		}
		let others = &options[1..];
		if self.method_choice == MethodChoice::Browser {
			if let Ok(mut skipped) = self.skipped_methods.lock() {
				*skipped = others.iter().map(|option| option.label.clone()).collect();
			}
			return Ok(first.id.clone());
		}
		let Some(only_other) = others.first() else {
			return Ok(first.id.clone());
		};
		if others.len() > 1 {
			return self.select_in_terminal(message, others, signal).await;
		}
		self.terminal.write(&format!("{message} {}", only_other.label));
		Ok(only_other.id.clone())
	}

	async fn select_in_terminal(
		&self,
		message: &str,
		options: &[AuthSelectOption],
		signal: CancellationToken,
	) -> Result<String, String> {
		self.terminal.write(message);
		for (index, option) in options.iter().enumerate() {
			let suffix = option
				.description
				.as_ref()
				.filter(|description| !description.is_empty())
				.map(|description| format!(" - {description}"))
				.unwrap_or_default();
			self.terminal
				.write(&format!("  {}. {}{suffix}", index + 1, option.label));
		}
		loop {
			let answer = self
				.terminal
				.question(&format!("Select 1-{}: ", options.len()), &signal)
				.await?
				.trim()
				.to_string();
			let valid_number = !answer.is_empty() && answer.chars().all(|ch| ch.is_ascii_digit());
			if valid_number
				&& let Ok(index) = answer.parse::<usize>()
				&& index >= 1
				&& index <= options.len()
			{
				return Ok(options[index - 1].id.clone());
			}
			self.terminal
				.write(&format!("Enter a number from 1 to {}.", options.len()));
		}
	}
}

#[async_trait]
impl AuthInteraction for LoginInteraction<'_> {
	fn signal(&self) -> CancellationToken {
		self.signal.clone()
	}

	async fn prompt(&self, prompt: AuthPrompt) -> Result<String, String> {
		match prompt {
			AuthPrompt::Select {
				message,
				options,
				signal,
				..
			} => {
				let prompt_signal = self.combined_signal(signal);
				self.select_method(&message, &options, prompt_signal).await
			}
			AuthPrompt::Secret {
				message,
				placeholder,
				signal,
			} => {
				let prompt_signal = self.combined_signal(signal);
				let text = Self::prompt_message(&message, placeholder.as_deref());
				self.terminal.secret(&text, &prompt_signal).await
			}
			AuthPrompt::Text {
				message,
				placeholder,
				signal,
			} => {
				let prompt_signal = self.combined_signal(signal);
				let text = Self::prompt_message(&message, placeholder.as_deref());
				self.terminal.question(&text, &prompt_signal).await
			}
			AuthPrompt::ManualCode {
				message,
				placeholder,
				signal,
			} => {
				let prompt_signal = self.combined_signal(signal);
				let text = Self::prompt_message(&message, Some(&placeholder));
				self.terminal.question(&text, &prompt_signal).await
			}
		}
	}

	fn notify(&self, event: AuthEvent) {
		match event {
			AuthEvent::AuthUrl { url, instructions } => {
				self.terminal
					.write(&format!("Open this URL to sign in:\n  {}", display_url(&url)));
				if let Some(instructions) = instructions.filter(|value| !value.is_empty()) {
					self.terminal.write(&instructions);
				}
				if let Some(target) = web_url(&url)
					&& self.request_browser
				{
					self.terminal.open_url(&target);
				}
				let rerun = format!("\"{APP_NAME} auth login {} --no-browser\"", self.provider_id);
				let skipped = self
					.skipped_methods
					.lock()
					.map(|methods| methods.clone())
					.unwrap_or_default();
				match skipped.as_slice() {
					[] => {}
					[only_method] => {
						self.terminal
							.write(&format!("To use \"{only_method}\" instead, run {rerun}"));
					}
					methods => {
						let labels = methods
							.iter()
							.map(|label| format!("\"{label}\""))
							.collect::<Vec<_>>()
							.join(", ");
						self.terminal
							.write(&format!("Other sign-in methods: {labels}. Run {rerun} to choose one."));
					}
				}
			}
			AuthEvent::DeviceCode {
				user_code,
				verification_uri,
				open_browser_on_confirm,
				..
			} => {
				self.terminal.write(&format!(
					"Open {} and enter code: {user_code}",
					display_url(&verification_uri)
				));
				if let Some(target) = web_url(&verification_uri)
					&& self.request_browser
					&& open_browser_on_confirm != Some(false)
				{
					self.terminal.open_url(&target);
				}
				self.terminal.write("Waiting for authentication...");
			}
			AuthEvent::Info { message, links } => {
				self.terminal.write(&message);
				for AuthInfoLink { url, label } in links {
					let prefix = label.map(|label| format!("{label}: ")).unwrap_or_default();
					self.terminal.write(&format!("  {prefix}{}", display_url(&url)));
				}
			}
			AuthEvent::Progress { message } => {
				self.terminal.write(&message);
			}
		}
	}
}

fn create_login_interaction<'a>(
	provider_id: String,
	auth_type: AuthType,
	request: &LoginRequest,
	terminal: &'a dyn LoginTerminal,
	signal: CancellationToken,
) -> LoginInteraction<'a> {
	let method_choice = if auth_type == AuthType::ApiKey {
		MethodChoice::Ask
	} else if request.browser {
		MethodChoice::Browser
	} else {
		MethodChoice::Other
	};
	LoginInteraction {
		provider_id,
		method_choice,
		request_browser: request.browser,
		terminal,
		signal,
		skipped_methods: Mutex::new(Vec::new()),
	}
}

async fn refresh_provider_catalog(
	provider: &Arc<dyn Provider>,
	model_runtime: &ModelRuntime,
	terminal: &dyn LoginTerminal,
	signal: &CancellationToken,
) {
	let timeout_token = signal.child_token();
	let timeout_handle = {
		let token = timeout_token.clone();
		tokio::spawn(async move {
			tokio::time::sleep(Duration::from_secs(15)).await;
			token.cancel();
		})
	};
	let result = model_runtime
		.refresh(ModelsRefreshOptions {
			allow_network: None,
			providers: Some(vec![provider.id().to_string()]),
			force: None,
			cancel: Some(timeout_token),
		})
		.await;
	timeout_handle.abort();
	if signal.is_cancelled() {
		terminal.write(&format!(
			"Skipped the {} model catalog refresh; {APP_NAME} refreshes it on next start.",
			provider.name()
		));
	} else if result.aborted {
		terminal.write(&format!(
			"The {} model catalog refresh timed out; {APP_NAME} refreshes it on next start.",
			provider.name()
		));
	} else if !result.errors.is_empty() {
		terminal.write(&format!(
			"The {} model catalog could not be refreshed; {APP_NAME} retries on next start.",
			provider.name()
		));
	}
}

/// Run `rusty auth login <provider>` in the terminal and return the process exit code.
pub async fn run_auth_login(args: &[String], options: AuthLoginOptions<'_>) -> i32 {
	let AuthLoginOptions {
		model_runtime,
		terminal,
		agent_dir: _,
		cwd: _,
		get_device_id,
		signal,
	} = options;
	let request = match parse_login_request(args) {
		Ok(request) => request,
		Err(message) => {
			terminal.error(&message);
			return 1;
		}
	};
	let normalized_ref = request.provider_ref.trim().to_lowercase();
	let provider = if normalized_ref.is_empty() {
		None
	} else {
		model_runtime.get_providers().into_iter().find(|provider| {
			provider.id().to_lowercase() == normalized_ref || provider.name().to_lowercase() == normalized_ref
		})
	};
	let Some(provider) = provider else {
		let mut login_providers: Vec<String> = model_runtime
			.get_providers()
			.into_iter()
			.filter(|candidate| {
				let auth = candidate.auth();
				auth.oauth.is_some() || auth.api_key.as_ref().is_some_and(|api_key| api_key.has_login())
			})
			.map(|candidate| candidate.id().to_string())
			.collect();
		login_providers.sort();
		terminal.error(&format!(
			"Unknown provider \"{}\".",
			replace_control_characters(&request.provider_ref)
		));
		terminal.error(&format!("Providers: {}", login_providers.join(", ")));
		return 1;
	};
	if !terminal.interactive() {
		terminal.error(&format!("\"{}\" requires an interactive terminal", auth_login_usage()));
		return 1;
	}
	let auth_type = match select_auth_type(provider.name(), provider.auth(), request.api_key) {
		Ok(auth_type) => auth_type,
		Err(message) => {
			terminal.error(&message);
			return 1;
		}
	};
	let signed_in_label = provider
		.auth()
		.oauth
		.as_ref()
		.and_then(|oauth| oauth.signed_in_label())
		.map(str::to_string)
		.unwrap_or_else(|| format!("Logged in to {}", provider.name()));
	let interaction =
		create_login_interaction(provider.id().to_string(), auth_type, &request, terminal, signal.clone());
	let login_result = model_runtime
		.login(
			provider.id(),
			auth_type,
			&interaction,
			Some(LoginOptions {
				device_id: Some(get_device_id),
				agent_name: None,
			}),
		)
		.await;
	if let Err(message) = login_result {
		if message.starts_with("Credential login committed for ") {
			terminal.error(&format!(
				"{signed_in_label}, but local model state could not be synchronized: {message}"
			));
		} else if signal.is_cancelled() || message == "Login cancelled" {
			terminal.error("Login cancelled.");
		} else {
			terminal.error(&format!("Failed to log in to {}: {message}", provider.name()));
		}
		return 1;
	}
	let saved = if auth_type == AuthType::OAuth {
		signed_in_label
	} else {
		format!("Saved API key for {}", provider.name())
	};
	terminal.write(&format!("{saved}. Credentials saved to {}", get_auth_path()));
	refresh_provider_catalog(&provider, model_runtime, terminal, &signal).await;
	0
}

#[cfg(test)]
mod tests {
	use super::*;
	use std::collections::VecDeque;
	use std::sync::Mutex;

	use crate::cli::auth_terminal::AuthOutput;
	use async_trait::async_trait;
	use rusty_ai::auth::types::{
		ApiKeyAuth, ApiKeyCredential, AuthResult, ModelAuth, OAuthAuth, OAuthCredential, ProviderAuth,
	};
	use rusty_ai::auth::{AuthContext, AuthError};

	#[test]
	fn parses_login_request_flags_and_errors() {
		let args = |values: &[&str]| values.iter().map(|value| value.to_string()).collect::<Vec<_>>();
		let request = parse_login_request(&args(&["anthropic"])).unwrap();
		assert_eq!(request.provider_ref, "anthropic");
		assert!(!request.api_key);
		assert!(request.browser);
		let request = parse_login_request(&args(&["--api-key", "openai", "--api-key"])).unwrap();
		assert!(request.api_key && request.browser);
		let request = parse_login_request(&args(&["--no-browser", "x"])).unwrap();
		assert!(!request.browser && request.provider_ref == "x");
		assert!(
			parse_login_request(&args(&["--provider", "x"]))
				.unwrap_err()
				.contains("Usage:")
		);
		assert_eq!(
			parse_login_request(&args(&["--api-key", "--no-browser", "x"])).unwrap_err(),
			"--no-browser only applies to account sign-in; omit it with --api-key."
		);
		assert!(parse_login_request(&args(&["x", "y"])).is_err());
	}

	#[test]
	fn prompt_message_appends_placeholder_only_when_present() {
		assert_eq!(LoginInteraction::prompt_message("Code", None), "Code: ");
		assert_eq!(LoginInteraction::prompt_message("Code", Some("")), "Code: ");
		assert_eq!(LoginInteraction::prompt_message("Code", Some("123")), "Code (123): ");
	}

	struct ScriptedTerminal {
		interactive: bool,
		lines: Mutex<Vec<String>>,
		errors: Mutex<Vec<String>>,
		questions: Mutex<Vec<String>>,
		opened: Mutex<Vec<String>>,
		answers: Mutex<VecDeque<String>>,
	}

	impl ScriptedTerminal {
		fn new(answers: &[&str], interactive: bool) -> Self {
			Self {
				interactive,
				lines: Mutex::new(Vec::new()),
				errors: Mutex::new(Vec::new()),
				questions: Mutex::new(Vec::new()),
				opened: Mutex::new(Vec::new()),
				answers: Mutex::new(answers.iter().map(|answer| (*answer).to_string()).collect()),
			}
		}

		fn lines(&self) -> Vec<String> {
			self.lines.lock().unwrap().clone()
		}

		fn questions(&self) -> Vec<String> {
			self.questions.lock().unwrap().clone()
		}

		fn opened(&self) -> Vec<String> {
			self.opened.lock().unwrap().clone()
		}

		async fn answer(&self, message: &str, signal: &CancellationToken) -> Result<String, String> {
			self.questions.lock().unwrap().push(message.to_string());
			if signal.is_cancelled() {
				return Err("Login cancelled".to_string());
			}
			self.answers
				.lock()
				.unwrap()
				.pop_front()
				.ok_or_else(|| format!("Unexpected prompt: {message}"))
		}
	}

	impl AuthOutput for ScriptedTerminal {
		fn write(&self, line: &str) {
			self.lines.lock().unwrap().push(line.to_string());
		}

		fn error(&self, line: &str) {
			self.errors.lock().unwrap().push(line.to_string());
		}
	}

	#[async_trait]
	impl LoginTerminal for ScriptedTerminal {
		fn interactive(&self) -> bool {
			self.interactive
		}

		async fn question(&self, message: &str, signal: &CancellationToken) -> Result<String, String> {
			self.answer(message, signal).await
		}

		async fn secret(&self, message: &str, signal: &CancellationToken) -> Result<String, String> {
			self.answer(message, signal).await
		}

		fn open_url(&self, url: &str) {
			self.opened.lock().unwrap().push(url.to_string());
		}
	}

	fn request(api_key: bool, browser: bool) -> LoginRequest {
		LoginRequest {
			provider_ref: "login-test".into(),
			api_key,
			browser,
		}
	}

	fn select_options() -> Vec<AuthSelectOption> {
		vec![
			AuthSelectOption {
				id: "browser".into(),
				label: "Sign in with browser".into(),
				description: None,
			},
			AuthSelectOption {
				id: "device".into(),
				label: "Sign in with device code".into(),
				description: None,
			},
		]
	}

	#[tokio::test]
	async fn browser_sign_in_skips_method_choice_and_reports_other_methods() {
		let terminal = ScriptedTerminal::new(&["the-code"], true);
		let interaction = create_login_interaction(
			"login-test".into(),
			AuthType::OAuth,
			&request(false, true),
			&terminal,
			CancellationToken::new(),
		);
		let method = interaction
			.prompt(AuthPrompt::Select {
				message: "Sign in to Login Test:".into(),
				options: select_options(),
				default: None,
				signal: None,
			})
			.await
			.unwrap();
		assert_eq!(method, "browser");
		interaction.notify(AuthEvent::AuthUrl {
			url: "https://example.test/authorize".into(),
			instructions: Some("Finish in the browser".into()),
		});
		assert_eq!(
			terminal.lines(),
			vec![
				"Open this URL to sign in:\n  https://example.test/authorize",
				"Finish in the browser",
				"To use \"Sign in with device code\" instead, run \"rusty auth login login-test --no-browser\"",
			]
		);
		assert_eq!(terminal.opened(), vec!["https://example.test/authorize"]);
		let code = interaction
			.prompt(AuthPrompt::ManualCode {
				message: "Paste the code".into(),
				placeholder: "".into(),
				signal: None,
			})
			.await
			.unwrap();
		assert_eq!(code, "the-code");
		assert_eq!(terminal.questions(), vec!["Paste the code: "]);
	}

	#[tokio::test]
	async fn browser_sign_in_lists_several_other_methods() {
		let terminal = ScriptedTerminal::new(&[], true);
		let interaction = create_login_interaction(
			"login-test".into(),
			AuthType::OAuth,
			&request(false, true),
			&terminal,
			CancellationToken::new(),
		);
		let options = vec![
			AuthSelectOption {
				id: "browser".into(),
				label: "Browser".into(),
				description: None,
			},
			AuthSelectOption {
				id: "device".into(),
				label: "Device code".into(),
				description: None,
			},
			AuthSelectOption {
				id: "copy".into(),
				label: "Copy code".into(),
				description: None,
			},
		];
		interaction
			.prompt(AuthPrompt::Select {
				message: "Sign in to Login Test:".into(),
				options,
				default: None,
				signal: None,
			})
			.await
			.unwrap();
		interaction.notify(AuthEvent::AuthUrl {
			url: "https://example.test/authorize".into(),
			instructions: None,
		});
		assert!(terminal.lines().contains(
			&"Other sign-in methods: \"Device code\", \"Copy code\". Run \"rusty auth login login-test --no-browser\" to choose one."
				.to_string()
		));
	}

	#[tokio::test]
	async fn method_without_choice_offers_no_other_methods() {
		let terminal = ScriptedTerminal::new(&["the-code"], true);
		let interaction = create_login_interaction(
			"login-test".into(),
			AuthType::OAuth,
			&request(false, true),
			&terminal,
			CancellationToken::new(),
		);
		interaction.notify(AuthEvent::AuthUrl {
			url: "https://example.test/authorize".into(),
			instructions: None,
		});
		interaction
			.prompt(AuthPrompt::ManualCode {
				message: "Paste the code".into(),
				placeholder: "".into(),
				signal: None,
			})
			.await
			.unwrap();
		assert_eq!(terminal.opened(), vec!["https://example.test/authorize"]);
		assert!(!terminal.lines().iter().any(|line| line.contains("--no-browser")));
	}

	#[tokio::test]
	async fn no_browser_takes_the_only_other_method_and_opens_nothing() {
		let terminal = ScriptedTerminal::new(&[], true);
		let interaction = create_login_interaction(
			"login-test".into(),
			AuthType::OAuth,
			&request(false, false),
			&terminal,
			CancellationToken::new(),
		);
		let method = interaction
			.prompt(AuthPrompt::Select {
				message: "Sign in to Login Test:".into(),
				options: select_options(),
				default: None,
				signal: None,
			})
			.await
			.unwrap();
		assert_eq!(method, "device");
		assert!(terminal.questions().is_empty());
		assert_eq!(terminal.lines()[0], "Sign in to Login Test: Sign in with device code");
		interaction.notify(AuthEvent::DeviceCode {
			user_code: "ABCD-1234".into(),
			verification_uri: "https://example.test/device".into(),
			open_browser_on_confirm: None,
			copy_code_on_confirm: None,
			interval_seconds: None,
			expires_in_seconds: 900.0,
		});
		assert!(
			terminal
				.lines()
				.iter()
				.any(|line| line == "Open https://example.test/device and enter code: ABCD-1234")
		);
		assert!(
			terminal
				.lines()
				.iter()
				.any(|line| line == "Waiting for authentication...")
		);
		assert!(terminal.opened().is_empty());
		assert!(!terminal.lines().iter().any(|line| line.contains("--no-browser")));
	}

	#[tokio::test]
	async fn no_browser_asks_among_several_other_methods_and_reasks_invalid_selection() {
		let terminal = ScriptedTerminal::new(&["7", "2"], true);
		let interaction = create_login_interaction(
			"login-test".into(),
			AuthType::OAuth,
			&request(false, false),
			&terminal,
			CancellationToken::new(),
		);
		let options = vec![
			AuthSelectOption {
				id: "browser".into(),
				label: "Browser".into(),
				description: None,
			},
			AuthSelectOption {
				id: "device".into(),
				label: "Device code".into(),
				description: None,
			},
			AuthSelectOption {
				id: "copy".into(),
				label: "Copy code".into(),
				description: None,
			},
		];
		let method = interaction
			.prompt(AuthPrompt::Select {
				message: "Sign in to Login Test:".into(),
				options,
				default: None,
				signal: None,
			})
			.await
			.unwrap();
		assert_eq!(method, "copy");
		assert_eq!(
			terminal.lines().into_iter().take(3).collect::<Vec<_>>(),
			vec!["Sign in to Login Test:", "  1. Device code", "  2. Copy code"]
		);
		assert!(terminal.lines().contains(&"Enter a number from 1 to 2.".to_string()));
		assert_eq!(terminal.questions(), vec!["Select 1-2: ", "Select 1-2: "]);
	}

	#[tokio::test]
	async fn asks_for_selections_during_api_key_setup() {
		let terminal = ScriptedTerminal::new(&["2"], true);
		let interaction = create_login_interaction(
			"login-test".into(),
			AuthType::ApiKey,
			&request(true, true),
			&terminal,
			CancellationToken::new(),
		);
		let method = interaction
			.prompt(AuthPrompt::Select {
				message: "Choose credentials:".into(),
				options: vec![
					AuthSelectOption {
						id: "first".into(),
						label: "First".into(),
						description: None,
					},
					AuthSelectOption {
						id: "second".into(),
						label: "Second".into(),
						description: Some("Other credentials".into()),
					},
				],
				default: None,
				signal: None,
			})
			.await
			.unwrap();
		assert_eq!(method, "second");
		assert_eq!(terminal.questions(), vec!["Select 1-2: "]);
		assert!(
			terminal
				.lines()
				.iter()
				.any(|line| line == "  2. Second - Other credentials")
		);
	}

	#[tokio::test]
	async fn secret_prompt_formats_message_and_uses_secret_read() {
		let terminal = ScriptedTerminal::new(&["sk-test"], true);
		let interaction = create_login_interaction(
			"login-test".into(),
			AuthType::ApiKey,
			&request(true, true),
			&terminal,
			CancellationToken::new(),
		);
		let value = interaction
			.prompt(AuthPrompt::Secret {
				message: "Enter Login Test API key".into(),
				placeholder: None,
				signal: None,
			})
			.await
			.unwrap();
		assert_eq!(value, "sk-test");
		assert_eq!(terminal.questions(), vec!["Enter Login Test API key: "]);
	}

	#[tokio::test]
	async fn info_event_writes_message_and_links() {
		let terminal = ScriptedTerminal::new(&[], true);
		let interaction = create_login_interaction(
			"login-test".into(),
			AuthType::OAuth,
			&request(false, true),
			&terminal,
			CancellationToken::new(),
		);
		interaction.notify(AuthEvent::Info {
			message: "Follow these steps".into(),
			links: vec![
				AuthInfoLink {
					url: "https://example.test/docs".into(),
					label: Some("Docs".into()),
				},
				AuthInfoLink {
					url: "https://example.test/help".into(),
					label: None,
				},
			],
		});
		assert_eq!(
			terminal.lines(),
			vec![
				"Follow these steps",
				"  Docs: https://example.test/docs",
				"  https://example.test/help"
			]
		);
	}

	struct StubApiKey {
		name: &'static str,
		has_login: bool,
	}

	#[async_trait]
	impl ApiKeyAuth for StubApiKey {
		fn name(&self) -> &str {
			self.name
		}

		fn has_login(&self) -> bool {
			self.has_login
		}

		async fn resolve(
			&self,
			_ctx: &dyn AuthContext,
			_credential: Option<&ApiKeyCredential>,
			_cancel: &CancellationToken,
		) -> Result<Option<AuthResult>, AuthError> {
			Ok(None)
		}
	}

	struct StubOAuth;

	#[async_trait]
	impl OAuthAuth for StubOAuth {
		fn name(&self) -> &str {
			"Login Test account"
		}

		async fn login(
			&self,
			_interaction: &dyn AuthInteraction,
			_options: &LoginOptions,
		) -> Result<OAuthCredential, AuthError> {
			Err(AuthError::Message("unused".into()))
		}

		async fn refresh(
			&self,
			_credential: &OAuthCredential,
			_cancel: &CancellationToken,
		) -> Result<OAuthCredential, AuthError> {
			Err(AuthError::Message("unused".into()))
		}

		async fn to_auth(&self, _credential: &OAuthCredential) -> Result<ModelAuth, AuthError> {
			Ok(ModelAuth::default())
		}
	}

	fn api_key_auth(name: &'static str, has_login: bool) -> Arc<dyn ApiKeyAuth> {
		Arc::new(StubApiKey { name, has_login })
	}

	fn oauth_auth() -> Arc<dyn OAuthAuth> {
		Arc::new(StubOAuth)
	}

	#[test]
	fn selects_auth_type_like_the_reference() {
		let both = ProviderAuth {
			api_key: Some(api_key_auth("Login Test API key", true)),
			oauth: Some(oauth_auth()),
		};
		assert_eq!(select_auth_type("Login Test", &both, false).unwrap(), AuthType::OAuth);
		assert_eq!(select_auth_type("Login Test", &both, true).unwrap(), AuthType::ApiKey);

		let oauth_only = ProviderAuth {
			api_key: None,
			oauth: Some(oauth_auth()),
		};
		assert_eq!(
			select_auth_type("Login Test", &oauth_only, false).unwrap(),
			AuthType::OAuth
		);
		assert_eq!(
			select_auth_type("Login Test", &oauth_only, true).unwrap_err(),
			"Login Test has no API key login. Omit --api-key to sign in."
		);

		let api_only = ProviderAuth {
			api_key: Some(api_key_auth("Login Test API key", true)),
			oauth: None,
		};
		assert_eq!(
			select_auth_type("Login Test", &api_only, false).unwrap(),
			AuthType::ApiKey
		);
		assert_eq!(
			select_auth_type("Login Test", &api_only, true).unwrap(),
			AuthType::ApiKey
		);

		let outside = ProviderAuth {
			api_key: Some(api_key_auth("AWS profile", false)),
			oauth: None,
		};
		assert_eq!(
			select_auth_type("Login Test", &outside, false).unwrap_err(),
			"Login Test is configured outside rusty (AWS profile)."
		);
		assert_eq!(
			select_auth_type("Login Test", &outside, true).unwrap_err(),
			"Login Test is configured outside rusty (AWS profile)."
		);
		assert_eq!(
			select_auth_type("Login Test", &ProviderAuth::default(), false).unwrap_err(),
			"Login Test is configured outside rusty (ambient credentials)."
		);
	}
}
