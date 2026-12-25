//! Port of `packages/coding-agent/src/core/export-html/index.ts`.

pub mod ansi_to_html;
pub mod tool_renderer;

pub use ansi_to_html::{ansi_lines_to_html, ansi_to_html, escape_html, strip_ansi_escapes};

/// Embedded template assets (exposed for tests and embedders).
pub mod constants {
	pub use super::{
		DARK_THEME, HIGHLIGHT_JS, LIGHT_THEME, MARKED_CJK_FRIENDLY_JS, MARKED_JS, TEMPLATE_CSS, TEMPLATE_HTML,
		TEMPLATE_JS,
	};
}
pub use tool_renderer::{
	AgentToolResult, KeybindingHints, ToolHtmlRendererDeps, ToolRenderContext, ToolRenderResultOptions, ToolRenderers,
	create_tool_html_renderer,
};

use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use base64::Engine;
use rusty_ai::ContentBlock;
use rusty_tui::colors::{color_to_hex, indexed_color, parse_color};
use serde::Serialize;
use serde_json::Value;
use thiserror::Error;

use crate::config::APP_NAME;
use crate::core::session_manager::{SessionEntry, SessionManager};
use crate::utils::paths::{PathInputOptions, normalize_path, resolve_path};

pub const TEMPLATE_HTML: &str = include_str!("assets/template.html");
pub const TEMPLATE_CSS: &str = include_str!("assets/template.css");
pub const TEMPLATE_JS: &str = include_str!("assets/template.js");
pub const MARKED_JS: &str = include_str!("assets/vendor/marked.min.js");
pub const MARKED_CJK_FRIENDLY_JS: &str = include_str!("assets/vendor/marked-cjk-friendly.min.js");
pub const HIGHLIGHT_JS: &str = include_str!("assets/vendor/highlight.min.js");
pub const DARK_THEME: &str = include_str!("assets/themes/dark.json");
pub const LIGHT_THEME: &str = include_str!("assets/themes/light.json");

/// Theme color token order, matching the built-in theme files.
const THEME_TOKENS: &[&str] = &[
	"accent",
	"border",
	"borderAccent",
	"borderMuted",
	"success",
	"error",
	"warning",
	"muted",
	"dim",
	"text",
	"thinkingText",
	"selectedBg",
	"scrollbarTrack",
	"scrollbarThumb",
	"searchMatchBg",
	"searchMatchText",
	"userMessageBg",
	"userMessageText",
	"customMessageBg",
	"customMessageText",
	"customMessageLabel",
	"toolPendingBg",
	"toolSuccessBg",
	"toolErrorBg",
	"toolTitle",
	"toolOutput",
	"mdHeading",
	"mdLink",
	"mdLinkUrl",
	"mdCode",
	"mdCodeBlock",
	"mdCodeBlockBorder",
	"mdQuote",
	"mdQuoteBorder",
	"mdHr",
	"mdListBullet",
	"toolDiffAdded",
	"toolDiffRemoved",
	"toolDiffContext",
	"syntaxComment",
	"syntaxKeyword",
	"syntaxFunction",
	"syntaxVariable",
	"syntaxString",
	"syntaxNumber",
	"syntaxType",
	"syntaxOperator",
	"syntaxPunctuation",
	"thinkingOff",
	"thinkingMinimal",
	"thinkingLow",
	"thinkingMedium",
	"thinkingHigh",
	"thinkingXhigh",
	"thinkingMax",
	"bashMode",
];

// ============================================================================
// Errors
// ============================================================================

#[derive(Debug, Error)]
pub enum ExportError {
	#[error("Cannot export in-memory session to HTML")]
	InMemorySession,
	#[error("Nothing to export yet - start a conversation first")]
	NothingToExport,
	#[error("File not found: {0}")]
	FileNotFound(String),
	#[error("{0}")]
	Io(String),
	#[error("{0}")]
	Session(String),
}

// ============================================================================
// Tool renderer contract
// ============================================================================

/// HTML for a rendered custom tool result.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct RenderedToolResult {
	pub collapsed: Option<String>,
	pub expanded: Option<String>,
}

