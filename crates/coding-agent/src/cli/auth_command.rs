//! Port of `packages/coding-agent/src/cli/auth-command.ts`.

use std::sync::OnceLock;

use regex::Regex;
use rusty_ai::auth::types::AuthResult;

use crate::cli::args::Args;
use crate::config::APP_NAME;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AuthCommandKind {
	Check,
	ApiKey,
	BearerToken,
}

impl AuthCommandKind {
	pub fn as_str(self) -> &'static str {
		match self {
			AuthCommandKind::Check => "check",
			AuthCommandKind::ApiKey => "api_key",
			AuthCommandKind::BearerToken => "bearer_token",
		}
	}
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AuthCommand {
	pub kind: AuthCommandKind,
	pub args: Vec<String>,
	pub json: bool,
	pub credentials: bool,
	pub no_refresh: bool,
	pub min_expiry_ms: Option<u64>,
}

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("{message}")]
pub struct AuthCommandError {
	pub message: String,
}

impl AuthCommandError {
	fn new(message: impl Into<String>) -> Self {
		Self {
			message: message.into(),
		}
	}
}

/// Extract the printable credential from a resolved auth result.
pub fn get_auth_credential(auth: Option<&AuthResult>) -> Option<String> {
	let auth = auth?;
	if let Some(api_key) = auth.auth.api_key.as_ref().filter(|key| !key.is_empty()) {
		return Some(api_key.clone());
	}
	let authorization = auth
		.auth
		.headers
		.as_ref()?
		.iter()
		.find(|(name, _)| name.eq_ignore_ascii_case("authorization"))
		.and_then(|(_, value)| value.as_deref())?;
	static BEARER: OnceLock<Regex> = OnceLock::new();
	let regex = BEARER.get_or_init(|| Regex::new(r"(?i)^Bearer\s+(.+)$").unwrap());
	regex
		.captures(authorization)?
		.get(1)
		.map(|capture| capture.as_str().to_string())
}

pub fn get_auth_command_name(kind: AuthCommandKind) -> &'static str {
	match kind {
		AuthCommandKind::Check => "auth check",
		AuthCommandKind::ApiKey => "auth print-api-key",
		AuthCommandKind::BearerToken => "auth print-bearer-token",
	}
}

pub fn get_auth_command_usage(kind: AuthCommandKind) -> String {
	match kind {
		AuthCommandKind::Check => {
			format!("{APP_NAME} auth check --provider <provider> [--json] [--credentials] [--no-refresh]")
		}
		AuthCommandKind::ApiKey => format!("{APP_NAME} auth print-api-key --provider <provider> [--model <model>]"),
		AuthCommandKind::BearerToken => format!(
			"{APP_NAME} auth print-bearer-token --provider <provider> [--model <model>] [--min-expiry <duration>]"
		),
	}
}

pub fn is_auth_command_help(args: &[String]) -> bool {
	args.first().map(String::as_str) == Some("auth")
		&& (args.get(1).is_none()
			|| args.get(1).map(String::as_str) == Some("help")
			|| args.iter().any(|arg| arg == "--help" || arg == "-h"))
}

pub fn print_auth_command_help() {
	print!("{}", auth_command_help_text());
}

pub fn auth_command_help_text() -> String {
	format!(
		"Usage:
  {APP_NAME} auth login <provider> [--api-key] [--no-browser]
  {APP_NAME} auth logout <provider>
  {APP_NAME} auth print-api-key [--provider <provider>] [--model <model>]
  {APP_NAME} auth print-bearer-token [--provider <provider>] [--model <model>] [--min-expiry <duration>]
  {APP_NAME} auth check [--provider <provider>] [--model <model>] [--json] [--credentials] [--no-refresh]

Log in to and out of model providers, print their credentials for external clients, or check that they are ready.
Credentials are stored in ~/{CONFIG_DIR}/agent/auth.json.

Commands:
  login <provider>        Sign in with an account in the browser, or save an API key, then exit
  logout <provider>       Remove the stored credentials; environment variables and models.json stay
  print-api-key           Print the resolved API key
  print-bearer-token      Print a resolved OAuth bearer token (refreshes if expired)
  check                   Print ready, not_ready, or invalid; exit with 0, 1, or 2

Options for print-api-key, print-bearer-token, and check (at least one is required):
  --provider <provider>   Resolve credentials for a provider
  --model <model>         Resolve credentials from a model

Options for login:
  --api-key               Save an API key instead of signing in with an account
  --no-browser            Do not open a browser; use another sign-in method, e.g. device code

Other options:
  --min-expiry <duration> Minimum remaining token lifetime for print-bearer-token, e.g. 30m or 1h
  --json                  Print the check result as JSON
  --credentials           Emit the credential from check, or include it in JSON output
  --no-refresh            Do not refresh expired OAuth credentials during check",
		CONFIG_DIR = crate::config::CONFIG_DIR_NAME
	)
}

