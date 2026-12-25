//! Port of `packages/coding-agent/src/modes/interactive/theme/system-theme.ts`.
//!
//! The `system` theme derives pi's colors from the terminal's own theme: hue families from the palette,
//! lightness from contrast curves, and OKHSL/OKLCH gamut limits that keep palette colors from gaining
//! chroma at other lightnesses.

#![allow(clippy::excessive_precision, clippy::too_many_lines)]

use std::f64::consts::E;
use std::sync::LazyLock;

use indexmap::IndexMap;
use rusty_tui::colors::{color_to_okhsl, color_to_oklch, color_to_rgb, okhsl_color, oklch_color, rgb_color};
use rusty_tui::oklab::oklab_to_okhsl_lightness;
use rusty_tui::terminal_colors::RgbColor;

use super::theme::TerminalTheme;
use super::theme_tokens::{ThemeBg, ThemeColor, ThemeColorSpec, ThemeToken};

pub const SYSTEM_THEME_NAME: &str = "system";

struct Family {
	hue: f64,
	sat_min: f64,
	sat_max: f64,
	slot: usize,
}

const FAMILIES: &[(&str, Family)] = &[
	(
		"neutral",
		Family {
			hue: 231.49,
			sat_min: 0.02,
			sat_max: 0.08,
			slot: 8,
		},
	),
	(
		"blue",
		Family {
			hue: 231.49,
			sat_min: 0.1,
			sat_max: 0.68,
			slot: 4,
		},
	),
	(
		"green",
		Family {
			hue: 158.68,
			sat_min: 0.1,
			sat_max: 0.76,
			slot: 2,
		},
	),
	(
		"red",
		Family {
			hue: 20.0,
			sat_min: 0.1,
			sat_max: 0.92,
			slot: 1,
		},
	),
	(
		"yellow",
		Family {
			hue: 82.36,
			sat_min: 0.5,
			sat_max: 1.0,
			slot: 3,
		},
	),
	(
		"orange",
		Family {
			hue: 52.0,
			sat_min: 0.12,
			sat_max: 0.85,
			slot: 3,
		},
	),
	(
		"violet",
		Family {
			hue: 295.0,
			sat_min: 0.2,
			sat_max: 0.6,
			slot: 5,
		},
	),
	(
		"calamine",
		Family {
			hue: 202.43,
			sat_min: 0.1,
			sat_max: 0.74,
			slot: 6,
		},
	),
	(
		"thinkingSlate",
		Family {
			hue: 231.49,
			sat_min: 0.08,
			sat_max: 0.2,
			slot: 4,
		},
	),
	(
		"thinkingBlue",
		Family {
			hue: 231.49,
			sat_min: 0.2,
			sat_max: 0.45,
			slot: 4,
		},
	),
	(
		"thinkingPeriwinkle",
		Family {
			hue: 263.25,
			sat_min: 0.3,
			sat_max: 0.6,
			slot: 6,
		},
	),
	(
		"thinkingViolet",
		Family {
			hue: 295.0,
			sat_min: 0.4,
			sat_max: 0.75,
			slot: 5,
		},
	),
	(
		"thinkingMagenta",
		Family {
			hue: 337.5,
			sat_min: 0.5,
			sat_max: 0.85,
			slot: 13,
		},
	),
	(
		"thinkingRed",
		Family {
			hue: 20.0,
			sat_min: 0.95,
			sat_max: 1.0,
			slot: 1,
		},
	),
];

fn family(name: &str) -> Family {
	let entry = FAMILIES.iter().find(|(key, _)| *key == name).expect("known family");
	Family {
		hue: entry.1.hue,
		sat_min: entry.1.sat_min,
		sat_max: entry.1.sat_max,
		slot: entry.1.slot,
	}
}