/// Interface for rendering custom tools to HTML.
/// Used by agent-session to pre-render extension tool output.
pub trait ToolHtmlRenderer: Send + Sync {
	/// Render a tool call to HTML. Returns `None` if the tool has no renderer.
	fn render_call(&self, tool_call_id: &str, tool_name: &str, args: &Value) -> Option<String>;
	/// Render a tool result to collapsed/expanded HTML.
	fn render_result(
		&self,
		tool_call_id: &str,
		tool_name: &str,
		result: &[ContentBlock],
		details: &Value,
		is_error: bool,
	) -> Option<RenderedToolResult>;
}

/// Pre-rendered HTML for a custom tool call and result.
#[derive(Clone, Debug, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct RenderedToolHtml {
	#[serde(skip_serializing_if = "Option::is_none")]
	pub call_html: Option<String>,
	#[serde(skip_serializing_if = "Option::is_none")]
	pub result_html_collapsed: Option<String>,
	#[serde(skip_serializing_if = "Option::is_none")]
	pub result_html_expanded: Option<String>,
}

#[derive(Clone, Default)]
pub struct ExportOptions {
	pub output_path: Option<String>,
	pub theme_name: Option<String>,
	pub tool_renderer: Option<Arc<dyn ToolHtmlRenderer>>,
}

impl From<&str> for ExportOptions {
	fn from(output_path: &str) -> Self {
		Self {
			output_path: Some(output_path.to_string()),
			..Self::default()
		}
	}
}

impl From<String> for ExportOptions {
	fn from(output_path: String) -> Self {
		Self::from(output_path.as_str())
	}
}

// ============================================================================
// Colors
// ============================================================================

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Rgb {
	r: u32,
	g: u32,
	b: u32,
}

fn parse_percent(value: &str, scale: f64) -> Option<f64> {
	let stripped = value.trim().trim_end_matches('%');
	let number: f64 = stripped.parse().ok()?;
	Some(number * scale)
}

fn parse_rgb_color(color: &str) -> Option<Rgb> {
	let trimmed = color.trim();
	if let Some(hex) = trimmed.strip_prefix('#') {
		if hex.len() == 6 {
			let r = u32::from_str_radix(&hex[0..2], 16).ok()?;
			let g = u32::from_str_radix(&hex[2..4], 16).ok()?;
			let b = u32::from_str_radix(&hex[4..6], 16).ok()?;
			return Some(Rgb { r, g, b });
		}
		return None;
	}
	let lower = trimmed.to_ascii_lowercase();
	let inner = lower.strip_prefix("rgb(").or_else(|| lower.strip_prefix("rgba("))?;
	let inner = inner.strip_suffix(')')?;
	let mut parts = inner.split(&[',', ' ', '/'][..]).filter(|part| !part.trim().is_empty());
	let r = parse_percent(parts.next()?, 1.0)?;
	let g = parse_percent(parts.next()?, 1.0)?;
	let b = parse_percent(parts.next()?, 1.0)?;
	Some(Rgb {
		r: r.round().clamp(0.0, 255.0) as u32,
		g: g.round().clamp(0.0, 255.0) as u32,
		b: b.round().clamp(0.0, 255.0) as u32,
	})
}

/// Calculate relative luminance of a color (0-1, higher = lighter).
fn get_luminance(color: Rgb) -> f64 {
	fn to_linear(channel: u32) -> f64 {
		let value = channel as f64 / 255.0;
		if value <= 0.03928 {
			value / 12.92
		} else {
			((value + 0.055) / 1.055).powf(2.4)
		}
	}
	0.2126 * to_linear(color.r) + 0.7152 * to_linear(color.g) + 0.0722 * to_linear(color.b)
}

