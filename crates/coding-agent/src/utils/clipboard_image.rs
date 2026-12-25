//! Port of `packages/coding-agent/src/utils/clipboard-image.ts`.
//!
//! The reference reads images from the native clipboard addon on macOS/Windows
//! and falls back to platform commands on Linux/WSL. The `rusty_tui` native
//! clipboard trait currently exposes no operations, so the default native
//! backend reports itself unavailable; command paths (wl-paste/xclip/PowerShell)
//! are fully ported. Backends are injectable for tests and future native addons.

use std::fs;

use async_trait::async_trait;

use crate::utils::clipboard::node_platform;
use crate::utils::clipboard_command::{ClipboardCommandOptions, run_clipboard_command};
use crate::utils::mime::detect_supported_image_mime_type;
use crate::utils::photon::{decode_rgba, encode_png, load_photon};
use crate::utils::wsl::is_wsl_with_env;

const SUPPORTED_IMAGE_MIME_TYPES: [&str; 4] = ["image/png", "image/jpeg", "image/webp", "image/gif"];

const DEFAULT_LIST_TIMEOUT_MS: u64 = 1000;
const DEFAULT_POWERSHELL_TIMEOUT_MS: u64 = 5000;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ClipboardImage {
	pub bytes: Vec<u8>,
	pub mime_type: String,
}

/// Whether a session uses Wayland, judged from environment variables.
pub fn is_wayland_session_with(env: &impl Fn(&str) -> Option<String>) -> bool {
	env("WAYLAND_DISPLAY").is_some_and(|value| !value.is_empty())
		|| env("XDG_SESSION_TYPE").as_deref() == Some("wayland")
}

pub fn is_wayland_session() -> bool {
	is_wayland_session_with(&|name| std::env::var(name).ok())
}

pub fn base_mime_type(mime_type: &str) -> String {
	mime_type.split(';').next().unwrap_or(mime_type).trim().to_lowercase()
}

pub fn extension_for_image_mime_type(mime_type: &str) -> Option<&'static str> {
	match base_mime_type(mime_type).as_str() {
		"image/png" => Some("png"),
		"image/jpeg" => Some("jpg"),
		"image/webp" => Some("webp"),
		"image/gif" => Some("gif"),
		_ => None,
	}
}

fn select_preferred_image_mime_type(mime_types: &[String]) -> Option<String> {
	let normalized: Vec<(&str, String)> = mime_types
		.iter()
		.map(|raw| raw.trim())
		.filter(|raw| !raw.is_empty())
		.map(|raw| (raw, base_mime_type(raw)))
		.collect();

	for preferred in SUPPORTED_IMAGE_MIME_TYPES {
		if let Some((raw, _)) = normalized.iter().find(|(_, base)| base == preferred) {
			return Some((*raw).to_string());
		}
	}

	normalized
		.into_iter()
		.find(|(_, base)| base.starts_with("image/"))
		.map(|(raw, _)| raw.to_string())
}

fn is_supported_image_mime_type(mime_type: &str) -> bool {
	let base = base_mime_type(mime_type);
	SUPPORTED_IMAGE_MIME_TYPES.contains(&base.as_str())
}

#[async_trait]
pub trait ClipboardCommandRunner: Send + Sync {
	async fn run(&self, command: &str, args: &[&str], options: Option<&ClipboardCommandOptions>) -> Option<Vec<u8>>;
}

#[derive(Debug, Clone, Copy, Default)]
pub struct DefaultClipboardCommandRunner;

