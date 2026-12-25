//! Port of `packages/coding-agent/src/core/resolve-config-value.ts`.

use std::collections::HashMap;
use std::io::Read;
use std::process::{Command, Stdio};
use std::sync::{Mutex, OnceLock};
use std::time::Duration;

#[derive(Debug, Clone, PartialEq)]
enum TemplatePart {
	Literal(String),
	Env(String),
}

#[derive(Debug, Clone, PartialEq)]
enum ConfigValueReference {
	Command(String),
	Template(Vec<TemplatePart>),
}

fn command_cache() -> &'static Mutex<HashMap<String, Option<String>>> {
	static CACHE: OnceLock<Mutex<HashMap<String, Option<String>>>> = OnceLock::new();
	CACHE.get_or_init(|| Mutex::new(HashMap::new()))
}

fn append_literal(parts: &mut Vec<TemplatePart>, value: &str) {
	if value.is_empty() {
		return;
	}
	if let Some(TemplatePart::Literal(previous)) = parts.last_mut() {
		previous.push_str(value);
		return;
	}
	parts.push(TemplatePart::Literal(value.to_string()));
}

fn is_env_var_name(name: &str) -> bool {
	let mut chars = name.chars();
	matches!(chars.next(), Some(first) if first.is_ascii_alphabetic() || first == '_')
		&& chars.all(|ch| ch.is_ascii_alphanumeric() || ch == '_')
}

fn env_var_prefix(value: &str) -> Option<&str> {
	let end = value
		.char_indices()
		.find(|(index, ch)| !(*ch == '_' || ch.is_ascii_alphanumeric() || (*index == 0 && ch.is_ascii_alphabetic())))
		.map(|(index, _)| index)
		.unwrap_or(value.len());
	let candidate = &value[..end];
	let mut chars = candidate.chars();
	if matches!(chars.next(), Some(first) if first.is_ascii_alphabetic() || first == '_') {
		Some(candidate)
	} else {
		None
	}
}

fn parse_template(config: &str) -> Vec<TemplatePart> {
	let mut parts = Vec::new();
	let mut index = 0;
	while index < config.len() {
		let Some(relative) = config[index..].find('$') else {
			append_literal(&mut parts, &config[index..]);
			break;
		};
		let dollar = index + relative;
		append_literal(&mut parts, &config[index..dollar]);
		let next = config[dollar + 1..].chars().next();
		match next {
			Some('$') | Some('!') => {
				append_literal(&mut parts, &config[dollar + 1..dollar + 2]);
				index = dollar + 2;
			}
			Some('{') => {
				let Some(end_relative) = config[dollar + 2..].find('}') else {
					append_literal(&mut parts, "$");
					index = dollar + 1;
					continue;
				};
				let end = dollar + 2 + end_relative;
				let name = &config[dollar + 2..end];
				if is_env_var_name(name) {
					parts.push(TemplatePart::Env(name.to_string()));
				} else {
					append_literal(&mut parts, &config[dollar..=end]);
				}
				index = end + 1;
			}
			_ => match env_var_prefix(&config[dollar + 1..]) {
				Some(name) => {
					parts.push(TemplatePart::Env(name.to_string()));
					index = dollar + 1 + name.len();
				}
				None => {
					append_literal(&mut parts, "$");
					index = dollar + 1;
				}
			},
		}
	}
	parts
}

fn parse_reference(config: &str) -> ConfigValueReference {
	if config.starts_with('!') {
		ConfigValueReference::Command(config.to_string())
	} else {
		ConfigValueReference::Template(parse_template(config))
	}
}

fn resolve_env(name: &str, env: Option<&HashMap<String, String>>) -> Option<String> {
	env.and_then(|env| env.get(name).cloned())
		.or_else(|| std::env::var(name).ok())
}

fn template_env_names(parts: &[TemplatePart]) -> Vec<String> {
	let mut names = Vec::new();
	for part in parts {
		if let TemplatePart::Env(name) = part
			&& !names.contains(name)
		{
			names.push(name.clone());
		}
	}
	names
}