/// Adjust color brightness. Factor > 1 lightens, < 1 darkens.
fn adjust_brightness(color: &str, factor: f64) -> String {
	let Some(parsed) = parse_rgb_color(color) else {
		return color.to_string();
	};
	let adjust = |channel: u32| (channel as f64 * factor).round().clamp(0.0, 255.0) as u32;
	format!("rgb({}, {}, {})", adjust(parsed.r), adjust(parsed.g), adjust(parsed.b))
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
struct DerivedExportColors {
	page_bg: String,
	card_bg: String,
	info_bg: String,
}

/// Derive export background colors from a base color (e.g. `userMessageBg`).
fn derive_export_colors(base_color: &str) -> DerivedExportColors {
	let Some(parsed) = parse_rgb_color(base_color) else {
		return DerivedExportColors {
			page_bg: "rgb(24, 24, 30)".to_string(),
			card_bg: "rgb(30, 30, 36)".to_string(),
			info_bg: "rgb(60, 55, 40)".to_string(),
		};
	};

	let luminance = get_luminance(parsed);
	if luminance > 0.5 {
		return DerivedExportColors {
			page_bg: adjust_brightness(base_color, 0.96),
			card_bg: base_color.to_string(),
			info_bg: format!(
				"rgb({}, {}, {})",
				(parsed.r + 10).min(255),
				(parsed.g + 5).min(255),
				parsed.b.saturating_sub(20)
			),
		};
	}
	DerivedExportColors {
		page_bg: adjust_brightness(base_color, 0.7),
		card_bg: adjust_brightness(base_color, 0.85),
		info_bg: format!(
			"rgb({}, {}, {})",
			(parsed.r + 20).min(255),
			(parsed.g + 15).min(255),
			parsed.b
		),
	}
}

#[derive(Clone, Debug, Default)]
struct ThemePalette {
	colors: Vec<(String, String)>,
	page_bg: Option<String>,
	card_bg: Option<String>,
	info_bg: Option<String>,
}

fn theme_json(theme_name: Option<&str>) -> &'static str {
	match theme_name {
		Some("light") => LIGHT_THEME,
		_ => DARK_THEME,
	}
}

fn css_color(value: &str, vars: &serde_json::Map<String, Value>) -> String {
	let resolved = vars.get(value).and_then(Value::as_str).unwrap_or(value);
	match parse_color(resolved) {
		Ok(color) => color_to_hex(color),
		Err(_) => resolved.to_string(),
	}
}

fn export_color(value: &Value, vars: &serde_json::Map<String, Value>) -> Option<String> {
	match value {
		Value::Number(number) => {
			let index = number.as_u64()?;
			let color = indexed_color(index as u8);
			Some(color_to_hex(color))
		}
		Value::String(text) => {
			let resolved = vars.get(text).and_then(Value::as_str).unwrap_or(text);
			if resolved.is_empty() {
				return None;
			}
			if resolved.to_ascii_lowercase().starts_with("okhsl(") {
				return parse_color(resolved).ok().map(color_to_hex);
			}
			Some(resolved.to_string())
		}
		_ => None,
	}
}

/// Resolve theme colors for the export. The interactive theme module is not
/// ported yet, so the built-in dark/light theme files are embedded here; the
/// system theme (terminal-derived) falls back to dark.
fn theme_palette(theme_name: Option<&str>) -> ThemePalette {
	let Ok(json) = serde_json::from_str::<Value>(theme_json(theme_name)) else {
		return ThemePalette::default();
	};
	let empty = serde_json::Map::new();
	let vars = json.get("vars").and_then(Value::as_object).unwrap_or(&empty);
	let mut colors: Vec<(String, String)> = Vec::new();
	if let Some(values) = json.get("colors").and_then(Value::as_object) {
		for token in THEME_TOKENS {
			if let Some(value) = values.get(*token).and_then(Value::as_str) {
				colors.push((token.to_string(), css_color(value, vars)));
			}
		}
	}
	let (page_bg, card_bg, info_bg) = match json.get("export").and_then(Value::as_object) {
		Some(export) => (
			export.get("pageBg").and_then(|value| export_color(value, vars)),
			export.get("cardBg").and_then(|value| export_color(value, vars)),
			export.get("infoBg").and_then(|value| export_color(value, vars)),
		),
		None => (None, None, None),
	};
	ThemePalette {
		colors,
		page_bg,
		card_bg,
		info_bg,
	}
}

fn generate_theme_vars(theme_name: Option<&str>) -> (String, String, String, String) {
	let palette = theme_palette(theme_name);
	let user_message_bg = palette
		.colors
		.iter()
		.find(|(token, _)| token == "userMessageBg")
		.map(|(_, value)| value.clone())
		.unwrap_or_else(|| "#343541".to_string());
	let derived = derive_export_colors(&user_message_bg);

	let mut lines: Vec<String> = palette
		.colors
		.iter()
		.map(|(token, value)| format!("--{token}: {value};"))
		.collect();
	let page_bg = palette.page_bg.clone().unwrap_or(derived.page_bg.clone());
	let card_bg = palette.card_bg.clone().unwrap_or(derived.card_bg.clone());
	let info_bg = palette.info_bg.clone().unwrap_or(derived.info_bg.clone());
	lines.push(format!("--exportPageBg: {page_bg};"));
	lines.push(format!("--exportCardBg: {card_bg};"));
	lines.push(format!("--exportInfoBg: {info_bg};"));
	(lines.join("\n      "), page_bg, card_bg, info_bg)
}

