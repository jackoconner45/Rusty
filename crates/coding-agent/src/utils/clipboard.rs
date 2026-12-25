//! Port of `packages/coding-agent/src/utils/clipboard.ts`.
//!
//! The reference consults a native clipboard addon from `@earendil-works/pi-tui`.
//! This port uses the same platform command paths and OSC 52 fallback; the native
//! addon interface in `rusty_tui` currently exposes no operations, so macOS/Windows
//! reading uses command fallbacks here instead of the Node addon.

use std::fs;
use std::io::{self, Write};
use std::path::PathBuf;

use base64::Engine as _;
use base64::engine::general_purpose::STANDARD as BASE64;

use crate::utils::clipboard_command::{ClipboardCommandOptions, run_clipboard_command};
use crate::utils::wsl::is_wsl_with_env;

const MAX_OSC52_ENCODED_LENGTH: usize = 100_000;

/// Node's `process.platform` names.
pub fn node_platform() -> &'static str {
	match std::env::consts::OS {
		"macos" => "darwin",
		"windows" => "win32",
		other => other,
	}
}

fn is_remote_session_with(env: &impl Fn(&str) -> Option<String>) -> bool {
	["SSH_CONNECTION", "SSH_CLIENT", "MOSH_CONNECTION"]
		.iter()
		.any(|name| env(name).is_some())
		|| env("RUSTY_CLIPBOARD_OSC52").as_deref() == Some("1")
}

fn is_remote_session() -> bool {
	is_remote_session_with(&|name| std::env::var(name).ok())
}

fn osc52_payload(text: &str) -> Option<String> {
	let encoded = BASE64.encode(text.as_bytes());
	if encoded.len() > MAX_OSC52_ENCODED_LENGTH {
		return None;
	}
	Some(format!("\x1b]52;c;{encoded}\x07"))
}

fn emit_osc52_to(writer: &mut impl Write, text: &str) -> bool {
	let Some(payload) = osc52_payload(text) else {
		return false;
	};
	writer.write_all(payload.as_bytes()).is_ok() && writer.flush().is_ok()
}

fn emit_osc52(text: &str) -> bool {
	let mut stdout = io::stdout();
	emit_osc52_to(&mut stdout, text)
}

async fn copy_via_windows_clipboard(text: &str) -> bool {
	let id = format!("{:x}{:x}", rand::random::<u64>(), rand::random::<u64>());
	let tmp_file: PathBuf = std::env::temp_dir().join(format!("rusty-wsl-clip-{id}.txt"));
	let tmp_path = tmp_file.to_string_lossy().into_owned();
	let result = async {
		#[cfg(unix)]
		{
			use std::os::unix::fs::OpenOptionsExt;
			let mut options = fs::OpenOptions::new();
			options.write(true).create(true).truncate(true).mode(0o600);
			let mut file = options.open(&tmp_file).ok()?;
			file.write_all(text.as_bytes()).ok()?;
		}
		#[cfg(not(unix))]
		{
			fs::write(&tmp_file, text).ok()?;
		}
		let win_path_output = run_clipboard_command(
			"wslpath",
			&["-w", &tmp_path],
			Some(&ClipboardCommandOptions {
				timeout_ms: Some(1000),
				..Default::default()
			}),
		)
		.await?;
		let win_path = String::from_utf8_lossy(&win_path_output).trim().to_string();
		if win_path.is_empty() {
			return None;
		}
		let escaped = win_path.replace('\'', "''");
		let script =
			format!("Set-Clipboard -Value ([System.IO.File]::ReadAllText('{escaped}', [System.Text.Encoding]::UTF8))");
		run_clipboard_command(
			"powershell.exe",
			&["-NoProfile", "-Command", &script],
			Some(&ClipboardCommandOptions {
				timeout_ms: Some(5000),
				..Default::default()
			}),
		)
		.await
	}
	.await
	.is_some();
	let _ = fs::remove_file(&tmp_file);
	result
}