fn resolve_template(parts: &[TemplatePart], env: Option<&HashMap<String, String>>) -> Option<String> {
	let mut resolved = String::new();
	for part in parts {
		match part {
			TemplatePart::Literal(value) => resolved.push_str(value),
			TemplatePart::Env(name) => {
				let value = resolve_env(name, env)?;
				resolved.push_str(&value);
			}
		}
	}
	Some(resolved)
}

pub fn get_config_value_env_var_name(config: &str) -> Option<String> {
	match parse_reference(config) {
		ConfigValueReference::Template(parts) => match parts.as_slice() {
			[TemplatePart::Env(name)] => Some(name.clone()),
			_ => None,
		},
		ConfigValueReference::Command(_) => None,
	}
}

pub fn get_config_value_env_var_names(config: &str) -> Vec<String> {
	match parse_reference(config) {
		ConfigValueReference::Template(parts) => template_env_names(&parts),
		ConfigValueReference::Command(_) => Vec::new(),
	}
}

pub fn get_missing_config_value_env_var_names(config: &str, env: Option<&HashMap<String, String>>) -> Vec<String> {
	get_config_value_env_var_names(config)
		.into_iter()
		.filter(|name| resolve_env(name, env).is_none())
		.collect()
}

pub fn is_command_config_value(config: &str) -> bool {
	matches!(parse_reference(config), ConfigValueReference::Command(_))
}

pub fn is_config_value_configured(config: &str, env: Option<&HashMap<String, String>>) -> bool {
	get_missing_config_value_env_var_names(config, env).is_empty()
}

fn execute_with_timeout(command: &str) -> Option<String> {
	let shell = crate::utils::shell::get_shell_config(None).ok()?;
	let mut child = Command::new(&shell.shell)
		.args(&shell.args)
		.arg(command)
		.stdin(Stdio::null())
		.stdout(Stdio::piped())
		.stderr(Stdio::null())
		.spawn()
		.ok()?;
	let mut stdout = child.stdout.take()?;
	let stdout_thread = std::thread::spawn(move || {
		let mut output = String::new();
		let _ = stdout.read_to_string(&mut output);
		output
	});
	let deadline = std::time::Instant::now() + Duration::from_secs(10);
	let status = loop {
		match child.try_wait() {
			Ok(Some(status)) => break Some(status),
			Ok(None) => {
				if std::time::Instant::now() >= deadline {
					let _ = child.kill();
					break None;
				}
				std::thread::sleep(Duration::from_millis(20));
			}
			Err(_) => break None,
		}
	};
	let output = stdout_thread.join().ok()?;
	let status = status?;
	if !status.success() {
		return None;
	}
	let value = output.trim().to_string();
	if value.is_empty() { None } else { Some(value) }
}

fn execute_command_uncached(config: &str) -> Option<String> {
	execute_with_timeout(&config[1..])
}

fn execute_command(config: &str) -> Option<String> {
	if let Some(cached) = command_cache().lock().unwrap().get(config) {
		return cached.clone();
	}
	let result = execute_command_uncached(config);
	command_cache()
		.lock()
		.unwrap()
		.insert(config.to_string(), result.clone());
	result
}

/// Resolve a config value: `!command`, `$ENV`/`${ENV}` interpolation, `$$`/`$!`
/// escapes, or a literal.
pub fn resolve_config_value(config: &str, env: Option<&HashMap<String, String>>) -> Option<String> {
	match parse_reference(config) {
		ConfigValueReference::Command(command) => execute_command(&command),
		ConfigValueReference::Template(parts) => resolve_template(&parts, env),
	}
}

pub fn resolve_config_value_uncached(config: &str, env: Option<&HashMap<String, String>>) -> Option<String> {
	match parse_reference(config) {
		ConfigValueReference::Command(command) => execute_command_uncached(&command),
		ConfigValueReference::Template(parts) => resolve_template(&parts, env),
	}
}