fn parse_min_expiry(value: &str) -> Option<u64> {
	let digits_end = value.find(|c: char| !c.is_ascii_digit())?;
	let (amount, unit) = value.split_at(digits_end);
	let amount: u64 = amount.parse().ok()?;
	// The reference regex is `^\d+(ms|s|m|h)$/iu`: units are case-insensitive.
	let unit = unit.to_ascii_lowercase();
	let multiplier = match unit.as_str() {
		"ms" => 1,
		"s" => 1_000,
		"m" => 60_000,
		"h" => 3_600_000,
		_ => return None,
	};
	amount.checked_mul(multiplier)
}

pub fn parse_auth_command(args: &[String]) -> Result<Option<AuthCommand>, AuthCommandError> {
	if args.first().map(String::as_str) != Some("auth") {
		return Ok(None);
	}
	let kind = match args.get(1).map(String::as_str) {
		Some("check") => AuthCommandKind::Check,
		Some("print-api-key") => AuthCommandKind::ApiKey,
		Some("print-bearer-token") => AuthCommandKind::BearerToken,
		other => {
			return Err(AuthCommandError::new(format!(
				"Unknown auth command \"{}\". Use \"{APP_NAME} auth login\", \"{APP_NAME} auth logout\", \"{APP_NAME} auth print-api-key\", \"{APP_NAME} auth print-bearer-token\", or \"{APP_NAME} auth check\".",
				other.unwrap_or("")
			)));
		}
	};

	let mut command_args = Vec::new();
	let mut json = false;
	let mut credentials = false;
	let mut no_refresh = false;
	let mut min_expiry_ms: Option<u64> = None;
	let mut index = 2usize;
	while index < args.len() {
		let arg = &args[index];
		if arg == "--min-expiry" {
			if kind != AuthCommandKind::BearerToken {
				return Err(AuthCommandError::new(
					"--min-expiry is only supported by print-bearer-token",
				));
			}
			index += 1;
			let value = args.get(index).map(String::as_str).unwrap_or("");
			match parse_min_expiry(value) {
				Some(parsed) => min_expiry_ms = Some(parsed),
				None => {
					return Err(AuthCommandError::new(
						"--min-expiry must use a duration such as 30m or 1h",
					));
				}
			}
			index += 1;
			continue;
		}
		if arg == "--json" || arg == "--credentials" || arg == "--no-refresh" {
			if kind != AuthCommandKind::Check {
				return Err(AuthCommandError::new(format!("{arg} is only supported by auth check")));
			}
			if arg == "--json" {
				json = true;
			} else if arg == "--credentials" {
				credentials = true;
			} else {
				no_refresh = true;
			}
			index += 1;
			continue;
		}
		command_args.push(arg.clone());
		index += 1;
	}

	Ok(Some(AuthCommand {
		kind,
		args: command_args,
		json,
		credentials,
		no_refresh,
		min_expiry_ms,
	}))
}

pub fn validate_auth_command_args(
	args: &Args,
	kind: AuthCommandKind,
) -> Result<(Option<String>, Option<String>), AuthCommandError> {
	let provider = args
		.provider
		.as_ref()
		.map(|value| value.trim())
		.filter(|value| !value.is_empty())
		.map(str::to_string);
	let model = args
		.model
		.as_ref()
		.map(|value| value.trim())
		.filter(|value| !value.is_empty())
		.map(str::to_string);
	if let Some((option, _)) = args.unknown_flags.first() {
		return Err(AuthCommandError::new(format!(
			"Unknown option --{option} for \"{}\".",
			get_auth_command_name(kind)
		)));
	}
	if args.api_key.is_some() || !args.messages.is_empty() || !args.file_args.is_empty() {
		return Err(AuthCommandError::new(
			"Auth commands only accept --provider and --model",
		));
	}
	if kind == AuthCommandKind::Check {
		if provider.is_none() && model.is_none() {
			return Err(AuthCommandError::new(
				"Auth checks require --provider <provider> or --model <model>",
			));
		}
		return Ok((provider, model));
	}
	if provider.is_none() && model.is_none() {
		return Err(AuthCommandError::new(
			"Credential printing requires --provider <provider> or --model <model>",
		));
	}
	Ok((provider, model))
}

#[cfg(test)]
mod tests {
	use super::*;

	fn argv(values: &[&str]) -> Vec<String> {
		values.iter().map(|value| value.to_string()).collect()
	}

	#[test]
	fn parses_bearer_token_min_expiry() {
		let command = parse_auth_command(&argv(&[
			"auth",
			"print-bearer-token",
			"--provider",
			"x",
			"--min-expiry",
			"30m",
		]))
		.unwrap()
		.unwrap();
		assert_eq!(command.min_expiry_ms, Some(1_800_000));
		assert_eq!(command.args, vec!["--provider", "x"]);
		for (value, expected) in [("30MS", 30u64), ("2s", 2_000), ("1H", 3_600_000)] {
			let command = parse_auth_command(&argv(&["auth", "print-bearer-token", "--min-expiry", value]))
				.unwrap()
				.unwrap();
			assert_eq!(command.min_expiry_ms, Some(expected));
		}
	}