const TOKEN_FAMILIES: &[(ThemeToken, &str)] = &[
	("selectedBg", "blue"),
	("searchMatchBg", "orange"),
	("userMessageBg", "blue"),
	("customMessageBg", "violet"),
	("toolPendingBg", "neutral"),
	("toolSuccessBg", "green"),
	("toolErrorBg", "red"),
	("text", "neutral"),
	("userMessageText", "neutral"),
	("customMessageText", "neutral"),
	("toolTitle", "neutral"),
	("syntaxOperator", "neutral"),
	("syntaxPunctuation", "neutral"),
	("muted", "neutral"),
	("dim", "neutral"),
	("thinkingText", "neutral"),
	("toolOutput", "neutral"),
	("mdLinkUrl", "neutral"),
	("mdQuote", "neutral"),
	("mdQuoteBorder", "neutral"),
	("mdHr", "neutral"),
	("mdCodeBlockBorder", "neutral"),
	("toolDiffContext", "neutral"),
	("syntaxComment", "neutral"),
	("scrollbarTrack", "neutral"),
	("scrollbarThumb", "neutral"),
	("searchMatchText", "neutral"),
	("borderMuted", "neutral"),
	("accent", "violet"),
	("borderAccent", "violet"),
	("customMessageLabel", "violet"),
	("mdCode", "violet"),
	("mdListBullet", "violet"),
	("syntaxType", "violet"),
	("border", "blue"),
	("mdLink", "blue"),
	("syntaxKeyword", "blue"),
	("syntaxVariable", "calamine"),
	("success", "green"),
	("mdCodeBlock", "green"),
	("toolDiffAdded", "green"),
	("bashMode", "green"),
	("syntaxNumber", "green"),
	("error", "red"),
	("toolDiffRemoved", "red"),
	("warning", "yellow"),
	("mdHeading", "yellow"),
	("syntaxFunction", "yellow"),
	("syntaxString", "orange"),
	("thinkingOff", "neutral"),
	("thinkingMinimal", "thinkingSlate"),
	("thinkingLow", "thinkingBlue"),
	("thinkingMedium", "thinkingPeriwinkle"),
	("thinkingHigh", "thinkingViolet"),
	("thinkingXhigh", "thinkingMagenta"),
	("thinkingMax", "thinkingRed"),
];

fn family_name_of(token: &str) -> &'static str {
	TOKEN_FAMILIES
		.iter()
		.find(|(key, _)| *key == token)
		.expect("known theme token")
		.1
}

fn token_slot(token: &str) -> Option<usize> {
	match token {
		"syntaxString" => Some(2),
		"syntaxNumber" => Some(5),
		"searchMatchBg" => Some(3),
		_ => None,
	}
}

#[derive(Clone, Copy)]
struct Curve {
	coefficients: [f64; 6],
	reachable: [f64; 2],
}

#[derive(Clone, Copy)]
enum Level {
	Panel,
	Track,
	Thinking0,
	Thinking1,
	Thinking2,
	Thinking3,
	Thinking4,
	Thinking5,
	Thinking6,
	Subtle,
	Thumb,
	Readable,
	Emphasis,
	TextOnPanel,
	Text,
}

