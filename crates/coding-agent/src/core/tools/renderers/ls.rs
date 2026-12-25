//! Port of `packages/coding-agent/src/core/tools/renderers/ls.ts`.

use std::sync::Arc;

use rusty_tui::components::text::Text;
use rusty_tui::tui::Component;
use serde_json::Value;

use crate::core::tools::render_utils::{
	args_field, detail_bool, detail_text, get_text_output, render_tool_path, str_value,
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

fn format_ls_call(args: &Value, theme: &Theme, cwd: &str) -> String {
	let limit = args_field(args, "limit").map(js_display);
	let raw_path = match args_field(args, "path") {
		None => Some(String::new()),
		Some(value) => str_value(Some(value)),
	};
	let path_display = render_tool_path(raw_path.as_deref(), theme, cwd, Some("."));
	let mut text = format!("{} {path_display}", theme.fg("toolTitle", &theme.bold("ls")));
	if let Some(limit) = limit {
		text.push_str(&theme.fg("toolOutput", &format!(" (limit {limit})")));
	}
	text
}

fn format_ls_result(
	result: &ToolResult,
	options: &ToolRenderResultOptions,
	theme: &Theme,
	show_images: bool,
) -> String {
	let output = get_text_output(Some(result), show_images).trim().to_string();
	let mut text = String::new();
	if !output.is_empty() {
		let lines: Vec<&str> = output.split('\n').collect();
		let max_lines = if options.expanded { lines.len() } else { 20 };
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
	let entry_limit = detail_text(&result.details, "entryLimitReached");
	let truncation = result.details.get("truncation");
	let truncated = truncation
		.and_then(|value| detail_bool(value, "truncated"))
		.unwrap_or(false);
	if entry_limit.is_some() || truncated {
		let mut warnings: Vec<String> = Vec::new();
		if let Some(limit) = entry_limit {
			warnings.push(format!("{limit} entries limit"));
		}
		if truncated && let Some(truncation) = truncation {
			let max_bytes = detail_text(truncation, "maxBytes")
				.and_then(|value| value.parse::<usize>().ok())
				.unwrap_or(DEFAULT_MAX_BYTES);
			warnings.push(format!("{} limit", format_size(max_bytes)));
		}
		text.push('\n');
		text.push_str(&theme.fg("warning", &format!("[Truncated: {}]", warnings.join(", "))));
	}
	text
}

pub fn ls_renderers() -> ToolRenderers {
	ToolRenderers {
		render_call: Some(Arc::new(|args, theme, context| {
			let text = format_ls_call(args, theme, &context.cwd);
			Box::new(Text::with_padding(text, 0, 0)) as Box<dyn Component>
		})),
		render_result: Some(Arc::new(|result, options, theme, context| {
			let text = format_ls_result(result, options, theme, context.show_images);
			Box::new(Text::with_padding(text, 0, 0)) as Box<dyn Component>
		})),
		..ToolRenderers::default()
	}
}