	#[test]
	fn prints_credential_commands_and_rejects_invalid_arguments_or_credential_types() {
		let command = parse_auth_command(&argv(&["auth", "print-api-key", "--provider", "openai"]))
			.unwrap()
			.unwrap();
		assert_eq!(command.kind, AuthCommandKind::ApiKey);
		assert_eq!(command.args, vec!["--provider", "openai"]);
		assert!(!command.json && !command.credentials && !command.no_refresh);
		let command = parse_auth_command(&argv(&["auth", "print-bearer-token"]))
			.unwrap()
			.unwrap();
		assert_eq!(command.kind, AuthCommandKind::BearerToken);
		let command = parse_auth_command(&argv(&["auth", "print-bearer-token", "--min-expiry", "30m"]))
			.unwrap()
			.unwrap();
		assert_eq!(command.args, Vec::<String>::new());
		assert_eq!(command.min_expiry_ms, Some(30 * 60_000));
		assert_eq!(
			parse_auth_command(&argv(&["auth", "print-api-key", "--min-expiry", "30m"]))
				.unwrap_err()
				.message,
			"--min-expiry is only supported by print-bearer-token"
		);
		assert_eq!(
			parse_auth_command(&argv(&["auth", "print-bearer-token", "--min-expiry", "30"]))
				.unwrap_err()
				.message,
			"--min-expiry must use a duration such as 30m or 1h"
		);
		assert_eq!(
			parse_auth_command(&argv(&["auth", "check", "--provider", "openai"]))
				.unwrap()
				.unwrap()
				.kind,
			AuthCommandKind::Check
		);
		let command = parse_auth_command(&argv(&[
			"auth",
			"check",
			"--json",
			"--credentials",
			"--no-refresh",
			"--provider",
			"openai",
		]))
		.unwrap()
		.unwrap();
		assert_eq!(command.args, vec!["--provider", "openai"]);
		assert!(command.json && command.credentials && command.no_refresh);
		assert_eq!(
			parse_auth_command(&argv(&["auth", "unknown"])).unwrap_err().message,
			"Unknown auth command \"unknown\". Use \"rusty auth login\", \"rusty auth logout\", \"rusty auth print-api-key\", \"rusty auth print-bearer-token\", or \"rusty auth check\"."
		);
		assert!(parse_auth_command(&argv(&["--provider", "openai"])).unwrap().is_none());
	}

	#[test]
	fn rejects_check_only_flag_on_print() {
		assert!(parse_auth_command(&argv(&["auth", "print-api-key", "--json"])).is_err());
		assert!(parse_auth_command(&argv(&["auth", "print-bearer-token", "--no-refresh"])).is_err());
		assert!(parse_auth_command(&argv(&["auth", "print-api-key", "--credentials"])).is_err());
	}

	#[test]
	fn help_detection() {
		assert!(is_auth_command_help(&argv(&["auth", "--help"])));
		assert!(is_auth_command_help(&argv(&["auth"])));
		assert!(is_auth_command_help(&argv(&["auth", "print-api-key", "--help"])));
		assert!(is_auth_command_help(&argv(&["auth", "print-bearer-token", "-h"])));
		assert!(is_auth_command_help(&argv(&["auth", "check", "--help"])));
		assert!(is_auth_command_help(&argv(&["auth", "help"])));
		assert!(!is_auth_command_help(&argv(&["auth", "check"])));
		assert!(!is_auth_command_help(&argv(&["other"])));
	}

	#[test]
	fn reports_command_names_and_usages() {
		assert_eq!(get_auth_command_name(AuthCommandKind::Check), "auth check");
		assert_eq!(get_auth_command_name(AuthCommandKind::ApiKey), "auth print-api-key");
		assert_eq!(
			get_auth_command_name(AuthCommandKind::BearerToken),
			"auth print-bearer-token"
		);
		assert_eq!(
			get_auth_command_usage(AuthCommandKind::Check),
			"rusty auth check --provider <provider> [--json] [--credentials] [--no-refresh]"
		);
		assert_eq!(
			get_auth_command_usage(AuthCommandKind::ApiKey),
			"rusty auth print-api-key --provider <provider> [--model <model>]"
		);
		assert_eq!(
			get_auth_command_usage(AuthCommandKind::BearerToken),
			"rusty auth print-bearer-token --provider <provider> [--model <model>] [--min-expiry <duration>]"
		);
	}

	#[test]
	fn extracts_api_key_or_bearer_header_case_insensitively() {
		let mut auth = AuthResult::default();
		assert_eq!(get_auth_credential(Some(&auth)), None);
		auth.auth.api_key = Some("secret-key".into());
		assert_eq!(get_auth_credential(Some(&auth)).as_deref(), Some("secret-key"));
		auth.auth.api_key = None;
		let mut headers = std::collections::BTreeMap::new();
		headers.insert("Authorization".to_string(), Some("bearer token-123".to_string()));
		auth.auth.headers = Some(headers);
		assert_eq!(get_auth_credential(Some(&auth)).as_deref(), Some("token-123"));
		assert_eq!(get_auth_credential(None), None);
	}
}