fn curve(level: Level, appearance: TerminalTheme) -> Curve {
	let dark = matches!(appearance, TerminalTheme::Dark);
	macro_rules! c {
		($coefs:expr, $reachable:expr) => {
			Curve {
				coefficients: $coefs,
				reachable: $reachable,
			}
		};
	}
	match level {
		Level::Panel => {
			if dark {
				c!([0.29131, -0.39746, 2.33185, -0.85524, -1.2076, 0.86276], [0.0, 0.979])
			} else {
				c!(
					[-3.74073, 27.94549, -78.44258, 112.6798, -79.60015, 22.11277],
					[0.348, 1.0]
				)
			}
		}
		Level::Track => {
			if dark {
				c!([0.39028, -0.23015, 0.83573, 2.43829, -4.38292, 2.01582], [0.0, 0.946])
			} else {
				c!(
					[-5.24921, 38.37322, -107.28833, 152.10005, -106.17127, 29.18061],
					[0.368, 1.0]
				)
			}
		}
		Level::Thinking0 => {
			if dark {
				c!([0.52988, -0.05809, -0.30924, 4.63567, -6.52933, 2.89108], [0.0, 0.873])
			} else {
				c!(
					[-28.27749, 182.85284, -469.62416, 603.15916, -384.59976, 97.35147],
					[0.51, 1.0]
				)
			}
		}
		Level::Thinking1 => {
			if dark {
				c!([0.55278, -0.03667, -0.45659, 4.95347, -6.90265, 3.0706], [0.0, 0.858])
			} else {
				c!(
					[-37.10484, 235.86282, -596.62344, 754.3633, -474.00763, 118.3551],
					[0.535, 1.0]
				)
			}
		}
		Level::Thinking2 => {
			if dark {
				c!([0.57486, -0.01765, -0.58987, 5.25227, -7.27175, 3.25532], [0.0, 0.842])
			} else {
				c!(
					[-59.89653, 377.05024, -945.07843, 1182.03145, -734.96375, 181.68658],
					[0.556, 1.0]
				)
			}
		}
		Level::Thinking3 => {
			if dark {
				c!([0.59621, -0.00062, -0.71148, 5.53588, -7.6392, 3.44606], [0.0, 0.827])
			} else {
				c!(
					[-72.07122, 445.84082, -1099.57352, 1353.88793, -829.53392, 202.26164],
					[0.58, 1.0]
				)
			}
		}
		Level::Thinking4 => {
			if dark {
				c!([0.61691, 0.01462, -0.82288, 5.80651, -8.00641, 3.64333], [0.0, 0.811])
			} else {
				c!(
					[-110.14338, 674.21488, -1645.75941, 2004.32367, -1215.15899, 293.3183],
					[0.6, 1.0]
				)
			}
		}
		Level::Thinking5 => {
			if dark {
				c!([0.63702, 0.02826, -0.92498, 6.06465, -8.37246, 3.84651], [0.0, 0.795])
			} else {
				c!(
					[-175.47701, 1063.54495, -2570.70594, 3098.80776, -1860.15527, 444.76392],
					[0.62, 1.0]
				)
			}
		}
		Level::Thinking6 => {
			if dark {
				c!([0.65658, 0.04044, -1.01835, 6.30989, -8.73529, 4.05439], [0.0, 0.779])
			} else {
				c!(
					[-183.81712, 1094.70055, -2602.68539, 3088.71276, -1826.91131, 430.75931],
					[0.643, 1.0]
				)
			}
		}
		Level::Subtle => {
			if dark {
				c!([0.56762, -0.02475, -0.5383, 5.12628, -7.10931, 3.17324], [0.0, 0.848])
			} else {
				c!(
					[-232.85459, 1376.54473, -3249.11801, 3827.91186, -2248.29472, 526.55751],
					[0.657, 1.0]
				)
			}
		}
		Level::Thumb => {
			if dark {
				c!([0.60323, 0.00278, -0.73328, 5.57157, -7.68067, 3.46933], [0.0, 0.823])
			} else {
				c!(
					[-82.89897, 511.01355, -1255.98095, 1540.76821, -940.68087, 228.58523],
					[0.586, 1.0]
				)
			}
		}
		Level::Readable => {
			if dark {
				c!([0.66937, 0.04704, -1.06871, 6.43941, -8.9332, 4.17229], [0.0, 0.77])
			} else {
				c!(
					[
						-1554.52576,
						8733.56817,
						-19604.93507,
						21977.72696,
						-12300.99599,
						2749.81288
					],
					[0.751, 1.0]
				)
			}
		}
		Level::Emphasis => {
			if dark {
				c!([0.7303, 0.07695, -1.31626, 7.1681, -10.14436, 4.92846], [0.0, 0.712])
			} else {
				c!(
					[
						-4948.31942,
						26870.91986,
						-58334.48399,
						63280.17197,
						-34298.01053,
						7430.30146
					],
					[0.811, 1.0]
				)
			}
		}
		Level::TextOnPanel => {
			if dark {
				c!([0.86713, 0.05232, -0.89428, 4.79014, -5.5432, 1.75023], [0.0, 0.542])
			} else {
				c!(
					[
						-8570.89457,
						43954.60805,
						-90084.00702,
						92220.6791,
						-47152.15802,
						9632.27113
					],
					[0.867, 1.0]
				)
			}
		}
		Level::Text => {
			if dark {
				c!([0.89242, 0.02311, -0.44862, 2.34417, -0.06084, -2.63844], [0.0, 0.5])
			} else {
				c!(
					[
						-2004.67048,
						6664.47299,
						-6060.70202,
						-1792.61209,
						5133.82359,
						-1939.85583
					],
					[0.894, 1.0]
				)
			}
		}
	}
}

#[derive(Clone, Copy, PartialEq, Eq, Hash)]
enum Surface {
	Background,
	Token(ThemeBg),
}