// ============================================================================
// Session data
// ============================================================================

/// A tool declaration included in the export (`Pick<ToolDefinition, name|description|parameters>`).
#[derive(Clone, Debug, Default, Serialize)]
pub struct ExportTool {
	pub name: String,
	pub description: String,
	pub parameters: Value,
}

/// The subset of `AgentState` the export needs.
#[derive(Clone, Debug, Default)]
pub struct ExportState {
	pub system_prompt: Option<String>,
	pub tools: Vec<ExportTool>,
}

#[derive(Clone, Debug, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SessionData {
	#[serde(skip_serializing_if = "Option::is_none")]
	pub header: Option<SessionEntry>,
	pub entries: Vec<SessionEntry>,
	pub leaf_id: Option<String>,
	#[serde(skip_serializing_if = "Option::is_none")]
	pub system_prompt: Option<String>,
	#[serde(skip_serializing_if = "Option::is_none")]
	pub tools: Option<Vec<ExportTool>>,
	#[serde(skip_serializing_if = "Option::is_none")]
	pub rendered_tools: Option<BTreeMap<String, RenderedToolHtml>>,
}

/// Core HTML generation logic shared by both export functions.
pub fn generate_html(session_data: &SessionData, theme_name: Option<&str>) -> String {
	let (theme_vars, body_bg, container_bg, info_bg) = generate_theme_vars(theme_name);

	let session_json = serde_json::to_string(session_data).unwrap_or_else(|_| "null".to_string());
	let session_data_base64 = base64::engine::general_purpose::STANDARD.encode(session_json.as_bytes());

	let css = TEMPLATE_CSS
		.replace("{{THEME_VARS}}", &theme_vars)
		.replace("{{BODY_BG}}", &body_bg)
		.replace("{{CONTAINER_BG}}", &container_bg)
		.replace("{{INFO_BG}}", &info_bg);

	TEMPLATE_HTML
		.replace("{{CSS}}", &css)
		.replace("{{JS}}", TEMPLATE_JS)
		.replace("{{SESSION_DATA}}", &session_data_base64)
		.replace("{{MARKED_JS}}", MARKED_JS)
		.replace("{{MARKED_CJK_FRIENDLY_JS}}", MARKED_CJK_FRIENDLY_JS)
		.replace("{{HIGHLIGHT_JS}}", HIGHLIGHT_JS)
}

/// Tools rendered directly by the HTML template.
const TEMPLATE_RENDERED_TOOLS: [&str; 5] = ["bash", "read", "write", "edit", "ls"];

fn pre_render_custom_tools(
	entries: &[SessionEntry],
	tool_renderer: &dyn ToolHtmlRenderer,
) -> BTreeMap<String, RenderedToolHtml> {
	let mut rendered_tools: BTreeMap<String, RenderedToolHtml> = BTreeMap::new();

	for entry in entries {
		if entry.get("type").and_then(Value::as_str) != Some("message") {
			continue;
		}
		let Some(message) = entry.get("message").and_then(Value::as_object) else {
			continue;
		};

		if message.get("role").and_then(Value::as_str) == Some("assistant")
			&& let Some(content) = message.get("content").and_then(Value::as_array)
		{
			for block in content {
				let Some(block) = block.as_object() else { continue };
				if block.get("type").and_then(Value::as_str) != Some("toolCall") {
					continue;
				}
				let Some(id) = block.get("id").and_then(Value::as_str) else {
					continue;
				};
				let Some(name) = block.get("name").and_then(Value::as_str) else {
					continue;
				};
				if TEMPLATE_RENDERED_TOOLS.contains(&name) {
					continue;
				}
				let args = block.get("arguments").cloned().unwrap_or(Value::Null);
				if let Some(call_html) = tool_renderer.render_call(id, name, &args) {
					rendered_tools.insert(
						id.to_string(),
						RenderedToolHtml {
							call_html: Some(call_html),
							..RenderedToolHtml::default()
						},
					);
				}
			}
		}

		if message.get("role").and_then(Value::as_str) == Some("toolResult")
			&& let Some(tool_call_id) = message.get("toolCallId").and_then(Value::as_str)
			&& !tool_call_id.is_empty()
		{
			let tool_name = message.get("toolName").and_then(Value::as_str).unwrap_or("");
			let existing = rendered_tools.get(tool_call_id).cloned();
			if existing.is_some() || !TEMPLATE_RENDERED_TOOLS.contains(&tool_name) {
				let content: Vec<ContentBlock> = message
					.get("content")
					.and_then(|value| serde_json::from_value(value.clone()).ok())
					.unwrap_or_default();
				let details = message.get("details").cloned().unwrap_or(Value::Null);
				let is_error = message.get("isError").and_then(Value::as_bool).unwrap_or(false);
				if let Some(rendered) =
					tool_renderer.render_result(tool_call_id, tool_name, &content, &details, is_error)
				{
					let mut entry = existing.unwrap_or_default();
					entry.result_html_collapsed = rendered.collapsed;
					entry.result_html_expanded = rendered.expanded;
					rendered_tools.insert(tool_call_id.to_string(), entry);
				}
			}
		}
	}

	rendered_tools
}

