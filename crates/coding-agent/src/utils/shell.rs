//! Port of `packages/coding-agent/src/utils/shell.ts`.

#![allow(unsafe_code)]

use std::path::Path;
use std::process::{Command, Stdio};
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};

use crate::config::get_bin_dir;

/// Environment variable that carries the command when `commandTransport` is `"env"`.
pub const SHELL_COMMAND_ENV_VAR: &str = "RUSTY_BASH_COMMAND";

pub const POWERSHELL_ARGS: [&str; 5] = [
	"-NoProfile",
	"-NonInteractive",
	"-ExecutionPolicy",
	"Bypass",
	"-Command",
];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CommandTransport {
	Argv,
	Stdin,
	Env,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ShellConfig {
	pub shell: String,
	pub args: Vec<String>,
	pub command_transport: CommandTransport,
}

fn current_platform() -> &'static str {
	if cfg!(windows) {
		"win32"
	} else if cfg!(target_os = "macos") {
		"darwin"
	} else {
		"linux"
	}
}

#[cfg(windows)]
fn shell_path_exists(path: &str) -> bool {
	#[link(name = "ucrt")]
	unsafe extern "system" {
		fn _waccess(path: *const u16, mode: i32) -> i32;
	}
	let wide: Vec<u16> = path.encode_utf16().chain(std::iter::once(0)).collect();
	unsafe { _waccess(wide.as_ptr(), 0) == 0 }
}

#[cfg(not(windows))]
fn shell_path_exists(path: &str) -> bool {
	Path::new(path).exists()
}

fn normalize_win32_path(path: &str) -> String {
	let replaced = path.replace('/', "\\");
	let unc = replaced.starts_with("\\\\");
	let rooted = replaced.starts_with('\\') && !unc;
	let mut parts: Vec<&str> = Vec::new();
	for part in replaced.split('\\') {
		match part {
			"" | "." => {}
			".." => {
				parts.pop();
			}
			other => parts.push(other),
		}
	}
	let mut normalized = String::new();
	if unc {
		normalized.push_str("\\\\");
	} else if rooted {
		normalized.push('\\');
	}
	normalized.push_str(&parts.join("\\"));
	if replaced.ends_with('\\') && !normalized.is_empty() && !normalized.ends_with('\\') {
		normalized.push('\\');
	}
	normalized
}

fn join_win32(base: &str, rest: &[&str]) -> String {
	let mut path = base.trim_end_matches(['\\', '/']).to_string();
	for part in rest {
		path.push('\\');
		path.push_str(part.trim_matches(['\\', '/']));
	}
	path
}

fn is_drive_absolute_path(path: &str) -> bool {
	let bytes = path.as_bytes();
	bytes.len() >= 3 && bytes[0].is_ascii_alphabetic() && bytes[1] == b':' && (bytes[2] == b'\\' || bytes[2] == b'/')
}

fn is_legacy_wsl_bash_path_with(path: &str, system_root: Option<&str>) -> bool {
	let normalized = normalize_win32_path(path).to_lowercase();
	if let Some(system_root) = system_root.filter(|root| !root.is_empty()) {
		if !is_drive_absolute_path(system_root) {
			return false;
		}
		return ["System32", "Sysnative"]
			.iter()
			.any(|directory| join_win32(system_root, &[directory, "bash.exe"]).to_lowercase() == normalized);
	}
	let bytes = normalized.as_bytes();
	if bytes.len() < 4 || !bytes[0].is_ascii_alphabetic() || &bytes[1..3] != b":\\" {
		return false;
	}
	let rest = &normalized[3..];
	rest == "windows\\system32\\bash.exe" || rest == "windows\\sysnative\\bash.exe"
}

fn is_windows_bash_path(path: &str) -> bool {
	let normalized = normalize_win32_path(path).to_lowercase();
	let segments: Vec<&str> = normalized.split('\\').collect();
	let Some(name) = segments.last().copied() else {
		return false;
	};
	(name == "bash.exe" || name == "bash") && !segments[..segments.len() - 1].contains(&"windowsapps")
}