pub fn resolve_config_value_or_throw(
	config: &str,
	description: &str,
	env: Option<&HashMap<String, String>>,
) -> Result<String, String> {
	if let Some(value) = resolve_config_value_uncached(config, env) {
		return Ok(value);
	}
	match parse_reference(config) {
		ConfigValueReference::Command(command) => Err(format!(
			"Failed to resolve {description} from shell command: {}",
			&command[1..]
		)),
		ConfigValueReference::Template(_) => {
			let missing = get_missing_config_value_env_var_names(config, env);
			if missing.len() == 1 {
				Err(format!(
					"Failed to resolve {description} from environment variable: {}",
					missing[0]
				))
			} else if missing.len() > 1 {
				Err(format!(
					"Failed to resolve {description} from environment variables: {}",
					missing.join(", ")
				))
			} else {
				Err(format!("Failed to resolve {description}"))
			}
		}
	}
}

pub fn resolve_headers(
	headers: Option<&HashMap<String, String>>,
	env: Option<&HashMap<String, String>>,
) -> Option<HashMap<String, String>> {
	let headers = headers?;
	let mut resolved = HashMap::new();
	for (key, value) in headers {
		if let Some(value) = resolve_config_value(value, env) {
			resolved.insert(key.clone(), value);
		}
	}
	if resolved.is_empty() { None } else { Some(resolved) }
}

pub fn resolve_headers_or_throw(
	headers: Option<&HashMap<String, String>>,
	description: &str,
	env: Option<&HashMap<String, String>>,
) -> Result<Option<HashMap<String, String>>, String> {
	let Some(headers) = headers else {
		return Ok(None);
	};
	let mut resolved = HashMap::new();
	for (key, value) in headers {
		resolved.insert(
			key.clone(),
			resolve_config_value_or_throw(value, &format!("{description} header \"{key}\""), env)?,
		);
	}
	Ok(if resolved.is_empty() { None } else { Some(resolved) })
}

pub fn clear_config_value_cache_entry(config: &str) {
	command_cache().lock().unwrap().remove(config);
}

pub fn clear_config_value_cache() {
	command_cache().lock().unwrap().clear();
}

#[cfg(test)]
mod tests {
	use super::*;

	#[test]
	fn interpolates_env_and_escapes() {
		let env = HashMap::from([("TOKEN".to_string(), "secret".to_string())]);
		assert_eq!(
			resolve_config_value("Bearer ${TOKEN}", Some(&env)).as_deref(),
			Some("Bearer secret")
		);
		assert_eq!(
			resolve_config_value("$TOKEN/x", Some(&env)).as_deref(),
			Some("secret/x")
		);
		assert_eq!(
			resolve_config_value("$$TOKEN/$!x", Some(&env)).as_deref(),
			Some("$TOKEN/!x")
		);
		assert_eq!(resolve_config_value("${MISSING}", Some(&env)), None);
	}

	#[test]
	fn reports_env_names() {
		assert_eq!(get_config_value_env_var_name("${TOKEN}").as_deref(), Some("TOKEN"));
		assert_eq!(
			get_config_value_env_var_names("$A-${B}-$A"),
			vec!["A".to_string(), "B".to_string()]
		);
		assert!(get_missing_config_value_env_var_names("${MISSING_VAR_XYZ}", None).len() == 1);
	}

	#[test]
	fn executes_commands_and_caches() {
		clear_config_value_cache();
		assert_eq!(resolve_config_value("!printf hi", None).as_deref(), Some("hi"));
		assert!(is_command_config_value("!echo x"));
		clear_config_value_cache_entry("!printf hi");
		clear_config_value_cache();
	}

	#[test]
	fn resolves_or_throws_with_reason() {
		let error = resolve_config_value_or_throw("${MISSING_VAR_XYZ}", "api key", None).unwrap_err();
		assert!(error.contains("environment variable: MISSING_VAR_XYZ"));
		let error = resolve_config_value_or_throw("!false", "api key", None).unwrap_err();
		assert!(error.contains("shell command: false"));
	}
}