fn default_output_path(source: &Path) -> String {
	let file_name = source
		.file_name()
		.map(|value| value.to_string_lossy().into_owned())
		.unwrap_or_default();
	let basename = file_name.strip_suffix(".jsonl").unwrap_or(&file_name);
	format!("{APP_NAME}-session-{basename}.html")
}

fn write_output(output_path: &str, html: &str) -> Result<String, ExportError> {
	let normalized = normalize_path(output_path, &PathInputOptions::default());
	fs::write(&normalized, html).map_err(|error| ExportError::Io(error.to_string()))?;
	Ok(normalized)
}

fn current_dir() -> String {
	std::env::current_dir()
		.map(|path| path.to_string_lossy().into_owned())
		.unwrap_or_else(|_| ".".to_string())
}

/// Export a session to HTML using a [`SessionManager`] and optional agent state.
/// Used by the TUI's `/export` command.
pub async fn export_session_to_html(
	sm: &SessionManager,
	state: Option<&ExportState>,
	options: Option<ExportOptions>,
) -> Result<String, ExportError> {
	let opts = options.unwrap_or_default();

	let session_file = sm.get_session_file().ok_or(ExportError::InMemorySession)?.to_path_buf();
	if !session_file.exists() {
		return Err(ExportError::NothingToExport);
	}

	let entries = sm.get_entries();

	let rendered_tools = match &opts.tool_renderer {
		Some(renderer) => {
			let rendered = pre_render_custom_tools(&entries, renderer.as_ref());
			if rendered.is_empty() { None } else { Some(rendered) }
		}
		None => None,
	};

	let session_data = SessionData {
		header: sm.get_header().cloned(),
		entries,
		leaf_id: sm.get_leaf_id().map(str::to_owned),
		system_prompt: state.and_then(|state| state.system_prompt.clone()),
		tools: state.map(|state| state.tools.clone()),
		rendered_tools,
	};

	let html = generate_html(&session_data, opts.theme_name.as_deref());
	let output_path = opts
		.output_path
		.clone()
		.unwrap_or_else(|| default_output_path(&session_file));
	write_output(&output_path, &html)
}

/// Export a session file to HTML (standalone, without agent state).
/// Used by the CLI for exporting arbitrary session files.
pub async fn export_from_file(input_path: &str, options: Option<ExportOptions>) -> Result<String, ExportError> {
	let opts = options.unwrap_or_default();
	let resolved_input_path = resolve_path(input_path, &current_dir(), &PathInputOptions::default());

	if !Path::new(&resolved_input_path).exists() {
		return Err(ExportError::FileNotFound(resolved_input_path));
	}

	let sm = SessionManager::open(&resolved_input_path).map_err(ExportError::Session)?;

	let session_data = SessionData {
		header: sm.get_header().cloned(),
		entries: sm.get_entries(),
		leaf_id: sm.get_leaf_id().map(str::to_owned),
		system_prompt: None,
		tools: None,
		rendered_tools: None,
	};

	let html = generate_html(&session_data, opts.theme_name.as_deref());
	let output_path = opts
		.output_path
		.clone()
		.unwrap_or_else(|| default_output_path(PathBuf::from(&resolved_input_path).as_path()));
	write_output(&output_path, &html)
}

/// Render ANSI lines for callers that build custom tool HTML in embedders.
pub fn render_ansi_lines(lines: &[String]) -> String {
	ansi_lines_to_html(lines)
}
