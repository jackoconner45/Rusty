//! Ported reference tests for theme generation, loading, detection, export, picker and the controller.
#![allow(clippy::await_holding_lock, clippy::type_complexity)]

use std::cell::RefCell;
use std::collections::{HashMap, VecDeque};
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Mutex, MutexGuard};

use rusty_ai::model_schema::ModelThinkingLevel;
use rusty_tui::colors::{
	Color, TerminalColorMode, color_to_hex, color_to_oklch, color_to_rgb, indexed_color, okhsl_color, parse_color,
	rgb_color, style_text,
};
use rusty_tui::terminal_colors::{RgbColor, TerminalColors};
use rusty_tui::terminal_image::{ImageProtocol, TerminalCapabilities, reset_capabilities_cache, set_capabilities};
use serde_json::{Value, json};

use super::system_theme::{
	SYSTEM_THEME_NAME, SystemThemeInput, generate_system_theme_colors, relative_luminance, wcag_contrast,
};
use super::theme::{
	TerminalTheme, Theme, ThemeExportColors, ThemePaint, ThemeResult, ThemeStyle, clear_theme_json_validator,
	detect_color_fg_bg_theme, detect_terminal_theme, get_available_themes, get_available_themes_with_paths,
	get_markdown_theme, get_theme_by_name, get_theme_export_colors, init_theme, load_theme_from_path,
	parse_auto_theme_setting, resolve_theme_setting, set_registered_themes, set_terminal_color_scheme,
	set_terminal_colors, set_theme_json_validator, theme,
};
use super::theme_controller::{
	InteractiveThemeController, InteractiveThemeControllerOptions, LocalBoxFuture, ThemeUi, request_terminal_colors,
};
use super::theme_schema::validate_theme_json;
use super::theme_tokens::ThemeColorSpec;

static TEST_LOCK: Mutex<()> = Mutex::new(());
static TEMP_COUNTER: AtomicU64 = AtomicU64::new(0);

fn lock() -> MutexGuard<'static, ()> {
	TEST_LOCK.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
}

fn rgb(hex: &str) -> RgbColor {
	let color = parse_color(hex).expect("parse hex");
	color_to_rgb(color)
}

fn lightness(color: RgbColor) -> f64 {
	color_to_oklch(rgb_color(color.r, color.g, color.b)).l
}

fn chroma(color: RgbColor) -> f64 {
	color_to_oklch(rgb_color(color.r, color.g, color.b)).c
}

fn test_dir(label: &str) -> PathBuf {
	let id = TEMP_COUNTER.fetch_add(1, Ordering::SeqCst);
	let dir = std::env::temp_dir().join(format!("rusty-theme-{label}-{}-{id}", std::process::id()));
	std::fs::create_dir_all(&dir).expect("temp dir");
	dir
}

fn write_theme_file(dir: &std::path::Path, name: &str, json: &Value) -> String {
	let path = dir.join(format!("{name}.json"));
	std::fs::write(&path, serde_json::to_string_pretty(json).expect("json")).expect("write theme");
	path.to_string_lossy().into_owned()
}

fn dark_json() -> Value {
	serde_json::from_str(include_str!("dark.json")).expect("dark json")
}

fn light_json() -> Value {
	serde_json::from_str(include_str!("light.json")).expect("light json")
}

fn load_theme_from_json(base: &str, edit: impl FnOnce(&mut Value)) -> (Theme, PathBuf) {
	let dir = test_dir("style");
	let mut json = if base == "dark" { dark_json() } else { light_json() };
	edit(&mut json);
	let path = write_theme_file(&dir, json["name"].as_str().unwrap_or("theme"), &json);
	let theme = load_theme_from_path(&path, Some(TerminalColorMode::Truecolor)).expect("load theme");
	(theme, dir)
}

fn dracula_input() -> SystemThemeInput {
	let palette_hex = [
		"#21222c", "#ff5555", "#50fa7b", "#f1fa8c", "#bd93f9", "#ff79c6", "#8be9fd", "#f8f8f2", "#6272a4", "#ff6e6e",
		"#69ff94", "#ffffa5", "#d6acff", "#ff92df", "#a4ffff", "#ffffff",
	];
	SystemThemeInput {
		background: Some(rgb("#282a36")),
		foreground: Some(rgb("#f8f8f2")),
		palette: Some(palette_hex.iter().map(|hex| rgb(hex)).collect()),
		..SystemThemeInput::default()
	}
}

fn resolve_color(input: &SystemThemeInput, token: &str) -> RgbColor {
	let generated = generate_system_theme_colors(SystemThemeInput {
		background: input.background,
		foreground: input.foreground,
		palette: input.palette.clone(),
		saturation: input.saturation,
		appearance_hint: input.appearance_hint,
	});
	let value = generated.colors.get(token).expect("token");
	match value {
		ThemeColorSpec::Str(text) if text.is_empty() => {
			let panels = [
				"userMessageBg",
				"toolPendingBg",
				"toolSuccessBg",
				"toolErrorBg",
				"selectedBg",
			];
			if panels.contains(&token) {
				input.background.expect("background")
			} else {
				input.foreground.expect("foreground")
			}
		}
		ThemeColorSpec::Str(text) => {
			let color = parse_color(text).expect("parse generated");
			color_to_rgb(color)
		}
		ThemeColorSpec::Index(index) => color_to_rgb(indexed_color(*index as u8)),
	}
}

