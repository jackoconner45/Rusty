//! Port of `packages/coding-agent/src/modes/interactive/theme/theme.ts` (plus the local static-theme
//! highlighting helpers the reference keeps alongside it).

#![allow(clippy::too_many_lines, clippy::type_complexity)]

use std::collections::{HashMap, HashSet};
use std::path::Path;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, LazyLock, Mutex, OnceLock, RwLock};
use std::thread::JoinHandle;
use std::time::Duration;

use indexmap::IndexMap;
use rusty_ai::model_schema::ModelThinkingLevel;
use rusty_tui::colors::{
	Color, ColorMixSpace, TerminalColorMode, TextAttributes, background_ansi, color_to_hex, color_to_oklch,
	foreground_ansi, indexed_color, mix_colors, parse_color, rgb_color, style_text_with_ansi,
};
use rusty_tui::components::markdown::{HighlightCodeFn, MarkdownTheme, StyleFn as MarkdownStyleFn};
use rusty_tui::components::select_list::SelectListTheme;
use rusty_tui::components::settings_list::SettingsListTheme;
use rusty_tui::terminal_colors::{RgbColor, TerminalColors};
use rusty_tui::terminal_image::{TerminalCapabilities, get_terminal_color_mode};
use serde_json::Value;

use crate::config::{get_custom_themes_dir, get_themes_dir};
use crate::core::source_info::SourceInfo;
use crate::utils::text::strip_bom;

use super::system_theme::{generate_system_theme_colors, terminal_appearance};
use super::theme_tokens::{THEME_TOKENS, ThemeSlot, theme_token};
pub use super::theme_tokens::{ThemeBg, ThemeColor, ThemeColorSpec, ThemeToken};

pub use super::system_theme::SYSTEM_THEME_NAME;

// ============================================================================
// Types & Schema
// ============================================================================

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TerminalTheme {
	Dark,
	Light,
}

impl TerminalTheme {
	pub fn as_str(self) -> &'static str {
		match self {
			TerminalTheme::Dark => "dark",
			TerminalTheme::Light => "light",
		}
	}
}

pub type ThemeAppearance = TerminalTheme;

/// A colour value accepted by `Theme::style`: a token name in its own slot or a concrete colour.
#[derive(Debug, Clone, PartialEq)]
pub enum ThemePaint {
	Token(String),
	Color(Color),
}

impl From<&str> for ThemePaint {
	fn from(value: &str) -> Self {
		ThemePaint::Token(value.to_owned())
	}
}

impl From<Color> for ThemePaint {
	fn from(value: Color) -> Self {
		ThemePaint::Color(value)
	}
}

#[derive(Debug, Clone, Default)]
pub struct ThemeStyle {
	pub fg: Option<ThemePaint>,
	pub bg: Option<ThemePaint>,
	pub bold: bool,
	pub dim: bool,
	pub italic: bool,
	pub underline: bool,
	pub inverse: bool,
	pub strikethrough: bool,
}

pub type ThemeJsonValidator = Arc<dyn Fn(&str, &Value) -> Result<Value, String> + Send + Sync>;

static THEME_JSON_VALIDATOR: Mutex<Option<ThemeJsonValidator>> = Mutex::new(None);

/// Install full theme validation. Without it documents are accepted as-is (built-in themes already are).
pub fn set_theme_json_validator<F>(validator: F)
where
	F: Fn(&str, &Value) -> Result<Value, String> + Send + Sync + 'static,
{
	*THEME_JSON_VALIDATOR
		.lock()
		.unwrap_or_else(|poisoned| poisoned.into_inner()) = Some(Arc::new(validator));
}

pub fn clear_theme_json_validator() {
	*THEME_JSON_VALIDATOR
		.lock()
		.unwrap_or_else(|poisoned| poisoned.into_inner()) = None;
}

fn with_theme_validator<F>(f: F) -> Option<Result<Value, String>>
where
	F: FnOnce(&ThemeJsonValidator) -> Result<Value, String>,
{
	let validator = THEME_JSON_VALIDATOR
		.lock()
		.unwrap_or_else(|poisoned| poisoned.into_inner())
		.clone()?;
	Some(f(&validator))
}

// ============================================================================
// Color Utilities
// ============================================================================

fn resolve_var_refs(
	value: &ThemeColorSpec,
	vars: &IndexMap<String, ThemeColorSpec>,
	visited: &mut HashSet<String>,
) -> Result<ThemeColorSpec, String> {
	match value {
		ThemeColorSpec::Index(_) => Ok(value.clone()),
		ThemeColorSpec::Str(text) => {
			if text.is_empty() || text.starts_with('#') || {
				let lower = text.to_ascii_lowercase();
				lower.starts_with("oklch(") || lower.starts_with("okhsl(")
			} {
				return Ok(value.clone());
			}
			if visited.contains(text) {
				return Err(format!("Circular variable reference detected: {text}"));
			}
			let Some(next) = vars.get(text) else {
				return Err(format!("Variable reference not found: {text}"));
			};
			visited.insert(text.clone());
			resolve_var_refs(next, vars, visited)
		}
	}
}

fn resolve_theme_colors(
	colors: &IndexMap<String, ThemeColorSpec>,
	vars: &IndexMap<String, ThemeColorSpec>,
) -> Result<IndexMap<String, ThemeColorSpec>, String> {
	let mut resolved = IndexMap::new();
	for (key, value) in colors {
		let mut visited = HashSet::new();
		resolved.insert(key.clone(), resolve_var_refs(value, vars, &mut visited)?);
	}
	Ok(resolved)
}

fn with_theme_token_fallbacks(
	colors: &IndexMap<ThemeToken, ThemeColorSpec>,
) -> Result<IndexMap<ThemeToken, ThemeColorSpec>, String> {
	let mut resolved = colors.clone();
	for descriptor in THEME_TOKENS {
		let Some(fallback) = descriptor.fallback else {
			continue;
		};
		if resolved.contains_key(descriptor.name) {
			continue;
		}
		let Some(fallback_value) = resolved.get(fallback).cloned() else {
			return Err(format!(
				"Theme token {} has unresolved fallback {fallback}",
				descriptor.name
			));
		};
		resolved.insert(descriptor.name, fallback_value);
	}
	Ok(resolved)
}

fn split_theme_colors(
	colors: &IndexMap<ThemeToken, ThemeColorSpec>,
) -> (IndexMap<ThemeColor, ThemeColorSpec>, IndexMap<ThemeBg, ThemeColorSpec>) {
	let mut fg = IndexMap::new();
	let mut bg = IndexMap::new();
	for (key, value) in colors {
		let descriptor = theme_token(key).expect("known token");
		if descriptor.slot == ThemeSlot::Background {
			bg.insert(*key, value.clone());
		} else {
			fg.insert(*key, value.clone());
		}
	}
	(fg, bg)
}

