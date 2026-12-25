//! Port of `packages/coding-agent/src/core/tools/render-utils.ts`.

use std::time::{SystemTime, UNIX_EPOCH};

use rusty_ai::ContentBlock;
use rusty_tui::terminal_image::{ImageProtocol, get_capabilities, get_image_dimensions, hyperlink, image_fallback};
use serde_json::Value;
use url::Url;

use crate::core::tools::tool::ToolResult;
use crate::core::tools::truncate::{DEFAULT_MAX_BYTES, format_size};
use crate::modes::interactive::components::keybinding_hints::key_hint as interactive_key_hint;
use crate::modes::interactive::theme::theme::Theme;
use crate::utils::ansi::strip_ansi;
use crate::utils::paths::{PathInputOptions, resolve_path, shorten_home_path};
use crate::utils::shell::sanitize_binary_output;

pub fn shorten_path(path: &str) -> String {
	shorten_home_path(path, None)
}

pub fn link_path(styled_text: &str, raw_path: &str, cwd: &str) -> String {
	if !get_capabilities().hyperlinks {
		return styled_text.to_owned();
	}
	let absolute_path = resolve_path(raw_path, cwd, &PathInputOptions::default());
	let url = Url::from_file_path(&absolute_path)
		.map(|url| url.to_string())
		.unwrap_or_else(|_| absolute_path.clone());
	hyperlink(styled_text, &url)
}

/// `str(value)` from the reference: strings pass, null/missing become `""`, other types are invalid
/// (`None`).
pub fn str_value(value: Option<&Value>) -> Option<String> {
	match value {
		None | Some(Value::Null) => Some(String::new()),
		Some(Value::String(text)) => Some(text.clone()),
		Some(_) => None,
	}
}

fn parse_line_number(value: Option<&Value>) -> Option<f64> {
	let number = match value {
		Some(Value::Number(number)) => number.as_f64(),
		Some(Value::String(text)) if !text.trim().is_empty() => text.trim().parse::<f64>().ok(),
		_ => None,
	}?;
	number.is_finite().then_some(number)
}

fn format_js_number(value: f64) -> String {
	if value.fract() == 0.0 && value.abs() < 9_007_199_254_740_992.0 {
		format!("{}", value as i64)
	} else {
		let text = format!("{value}");
		text
	}
}

/// Format finite numbers or numeric strings as a read line range, omitting malformed ranges.
pub fn format_read_line_range(offset: Option<&Value>, limit: Option<&Value>) -> String {
	let is_nullish = |value: Option<&Value>| matches!(value, None | Some(Value::Null));
	if is_nullish(offset) && is_nullish(limit) {
		return String::new();
	}
	let start = if is_nullish(offset) {
		1.0
	} else {
		match parse_line_number(offset) {
			Some(value) => value,
			None => return String::new(),
		}
	};
	if is_nullish(limit) {
		return format!(":{}", format_js_number(start));
	}
	let Some(count) = parse_line_number(limit) else {
		return String::new();
	};
	let end = start + count - 1.0;
	if end == 0.0 {
		format!(":{}", format_js_number(start))
	} else {
		format!(":{}-{}", format_js_number(start), format_js_number(end))
	}
}

pub fn replace_tabs(text: &str) -> String {
	text.replace('\t', "   ")
}

pub fn normalize_display_text(text: &str) -> String {
	text.replace('\r', "")
}

fn content_text(result: &ToolResult) -> String {
	let mut parts: Vec<String> = Vec::new();
	for block in &result.content {
		if let ContentBlock::Text(text) = block {
			parts.push(sanitize_binary_output(&strip_ansi(&text.text)).replace('\r', ""));
		}
	}
	parts.join("\n")
}

fn content_images(result: &ToolResult) -> Vec<String> {
	let mut parts = Vec::new();
	for block in &result.content {
		if let ContentBlock::Image(image) = block {
			let mime_type = if image.mime_type.is_empty() {
				"image/unknown"
			} else {
				&image.mime_type
			};
			let dims = if image.data.is_empty() || image.mime_type.is_empty() {
				None
			} else {
				get_image_dimensions(&image.data, &image.mime_type)
			};
			parts.push(image_fallback(mime_type, dims, None));
		}
	}
	parts
}