#[test]
fn system_theme_keeps_body_text_readable_and_orders_roles() {
	let _guard = lock();
	let dracula = dracula_input();
	let solarized = SystemThemeInput {
		background: Some(rgb("#fdf6e3")),
		foreground: Some(rgb("#657b83")),
		..SystemThemeInput::default()
	};
	let background_only = SystemThemeInput {
		background: Some(rgb("#1e1e1e")),
		..SystemThemeInput::default()
	};
	let mid_gray = SystemThemeInput {
		background: Some(rgb("#808080")),
		foreground: Some(rgb("#ffffff")),
		..SystemThemeInput::default()
	};
	let terminals = [
		("dracula", dracula.clone()),
		("solarizedLight", solarized.clone()),
		("backgroundOnly", background_only.clone()),
		("midGray", mid_gray.clone()),
	];
	let panels = [
		"userMessageBg",
		"toolPendingBg",
		"toolSuccessBg",
		"toolErrorBg",
		"selectedBg",
	];
	for (name, input) in &terminals {
		let text = resolve_color(input, "text");
		for surface in [input.background.expect("bg"), resolve_color(input, "selectedBg")] {
			assert!(wcag_contrast(text, surface) >= 4.5, "{name}");
		}
		assert!(
			wcag_contrast(resolve_color(input, "toolTitle"), resolve_color(input, "toolErrorBg")) >= 4.5,
			"{name}"
		);
		let background = lightness(input.background.expect("bg"));
		let offset = |token: &str| lightness(resolve_color(input, token)) - background;
		if *name != "midGray" {
			assert!(offset("text").abs() > offset("muted").abs(), "{name}");
			assert!(offset("muted").abs() > offset("dim").abs(), "{name}");
		}
		let lighter = generate_system_theme_colors(SystemThemeInput {
			background: input.background,
			foreground: input.foreground,
			palette: input.palette.clone(),
			saturation: input.saturation,
			appearance_hint: input.appearance_hint,
		})
		.appearance
			== Some(TerminalTheme::Dark);
		for panel in panels {
			assert!(wcag_contrast(resolve_color(input, panel), input.background.expect("bg")) < 2.0);
			assert_eq!(offset(panel) > 0.0, lighter, "{name} {panel}");
		}
	}
}

#[test]
fn system_theme_uses_terminal_foreground_palette_hues_and_pastel_caps() {
	let _guard = lock();
	let dracula = dracula_input();
	let generated = generate_system_theme_colors(SystemThemeInput {
		background: dracula.background,
		foreground: dracula.foreground,
		palette: dracula.palette.clone(),
		..SystemThemeInput::default()
	});
	assert_eq!(generated.colors.get("text"), Some(&ThemeColorSpec::Str(String::new())));
	let solarized = SystemThemeInput {
		background: Some(rgb("#fdf6e3")),
		foreground: Some(rgb("#657b83")),
		..SystemThemeInput::default()
	};
	assert_ne!(
		generate_system_theme_colors(SystemThemeInput {
			background: solarized.background,
			foreground: solarized.foreground,
			palette: None,
			..SystemThemeInput::default()
		})
		.colors
		.get("text"),
		Some(&ThemeColorSpec::Str(String::new()))
	);
	let palette = dracula.palette.clone().expect("palette");
	let hue_of = |color: RgbColor| color_to_oklch(rgb_color(color.r, color.g, color.b)).h;
	let error_hue = hue_of(resolve_color(&dracula, "error"));
	let red_hue = hue_of(palette[1]);
	let delta = ((error_hue - red_hue + 540.0) % 360.0) - 180.0;
	assert!(delta.abs() < 8.0);

	let frappe = SystemThemeInput {
		background: Some(rgb("#303446")),
		foreground: Some(rgb("#c6d0f5")),
		palette: Some(
			[
				"#51576d", "#e78284", "#a6d189", "#e5c890", "#8caaee", "#f4b8e4", "#81c8be", "#b5bfe2", "#626880",
				"#e67172", "#8ec772", "#d9ba73", "#7b9ef0", "#f2a4db", "#5abfb5", "#a5adce",
			]
			.iter()
			.map(|hex| rgb(hex))
			.collect(),
		),
		..SystemThemeInput::default()
	};
	let pink = frappe.palette.as_ref().expect("palette")[5];
	let accent = resolve_color(&frappe, "accent");
	assert!(lightness(accent) < lightness(pink) - 0.05);
	assert!(chroma(accent) <= chroma(pink) * 1.03);
	for panel in ["userMessageBg", "customMessageBg"] {
		assert!(chroma(resolve_color(&frappe, panel)) <= 0.1, "{panel}");
	}
}

#[test]
fn system_theme_grayscale_and_indexed_fallbacks() {
	let _guard = lock();
	let dracula = dracula_input();
	let grayscale = generate_system_theme_colors(SystemThemeInput {
		background: dracula.background,
		foreground: dracula.foreground,
		palette: dracula.palette,
		saturation: Some(0.0),
		appearance_hint: None,
	});
	let error = grayscale.colors.get("error").expect("error");
	let color = parse_color(error.as_str().expect("hex")).expect("color");
	assert!(color_to_oklch(color).c < 0.005);

	let indexed = generate_system_theme_colors(SystemThemeInput {
		appearance_hint: Some(TerminalTheme::Light),
		..SystemThemeInput::default()
	});
	assert_eq!(indexed.appearance, Some(TerminalTheme::Light));
	assert_eq!(indexed.colors.get("error"), Some(&ThemeColorSpec::Index(1)));
	assert_eq!(indexed.colors.get("text"), Some(&ThemeColorSpec::Str(String::new())));
	assert_eq!(
		indexed.colors.get("userMessageBg"),
		Some(&ThemeColorSpec::Str(String::new()))
	);
	assert!(indexed.dim.contains(&"muted"));
	let desaturated = generate_system_theme_colors(SystemThemeInput {
		saturation: Some(0.0),
		..SystemThemeInput::default()
	});
	assert_eq!(
		desaturated.colors.get("error"),
		Some(&ThemeColorSpec::Str(String::new()))
	);
}

