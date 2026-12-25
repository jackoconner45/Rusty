//! Port of `packages/tui/src/terminal-image.ts` (capabilities, encoders, image geometry, fallbacks).

use std::sync::Mutex;
use std::sync::atomic::{AtomicU32, Ordering};

use crate::colors::TerminalColorMode;
use crate::utils::visible_width;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ImageProtocol {
	Kitty,
	Iterm2,
	None,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TerminalCapabilities {
	pub images: ImageProtocol,
	pub true_color: bool,
	pub hyperlinks: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CellDimensions {
	pub width_px: u32,
	pub height_px: u32,
}

impl Default for CellDimensions {
	fn default() -> Self {
		Self {
			width_px: 9,
			height_px: 18,
		}
	}
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ImageDimensions {
	pub width_px: u32,
	pub height_px: u32,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ImageCellSize {
	pub columns: u32,
	pub rows: u32,
}

#[derive(Debug, Clone, Default)]
pub struct ImageRenderOptions {
	pub max_width_cells: Option<u32>,
	pub max_height_cells: Option<u32>,
	pub preserve_aspect_ratio: Option<bool>,
	pub image_id: Option<u32>,
	pub move_cursor: Option<bool>,
}

#[derive(Debug, Clone)]
pub struct RenderedImage {
	pub sequence: String,
	pub columns: u32,
	pub rows: u32,
	pub image_id: Option<u32>,
}

static CAPABILITIES: Mutex<Option<TerminalCapabilities>> = Mutex::new(None);
static OVERRIDES: Mutex<Option<TerminalCapabilities>> = Mutex::new(None);
static CELL_DIMENSIONS: Mutex<CellDimensions> = Mutex::new(CellDimensions {
	width_px: 9,
	height_px: 18,
});
static IMAGE_IDS: AtomicU32 = AtomicU32::new(1);

pub fn get_cell_dimensions() -> CellDimensions {
	*CELL_DIMENSIONS.lock().unwrap_or_else(|e| e.into_inner())
}

pub fn set_cell_dimensions(dims: CellDimensions) {
	*CELL_DIMENSIONS.lock().unwrap_or_else(|e| e.into_inner()) = dims;
}

fn env(name: &str) -> Option<String> {
	std::env::var(name).ok()
}

fn env_lower(name: &str) -> String {
	env(name).map(|v| v.to_lowercase()).unwrap_or_default()
}

fn has(name: &str) -> bool {
	env(name).map(|v| !v.is_empty()).unwrap_or(false)
}

fn parse_bool_override(value: Option<String>) -> Option<bool> {
	match value.as_deref() {
		Some("1") => Some(true),
		Some("0") => Some(false),
		_ => None,
	}
}

fn detect_from_environment<F: Fn() -> bool>(tmux_forwards_hyperlink: F) -> TerminalCapabilities {
	let term_program = env_lower("TERM_PROGRAM");
	let terminal_emulator = env_lower("TERMINAL_EMULATOR");
	let term = env_lower("TERM");
	let color_term = env_lower("COLORTERM");
	let has_true_color_hint = color_term == "truecolor" || color_term == "24bit" || term.ends_with("-direct");
	let is_windows_console = cfg!(windows);

	if has("TMUX") || term.starts_with("tmux") {
		return TerminalCapabilities {
			images: ImageProtocol::None,
			true_color: has_true_color_hint,
			hyperlinks: tmux_forwards_hyperlink(),
		};
	}
	if term.starts_with("screen") {
		return TerminalCapabilities {
			images: ImageProtocol::None,
			true_color: term.ends_with("-direct"),
			hyperlinks: false,
		};
	}
	if term_program == "herdr" {
		return TerminalCapabilities {
			images: ImageProtocol::Kitty,
			true_color: has_true_color_hint,
			hyperlinks: true,
		};
	}
	if term_program == "rex" {
		return TerminalCapabilities {
			images: ImageProtocol::Kitty,
			true_color: true,
			hyperlinks: true,
		};
	}
	if term_program == "orca" && env("ORCA_IMAGE_PROTOCOL").as_deref() == Some("kitty") {
		return TerminalCapabilities {
			images: ImageProtocol::Kitty,
			true_color: true,
			hyperlinks: true,
		};
	}
	if has("KITTY_WINDOW_ID") || term_program == "kitty" {
		return TerminalCapabilities {
			images: ImageProtocol::Kitty,
			true_color: true,
			hyperlinks: true,
		};
	}
	if term_program == "ghostty" || term.contains("ghostty") || has("GHOSTTY_RESOURCES_DIR") {
		return TerminalCapabilities {
			images: ImageProtocol::Kitty,
			true_color: true,
			hyperlinks: true,
		};
	}
	if has("WEZTERM_PANE") || term_program == "wezterm" {
		return TerminalCapabilities {
			images: ImageProtocol::Kitty,
			true_color: true,
			hyperlinks: true,
		};
	}
	if term_program == "warpterminal" || has("WARP_SESSION_ID") || has("WARP_TERMINAL_SESSION_UUID") {
		return TerminalCapabilities {
			images: ImageProtocol::Kitty,
			true_color: true,
			hyperlinks: true,
		};
	}
	if has("ITERM_SESSION_ID") || term_program == "iterm.app" {
		return TerminalCapabilities {
			images: ImageProtocol::Iterm2,
			true_color: true,
			hyperlinks: true,
		};
	}
	if has("WT_SESSION") {
		return TerminalCapabilities {
			images: ImageProtocol::None,
			true_color: true,
			hyperlinks: true,
		};
	}
	let alacritty = term_program == "alacritty" || term.starts_with("alacritty") || has("ALACRITTY_WINDOW_ID");
	if alacritty || term_program == "vscode" || term_program == "zed" {
		return TerminalCapabilities {
			images: ImageProtocol::None,
			true_color: true,
			hyperlinks: true,
		};
	}
	if terminal_emulator == "jetbrains-jediterm" {
		return TerminalCapabilities {
			images: ImageProtocol::None,
			true_color: true,
			hyperlinks: false,
		};
	}
	if is_windows_console {
		return TerminalCapabilities {
			images: ImageProtocol::None,
			true_color: true,
			hyperlinks: false,
		};
	}
	TerminalCapabilities {
		images: ImageProtocol::None,
		true_color: has_true_color_hint,
		hyperlinks: false,
	}
}

pub fn detect_capabilities<F: Fn() -> bool>(tmux_forwards_hyperlink: F) -> TerminalCapabilities {
	let hyperlinks = parse_bool_override(env("RUSTY_HYPERLINKS"));
	let forced_hyperlinks = hyperlinks;
	let detected = detect_from_environment(|| match forced_hyperlinks {
		Some(value) => value,
		None => tmux_forwards_hyperlink(),
	});
	let image_protocol = env_lower("RUSTY_IMAGE_PROTOCOL");
	let images = match image_protocol.as_str() {
		"kitty" => Some(ImageProtocol::Kitty),
		"iterm2" => Some(ImageProtocol::Iterm2),
		"none" | "0" => Some(ImageProtocol::None),
		_ => None,
	};
	let true_color = parse_bool_override(env("RUSTY_TRUE_COLOR"));
	TerminalCapabilities {
		images: images.unwrap_or(detected.images),
		true_color: true_color.unwrap_or(detected.true_color),
		hyperlinks: hyperlinks.unwrap_or(detected.hyperlinks),
	}
}

pub fn get_capabilities() -> TerminalCapabilities {
	let mut guard = CAPABILITIES.lock().unwrap_or_else(|e| e.into_inner());
	if guard.is_none() {
		let overrides = *OVERRIDES.lock().unwrap_or_else(|e| e.into_inner());
		let mut detected = detect_capabilities(|| false);
		if let Some(overrides) = overrides {
			detected = overrides;
		}
		*guard = Some(detected);
	}
	guard.unwrap()
}

pub fn reset_capabilities_cache() {
	*CAPABILITIES.lock().unwrap_or_else(|e| e.into_inner()) = None;
}

pub fn set_capability_overrides(overrides: Option<TerminalCapabilities>) {
	*OVERRIDES.lock().unwrap_or_else(|e| e.into_inner()) = overrides;
	reset_capabilities_cache();
}

pub fn set_capabilities(caps: TerminalCapabilities) {
	*CAPABILITIES.lock().unwrap_or_else(|e| e.into_inner()) = Some(caps);
}

pub fn get_terminal_color_mode() -> TerminalColorMode {
	if get_capabilities().true_color {
		TerminalColorMode::Truecolor
	} else {
		TerminalColorMode::Color256
	}
}

const KITTY_PREFIX: &str = "\x1b_G";
const ITERM2_PREFIX: &str = "\x1b]1337;File=";

pub fn is_image_line(line: &str) -> bool {
	line.starts_with(KITTY_PREFIX)
		|| line.starts_with(ITERM2_PREFIX)
		|| line.contains(KITTY_PREFIX)
		|| line.contains(ITERM2_PREFIX)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct KittyImageMetadata {
	pub image_id: u32,
	pub columns: u32,
	pub rows: u32,
	pub width_px: u32,
	pub height_px: u32,
}

#[derive(Debug, Clone)]
pub struct RegisteredKittyImageMetadata {
	pub metadata: KittyImageMetadata,
	pub transmission_generation: u64,
}

#[derive(Debug, Clone)]
pub struct KittyImagePlacement {
	pub image_id: u32,
	pub transmission_generation: u64,
	pub transmission_bytes: usize,
	pub estimated_decoded_bytes: usize,
	pub rows: usize,
	pub sequence: String,
	pub replacement_line: String,
}

static KITTY_METADATA: Mutex<Vec<RegisteredKittyImageMetadata>> = Mutex::new(Vec::new());
static KITTY_GENERATION: Mutex<u64> = Mutex::new(0);
static MAX_KITTY_IMAGE_ROWS: Mutex<usize> = Mutex::new(0);

fn kitty_controls(line: &str) -> Option<&str> {
	let start = line.find("\x1b_G")? + "\x1b_G".len();
	let end = line[start..].find(';')? + start;
	Some(&line[start..end])
}

fn kitty_control_value(controls: &str, key: &str) -> Option<String> {
	for part in controls.split(',') {
		if let Some((k, v)) = part.split_once('=')
			&& k == key
		{
			return Some(v.to_string());
		}
	}
	None
}

fn kitty_control_u32(controls: &str, key: &str) -> Option<u32> {
	let value = kitty_control_value(controls, key)?;
	if value.is_empty() || !value.bytes().all(|b| b.is_ascii_digit()) {
		return None;
	}
	value.parse().ok()
}

pub fn register_kitty_image_metadata(metadata: KittyImageMetadata) {
	let mut generation = KITTY_GENERATION.lock().unwrap_or_else(|e| e.into_inner());
	*generation += 1;
	let transmission_gen = *generation;
	drop(generation);
	{
		let mut max_rows = MAX_KITTY_IMAGE_ROWS.lock().unwrap_or_else(|e| e.into_inner());
		*max_rows = (*max_rows).max(metadata.rows as usize);
	}
	let mut metadata_list = KITTY_METADATA.lock().unwrap_or_else(|e| e.into_inner());
	metadata_list.retain(|entry| entry.metadata.image_id != metadata.image_id);
	metadata_list.push(RegisteredKittyImageMetadata {
		metadata,
		transmission_generation: transmission_gen,
	});
	if metadata_list.len() > 1000 {
		metadata_list.remove(0);
	}
}

fn registered_metadata_by_id(image_id: u32) -> Option<RegisteredKittyImageMetadata> {
	KITTY_METADATA
		.lock()
		.unwrap_or_else(|e| e.into_inner())
		.iter()
		.find(|entry| entry.metadata.image_id == image_id)
		.cloned()
}

fn registered_metadata_from_controls(controls: &str) -> Option<RegisteredKittyImageMetadata> {
	let image_id = kitty_control_u32(controls, "i")?;
	registered_metadata_by_id(image_id)
}

fn registered_metadata_from_line(line: &str) -> Option<RegisteredKittyImageMetadata> {
	registered_metadata_from_controls(kitty_controls(line)?)
}

fn explicit_kitty_rows(controls: &str) -> Option<usize> {
	let rows = kitty_control_u32(controls, "r")? as usize;
	if rows > 0 { Some(rows) } else { None }
}

pub fn get_kitty_image_metadata(line: &str) -> Option<KittyImageMetadata> {
	registered_metadata_from_line(line).map(|entry| entry.metadata)
}

pub fn get_kitty_image_placement_rows(line: &str) -> Option<usize> {
	let controls = kitty_controls(line)?;
	if let Some(rows) = explicit_kitty_rows(controls) {
		return Some(rows);
	}
	registered_metadata_from_controls(controls).map(|entry| entry.metadata.rows as usize)
}

const KITTY_PLACEMENT_CONTROL_KEYS: &[&str] = &[
	"i", "p", "x", "y", "w", "h", "X", "Y", "c", "r", "C", "U", "z", "P", "Q", "H", "V",
];

pub fn get_kitty_image_placement(line: &str) -> Option<KittyImagePlacement> {
	let match_start = line.find("\x1b_G")?;
	let first_controls_end = line[match_start + 3..].find(';')? + match_start + 3;
	let first_controls = &line[match_start + 3..first_controls_end];
	let registered = registered_metadata_from_controls(first_controls)?;
	let mut command_start = match_start;
	let mut command_controls = first_controls;
	let mut transmission_end;
	loop {
		let terminator = line[command_start + 3..].find("\x1b\\")? + command_start + 3;
		transmission_end = terminator + 2;
		if !command_controls.split(',').any(|p| p == "m=1") {
			break;
		}
		command_start = transmission_end;
		if !line[command_start..].starts_with("\x1b_G") {
			return None;
		}
		let controls_start = command_start + 3;
		let controls_end = line[controls_start..].find(';')? + controls_start;
		command_controls = &line[controls_start..controls_end];
	}
	let controls: Vec<&str> = first_controls
		.split(',')
		.filter(|control| {
			let key = control.split('=').next().unwrap_or("");
			KITTY_PLACEMENT_CONTROL_KEYS.contains(&key)
		})
		.collect();
	let sequence = format!("\x1b_Ga=p,q=2,{}\x1b\\", controls.join(","));
	let rows = explicit_kitty_rows(first_controls).unwrap_or(registered.metadata.rows as usize);
	let replacement_line = format!("{}{}{}", &line[..match_start], sequence, &line[transmission_end..]);
	let meta = registered.metadata;
	Some(KittyImagePlacement {
		image_id: meta.image_id,
		transmission_generation: registered.transmission_generation,
		transmission_bytes: transmission_end - match_start,
		estimated_decoded_bytes: (meta.width_px as usize) * (meta.height_px as usize) * 4,
		rows,
		sequence,
		replacement_line,
	})
}

pub fn crop_kitty_image_line(line: &str, hidden_rows: i64, visible_rows: i64) -> String {
	let Some(metadata) = get_kitty_image_metadata(line) else {
		return line.to_string();
	};
	let Some(match_start) = line.find("\x1b_G") else {
		return line.to_string();
	};
	let controls_end = match line[match_start + 3..].find(';') {
		Some(offset) => match_start + 3 + offset,
		None => return line.to_string(),
	};
	if hidden_rows < 0 || hidden_rows >= metadata.rows as i64 || visible_rows <= 0 {
		return line.to_string();
	}
	let cropped_rows = visible_rows.min(metadata.rows as i64 - hidden_rows);
	if hidden_rows == 0 && cropped_rows == metadata.rows as i64 {
		return line.to_string();
	}
	let source_y = (metadata.height_px as i64 * hidden_rows) / metadata.rows as i64;
	let source_end = ((metadata.height_px as i64 * (hidden_rows + cropped_rows) + metadata.rows as i64 - 1)
		/ metadata.rows as i64)
		.min(metadata.height_px as i64);
	let source_height = 1.max(source_end - source_y);
	let controls_str = &line[match_start + 3..controls_end];
	let mut controls: Vec<String> = controls_str
		.split(',')
		.filter(|control| {
			let key = control.split('=').next().unwrap_or("");
			!matches!(key, "y" | "h" | "r")
		})
		.map(|s| s.to_string())
		.collect();
	controls.push(format!("y={}", source_y));
	controls.push(format!("h={}", source_height));
	controls.push(format!("r={}", cropped_rows));
	format!(
		"{}\x1b_G{};{}",
		&line[..match_start],
		controls.join(","),
		&line[controls_end + 1..]
	)
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ImageLineExtent {
	pub first_row: i32,
	pub last_row: i32,
	pub start_col: usize,
	pub end_col: usize,
}

fn control_value(controls: &str, key: &str) -> Option<u32> {
	for part in controls.split(',') {
		if let Some((k, v)) = part.split_once('=')
			&& k == key
		{
			return v.parse().ok();
		}
	}
	None
}

pub fn get_image_line_extent(line: &str) -> Option<ImageLineExtent> {
	if let Some(kitty_start) = line.find(KITTY_PREFIX) {
		let after = &line[kitty_start + KITTY_PREFIX.len()..];
		let controls = after.split(';').next().unwrap_or("");
		let columns = control_value(controls, "c")
			.or_else(|| registered_metadata_from_controls(controls).map(|entry| entry.metadata.columns));
		let start_col = visible_width(&line[..kitty_start]);
		let rows = get_kitty_image_placement_rows(line).unwrap_or(1) as i32;
		let end_col = columns.map(|c| start_col + c as usize).unwrap_or(usize::MAX);
		return Some(ImageLineExtent {
			first_row: 0,
			last_row: rows - 1,
			start_col,
			end_col,
		});
	}
	let iterm2_start = line.find(ITERM2_PREFIX)?;
	let before = &line[..iterm2_start];
	let move_up = parse_cursor_up_suffix(before);
	let start_prefix = match move_up {
		Some((index, _)) => &before[..index],
		None => before,
	};
	let start_col = visible_width(start_prefix);
	let rest = &line[iterm2_start..];
	let columns = parse_iterm2_width(rest);
	Some(ImageLineExtent {
		first_row: move_up.map(|(_, n)| -(n as i32)).unwrap_or(0),
		last_row: 0,
		start_col,
		end_col: columns.map(|c| start_col + c as usize).unwrap_or(usize::MAX),
	})
}

fn parse_cursor_up_suffix(text: &str) -> Option<(usize, u32)> {
	let bytes = text.as_bytes();
	if text.len() < 4 || bytes[text.len() - 1] != b'A' {
		return None;
	}
	let digit_start = text.rfind('\x1b')?;
	let seq = &text[digit_start..];
	let inner = seq.strip_prefix("\x1b[")?.strip_suffix('A')?;
	if inner.bytes().all(|b| b.is_ascii_digit()) {
		Some((digit_start, inner.parse().ok()?))
	} else {
		None
	}
}

fn parse_iterm2_width(text: &str) -> Option<u32> {
	let idx = text.find("width=")?;
	let after = &text[idx + "width=".len()..];
	let digits: String = after.chars().take_while(|c| c.is_ascii_digit()).collect();
	if digits.is_empty() {
		return None;
	}
	let next = after[digits.len()..].chars().next();
	if matches!(next, Some(';') | Some(':')) {
		digits.parse().ok()
	} else {
		None
	}
}

pub fn strip_image_sequences(line: &str) -> String {
	let mut result = String::with_capacity(line.len());
	let mut rest = line;
	loop {
		let kitty = rest.find("\x1b_G");
		let iterm2 = rest.find(ITERM2_PREFIX);
		match (kitty, iterm2) {
			(None, None) => {
				result.push_str(rest);
				break;
			}
			(Some(k), Some(i)) if k <= i => {
				result.push_str(&rest[..k]);
				match rest[k..].find("\x1b\\") {
					Some(end) => rest = &rest[k + end + 2..],
					None => break,
				}
			}
			(Some(k), None) => {
				result.push_str(&rest[..k]);
				match rest[k..].find("\x1b\\") {
					Some(end) => rest = &rest[k + end + 2..],
					None => break,
				}
			}
			(_, Some(i)) => {
				let prefix_end = match parse_cursor_up_suffix(&rest[..i]) {
					Some((idx, _)) => idx,
					None => i,
				};
				result.push_str(&rest[..prefix_end]);
				match rest[i..].find('\x07') {
					Some(end) => rest = &rest[i + end + 1..],
					None => break,
				}
			}
		}
	}
	result
}

pub fn allocate_image_id() -> u32 {
	let now = std::time::SystemTime::now()
		.duration_since(std::time::UNIX_EPOCH)
		.map(|d| d.subsec_nanos())
		.unwrap_or(0);
	let counter = IMAGE_IDS.fetch_add(1, Ordering::Relaxed);
	((now ^ counter.wrapping_mul(2654435761)) % 0x7fffffff) + 1
}

#[derive(Default)]
pub struct KittyOptions {
	pub columns: Option<u32>,
	pub rows: Option<u32>,
	pub image_id: Option<u32>,
	pub move_cursor: Option<bool>,
}

pub fn encode_kitty(base64_data: &str, options: &KittyOptions) -> String {
	const CHUNK_SIZE: usize = 4096;
	let mut params = vec!["a=T".to_string(), "f=100".to_string(), "q=2".to_string()];
	if options.move_cursor == Some(false) {
		params.push("C=1".to_string());
	}
	if let Some(columns) = options.columns {
		params.push(format!("c={}", columns));
	}
	if let Some(rows) = options.rows {
		params.push(format!("r={}", rows));
	}
	if let Some(image_id) = options.image_id {
		params.push(format!("i={}", image_id));
	}
	let params = params.join(",");
	if base64_data.len() <= CHUNK_SIZE {
		return format!("\x1b_G{};{}\x1b\\", params, base64_data);
	}
	let bytes = base64_data.as_bytes();
	let mut chunks: Vec<String> = Vec::new();
	let mut offset = 0usize;
	let mut is_first = true;
	while offset < bytes.len() {
		let end = (offset + CHUNK_SIZE).min(bytes.len());
		let chunk = &base64_data[offset..end];
		let is_last = end >= bytes.len();
		if is_first {
			chunks.push(format!("\x1b_G{},m=1;{}\x1b\\", params, chunk));
			is_first = false;
		} else if is_last {
			chunks.push(format!("\x1b_Gm=0;{}\x1b\\", chunk));
		} else {
			chunks.push(format!("\x1b_Gm=1;{}\x1b\\", chunk));
		}
		offset = end;
	}
	chunks.join("")
}

pub fn delete_kitty_image(image_id: u32) -> String {
	format!("\x1b_Ga=d,d=I,i={},q=2\x1b\\", image_id)
}

pub fn delete_all_kitty_images() -> String {
	"\x1b_Ga=d,d=A,q=2\x1b\\".to_string()
}

pub fn delete_all_kitty_placements() -> String {
	"\x1b_Ga=d,d=a,q=2\x1b\\".to_string()
}

#[derive(Default)]
pub struct Iterm2Options {
	pub width: Option<String>,
	pub height: Option<String>,
	pub name: Option<String>,
	pub preserve_aspect_ratio: Option<bool>,
	pub inline: Option<bool>,
}

pub fn encode_iterm2(base64_data: &str, options: &Iterm2Options) -> String {
	let mut params = vec![
		format!("inline={}", if options.inline != Some(false) { 1 } else { 0 }),
		format!("size={}", base64_decoded_len(base64_data)),
	];
	if let Some(width) = &options.width {
		params.push(format!("width={}", width));
	}
	if let Some(height) = &options.height {
		params.push(format!("height={}", height));
	}
	if let Some(name) = &options.name {
		params.push(format!("name={}", base64_encode(name.as_bytes())));
	}
	if options.preserve_aspect_ratio == Some(false) {
		params.push("preserveAspectRatio=0".to_string());
	}
	format!("\x1b]1337;File={}:{}\x07", params.join(";"), base64_data)
}

fn base64_decoded_len(data: &str) -> usize {
	let len = data.len();
	if len == 0 {
		return 0;
	}
	let padding = data.bytes().rev().take_while(|&b| b == b'=').count();
	(len / 4) * 3 - padding
}

const BASE64: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";

pub fn base64_encode(bytes: &[u8]) -> String {
	let mut out = String::new();
	for chunk in bytes.chunks(3) {
		let b0 = chunk[0] as u32;
		let b1 = chunk.get(1).copied().unwrap_or(0) as u32;
		let b2 = chunk.get(2).copied().unwrap_or(0) as u32;
		let n = (b0 << 16) | (b1 << 8) | b2;
		out.push(BASE64[(n >> 18) as usize & 63] as char);
		out.push(BASE64[(n >> 12) as usize & 63] as char);
		out.push(if chunk.len() > 1 {
			BASE64[(n >> 6) as usize & 63] as char
		} else {
			'='
		});
		out.push(if chunk.len() > 2 {
			BASE64[n as usize & 63] as char
		} else {
			'='
		});
	}
	out
}

pub fn base64_decode(data: &str) -> Vec<u8> {
	let mut out = Vec::new();
	let mut buffer: u32 = 0;
	let mut bits = 0u32;
	for byte in data.bytes() {
		let value = match byte {
			b'A'..=b'Z' => byte - b'A',
			b'a'..=b'z' => byte - b'a' + 26,
			b'0'..=b'9' => byte - b'0' + 52,
			b'+' => 62,
			b'/' => 63,
			_ => continue,
		} as u32;
		buffer = (buffer << 6) | value;
		bits += 6;
		if bits >= 8 {
			bits -= 8;
			out.push(((buffer >> bits) & 0xff) as u8);
		}
	}
	out
}

fn read_u32_be(bytes: &[u8], offset: usize) -> Option<u32> {
	bytes
		.get(offset..offset + 4)
		.map(|b| u32::from_be_bytes([b[0], b[1], b[2], b[3]]))
}

fn read_u16_be(bytes: &[u8], offset: usize) -> Option<u16> {
	bytes.get(offset..offset + 2).map(|b| u16::from_be_bytes([b[0], b[1]]))
}

pub fn get_png_dimensions(base64_data: &str) -> Option<ImageDimensions> {
	let bytes = base64_decode(base64_data);
	if bytes.len() < 24 || bytes[0] != 0x89 || bytes[1] != 0x50 || bytes[2] != 0x4e || bytes[3] != 0x47 {
		return None;
	}
	Some(ImageDimensions {
		width_px: read_u32_be(&bytes, 16)?,
		height_px: read_u32_be(&bytes, 20)?,
	})
}

pub fn get_gif_dimensions(base64_data: &str) -> Option<ImageDimensions> {
	let bytes = base64_decode(base64_data);
	if bytes.len() < 10 || &bytes[0..3] != b"GIF" {
		return None;
	}
	Some(ImageDimensions {
		width_px: u16::from_le_bytes([bytes[6], bytes[7]]) as u32,
		height_px: u16::from_le_bytes([bytes[8], bytes[9]]) as u32,
	})
}

pub fn get_jpeg_dimensions(base64_data: &str) -> Option<ImageDimensions> {
	let bytes = base64_decode(base64_data);
	if bytes.len() < 2 || bytes[0] != 0xff || bytes[1] != 0xd8 {
		return None;
	}
	let mut offset = 2usize;
	while offset + 9 < bytes.len() {
		if bytes[offset] != 0xff {
			offset += 1;
			continue;
		}
		let marker = bytes[offset + 1];
		if (0xc0..=0xc2).contains(&marker) {
			let height = read_u16_be(&bytes, offset + 5)?;
			let width = read_u16_be(&bytes, offset + 7)?;
			return Some(ImageDimensions {
				width_px: width as u32,
				height_px: height as u32,
			});
		}
		if offset + 3 >= bytes.len() {
			return None;
		}
		let length = read_u16_be(&bytes, offset + 2)? as usize;
		if length < 2 {
			return None;
		}
		offset += 2 + length;
	}
	None
}

pub fn get_webp_dimensions(base64_data: &str) -> Option<ImageDimensions> {
	let bytes = base64_decode(base64_data);
	if bytes.len() < 30 || &bytes[0..4] != b"RIFF" || &bytes[8..12] != b"WEBP" {
		return None;
	}
	let chunk = &bytes[12..16];
	if chunk == b"VP8 " {
		if bytes.len() < 30 {
			return None;
		}
		let width = u16::from_le_bytes([bytes[26], bytes[27]]) as u32 & 0x3fff;
		let height = u16::from_le_bytes([bytes[28], bytes[29]]) as u32 & 0x3fff;
		return Some(ImageDimensions {
			width_px: width,
			height_px: height,
		});
	}
	if chunk == b"VP8L" {
		if bytes.len() < 25 {
			return None;
		}
		let b0 = bytes[21] as u32;
		let b1 = bytes[22] as u32;
		let b2 = bytes[23] as u32;
		let b3 = bytes[24] as u32;
		let bits = b0 | (b1 << 8) | (b2 << 16) | (b3 << 24);
		return Some(ImageDimensions {
			width_px: (bits & 0x3fff) + 1,
			height_px: ((bits >> 14) & 0x3fff) + 1,
		});
	}
	if chunk == b"VP8X" {
		if bytes.len() < 30 {
			return None;
		}
		let width = 1 + (bytes[24] as u32 | (bytes[25] as u32) << 8 | (bytes[26] as u32) << 16);
		let height = 1 + (bytes[27] as u32 | (bytes[28] as u32) << 8 | (bytes[29] as u32) << 16);
		return Some(ImageDimensions {
			width_px: width,
			height_px: height,
		});
	}
	None
}

pub fn get_image_dimensions(base64_data: &str, mime_type: &str) -> Option<ImageDimensions> {
	match mime_type {
		"image/png" => get_png_dimensions(base64_data),
		"image/jpeg" | "image/jpg" => get_jpeg_dimensions(base64_data),
		"image/gif" => get_gif_dimensions(base64_data),
		"image/webp" => get_webp_dimensions(base64_data),
		_ => None,
	}
}

fn choose_less_distorted_cell_count(upper: u32, ideal: f64) -> u32 {
	if upper <= 1 {
		return upper;
	}
	let lower = upper - 1;
	let up_dist = (upper as f64 / ideal).max(ideal / upper as f64);
	let low_dist = (lower as f64 / ideal).max(ideal / lower as f64);
	if low_dist < up_dist { lower } else { upper }
}

pub fn calculate_image_cell_size(
	image: ImageDimensions,
	max_width_cells: u32,
	max_height_cells: Option<u32>,
	cell: CellDimensions,
	optimize_aspect_ratio: bool,
) -> ImageCellSize {
	let max_width = 1.max(max_width_cells);
	let max_height = max_height_cells.map(|h| 1.max(h));
	let image_width = 1.max(image.width_px) as f64;
	let image_height = 1.max(image.height_px) as f64;

	let width_scale = (max_width as f64 * cell.width_px as f64) / image_width;
	let height_scale = match max_height {
		None => width_scale,
		Some(h) => (h as f64 * cell.height_px as f64) / image_height,
	};
	let scale = width_scale.min(height_scale);
	let scaled_width = image_width * scale;
	let scaled_height = image_height * scale;
	let mut columns = 1.max(max_width.min((scaled_width / cell.width_px as f64).ceil() as u32));
	let height_rows = scaled_height / cell.height_px as f64;
	let mut rows = 1.max(height_rows.ceil() as u32);
	if let Some(h) = max_height {
		rows = h.min(rows);
	}
	if !optimize_aspect_ratio {
		return ImageCellSize { columns, rows };
	}
	if width_scale <= height_scale {
		let ideal_rows = (columns as f64 * cell.width_px as f64 * image_height) / (image_width * cell.height_px as f64);
		rows = choose_less_distorted_cell_count(rows, ideal_rows);
	} else {
		let ideal_columns = (rows as f64 * cell.height_px as f64 * image_width) / (image_height * cell.width_px as f64);
		columns = choose_less_distorted_cell_count(columns, ideal_columns);
	}
	ImageCellSize { columns, rows }
}

pub fn calculate_image_rows(image: ImageDimensions, target_width_cells: u32, cell: CellDimensions) -> u32 {
	calculate_image_cell_size(image, target_width_cells, None, cell, false).rows
}

pub fn render_image(
	base64_data: &str,
	image_dimensions: ImageDimensions,
	options: &ImageRenderOptions,
) -> Option<RenderedImage> {
	let caps = get_capabilities();
	match caps.images {
		ImageProtocol::None => None,
		ImageProtocol::Kitty => {
			let max_width = options.max_width_cells.unwrap_or(80);
			let size = calculate_image_cell_size(
				image_dimensions,
				max_width,
				options.max_height_cells,
				get_cell_dimensions(),
				true,
			);
			let sequence = encode_kitty(
				base64_data,
				&KittyOptions {
					columns: Some(size.columns),
					rows: Some(size.rows),
					image_id: options.image_id,
					move_cursor: options.move_cursor,
				},
			);
			if let Some(image_id) = options.image_id {
				register_kitty_image_metadata(KittyImageMetadata {
					image_id,
					columns: size.columns,
					rows: size.rows,
					width_px: image_dimensions.width_px,
					height_px: image_dimensions.height_px,
				});
			}
			Some(RenderedImage {
				sequence,
				columns: size.columns,
				rows: size.rows,
				image_id: options.image_id,
			})
		}
		ImageProtocol::Iterm2 => {
			let max_width = options.max_width_cells.unwrap_or(80);
			let size = calculate_image_cell_size(
				image_dimensions,
				max_width,
				options.max_height_cells,
				get_cell_dimensions(),
				false,
			);
			let sequence = encode_iterm2(
				base64_data,
				&Iterm2Options {
					width: Some(size.columns.to_string()),
					height: Some("auto".to_string()),
					preserve_aspect_ratio: Some(options.preserve_aspect_ratio.unwrap_or(true)),
					..Default::default()
				},
			);
			Some(RenderedImage {
				sequence,
				columns: size.columns,
				rows: size.rows,
				image_id: None,
			})
		}
	}
}

pub const MAX_HYPERLINK_URL_LENGTH: usize = 8192;

/// Wrap text in an OSC 8 hyperlink sequence.
pub fn hyperlink(text: &str, url: &str) -> String {
	if url.chars().count() > MAX_HYPERLINK_URL_LENGTH {
		return text.to_string();
	}
	format!("\x1b]8;;{}\x1b\\{}\x1b]8;;\x1b\\", url, text)
}

fn home_dir() -> Option<String> {
	std::env::var("HOME").ok().filter(|h| !h.is_empty())
}

fn shorten_image_path(filename: &str) -> String {
	if let Some(home) = home_dir() {
		if filename == home {
			return "~".to_string();
		}
		if let Some(rest) = filename.strip_prefix(&format!("{}/", home)) {
			return format!("~/{}", rest);
		}
	}
	filename.to_string()
}

fn path_to_file_url(path: &str) -> String {
	format!("file://{}", path)
}

/// Text fallback when the terminal cannot render inline images.
pub fn image_fallback(mime_type: &str, dimensions: Option<ImageDimensions>, filename: Option<&str>) -> String {
	let mut parts: Vec<String> = Vec::new();
	if let Some(filename) = filename {
		let display = shorten_image_path(filename);
		if get_capabilities().hyperlinks && std::path::Path::new(filename).is_absolute() {
			parts.push(hyperlink(&display, &path_to_file_url(filename)));
		} else {
			parts.push(display);
		}
	}
	parts.push(format!("[{}]", mime_type));
	if let Some(dim) = dimensions {
		parts.push(format!("{}x{}", dim.width_px, dim.height_px));
	}
	format!("[Image: {}]", parts.join(" "))
}

/// Highest number of rows a Kitty placement can occupy.
pub fn get_max_kitty_image_rows() -> usize {
	*MAX_KITTY_IMAGE_ROWS.lock().unwrap_or_else(|e| e.into_inner())
}

#[cfg(test)]
mod tests {
	use super::*;

	#[test]
	fn image_line_detection_and_extent() {
		let line = "\x1b_Ga=T,f=100,c=4,r=3;AAAA\x1b\\";
		assert!(is_image_line(line));
		let extent = get_image_line_extent(line).unwrap();
		assert_eq!(extent.start_col, 0);
		assert_eq!(extent.end_col, 4);
		assert_eq!(extent.last_row, 2);
	}

	#[test]
	fn strips_image_sequences() {
		assert_eq!(strip_image_sequences("a\x1b_Ga=T;BB\x1b\\b"), "ab");
		assert_eq!(strip_image_sequences("x\x1b]1337;File=inline=1:QQ==\x07y"), "xy");
	}

	#[test]
	fn encodes_kitty_and_iterm() {
		assert_eq!(
			encode_kitty("AAAA", &KittyOptions::default()),
			"\x1b_Ga=T,f=100,q=2;AAAA\x1b\\"
		);
		assert!(encode_iterm2("AAAA", &Iterm2Options::default()).starts_with("\x1b]1337;File=inline=1;size=3:"));
	}

	#[test]
	fn hyperlink_roundtrip() {
		assert_eq!(
			hyperlink("x", "https://e.com"),
			"\x1b]8;;https://e.com\x1b\\x\x1b]8;;\x1b\\"
		);
	}

	#[test]
	fn png_and_gif_dimensions() {
		let mut png = vec![0x89, 0x50, 0x4e, 0x47, 0x0d, 0x0a, 0x1a, 0x0a, 0, 0, 0, 13];
		png.extend_from_slice(b"IHDR");
		png.extend_from_slice(&3u32.to_be_bytes());
		png.extend_from_slice(&4u32.to_be_bytes());
		let dims = get_png_dimensions(&base64_encode(&png)).unwrap();
		assert_eq!((dims.width_px, dims.height_px), (3, 4));

		let mut gif = b"GIF89a".to_vec();
		gif.extend_from_slice(&7u16.to_le_bytes());
		gif.extend_from_slice(&5u16.to_le_bytes());
		gif.extend_from_slice(&[0, 0, 0]);
		let dims = get_gif_dimensions(&base64_encode(&gif)).unwrap();
		assert_eq!((dims.width_px, dims.height_px), (7, 5));
	}

	#[test]
	fn calculates_cell_size() {
		let size = calculate_image_cell_size(
			ImageDimensions {
				width_px: 100,
				height_px: 50,
			},
			10,
			None,
			CellDimensions {
				width_px: 9,
				height_px: 18,
			},
			false,
		);
		assert_eq!(size.columns, 10);
		assert_eq!(size.rows, 3);
	}

	#[test]
	fn strips_both_protocols() {
		let line = "a\x1b_Ga=T;BB\x1b\\b\x1b]1337;File=inline=1:QQ==\x07c";
		assert_eq!(strip_image_sequences(line), "abc");
	}

	#[test]
	fn allocates_positive_ids() {
		let a = allocate_image_id();
		let b = allocate_image_id();
		assert!((1..0x8000_0000).contains(&a));
		assert_ne!(a, b);
	}

	#[test]
	fn base64_roundtrip() {
		let data = b"hello world";
		let encoded = base64_encode(data);
		assert_eq!(base64_decode(&encoded), data);
	}

	#[test]
	fn kitty_metadata_placement_and_crop() {
		let line = encode_kitty(
			"AAAA",
			&KittyOptions {
				columns: Some(4),
				rows: Some(3),
				image_id: Some(42),
				move_cursor: Some(false),
			},
		);
		register_kitty_image_metadata(KittyImageMetadata {
			image_id: 42,
			columns: 4,
			rows: 3,
			width_px: 40,
			height_px: 60,
		});
		assert_eq!(get_max_kitty_image_rows(), 3);
		let metadata = get_kitty_image_metadata(&line).expect("metadata");
		assert_eq!(metadata.rows, 3);
		assert_eq!(get_kitty_image_placement_rows(&line), Some(3));
		let extent = get_image_line_extent(&line).unwrap();
		assert_eq!(extent.last_row, 2);
		assert_eq!(extent.end_col, 4);
		let placement = get_kitty_image_placement(&line).expect("placement");
		assert_eq!(placement.image_id, 42);
		assert!(placement.sequence.contains("a=p"));
		assert!(placement.replacement_line.contains("a=p"));
		let cropped = crop_kitty_image_line(&line, 1, 1);
		assert!(cropped.contains("y=20"));
		assert!(cropped.contains("h=20"));
		assert!(cropped.contains("r=1"));
	}
}
