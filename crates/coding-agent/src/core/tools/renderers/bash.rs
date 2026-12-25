//! Port of `packages/coding-agent/src/core/tools/renderers/bash.ts`.

use rusty_tui::components::spacer::Spacer;
use rusty_tui::components::text::Text;
use rusty_tui::tui::{Component, Container};
use serde_json::Value;

use crate::core::tools::render_utils::{
	args_field, detail_bool, detail_str, detail_text, get_text_output, invalid_arg_text, start_tool_timer, str_value,
	tool_timer_text,
};
use crate::core::tools::renderers::types::{ToolRenderResultOptions, ToolRenderers};
use crate::core::tools::tool::ToolResult;
use crate::core::tools::truncate::{DEFAULT_MAX_BYTES, format_size as size_text};
use crate::modes::interactive::components::keybinding_hints::key_hint;
use crate::modes::interactive::components::visual_truncate::{VisualKeep, VisualLinePreview, VisualLinePreviewOptions};
use crate::modes::interactive::theme::theme::Theme;
use std::sync::Arc;

const BASH_PREVIEW_LINES: usize = 5;
pub const BASH_UPDATE_THROTTLE_MS: u64 = 100;

fn js_display_value(value: &Value) -> String {
	match value {
		Value::Null => "null".to_owned(),
		Value::Bool(flag) => flag.to_string(),
		Value::Number(number) => number.to_string(),
		Value::String(text) => text.clone(),
		other => other.to_string(),
	}
}

fn truthy_timeout(value: Option<&Value>) -> Option<String> {
	match value {
		None | Some(Value::Null) => None,
		Some(Value::Bool(flag)) if !*flag => None,
		Some(Value::Number(number)) if number.as_f64() == Some(0.0) => None,
		Some(Value::String(text)) if text.is_empty() => None,
		Some(value) => Some(js_display_value(value)),
	}
}

fn format_shell_call(args: &Value, prompt: &str, theme: &Theme) -> String {
	let command = str_value(args_field(args, "command"));
	let timeout = truthy_timeout(args_field(args, "timeout"));
	let timeout_suffix = timeout
		.map(|timeout| theme.fg("muted", &format!(" (timeout {timeout}s)")))
		.unwrap_or_default();
	let command_display = match command {
		None => invalid_arg_text(theme),
		Some(command) if command.is_empty() => theme.fg("toolOutput", "..."),
		Some(command) => command,
	};
	format!(
		"{}{timeout_suffix}",
		theme.fg("toolTitle", &theme.bold(&format!("{prompt} {command_display}")))
	)
}

fn rebuild_bash_result_render_component(
	component: &mut Container,
	result: &ToolResult,
	options: &ToolRenderResultOptions,
	theme: &Theme,
	show_images: bool,
	timer_text: Option<&str>,
) {
	component.clear();
	let mut output = get_text_output(Some(result), show_images).trim().to_string();
	let details = &result.details;
	let truncation = details.get("truncation");
	let full_output_path = detail_str(details, "fullOutputPath").map(str::to_owned);
	let full_output_error = detail_str(details, "fullOutputError").map(str::to_owned);
	let footer_marker = full_output_path.as_deref().or(full_output_error.as_deref());
	let truncated = truncation
		.and_then(|value| detail_bool(value, "truncated"))
		.unwrap_or(false);
	if !options.is_partial
		&& truncated
		&& let Some(marker) = footer_marker
		&& output.ends_with(']')
		&& let Some(footer_start) = output.rfind("\n\n[")
		&& output[footer_start..].contains(marker)
	{
		output = output[..footer_start].trim_end().to_string();
	}
	if !output.is_empty() {
		let styled_output = output
			.split('\n')
			.map(|line| theme.fg("toolOutput", line))
			.collect::<Vec<_>>()
			.join("\n");
		if options.expanded {
			component.add_child(Box::new(Text::with_padding(format!("\n{styled_output}"), 0, 0)));
		} else {
			component.add_child(Box::new(Spacer::new(1.0)));
			let format_hint: Box<dyn Fn(usize) -> String> = Box::new(move |hidden| {
				let current = theme_global();
				format!(
					"{}{} {}",
					current.fg("muted", &format!("... ({hidden} earlier lines,")),
					key_hint("app.tools.expand", "to expand"),
					current.fg("muted", ")")
				)
			});
			component.add_child(Box::new(VisualLinePreview::new(VisualLinePreviewOptions {
				text: styled_output,
				max_visual_lines: BASH_PREVIEW_LINES,
				keep: VisualKeep::End,
				format_hint,
			})));
		}
	}
	let truncation_truncated = truncation
		.and_then(|value| detail_bool(value, "truncated"))
		.unwrap_or(false);
	if truncation_truncated || full_output_path.is_some() || full_output_error.is_some() {
		let mut warnings: Vec<String> = Vec::new();
		if let Some(path) = &full_output_path {
			warnings.push(format!("Full output: {path}"));
		} else if let Some(error) = &full_output_error {
			warnings.push(format!("Could not save the full output: {error}"));
		}
		if truncation_truncated && let Some(truncation) = truncation {
			let truncated_by = detail_str(truncation, "truncatedBy");
			if truncated_by == Some("lines") {
				let output_lines = detail_text(truncation, "outputLines").unwrap_or_else(|| "0".into());
				let total_lines = detail_text(truncation, "totalLines").unwrap_or_else(|| "0".into());
				warnings.push(format!("Truncated: showing {output_lines} of {total_lines} lines"));
			} else {
				let output_lines = detail_text(truncation, "outputLines").unwrap_or_else(|| "0".into());
				let max_bytes = detail_text(truncation, "maxBytes")
					.and_then(|value| value.parse::<usize>().ok())
					.unwrap_or(DEFAULT_MAX_BYTES);
				warnings.push(format!(
					"Truncated: {output_lines} lines shown ({} limit)",
					size_text(max_bytes)
				));
			}
		}
		let warning_text = theme.fg("warning", &format!("[{}]", warnings.join(". ")));
		component.add_child(Box::new(Text::with_padding(format!("\n{warning_text}"), 0, 0)));
	}
	if let Some(timer_text) = timer_text {
		component.add_child(Box::new(Text::with_padding(
			format!("\n{}", theme.fg("muted", timer_text)),
			0,
			0,
		)));
	}
}

fn theme_global() -> Arc<Theme> {
	crate::modes::interactive::theme::theme::theme()
}

/// Shell renderers are shared by bash and powershell, which differ only in the prompt they display.
pub fn create_shell_renderers(prompt: &str) -> ToolRenderers {
	let prompt = prompt.to_owned();
	ToolRenderers {
		render_call: Some(Arc::new(move |args, theme, context| {
			start_tool_timer(context);
			let text = format_shell_call(args, &prompt, theme);
			Box::new(Text::with_padding(text, 0, 0)) as Box<dyn Component>
		})),
		render_result: Some(Arc::new(move |result, options, theme, context| {
			let timer_text = tool_timer_text(context, options.is_partial);
			let mut component = Container::new();
			rebuild_bash_result_render_component(
				&mut component,
				result,
				options,
				theme,
				context.show_images,
				timer_text.as_deref(),
			);
			component.invalidate();
			Box::new(component) as Box<dyn Component>
		})),
		..ToolRenderers::default()
	}
}
