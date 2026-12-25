//! Port of `packages/coding-agent/src/utils/tools-manager.ts`.

use std::path::{Path, PathBuf};
use std::process::{Command as StdCommand, Stdio};
use std::time::{SystemTime, UNIX_EPOCH};

use rusty_ai::types::{ClientIdentity, UserAgentMode};
use rusty_ai::utils::identity::format_user_agent;
use url::Url;

use crate::config::{VERSION, get_bin_dir};
use crate::utils::clipboard::node_platform;
use crate::utils::management_http::{FetchInit, FetchRetryOptions, fetch_with_retry};

const NETWORK_TIMEOUT_MS: f64 = 10_000.0;
const DOWNLOAD_TIMEOUT_MS: f64 = 120_000.0;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ToolStatusKind {
	Info,
	Warning,
}

impl ToolStatusKind {
	pub fn as_str(self) -> &'static str {
		match self {
			Self::Info => "info",
			Self::Warning => "warning",
		}
	}
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ToolStatus {
	pub kind: ToolStatusKind,
	pub message: String,
}

struct ToolConfig {
	name: &'static str,
	repo: &'static str,
	binary_name: &'static str,
	system_binary_names: &'static [&'static str],
	asset_name: fn(&str, &str) -> String,
	url_tag_prefix: &'static str,
}

const FD_SYSTEM_NAMES: &[&str] = &["fd", "fdfind"];
const RG_SYSTEM_NAMES: &[&str] = &["rg"];

fn fd_asset_name(version: &str, target: &str) -> String {
	format!("fd-v{version}-{target}")
}

fn rg_asset_name(version: &str, target: &str) -> String {
	format!("ripgrep-{version}-{target}")
}

fn tool_config(tool: &str) -> Option<ToolConfig> {
	match tool {
		"fd" => Some(ToolConfig {
			name: "fd",
			repo: "sharkdp/fd",
			binary_name: "fd",
			system_binary_names: FD_SYSTEM_NAMES,
			asset_name: fd_asset_name,
			url_tag_prefix: "v",
		}),
		"rg" => Some(ToolConfig {
			name: "ripgrep",
			repo: "BurntSushi/ripgrep",
			binary_name: "rg",
			system_binary_names: RG_SYSTEM_NAMES,
			asset_name: rg_asset_name,
			url_tag_prefix: "",
		}),
		_ => None,
	}
}

fn is_offline_mode_enabled() -> bool {
	let Ok(value) = std::env::var("RUSTY_OFFLINE") else {
		return false;
	};
	if value.is_empty() {
		return false;
	}
	value == "1" || value.eq_ignore_ascii_case("true") || value.eq_ignore_ascii_case("yes")
}

fn node_arch() -> &'static str {
	match std::env::consts::ARCH {
		"x86_64" => "x64",
		"aarch64" => "arm64",
		"x86" => "ia32",
		"arm" => "arm",
		other => other,
	}
}

fn get_release_target(platform: &str, architecture: &str) -> Option<String> {
	let arch = match architecture {
		"arm64" => "aarch64",
		"x64" => "x86_64",
		_ => return None,
	};
	match platform {
		"darwin" => Some(format!("{arch}-apple-darwin.tar.gz")),
		"linux" => Some(format!("{arch}-unknown-linux-musl.tar.gz")),
		"win32" => Some(format!("{arch}-pc-windows-msvc.zip")),
		_ => None,
	}
}

fn command_exists(command: &str) -> bool {
	StdCommand::new(command)
		.arg("--version")
		.stdin(Stdio::null())
		.stdout(Stdio::null())
		.stderr(Stdio::null())
		.status()
		.is_ok()
}

/// Get the path to a tool: the managed bin directory first, then system PATH by name.
pub fn get_tool_path(tool: &str) -> Option<String> {
	let config = tool_config(tool)?;
	let binary_name = if node_platform() == "win32" {
		format!("{}.exe", config.binary_name)
	} else {
		config.binary_name.to_string()
	};
	let local_path = Path::new(&get_bin_dir()).join(&binary_name);
	if local_path.exists() {
		return Some(local_path.to_string_lossy().into_owned());
	}
	for system_binary in config.system_binary_names {
		if command_exists(system_binary) {
			return Some((*system_binary).to_string());
		}
	}
	None
}

fn tools_user_agent() -> String {
	format_user_agent(Some(&ClientIdentity {
		user_agent: Some(UserAgentMode::Detailed),
		attribution: None,
		version: Some(VERSION.to_string()),
		client: Some(String::new()),
	}))
}