async fn run_command_with_input(command: &str, args: &[&str], input: &str) -> bool {
	run_clipboard_command(
		command,
		args,
		Some(&ClipboardCommandOptions {
			input: Some(input.as_bytes().to_vec()),
			timeout_ms: Some(5000),
			..Default::default()
		}),
	)
	.await
	.is_some()
}

async fn native_get_text(platform: &str) -> Option<String> {
	let options = ClipboardCommandOptions {
		timeout_ms: Some(5000),
		..Default::default()
	};
	let bytes = match platform {
		"darwin" => run_clipboard_command("pbpaste", &[], Some(&options)).await,
		"win32" => {
			run_clipboard_command(
				"powershell.exe",
				&["-NoProfile", "-Command", "Get-Clipboard -Raw"],
				Some(&options),
			)
			.await
		}
		_ => None,
	};
	bytes.and_then(|bytes| {
		let text = String::from_utf8_lossy(&bytes).to_string();
		(!text.is_empty()).then_some(text)
	})
}

async fn native_set_text(platform: &str, text: &str) -> bool {
	match platform {
		"darwin" => run_command_with_input("pbcopy", &[], text).await,
		_ => false,
	}
}

/// Read plain text from the system clipboard.
pub async fn read_clipboard_text() -> Option<String> {
	let platform = node_platform();
	let mut commands: Vec<(&str, Vec<&str>)> = Vec::new();
	// Termux reports platform "android", not "linux" (#10391).
	if std::env::var("TERMUX_VERSION").is_ok() {
		commands.push(("termux-clipboard-get", Vec::new()));
	}
	if platform == "linux" {
		if std::env::var("WAYLAND_DISPLAY").is_ok() {
			commands.push(("wl-paste", vec!["--no-newline", "--type", "text"]));
		}
		if std::env::var("DISPLAY").is_ok() {
			commands.push(("xclip", vec!["-selection", "clipboard", "-out"]));
			commands.push(("xsel", vec!["--clipboard", "--output"]));
		}
	}
	for (command, args) in commands {
		let options = ClipboardCommandOptions {
			timeout_ms: Some(5000),
			..Default::default()
		};
		if let Some(bytes) = run_clipboard_command(command, &args, Some(&options)).await {
			let text = String::from_utf8_lossy(&bytes).to_string();
			return (!text.is_empty()).then_some(text);
		}
	}
	native_get_text(platform).await
}

/// Read file paths, such as Finder file copies, from the native clipboard.
pub async fn read_clipboard_file_paths() -> Option<Vec<String>> {
	let platform = node_platform();
	let options = ClipboardCommandOptions {
		timeout_ms: Some(5000),
		..Default::default()
	};
	let output = match platform {
		"darwin" => {
			let script = "set outText to \"\"\ntry\n\tset theItems to (the clipboard as list)\n\trepeat with anItem in theItems\n\t\ttry\n\t\t\tset outText to outText & (POSIX path of anItem) & linefeed\n\t\tend try\n\tend repeat\nend try\nreturn outText";
			run_clipboard_command("osascript", &["-e", script], Some(&options)).await
		}
		"win32" => {
			let script = "Add-Type -AssemblyName System.Windows.Forms; $files = [System.Windows.Forms.Clipboard]::GetFileDropList(); if ($files -and $files.Count -gt 0) { $files | ForEach-Object { Write-Output $_ } }";
			run_clipboard_command("powershell.exe", &["-NoProfile", "-Command", script], Some(&options)).await
		}
		_ => None,
	}?;
	let paths: Vec<String> = String::from_utf8_lossy(&output)
		.lines()
		.map(str::trim)
		.filter(|line| !line.is_empty())
		.map(str::to_string)
		.collect();
	(!paths.is_empty()).then_some(paths)
}