#[async_trait]
impl ClipboardCommandRunner for DefaultClipboardCommandRunner {
	async fn run(&self, command: &str, args: &[&str], options: Option<&ClipboardCommandOptions>) -> Option<Vec<u8>> {
		run_clipboard_command(command, args, options).await
	}
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum NativeClipboardResult {
	Image(Vec<u8>),
	NoImage,
	Unavailable,
}

#[async_trait]
pub trait NativeClipboardImageReader: Send + Sync {
	async fn get_image(&self) -> Result<NativeClipboardResult, String>;
}

#[derive(Debug, Clone, Copy, Default)]
pub struct DefaultNativeClipboardImageReader;

#[async_trait]
impl NativeClipboardImageReader for DefaultNativeClipboardImageReader {
	async fn get_image(&self) -> Result<NativeClipboardResult, String> {
		match node_platform() {
			"darwin" => Ok(read_macos_clipboard_image().await),
			"win32" => Ok(read_windows_clipboard_image().await),
			_ => Ok(NativeClipboardResult::Unavailable),
		}
	}
}

fn native_temp_path(prefix: &str, extension: &str) -> std::path::PathBuf {
	let id = format!("{:x}{:x}", rand::random::<u64>(), rand::random::<u64>());
	std::env::temp_dir().join(format!("{prefix}-{id}{extension}"))
}

async fn read_macos_clipboard_image() -> NativeClipboardResult {
	let tmp_file = native_temp_path("rusty-macos-clip", ".png");
	let path_string = tmp_file.to_string_lossy().into_owned();
	let escaped = path_string.replace('\\', "\\\\").replace('"', "\\\"");
	let script = format!(
		"try\n\tset img to the clipboard as «class PNGf»\non error\n\treturn \"empty\"\nend try\ntry\n\tset f to open for access POSIX file \"{escaped}\" with write permission\n\twrite img to f\n\tclose access f\n\treturn \"ok\"\non error\n\ttry\n\t\tclose access f\n\tend try\n\treturn \"empty\"\nend try"
	);
	let result = run_clipboard_command(
		"osascript",
		&["-e", script.as_str()],
		Some(&ClipboardCommandOptions {
			timeout_ms: Some(DEFAULT_POWERSHELL_TIMEOUT_MS),
			..Default::default()
		}),
	)
	.await;
	let Some(output) = result else {
		let _ = fs::remove_file(&tmp_file);
		return NativeClipboardResult::Unavailable;
	};
	if String::from_utf8_lossy(&output).trim() != "ok" {
		let _ = fs::remove_file(&tmp_file);
		return NativeClipboardResult::NoImage;
	}
	let bytes = fs::read(&tmp_file).ok().filter(|bytes| !bytes.is_empty());
	let _ = fs::remove_file(&tmp_file);
	match bytes {
		Some(bytes) => NativeClipboardResult::Image(bytes),
		None => NativeClipboardResult::NoImage,
	}
}

async fn read_windows_clipboard_image() -> NativeClipboardResult {
	let tmp_file = native_temp_path("rusty-windows-clip", ".png");
	let path_string = tmp_file.to_string_lossy().into_owned();
	let escaped = path_string.replace('\'', "''");
	let script = format!(
		"Add-Type -AssemblyName System.Windows.Forms; Add-Type -AssemblyName System.Drawing; $path = '{escaped}'; $img = [System.Windows.Forms.Clipboard]::GetImage(); if ($img) {{ $img.Save($path, [System.Drawing.Imaging.ImageFormat]::Png); Write-Output 'ok' }} else {{ Write-Output 'empty' }}"
	);
	let result = run_clipboard_command(
		"powershell.exe",
		&["-NoProfile", "-Command", script.as_str()],
		Some(&ClipboardCommandOptions {
			timeout_ms: Some(DEFAULT_POWERSHELL_TIMEOUT_MS),
			..Default::default()
		}),
	)
	.await;
	let Some(output) = result else {
		let _ = fs::remove_file(&tmp_file);
		return NativeClipboardResult::Unavailable;
	};
	if String::from_utf8_lossy(&output).trim() != "ok" {
		let _ = fs::remove_file(&tmp_file);
		return NativeClipboardResult::NoImage;
	}
	let bytes = fs::read(&tmp_file).ok().filter(|bytes| !bytes.is_empty());
	let _ = fs::remove_file(&tmp_file);
	match bytes {
		Some(bytes) => NativeClipboardResult::Image(bytes),
		None => NativeClipboardResult::NoImage,
	}
}

pub type ClipboardEnvFn<'a> = &'a (dyn Fn(&str) -> Option<String> + Send + Sync);
pub type ClipboardCommandRunnerRef<'a> = &'a (dyn ClipboardCommandRunner + Send + Sync);
pub type NativeClipboardImageReaderRef<'a> = &'a (dyn NativeClipboardImageReader + Send + Sync);

#[derive(Default)]
pub struct ReadClipboardImageOptions<'a> {
	pub env: Option<ClipboardEnvFn<'a>>,
	pub platform: Option<&'a str>,
	pub commands: Option<ClipboardCommandRunnerRef<'a>>,
	pub native: Option<NativeClipboardImageReaderRef<'a>>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum BackendRead {
	Image(ClipboardImage),
	NoImage,
	Unavailable,
}