impl Surface {
	fn key(self) -> &'static str {
		match self {
			Surface::Background => "background",
			Surface::Token(token) => token,
		}
	}
}

struct Rule {
	token: ThemeToken,
	on: Vec<Surface>,
	level: Level,
}

const TOOL_PANELS: &[Surface] = &[
	Surface::Token("toolPendingBg"),
	Surface::Token("toolSuccessBg"),
	Surface::Token("toolErrorBg"),
];
const PANELS: &[ThemeBg] = &[
	"userMessageBg",
	"toolPendingBg",
	"toolSuccessBg",
	"toolErrorBg",
	"selectedBg",
	"searchMatchBg",
	"customMessageBg",
];

fn each(tokens: &[&'static str], on: &[Surface], level: Level) -> Vec<Rule> {
	tokens
		.iter()
		.map(|token| Rule {
			token,
			on: on.to_vec(),
			level,
		})
		.collect()
}

fn rules() -> &'static Vec<Rule> {
	static RULES: LazyLock<Vec<Rule>> = LazyLock::new(|| {
		let bg = vec![Surface::Background];
		let mut bg_selected_tool = bg.clone();
		bg_selected_tool.push(Surface::Token("selectedBg"));
		bg_selected_tool.extend_from_slice(TOOL_PANELS);
		let mut bg_selected_custom_tool = bg_selected_tool.clone();
		bg_selected_custom_tool.push(Surface::Token("customMessageBg"));
		let mut bg_custom_selected_tool = bg_selected_tool.clone();
		bg_custom_selected_tool.push(Surface::Token("customMessageBg"));
		let mut bg_tool = bg.clone();
		bg_tool.extend_from_slice(TOOL_PANELS);
		let mut bg_message = bg.clone();
		bg_message.extend_from_slice(&[Surface::Token("userMessageBg"), Surface::Token("customMessageBg")]);
		let mut bg_message_tool = bg_message.clone();
		bg_message_tool.extend_from_slice(TOOL_PANELS);
		let mut custom_tool = vec![Surface::Token("customMessageBg")];
		custom_tool.extend_from_slice(TOOL_PANELS);

		let mut rules: Vec<Rule> = Vec::new();
		rules.extend(each(PANELS, &bg, Level::Panel));
		rules.push(Rule {
			token: "text",
			on: bg.clone(),
			level: Level::Text,
		});
		rules.push(Rule {
			token: "text",
			on: vec![Surface::Token("selectedBg")],
			level: Level::TextOnPanel,
		});
		rules.push(Rule {
			token: "userMessageText",
			on: vec![Surface::Token("userMessageBg")],
			level: Level::TextOnPanel,
		});
		rules.push(Rule {
			token: "toolTitle",
			on: TOOL_PANELS.to_vec(),
			level: Level::TextOnPanel,
		});
		rules.extend(each(
			&["accent", "success", "error", "warning"],
			&bg_selected_tool,
			Level::Readable,
		));
		rules.push(Rule {
			token: "muted",
			on: bg_selected_custom_tool.clone(),
			level: Level::Readable,
		});
		rules.push(Rule {
			token: "dim",
			on: bg_selected_custom_tool,
			level: Level::Subtle,
		});
		rules.push(Rule {
			token: "thinkingText",
			on: bg.clone(),
			level: Level::Readable,
		});
		rules.push(Rule {
			token: "customMessageText",
			on: custom_tool.clone(),
			level: Level::Readable,
		});
		rules.push(Rule {
			token: "customMessageLabel",
			on: bg_custom_selected_tool,
			level: Level::Readable,
		});
		rules.push(Rule {
			token: "toolOutput",
			on: bg_tool.clone(),
			level: Level::Readable,
		});
		rules.extend(each(
			&[
				"mdHeading",
				"mdLink",
				"mdLinkUrl",
				"mdCode",
				"mdQuote",
				"mdCodeBlockBorder",
				"mdListBullet",
			],
			&bg_message,
			Level::Readable,
		));
		rules.push(Rule {
			token: "mdCodeBlock",
			on: bg_message_tool.clone(),
			level: Level::Readable,
		});
		rules.extend(each(
			&["toolDiffAdded", "toolDiffRemoved", "toolDiffContext"],
			&bg_tool,
			Level::Readable,
		));
		rules.extend(each(
			&[
				"syntaxComment",
				"syntaxKeyword",
				"syntaxFunction",
				"syntaxVariable",
				"syntaxString",
				"syntaxNumber",
				"syntaxType",
				"syntaxOperator",
				"syntaxPunctuation",
			],
			&bg_message_tool,
			Level::Readable,
		));
		rules.push(Rule {
			token: "searchMatchText",
			on: vec![Surface::Token("searchMatchBg")],
			level: Level::Readable,
		});
		rules.extend(each(&["bashMode", "border", "borderAccent"], &bg, Level::Readable));
		rules.push(Rule {
			token: "borderMuted",
			on: bg.clone(),
			level: Level::Subtle,
		});
		rules.extend(each(&["mdQuoteBorder", "mdHr"], &bg_message_tool, Level::Readable));
		rules.push(Rule {
			token: "scrollbarTrack",
			on: bg.clone(),
			level: Level::Track,
		});
		rules.push(Rule {
			token: "scrollbarThumb",
			on: vec![Surface::Token("scrollbarTrack")],
			level: Level::Thumb,
		});
		let thinking = [
			("thinkingOff", Level::Thinking0),
			("thinkingMinimal", Level::Thinking1),
			("thinkingLow", Level::Thinking2),
			("thinkingMedium", Level::Thinking3),
			("thinkingHigh", Level::Thinking4),
			("thinkingXhigh", Level::Thinking5),
			("thinkingMax", Level::Thinking6),
		];
		for (token, level) in thinking {
			rules.push(Rule {
				token,
				on: bg.clone(),
				level,
			});
		}
		rules
	});
	&RULES
}