/// Copy text to the system clipboard.
pub async fn copy_to_clipboard(text: &str) -> Result<(), String> {
	let platform = node_platform();
	let env = |name: &str| std::env::var(name).ok();
	let mut copied = false;
	// Direct writes precede OSC 52 so the terminal cannot race the native writer.
	if platform != "linux" && native_set_text(platform, text).await {
		copied = true;
	}
	if !copied {
		let mut commands: Vec<(&str, Vec<&str>)> = Vec::new();
		if platform == "darwin" {
			commands.push(("pbcopy", Vec::new()));
		} else if platform == "win32" {
			commands.push(("clip", Vec::new()));
		} else {
			if env("TERMUX_VERSION").is_some() {
				commands.push(("termux-clipboard-set", Vec::new()));
			}
			if env("WAYLAND_DISPLAY").is_some() {
				commands.push(("wl-copy", vec!["-t", "text/plain"]));
			}
			if env("DISPLAY").is_some() {
				commands.push(("xclip", vec!["-selection", "clipboard"]));
				commands.push(("xsel", vec!["--clipboard", "--input"]));
			}
		}
		for (command, args) in commands {
			if run_command_with_input(command, &args, text).await {
				copied = true;
				break;
			}
		}
	}
	let mut osc52_emitted = false;
	if !copied && is_wsl_with_env(platform, env) {
		// Windows Terminal supports OSC 52; prefer it over the slower PowerShell round trip.
		if env("WT_SESSION").is_some() {
			osc52_emitted = emit_osc52(text);
		}
		copied = osc52_emitted || copy_via_windows_clipboard(text).await;
	}
	// OSC 52 cannot be verified, so a desktop session with a display reports the failure
	// instead (#9618). Without a display the terminal is the only clipboard route.
	let headless = platform == "linux"
		&& env("DISPLAY").is_none()
		&& env("WAYLAND_DISPLAY").is_none()
		&& env("TERMUX_VERSION").is_none();
	let mut oversized = false;
	if !osc52_emitted && (is_remote_session() || (!copied && headless)) {
		if emit_osc52(text) {
			copied = true;
		} else {
			oversized = true;
		}
	}
	if copied {
		return Ok(());
	}
	if oversized {
		return Err("Clipboard unavailable: text exceeds the OSC 52 size limit".to_string());
	}
	if env("TERMUX_VERSION").is_some() {
		return Err("Clipboard unavailable: install the Termux:API app and `termux-api` package".to_string());
	}
	if platform == "linux" {
		if env("WAYLAND_DISPLAY").is_some() {
			return Err(
				"Clipboard unavailable: install `wl-clipboard` (`wl-copy`) or check Wayland access".to_string(),
			);
		}
		if env("DISPLAY").is_some() {
			return Err("Clipboard unavailable: install `xclip` or `xsel`, or check X11 access".to_string());
		}
	}
	Err("Clipboard unavailable".to_string())
}

#[cfg(test)]
mod tests {
	use super::*;

	#[test]
	fn remote_session_detection_checks_ssh_mosh_and_flag() {
		assert!(is_remote_session_with(
			&|name| (name == "SSH_CONNECTION").then(|| "x".into())
		));
		assert!(is_remote_session_with(
			&|name| (name == "MOSH_CONNECTION").then(|| "x".into())
		));
		assert!(is_remote_session_with(
			&|name| (name == "RUSTY_CLIPBOARD_OSC52").then(|| "1".into())
		));
		assert!(!is_remote_session_with(
			&|name| (name == "RUSTY_CLIPBOARD_OSC52").then(|| "0".into())
		));
		assert!(!is_remote_session_with(&|_| None));
	}

	#[test]
	fn osc52_encodes_text_and_enforces_size_limit() {
		let mut out = Vec::new();
		assert!(emit_osc52_to(&mut out, "hi"));
		assert_eq!(String::from_utf8(out).unwrap(), "\x1b]52;c;aGk=\x07");
		let too_large = "a".repeat(MAX_OSC52_ENCODED_LENGTH);
		assert!(osc52_payload(&too_large).is_none());
		assert!(osc52_payload(&"a".repeat(MAX_OSC52_ENCODED_LENGTH / 4 * 3)).is_some());
	}
}