fn split_types(bytes: &[u8]) -> Vec<String> {
	String::from_utf8_lossy(bytes)
		.lines()
		.map(str::trim)
		.filter(|line| !line.is_empty())
		.map(String::from)
		.collect()
}

async fn read_via_wl_paste(commands: &(dyn ClipboardCommandRunner + Send + Sync)) -> BackendRead {
	let list = commands
		.run(
			"wl-paste",
			&["--list-types"],
			Some(&ClipboardCommandOptions {
				timeout_ms: Some(DEFAULT_LIST_TIMEOUT_MS),
				..Default::default()
			}),
		)
		.await;
	let Some(list) = list else {
		return BackendRead::Unavailable;
	};

	let types = split_types(&list);
	let Some(selected_type) = select_preferred_image_mime_type(&types) else {
		return BackendRead::NoImage;
	};

	let data = commands
		.run("wl-paste", &["--type", selected_type.as_str(), "--no-newline"], None)
		.await;
	let Some(data) = data else {
		return BackendRead::Unavailable;
	};
	if data.is_empty() {
		return BackendRead::NoImage;
	}

	BackendRead::Image(ClipboardImage {
		bytes: data,
		mime_type: base_mime_type(&selected_type),
	})
}

async fn read_via_xclip(commands: &(dyn ClipboardCommandRunner + Send + Sync)) -> BackendRead {
	let targets = commands
		.run(
			"xclip",
			&["-selection", "clipboard", "-t", "TARGETS", "-o"],
			Some(&ClipboardCommandOptions {
				timeout_ms: Some(DEFAULT_LIST_TIMEOUT_MS),
				..Default::default()
			}),
		)
		.await;
	let Some(targets) = targets else {
		return BackendRead::Unavailable;
	};

	let candidate_types = split_types(&targets);
	let Some(preferred) = select_preferred_image_mime_type(&candidate_types) else {
		return BackendRead::NoImage;
	};

	let data = commands
		.run(
			"xclip",
			&["-selection", "clipboard", "-t", preferred.as_str(), "-o"],
			None,
		)
		.await;
	let Some(data) = data else {
		return BackendRead::Unavailable;
	};
	if data.is_empty() {
		return BackendRead::NoImage;
	}

	BackendRead::Image(ClipboardImage {
		bytes: data,
		mime_type: base_mime_type(&preferred),
	})
}

/// On WSL, PowerShell can read the Windows clipboard directly when Linux clipboard tools cannot.
async fn read_via_powershell(commands: &(dyn ClipboardCommandRunner + Send + Sync)) -> Option<ClipboardImage> {
	let id = format!("{:x}{:x}", rand::random::<u64>(), rand::random::<u64>());
	let tmp_file = std::env::temp_dir().join(format!("rusty-wsl-clip-{id}.png"));
	let tmp_path = tmp_file.to_string_lossy().into_owned();

	let result = async {
		let win_path_result = commands
			.run(
				"wslpath",
				&["-w", tmp_path.as_str()],
				Some(&ClipboardCommandOptions {
					timeout_ms: Some(DEFAULT_LIST_TIMEOUT_MS),
					..Default::default()
				}),
			)
			.await?;
		let win_path = String::from_utf8_lossy(&win_path_result).trim().to_string();
		if win_path.is_empty() {
			return None;
		}

		let ps_quoted_win_path = win_path.replace('\'', "''");
		let ps_script = [
			"Add-Type -AssemblyName System.Windows.Forms".to_string(),
			"Add-Type -AssemblyName System.Drawing".to_string(),
			format!("$path = '{ps_quoted_win_path}'"),
			"$img = [System.Windows.Forms.Clipboard]::GetImage()".to_string(),
			"if ($img) { $img.Save($path, [System.Drawing.Imaging.ImageFormat]::Png); Write-Output 'ok' } else { Write-Output 'empty' }".to_string(),
		]
		.join("; ");

		let result = commands
			.run(
				"powershell.exe",
				&["-NoProfile", "-Command", ps_script.as_str()],
				Some(&ClipboardCommandOptions {
					timeout_ms: Some(DEFAULT_POWERSHELL_TIMEOUT_MS),
					..Default::default()
				}),
			)
			.await?;
		let output = String::from_utf8_lossy(&result).trim().to_string();
		if output != "ok" {
			return None;
		}

		let bytes = fs::read(&tmp_file).ok()?;
		if bytes.is_empty() {
			return None;
		}
		Some(ClipboardImage {
			bytes,
			mime_type: String::from("image/png"),
		})
	}
	.await;

	let _ = fs::remove_file(&tmp_file);
	result
}