// ============================================================================
// Appearance & Terminal Default Colors
// ============================================================================

static TERMINAL_COLORS: LazyLock<Mutex<TerminalColors>> = LazyLock::new(|| Mutex::new(TerminalColors::default()));
static TERMINAL_COLORS_GENERATION: AtomicU64 = AtomicU64::new(1);
static TERMINAL_COLORS_PENDING: AtomicBool = AtomicBool::new(false);
static TERMINAL_COLOR_SCHEME: LazyLock<Mutex<Option<TerminalTheme>>> = LazyLock::new(|| Mutex::new(None));

fn terminal_colors_snapshot() -> TerminalColors {
	TERMINAL_COLORS
		.lock()
		.unwrap_or_else(|poisoned| poisoned.into_inner())
		.clone()
}

/// The terminal colors last recorded from the terminal's replies.
pub fn get_terminal_colors() -> TerminalColors {
	terminal_colors_snapshot()
}

/// Record the terminal's reported colors. Themes use the default colors for tokens set to `""`;
/// the system theme is generated from all of them.
pub fn set_terminal_colors(colors: TerminalColors) {
	*TERMINAL_COLORS.lock().unwrap_or_else(|poisoned| poisoned.into_inner()) = colors;
	TERMINAL_COLORS_GENERATION.fetch_add(1, Ordering::SeqCst);
	TERMINAL_COLORS_PENDING.store(false, Ordering::SeqCst);
}

pub fn set_terminal_color_scheme(scheme: Option<TerminalTheme>) {
	*TERMINAL_COLOR_SCHEME
		.lock()
		.unwrap_or_else(|poisoned| poisoned.into_inner()) = scheme;
}

pub fn mark_terminal_colors_pending() {
	TERMINAL_COLORS_PENDING.store(true, Ordering::SeqCst);
}

fn guessed_default_color(theme: TerminalTheme) -> (Color, Color) {
	match theme {
		TerminalTheme::Dark => (
			parse_color("#e5e5e7").expect("foreground hex"),
			parse_color("#000000").expect("background hex"),
		),
		TerminalTheme::Light => (
			parse_color("#000000").expect("foreground hex"),
			parse_color("#ffffff").expect("background hex"),
		),
	}
}

fn average_lightness(colors: &[Color]) -> Option<f64> {
	let fixed: Vec<&Color> = colors
		.iter()
		.filter(|color| !matches!(color, Color::Indexed(index) if *index < 16))
		.collect();
	if fixed.is_empty() {
		return None;
	}
	Some(fixed.iter().map(|color| color_to_oklch(**color).l).sum::<f64>() / fixed.len() as f64)
}

fn detect_appearance(foregrounds: &[Color], backgrounds: &[Color]) -> Option<TerminalTheme> {
	let fg = average_lightness(foregrounds);
	let bg = average_lightness(backgrounds);
	if let (Some(fg), Some(bg)) = (fg, bg) {
		return Some(if bg < fg {
			TerminalTheme::Dark
		} else {
			TerminalTheme::Light
		});
	}
	if let Some(bg) = bg {
		return Some(if bg < 0.5 {
			TerminalTheme::Dark
		} else {
			TerminalTheme::Light
		});
	}
	if let Some(fg) = fg {
		return Some(if fg > 0.5 {
			TerminalTheme::Dark
		} else {
			TerminalTheme::Light
		});
	}
	None
}

// ============================================================================
// Theme Class
// ============================================================================

#[derive(Debug, Default)]
pub struct ThemeOptions {
	pub name: Option<String>,
	pub source_path: Option<String>,
	pub source_info: Option<SourceInfo>,
	pub appearance: Option<TerminalTheme>,
	pub dim: Vec<ThemeColor>,
}

pub struct Theme {
	pub name: Option<String>,
	pub source_path: Option<String>,
	pub source_info: Mutex<Option<SourceInfo>>,
	mode: TerminalColorMode,
	fg_ansi: HashMap<ThemeToken, String>,
	bg_ansi: HashMap<ThemeBg, String>,
	concrete_colors: IndexMap<ThemeToken, Color>,
	default_foreground_tokens: Vec<ThemeToken>,
	default_background_tokens: Vec<ThemeBg>,
	dim_tokens: HashSet<ThemeColor>,
	own_appearance: Option<TerminalTheme>,
	resolved_colors: Mutex<Option<(u64, Arc<IndexMap<ThemeToken, Color>>)>>,
}

impl Theme {
	pub fn new(
		fg_colors: IndexMap<ThemeColor, ThemeColorSpec>,
		bg_colors: IndexMap<ThemeBg, ThemeColorSpec>,
		mode: TerminalColorMode,
		options: ThemeOptions,
	) -> Result<Self, String> {
		let mut theme = Theme {
			name: options.name,
			source_path: options.source_path,
			source_info: Mutex::new(options.source_info),
			mode,
			fg_ansi: HashMap::new(),
			bg_ansi: HashMap::new(),
			concrete_colors: IndexMap::new(),
			default_foreground_tokens: Vec::new(),
			default_background_tokens: Vec::new(),
			dim_tokens: options.dim.into_iter().collect(),
			own_appearance: None,
			resolved_colors: Mutex::new(None),
		};
		let mut concrete_foregrounds = Vec::new();
		let mut concrete_backgrounds = Vec::new();
		for (token, value) in &fg_colors {
			let (ansi, color) = theme.add_token(token, value, false)?;
			if let Some(color) = color {
				concrete_foregrounds.push(color);
			}
			theme.fg_ansi.insert(*token, ansi);
		}
		for (token, value) in &bg_colors {
			let (ansi, color) = theme.add_token(token, value, true)?;
			if let Some(color) = color {
				concrete_backgrounds.push(color);
			}
			theme.bg_ansi.insert(*token, ansi);
		}
		theme.own_appearance = options
			.appearance
			.or_else(|| detect_appearance(&concrete_foregrounds, &concrete_backgrounds));
		Ok(theme)
	}

