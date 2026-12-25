//! Port of `packages/tui/src/colors.ts`: color values, parsing, mixing, and ANSI styling.

use crate::oklab::{okhsl_to_rgb, oklab_to_linear_srgb, rgb_to_okhsl, rgb_to_oklab};
use crate::terminal_colors::RgbColor;

/// A concrete color. Every color converts to sRGB, so color math never fails.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Color {
	Indexed(u8),
	Rgb(RgbColor),
	Oklch { l: f64, c: f64, h: f64 },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TerminalColorMode {
	Color256,
	Truecolor,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ColorMixSpace {
	Oklch,
	Srgb,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct OklchChannels {
	pub l: f64,
	pub c: f64,
	pub h: f64,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct OkhslChannels {
	pub h: f64,
	pub s: f64,
	pub l: f64,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct TextAttributes {
	pub bold: bool,
	pub dim: bool,
	pub italic: bool,
	pub underline: bool,
	pub inverse: bool,
	pub strikethrough: bool,
}

#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct TextStyle {
	pub fg: Option<Color>,
	pub bg: Option<Color>,
	pub bold: bool,
	pub dim: bool,
	pub italic: bool,
	pub underline: bool,
	pub inverse: bool,
	pub strikethrough: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ColorError(pub String);

impl std::fmt::Display for ColorError {
	fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
		write!(f, "{}", self.0)
	}
}

impl std::error::Error for ColorError {}

pub fn indexed_color(index: u8) -> Color {
	Color::Indexed(index)
}

pub fn rgb_color(r: i32, g: i32, b: i32) -> Color {
	Color::Rgb(RgbColor { r, g, b })
}

pub fn oklch_color(l: f64, c: f64, h: f64) -> Color {
	Color::Oklch {
		l,
		c,
		h: ((h % 360.0) + 360.0) % 360.0,
	}
}

/// An OKHSL color, converted to sRGB.
pub fn okhsl_color(h: f64, s: f64, l: f64) -> Color {
	Color::Rgb(okhsl_to_rgb(h, s, l))
}

pub fn color_to_okhsl(color: Color) -> OkhslChannels {
	let (h, s, l) = rgb_to_okhsl(color_to_rgb(color));
	OkhslChannels { h, s, l }
}

fn parse_number(token: &str) -> Option<f64> {
	token.parse::<f64>().ok()
}

fn parse_hex_color(value: &str) -> Option<Color> {
	let body = value.strip_prefix('#')?;
	if body.len() != 3 && body.len() != 6 {
		return None;
	}
	if !body.chars().all(|c| c.is_ascii_hexdigit()) {
		return None;
	}
	let digits = if body.len() == 3 {
		body.chars().flat_map(|c| [c, c]).collect::<String>()
	} else {
		body.to_string()
	};
	let r = i32::from_str_radix(&digits[0..2], 16).ok()?;
	let g = i32::from_str_radix(&digits[2..4], 16).ok()?;
	let b = i32::from_str_radix(&digits[4..6], 16).ok()?;
	Some(rgb_color(r, g, b))
}

fn inner_function_args(value: &str, name: &str) -> Option<Vec<String>> {
	let lower = value.to_ascii_lowercase();
	let prefix = format!("{}(", name);
	if !lower.starts_with(&prefix) {
		return None;
	}
	let close = value.rfind(')')?;
	if close != value.len() - 1 {
		return None;
	}
	let inner = &value[prefix.len()..close];
	Some(inner.split_whitespace().map(|s| s.to_string()).collect())
}

/// Parse a color from a hex (`#rgb`, `#rrggbb`), OKLCH, or OKHSL string.
pub fn parse_color(value: &str) -> Result<Color, ColorError> {
	if let Some(color) = parse_hex_color(value) {
		return Ok(color);
	}

	if let Some(tokens) = inner_function_args(value, "oklch")
		&& let Some(color) = try_parse_oklch(&tokens)
	{
		return Ok(color);
	}

	if let Some(tokens) = inner_function_args(value, "okhsl")
		&& let Some(color) = try_parse_okhsl(&tokens)
	{
		return Ok(color);
	}

	Err(ColorError(format!("Invalid color value: {}", value)))
}

fn try_parse_oklch(tokens: &[String]) -> Option<Color> {
	if tokens.len() != 3 {
		return None;
	}
	let (l_token, l_pct) = strip_percent(&tokens[0]);
	let h_token = strip_deg(&tokens[2]);
	let l = parse_number(l_token)?;
	let c = parse_number(&tokens[1])?;
	let h = parse_number(h_token)?;
	let lightness = if l_pct { l / 100.0 } else { l };
	if !(0.0..=1.0).contains(&lightness) || c < 0.0 {
		return None;
	}
	Some(oklch_color(lightness, c, h))
}

fn try_parse_okhsl(tokens: &[String]) -> Option<Color> {
	if tokens.len() != 3 {
		return None;
	}
	let h_token = strip_deg(&tokens[0]);
	let (s_token, s_pct) = strip_percent(&tokens[1]);
	let (l_token, l_pct) = strip_percent(&tokens[2]);
	let h = parse_number(h_token)?;
	let s = parse_number(s_token)?;
	let l = parse_number(l_token)?;
	let saturation = if s_pct { s / 100.0 } else { s };
	let lightness = if l_pct { l / 100.0 } else { l };
	if !(0.0..=1.0).contains(&saturation) || !(0.0..=1.0).contains(&lightness) {
		return None;
	}
	Some(okhsl_color(h, saturation, lightness))
}

fn strip_percent(token: &str) -> (&str, bool) {
	match token.strip_suffix('%') {
		Some(rest) => (rest, true),
		None => (token, false),
	}
}

fn strip_deg(token: &str) -> &str {
	let lower = token.to_ascii_lowercase();
	if lower.ends_with("deg") {
		&token[..token.len() - 3]
	} else {
		token
	}
}

const BASIC_COLORS: [RgbColor; 16] = [
	RgbColor { r: 0, g: 0, b: 0 },
	RgbColor { r: 128, g: 0, b: 0 },
	RgbColor { r: 0, g: 128, b: 0 },
	RgbColor { r: 128, g: 128, b: 0 },
	RgbColor { r: 0, g: 0, b: 128 },
	RgbColor { r: 128, g: 0, b: 128 },
	RgbColor { r: 0, g: 128, b: 128 },
	RgbColor { r: 192, g: 192, b: 192 },
	RgbColor { r: 128, g: 128, b: 128 },
	RgbColor { r: 255, g: 0, b: 0 },
	RgbColor { r: 0, g: 255, b: 0 },
	RgbColor { r: 255, g: 255, b: 0 },
	RgbColor { r: 0, g: 0, b: 255 },
	RgbColor { r: 255, g: 0, b: 255 },
	RgbColor { r: 0, g: 255, b: 255 },
	RgbColor { r: 255, g: 255, b: 255 },
];
const CUBE_VALUES: [i32; 6] = [0, 95, 135, 175, 215, 255];

fn indexed_to_rgb(index: u8) -> RgbColor {
	if index < 16 {
		return BASIC_COLORS[index as usize];
	}
	if index < 232 {
		let cube_index = index as i32 - 16;
		return RgbColor {
			r: CUBE_VALUES[(cube_index / 36) as usize],
			g: CUBE_VALUES[((cube_index % 36) / 6) as usize],
			b: CUBE_VALUES[(cube_index % 6) as usize],
		};
	}
	let gray = 8 + (index as i32 - 232) * 10;
	RgbColor {
		r: gray,
		g: gray,
		b: gray,
	}
}

fn is_in_srgb_gamut(linear: [f64; 3]) -> bool {
	let epsilon = 1e-7;
	linear
		.iter()
		.all(|channel| *channel >= -epsilon && *channel <= 1.0 + epsilon)
}

fn oklch_to_rgb(l: f64, c: f64, h: f64) -> RgbColor {
	let radians = (h * std::f64::consts::PI) / 180.0;
	let cos = radians.cos();
	let sin = radians.sin();
	let at_chroma = |chroma: f64| oklab_to_linear_srgb([l, chroma * cos, chroma * sin]);

	let direct = at_chroma(c);
	if is_in_srgb_gamut(direct) {
		return linear_srgb_to_rgb(direct);
	}

	let mut linear = at_chroma(0.0);
	let mut low = 0.0;
	let mut high = c;
	for _ in 0..20 {
		let chroma = (low + high) / 2.0;
		let candidate = at_chroma(chroma);
		if is_in_srgb_gamut(candidate) {
			low = chroma;
			linear = candidate;
		} else {
			high = chroma;
		}
	}
	linear_srgb_to_rgb(linear)
}

fn linear_srgb_to_rgb(linear: [f64; 3]) -> RgbColor {
	crate::oklab::linear_srgb_to_rgb(linear)
}

pub fn color_to_rgb(color: Color) -> RgbColor {
	match color {
		Color::Indexed(index) => indexed_to_rgb(index),
		Color::Rgb(rgb) => rgb,
		Color::Oklch { l, c, h } => oklch_to_rgb(l, c, h),
	}
}

pub fn color_to_oklch(color: Color) -> OklchChannels {
	if let Color::Oklch { l, c, h } = color {
		return OklchChannels { l, c, h };
	}
	let [l, a, b] = rgb_to_oklab(color_to_rgb(color));
	OklchChannels {
		l,
		c: a.hypot(b),
		h: ((b.atan2(a) * 180.0) / std::f64::consts::PI + 360.0) % 360.0,
	}
}

pub fn color_to_hex(color: Color) -> String {
	let RgbColor { r, g, b } = color_to_rgb(color);
	let channel = |value: i32| format!("{:02x}", value.clamp(0, 255));
	format!("#{}{}{}", channel(r), channel(g), channel(b))
}

pub fn mix_colors(first: Color, second: Color, amount: f64, space: ColorMixSpace) -> Color {
	match space {
		ColorMixSpace::Srgb => {
			let a = color_to_rgb(first);
			let b = color_to_rgb(second);
			let mix = |x: i32, y: i32| (x as f64 + (y - x) as f64 * amount).round() as i32;
			rgb_color(mix(a.r, b.r), mix(a.g, b.g), mix(a.b, b.b))
		}
		ColorMixSpace::Oklch => {
			let a = color_to_oklch(first);
			let b = color_to_oklch(second);
			let first_hue = if a.c < 1e-7 { b.h } else { a.h };
			let second_hue = if b.c < 1e-7 { first_hue } else { b.h };
			let hue_delta = ((second_hue - first_hue + 540.0) % 360.0) - 180.0;
			oklch_color(
				a.l + (b.l - a.l) * amount,
				a.c + (b.c - a.c) * amount,
				first_hue + hue_delta * amount,
			)
		}
	}
}

fn find_closest(values: &[i32], target: i32) -> usize {
	let mut closest_index = 0usize;
	let mut closest_distance = f64::INFINITY;
	for (index, value) in values.iter().enumerate() {
		let distance = (target - value).abs() as f64;
		if distance < closest_distance {
			closest_index = index;
			closest_distance = distance;
		}
	}
	closest_index
}

fn color_distance(first: RgbColor, second: RgbColor) -> f64 {
	let dr = (first.r - second.r) as f64;
	let dg = (first.g - second.g) as f64;
	let db = (first.b - second.b) as f64;
	dr * dr * 0.299 + dg * dg * 0.587 + db * db * 0.114
}

fn rgb_to_ansi256(color: RgbColor) -> i32 {
	let r_index = find_closest(&CUBE_VALUES, color.r);
	let g_index = find_closest(&CUBE_VALUES, color.g);
	let b_index = find_closest(&CUBE_VALUES, color.b);
	let cube_color = RgbColor {
		r: CUBE_VALUES[r_index],
		g: CUBE_VALUES[g_index],
		b: CUBE_VALUES[b_index],
	};
	let cube_index = 16 + 36 * r_index as i32 + 6 * g_index as i32 + b_index as i32;

	let gray = (0.299 * color.r as f64 + 0.587 * color.g as f64 + 0.114 * color.b as f64).round() as i32;
	let gray_values: Vec<i32> = (0..24).map(|index| 8 + index * 10).collect();
	let gray_offset = find_closest(&gray_values, gray);
	let gray_value = gray_values[gray_offset];
	let spread = color.r.max(color.g).max(color.b) - color.r.min(color.g).min(color.b);
	if spread < 10
		&& color_distance(
			color,
			RgbColor {
				r: gray_value,
				g: gray_value,
				b: gray_value,
			},
		) < color_distance(color, cube_color)
	{
		return 232 + gray_offset as i32;
	}
	cube_index
}

fn color_ansi(color: Color, mode: TerminalColorMode, background: bool) -> String {
	if let Color::Indexed(index) = color {
		return format!("\x1b[{};5;{}m", if background { 48 } else { 38 }, index);
	}
	let rgb = color_to_rgb(color);
	if mode == TerminalColorMode::Truecolor {
		return format!(
			"\x1b[{};2;{};{};{}m",
			if background { 48 } else { 38 },
			rgb.r,
			rgb.g,
			rgb.b
		);
	}
	format!("\x1b[{};5;{}m", if background { 48 } else { 38 }, rgb_to_ansi256(rgb))
}

pub fn foreground_ansi(color: Color, mode: TerminalColorMode) -> String {
	color_ansi(color, mode, false)
}

pub fn background_ansi(color: Color, mode: TerminalColorMode) -> String {
	color_ansi(color, mode, true)
}

pub fn style_text(text: &str, options: &TextStyle, mode: TerminalColorMode) -> String {
	let fg = options.fg.map(|c| foreground_ansi(c, mode));
	let bg = options.bg.map(|c| background_ansi(c, mode));
	style_text_with_ansi(text, fg.as_deref(), bg.as_deref(), &attributes_of(options))
}

fn attributes_of(options: &TextStyle) -> TextAttributes {
	TextAttributes {
		bold: options.bold,
		dim: options.dim,
		italic: options.italic,
		underline: options.underline,
		inverse: options.inverse,
		strikethrough: options.strikethrough,
	}
}

/// Like `style_text`, but with precomputed color escape sequences.
pub fn style_text_with_ansi(
	text: &str,
	fg_ansi: Option<&str>,
	bg_ansi: Option<&str>,
	options: &TextAttributes,
) -> String {
	let mut prefix = String::new();
	let mut suffix = String::new();
	if let Some(fg) = fg_ansi {
		prefix.push_str(fg);
		suffix = "\x1b[39m".to_string();
	}
	if let Some(bg) = bg_ansi {
		prefix.push_str(bg);
		suffix = format!("\x1b[49m{}", suffix);
	}
	if options.bold {
		prefix.push_str("\x1b[1m");
	}
	if options.dim {
		prefix.push_str("\x1b[2m");
	}
	if options.bold || options.dim {
		suffix = format!("\x1b[22m{}", suffix);
	}
	if options.italic {
		prefix.push_str("\x1b[3m");
		suffix = format!("\x1b[23m{}", suffix);
	}
	if options.underline {
		prefix.push_str("\x1b[4m");
		suffix = format!("\x1b[24m{}", suffix);
	}
	if options.inverse {
		prefix.push_str("\x1b[7m");
		suffix = format!("\x1b[27m{}", suffix);
	}
	if options.strikethrough {
		prefix.push_str("\x1b[9m");
		suffix = format!("\x1b[29m{}", suffix);
	}
	format!("{}{}{}", prefix, text, suffix)
}

#[cfg(test)]
mod tests {
	use super::*;

	fn rgb_eq(color: Color, r: i32, g: i32, b: i32) -> bool {
		color_to_rgb(color) == RgbColor { r, g, b }
	}

	#[test]
	fn parses_hex_and_oklch() {
		assert_eq!(parse_color("#abc").unwrap(), rgb_color(170, 187, 204));
		assert_eq!(
			parse_color("oklch(62% 0.1 200)").unwrap(),
			oklch_color(0.62, 0.1, 200.0)
		);
		assert!(parse_color("").is_err());
		assert!(parse_color("red").is_err());
	}

	#[test]
	fn gamut_maps_oklch() {
		assert!(rgb_eq(oklch_color(0.627955, 0.257683, 29.2339), 255, 0, 0));
		assert!(rgb_eq(oklch_color(1.0, 0.3, 150.0), 255, 255, 255));
		assert!(rgb_eq(oklch_color(0.0, 0.3, 150.0), 0, 0, 0));
	}

	#[test]
	fn parses_okhsl_and_round_trips() {
		assert!(rgb_eq(parse_color("okhsl(29.23 100% 56.8%)").unwrap(), 255, 0, 0));
		assert_eq!(
			parse_color("OKHSL(250deg 60% 55%)").unwrap(),
			okhsl_color(250.0, 0.6, 0.55)
		);
		assert!(parse_color("okhsl(250 160% 55%)").is_err());
		for hex in ["#4f8eb3", "#20242a", "#f8f9fa"] {
			let channels = color_to_okhsl(parse_color(hex).unwrap());
			assert_eq!(color_to_hex(okhsl_color(channels.h, channels.s, channels.l)), hex);
		}
	}

	#[test]
	fn styles_text_and_closes_in_reverse() {
		let options = TextStyle {
			fg: Some(rgb_color(18, 52, 86)),
			bg: Some(indexed_color(9)),
			bold: true,
			italic: true,
			..Default::default()
		};
		assert_eq!(
			style_text("Ready", &options, TerminalColorMode::Truecolor),
			"\x1b[38;2;18;52;86m\x1b[48;5;9m\x1b[1m\x1b[3mReady\x1b[23m\x1b[22m\x1b[49m\x1b[39m"
		);
		let fg_only = TextStyle {
			fg: Some(rgb_color(18, 52, 86)),
			..Default::default()
		};
		let out = style_text("Ready", &fg_only, TerminalColorMode::Color256);
		assert!(out.starts_with("\x1b[38;5;"));
		assert!(out.ends_with("mReady\x1b[39m"));
	}
}