fn solve_order() -> &'static Vec<ThemeToken> {
	static ORDER: LazyLock<Vec<ThemeToken>> = LazyLock::new(|| {
		fn visit(token: ThemeToken, visited: &mut Vec<ThemeToken>) {
			if visited.contains(&token) {
				return;
			}
			for rule in rules() {
				if rule.token != token {
					continue;
				}
				for surface in &rule.on {
					if let Surface::Token(surface_token) = surface {
						visit(surface_token, visited);
					}
				}
			}
			visited.push(token);
		}
		let mut order = Vec::new();
		for rule in rules() {
			visit(rule.token, &mut order);
		}
		order
	});
	&ORDER
}

fn readable_floor(appearance: TerminalTheme) -> Level {
	match appearance {
		TerminalTheme::Dark => Level::Readable,
		TerminalTheme::Light => Level::Subtle,
	}
}

const TEXT_MINIMUM_WCAG_CONTRAST: f64 = 4.5;
const FOREGROUND_LEVEL: Level = Level::Emphasis;
const FOREGROUND_TOKENS: &[ThemeColor] = &["text", "userMessageText", "toolTitle"];

#[derive(Clone, Default)]
pub struct SystemThemeInput {
	pub foreground: Option<RgbColor>,
	pub background: Option<RgbColor>,
	/// ANSI colors 0-15.
	pub palette: Option<Vec<RgbColor>>,
	/// Saturation multiplier from 0 (grayscale) to 1.
	pub saturation: Option<f64>,
	/// Appearance when the terminal did not report its background.
	pub appearance_hint: Option<TerminalTheme>,
}

pub struct SystemThemeColors {
	/// Hex colors, ANSI palette indices, or `""` for the terminal default.
	pub colors: IndexMap<ThemeToken, ThemeColorSpec>,
	/// Foreground tokens rendered faint (SGR 2).
	pub dim: Vec<ThemeColor>,
	pub appearance: Option<TerminalTheme>,
}

fn oklab_lightness(color: RgbColor) -> f64 {
	color_to_oklch(rgb_color(color.r, color.g, color.b)).l
}

/// WCAG 2 relative luminance.
pub fn relative_luminance(color: RgbColor) -> f64 {
	let linear = |channel: i32| {
		let value = channel as f64 / 255.0;
		if value <= 0.04045 {
			value / 12.92
		} else {
			((value + 0.055) / 1.055).powf(2.4)
		}
	};
	0.2126 * linear(color.r) + 0.7152 * linear(color.g) + 0.0722 * linear(color.b)
}