	fn add_token(
		&mut self,
		token: ThemeToken,
		value: &ThemeColorSpec,
		is_background: bool,
	) -> Result<(String, Option<Color>), String> {
		match value {
			ThemeColorSpec::Str(text) if text.is_empty() => {
				if is_background {
					self.default_background_tokens.push(token);
				} else {
					self.default_foreground_tokens.push(token);
				}
				Ok((if is_background { "\x1b[49m" } else { "\x1b[39m" }.to_owned(), None))
			}
			ThemeColorSpec::Str(text) => {
				let color = parse_color(text).map_err(|error| format!("Invalid color {text}: {}", error.0))?;
				self.concrete_colors.insert(token, color);
				let ansi = if is_background {
					background_ansi(color, self.mode)
				} else {
					foreground_ansi(color, self.mode)
				};
				Ok((ansi, Some(color)))
			}
			ThemeColorSpec::Index(index) => {
				let color = indexed_color((*index).clamp(0, 255) as u8);
				self.concrete_colors.insert(token, color);
				let ansi = if is_background {
					background_ansi(color, self.mode)
				} else {
					foreground_ansi(color, self.mode)
				};
				Ok((ansi, Some(color)))
			}
		}
	}

	pub fn appearance(&self) -> TerminalTheme {
		self.own_appearance.unwrap_or_else(get_terminal_theme)
	}

	/// Concrete colors for all tokens. Tokens set to `""` use the terminal defaults or guessed defaults;
	/// faint tokens are mixed toward the background.
	pub fn colors(&self) -> Arc<IndexMap<ThemeToken, Color>> {
		let generation = TERMINAL_COLORS_GENERATION.load(Ordering::SeqCst);
		let mut cache = self
			.resolved_colors
			.lock()
			.unwrap_or_else(|poisoned| poisoned.into_inner());
		if let Some((cached_generation, colors)) = cache.as_ref()
			&& *cached_generation == generation
		{
			return colors.clone();
		}
		let terminal = terminal_colors_snapshot();
		let appearance = self.appearance();
		let (guess_fg, guess_bg) = guessed_default_color(appearance);
		let to_color = |rgb: Option<RgbColor>, fallback: Color| match rgb {
			Some(rgb) => rgb_color(rgb.r, rgb.g, rgb.b),
			None => fallback,
		};
		let foreground = to_color(terminal.foreground, guess_fg);
		let background = to_color(terminal.background, guess_bg);
		let mut colors = self.concrete_colors.clone();
		for token in &self.default_foreground_tokens {
			colors.insert(*token, foreground);
		}
		for token in &self.default_background_tokens {
			colors.insert(*token, background);
		}
		for token in &self.dim_tokens {
			if let Some(color) = colors.get(token).copied() {
				colors.insert(*token, mix_colors(color, background, 0.4, ColorMixSpace::Oklch));
			}
		}
		let colors = Arc::new(colors);
		*cache = Some((generation, colors.clone()));
		colors
	}

	pub fn color(&self, token: &str) -> Option<Color> {
		self.colors().get(token).copied()
	}

	pub fn style(&self, text: &str, options: ThemeStyle) -> String {
		let mut attributes = TextAttributes {
			bold: options.bold,
			dim: options.dim,
			italic: options.italic,
			underline: options.underline,
			inverse: options.inverse,
			strikethrough: options.strikethrough,
		};
		let fg_ansi = match &options.fg {
			None => None,
			Some(ThemePaint::Token(token)) => {
				if self.dim_tokens.contains(token.as_str()) {
					attributes.dim = true;
				}
				let ansi = self.token_ansi_fg_owned(token);
				Some(ansi)
			}
			Some(ThemePaint::Color(color)) => Some(foreground_ansi(*color, self.mode)),
		};
		let bg_ansi = match &options.bg {
			None => None,
			Some(ThemePaint::Token(token)) => Some(self.token_ansi_bg_owned(token)),
			Some(ThemePaint::Color(color)) => Some(background_ansi(*color, self.mode)),
		};
		style_text_with_ansi(text, fg_ansi.as_deref(), bg_ansi.as_deref(), &attributes)
	}

	fn token_ansi_fg_owned(&self, token: &str) -> String {
		self.fg_ansi
			.get(&self.static_token(token))
			.cloned()
			.unwrap_or_else(|| panic!("Unknown theme color: {token}"))
	}

	fn token_ansi_bg_owned(&self, token: &str) -> String {
		self.bg_ansi
			.get(&self.static_token(token))
			.cloned()
			.unwrap_or_else(|| panic!("Unknown theme color: {token}"))
	}

	fn static_token(&self, token: &str) -> &'static str {
		theme_token(token)
			.map(|descriptor| descriptor.name)
			.unwrap_or_else(|| panic!("Unknown theme color: {token}"))
	}

	pub fn fg(&self, color: ThemeColor, text: &str) -> String {
		let token = self.static_token(color);
		let ansi = self
			.fg_ansi
			.get(token)
			.cloned()
			.unwrap_or_else(|| panic!("Unknown theme color: {color}"));
		if self.dim_tokens.contains(token) {
			format!("{ansi}\x1b[2m{text}\x1b[22;39m")
		} else {
			format!("{ansi}{text}\x1b[39m")
		}
	}

	pub fn bg(&self, color: ThemeBg, text: &str) -> String {
		let token = self.static_token(color);
		let ansi = self
			.bg_ansi
			.get(token)
			.cloned()
			.unwrap_or_else(|| panic!("Unknown theme color: {color}"));
		format!("{ansi}{text}\x1b[49m")
	}

	pub fn bold(&self, text: &str) -> String {
		style_text_with_ansi(
			text,
			None,
			None,
			&TextAttributes {
				bold: true,
				..TextAttributes::default()
			},
		)
	}

	pub fn italic(&self, text: &str) -> String {
		style_text_with_ansi(
			text,
			None,
			None,
			&TextAttributes {
				italic: true,
				..TextAttributes::default()
			},
		)
	}

	pub fn underline(&self, text: &str) -> String {
		style_text_with_ansi(
			text,
			None,
			None,
			&TextAttributes {
				underline: true,
				..TextAttributes::default()
			},
		)
	}

	pub fn inverse(&self, text: &str) -> String {
		style_text_with_ansi(
			text,
			None,
			None,
			&TextAttributes {
				inverse: true,
				..TextAttributes::default()
			},
		)
	}

	pub fn strikethrough(&self, text: &str) -> String {
		style_text_with_ansi(
			text,
			None,
			None,
			&TextAttributes {
				strikethrough: true,
				..TextAttributes::default()
			},
		)
	}

	pub fn get_fg_ansi(&self, color: ThemeColor) -> String {
		let token = self.static_token(color);
		let ansi = self
			.fg_ansi
			.get(token)
			.cloned()
			.unwrap_or_else(|| panic!("Unknown theme color: {color}"));
		if self.dim_tokens.contains(token) {
			format!("{ansi}\x1b[2m")
		} else {
			ansi
		}
	}

	pub fn get_bg_ansi(&self, color: ThemeBg) -> String {
		let token = self.static_token(color);
		self.bg_ansi
			.get(token)
			.cloned()
			.unwrap_or_else(|| panic!("Unknown theme color: {color}"))
	}

	pub fn get_color_mode(&self) -> TerminalColorMode {
		self.mode
	}

	pub fn get_thinking_border_color(&self, level: ModelThinkingLevel) -> impl Fn(&str) -> String + '_ {
		let token = match level {
			ModelThinkingLevel::Off => "thinkingOff",
			ModelThinkingLevel::Minimal => "thinkingMinimal",
			ModelThinkingLevel::Low => "thinkingLow",
			ModelThinkingLevel::Medium => "thinkingMedium",
			ModelThinkingLevel::High => "thinkingHigh",
			ModelThinkingLevel::Xhigh => "thinkingXhigh",
			ModelThinkingLevel::Max => "thinkingMax",
		};
		move |text: &str| self.fg(token, text)
	}

	pub fn get_bash_mode_border_color(&self) -> impl Fn(&str) -> String + '_ {
		move |text: &str| self.fg("bashMode", text)
	}
}

