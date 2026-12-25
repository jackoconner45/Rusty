//! Port of `packages/coding-agent/src/core/export-html/ansi-to-html.ts`.
//!
//! Converts terminal ANSI color/style codes to HTML with inline styles.
//! Supports standard/bright colors, 256-color palette, RGB true color, bold,
//! dim, italic, underline, reset, and OSC 8 hyperlinks with http, https, or
//! mailto URLs. Other CSI, OSC, and APC sequences and stray ESC characters are
//! dropped.

use std::sync::OnceLock;

use regex::Regex;

/// Standard ANSI color palette (0-15).
const ANSI_COLORS: [&str; 16] = [
	"#000000", "#800000", "#008000", "#808000", "#000080", "#800080", "#008080", "#c0c0c0", "#808080", "#ff0000",
	"#00ff00", "#ffff00", "#0000ff", "#ff00ff", "#00ffff", "#ffffff",
];

fn ansi_regex() -> &'static Regex {
	static REGEX: OnceLock<Regex> = OnceLock::new();
	REGEX.get_or_init(|| {
		Regex::new(
			r"\x1b\[([\d;]*)m|\x1b\[[0-?]*[ -/]*[@-~]|\x1b\]([^\x07\x1b]*)(?:\x07|\x1b\\)|\x1b_[^\x07\x1b]*(?:\x07|\x1b\\)",
		)
		.expect("ANSI escape regex")
	})
}

fn osc8_regex() -> &'static Regex {
	static REGEX: OnceLock<Regex> = OnceLock::new();
	REGEX.get_or_init(|| Regex::new(r"(?s)^8;[^;]*;(.*)$").expect("OSC 8 regex"))
}

fn safe_link_regex() -> &'static Regex {
	static REGEX: OnceLock<Regex> = OnceLock::new();
	REGEX.get_or_init(|| Regex::new(r"(?i)^(?:https?:|mailto:)").expect("safe link regex"))
}

/// Convert a 256-color index to hex.
fn color256_to_hex(index: u32) -> String {
	if index < 16 {
		return ANSI_COLORS[index as usize].to_string();
	}
	if index < 232 {
		let cube_index = index - 16;
		let red = cube_index / 36;
		let green = (cube_index % 36) / 6;
		let blue = cube_index % 6;
		let component = |value: u32| if value == 0 { 0 } else { 55 + value * 40 };
		return format!("#{:02x}{:02x}{:02x}", component(red), component(green), component(blue));
	}
	let gray = 8 + (index - 232) * 10;
	format!("#{gray:02x}{gray:02x}{gray:02x}")
}

