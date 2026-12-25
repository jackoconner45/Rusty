//! Port of `packages/tui/src/terminal-colors.ts`: OSC color reply and color-scheme parsing.

use serde::{Deserialize, Serialize};

/// sRGB channels (0-255).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct RgbColor {
	pub r: i32,
	pub g: i32,
	pub b: i32,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum TerminalColorScheme {
	Dark,
	Light,
}

/// Colors the terminal reports for its current theme.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct TerminalColors {
	pub foreground: Option<RgbColor>,
	pub background: Option<RgbColor>,
	pub palette: Option<Vec<RgbColor>>,
}

/// What an OSC color reply reports: default foreground (OSC 10), background (OSC 11), or palette index.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OscColorTarget {
	Foreground,
	Background,
	Index(u16),
}

impl OscColorTarget {
	pub fn as_palette_index(self) -> Option<u16> {
		if let OscColorTarget::Index(index) = self {
			Some(index)
		} else {
			None
		}
	}
}

fn hex_to_rgb(hex: &str) -> RgbColor {
	let normalized = hex.strip_prefix('#').unwrap_or(hex);
	let r = i32::from_str_radix(&normalized[0..2], 16).unwrap_or(0);
	let g = i32::from_str_radix(&normalized[2..4], 16).unwrap_or(0);
	let b = i32::from_str_radix(&normalized[4..6], 16).unwrap_or(0);
	RgbColor { r, g, b }
}

fn is_hex(channel: &str) -> bool {
	!channel.is_empty() && channel.chars().all(|c| c.is_ascii_hexdigit())
}

fn parse_osc_hex_channel(channel: &str) -> Option<i32> {
	if !is_hex(channel) {
		return None;
	}
	let max = 16i64.pow(channel.len() as u32) - 1;
	if max <= 0 {
		return None;
	}
	let value = i64::from_str_radix(channel, 16).ok()?;
	Some(((value as f64 / max as f64) * 255.0).round() as i32)
}

fn parse_osc_color_value(raw_value: &str) -> Option<RgbColor> {
	let value = raw_value.trim();
	if let Some(hex) = value.strip_prefix('#') {
		if hex.len() == 6 && is_hex(hex) {
			return Some(hex_to_rgb(value));
		}
		if hex.len() == 12 && is_hex(hex) {
			let r = parse_osc_hex_channel(&hex[0..4]);
			let g = parse_osc_hex_channel(&hex[4..8]);
			let b = parse_osc_hex_channel(&hex[8..12]);
			return match (r, g, b) {
				(Some(r), Some(g), Some(b)) => Some(RgbColor { r, g, b }),
				_ => None,
			};
		}
		return None;
	}

	let rgb_value = strip_rgba_prefix(value);
	let parts: Vec<&str> = rgb_value.split('/').collect();
	if parts.len() < 3 {
		return None;
	}
	let r = parse_osc_hex_channel(parts[0]);
	let g = parse_osc_hex_channel(parts[1]);
	let b = parse_osc_hex_channel(parts[2]);
	match (r, g, b) {
		(Some(r), Some(g), Some(b)) => Some(RgbColor { r, g, b }),
		_ => None,
	}
}

fn strip_rgba_prefix(value: &str) -> &str {
	let lower = value.to_ascii_lowercase();
	if lower.starts_with("rgba:") {
		&value[5..]
	} else if lower.starts_with("rgb:") {
		&value[4..]
	} else {
		value
	}
}

/// Parse an OSC 10, 11, or 4 color reply. Returns `None` when `data` is not such a reply; the
/// `rgb` is `None` when it is a reply with an unparseable color.
pub fn parse_osc_color_response(data: &str) -> Option<(OscColorTarget, Option<RgbColor>)> {
	// Pattern: ESC ] (10|11 | 4;<idx>) ; <value> (BEL | ST)
	if !data.starts_with("\x1b]") {
		return None;
	}
	let terminator_len = if data.ends_with('\x07') {
		1
	} else if data.ends_with("\x1b\\") {
		2
	} else {
		return None;
	};
	let body = &data[2..data.len() - terminator_len];
	let semicolon = body.find(';')?;
	let head = &body[..semicolon];
	let (target, value) = if head == "10" {
		(OscColorTarget::Foreground, &body[semicolon + 1..])
	} else if head == "11" {
		(OscColorTarget::Background, &body[semicolon + 1..])
	} else if head == "4" {
		let rest = &body[semicolon + 1..];
		let next = rest.find(';')?;
		let index_str = &rest[..next];
		if index_str.is_empty() || index_str.len() > 3 || !index_str.chars().all(|c| c.is_ascii_digit()) {
			return None;
		}
		(OscColorTarget::Index(index_str.parse().ok()?), &rest[next + 1..])
	} else {
		return None;
	};
	Some((target, parse_osc_color_value(value)))
}

/// Parse a color-scheme report (`CSI ?997;1n` = dark, `2` = light), repeated.
pub fn parse_terminal_color_scheme_report(data: &str) -> Option<TerminalColorScheme> {
	let mut rest = data;
	let mut last = None;
	if rest.is_empty() {
		return None;
	}
	while !rest.is_empty() {
		let inner = rest.strip_prefix("\x1b[?997;")?;
		let bytes = inner.as_bytes();
		if bytes.len() < 2 || bytes[1] != b'n' {
			return None;
		}
		let value = match bytes[0] {
			b'1' => TerminalColorScheme::Dark,
			b'2' => TerminalColorScheme::Light,
			_ => return None,
		};
		last = Some(value);
		rest = &inner[2..];
	}
	last
}

#[cfg(test)]
mod tests {
	use super::*;

	#[test]
	fn parses_color_scheme_reports() {
		assert_eq!(
			parse_terminal_color_scheme_report("\x1b[?997;1n"),
			Some(TerminalColorScheme::Dark)
		);
		assert_eq!(
			parse_terminal_color_scheme_report("\x1b[?997;2n"),
			Some(TerminalColorScheme::Light)
		);
		assert_eq!(
			parse_terminal_color_scheme_report("\x1b[?997;2n\x1b[?997;1n\x1b[?997;1n"),
			Some(TerminalColorScheme::Dark)
		);
		assert_eq!(
			parse_terminal_color_scheme_report("\x1b[?997;1n\x1b[?997;2n\x1b[?997;2n"),
			Some(TerminalColorScheme::Light)
		);
		assert_eq!(parse_terminal_color_scheme_report("\x1b[?997;3n"), None);
		assert_eq!(parse_terminal_color_scheme_report("\x1b[?996n"), None);
		assert_eq!(parse_terminal_color_scheme_report("x\x1b[?997;1n"), None);
	}

	#[test]
	fn parses_osc_color_responses() {
		assert_eq!(
			parse_osc_color_response("\x1b]10;rgb:ffff/ffff/ffff\x07"),
			Some((OscColorTarget::Foreground, Some(RgbColor { r: 255, g: 255, b: 255 })))
		);
		assert_eq!(
			parse_osc_color_response("\x1b]4;13;#ff0080\x1b\\"),
			Some((OscColorTarget::Index(13), Some(RgbColor { r: 255, g: 0, b: 128 })))
		);
		assert_eq!(
			parse_osc_color_response("\x1b]4;1;bogus\x07"),
			Some((OscColorTarget::Index(1), None))
		);
		assert_eq!(parse_osc_color_response("\x1b]12;#ffffff\x07"), None);
	}
}