// ============================================================================
// Theme Loading
// ============================================================================

fn builtin_themes() -> &'static IndexMap<&'static str, Value> {
	static BUILTINS: OnceLock<IndexMap<&'static str, Value>> = OnceLock::new();
	BUILTINS.get_or_init(|| {
		let mut map = IndexMap::new();
		let dark: Value = serde_json::from_str(strip_bom(include_str!("dark.json"))).expect("dark theme json");
		let light: Value = serde_json::from_str(strip_bom(include_str!("light.json"))).expect("light theme json");
		map.insert("dark", dark);
		map.insert("light", light);
		let _ = get_themes_dir();
		map
	})
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ThemeInfo {
	pub name: String,
	pub path: Option<String>,
}

pub fn get_available_themes() -> Vec<String> {
	get_available_themes_with_paths()
		.into_iter()
		.map(|info| info.name)
		.collect()
}

pub fn get_available_themes_with_paths() -> Vec<ThemeInfo> {
	let themes_dir = get_themes_dir();
	let mut result: Vec<ThemeInfo> = Vec::new();
	let mut seen: HashSet<String> = HashSet::new();
	let mut add = |info: ThemeInfo, result: &mut Vec<ThemeInfo>| {
		if seen.insert(info.name.clone()) {
			result.push(info);
		}
	};
	add(
		ThemeInfo {
			name: SYSTEM_THEME_NAME.to_owned(),
			path: None,
		},
		&mut result,
	);
	for name in builtin_themes().keys() {
		add(
			ThemeInfo {
				name: (*name).to_owned(),
				path: Some(
					Path::new(&themes_dir)
						.join(format!("{name}.json"))
						.to_string_lossy()
						.into_owned(),
				),
			},
			&mut result,
		);
	}
	for info in get_custom_theme_infos() {
		add(info, &mut result);
	}
	let registered = REGISTERED_THEMES
		.lock()
		.unwrap_or_else(|poisoned| poisoned.into_inner())
		.clone();
	for (name, theme) in &registered {
		add(
			ThemeInfo {
				name: name.clone(),
				path: theme.source_path.clone(),
			},
			&mut result,
		);
	}
	result.sort_by(|a, b| {
		if a.name == SYSTEM_THEME_NAME {
			std::cmp::Ordering::Less
		} else if b.name == SYSTEM_THEME_NAME {
			std::cmp::Ordering::Greater
		} else {
			a.name.cmp(&b.name)
		}
	});
	result
}

fn get_custom_theme_infos() -> Vec<ThemeInfo> {
	let custom_dir = get_custom_themes_dir();
	let Ok(entries) = std::fs::read_dir(&custom_dir) else {
		return Vec::new();
	};
	let mut files: Vec<_> = entries.flatten().map(|entry| entry.path()).collect();
	files.sort();
	let mut result = Vec::new();
	for path in files {
		if path.extension().and_then(|ext| ext.to_str()) != Some("json") {
			continue;
		}
		let path_string = path.to_string_lossy().into_owned();
		if let Ok(theme) = load_theme_from_path(&path_string, None)
			&& let Some(name) = theme.name.clone()
		{
			result.push(ThemeInfo {
				name,
				path: Some(path_string),
			});
		}
	}
	result
}

fn assert_theme_name_is_valid(name: &str) -> Result<(), String> {
	if name.contains('/') {
		return Err(format!(
			"Invalid theme name \"{name}\": theme names cannot contain \"/\" because it is reserved for automatic light/dark theme settings."
		));
	}
	Ok(())
}

fn parse_theme_json(label: &str, json: Value) -> Result<Value, String> {
	if let Some(result) = with_theme_validator(|validator| validator(label, &json)) {
		return result;
	}
	if !json.is_object() || !json.get("colors").is_some_and(Value::is_object) {
		return Err(format!(
			"Invalid theme \"{label}\": expected an object with a \"colors\" map."
		));
	}
	Ok(json)
}

fn parse_theme_json_content(label: &str, content: &str) -> Result<Value, String> {
	let json: Value =
		serde_json::from_str(strip_bom(content)).map_err(|error| format!("Failed to parse theme {label}: {error}"))?;
	parse_theme_json(label, json)
}

fn json_color(value: &Value, label: &str) -> Result<ThemeColorSpec, String> {
	match value {
		Value::String(text) => Ok(ThemeColorSpec::Str(text.clone())),
		Value::Number(number) => match number.as_i64() {
			Some(index) if (0..=255).contains(&index) => Ok(ThemeColorSpec::Index(index)),
			_ => Err(format!("Invalid theme \"{label}\": expected a color value")),
		},
		_ => Err(format!("Invalid theme \"{label}\": expected a color value")),
	}
}

fn theme_json_colors(theme_json: &Value, label: &str) -> Result<IndexMap<String, ThemeColorSpec>, String> {
	let Some(colors) = theme_json.get("colors").and_then(Value::as_object) else {
		return Err(format!(
			"Invalid theme \"{label}\": expected an object with a \"colors\" map."
		));
	};
	let mut map = IndexMap::new();
	for (name, value) in colors {
		map.insert(name.clone(), json_color(value, label)?);
	}
	Ok(map)
}

fn theme_json_vars(theme_json: &Value, label: &str) -> Result<IndexMap<String, ThemeColorSpec>, String> {
	let Some(vars) = theme_json.get("vars").and_then(Value::as_object) else {
		return Ok(IndexMap::new());
	};
	let mut map = IndexMap::new();
	for (name, value) in vars {
		map.insert(name.clone(), json_color(value, label)?);
	}
	Ok(map)
}

fn create_theme(
	theme_json: &Value,
	mode: Option<TerminalColorMode>,
	source_path: Option<String>,
) -> Result<Theme, String> {
	let color_mode = mode.unwrap_or_else(get_terminal_color_mode);
	let label = source_path.clone().unwrap_or_else(|| "<theme>".into());
	let colors = theme_json_colors(theme_json, &label)?;
	let vars = theme_json_vars(theme_json, &label)?;
	let resolved = resolve_theme_colors(&colors, &vars)?;
	let mut token_colors: IndexMap<ThemeToken, ThemeColorSpec> = IndexMap::new();
	for (name, value) in &resolved {
		let descriptor =
			theme_token(name).ok_or_else(|| format!("Invalid theme \"{label}\": unknown color token {name}"))?;
		token_colors.insert(descriptor.name, value.clone());
	}
	for descriptor in THEME_TOKENS {
		if descriptor.fallback.is_some() {
			continue;
		}
		if !token_colors.contains_key(descriptor.name) {
			return Err(format!(
				"Invalid theme \"{label}\": missing color token {}",
				descriptor.name
			));
		}
	}
	let token_colors = with_theme_token_fallbacks(&token_colors)?;
	let (fg_colors, bg_colors) = split_theme_colors(&token_colors);
	let appearance = match theme_json.get("appearance").and_then(Value::as_str) {
		Some("dark") => Some(TerminalTheme::Dark),
		Some("light") => Some(TerminalTheme::Light),
		_ => None,
	};
	let name = theme_json
		.get("name")
		.and_then(Value::as_str)
		.filter(|name| !name.is_empty())
		.map(str::to_owned);
	Theme::new(
		fg_colors,
		bg_colors,
		color_mode,
		ThemeOptions {
			name,
			source_path,
			appearance,
			..ThemeOptions::default()
		},
	)
}

fn create_system_theme(mode: Option<TerminalColorMode>) -> Result<Theme, String> {
	let terminal = terminal_colors_snapshot();
	let saturation = if TERMINAL_COLORS_PENDING.load(Ordering::SeqCst) {
		0.0
	} else {
		1.0
	};
	let generated = generate_system_theme_colors(super::system_theme::SystemThemeInput {
		foreground: terminal.foreground,
		background: terminal.background,
		palette: terminal.palette.clone(),
		saturation: Some(saturation),
		appearance_hint: Some(get_terminal_theme()),
	});
	let mut token_colors: IndexMap<ThemeToken, ThemeColorSpec> = IndexMap::new();
	for descriptor in THEME_TOKENS {
		if let Some(value) = generated.colors.get(descriptor.name) {
			token_colors.insert(descriptor.name, value.clone());
		}
	}
	let token_colors = with_theme_token_fallbacks(&token_colors)?;
	let (fg_colors, bg_colors) = split_theme_colors(&token_colors);
	Theme::new(
		fg_colors,
		bg_colors,
		mode.unwrap_or_else(get_terminal_color_mode),
		ThemeOptions {
			name: Some(SYSTEM_THEME_NAME.to_owned()),
			appearance: generated.appearance,
			dim: generated.dim,
			..ThemeOptions::default()
		},
	)
}

pub fn load_theme_from_path(theme_path: &str, mode: Option<TerminalColorMode>) -> Result<Theme, String> {
	let content =
		std::fs::read_to_string(theme_path).map_err(|error| format!("Failed to read theme {theme_path}: {error}"))?;
	let theme_json = parse_theme_json_content(theme_path, &content)?;
	create_theme(&theme_json, mode, Some(theme_path.to_owned()))
}

fn load_theme_json(name: &str) -> Result<Value, String> {
	if let Some(value) = builtin_themes().get(name) {
		return Ok(value.clone());
	}
	let registered = REGISTERED_THEMES
		.lock()
		.unwrap_or_else(|poisoned| poisoned.into_inner())
		.get(name)
		.cloned();
	if let Some(registered) = registered {
		if let Some(source_path) = &registered.source_path {
			let content = std::fs::read_to_string(source_path)
				.map_err(|error| format!("Failed to read theme {source_path}: {error}"))?;
			return parse_theme_json_content(source_path, &content);
		}
		return Err(format!("Theme \"{name}\" does not have a source path for export"));
	}
	let custom_dir = get_custom_themes_dir();
	let theme_path = Path::new(&custom_dir).join(format!("{name}.json"));
	if !theme_path.exists() {
		return Err(format!("Theme not found: {name}"));
	}
	let content = std::fs::read_to_string(&theme_path)
		.map_err(|error| format!("Failed to read theme {}: {error}", theme_path.display()))?;
	parse_theme_json_content(name, &content)
}

fn load_theme(name: &str, mode: Option<TerminalColorMode>) -> Result<Arc<Theme>, String> {
	if name == SYSTEM_THEME_NAME {
		return create_system_theme(mode).map(Arc::new);
	}
	if let Some(registered) = REGISTERED_THEMES
		.lock()
		.unwrap_or_else(|poisoned| poisoned.into_inner())
		.get(name)
		.cloned()
	{
		return Ok(registered);
	}
	let theme_json = load_theme_json(name)?;
	create_theme(&theme_json, mode, None).map(Arc::new)
}

pub fn get_theme_by_name(name: &str) -> Option<Arc<Theme>> {
	load_theme(name, None).ok()
}

pub fn parse_auto_theme_setting(theme_setting: Option<&str>) -> Option<(String, String)> {
	let setting = theme_setting?;
	let slash = setting.find('/')?;
	if setting[slash + 1..].contains('/') {
		return None;
	}
	let light = setting[..slash].trim();
	let dark = setting[slash + 1..].trim();
	if light.is_empty() || dark.is_empty() {
		return None;
	}
	Some((light.to_owned(), dark.to_owned()))
}

pub fn resolve_theme_setting(theme_setting: Option<&str>, terminal_theme: TerminalTheme) -> Option<String> {
	if let Some((light, dark)) = parse_auto_theme_setting(theme_setting) {
		return Some(if terminal_theme == TerminalTheme::Light {
			light
		} else {
			dark
		});
	}
	if theme_setting.is_some_and(|value| value.contains('/')) {
		return None;
	}
	theme_setting.map(str::to_owned)
}

/// Classify the last `COLORFGBG` field by palette index like Vim.
pub fn detect_color_fg_bg_theme(color_fgbg: Option<&str>) -> Option<TerminalTheme> {
	let bg = color_fgbg?.split(';').next_back()?.trim();
	if bg.is_empty() || bg.len() > 2 || !bg.chars().all(|c| c.is_ascii_digit()) {
		return None;
	}
	let index: i32 = bg.parse().ok()?;
	if index > 15 {
		return None;
	}
	Some(if index <= 6 || index == 8 {
		TerminalTheme::Dark
	} else {
		TerminalTheme::Light
	})
}

pub fn detect_terminal_theme(
	colors: &TerminalColors,
	reported_scheme: Option<TerminalTheme>,
	color_fgbg: Option<&str>,
) -> TerminalTheme {
	if let Some(background) = colors.background {
		return terminal_appearance(background, colors.foreground);
	}
	reported_scheme
		.or_else(|| detect_color_fg_bg_theme(color_fgbg))
		.unwrap_or(TerminalTheme::Dark)
}

pub fn get_terminal_theme() -> TerminalTheme {
	let colors = terminal_colors_snapshot();
	let scheme = *TERMINAL_COLOR_SCHEME
		.lock()
		.unwrap_or_else(|poisoned| poisoned.into_inner());
	let color_fgbg = std::env::var("COLORFGBG").ok();
	detect_terminal_theme(&colors, scheme, color_fgbg.as_deref())
}

// ============================================================================
// Global Theme Instance
// ============================================================================

static GLOBAL_THEME: LazyLock<RwLock<Option<Arc<Theme>>>> = LazyLock::new(|| RwLock::new(None));
static CURRENT_THEME_NAME: LazyLock<Mutex<Option<String>>> = LazyLock::new(|| Mutex::new(None));
static REGISTERED_THEMES: LazyLock<Mutex<IndexMap<String, Arc<Theme>>>> = LazyLock::new(|| Mutex::new(IndexMap::new()));
static ON_THEME_CHANGE: LazyLock<Mutex<Option<Arc<dyn Fn() + Send + Sync>>>> = LazyLock::new(|| Mutex::new(None));

struct ThemeWatcher {
	stop: Arc<AtomicBool>,
	handle: Option<JoinHandle<()>>,
}

static THEME_WATCHER: LazyLock<Mutex<Option<ThemeWatcher>>> = LazyLock::new(|| Mutex::new(None));

/// The active theme. Panics with the reference message until `init_theme` installs one.
pub fn theme() -> Arc<Theme> {
	GLOBAL_THEME
		.read()
		.unwrap_or_else(|poisoned| poisoned.into_inner())
		.clone()
		.expect("Theme not initialized. Call initTheme() first.")
}

pub fn set_registered_themes(themes: Vec<Arc<Theme>>) {
	let mut guard = REGISTERED_THEMES
		.lock()
		.unwrap_or_else(|poisoned| poisoned.into_inner());
	guard.clear();
	for theme in themes {
		if let Some(name) = &theme.name {
			assert_theme_name_is_valid(name).unwrap_or_else(|error| panic!("{error}"));
			guard.insert(name.clone(), theme);
		}
	}
}

fn set_global_theme(theme: Arc<Theme>) {
	*GLOBAL_THEME.write().unwrap_or_else(|poisoned| poisoned.into_inner()) = Some(theme);
}

pub fn init_theme(theme_name: Option<&str>, enable_watcher: bool) {
	let name = theme_name.unwrap_or(SYSTEM_THEME_NAME).to_owned();
	*CURRENT_THEME_NAME
		.lock()
		.unwrap_or_else(|poisoned| poisoned.into_inner()) = Some(name.clone());
	match load_theme(&name, None) {
		Ok(theme) => {
			set_global_theme(theme);
			if enable_watcher {
				start_theme_watcher();
			}
		}
		Err(_) => {
			*CURRENT_THEME_NAME
				.lock()
				.unwrap_or_else(|poisoned| poisoned.into_inner()) = Some(SYSTEM_THEME_NAME.to_owned());
			if let Ok(theme) = create_system_theme(None) {
				set_global_theme(Arc::new(theme));
			}
		}
	}
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ThemeResult {
	pub success: bool,
	pub error: Option<String>,
}

pub fn set_theme(name: &str, enable_watcher: bool) -> ThemeResult {
	*CURRENT_THEME_NAME
		.lock()
		.unwrap_or_else(|poisoned| poisoned.into_inner()) = Some(name.to_owned());
	match load_theme(name, None) {
		Ok(theme) => {
			set_global_theme(theme);
			if enable_watcher {
				start_theme_watcher();
			}
			let callback = ON_THEME_CHANGE
				.lock()
				.unwrap_or_else(|poisoned| poisoned.into_inner())
				.clone();
			if let Some(callback) = callback {
				callback();
			}
			ThemeResult {
				success: true,
				error: None,
			}
		}
		Err(error) => {
			*CURRENT_THEME_NAME
				.lock()
				.unwrap_or_else(|poisoned| poisoned.into_inner()) = Some(SYSTEM_THEME_NAME.to_owned());
			if let Ok(theme) = create_system_theme(None) {
				set_global_theme(Arc::new(theme));
			}
			ThemeResult {
				success: false,
				error: Some(error),
			}
		}
	}
}

pub fn set_theme_instance(theme_instance: Arc<Theme>) {
	set_global_theme(theme_instance);
	*CURRENT_THEME_NAME
		.lock()
		.unwrap_or_else(|poisoned| poisoned.into_inner()) = Some("<in-memory>".to_owned());
	stop_theme_watcher();
	let callback = ON_THEME_CHANGE
		.lock()
		.unwrap_or_else(|poisoned| poisoned.into_inner())
		.clone();
	if let Some(callback) = callback {
		callback();
	}
}

pub fn on_theme_change(callback: Option<Arc<dyn Fn() + Send + Sync>>) {
	*ON_THEME_CHANGE.lock().unwrap_or_else(|poisoned| poisoned.into_inner()) = callback;
}

fn start_theme_watcher() {
	stop_theme_watcher();
	let current_name = CURRENT_THEME_NAME
		.lock()
		.unwrap_or_else(|poisoned| poisoned.into_inner())
		.clone();
	let Some(watched_name) = current_name else {
		return;
	};
	if watched_name == "dark" || watched_name == "light" || watched_name == SYSTEM_THEME_NAME {
		return;
	}
	let custom_dir = get_custom_themes_dir();
	let watched_file_name = format!("{watched_name}.json");
	let theme_file = Path::new(&custom_dir).join(&watched_file_name);
	if !theme_file.exists() {
		return;
	}
	let stop = Arc::new(AtomicBool::new(false));
	let stop_thread = stop.clone();
	let watched_name_thread = watched_name.clone();
	let handle = std::thread::spawn(move || {
		let mut last_revision = file_revision(&theme_file);
		while !stop_thread.load(Ordering::SeqCst) {
			std::thread::sleep(Duration::from_millis(10));
			if stop_thread.load(Ordering::SeqCst) {
				return;
			}
			let current = CURRENT_THEME_NAME
				.lock()
				.unwrap_or_else(|poisoned| poisoned.into_inner())
				.clone();
			if current.as_deref() != Some(watched_name_thread.as_str()) {
				return;
			}
			let revision = file_revision(&theme_file);
			if revision == last_revision || revision.is_none() {
				continue;
			}
			last_revision = revision;
			if let Ok(theme) = load_theme_from_path(&theme_file.to_string_lossy(), None) {
				let theme = Arc::new(theme);
				REGISTERED_THEMES
					.lock()
					.unwrap_or_else(|poisoned| poisoned.into_inner())
					.insert(watched_name_thread.clone(), theme.clone());
				set_global_theme(theme);
				let callback = ON_THEME_CHANGE
					.lock()
					.unwrap_or_else(|poisoned| poisoned.into_inner())
					.clone();
				if let Some(callback) = callback {
					callback();
				}
			}
		}
	});
	*THEME_WATCHER.lock().unwrap_or_else(|poisoned| poisoned.into_inner()) = Some(ThemeWatcher {
		stop,
		handle: Some(handle),
	});
}

fn file_revision(path: &Path) -> Option<String> {
	let metadata = std::fs::metadata(path).ok()?;
	let modified = metadata
		.modified()
		.ok()
		.and_then(|modified| modified.duration_since(std::time::UNIX_EPOCH).ok())
		.map(|duration| duration.as_nanos())
		.unwrap_or(0);
	Some(format!("{}:{modified}", metadata.len()))
}

pub fn stop_theme_watcher() {
	let watcher = THEME_WATCHER
		.lock()
		.unwrap_or_else(|poisoned| poisoned.into_inner())
		.take();
	if let Some(watcher) = watcher {
		watcher.stop.store(true, Ordering::SeqCst);
		if let Some(handle) = watcher.handle {
			let _ = handle.join();
		}
	}
}

// ============================================================================
// HTML Export Helpers
// ============================================================================

/// Resolved theme colors as CSS-compatible hex strings.
pub fn get_resolved_theme_colors(theme_name: Option<&str>) -> Result<IndexMap<String, String>, String> {
	let name = theme_name
		.map(str::to_owned)
		.or_else(|| {
			CURRENT_THEME_NAME
				.lock()
				.unwrap_or_else(|poisoned| poisoned.into_inner())
				.clone()
		})
		.unwrap_or_else(|| SYSTEM_THEME_NAME.to_owned());
	let theme = load_theme(&name, None)?;
	let colors = theme.colors();
	let mut result = IndexMap::new();
	for (token, color) in colors.iter() {
		result.insert((*token).to_owned(), color_to_hex(*color));
	}
	Ok(result)
}

pub fn is_light_theme(theme_name: Option<&str>) -> Result<bool, String> {
	let name = theme_name
		.map(str::to_owned)
		.or_else(|| {
			CURRENT_THEME_NAME
				.lock()
				.unwrap_or_else(|poisoned| poisoned.into_inner())
				.clone()
		})
		.unwrap_or_else(|| SYSTEM_THEME_NAME.to_owned());
	Ok(load_theme(&name, None)?.appearance() == TerminalTheme::Light)
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ThemeExportColors {
	pub page_bg: Option<String>,
	pub card_bg: Option<String>,
	pub info_bg: Option<String>,
}

pub fn get_theme_export_colors(theme_name: Option<&str>) -> ThemeExportColors {
	let name = theme_name
		.map(str::to_owned)
		.or_else(|| {
			CURRENT_THEME_NAME
				.lock()
				.unwrap_or_else(|poisoned| poisoned.into_inner())
				.clone()
		})
		.unwrap_or_else(|| SYSTEM_THEME_NAME.to_owned());
	if name == SYSTEM_THEME_NAME {
		return ThemeExportColors::default();
	}
	let Ok(theme_json) = load_theme_json(&name) else {
		return ThemeExportColors::default();
	};
	let Some(export) = theme_json.get("export").and_then(Value::as_object) else {
		return ThemeExportColors::default();
	};
	let vars = theme_json_vars(&theme_json, &name).unwrap_or_default();
	let resolve = |value: Option<&Value>| -> Option<String> {
		let value = value?;
		let spec = json_color(value, &name).ok()?;
		let mut visited = HashSet::new();
		let resolved = resolve_var_refs(&spec, &vars, &mut visited).ok()?;
		match resolved {
			ThemeColorSpec::Index(index) => Some(color_to_hex(indexed_color(index.clamp(0, 255) as u8))),
			ThemeColorSpec::Str(text) => {
				if text.is_empty() {
					return None;
				}
				if text.to_ascii_lowercase().starts_with("okhsl(") {
					let color = parse_color(&text).ok()?;
					return Some(color_to_hex(color));
				}
				Some(text)
			}
		}
	};
	ThemeExportColors {
		page_bg: resolve(export.get("pageBg")),
		card_bg: resolve(export.get("cardBg")),
		info_bg: resolve(export.get("infoBg")),
	}
}

// ============================================================================
// TUI Helpers
// ============================================================================

fn style_closure(token: &'static str) -> Box<dyn Fn(&str) -> String + Send + Sync> {
	Box::new(move |text| theme().fg(token, text))
}

fn select_style_closure(token: &'static str) -> std::rc::Rc<dyn Fn(&str) -> String> {
	std::rc::Rc::new(move |text| theme().fg(token, text))
}

fn plain_text_style(token: &'static str) -> MarkdownStyleFn {
	Box::new(move |text| theme().fg(token, text))
}

// Syntax highlighting is delegated to highlight.js in the reference. The Rust workspace does not have
// a highlight.js port yet; diff blocks and plain code keep the reference's mdCodeBlock fallback.
fn supports_language(name: &str) -> bool {
	matches!(
		name,
		"bash"
			| "c" | "cpp"
			| "csharp"
			| "css" | "dart"
			| "diff" | "go"
			| "groovy"
			| "html" | "java"
			| "javascript"
			| "json" | "kotlin"
			| "lua" | "markdown"
			| "nix" | "perl"
			| "php" | "python"
			| "ruby" | "rust"
			| "scala" | "shell"
			| "sql" | "swift"
			| "typescript"
			| "xml" | "yaml"
	)
}

fn highlight_language_count() -> usize {
	// highlight.js loads its grammars lazily; this port's highlighter has no grammar registry yet.
	0
}

fn highlight_code_fallback(code: &str) -> Vec<String> {
	let current = theme();
	code.split('\n').map(|line| current.fg("mdCodeBlock", line)).collect()
}

fn highlight_with_language(code: &str, lang: &str) -> Vec<String> {
	if lang == "diff" {
		let current = theme();
		return code
			.split('\n')
			.map(|line| {
				if line.starts_with('+') && !line.starts_with("+++") {
					current.fg("toolDiffAdded", line)
				} else if line.starts_with('-') && !line.starts_with("---") {
					current.fg("toolDiffRemoved", line)
				} else {
					current.fg("toolDiffContext", line)
				}
			})
			.collect();
	}
	highlight_code_fallback(code)
}

/// Highlight code with syntax coloring based on a language name. Returns highlighted lines.
pub fn highlight_code(code: &str, lang: Option<&str>) -> Vec<String> {
	let valid = lang.filter(|language| supports_language(language));
	match valid {
		Some(language) => highlight_with_language(code, language),
		None => highlight_code_fallback(code),
	}
}

fn highlight_for_markdown(code: &str, lang: Option<&str>) -> Vec<String> {
	highlight_code(code, lang)
}

/// Highlights code for one owner and reuses the last result while code, language, theme and grammars stay
/// the same.
#[derive(Default)]
pub struct CodeHighlighter {
	last: Option<CodeHighlighterCache>,
}

struct CodeHighlighterCache {
	code: String,
	lang: Option<String>,
	theme: Option<Arc<Theme>>,
	language_count: usize,
	lines: Arc<Vec<String>>,
}

impl CodeHighlighter {
	pub fn highlight(&mut self, code: &str, lang: Option<&str>) -> Arc<Vec<String>> {
		let current_theme = GLOBAL_THEME
			.read()
			.unwrap_or_else(|poisoned| poisoned.into_inner())
			.clone();
		let language_count = highlight_language_count();
		if let Some(last) = &self.last
			&& last.code == code
			&& last.lang.as_deref() == lang
			&& last.theme.as_ref().is_some_and(|theme| {
				current_theme
					.as_ref()
					.is_some_and(|current| Arc::ptr_eq(theme, current))
			}) && last.language_count == language_count
		{
			return last.lines.clone();
		}
		let lines = Arc::new(highlight_code(code, lang));
		self.last = Some(CodeHighlighterCache {
			code: code.to_owned(),
			lang: lang.map(str::to_owned),
			theme: current_theme,
			language_count,
			lines: lines.clone(),
		});
		lines
	}
}

/// Language identifier from a file path extension.
pub fn get_language_from_path(file_path: &str) -> Option<&'static str> {
	let ext = file_path.rsplit('.').next()?.to_ascii_lowercase();
	let ext = ext.as_str();
	Some(match ext {
		"ts" | "tsx" => "typescript",
		"js" | "jsx" | "mjs" | "cjs" => "javascript",
		"py" => "python",
		"rb" => "ruby",
		"rs" => "rust",
		"go" => "go",
		"java" => "java",
		"kt" => "kotlin",
		"swift" => "swift",
		"dart" => "dart",
		"groovy" | "gradle" => "groovy",
		"nix" => "nix",
		"c" | "h" => "c",
		"cpp" | "cc" | "cxx" | "hpp" => "cpp",
		"cs" => "csharp",
		"php" => "php",
		"sh" | "bash" | "zsh" => "bash",
		"fish" => "fish",
		"ps1" => "powershell",
		"sql" => "sql",
		"html" | "htm" => "html",
		"css" => "css",
		"scss" => "scss",
		"sass" => "sass",
		"less" => "less",
		"json" => "json",
		"yaml" | "yml" => "yaml",
		"toml" => "toml",
		"xml" => "xml",
		"md" | "markdown" => "markdown",
		"dockerfile" => "dockerfile",
		"makefile" => "makefile",
		"cmake" => "cmake",
		"lua" => "lua",
		"perl" => "perl",
		"r" => "r",
		"scala" => "scala",
		"clj" => "clojure",
		"ex" | "exs" => "elixir",
		"erl" => "erlang",
		"hs" => "haskell",
		"ml" => "ocaml",
		"vim" => "vim",
		"graphql" => "graphql",
		"proto" => "protobuf",
		"tf" | "hcl" => "hcl",
		_ => return None,
	})
}

pub fn get_markdown_theme() -> MarkdownTheme {
	MarkdownTheme {
		heading: plain_text_style("mdHeading"),
		link: plain_text_style("mdLink"),
		link_url: plain_text_style("mdLinkUrl"),
		code: plain_text_style("mdCode"),
		code_block: plain_text_style("mdCodeBlock"),
		code_block_border: plain_text_style("mdCodeBlockBorder"),
		quote: plain_text_style("mdQuote"),
		quote_border: plain_text_style("mdQuoteBorder"),
		hr: plain_text_style("mdHr"),
		list_bullet: plain_text_style("mdListBullet"),
		bold: Box::new(|text| theme().bold(text)),
		italic: Box::new(|text| theme().italic(text)),
		strikethrough: Box::new(|text| theme().strikethrough(text)),
		underline: Box::new(|text| theme().underline(text)),
		highlight_code: Some(Box::new(highlight_for_markdown) as HighlightCodeFn),
		code_block_indent: "  ".to_owned(),
		resolve_link: None,
		show_link_urls: false,
	}
}

pub fn get_select_list_theme() -> SelectListTheme {
	SelectListTheme {
		selected_prefix: select_style_closure("accent"),
		selected_text: select_style_closure("accent"),
		description: select_style_closure("muted"),
		scroll_info: select_style_closure("muted"),
		no_match: select_style_closure("muted"),
	}
}

#[derive(Clone)]
pub struct EditorTheme {
	pub border_color: std::rc::Rc<dyn Fn(&str) -> String>,
	pub select_list: SelectListTheme,
}

pub fn get_editor_theme() -> EditorTheme {
	EditorTheme {
		border_color: select_style_closure("borderMuted"),
		select_list: get_select_list_theme(),
	}
}

pub fn get_settings_list_theme() -> SettingsListTheme {
	SettingsListTheme {
		label: std::rc::Rc::new(|text, selected| {
			if selected {
				theme().fg("accent", text)
			} else {
				text.to_owned()
			}
		}),
		value: std::rc::Rc::new(|text, selected| {
			if selected {
				theme().fg("accent", text)
			} else {
				theme().fg("muted", text)
			}
		}),
		description: select_style_closure("dim"),
		cursor: theme().fg("accent", "→ "),
		hint: select_style_closure("dim"),
	}
}

// Keep these helper items in the public surface for the interactive components.
pub fn terminal_capabilities() -> TerminalCapabilities {
	rusty_tui::terminal_image::get_capabilities()
}

pub fn theme_style_fn(token: ThemeToken) -> Box<dyn Fn(&str) -> String + Send + Sync> {
	style_closure(token)
}