pub fn get_text_output(result: Option<&ToolResult>, show_images: bool) -> String {
	let Some(result) = result else {
		return String::new();
	};
	let mut output = content_text(result);
	let images = content_images(result);
	let caps = get_capabilities();
	if !images.is_empty() && (caps.images == ImageProtocol::None || !show_images) {
		let indicators = images.join("\n");
		output = if output.is_empty() {
			indicators
		} else {
			format!("{output}\n{indicators}")
		};
	}
	output
}

const COLLAPSED_ARGS_CHARS: usize = 100;

fn args_entries(args: &Value) -> Vec<(String, Value)> {
	match args {
		Value::Object(map) => map.iter().map(|(key, value)| (key.clone(), value.clone())).collect(),
		other => vec![("args".to_owned(), other.clone())],
	}
}

/// Generic tool call header: title plus arguments; collapsed as `key=value` pairs cut to 100 chars,
/// expanded as indented `key: value` lines.
pub fn format_tool_call_with_args(title: &str, args: &Value, theme: &Theme, expanded: bool) -> String {
	let header = theme.fg("toolTitle", &theme.bold(title));
	if args.is_null() {
		return header;
	}
	let entries = args_entries(args);
	if entries.is_empty() {
		return header;
	}
	if expanded {
		let lines: Vec<String> = entries
			.iter()
			.map(|(key, value)| {
				let text = match value {
					Value::String(text) => text.clone(),
					other => serde_json::to_string_pretty(other).unwrap_or_else(|_| other.to_string()),
				};
				let cleaned = normalize_display_text(&replace_tabs(&text)).replace('\n', "\n    ");
				format!("  {key}: {cleaned}")
			})
			.collect();
		return format!("{header}\n{}", theme.fg("muted", &lines.join("\n")));
	}
	let pairs = entries
		.iter()
		.map(|(key, value)| {
			format!(
				"{key}={}",
				serde_json::to_string(value).unwrap_or_else(|_| value.to_string())
			)
		})
		.collect::<Vec<_>>()
		.join(" ");
	let preview = if pairs.chars().count() > COLLAPSED_ARGS_CHARS {
		let truncated: String = pairs.chars().take(COLLAPSED_ARGS_CHARS - 3).collect();
		format!("{truncated}...")
	} else {
		pairs
	};
	format!("{header} {}", theme.fg("muted", &preview))
}

/// Duration as `4.2s` below a minute, then `1m 30s` and `2h 3m 4s`.
pub fn format_tool_duration(ms: f64) -> String {
	let seconds = ms / 1000.0;
	if seconds < 60.0 {
		let rounded = (seconds * 10.0).round() / 10.0;
		return format!("{rounded:.1}s");
	}
	let total_seconds = seconds.floor() as i64;
	let minutes = total_seconds / 60;
	let remainder = total_seconds % 60;
	if minutes < 60 {
		return format!("{minutes}m {remainder}s");
	}
	format!("{}h {}m {remainder}s", minutes / 60, minutes % 60)
}

fn now_ms() -> i64 {
	SystemTime::now()
		.duration_since(UNIX_EPOCH)
		.map(|duration| duration.as_millis() as i64)
		.unwrap_or(0)
}

/// Renderer state of [`start_tool_timer`] and [`tool_timer_text`], kept in `ToolRenderContext.state`.
#[derive(Default)]
pub struct ToolTimerState {
	pub started_at: Option<i64>,
	pub ended_at: Option<i64>,
}

/// Start the row's clock once execution starts. Call from `render_call`.
pub fn start_tool_timer(context: &mut crate::core::tools::renderers::types::ToolRenderContext) {
	if !context.execution_started {
		return;
	}
	context.with_state::<ToolTimerState, _>(|state| {
		if state.started_at.is_none() {
			state.started_at = Some(now_ms());
			state.ended_at = None;
		}
	});
}