#[test]
fn system_theme_is_listed_first_and_generated_from_terminal_colors() {
	let _guard = lock();
	init_theme(Some("dark"), false);
	let dracula = dracula_input();
	set_terminal_colors(TerminalColors {
		foreground: dracula.foreground,
		background: dracula.background,
		palette: dracula.palette.clone(),
	});
	assert_eq!(get_available_themes().first().map(String::as_str), Some("system"));
	assert_eq!(get_theme_export_colors(Some("system")), ThemeExportColors::default());
	let theme = get_theme_by_name("system").expect("system theme");
	assert_eq!(theme.appearance(), TerminalTheme::Dark);
	assert_eq!(theme.get_fg_ansi("text"), "\x1b[39m");
	assert!(theme.get_fg_ansi("error").starts_with("\x1b[38;"));
	set_terminal_colors(TerminalColors::default());
	let theme = get_theme_by_name("system").expect("system theme");
	assert_eq!(theme.fg("muted", "x"), "\x1b[39m\x1b[2mx\x1b[22;39m");
	assert_eq!(
		theme.style(
			"x",
			ThemeStyle {
				fg: Some(ThemePaint::Token("muted".into())),
				..ThemeStyle::default()
			}
		),
		"\x1b[39m\x1b[2mx\x1b[22m\x1b[39m"
	);
}

#[test]
fn theme_styles_tokens_and_rejects_wrong_slots() {
	let _guard = lock();
	let (theme, dir) = load_theme_from_json("dark", |_| {});
	let styled = theme.style(
		"Ready",
		ThemeStyle {
			fg: Some(ThemePaint::Token("success".into())),
			bg: Some(ThemePaint::Token("toolSuccessBg".into())),
			bold: true,
			..ThemeStyle::default()
		},
	);
	let expected = style_text(
		"Ready",
		&rusty_tui::colors::TextStyle {
			fg: Some(theme.color("success").expect("success")),
			bg: Some(theme.color("toolSuccessBg").expect("toolSuccessBg")),
			bold: true,
			..rusty_tui::colors::TextStyle::default()
		},
		TerminalColorMode::Truecolor,
	);
	assert_eq!(styled, expected);
	assert_eq!(theme.name.as_deref(), Some("dark"));
	let _ = std::fs::remove_dir_all(dir);
}

#[test]
#[should_panic(expected = "Unknown theme color: notAToken")]
fn theme_rejects_unknown_token() {
	let _guard = lock();
	let (theme, dir) = load_theme_from_json("dark", |_| {});
	let _ = theme.style(
		"x",
		ThemeStyle {
			fg: Some(ThemePaint::Token("notAToken".into())),
			..ThemeStyle::default()
		},
	);
	let _ = std::fs::remove_dir_all(dir);
}