async fn read_via_native(native: &(dyn NativeClipboardImageReader + Send + Sync)) -> Result<BackendRead, String> {
	match native.get_image().await? {
		NativeClipboardResult::Unavailable => Ok(BackendRead::Unavailable),
		NativeClipboardResult::NoImage => Ok(BackendRead::NoImage),
		NativeClipboardResult::Image(bytes) => {
			if bytes.is_empty() {
				return Ok(BackendRead::NoImage);
			}
			let mime_type = detect_supported_image_mime_type(&bytes)
				.unwrap_or("application/octet-stream")
				.to_string();
			Ok(BackendRead::Image(ClipboardImage { bytes, mime_type }))
		}
	}
}

fn convert_raw_to_png(bytes: &[u8]) -> Option<Vec<u8>> {
	load_photon()?;
	let image = decode_rgba(bytes).ok()?;
	encode_png(&image).ok()
}

pub async fn read_clipboard_image(
	options: Option<ReadClipboardImageOptions<'_>>,
) -> Result<Option<ClipboardImage>, String> {
	let default_commands = DefaultClipboardCommandRunner;
	let default_native = DefaultNativeClipboardImageReader;
	let default_env = |name: &str| std::env::var(name).ok();

	let options = options.unwrap_or_default();
	let env = options.env.unwrap_or(&default_env);
	let platform: &str = match options.platform {
		Some(platform) => platform,
		None => node_platform(),
	};
	let commands = options.commands.unwrap_or(&default_commands);
	let native = options.native.unwrap_or(&default_native);

	if env("TERMUX_VERSION").is_some() {
		return Ok(None);
	}

	let image = if platform == "linux" {
		let wsl = is_wsl_with_env("linux", |name| env(name));
		let mut image = if is_wayland_session_with(&|name| env(name)) || wsl {
			read_via_wl_paste(commands).await
		} else {
			BackendRead::Unavailable
		};
		if matches!(image, BackendRead::Unavailable) {
			image = read_via_xclip(commands).await;
		}
		// Preserve Linux's empty/unavailable distinction if Windows has no image.
		if !matches!(image, BackendRead::Image(_))
			&& wsl && let Some(powershell_image) = read_via_powershell(commands).await
		{
			image = BackendRead::Image(powershell_image);
		}
		if matches!(image, BackendRead::Unavailable) {
			image = read_via_native(native).await?;
		}
		image
	} else {
		read_via_native(native).await?
	};

	let image = match image {
		BackendRead::Image(image) => image,
		_ => return Ok(None),
	};

	// Convert unsupported formats (e.g., Windows DIB data wrapped as BMP) to PNG.
	if !is_supported_image_mime_type(&image.mime_type) {
		return Ok(convert_raw_to_png(&image.bytes).map(|png_bytes| ClipboardImage {
			bytes: png_bytes,
			mime_type: String::from("image/png"),
		}));
	}

	Ok(Some(image))
}

#[cfg(test)]
mod tests {
	use std::sync::{Arc, Mutex};

	use super::*;

	const PNG: &[u8] = &[
		0x89, 0x50, 0x4e, 0x47, 0x0d, 0x0a, 0x1a, 0x0a, 0, 0, 0, 13, 0x49, 0x48, 0x44, 0x52,
	];