fn windows_env_command_runner() -> String {
	let var = SHELL_COMMAND_ENV_VAR;
	format!(": \"${{{var}?rusty: the command was not passed in {var}}}\"; eval -- \"unset {var}; $${var}\"")
}

fn get_bash_shell_config_for(platform: &str, shell: &str, system_root: Option<&str>) -> ShellConfig {
	if is_legacy_wsl_bash_path_with(shell, system_root) {
		return ShellConfig {
			shell: shell.to_string(),
			args: vec!["-s".to_string()],
			command_transport: CommandTransport::Stdin,
		};
	}
	if platform == "win32" && is_windows_bash_path(shell) {
		return ShellConfig {
			shell: shell.to_string(),
			args: vec!["-c".to_string(), windows_env_command_runner()],
			command_transport: CommandTransport::Env,
		};
	}
	ShellConfig {
		shell: shell.to_string(),
		args: vec!["-c".to_string()],
		command_transport: CommandTransport::Argv,
	}
}

fn get_bash_shell_config(shell: &str) -> ShellConfig {
	let system_root = std::env::var("SystemRoot").ok();
	get_bash_shell_config_for(current_platform(), shell, system_root.as_deref())
}

fn find_executable_on_path(executable: &str) -> Option<String> {
	if current_platform() == "win32" {
		let deadline = Instant::now() + Duration::from_secs(5);
		let mut command = Command::new("where");
		command
			.arg(executable)
			.stdin(Stdio::null())
			.stdout(Stdio::piped())
			.stderr(Stdio::null());
		let mut child = command.spawn().ok()?;
		let mut stdout = String::new();
		use std::io::Read;
		let _ = child.stdout.take()?.read_to_string(&mut stdout);
		loop {
			match child.try_wait() {
				Ok(Some(status)) => {
					if status.success() && !stdout.trim().is_empty() {
						let first = stdout.trim().lines().next().unwrap_or("").trim();
						if !first.is_empty() && shell_path_exists(first) {
							return Some(first.to_string());
						}
					}
					return None;
				}
				Ok(None) if Instant::now() < deadline => std::thread::sleep(Duration::from_millis(10)),
				_ => {
					let _ = child.kill();
					return None;
				}
			}
		}
	}
	let result = Command::new("which")
		.arg(executable)
		.stdin(Stdio::null())
		.stdout(Stdio::piped())
		.stderr(Stdio::null())
		.output();
	if let Ok(output) = result {
		if output.status.success() {
			let stdout = String::from_utf8_lossy(&output.stdout);
			let first = stdout.trim().lines().next().unwrap_or("").trim();
			if !first.is_empty() {
				return Some(first.to_string());
			}
		}
	} else if let Some(path) = std::env::var_os("PATH") {
		// Fallback for minimal environments without `which`.
		for dir in std::env::split_paths(&path) {
			let candidate = dir.join(executable);
			if candidate.is_file() {
				return Some(candidate.to_string_lossy().into_owned());
			}
		}
	}
	None
}

fn find_git_bash_of_git_on_path() -> Option<String> {
	let git = find_executable_on_path("git.exe")?;
	let output = Command::new(&git)
		.args(["var", "GIT_SHELL_PATH"])
		.stdin(Stdio::null())
		.stdout(Stdio::piped())
		.stderr(Stdio::null())
		.output()
		.ok()?;
	if !output.status.success() {
		return None;
	}
	let stdout = String::from_utf8_lossy(&output.stdout);
	let git_shell = normalize_win32_path(stdout.trim());
	let suffix = normalize_win32_path("usr\\bin\\sh.exe");
	if !git_shell
		.to_lowercase()
		.ends_with(&format!("\\{suffix}").to_lowercase())
	{
		return None;
	}
	let suffix_len = format!("\\{suffix}").len();
	let root = &git_shell[..git_shell.len().saturating_sub(suffix_len)];
	let bash = join_win32(root, &["bin", "bash.exe"]);
	shell_path_exists(&bash).then_some(bash)
}

