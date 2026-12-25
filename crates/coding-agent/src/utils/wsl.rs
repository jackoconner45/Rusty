//! Port of `packages/coding-agent/src/utils/wsl.ts`.

use std::fs;

/// Whether this process runs inside Windows Subsystem for Linux.
///
/// WSL variables are only set in shells started through `wsl.exe`. Processes started by a
/// systemd service lack them, so the kernel release is the fallback.
pub fn is_wsl() -> bool {
	is_wsl_with_env(std::env::consts::OS, |name| std::env::var(name).ok())
}

/// Whether a process with the given Node-style platform and environment values is inside WSL.
pub fn is_wsl_with_env(platform: &str, env: impl Fn(&str) -> Option<String>) -> bool {
	is_wsl_with(platform, env, || fs::read_to_string("/proc/version").ok())
}

fn is_wsl_with(
	platform: &str,
	env: impl Fn(&str) -> Option<String>,
	read_proc_version: impl Fn() -> Option<String>,
) -> bool {
	if platform != "linux" {
		return false;
	}

	if ["WSL_DISTRO_NAME", "WSL_INTEROP", "WSLENV"]
		.iter()
		.any(|name| env(name).is_some_and(|value| !value.is_empty()))
	{
		return true;
	}

	read_proc_version().is_some_and(|release| {
		let lower = release.to_ascii_lowercase();
		lower.contains("microsoft") || lower.contains("wsl")
	})
}

#[cfg(test)]
mod tests {
	use super::*;

	#[test]
	fn non_linux_platform_is_never_wsl() {
		assert!(!is_wsl_with(
			"darwin",
			|_| Some("true".into()),
			|| Some("Microsoft".into())
		));
		assert!(!is_wsl_with("win32", |_| None, || None));
	}

	#[test]
	fn wsl_environment_variables_mark_linux_as_wsl() {
		let env = |name: &str| (name == "WSL_DISTRO_NAME").then(|| "Ubuntu".to_string());
		assert!(is_wsl_with("linux", env, || None));
		assert!(is_wsl_with(
			"linux",
			|name| (name == "WSLENV").then(|| "PATH".to_string()),
			|| None
		));
	}

	#[test]
	fn empty_wsl_environment_falls_back_to_proc_version() {
		let env = |_: &str| Some(String::new());
		assert!(is_wsl_with("linux", env, || Some(
			"Linux version 5.15.0-microsoft-standard-WSL2".into()
		)));
		assert!(!is_wsl_with(
			"linux",
			|_| None,
			|| Some("Linux version 6.1.0-generic".into())
		));
		assert!(!is_wsl_with("linux", |_| None, || None));
	}
}