	fn create_tiny_bmp_1x1_red_24bpp() -> Vec<u8> {
		let mut buffer = vec![0u8; 58];
		buffer[0] = b'B';
		buffer[1] = b'M';
		let len = buffer.len() as u32;
		buffer[2..6].copy_from_slice(&len.to_le_bytes());
		buffer[10..14].copy_from_slice(&54u32.to_le_bytes());
		buffer[14..18].copy_from_slice(&40u32.to_le_bytes());
		buffer[18..22].copy_from_slice(&1i32.to_le_bytes());
		buffer[22..26].copy_from_slice(&1i32.to_le_bytes());
		buffer[26..28].copy_from_slice(&1u16.to_le_bytes());
		buffer[28..30].copy_from_slice(&24u16.to_le_bytes());
		buffer[30..34].copy_from_slice(&0u32.to_le_bytes());
		buffer[34..38].copy_from_slice(&4u32.to_le_bytes());
		buffer[56] = 0xff;
		buffer
	}

	type CommandFn = dyn Fn(&str, &[&str]) -> Option<Vec<u8>> + Send + Sync;
	type NativeFn = dyn Fn() -> Result<NativeClipboardResult, String> + Send + Sync;
	type CommandCalls = Arc<Mutex<Vec<(String, Vec<String>)>>>;

	struct MockCommands {
		handler: Box<CommandFn>,
		calls: CommandCalls,
	}

	#[async_trait]
	impl ClipboardCommandRunner for MockCommands {
		async fn run(
			&self,
			command: &str,
			args: &[&str],
			_options: Option<&ClipboardCommandOptions>,
		) -> Option<Vec<u8>> {
			self.calls
				.lock()
				.unwrap()
				.push((command.to_string(), args.iter().map(|a| a.to_string()).collect()));
			(self.handler)(command, args)
		}
	}

	struct MockNative {
		handler: Box<NativeFn>,
		calls: Arc<Mutex<usize>>,
	}

	#[async_trait]
	impl NativeClipboardImageReader for MockNative {
		async fn get_image(&self) -> Result<NativeClipboardResult, String> {
			*self.calls.lock().unwrap() += 1;
			(self.handler)()
		}
	}

	fn mock_commands(
		handler: impl Fn(&str, &[&str]) -> Option<Vec<u8>> + Send + Sync + 'static,
	) -> (MockCommands, CommandCalls) {
		let calls = Arc::new(Mutex::new(Vec::new()));
		(
			MockCommands {
				handler: Box::new(handler),
				calls: calls.clone(),
			},
			calls,
		)
	}

	fn mock_native(
		handler: impl Fn() -> Result<NativeClipboardResult, String> + Send + Sync + 'static,
	) -> (MockNative, Arc<Mutex<usize>>) {
		let calls = Arc::new(Mutex::new(0));
		(
			MockNative {
				handler: Box::new(handler),
				calls: calls.clone(),
			},
			calls,
		)
	}

	#[tokio::test]
	async fn command_backends_stop_fallback_when_image_present() {
		for present in [true, false] {
			// Wayland
			let (commands, calls) = mock_commands(move |name, args| {
				assert_eq!(name, "wl-paste");
				if args.contains(&"--list-types") {
					Some(if present {
						b"text/plain\nimage/png\n".to_vec()
					} else {
						b"text/plain\n".to_vec()
					})
				} else {
					Some(PNG.to_vec())
				}
			});
			let (native, native_calls) = mock_native(|| Ok(NativeClipboardResult::Image(PNG.to_vec())));
			let env = |name: &str| match name {
				"WAYLAND_DISPLAY" => Some("1".to_string()),
				"DISPLAY" => Some(":0".to_string()),
				_ => None,
			};
			let result = read_clipboard_image(Some(ReadClipboardImageOptions {
				env: Some(&env),
				platform: Some("linux"),
				commands: Some(&commands),
				native: Some(&native),
			}))
			.await
			.unwrap();
			if present {
				assert_eq!(
					result,
					Some(ClipboardImage {
						bytes: PNG.to_vec(),
						mime_type: "image/png".into()
					})
				);
				assert_eq!(calls.lock().unwrap().len(), 2);
			} else {
				assert_eq!(result, None);
				assert_eq!(calls.lock().unwrap().len(), 1);
			}
			assert_eq!(*native_calls.lock().unwrap(), 0);

			// X11
			let (commands, calls) = mock_commands(move |name, args| {
				assert_eq!(name, "xclip");
				if args.contains(&"TARGETS") {
					Some(if present {
						b"text/plain\nimage/png\n".to_vec()
					} else {
						b"text/plain\n".to_vec()
					})
				} else {
					Some(PNG.to_vec())
				}
			});
			let (native, native_calls) = mock_native(|| Ok(NativeClipboardResult::Image(PNG.to_vec())));
			let env = |name: &str| (name == "DISPLAY").then(|| ":0".to_string());
			let result = read_clipboard_image(Some(ReadClipboardImageOptions {
				env: Some(&env),
				platform: Some("linux"),
				commands: Some(&commands),
				native: Some(&native),
			}))
			.await
			.unwrap();
			if present {
				assert_eq!(
					result,
					Some(ClipboardImage {
						bytes: PNG.to_vec(),
						mime_type: "image/png".into()
					})
				);
				assert_eq!(calls.lock().unwrap().len(), 2);
			} else {
				assert_eq!(result, None);
				assert_eq!(calls.lock().unwrap().len(), 1);
			}
			assert_eq!(*native_calls.lock().unwrap(), 0);
		}
	}

