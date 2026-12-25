//! Port of `packages/coding-agent/src/core/tools/renderers/read.ts`.

use std::collections::HashSet;
use std::path::Path;
use std::sync::{Arc, LazyLock};

use rusty_tui::components::text::Text;
use rusty_tui::tui::Component;
use serde_json::Value;

use crate::config::get_readme_path;
use crate::core::tools::path_utils::resolve_to_cwd;
use crate::core::tools::render_utils::{
	args_field, detail_bool, detail_str, detail_text, format_read_line_range, get_text_output, render_tool_path,
	replace_tabs, str_value,
};
use crate::core::tools::renderers::types::{ToolRenderResultOptions, ToolRenderers};
use crate::core::tools::tool::ToolResult;
use crate::core::tools::truncate::{DEFAULT_MAX_BYTES, DEFAULT_MAX_LINES, format_size};
use crate::modes::interactive::components::keybinding_hints::{key_hint, key_text};
use crate::modes::interactive::theme::theme::{Theme, get_language_from_path, highlight_code};
use crate::utils::paths::format_path_relative_to_cwd_or_absolute;

#[derive(Debug, Clone, PartialEq, Eq)]
struct CompactReadClassification {
	kind: &'static str,
	label: String,
}

static COMPACT_RESOURCE_FILE_NAMES: LazyLock<HashSet<&'static str>> =
	LazyLock::new(|| HashSet::from(["AGENTS.override.md", "AGENTS.md", "AGENTS.MD", "CLAUDE.md", "CLAUDE.MD"]));

fn arg_path(args: &Value) -> Option<Value> {
	let file_path = args_field(args, "file_path");
	if let Some(value) = file_path
		&& !value.is_null()
	{
		return Some(value.clone());
	}
	args_field(args, "path").cloned()
}

fn str_arg_path(args: &Value) -> Option<String> {
	let value = arg_path(args);
	str_value(value.as_ref())
}

fn styled_read_line_range(args: &Value, theme: &Theme) -> String {
	let range = format_read_line_range(args_field(args, "offset"), args_field(args, "limit"));
	if range.is_empty() {
		String::new()
	} else {
		theme.fg("warning", &range)
	}
}

fn format_read_call(args: &Value, theme: &Theme, cwd: &str) -> String {
	let raw_path = str_arg_path(args);
	let path_display = render_tool_path(raw_path.as_deref(), theme, cwd, None);
	format!(
		"{} {path_display}{}",
		theme.fg("toolTitle", &theme.bold("read")),
		styled_read_line_range(args, theme)
	)
}

fn trim_trailing_empty_lines(lines: &[String]) -> Vec<String> {
	let mut end = lines.len();
	while end > 0 && lines[end - 1].is_empty() {
		end -= 1;
	}
	lines[..end].to_vec()
}

fn to_posix_path(file_path: &str) -> String {
	let sep = std::path::MAIN_SEPARATOR;
	if sep == '/' {
		file_path.to_owned()
	} else {
		file_path.replace(sep, "/")
	}
}

fn get_pi_docs_classification(absolute_path: &str) -> Option<CompactReadClassification> {
	let readme = get_readme_path();
	let package_root = Path::new(&readme).parent()?.to_path_buf();
	let absolute = Path::new(absolute_path);
	let relative = absolute.strip_prefix(&package_root).ok()?;
	let label = to_posix_path(&relative.to_string_lossy());
	if label == "README.md" || label.starts_with("docs/") || label.starts_with("examples/") {
		return Some(CompactReadClassification { kind: "docs", label });
	}
	None
}

fn get_compact_read_classification(args: &Value, cwd: &str) -> Option<CompactReadClassification> {
	let raw_path = str_arg_path(args)?;
	if raw_path.is_empty() {
		return None;
	}
	let absolute_path = resolve_to_cwd(&raw_path, cwd);
	let file_name = Path::new(&absolute_path)
		.file_name()
		.map(|name| name.to_string_lossy().into_owned())
		.unwrap_or_default();
	if file_name == "SKILL.md" {
		let parent_name = Path::new(&absolute_path)
			.parent()
			.and_then(|parent| parent.file_name())
			.map(|name| name.to_string_lossy().into_owned())
			.unwrap_or_default();
		let label = if parent_name.is_empty() { file_name } else { parent_name };
		return Some(CompactReadClassification { kind: "skill", label });
	}
	if let Some(classification) = get_pi_docs_classification(&absolute_path) {
		return Some(classification);
	}
	if COMPACT_RESOURCE_FILE_NAMES.contains(file_name.as_str()) {
		return Some(CompactReadClassification {
			kind: "resource",
			label: format_path_relative_to_cwd_or_absolute(&absolute_path, cwd),
		});
	}
	None
}