fn percent_decode(value: &str) -> String {
	let bytes = value.as_bytes();
	let mut out = Vec::with_capacity(bytes.len());
	let mut index = 0;
	while index < bytes.len() {
		if bytes[index] == b'%' && index + 2 < bytes.len() {
			let hex = std::str::from_utf8(&bytes[index + 1..index + 3]).ok();
			if let Some(byte) = hex.and_then(|hex| u8::from_str_radix(hex, 16).ok()) {
				out.push(byte);
				index += 3;
				continue;
			}
		}
		out.push(bytes[index]);
		index += 1;
	}
	String::from_utf8_lossy(&out).into_owned()
}

/// Resolve the latest release version from the release page redirect.
pub async fn get_latest_version(repo: &str) -> Result<String, String> {
	let response = fetch_with_retry(
		&format!("https://github.com/{repo}/releases/latest"),
		Some(&FetchInit {
			headers: vec![("User-Agent".to_string(), tools_user_agent())],
			redirect_manual: true,
			..Default::default()
		}),
		&FetchRetryOptions {
			timeout_ms: Some(NETWORK_TIMEOUT_MS),
			..Default::default()
		},
		None,
	)
	.await?;
	let status = response.status().as_u16();
	let location = response
		.headers()
		.get("location")
		.and_then(|value| value.to_str().ok())
		.map(str::to_string);
	drop(response);
	let Some(location) = location.filter(|_| (300..400).contains(&status)) else {
		return Err(format!(
			"Failed to resolve latest {repo} release: HTTP {status} without redirect"
		));
	};
	let parsed = Url::parse("https://github.com")
		.ok()
		.and_then(|base| base.join(&location).ok());
	let tag = parsed
		.as_ref()
		.and_then(|url| url.path_segments())
		.and_then(|mut segments| segments.next_back())
		.map(str::to_string);
	if tag.as_deref().is_none_or(str::is_empty) || !location.contains("/releases/tag/") {
		return Err(format!(
			"Failed to resolve latest {repo} release: unexpected redirect to {location}"
		));
	}
	let decoded = percent_decode(tag.as_deref().unwrap_or(""));
	Ok(decoded.strip_prefix('v').unwrap_or(&decoded).to_string())
}

async fn download_file(url: &str, dest: &Path) -> Result<(), String> {
	let response = fetch_with_retry(
		url,
		None,
		&FetchRetryOptions {
			timeout_ms: Some(DOWNLOAD_TIMEOUT_MS),
			..Default::default()
		},
		None,
	)
	.await?;
	if !response.status().is_success() {
		return Err(format!(
			"Download failed with HTTP {}: {url}",
			response.status().as_u16()
		));
	}
	let bytes = response.bytes().await.map_err(|error| error.to_string())?;
	if bytes.is_empty() {
		// A 200 response with no body is still written as an empty archive; extraction
		// reports the real failure.
	}
	tokio::fs::write(dest, &bytes).await.map_err(|error| error.to_string())
}

fn find_binary_recursively(root_dir: &Path, binary_file_name: &str) -> Option<PathBuf> {
	let mut stack = vec![root_dir.to_path_buf()];
	while let Some(current_dir) = stack.pop() {
		let Ok(entries) = std::fs::read_dir(&current_dir) else {
			continue;
		};
		for entry in entries.flatten() {
			let full_path = current_dir.join(entry.file_name());
			let file_type = entry.file_type().ok();
			if file_type.is_some_and(|file_type| file_type.is_file()) && entry.file_name() == binary_file_name {
				return Some(full_path);
			}
			if file_type.is_some_and(|file_type| file_type.is_dir()) {
				stack.push(full_path);
			}
		}
	}
	None
}

fn format_spawn_failure(output: Option<&std::process::Output>, error: Option<&std::io::Error>) -> String {
	if let Some(error) = error {
		return error.to_string();
	}
	if let Some(output) = output {
		let stderr = String::from_utf8_lossy(&output.stderr).trim().to_string();
		if !stderr.is_empty() {
			return stderr;
		}
		let stdout = String::from_utf8_lossy(&output.stdout).trim().to_string();
		if !stdout.is_empty() {
			return stdout;
		}
		return format!(
			"exit status {}",
			output
				.status
				.code()
				.map(|code| code.to_string())
				.unwrap_or_else(|| "unknown".to_string())
		);
	}
	"exit status unknown".to_string()
}

fn run_extraction_command(command: &str, args: &[String]) -> Option<String> {
	match StdCommand::new(command)
		.args(args)
		.stdin(Stdio::null())
		.stdout(Stdio::piped())
		.stderr(Stdio::piped())
		.output()
	{
		Ok(output) if output.status.success() => None,
		Ok(output) => Some(format!("{command}: {}", format_spawn_failure(Some(&output), None))),
		Err(error) => Some(format!("{command}: {}", format_spawn_failure(None, Some(&error)))),
	}
}