/// Resolve the shell to run tool commands with.
pub fn get_shell_config(custom_shell_path: Option<&str>) -> Result<ShellConfig, String> {
	if let Some(custom) = custom_shell_path {
		if shell_path_exists(custom) {
			return Ok(get_bash_shell_config(custom));
		}
		return Err(format!("Custom shell path not found: {custom}"));
	}
	if current_platform() == "win32" {
		let mut paths = Vec::new();
		if let Ok(program_files) = std::env::var("ProgramFiles") {
			paths.push(join_win32(&program_files, &["Git", "bin", "bash.exe"]));
		}
		if let Ok(program_files_x86) = std::env::var("ProgramFiles(x86)") {
			paths.push(join_win32(&program_files_x86, &["Git", "bin", "bash.exe"]));
		}
		for path in &paths {
			if shell_path_exists(path) {
				return Ok(get_bash_shell_config(path));
			}
		}
		if let Some(git_bash) = find_git_bash_of_git_on_path() {
			return Ok(get_bash_shell_config(&git_bash));
		}
		if let Some(bash_on_path) = find_executable_on_path("bash.exe") {
			return Ok(get_bash_shell_config(&bash_on_path));
		}
		return Err(format!(
			"No bash shell found. Options:\n  1. Install Git for Windows: https://git-scm.com/download/win\n  2. Add your bash to PATH (Cygwin, MSYS2, etc.)\n  3. Set shellPath in settings.json\n\nSearched Git Bash in:\n{}\n  the Git for Windows installation of git.exe on PATH",
			paths
				.iter()
				.map(|path| format!("  {path}"))
				.collect::<Vec<_>>()
				.join("\n")
		));
	}
	if shell_path_exists("/bin/bash") {
		return Ok(get_bash_shell_config("/bin/bash"));
	}
	if let Some(bash_on_path) = find_executable_on_path("bash") {
		return Ok(get_bash_shell_config(&bash_on_path));
	}
	Ok(ShellConfig {
		shell: "sh".into(),
		args: vec!["-c".into()],
		command_transport: CommandTransport::Argv,
	})
}

/// Resolve PowerShell on Windows, preferring PowerShell 7 when available.
pub fn get_power_shell_config() -> Result<ShellConfig, String> {
	if current_platform() != "win32" {
		return Err("The powershell tool is only available on Windows.".to_string());
	}
	let mut shell = find_executable_on_path("pwsh.exe");
	if shell.is_none()
		&& let Ok(program_files) = std::env::var("ProgramFiles")
	{
		let pwsh7 = join_win32(&program_files, &["PowerShell", "7", "pwsh.exe"]);
		if shell_path_exists(&pwsh7) {
			shell = Some(pwsh7);
		}
	}
	if shell.is_none() {
		shell = find_executable_on_path("powershell.exe");
	}
	if shell.is_none()
		&& let Ok(system_root) = std::env::var("SystemRoot")
	{
		let windows_powershell = join_win32(
			&system_root,
			&["System32", "WindowsPowerShell", "v1.0", "powershell.exe"],
		);
		if shell_path_exists(&windows_powershell) {
			shell = Some(windows_powershell);
		}
	}
	let Some(shell) = shell else {
		return Err(
			"No PowerShell executable found. Install PowerShell or add powershell.exe/pwsh.exe to PATH.".to_string(),
		);
	};
	Ok(ShellConfig {
		shell,
		args: POWERSHELL_ARGS.iter().map(|arg| (*arg).to_string()).collect(),
		command_transport: CommandTransport::Argv,
	})
}