/// The row's timing line from `render_result`: `Elapsed 4.2s` while partial, `Took 4.2s` once final.
pub fn tool_timer_text(
	context: &mut crate::core::tools::renderers::types::ToolRenderContext,
	is_partial: bool,
) -> Option<String> {
	let was_error = context.is_error;
	let duration_ms = context.duration_ms;
	context.with_state::<ToolTimerState, _>(|state| {
		if (!is_partial || was_error) && state.ended_at.is_none() {
			state.ended_at = Some(now_ms());
		}
		if !is_partial && let Some(duration_ms) = duration_ms {
			return Some(format!("Took {}", format_tool_duration(duration_ms)));
		}
		let started_at = state.started_at?;
		let end_time = state.ended_at.unwrap_or_else(now_ms);
		let label = if is_partial { "Elapsed" } else { "Took" };
		Some(format!(
			"{label} {}",
			format_tool_duration((end_time - started_at) as f64)
		))
	})
}

pub fn invalid_arg_text(theme: &Theme) -> String {
	theme.fg("error", "[invalid arg]")
}

pub fn render_tool_path(raw_path: Option<&str>, theme: &Theme, cwd: &str, empty_fallback: Option<&str>) -> String {
	let Some(raw_path) = raw_path else {
		return invalid_arg_text(theme);
	};
	let value = if raw_path.is_empty() {
		empty_fallback.unwrap_or("")
	} else {
		raw_path
	};
	if value.is_empty() {
		return theme.fg("toolOutput", "...");
	}
	link_path(&theme.fg("accent", &shorten_path(value)), value, cwd)
}

/// Kept for parity with the reference import and callers that only need keybinding hints.
pub fn key_hint(keybinding: &str, description: &str) -> String {
	interactive_key_hint(keybinding, description)
}

pub fn default_max_bytes_size() -> String {
	format_size(DEFAULT_MAX_BYTES)
}

/// Detail field helpers for the JSON `details` objects produced by the Rust tools.
pub(crate) fn detail<'a>(details: &'a Value, key: &str) -> Option<&'a Value> {
	details.as_object()?.get(key)
}

pub(crate) fn detail_bool(details: &Value, key: &str) -> Option<bool> {
	detail(details, key).and_then(Value::as_bool)
}

pub(crate) fn detail_f64(details: &Value, key: &str) -> Option<f64> {
	detail(details, key).and_then(Value::as_f64)
}

pub(crate) fn detail_str<'a>(details: &'a Value, key: &str) -> Option<&'a str> {
	detail(details, key).and_then(Value::as_str)
}

pub(crate) fn detail_text(details: &Value, key: &str) -> Option<String> {
	match detail(details, key) {
		Some(Value::String(text)) => Some(text.clone()),
		Some(Value::Number(number)) => Some(number.to_string()),
		_ => None,
	}
}

pub(crate) fn args_field<'a>(args: &'a Value, key: &str) -> Option<&'a Value> {
	args.as_object()?.get(key)
}

#[cfg(test)]
mod tests {
	use super::*;
	use serde_json::json;

	#[test]
	fn formats_raw_read_line_ranges() {
		let cases: Vec<(Option<Value>, Option<Value>, &str)> = vec![
			(Some(json!(25)), Some(json!(13)), ":25-37"),
			(Some(json!("25")), Some(json!("13")), ":25-37"),
			(Some(Value::Null), Some(json!("13")), ":1-13"),
			(Some(json!("25")), Some(Value::Null), ":25"),
			(None, None, ""),
			(Some(json!("abc")), Some(json!(13)), ""),
			(Some(json!(25)), Some(json!("")), ""),
			(Some(json!(25)), Some(json!("Infinity")), ""),
		];
		for (offset, limit, expected) in cases {
			assert_eq!(
				format_read_line_range(offset.as_ref(), limit.as_ref()),
				expected,
				"{offset:?}, {limit:?}"
			);
		}
	}

	#[test]
	fn formats_tool_durations() {
		assert_eq!(format_tool_duration(4200.0), "4.2s");
		assert_eq!(format_tool_duration(90_000.0), "1m 30s");
		assert_eq!(format_tool_duration(3_784_000.0), "1h 3m 4s");
	}
}