fn extract_tar_gz_archive(archive_path: &Path, extract_dir: &Path, asset_name: &str) -> Result<(), String> {
	let args = vec![
		"xzf".to_string(),
		archive_path.to_string_lossy().into_owned(),
		"-C".to_string(),
		extract_dir.to_string_lossy().into_owned(),
	];
	if let Some(failure) = run_extraction_command("tar", &args) {
		return Err(format!("Failed to extract {asset_name}: {failure}"));
	}
	Ok(())
}

fn get_windows_tar_command() -> String {
	if let Ok(system_root) = std::env::var("SystemRoot") {
		let system_tar = Path::new(&system_root).join("System32").join("tar.exe");
		if system_tar.exists() {
			return system_tar.to_string_lossy().into_owned();
		}
	}
	"tar.exe".to_string()
}

fn extract_zip_archive(archive_path: &Path, extract_dir: &Path, asset_name: &str) -> Result<(), String> {
	let archive = archive_path.to_string_lossy().into_owned();
	let destination = extract_dir.to_string_lossy().into_owned();
	let mut failures = Vec::new();
	if node_platform() == "win32" {
		let args = vec!["xf".to_string(), archive.clone(), "-C".to_string(), destination.clone()];
		if let Some(failure) = run_extraction_command(&get_windows_tar_command(), &args) {
			failures.push(failure);
		} else {
			return Ok(());
		}
		let script = "& { param($archive, $destination) $ErrorActionPreference = 'Stop'; Expand-Archive -LiteralPath $archive -DestinationPath $destination -Force }";
		let args = vec![
			"-NoLogo".to_string(),
			"-NoProfile".to_string(),
			"-NonInteractive".to_string(),
			"-ExecutionPolicy".to_string(),
			"Bypass".to_string(),
			"-Command".to_string(),
			script.to_string(),
			archive,
			destination,
		];
		if let Some(failure) = run_extraction_command("powershell.exe", &args) {
			failures.push(failure);
		} else {
			return Ok(());
		}
	} else {
		let args = vec!["-q".to_string(), archive.clone(), "-d".to_string(), destination.clone()];
		if let Some(failure) = run_extraction_command("unzip", &args) {
			failures.push(failure);
		} else {
			return Ok(());
		}
		let args = vec!["xf".to_string(), archive, "-C".to_string(), destination];
		if let Some(failure) = run_extraction_command("tar", &args) {
			failures.push(failure);
		} else {
			return Ok(());
		}
	}
	Err(format!("Failed to extract {asset_name}: {}", failures.join("; ")))
}

async fn download_tool(tool: &str) -> Result<String, String> {
	let config = tool_config(tool).ok_or_else(|| format!("Unknown tool: {tool}"))?;
	let plat = node_platform();
	let architecture = node_arch();
	let target =
		get_release_target(plat, architecture).ok_or_else(|| format!("Unsupported platform: {plat}/{architecture}"))?;
	let version = if tool == "fd" && plat == "darwin" && architecture == "x64" {
		"10.3.0".to_string()
	} else {
		get_latest_version(config.repo).await?
	};
	let asset_name = (config.asset_name)(&version, &target);
	let tools_dir = PathBuf::from(get_bin_dir());
	std::fs::create_dir_all(&tools_dir).map_err(|error| error.to_string())?;
	let download_url = format!(
		"https://github.com/{}/releases/download/{}{}/{}",
		config.repo, config.url_tag_prefix, version, asset_name
	);
	let archive_path = tools_dir.join(&asset_name);
	let binary_ext = if plat == "win32" { ".exe" } else { "" };
	let binary_path = tools_dir.join(format!("{}{}", config.binary_name, binary_ext));
	download_file(&download_url, &archive_path).await?;
	let stamp = SystemTime::now()
		.duration_since(UNIX_EPOCH)
		.unwrap_or_default()
		.as_millis();
	let extract_dir = tools_dir.join(format!(
		"extract_tmp_{}_{}_{}_{:x}",
		config.binary_name,
		std::process::id(),
		stamp,
		rand::random::<u32>()
	));
	std::fs::create_dir_all(&extract_dir).map_err(|error| error.to_string())?;
	let outcome = (|| -> Result<(), String> {
		if asset_name.ends_with(".tar.gz") {
			extract_tar_gz_archive(&archive_path, &extract_dir, &asset_name)?;
		} else if asset_name.ends_with(".zip") {
			extract_zip_archive(&archive_path, &extract_dir, &asset_name)?;
		} else {
			return Err(format!("Unsupported archive format: {asset_name}"));
		}
		let binary_file_name = format!("{}{}", config.binary_name, binary_ext);
		let extracted_dir_name = asset_name
			.strip_suffix(".tar.gz")
			.or_else(|| asset_name.strip_suffix(".zip"))
			.unwrap_or(&asset_name);
		let extracted_dir = extract_dir.join(extracted_dir_name);
		let candidates = [
			extracted_dir.join(&binary_file_name),
			extract_dir.join(&binary_file_name),
		];
		let mut extracted_binary = candidates.into_iter().find(|candidate| candidate.exists());
		if extracted_binary.is_none() {
			extracted_binary = find_binary_recursively(&extract_dir, &binary_file_name);
		}
		let Some(extracted_binary) = extracted_binary else {
			return Err(format!(
				"Binary not found in archive: expected {binary_file_name} under {}",
				extract_dir.to_string_lossy()
			));
		};
		std::fs::rename(&extracted_binary, &binary_path).map_err(|error| error.to_string())?;
		if plat != "win32" {
			#[cfg(unix)]
			{
				use std::os::unix::fs::PermissionsExt;
				std::fs::set_permissions(&binary_path, std::fs::Permissions::from_mode(0o755))
					.map_err(|error| error.to_string())?;
			}
		}
		Ok(())
	})();
	let _ = std::fs::remove_file(&archive_path);
	let _ = std::fs::remove_dir_all(&extract_dir);
	outcome?;
	Ok(binary_path.to_string_lossy().into_owned())
}