/// On Windows, wrap a shell lookup so it runs again only when the shell it found is gone.
pub fn cache_shell_config(
	resolve: impl Fn() -> Result<ShellConfig, String> + Send + Sync + 'static,
) -> impl Fn() -> Result<ShellConfig, String> {
	let cache: Mutex<Option<ShellConfig>> = Mutex::new(None);
	move || {
		if current_platform() != "win32" {
			return resolve();
		}
		if let Ok(guard) = cache.lock()
			&& let Some(cached) = guard.as_ref()
			&& shell_path_exists(&cached.shell)
		{
			return Ok(cached.clone());
		}
		let resolved = resolve()?;
		if let Ok(mut guard) = cache.lock() {
			*guard = Some(resolved.clone());
		}
		Ok(resolved)
	}
}

/// The process environment with the agent `bin` directory prepended to `PATH`.
pub fn get_shell_env() -> Vec<(String, String)> {
	let bin_dir = get_bin_dir();
	let mut env: Vec<(String, String)> = std::env::vars().collect();
	let path_key = env
		.iter()
		.find(|(key, _)| key.eq_ignore_ascii_case("path"))
		.map(|(key, _)| key.clone())
		.unwrap_or_else(|| "PATH".to_string());
	let current_path = env
		.iter()
		.find(|(key, _)| key == &path_key)
		.map(|(_, value)| value.clone())
		.unwrap_or_default();
	let entries: Vec<&str> = current_path
		.split(if cfg!(windows) { ';' } else { ':' })
		.filter(|entry| !entry.is_empty())
		.collect();
	let has_bin_dir = entries.contains(&bin_dir.as_str());
	let updated_path = if has_bin_dir {
		current_path
	} else if current_path.is_empty() {
		bin_dir
	} else {
		format!("{bin_dir}{}{current_path}", if cfg!(windows) { ';' } else { ':' })
	};
	if let Some(entry) = env.iter_mut().find(|(key, _)| key == &path_key) {
		entry.1 = updated_path;
	} else {
		env.push((path_key, updated_path));
	}
	env
}

/// Remove control characters that crash display width calculation, keeping tab,
/// newline and carriage return, and the interlinear annotation characters.
pub fn sanitize_binary_output(text: &str) -> String {
	text.chars()
		.filter(|c| {
			let code = *c as u32;
			!((0x00..=0x08).contains(&code)
				|| code == 0x0B
				|| code == 0x0C
				|| (0x0E..=0x1F).contains(&code)
				|| (0xFFF9..=0xFFFB).contains(&code))
		})
		.collect()
}

fn tracked_pids() -> &'static Mutex<Vec<u32>> {
	static PIDS: OnceLock<Mutex<Vec<u32>>> = OnceLock::new();
	PIDS.get_or_init(|| Mutex::new(Vec::new()))
}

pub fn track_detached_child_pid(pid: u32) {
	let mut pids = tracked_pids().lock().unwrap();
	if !pids.contains(&pid) {
		pids.push(pid);
	}
}

pub fn untrack_detached_child_pid(pid: u32) {
	tracked_pids().lock().unwrap().retain(|tracked| *tracked != pid);
}

fn get_taskkill_path() -> String {
	join_win32(
		&std::env::var("SystemRoot").unwrap_or_else(|_| "C:\\Windows".to_string()),
		&["System32", "taskkill.exe"],
	)
}

/// Kill every tracked shell process tree.
pub fn kill_tracked_detached_children() {
	let pids: Vec<u32> = std::mem::take(&mut *tracked_pids().lock().unwrap());
	if pids.is_empty() {
		return;
	}
	if current_platform() == "win32" {
		let mut command = Command::new(get_taskkill_path());
		command.args(["/F", "/T"]);
		for pid in &pids {
			command.args(["/PID", &pid.to_string()]);
		}
		let _ = command
			.stdin(Stdio::null())
			.stdout(Stdio::null())
			.stderr(Stdio::null())
			.status();
	} else {
		for pid in pids {
			kill_process_tree(pid);
		}
	}
}