/// WCAG 2 contrast ratio, 1-21.
pub fn wcag_contrast(first: RgbColor, second: RgbColor) -> f64 {
	let a = relative_luminance(first);
	let b = relative_luminance(second);
	(a.max(b) + 0.05) / (a.min(b) + 0.05)
}

/// Whether a terminal is dark or light from its reported colors.
pub fn terminal_appearance(background: RgbColor, foreground: Option<RgbColor>) -> TerminalTheme {
	let white = RgbColor { r: 255, g: 255, b: 255 };
	let black = RgbColor { r: 0, g: 0, b: 0 };
	let white_contrast = wcag_contrast(white, background);
	let black_contrast = wcag_contrast(black, background);
	if let Some(foreground) = foreground {
		let foreground_l = oklab_lightness(foreground);
		let background_l = oklab_lightness(background);
		if (foreground_l - background_l).abs() > 0.05 {
			let appearance = if foreground_l > background_l {
				TerminalTheme::Dark
			} else {
				TerminalTheme::Light
			};
			let best = if appearance == TerminalTheme::Dark {
				white_contrast
			} else {
				black_contrast
			};
			if best >= TEXT_MINIMUM_WCAG_CONTRAST {
				return appearance;
			}
		}
	}
	if white_contrast >= black_contrast {
		TerminalTheme::Dark
	} else {
		TerminalTheme::Light
	}
}

fn clamp(value: f64, min: f64, max: f64) -> f64 {
	f64::min(max, f64::max(min, value))
}

fn hex_of(color: RgbColor) -> String {
	let channel = |value: i32| format!("{:02x}", value.clamp(0, 255));
	format!("#{}{}{}", channel(color.r), channel(color.g), channel(color.b))
}

fn bell_weight(lightness: f64) -> f64 {
	let gaussian = |x: f64| E.powf(-((x - 0.5).powi(2)) / (2.0 * 0.25f64.powi(2)));
	(gaussian(lightness) - gaussian(0.0)) / (1.0 - gaussian(0.0))
}

fn saturation_curve(family: &Family, lightness: f64) -> f64 {
	let floor = if family.sat_max > 0.0 {
		family.sat_min / family.sat_max
	} else {
		1.0
	};
	floor + (1.0 - floor) * bell_weight(lightness)
}

fn level_target(level: Level, appearance: TerminalTheme, surface_l: f64) -> Option<f64> {
	let curve = curve(level, appearance);
	if surface_l < curve.reachable[0] || surface_l > curve.reachable[1] {
		return None;
	}
	let mut sum = 0.0;
	for (power, coefficient) in curve.coefficients.iter().enumerate() {
		sum += coefficient * surface_l.powi(power as i32);
	}
	Some(sum)
}

struct SourceColor {
	h: f64,
	s: f64,
	l: f64,
	chroma: f64,
}

fn okhsl_of(color: RgbColor) -> (f64, f64, f64) {
	let channels = color_to_okhsl(rgb_color(color.r, color.g, color.b));
	(channels.h, channels.s, channels.l)
}

fn source_of(color: RgbColor) -> SourceColor {
	let (h, s, l) = okhsl_of(color);
	SourceColor {
		h,
		s,
		l,
		chroma: color_to_oklch(rgb_color(color.r, color.g, color.b)).c,
	}
}

fn anchored(source: &SourceColor, family: &Family, lightness: f64, saturation: f64) -> RgbColor {
	let anchor = saturation_curve(family, source.l);
	let falloff = if anchor > 0.0 {
		f64::min(1.0, saturation_curve(family, lightness) / anchor)
	} else {
		1.0
	};
	let color = okhsl_color(source.h, source.s * falloff * saturation, lightness);
	let cap = source.chroma * falloff * saturation;
	let oklch = color_to_oklch(color);
	if oklch.c <= cap {
		color_to_rgb(color)
	} else {
		color_to_rgb(oklch_color(oklch.l, cap, source.h))
	}
}

struct SolveContext<'a> {
	background: RgbColor,
	background_l: f64,
	lighter: bool,
	extreme: f64,
	appearance: TerminalTheme,
	saturation: f64,
	palette: Option<&'a [SourceColor]>,
}