/// Escape HTML special characters.
pub fn escape_html(text: &str) -> String {
	let mut escaped = String::with_capacity(text.len());
	for character in text.chars() {
		match character {
			'&' => escaped.push_str("&amp;"),
			'<' => escaped.push_str("&lt;"),
			'>' => escaped.push_str("&gt;"),
			'"' => escaped.push_str("&quot;"),
			'\'' => escaped.push_str("&#039;"),
			other => escaped.push(other),
		}
	}
	escaped
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
struct TextStyle {
	fg: Option<String>,
	bg: Option<String>,
	bold: bool,
	dim: bool,
	italic: bool,
	underline: bool,
}

fn style_to_inline_css(style: &TextStyle) -> String {
	let mut parts: Vec<String> = Vec::new();
	if let Some(fg) = &style.fg {
		parts.push(format!("color:{fg}"));
	}
	if let Some(bg) = &style.bg {
		parts.push(format!("background-color:{bg}"));
	}
	if style.bold {
		parts.push("font-weight:bold".to_string());
	}
	if style.dim {
		parts.push("opacity:0.6".to_string());
	}
	if style.italic {
		parts.push("font-style:italic".to_string());
	}
	if style.underline {
		parts.push("text-decoration:underline".to_string());
	}
	parts.join(";")
}

fn has_style(style: &TextStyle) -> bool {
	style.fg.is_some() || style.bg.is_some() || style.bold || style.dim || style.italic || style.underline
}

fn apply_sgr_code(params: &[u32], style: &mut TextStyle) {
	let mut index = 0;
	while index < params.len() {
		let code = params[index];
		match code {
			0 => {
				style.fg = None;
				style.bg = None;
				style.bold = false;
				style.dim = false;
				style.italic = false;
				style.underline = false;
			}
			1 => style.bold = true,
			2 => style.dim = true,
			3 => style.italic = true,
			4 => style.underline = true,
			22 => {
				style.bold = false;
				style.dim = false;
			}
			23 => style.italic = false,
			24 => style.underline = false,
			30..=37 => style.fg = Some(ANSI_COLORS[(code - 30) as usize].to_string()),
			38 => {
				if params.get(index + 1) == Some(&5) && params.len() > index + 2 {
					style.fg = Some(color256_to_hex(params[index + 2]));
					index += 2;
				} else if params.get(index + 1) == Some(&2) && params.len() > index + 4 {
					style.fg = Some(format!(
						"rgb({},{},{})",
						params[index + 2],
						params[index + 3],
						params[index + 4]
					));
					index += 4;
				}
			}
			39 => style.fg = None,
			40..=47 => style.bg = Some(ANSI_COLORS[(code - 40) as usize].to_string()),
			48 => {
				if params.get(index + 1) == Some(&5) && params.len() > index + 2 {
					style.bg = Some(color256_to_hex(params[index + 2]));
					index += 2;
				} else if params.get(index + 1) == Some(&2) && params.len() > index + 4 {
					style.bg = Some(format!(
						"rgb({},{},{})",
						params[index + 2],
						params[index + 3],
						params[index + 4]
					));
					index += 4;
				}
			}
			49 => style.bg = None,
			90..=97 => style.fg = Some(ANSI_COLORS[(code - 90 + 8) as usize].to_string()),
			100..=107 => style.bg = Some(ANSI_COLORS[(code - 100 + 8) as usize].to_string()),
			_ => {}
		}
		index += 1;
	}
}

/// Remove all escape sequences matched by the converter, plus stray ESC characters.
pub fn strip_ansi_escapes(text: &str) -> String {
	let stripped = ansi_regex().replace_all(text, "");
	stripped.replace('\x1b', "")
}

fn param_value(param: &str) -> u32 {
	param.parse::<u32>().unwrap_or(0)
}

/// Convert ANSI-escaped text to HTML with inline styles.
pub fn ansi_to_html(text: &str) -> String {
	let mut style = TextStyle::default();
	let mut result = String::new();
	let mut last_index = 0;
	let mut in_span = false;
	let mut in_link = false;

	for captures in ansi_regex().captures_iter(text) {
		let matched = captures.get(0).expect("whole match");
		let before_text = &text[last_index..matched.start()];
		if !before_text.is_empty() {
			result.push_str(&escape_html(&before_text.replace('\x1b', "")));
		}

		if let Some(sgr) = captures.get(1) {
			let param_str = sgr.as_str();
			let params: Vec<u32> = if param_str.is_empty() {
				vec![0]
			} else {
				param_str.split(';').map(param_value).collect()
			};

			if in_span {
				result.push_str("</span>");
				in_span = false;
			}
			apply_sgr_code(&params, &mut style);
			if has_style(&style) {
				result.push_str(&format!("<span style=\"{}\">", style_to_inline_css(&style)));
				in_span = true;
			}
		} else if let Some(osc) = captures.get(2)
			&& let Some(hyperlink) = osc8_regex().captures(osc.as_str())
		{
			let url = hyperlink
				.get(1)
				.map(|value| value.as_str())
				.unwrap_or("")
				.trim()
				.chars()
				.filter(|character| !character.is_ascii_control())
				.collect::<String>();

			if in_span {
				result.push_str("</span>");
				in_span = false;
			}
			if in_link {
				result.push_str("</a>");
				in_link = false;
			}
			if !url.is_empty() && safe_link_regex().is_match(&url) {
				result.push_str(&format!("<a href=\"{}\">", escape_html(&url)));
				in_link = true;
			}
			if has_style(&style) {
				result.push_str(&format!("<span style=\"{}\">", style_to_inline_css(&style)));
				in_span = true;
			}
		}

		last_index = matched.end();
	}

	let remaining_text = &text[last_index..];
	if !remaining_text.is_empty() {
		result.push_str(&escape_html(&remaining_text.replace('\x1b', "")));
	}

	if in_span {
		result.push_str("</span>");
	}
	if in_link {
		result.push_str("</a>");
	}

	result
}

/// Convert an array of ANSI-escaped lines to HTML; each line becomes a div.
pub fn ansi_lines_to_html(lines: &[String]) -> String {
	lines
		.iter()
		.map(|line| {
			let html = ansi_to_html(line);
			let body = if html.is_empty() { "&nbsp;".to_string() } else { html };
			format!("<div class=\"ansi-line\">{body}</div>")
		})
		.collect()
}

#[cfg(test)]
mod tests {
	use super::*;

	fn link(url: &str, text: &str, end: &str) -> String {
		format!("\x1b]8;;{url}{end}{text}\x1b]8;;{end}")
	}

	#[test]
	fn converts_osc8_hyperlinks_to_anchors() {
		let link_text = link("https://example.com/a?b=1&c=2", "\x1b[4mdocs\x1b[24m", "\x1b\\");
		assert_eq!(
			ansi_to_html(&format!("see {link_text}.")),
			"see <a href=\"https://example.com/a?b=1&amp;c=2\"><span style=\"text-decoration:underline\">docs</span></a>."
		);
		assert_eq!(
			ansi_to_html(&link("mailto:me@example.com", "mail", "\x07")),
			"<a href=\"mailto:me@example.com\">mail</a>"
		);
	}

	#[test]
	fn keeps_styled_text_inside_the_anchor() {
		assert_eq!(
			ansi_to_html("\x1b[31mred \x1b]8;;https://example.com\x1b\\link"),
			"<span style=\"color:#800000\">red </span><a href=\"https://example.com\"><span style=\"color:#800000\">link</span></a>"
		);
	}

	#[test]
	fn drops_unsafe_links_and_other_sequences() {
		assert_eq!(ansi_to_html(&link("javascript:alert(1)", "x", "\x1b\\")), "x");
		assert_eq!(ansi_to_html(&link("java\x01script:alert(1)", "x", "\x1b\\")), "x");
		assert_eq!(
			ansi_to_html("\x1b]0;title\x07a\x1b[2Kb\x1b]133;A\x1b\\c\x1b_pi:c\x07d\x1be"),
			"abcde"
		);
	}

	#[test]
	fn renders_256_color_and_rgb() {
		assert_eq!(
			ansi_to_html("\x1b[38;5;196mx\x1b[0m"),
			"<span style=\"color:#ff0000\">x</span>"
		);
		assert_eq!(
			ansi_to_html("\x1b[38;2;1;2;3mx\x1b[0m"),
			"<span style=\"color:rgb(1,2,3)\">x</span>"
		);
	}

	#[test]
	fn does_not_insert_source_whitespace_between_lines() {
		assert_eq!(
			ansi_lines_to_html(&["one".to_string(), "two".to_string()]),
			"<div class=\"ansi-line\">one</div><div class=\"ansi-line\">two</div>"
		);
	}
}
