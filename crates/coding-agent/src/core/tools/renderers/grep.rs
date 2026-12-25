//! Port of `packages/coding-agent/src/core/tools/renderers/grep.ts`.

use std::sync::Arc;

use rusty_tui::components::text::Text;
use rusty_tui::tui::Component;
use serde_json::Value;

use crate::core::tools::render_utils::{
	args_field, detail_bool, detail_text, get_text_output, invalid_arg_text, shorten_path, str_value,
};
use crate::core::tools::renderers::types::{ToolRenderResultOptions, ToolRenderers};
use crate::core::tools::tool::ToolResult;
use crate::core::tools::truncate::{DEFAULT_MAX_BYTES, format_size};
use crate::modes::interactive::components::keybinding_hints::key_hint;
use crate::modes::interactive::theme::theme::Theme;

fn js_display(value: &Value) -> String {
	match value {
		Value::Null => "null".to_owned(),
		Value::String(text) => text.clone(),
		Value::Number(number) => number.to_string(),
		Value::Bool(flag) => flag.to_string(),
		other => other.to_string(),
	}
}

fn format_grep_call(args: &Value, theme: &Theme) -> String {
	let pattern = str_value(args_field(args, "pattern"));
	let raw_path = str_value(args_field(args, "path"));
	let path = raw_path.map(|path| {
		if path.is_empty() {
			shorten_path(".")
		} else {
			shorten_path(&path)
		}
	});
	let glob = str_value(args_field(args, "glob")).unwrap_or_default();
	let limit = args_field(args, "limit").map(js_display);
	let invalid_arg = invalid_arg_text(theme);
	let mut text = format!(
		"{} {}",
		theme.fg("toolTitle", &theme.bold("grep")),
		match pattern {
			None => invalid_arg.clone(),
			Some(pattern) => theme.fg("accent", &format!("/{pattern}/")),
		}
	);
	text.push_str(&theme.fg(
		"toolOutput",
		&format!(
			" in {}",
			match path {
				None => invalid_arg,
				Some(path) => path,
			}
		),
	));
	if !glob.is_empty() {
		text.push_str(&theme.fg("toolOutput", &format!(" ({glob})")));
	}
	if let Some(limit) = limit {
		text.push_str(&theme.fg("toolOutput", &format!(" limit {limit}")));
	}
	text
}

fn format_grep_result(
	result: &ToolResult,
	options: &ToolRenderResultOptions,
	theme: &Theme,
	show_images: bool,
) -> String {
	let output = get_text_output(Some(result), show_images).trim().to_string();
	let mut text = String::new();
	if !output.is_empty() {
		let lines: Vec<&str> = output.split('\n').collect();
		let max_lines = if options.expanded { lines.len() } else { 15 };
		let display_lines = &lines[..max_lines.min(lines.len())];
		let remaining = lines.len().saturating_sub(max_lines);
		text.push('\n');
		text.push_str(
			&display_lines
				.iter()
				.map(|line| theme.fg("toolOutput", line))
				.collect::<Vec<_>>()
				.join("\n"),
		);
		if remaining > 0 {
			text.push_str(&format!(
				"{}{} {}",
				theme.fg("muted", &format!("\n... ({remaining} more lines,")),
				key_hint("app.tools.expand", "to expand"),
				theme.fg("muted", ")")
			));
		}
	}
	let match_limit = detail_text(&result.details, "matchLimitReached");
	let truncation = result.details.get("truncation");
	let truncated = truncation
		.and_then(|value| detail_bool(value, "truncated"))
		.unwrap_or(false);
	let lines_truncated = detail_bool(&result.details, "linesTruncated").unwrap_or(false);
	if match_limit.is_some() || truncated || lines_truncated {
		let mut warnings: Vec<String> = Vec::new();
		if let Some(limit) = match_limit {
			warnings.push(format!("{limit} matches limit"));
		}
		if truncated && let Some(truncation) = truncation {
			let max_bytes = detail_text(truncation, "maxBytes")
				.and_then(|value| value.parse::<usize>().ok())
				.unwrap_or(DEFAULT_MAX_BYTES);
			warnings.push(format!("{} limit", format_size(max_bytes)));
		}
		if lines_truncated {
			warnings.push("some lines truncated".to_owned());
		}
		text.push('\n');
		text.push_str(&theme.fg("warning", &format!("[Truncated: {}]", warnings.join(", "))));
	}
	text
}

pub fn grep_renderers() -> ToolRenderers {
	ToolRenderers {
		render_call: Some(Arc::new(|args, theme, _context| {
			let text = format_grep_call(args, theme);
			Box::new(Text::with_padding(text, 0, 0)) as Box<dyn Component>
		})),
		render_result: Some(Arc::new(|result, options, theme, context| {
			let text = format_grep_result(result, options, theme, context.show_images);
			Box::new(Text::with_padding(text, 0, 0)) as Box<dyn Component>
		})),
		..ToolRenderers::default()
	}
}