	#[tokio::test]
	async fn x11_does_not_probe_when_targets_fail_or_unadvertised() {
		let (commands, calls) = mock_commands(|_command, args| {
			if args.contains(&"TARGETS") {
				None
			} else {
				Some(b"hello".to_vec())
			}
		});
		let (native, native_calls) = mock_native(|| Ok(NativeClipboardResult::NoImage));
		let env = |name: &str| (name == "DISPLAY").then(|| ":0".to_string());
		let result = read_clipboard_image(Some(ReadClipboardImageOptions {
			env: Some(&env),
			platform: Some("linux"),
			commands: Some(&commands),
			native: Some(&native),
		}))
		.await
		.unwrap();
		assert_eq!(result, None);
		assert_eq!(calls.lock().unwrap().len(), 1);
		assert_eq!(calls.lock().unwrap()[0].0, "xclip");
		assert_eq!(*native_calls.lock().unwrap(), 1);

		let (commands, calls) = mock_commands(|_command, args| {
			if args.contains(&"TARGETS") {
				Some(b"image/png\n".to_vec())
			} else if args.contains(&"image/png") {
				None
			} else {
				Some(b"hello".to_vec())
			}
		});
		let (native, native_calls) = mock_native(|| Ok(NativeClipboardResult::NoImage));
		let result = read_clipboard_image(Some(ReadClipboardImageOptions {
			env: Some(&env),
			platform: Some("linux"),
			commands: Some(&commands),
			native: Some(&native),
		}))
		.await
		.unwrap();
		assert_eq!(result, None);
		assert_eq!(
			calls
				.lock()
				.unwrap()
				.iter()
				.map(|(_, a)| a[3].clone())
				.collect::<Vec<_>>(),
			vec!["TARGETS".to_string(), "image/png".to_string()]
		);
		assert_eq!(*native_calls.lock().unwrap(), 1);
	}

	#[tokio::test]
	async fn native_results_stop_fallback() {
		for bytes in [Some(PNG.to_vec()), None, Some(Vec::new())] {
			let (commands, calls) = mock_commands(|_, _| None);
			let value = bytes.clone();
			let (native, native_calls) = mock_native(move || {
				Ok(match &value {
					Some(bytes) if !bytes.is_empty() => NativeClipboardResult::Image(bytes.clone()),
					_ => NativeClipboardResult::NoImage,
				})
			});
			let env = |name: &str| (name == "DISPLAY").then(|| ":0".to_string());
			let result = read_clipboard_image(Some(ReadClipboardImageOptions {
				env: Some(&env),
				platform: Some("linux"),
				commands: Some(&commands),
				native: Some(&native),
			}))
			.await
			.unwrap();
			assert_eq!(
				result,
				bytes.filter(|bytes| !bytes.is_empty()).map(|bytes| ClipboardImage {
					bytes,
					mime_type: "image/png".into()
				})
			);
			assert_eq!(*native_calls.lock().unwrap(), 1);
			assert_eq!(calls.lock().unwrap().len(), 1);
		}
	}

