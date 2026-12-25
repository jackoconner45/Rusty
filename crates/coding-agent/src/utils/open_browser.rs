//! Port of `packages/coding-agent/src/utils/open-browser.ts`.

use std::process::{Command, Stdio};

fn browser_launcher(platform: &str, target: &str) -> (&'static str, Vec<String>) {
	if platform == "darwin" {
		("open", vec![target.to_string()])
	} else if platform == "win32" {
		(
			"rundll32",
			vec!["url.dll,FileProtocolHandler".to_string(), target.to_string()],
		)
	} else {
		("xdg-open", vec![target.to_string()])
	}
}

fn current_platform() -> &'static str {
	if cfg!(target_os = "macos") {
		"darwin"
	} else if cfg!(windows) {
		"win32"
	} else if cfg!(target_os = "linux") {
		"linux"
	} else {
		std::env::consts::OS
	}
}

/// Open a URL or file in the platform's default handler without invoking a shell.
///
/// Launcher failures are ignored; callers still present the target to the user.
pub fn open_browser(target: &str) {
	let (command, args) = browser_launcher(current_platform(), target);
	let _ = Command::new(command)
		.args(args)
		.stdin(Stdio::null())
		.stdout(Stdio::null())
		.stderr(Stdio::null())
		.current_dir("/")
		.spawn();
}

#[cfg(test)]
mod tests {
	use super::*;

	#[test]
	fn selects_platform_launcher_without_a_shell() {
		assert_eq!(
			browser_launcher("darwin", "https://x"),
			("open", vec!["https://x".to_string()])
		);
		assert_eq!(
			browser_launcher("win32", "https://x"),
			(
				"rundll32",
				vec!["url.dll,FileProtocolHandler".to_string(), "https://x".to_string()]
			)
		);
		assert_eq!(
			browser_launcher("linux", "https://x"),
			("xdg-open", vec!["https://x".to_string()])
		);
	}
}