impl SolveContext<'_> {
	fn paint(&self, token: ThemeToken, oklab_l: f64) -> RgbColor {
		let lightness = oklab_to_okhsl_lightness(oklab_l);
		let family = family(family_name_of(token));
		match self.palette {
			None => {
				let saturation =
					(family.sat_min + (family.sat_max - family.sat_min) * bell_weight(lightness)) * self.saturation;
				color_to_rgb(okhsl_color(family.hue, saturation, lightness))
			}
			Some(palette) => {
				let slot = token_slot(token).unwrap_or(family.slot);
				anchored(&palette[slot], &family, lightness, self.saturation)
			}
		}
	}

	fn target(&self, level: Level, surface_l: f64, t: f64) -> Option<f64> {
		let reached = level_target(level, self.appearance, surface_l);
		if reached.is_none() && t == 0.0 {
			return None;
		}
		let distance = reached.unwrap_or(self.extreme) - surface_l;
		let floor = level_target(readable_floor(self.appearance), self.appearance, surface_l).unwrap_or(self.extreme)
			- surface_l;
		let compressed = if distance.abs() > floor.abs() {
			distance - (distance - floor) * f64::min(t, 1.0)
		} else {
			distance
		};
		Some(surface_l + compressed * (1.0 - f64::max(0.0, t - 1.0)))
	}

	fn limit_panel(&self, token: ThemeToken, l: f64) -> RgbColor {
		let extreme_text = if self.lighter {
			RgbColor { r: 255, g: 255, b: 255 }
		} else {
			RgbColor { r: 0, g: 0, b: 0 }
		};
		let readable = |color: RgbColor| wcag_contrast(extreme_text, color) >= TEXT_MINIMUM_WCAG_CONTRAST;
		let color = self.paint(token, l);
		if readable(color) {
			return color;
		}
		let mut low = self.background_l;
		let mut high = l;
		for _ in 0..20 {
			let middle = (low + high) / 2.0;
			if readable(self.paint(token, middle)) {
				low = middle;
			} else {
				high = middle;
			}
		}
		self.paint(token, low)
	}

	fn solve(&self, t: f64) -> Option<IndexMap<ThemeToken, RgbColor>> {
		let mut colors: IndexMap<ThemeToken, RgbColor> = IndexMap::new();
		colors.insert("background", self.background);
		for token in solve_order() {
			let mut targets: Vec<f64> = Vec::new();
			for rule in rules() {
				if rule.token != *token {
					continue;
				}
				for surface in &rule.on {
					let surface_color = colors.get(surface.key()).copied().unwrap_or(self.background);
					let value = self.target(rule.level, oklab_lightness(surface_color), t);
					let value = value?;
					if value < 0.0 || value > 1.0 {
						return None;
					}
					targets.push(value);
				}
			}
			let l = if self.lighter {
				targets.iter().copied().fold(f64::NEG_INFINITY, f64::max)
			} else {
				targets.iter().copied().fold(f64::INFINITY, f64::min)
			};
			let color = if PANELS.contains(token) {
				self.limit_panel(token, l)
			} else {
				self.paint(token, l)
			};
			colors.insert(token, color);
		}
		Some(colors)
	}

	fn surfaces_of(&self, token: ThemeToken, solved: &IndexMap<ThemeToken, RgbColor>) -> Vec<RgbColor> {
		rules()
			.iter()
			.filter(|rule| rule.token == token)
			.flat_map(|rule| {
				rule.on
					.iter()
					.map(|surface| solved.get(surface.key()).copied().unwrap_or(self.background))
					.collect::<Vec<_>>()
			})
			.collect()
	}
}

fn with_text_contrast(color: RgbColor, surfaces: &[RgbColor], lighter: bool) -> RgbColor {
	let meets = |candidate: RgbColor| {
		surfaces
			.iter()
			.all(|surface| wcag_contrast(candidate, *surface) >= TEXT_MINIMUM_WCAG_CONTRAST)
	};
	if meets(color) {
		return color;
	}
	let (h, s, l) = okhsl_of(color);
	let at = |lightness: f64| color_to_rgb(okhsl_color(h, s, lightness));
	let extreme = if lighter { 1.0 } else { 0.0 };
	if !meets(at(extreme)) {
		return at(extreme);
	}
	let mut low = l;
	let mut high = extreme;
	for _ in 0..20 {
		let middle = (low + high) / 2.0;
		if meets(at(middle)) {
			high = middle;
		} else {
			low = middle;
		}
	}
	at(high)
}