fn format_compact_read_call(classification: &CompactReadClassification, args: &Value, theme: &Theme) -> String {
	let expand_hint = theme.fg("dim", &format!(" ({} to expand)", key_text("app.tools.expand")));
	if classification.kind == "skill" {
		return format!(
			"{}{}{}{}",
			theme.fg("customMessageLabel", "\x1b[1m[skill]\x1b[22m "),
			theme.fg("customMessageText", &classification.label),
			styled_read_line_range(args, theme),
			expand_hint
		);
	}
	format!(
		"{} {}{}{}",
		theme.fg("toolTitle", &theme.bold(&format!("read {}", classification.kind))),
		theme.fg("accent", &classification.label),
		styled_read_line_range(args, theme),
		expand_hint
	)
}

fn format_read_result(
	args: &Value,
	result: &ToolResult,
	options: &ToolRenderResultOptions,
	theme: &Theme,
	show_images: bool,
	is_error: bool,
) -> String {
	let unsupported_by = detail_str(&result.details, "imageUnsupportedByModel");
	let image_warning = match unsupported_by {
		Some(model) => format!(
			"\n{}",
			theme.fg(
				"warning",
				&format!("[{model} does not support images; it saw a placeholder instead]")
			)
		),
		None => String::new(),
	};
	if !options.expanded && !is_error {
		return image_warning;
	}
	let raw_path = str_arg_path(args);
	let output = get_text_output(Some(result), show_images);
	let lang = if !is_error {
		raw_path.as_deref().and_then(get_language_from_path)
	} else {
		None
	};
	let rendered_lines: Vec<String> = match lang {
		Some(lang) => highlight_code(&replace_tabs(&output), Some(lang)),
		None => output.split('\n').map(str::to_owned).collect(),
	};
	let lines = trim_trailing_empty_lines(&rendered_lines);
	let max_lines = if options.expanded { lines.len() } else { 10 };
	let max_lines = max_lines.min(lines.len());
	let display_lines = &lines[..max_lines];
	let remaining = lines.len().saturating_sub(max_lines);
	let mut text = format!(
		"\n{}",
		display_lines
			.iter()
			.map(|line| {
				let tabs = replace_tabs(line);
				if lang.is_some() {
					tabs
				} else {
					theme.fg("toolOutput", &tabs)
				}
			})
			.collect::<Vec<_>>()
			.join("\n")
	);
	if remaining > 0 {
		text.push_str(&format!(
			"{}{} {}",
			theme.fg("muted", &format!("\n... ({remaining} more lines,")),
			key_hint("app.tools.expand", "to expand"),
			theme.fg("muted", ")")
		));
	}
	let truncation = result.details.get("truncation");
	let truncated = truncation
		.and_then(|value| detail_bool(value, "truncated"))
		.unwrap_or(false);
	if truncated && let Some(truncation) = truncation {
		if detail_bool(truncation, "firstLineExceedsLimit").unwrap_or(false) {
			let max_bytes = detail_text(truncation, "maxBytes")
				.and_then(|value| value.parse::<usize>().ok())
				.unwrap_or(DEFAULT_MAX_BYTES);
			text.push_str(&format!(
				"\n{}",
				theme.fg(
					"warning",
					&format!("[First line exceeds {} limit]", format_size(max_bytes))
				)
			));
		} else if detail_str(truncation, "truncatedBy") == Some("lines") {
			let output_lines = detail_text(truncation, "outputLines").unwrap_or_else(|| "0".into());
			let total_lines = detail_text(truncation, "totalLines").unwrap_or_else(|| "0".into());
			let max_lines = detail_text(truncation, "maxLines")
				.and_then(|value| value.parse::<usize>().ok())
				.unwrap_or(DEFAULT_MAX_LINES);
			text.push_str(&format!(
				"\n{}",
				theme.fg(
					"warning",
					&format!("[Truncated: showing {output_lines} of {total_lines} lines ({max_lines} line limit)]")
				)
			));
		} else {
			let output_lines = detail_text(truncation, "outputLines").unwrap_or_else(|| "0".into());
			let max_bytes = detail_text(truncation, "maxBytes")
				.and_then(|value| value.parse::<usize>().ok())
				.unwrap_or(DEFAULT_MAX_BYTES);
			text.push_str(&format!(
				"\n{}",
				theme.fg(
					"warning",
					&format!(
						"[Truncated: {output_lines} lines shown ({} limit)]",
						format_size(max_bytes)
					)
				)
			));
		}
	}
	format!("{text}{image_warning}")
}

pub fn read_renderers() -> ToolRenderers {
	ToolRenderers {
		render_call: Some(Arc::new(|args, theme, context| {
			let classification = if !context.expanded {
				get_compact_read_classification(args, &context.cwd)
			} else {
				None
			};
			let text = match classification {
				Some(classification) => format_compact_read_call(&classification, args, theme),
				None => format_read_call(args, theme, &context.cwd),
			};
			Box::new(Text::with_padding(text, 0, 0)) as Box<dyn Component>
		})),
		render_result: Some(Arc::new(|result, options, theme, context| {
			let text = format_read_result(
				&context.args,
				result,
				options,
				theme,
				context.show_images,
				context.is_error,
			);
			Box::new(Text::with_padding(text, 0, 0)) as Box<dyn Component>
		})),
		..ToolRenderers::default()
	}
}