	#[tokio::test]
	async fn wayland_falls_back_to_x11() {
		let (commands, calls) = mock_commands(|command, args| {
			if command == "wl-paste" {
				None
			} else if args.contains(&"TARGETS") {
				Some(b"image/png\n".to_vec())
			} else {
				Some(PNG.to_vec())
			}
		});
		let (native, native_calls) = mock_native(|| Ok(NativeClipboardResult::Unavailable));
		let env = |name: &str| (name == "WAYLAND_DISPLAY").then(|| "1".to_string());
		let result = read_clipboard_image(Some(ReadClipboardImageOptions {
			env: Some(&env),
			platform: Some("linux"),
			commands: Some(&commands),
			native: Some(&native),
		}))
		.await
		.unwrap();
		assert_eq!(
			result,
			Some(ClipboardImage {
				bytes: PNG.to_vec(),
				mime_type: "image/png".into()
			})
		);
		assert_eq!(calls.lock().unwrap().len(), 3);
		assert_eq!(*native_calls.lock().unwrap(), 0);
	}

	#[tokio::test]
	async fn wsl_tries_powershell_before_broken_native() {
		let tmp_file: Arc<Mutex<Option<String>>> = Arc::new(Mutex::new(None));
		let tmp_file_in = tmp_file.clone();
		let (commands, _calls) = mock_commands(move |command, args| match command {
			"wl-paste" | "xclip" => None,
			"wslpath" => {
				*tmp_file_in.lock().unwrap() = Some(args[1].to_string());
				Some(b"C:\\Users\\O'Hare\\clip.png\n".to_vec())
			}
			"powershell.exe" => {
				assert!(args[2].contains("$path = 'C:\\Users\\O''Hare\\clip.png'"));
				let tmp = tmp_file_in.lock().unwrap().clone().expect("wslpath called first");
				fs::write(tmp, PNG).unwrap();
				Some(b"ok\n".to_vec())
			}
			other => panic!("unexpected command: {other}"),
		});
		let (native, native_calls) = mock_native(|| Err("Broken X11 bridge".to_string()));
		let env = |name: &str| (name == "WSL_DISTRO_NAME").then(|| "Ubuntu".to_string());
		let result = read_clipboard_image(Some(ReadClipboardImageOptions {
			env: Some(&env),
			platform: Some("linux"),
			commands: Some(&commands),
			native: Some(&native),
		}))
		.await
		.unwrap();
		assert_eq!(
			result,
			Some(ClipboardImage {
				bytes: PNG.to_vec(),
				mime_type: "image/png".into()
			})
		);
		assert_eq!(*native_calls.lock().unwrap(), 0);
		assert!(
			tmp_file
				.lock()
				.unwrap()
				.as_ref()
				.is_some_and(|path| !std::path::Path::new(path).exists())
		);
	}

	#[tokio::test]
	async fn macos_and_windows_read_native_once() {
		for platform in ["darwin", "win32"] {
			for bytes in [Some(PNG.to_vec()), None, Some(Vec::new()), None] {
				let (commands, calls) = mock_commands(|_, _| Some(b"unexpected".to_vec()));
				let value = bytes.clone();
				let (native, native_calls) = mock_native(move || {
					Ok(match &value {
						Some(bytes) if !bytes.is_empty() => NativeClipboardResult::Image(bytes.clone()),
						_ => NativeClipboardResult::NoImage,
					})
				});
				let env = |_name: &str| None;
				let result = read_clipboard_image(Some(ReadClipboardImageOptions {
					env: Some(&env),
					platform: Some(platform),
					commands: Some(&commands),
					native: Some(&native),
				}))
				.await
				.unwrap();
				assert_eq!(
					result,
					bytes.filter(|bytes| !bytes.is_empty()).map(|bytes| ClipboardImage {
						bytes,
						mime_type: "image/png".into()
					})
				);
				assert_eq!(*native_calls.lock().unwrap(), 1);
				assert!(calls.lock().unwrap().is_empty());
			}
		}
	}