#[test]
#[should_panic(expected = "Unknown theme color: userMessageBg")]
fn theme_rejects_background_token_as_foreground() {
	let _guard = lock();
	let (theme, dir) = load_theme_from_json("dark", |_| {});
	let _ = theme.style(
		"x",
		ThemeStyle {
			fg: Some(ThemePaint::Token("userMessageBg".into())),
			..ThemeStyle::default()
		},
	);
	let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn theme_loads_oklch_okhsl_vars_and_detects_appearance() {
	let _guard = lock();
	let (theme, dir) = load_theme_from_json("dark", |json| {
		json["colors"]["accent"] = json!("oklch(62% 0.1 200)");
	});
	assert_eq!(
		theme.color("accent"),
		Some(Color::Oklch {
			l: 0.62,
			c: 0.1,
			h: 200.0
		})
	);
	let _ = std::fs::remove_dir_all(dir);

	let (theme, dir) = load_theme_from_json("dark", |json| {
		json["vars"]["brand"] = json!("okhsl(250 60% 55%)");
		json["colors"]["accent"] = json!("brand");
		json["colors"]["error"] = json!("okhsl(20 90% 60%)");
	});
	assert_eq!(
		color_to_hex(theme.color("accent").expect("accent")),
		color_to_hex(okhsl_color(250.0, 0.6, 0.55))
	);
	assert_eq!(
		color_to_hex(theme.color("error").expect("error")),
		color_to_hex(okhsl_color(20.0, 0.9, 0.6))
	);
	let _ = std::fs::remove_dir_all(dir);

	for base in ["dark", "light"] {
		let (theme, dir) = load_theme_from_json(base, |json| {
			json.as_object_mut().expect("object").remove("appearance");
		});
		assert_eq!(theme.appearance().as_str(), base);
		let _ = std::fs::remove_dir_all(dir);
	}
	let (theme, dir) = load_theme_from_json("dark", |json| {
		json["appearance"] = json!("light");
	});
	assert_eq!(theme.appearance(), TerminalTheme::Light);
	let _ = std::fs::remove_dir_all(dir);

	set_terminal_colors(TerminalColors::default());
	let (palette_only, dir) = load_theme_from_json("dark", |json| {
		json.as_object_mut().expect("object").remove("appearance");
		for (key, value) in json["colors"].as_object_mut().expect("colors").iter_mut() {
			*value = json!(if key.ends_with("Bg") { 0 } else { 7 });
		}
	});
	set_terminal_colors(TerminalColors {
		background: Some(RgbColor { r: 250, g: 250, b: 250 }),
		..TerminalColors::default()
	});
	assert_eq!(palette_only.appearance(), TerminalTheme::Light);
	set_terminal_colors(TerminalColors::default());
	let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn theme_renders_empty_tokens_as_terminal_defaults_and_reports_concrete_colors() {
	let _guard = lock();
	set_terminal_colors(TerminalColors::default());
	let (theme, dir) = load_theme_from_json("dark", |json| {
		json["colors"]["text"] = json!("");
		json["colors"]["userMessageBg"] = json!("");
	});
	assert_eq!(theme.fg("text", "x"), "\x1b[39mx\x1b[39m");
	assert_eq!(theme.bg("userMessageBg", "x"), "\x1b[49mx\x1b[49m");
	assert_eq!(color_to_hex(theme.color("text").expect("text")), "#e5e5e7");
	assert_eq!(
		color_to_hex(theme.color("userMessageBg").expect("userMessageBg")),
		"#000000"
	);
	set_terminal_colors(TerminalColors {
		foreground: Some(RgbColor { r: 200, g: 210, b: 220 }),
		background: Some(RgbColor { r: 10, g: 20, b: 30 }),
		palette: None,
	});
	let theme = load_theme_from_path(
		&dir.join("dark.json").to_string_lossy(),
		Some(TerminalColorMode::Truecolor),
	)
	.expect("reload with terminal colors");
	assert_eq!(color_to_hex(theme.color("text").expect("text")), "#c8d2dc");
	assert_eq!(
		color_to_hex(theme.color("userMessageBg").expect("userMessageBg")),
		"#0a141e"
	);
	set_terminal_colors(TerminalColors::default());
	let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn scrollbar_and_search_tokens_fall_back_and_accept_explicit_values() {
	let _guard = lock();
	set_theme_json_validator(validate_theme_json);
	for (token, fallback) in [("scrollbarTrack", "muted"), ("scrollbarThumb", "text")] {
		let (theme, dir) = load_theme_from_json("dark", |json| {
			json["name"] = json!(format!("missing-{token}-theme"));
			json["colors"].as_object_mut().expect("colors").remove(token);
		});
		assert_eq!(theme.get_fg_ansi(token), theme.get_fg_ansi(fallback));
		let _ = std::fs::remove_dir_all(dir);
	}
	let (theme, dir) = load_theme_from_json("dark", |json| {
		json["name"] = json!("custom-scrollbar-theme");
		json["colors"]["scrollbarTrack"] = json!("#654321");
		json["colors"]["scrollbarThumb"] = json!("#123456");
	});
	assert_eq!(theme.get_fg_ansi("scrollbarTrack"), "\x1b[38;2;101;67;33m");
	assert_eq!(theme.get_fg_ansi("scrollbarThumb"), "\x1b[38;2;18;52;86m");
	let _ = std::fs::remove_dir_all(dir);
	let (theme, dir) = load_theme_from_json("dark", |json| {
		json["name"] = json!("legacy-search-theme");
		json["colors"].as_object_mut().expect("colors").remove("searchMatchBg");
		json["colors"]
			.as_object_mut()
			.expect("colors")
			.remove("searchMatchText");
	});
	assert_eq!(theme.get_bg_ansi("searchMatchBg"), theme.get_bg_ansi("selectedBg"));
	assert_eq!(theme.get_fg_ansi("searchMatchText"), theme.get_fg_ansi("text"));
	let _ = std::fs::remove_dir_all(dir);
	let (theme, dir) = load_theme_from_json("dark", |json| {
		json["name"] = json!("custom-search-theme");
		json["colors"]["searchMatchBg"] = json!("#112233");
		json["colors"]["searchMatchText"] = json!("#223344");
	});
	assert_eq!(theme.get_bg_ansi("searchMatchBg"), "\x1b[48;2;17;34;51m");
	assert_eq!(theme.get_fg_ansi("searchMatchText"), "\x1b[38;2;34;51;68m");
	let _ = std::fs::remove_dir_all(dir);
	clear_theme_json_validator();
}

#[test]
fn terminal_theme_detection_and_helpers_match_reference() {
	let _guard = lock();
	assert_eq!(detect_color_fg_bg_theme(Some("15;0")), Some(TerminalTheme::Dark));
	assert_eq!(detect_color_fg_bg_theme(Some("0;7;15")), Some(TerminalTheme::Light));
	assert_eq!(detect_color_fg_bg_theme(Some("12;8")), Some(TerminalTheme::Dark));
	assert_eq!(detect_color_fg_bg_theme(Some("15;default")), None);
	assert_eq!(detect_color_fg_bg_theme(None), None);

	let env_color = Some("0;15");
	assert_eq!(
		detect_terminal_theme(
			&TerminalColors {
				background: Some(RgbColor { r: 8, g: 8, b: 8 }),
				..TerminalColors::default()
			},
			Some(TerminalTheme::Light),
			env_color
		),
		TerminalTheme::Dark
	);
	assert_eq!(
		detect_terminal_theme(&TerminalColors::default(), Some(TerminalTheme::Dark), env_color),
		TerminalTheme::Dark
	);
	assert_eq!(
		detect_terminal_theme(&TerminalColors::default(), None, env_color),
		TerminalTheme::Light
	);
	assert_eq!(
		detect_terminal_theme(&TerminalColors::default(), None, None),
		TerminalTheme::Dark
	);
	let background = RgbColor { r: 118, g: 118, b: 118 };
	assert_eq!(
		detect_terminal_theme(
			&TerminalColors {
				background: Some(background),
				..TerminalColors::default()
			},
			None,
			None
		),
		TerminalTheme::Light
	);
	assert_eq!(
		detect_terminal_theme(
			&TerminalColors {
				background: Some(background),
				foreground: Some(RgbColor { r: 255, g: 255, b: 255 }),
				..TerminalColors::default()
			},
			None,
			None
		),
		TerminalTheme::Dark
	);
	let mid_gray = RgbColor { r: 128, g: 128, b: 128 };
	assert_eq!(
		detect_terminal_theme(
			&TerminalColors {
				background: Some(mid_gray),
				foreground: Some(RgbColor { r: 255, g: 255, b: 255 }),
				..TerminalColors::default()
			},
			None,
			None
		),
		TerminalTheme::Light
	);

	let parsed = parse_auto_theme_setting(Some("light/dark")).expect("pair");
	assert_eq!(parsed, ("light".to_owned(), "dark".to_owned()));
	assert_eq!(
		resolve_theme_setting(Some("dark"), TerminalTheme::Light),
		Some("dark".to_owned())
	);
	assert_eq!(
		resolve_theme_setting(Some("light/dark"), TerminalTheme::Light),
		Some("light".to_owned())
	);
	assert_eq!(
		resolve_theme_setting(Some("light/dark"), TerminalTheme::Dark),
		Some("dark".to_owned())
	);
	assert_eq!(
		resolve_theme_setting(Some("light/dark/extra"), TerminalTheme::Dark),
		None
	);
}

#[test]
fn theme_color_mode_follows_terminal_capabilities() {
	let _guard = lock();
	set_capabilities(TerminalCapabilities {
		images: ImageProtocol::None,
		true_color: false,
		hyperlinks: false,
	});
	let theme = get_theme_by_name("dark").expect("dark theme");
	assert_eq!(theme.get_color_mode(), TerminalColorMode::Color256);
	assert!(theme.get_fg_ansi("accent").starts_with("\x1b[38;5;"));
	set_capabilities(TerminalCapabilities {
		images: ImageProtocol::None,
		true_color: true,
		hyperlinks: false,
	});
	let theme = get_theme_by_name("dark").expect("dark theme");
	assert_eq!(theme.get_color_mode(), TerminalColorMode::Truecolor);
	assert!(theme.get_fg_ansi("accent").starts_with("\x1b[38;2;"));
	reset_capabilities_cache();
}

#[test]
fn theme_export_and_picker_use_custom_theme_directories() {
	let _guard = lock();
	let dir = test_dir("export");
	let agent_dir = dir.join("agent");
	let themes_dir = agent_dir.join("themes");
	std::fs::create_dir_all(&themes_dir).expect("themes dir");
	crate::config::set_agent_dir_override(Some(agent_dir.to_string_lossy().into_owned()));
	let mut custom = dark_json();
	custom["name"] = json!("custom-export-vars");
	let vars = custom["vars"].as_object_mut().expect("vars");
	vars.insert("pageBgVar".into(), json!("#112233"));
	vars.insert("pageBgAlias".into(), json!("pageBgVar"));
	vars.insert("infoBgVar".into(), json!("#445566"));
	vars.insert("cardBgVar".into(), json!("#223344"));
	custom["export"] = json!({"pageBg": "pageBgAlias", "cardBg": "cardBgVar", "infoBg": "infoBgVar"});
	write_theme_file(&themes_dir, "custom-export-vars", &custom);
	assert_eq!(
		get_theme_export_colors(Some("custom-export-vars")),
		ThemeExportColors {
			page_bg: Some("#112233".into()),
			card_bg: Some("#223344".into()),
			info_bg: Some("#445566".into()),
		}
	);

	let mut okhsl = dark_json();
	okhsl["name"] = json!("custom-export-okhsl");
	okhsl["vars"] = json!({"card": "okhsl(250 20% 20%)"});
	okhsl["export"] = json!({"pageBg": "okhsl(250 20% 15%)", "cardBg": "card", "infoBg": "oklch(30% 0.05 80)"});
	write_theme_file(&themes_dir, "custom-export-okhsl", &okhsl);
	assert_eq!(
		get_theme_export_colors(Some("custom-export-okhsl")),
		ThemeExportColors {
			page_bg: Some(color_to_hex(okhsl_color(250.0, 0.2, 0.15))),
			card_bg: Some(color_to_hex(okhsl_color(250.0, 0.2, 0.2))),
			info_bg: Some("oklch(30% 0.05 80)".into()),
		}
	);

	let mut recursive = dark_json();
	recursive["name"] = json!("custom-export-recursive");
	let vars = recursive["vars"].as_object_mut().expect("vars");
	vars.insert("deepPageBg".into(), json!("#abcdef"));
	vars.insert("pageBgAlias".into(), json!("deepPageBg"));
	vars.insert("cardBgAnsi".into(), json!(24));
	recursive["export"] = json!({"pageBg": "pageBgAlias", "cardBg": "cardBgAnsi", "infoBg": ""});
	write_theme_file(&themes_dir, "custom-export-recursive", &recursive);
	assert_eq!(
		get_theme_export_colors(Some("custom-export-recursive")),
		ThemeExportColors {
			page_bg: Some("#abcdef".into()),
			card_bg: Some("#005f87".into()),
			info_bg: None,
		}
	);

	set_registered_themes(Vec::new());
	let mut picker_theme = dark_json();
	picker_theme["name"] = json!("bar");
	write_theme_file(&themes_dir, "foo", &picker_theme);
	let themes = get_available_themes();
	assert!(themes.contains(&"bar".to_owned()));
	assert!(!themes.contains(&"foo".to_owned()));
	assert!(get_available_themes_with_paths().contains(&super::theme::ThemeInfo {
		name: "bar".into(),
		path: Some(themes_dir.join("foo.json").to_string_lossy().into_owned()),
	}));
	assert!(!get_available_themes_with_paths().iter().any(|info| info.name == "foo"));
	set_registered_themes(Vec::new());
	crate::config::set_agent_dir_override(None);
	let _ = std::fs::remove_dir_all(dir);
}

// ============================================================================
// InteractiveThemeController
// ============================================================================

#[derive(Clone)]
enum QueryBehavior {
	Immediate(Result<TerminalColors, ()>),
	Pending,
}

struct MockState {
	behavior: QueryBehavior,
	query_calls: usize,
	invalidates: usize,
	renders: usize,
	notifications: Vec<bool>,
	listeners: Vec<(u64, Rc<RefCell<Box<dyn FnMut(TerminalTheme)>>>)>,
	next_listener_id: u64,
	removed: Vec<u64>,
	late_replies: VecDeque<Box<dyn FnMut(TerminalColors)>>,
	pending_senders: VecDeque<tokio::sync::oneshot::Sender<Result<TerminalColors, ()>>>,
}

#[derive(Clone)]
struct MockUi {
	state: Rc<RefCell<MockState>>,
}

impl MockUi {
	fn new(behavior: QueryBehavior) -> Self {
		Self {
			state: Rc::new(RefCell::new(MockState {
				behavior,
				query_calls: 0,
				invalidates: 0,
				renders: 0,
				notifications: Vec::new(),
				listeners: Vec::new(),
				next_listener_id: 1,
				removed: Vec::new(),
				late_replies: VecDeque::new(),
				pending_senders: VecDeque::new(),
			})),
		}
	}

	fn set_behavior(&self, behavior: QueryBehavior) {
		self.state.borrow_mut().behavior = behavior;
	}

	fn query_calls(&self) -> usize {
		self.state.borrow().query_calls
	}

	fn renders(&self) -> usize {
		self.state.borrow().renders
	}

	fn notifications(&self) -> Vec<bool> {
		self.state.borrow().notifications.clone()
	}

	fn removed(&self) -> Vec<u64> {
		self.state.borrow().removed.clone()
	}

	fn emit_scheme(&self, terminal_theme: TerminalTheme) {
		let listeners: Vec<_> = self
			.state
			.borrow()
			.listeners
			.iter()
			.map(|(_, listener)| listener.clone())
			.collect();
		for listener in listeners {
			(listener.borrow_mut())(terminal_theme);
		}
	}

	fn emit_late_reply(&self, colors: TerminalColors) {
		let callback = self.state.borrow_mut().late_replies.pop_front();
		if let Some(mut callback) = callback {
			callback(colors);
		}
	}

	fn respond(&self, colors: TerminalColors) {
		let sender = self.state.borrow_mut().pending_senders.pop_front();
		if let Some(sender) = sender {
			let _ = sender.send(Ok(colors));
		}
	}
}

impl ThemeUi for MockUi {
	fn invalidate(&self) {
		self.state.borrow_mut().invalidates += 1;
	}

	fn request_render(&self) {
		self.state.borrow_mut().renders += 1;
	}

	fn set_terminal_color_scheme_notifications(&self, enabled: bool) {
		self.state.borrow_mut().notifications.push(enabled);
	}

	fn add_terminal_color_scheme_listener(&self, listener: Box<dyn FnMut(TerminalTheme)>) -> u64 {
		let mut state = self.state.borrow_mut();
		let id = state.next_listener_id;
		state.next_listener_id += 1;
		let wrapped: Rc<RefCell<Box<dyn FnMut(TerminalTheme)>>> = Rc::new(RefCell::new(Box::new(listener)));
		state.listeners.push((id, wrapped));
		id
	}

	fn remove_terminal_color_scheme_listener(&self, id: u64) {
		let mut state = self.state.borrow_mut();
		state.removed.push(id);
		state.listeners.retain(|(listener_id, _)| *listener_id != id);
	}

	fn query_terminal_colors(
		&self,
		_timeout_ms: u64,
		on_late_reply: Option<Box<dyn FnMut(TerminalColors)>>,
	) -> LocalBoxFuture<Result<TerminalColors, ()>> {
		let mut state = self.state.borrow_mut();
		state.query_calls += 1;
		if let Some(callback) = on_late_reply {
			state.late_replies.push_back(callback);
		}
		match state.behavior.clone() {
			QueryBehavior::Immediate(result) => Box::pin(async move { result }),
			QueryBehavior::Pending => {
				let (tx, rx) = tokio::sync::oneshot::channel();
				state.pending_senders.push_back(tx);
				Box::pin(async move { rx.await.unwrap_or_else(|_| Ok(TerminalColors::default())) })
			}
		}
	}
}

fn dark_colors() -> TerminalColors {
	TerminalColors {
		foreground: Some(RgbColor { r: 248, g: 248, b: 242 }),
		background: Some(RgbColor { r: 40, g: 42, b: 54 }),
		palette: None,
	}
}

fn light_colors() -> TerminalColors {
	TerminalColors {
		foreground: Some(RgbColor { r: 30, g: 30, b: 30 }),
		background: Some(RgbColor { r: 250, g: 250, b: 250 }),
		palette: None,
	}
}

fn cleanup_theme_globals() {
	set_terminal_colors(TerminalColors::default());
	set_terminal_color_scheme(None);
	init_theme(Some("dark"), false);
	clear_theme_json_validator();
	reset_capabilities_cache();
	crate::config::set_agent_dir_override(None);
}

fn new_controller(
	ui: MockUi,
	get_theme_setting: impl Fn() -> Option<String> + 'static,
	initial: Option<&str>,
) -> (InteractiveThemeController, Rc<RefCell<Vec<String>>>) {
	let errors = Rc::new(RefCell::new(Vec::new()));
	let errors_for_show = errors.clone();
	let controller = InteractiveThemeController::new(
		Rc::new(ui),
		InteractiveThemeControllerOptions {
			get_theme_setting: Box::new(get_theme_setting),
			show_error: Box::new(move |message| errors_for_show.borrow_mut().push(message)),
			on_changed: Box::new(|| {}),
			initial_theme_setting: initial.map(str::to_owned),
		},
	);
	(controller, errors)
}

#[tokio::test]
async fn controller_uses_initial_theme_without_persisting_it() {
	let _guard = lock();
	cleanup_theme_globals();
	let ui = MockUi::new(QueryBehavior::Immediate(Ok(TerminalColors::default())));
	let manager = crate::core::settings_manager::SettingsManager::in_memory(
		serde_json::Map::from_iter([("theme".into(), json!("dark"))]),
		true,
	);
	let manager = Rc::<RefCell<crate::core::settings_manager::SettingsManager>>::new(RefCell::new(manager));
	let manager_for_get = manager.clone();
	let (mut controller, _errors) =
		new_controller(ui.clone(), move || manager_for_get.borrow().get_theme(), Some("light"));
	assert_eq!(theme().name.as_deref(), Some("light"));
	assert_eq!(controller.get_theme_selection().as_deref(), Some("light"));
	controller.apply_from_settings();
	controller.wait_for_terminal_colors().await;
	assert_eq!(ui.query_calls(), 1);
	assert_eq!(manager.borrow().get_theme().as_deref(), Some("dark"));
	cleanup_theme_globals();
}

#[tokio::test]
async fn controller_applies_theme_immediately_and_waits_for_colors() {
	let _guard = lock();
	cleanup_theme_globals();
	let ui = MockUi::new(QueryBehavior::Pending);
	let (mut controller, _errors) = new_controller(ui.clone(), || None, None);
	controller.apply_from_settings();
	assert_eq!(theme().name.as_deref(), Some("system"));
	assert_eq!(theme().get_fg_ansi("error"), "\x1b[39m");
	ui.respond(dark_colors());
	controller.wait_for_terminal_colors().await;
	assert!(theme().get_fg_ansi("error").starts_with("\x1b[38;"));
	cleanup_theme_globals();
}

#[tokio::test]
async fn controller_falls_back_to_indices_and_applies_late_replies() {
	let _guard = lock();
	cleanup_theme_globals();
	let ui = MockUi::new(QueryBehavior::Immediate(Ok(TerminalColors::default())));
	let (mut controller, _errors) = new_controller(ui.clone(), || None, None);
	controller.apply_from_settings();
	controller.wait_for_terminal_colors().await;
	assert_eq!(theme().get_fg_ansi("error"), "\x1b[38;5;1m");
	ui.emit_late_reply(dark_colors());
	assert!(matches!(theme().color("error"), Some(Color::Rgb(_))));
	cleanup_theme_globals();
}

#[tokio::test]
async fn controller_requeries_colors_on_appearance_changes() {
	let _guard = lock();
	cleanup_theme_globals();
	let ui = MockUi::new(QueryBehavior::Immediate(Ok(light_colors())));
	let setting = Rc::new(RefCell::new(Some("light/dark".to_owned())));
	let setting_for_get = setting.clone();
	let (mut controller, _errors) = new_controller(ui.clone(), move || setting_for_get.borrow().clone(), None);
	controller.apply_from_settings();
	assert!(ui.notifications().contains(&true));
	controller.wait_for_terminal_colors().await;
	assert_eq!(theme().name.as_deref(), Some("light"));
	ui.set_behavior(QueryBehavior::Immediate(Ok(dark_colors())));
	ui.emit_scheme(TerminalTheme::Light);
	controller.wait_for_terminal_colors().await;
	assert_eq!(theme().name.as_deref(), Some("dark"));
	cleanup_theme_globals();
}

#[tokio::test]
async fn controller_uses_reported_scheme_for_system_without_colors() {
	let _guard = lock();
	cleanup_theme_globals();
	let ui = MockUi::new(QueryBehavior::Immediate(Ok(TerminalColors::default())));
	let (mut controller, _errors) = new_controller(ui.clone(), || None, None);
	controller.apply_from_settings();
	controller.wait_for_terminal_colors().await;
	assert_eq!(theme().appearance(), TerminalTheme::Dark);
	ui.emit_scheme(TerminalTheme::Light);
	assert_eq!(theme().appearance(), TerminalTheme::Light);
	assert_eq!(controller.get_terminal_theme(), TerminalTheme::Light);
	cleanup_theme_globals();
}

#[tokio::test]
async fn controller_rerenders_only_when_colors_change() {
	let _guard = lock();
	cleanup_theme_globals();
	let ui = MockUi::new(QueryBehavior::Immediate(Ok(TerminalColors::default())));
	let setting = Rc::new(RefCell::new(Some("dark".to_owned())));
	let setting_for_get = setting.clone();
	let (mut controller, _errors) = new_controller(ui.clone(), move || setting_for_get.borrow().clone(), None);
	let query = |ui: &MockUi, controller: &mut InteractiveThemeController, colors: TerminalColors| {
		ui.set_behavior(QueryBehavior::Immediate(Ok(colors)));
		controller.apply_from_settings();
	};
	query(&ui, &mut controller, dark_colors());
	controller.wait_for_terminal_colors().await;
	query(&ui, &mut controller, TerminalColors::default());
	controller.wait_for_terminal_colors().await;
	query(&ui, &mut controller, dark_colors());
	controller.wait_for_terminal_colors().await;
	assert_eq!(ui.renders(), 1);
	cleanup_theme_globals();
}

#[tokio::test]
async fn controller_disables_terminal_updates_when_disposed() {
	let _guard = lock();
	cleanup_theme_globals();
	let ui = MockUi::new(QueryBehavior::Immediate(Ok(TerminalColors::default())));
	let setting = Rc::new(RefCell::new(Some("light/dark".to_owned())));
	let setting_for_get = setting.clone();
	let (mut controller, _errors) = new_controller(ui.clone(), move || setting_for_get.borrow().clone(), None);
	controller.apply_from_settings();
	controller.wait_for_terminal_colors().await;
	controller.dispose();
	assert_eq!(ui.notifications().last().copied(), Some(false));
	assert_eq!(ui.removed().len(), 1);
	cleanup_theme_globals();
}

#[tokio::test]
async fn controller_preview_invalidates_on_failed_load_and_selection_replaces_initial() {
	let _guard = lock();
	cleanup_theme_globals();
	let ui = MockUi::new(QueryBehavior::Immediate(Ok(TerminalColors::default())));
	let setting = Rc::new(RefCell::new(Some("dark".to_owned())));
	let setting_for_get = setting.clone();
	let (mut controller, _errors) = new_controller(ui.clone(), move || setting_for_get.borrow().clone(), None);
	controller.apply_from_settings();
	controller.wait_for_terminal_colors().await;
	let invalidates_before = ui.state.borrow().invalidates;
	let renders_before = ui.renders();
	controller.preview("no-such-theme");
	assert_eq!(ui.state.borrow().invalidates, invalidates_before + 1);
	assert!(ui.renders() > renders_before);

	cleanup_theme_globals();
	let ui = MockUi::new(QueryBehavior::Immediate(Ok(TerminalColors::default())));
	let first = Rc::new(RefCell::new(Some("dark".to_owned())));
	let first_get = first.clone();
	let (mut controller, _errors) = new_controller(ui.clone(), move || first_get.borrow().clone(), Some("light"));
	controller.apply_from_settings();
	assert_eq!(
		controller.set_theme_name("dark", false),
		ThemeResult {
			success: true,
			error: None
		}
	);
	*first.borrow_mut() = Some("light".to_owned());
	controller.apply_from_settings();
	controller.wait_for_terminal_colors().await;
	assert_eq!(controller.get_theme_selection().as_deref(), Some("dark"));
	assert_eq!(theme().name.as_deref(), Some("dark"));
	cleanup_theme_globals();
}

#[tokio::test]
async fn controller_reloads_theme_settings_when_no_initial_theme_was_supplied() {
	let _guard = lock();
	cleanup_theme_globals();
	let ui = MockUi::new(QueryBehavior::Immediate(Ok(TerminalColors::default())));
	let manager = Rc::new(RefCell::new(crate::core::settings_manager::SettingsManager::in_memory(
		serde_json::Map::from_iter([("theme".into(), json!("dark"))]),
		true,
	)));
	let manager_for_get = manager.clone();
	let (mut controller, _errors) = new_controller(ui.clone(), move || manager_for_get.borrow().get_theme(), None);
	controller.apply_from_settings();
	assert_eq!(theme().name.as_deref(), Some("dark"));
	manager
		.borrow_mut()
		.apply_overrides(serde_json::Map::from_iter([("theme".into(), json!("light"))]));
	controller.apply_from_settings();
	assert_eq!(theme().name.as_deref(), Some("light"));
	cleanup_theme_globals();
}

#[test]
fn markdown_theme_uses_current_theme_and_language_mapping() {
	let _guard = lock();
	cleanup_theme_globals();
	let markdown_theme = get_markdown_theme();
	assert_eq!(super::theme::get_language_from_path("lib/main.dart"), Some("dart"));
	assert_eq!(super::theme::get_language_from_path("flake.nix"), Some("nix"));
	assert_eq!(super::theme::get_language_from_path("build.gradle"), Some("groovy"));
	assert_eq!(super::theme::get_language_from_path("src/Main.kt"), Some("kotlin"));
	// Reference uses highlight.js; this port's diff and fallback highlighting.
	let current = theme().fg("toolDiffRemoved", "-old");
	assert_eq!(super::theme::highlight_code("-old\n+new\n", Some("diff"))[0], current);
	assert_eq!(
		super::theme::highlight_code("plain", None),
		vec![theme().fg("mdCodeBlock", "plain")]
	);
	assert!(markdown_theme.highlight_code.is_some());
}

#[test]
fn theme_export_vars_and_theme_style_use_reference_helpers() {
	let _guard = lock();
	cleanup_theme_globals();
	init_theme(Some("dark"), false);
	let theme = theme();
	assert_eq!(theme.name.as_deref(), Some("dark"));
	assert!(get_markdown_theme().highlight_code.is_some());
	assert_eq!(relative_luminance(RgbColor { r: 0, g: 0, b: 0 }), 0.0);
	assert_eq!(
		wcag_contrast(RgbColor { r: 0, g: 0, b: 0 }, RgbColor { r: 255, g: 255, b: 255 }),
		21.0
	);
	let _ = theme.get_thinking_border_color(ModelThinkingLevel::Off)("x");
	let _ = theme.get_bash_mode_border_color()("x");
	let _ = request_terminal_colors;
	assert_eq!(SYSTEM_THEME_NAME, "system");
	let _ = HashMap::<String, String>::new();
}

#[test]
fn watcher_reloads_custom_theme_when_file_changes() {
	use super::theme::{on_theme_change, set_theme, stop_theme_watcher};
	let _guard = lock();
	cleanup_theme_globals();
	stop_theme_watcher();
	let dir = std::env::temp_dir().join(format!(
		"rusty-theme-watcher-{}-{}",
		std::process::id(),
		TEMP_COUNTER.fetch_add(1, Ordering::SeqCst)
	));
	let themes = dir.join("themes");
	std::fs::create_dir_all(&themes).unwrap();
	let dark_path = concat!(env!("CARGO_MANIFEST_DIR"), "/src/modes/interactive/theme/dark.json");
	let original = std::fs::read_to_string(dark_path)
		.unwrap()
		.replace("\"name\": \"dark\"", "\"name\": \"watcher-test\"");
	let theme_path = themes.join("watcher-test.json");
	std::fs::write(&theme_path, &original).unwrap();
	crate::config::set_agent_dir_override(Some(dir.to_string_lossy().into_owned()));
	let reloaded = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
	let reloaded_for_callback = std::sync::Arc::clone(&reloaded);
	on_theme_change(Some(std::sync::Arc::new(move || {
		reloaded_for_callback.store(true, Ordering::SeqCst);
	})));
	assert!(set_theme("watcher-test", true).success);
	let changed = original.replace("\"accent\": \"violet\"", "\"accent\": \"okhsl(10 70% 60%)\"");
	assert_ne!(changed, original);
	std::fs::write(&theme_path, changed).unwrap();
	let deadline = std::time::Instant::now() + std::time::Duration::from_secs(2);
	while !reloaded.load(Ordering::SeqCst) && std::time::Instant::now() < deadline {
		std::thread::sleep(std::time::Duration::from_millis(10));
	}
	assert!(
		reloaded.load(Ordering::SeqCst),
		"theme watcher did not reload changed file"
	);
	on_theme_change(None);
	stop_theme_watcher();
	cleanup_theme_globals();
	let _ = std::fs::remove_dir_all(&dir);
}