fn indexed_colors(saturation: f64, appearance: Option<TerminalTheme>) -> SystemThemeColors {
	let mut colors: IndexMap<ThemeToken, ThemeColorSpec> = IndexMap::new();
	let mut dim: Vec<ThemeColor> = Vec::new();
	for (token, family_name) in TOKEN_FAMILIES {
		if PANELS.contains(token) {
			colors.insert(token, ThemeColorSpec::Str(String::new()));
			continue;
		}
		let neutral = *family_name == "neutral";
		let value = if !neutral && saturation > 0.0 {
			ThemeColorSpec::Index(token_slot(token).unwrap_or(family(family_name).slot) as i64)
		} else {
			ThemeColorSpec::Str(String::new())
		};
		colors.insert(token, value);
		if neutral && !FOREGROUND_TOKENS.contains(token) {
			dim.push(token);
		}
	}
	SystemThemeColors {
		colors,
		dim,
		appearance,
	}
}

/// Generate the system theme's colors from the terminal's reported colors.
pub fn generate_system_theme_colors(input: SystemThemeInput) -> SystemThemeColors {
	let saturation = clamp(input.saturation.unwrap_or(1.0), 0.0, 1.0);
	let Some(background) = input.background else {
		return indexed_colors(saturation, input.appearance_hint);
	};
	let palette: Option<Vec<SourceColor>> = input
		.palette
		.as_ref()
		.filter(|palette| palette.len() == 16)
		.map(|palette| palette.iter().map(|color| source_of(*color)).collect());
	let appearance = terminal_appearance(background, input.foreground);
	let lighter = appearance == TerminalTheme::Dark;
	let extreme = if lighter { 1.0 } else { 0.0 };
	let background_l = oklab_lightness(background);
	let context = SolveContext {
		background,
		background_l,
		lighter,
		extreme,
		appearance,
		saturation,
		palette: palette.as_deref(),
	};
	let mut relaxation = 0.0;
	let mut colors = context.solve(0.0);
	if colors.is_none() {
		let mut low = 0.0;
		let mut high = 2.0;
		let mut fallback = context.solve(high);
		for _ in 0..20 {
			let middle = (low + high) / 2.0;
			let attempt = context.solve(middle);
			if let Some(attempt) = attempt {
				high = middle;
				fallback = Some(attempt);
			} else {
				low = middle;
			}
		}
		colors = fallback;
		relaxation = high;
	}
	let solved = colors.unwrap_or_default();
	let mut result: IndexMap<ThemeToken, ThemeColorSpec> = IndexMap::new();
	for (token, _) in TOKEN_FAMILIES {
		let color = solved.get(token).copied();
		result.insert(token, ThemeColorSpec::Str(color.map(hex_of).unwrap_or_default()));
	}
	for token in FOREGROUND_TOKENS {
		let surfaces = context.surfaces_of(token, &solved);
		let mut text = solved.get(token).copied();
		if let Some(foreground) = input.foreground {
			let targets: Vec<Option<f64>> = surfaces
				.iter()
				.map(|surface| context.target(FOREGROUND_LEVEL, oklab_lightness(*surface), relaxation))
				.collect();
			if targets
				.iter()
				.all(|value| value.is_some_and(|target| (0.0..=1.0).contains(&target)))
			{
				let targets: Vec<f64> = targets.into_iter().map(|target| target.expect("target")).collect();
				let needed = if lighter {
					targets.iter().copied().fold(f64::NEG_INFINITY, f64::max)
				} else {
					targets.iter().copied().fold(f64::INFINITY, f64::min)
				};
				let foreground_l = oklab_lightness(foreground);
				if if lighter {
					foreground_l >= needed
				} else {
					foreground_l <= needed
				} {
					result.insert(token, ThemeColorSpec::Str(String::new()));
					continue;
				}
				text = Some(anchored(
					&source_of(foreground),
					&family("neutral"),
					oklab_to_okhsl_lightness(needed),
					saturation,
				));
			}
		}
		if let Some(text) = text {
			let adjusted = with_text_contrast(text, &surfaces, lighter);
			result.insert(token, ThemeColorSpec::Str(hex_of(adjusted)));
		}
	}
	SystemThemeColors {
		colors: result,
		dim: Vec::new(),
		appearance: Some(appearance),
	}
}