/// Ensure a tool is available, downloading if necessary.
///
/// Returns the tool path, or `None` if unavailable. Status messages are delivered through
/// `on_status`.
pub async fn ensure_tool(tool: &str, on_status: Option<&dyn Fn(ToolStatus)>) -> Option<String> {
	let existing_path = get_tool_path(tool);
	if existing_path.is_some() {
		return existing_path;
	}
	let report = |kind: ToolStatusKind, message: String| {
		if let Some(on_status) = on_status {
			on_status(ToolStatus { kind, message });
		}
	};
	let config = tool_config(tool)?;
	if is_offline_mode_enabled() {
		report(
			ToolStatusKind::Warning,
			format!("{} not found. Offline mode enabled, skipping download.", config.name),
		);
		return None;
	}
	let plat = node_platform();
	let architecture = node_arch();
	if plat == "android" {
		let package = if tool == "fd" { "fd" } else { "ripgrep" };
		report(
			ToolStatusKind::Warning,
			format!("{} not found. Install with: pkg install {package}", config.name),
		);
		return None;
	}
	if get_release_target(plat, architecture).is_none() {
		report(
			ToolStatusKind::Warning,
			format!(
				"{} not found. Automatic download is not supported on {plat}/{architecture}. Install {} with your system package manager.",
				config.name, config.name
			),
		);
		return None;
	}
	report(
		ToolStatusKind::Info,
		format!("{} not found. Downloading...", config.name),
	);
	match download_tool(tool).await {
		Ok(path) => {
			report(ToolStatusKind::Info, format!("{} installed to {path}", config.name));
			Some(path)
		}
		Err(error) => {
			report(
				ToolStatusKind::Warning,
				format!("Failed to download {}: {error}", config.name),
			);
			None
		}
	}
}

#[cfg(test)]
mod tests {
	use super::*;

	#[test]
	fn maps_release_targets_for_supported_platforms_and_archs() {
		assert_eq!(
			get_release_target("linux", "x64").as_deref(),
			Some("x86_64-unknown-linux-musl.tar.gz")
		);
		assert_eq!(
			get_release_target("darwin", "arm64").as_deref(),
			Some("aarch64-apple-darwin.tar.gz")
		);
		assert_eq!(
			get_release_target("win32", "x64").as_deref(),
			Some("x86_64-pc-windows-msvc.zip")
		);
		assert_eq!(get_release_target("linux", "arm"), None);
		assert_eq!(get_release_target("freebsd", "x64"), None);
	}

	#[test]
	fn decodes_tag_names_and_strips_v() {
		assert_eq!(percent_decode("v10.3.0%2B1"), "v10.3.0+1");
		assert_eq!(percent_decode("%E2%9C%93"), "✓");
		assert_eq!(percent_decode("bad%"), "bad%");
	}

	#[test]
	fn finds_binary_recursively_and_detects_commands() {
		let dir = std::env::temp_dir().join(format!("rusty-tools-{}", rand::random::<u64>()));
		let nested = dir.join("a").join("b");
		std::fs::create_dir_all(&nested).unwrap();
		std::fs::write(nested.join("fd"), "x").unwrap();
		assert_eq!(find_binary_recursively(&dir, "fd"), Some(nested.join("fd")));
		assert!(command_exists("sh"));
		assert!(!command_exists("rusty-no-such-tool"));
		let _ = std::fs::remove_dir_all(&dir);
	}
}