	#[tokio::test]
	async fn missing_native_helper_returns_none() {
		let (commands, calls) = mock_commands(|_, _| None);
		let (native, _) = mock_native(|| Ok(NativeClipboardResult::Unavailable));
		let env = |_name: &str| None;
		let result = read_clipboard_image(Some(ReadClipboardImageOptions {
			env: Some(&env),
			platform: Some("win32"),
			commands: Some(&commands),
			native: Some(&native),
		}))
		.await
		.unwrap();
		assert_eq!(result, None);
		assert!(calls.lock().unwrap().is_empty());
	}

	#[tokio::test]
	async fn native_transfer_errors_propagate_without_fallback() {
		for platform in ["linux", "win32"] {
			let (commands, calls) = mock_commands(|_, _| None);
			let (native, native_calls) = mock_native(|| Err("Native clipboard operation failed".into()));
			let env = |name: &str| match name {
				"WAYLAND_DISPLAY" => Some("1".to_string()),
				"DISPLAY" => Some(":0".to_string()),
				_ => None,
			};
			let result = read_clipboard_image(Some(ReadClipboardImageOptions {
				env: Some(&env),
				platform: Some(platform),
				commands: Some(&commands),
				native: Some(&native),
			}))
			.await;
			assert_eq!(result, Err("Native clipboard operation failed".into()));
			assert_eq!(*native_calls.lock().unwrap(), 1);
			if platform == "linux" {
				assert_eq!(
					calls
						.lock()
						.unwrap()
						.iter()
						.map(|(name, _)| name.clone())
						.collect::<Vec<_>>(),
					vec!["wl-paste".to_string(), "xclip".to_string()]
				);
			} else {
				assert!(calls.lock().unwrap().is_empty());
			}
		}
	}

	#[tokio::test]
	async fn termux_returns_none_without_calls() {
		let (commands, calls) = mock_commands(|_, _| None);
		let (native, native_calls) = mock_native(|| Ok(NativeClipboardResult::Image(PNG.to_vec())));
		let env = |name: &str| (name == "TERMUX_VERSION").then(|| "0.119".to_string());
		let result = read_clipboard_image(Some(ReadClipboardImageOptions {
			env: Some(&env),
			platform: Some("linux"),
			commands: Some(&commands),
			native: Some(&native),
		}))
		.await
		.unwrap();
		assert_eq!(result, None);
		assert!(calls.lock().unwrap().is_empty());
		assert_eq!(*native_calls.lock().unwrap(), 0);
	}

	#[tokio::test]
	async fn bmp_images_are_converted_to_png() {
		let bmp = create_tiny_bmp_1x1_red_24bpp();
		for platform in ["linux", "win32"] {
			let bmp_payload = bmp.clone();
			let (commands, _calls) = mock_commands(move |command, args| {
				if command == "wl-paste" && args.contains(&"--list-types") {
					Some(b"image/bmp\n".to_vec())
				} else if command == "wl-paste" && args.contains(&"image/bmp") {
					Some(bmp_payload.clone())
				} else {
					None
				}
			});
			let bmp_native = bmp.clone();
			let (native, _) = mock_native(move || Ok(NativeClipboardResult::Image(bmp_native.clone())));
			let env = |name: &str| (name == "WAYLAND_DISPLAY").then(|| "wayland-0".to_string());
			let result = read_clipboard_image(Some(ReadClipboardImageOptions {
				env: Some(&env),
				platform: Some(platform),
				commands: Some(&commands),
				native: Some(&native),
			}))
			.await
			.unwrap()
			.expect("image");
			assert_eq!(result.mime_type, "image/png");
			assert_eq!(&result.bytes[..4], &[0x89, 0x50, 0x4e, 0x47]);
		}
	}

	#[test]
	fn mime_helpers_match_reference() {
		assert_eq!(base_mime_type("image/png; charset=binary"), "image/png");
		assert_eq!(extension_for_image_mime_type("image/jpeg"), Some("jpg"));
		assert_eq!(extension_for_image_mime_type("image/bmp"), None);
		assert_eq!(
			select_preferred_image_mime_type(&["text/plain".into(), "image/jpeg".into(), "image/png".into()]),
			Some("image/png".to_string())
		);
		assert_eq!(
			select_preferred_image_mime_type(&["image/avif".into()]),
			Some("image/avif".to_string())
		);
		assert!(is_wayland_session_with(
			&|name| (name == "XDG_SESSION_TYPE").then(|| "wayland".into())
		));
	}
}