/// Kill a process and its children. Uses `kill(1)` so the crate stays free of
/// `unsafe`; a group kill is attempted first, then the single process.
pub fn kill_process_tree(pid: u32) {
	if current_platform() == "win32" {
		let mut command = Command::new(get_taskkill_path());
		command
			.args(["/F", "/T", "/PID", &pid.to_string()])
			.stdin(Stdio::null())
			.stdout(Stdio::null())
			.stderr(Stdio::null());
		let _ = command.spawn();
		return;
	}
	let group = format!("-{pid}");
	if cfg!(target_os = "macos") {
		let _ = Command::new("kill")
			.args(["-STOP", "--", &group])
			.stdin(Stdio::null())
			.stdout(Stdio::null())
			.stderr(Stdio::null())
			.status();
	}
	if Command::new("kill")
		.args(["-KILL", "--", &group])
		.status()
		.map(|status| status.success())
		.unwrap_or(false)
	{
		return;
	}
	let _ = Command::new("kill").args(["-KILL", &pid.to_string()]).status();
}

#[cfg(test)]
mod tests {
	use super::*;

	#[test]
	fn resolves_a_shell() {
		let config = get_shell_config(None).unwrap();
		assert!(!config.shell.is_empty());
		assert_eq!(config.args, vec!["-c"]);
	}

	#[test]
	fn missing_custom_shell_errors() {
		assert!(get_shell_config(Some("/definitely/missing/shell")).is_err());
	}

	#[test]
	fn bash_config_handles_legacy_wsl_and_windows_env_transport() {
		let legacy = get_bash_shell_config_for("win32", "C:\\Windows\\System32\\bash.exe", Some("C:\\Windows"));
		assert_eq!(legacy.args, vec!["-s"]);
		assert_eq!(legacy.command_transport, CommandTransport::Stdin);
		let git_bash = get_bash_shell_config_for("win32", "C:\\Program Files\\Git\\bin\\bash.exe", Some("C:\\Windows"));
		assert_eq!(git_bash.command_transport, CommandTransport::Env);
		assert_eq!(git_bash.args[0], "-c");
		assert!(git_bash.args[1].contains("RUSTY_BASH_COMMAND"));
		let wsl_alias = get_bash_shell_config_for("win32", "C:\\WindowsApps\\bash.exe", Some("C:\\Windows"));
		assert_eq!(wsl_alias.command_transport, CommandTransport::Argv);
		let unix = get_bash_shell_config_for("linux", "/bin/bash", None);
		assert_eq!(unix.command_transport, CommandTransport::Argv);
	}

	#[test]
	fn legacy_wsl_path_matching_uses_system_root_or_fallback() {
		assert!(is_legacy_wsl_bash_path_with(
			"C:\\Windows\\Sysnative\\bash.exe",
			Some("C:\\Windows")
		));
		assert!(!is_legacy_wsl_bash_path_with(
			"C:\\Windows\\System32\\bash.exe",
			Some("relative")
		));
		assert!(is_legacy_wsl_bash_path_with("D:\\Windows\\System32\\bash.exe", None));
		assert!(!is_legacy_wsl_bash_path_with("C:\\Windows\\wbem\\bash.exe", None));
	}

	#[test]
	fn sanitizes_control_characters() {
		assert_eq!(sanitize_binary_output("a\u{0}b\tc\u{FFF9}d"), "ab\tcd");
	}

	#[test]
	fn shell_env_prepends_bin_dir() {
		let env = get_shell_env();
		let path = env
			.iter()
			.find(|(key, _)| key.eq_ignore_ascii_case("PATH"))
			.map(|(_, value)| value.clone())
			.unwrap();
		assert!(path.starts_with(&get_bin_dir()));
	}

	#[test]
	fn powershell_config_is_windows_only() {
		if current_platform() != "win32" {
			assert_eq!(
				get_power_shell_config().unwrap_err(),
				"The powershell tool is only available on Windows."
			);
		}
	}
}
