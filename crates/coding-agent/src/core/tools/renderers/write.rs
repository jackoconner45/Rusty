//! Port of `packages/coding-agent/src/core/tools/renderers/write.ts`.

use std::sync::Arc;

use rusty_tui::components::text::Text;
use rusty_tui::tui::{Component, Container};
use serde_json::Value;

use crate::core::tools::render_utils::{args_field, normalize_display_text, render_tool_path, replace_tabs, str_value};
use crate::core::tools::renderers::types::{ToolRenderResultOptions, ToolRenderers};
use crate::core::tools::tool::ToolResult;
use crate::modes::interactive::components::keybinding_hints::key_hint;
use crate::modes::interactive::theme::theme::{CodeHighlighter, Theme, get_language_from_path, highlight_code};

const WRITE_PARTIAL_FULL_HIGHLIGHT_LINES: usize = 50;

#[derive(Default)]
struct WriteState {
	cache: Option<WriteHighlightCache>,
	highlighter: CodeHighlighter,
}

struct WriteHighlightCache {
	raw_path: Option<String>,
	lang: String,
	raw_content: String,
	normalized_lines: Vec<String>,
	highlighted_lines: Vec<String>,
}

fn highlight_single_line(line: &str, lang: &str) -> String {
	highlight_code(line, Some(lang)).into_iter().next().unwrap_or_default()
}

fn refresh_write_highlight_prefix(cache: &mut WriteHighlightCache, highlighter: &mut CodeHighlighter) {
	let prefix_count = WRITE_PARTIAL_FULL_HIGHLIGHT_LINES.min(cache.normalized_lines.len());
	if prefix_count == 0 {
		return;
	}
	let prefix_source = cache.normalized_lines[..prefix_count].join("\n");
	let prefix_highlighted = highlighter.highlight(&prefix_source, Some(&cache.lang));
	for i in 0..prefix_count {
		let line = prefix_highlighted.get(i).cloned().unwrap_or_else(|| {
			highlight_single_line(
				cache.normalized_lines.get(i).map(String::as_str).unwrap_or(""),
				&cache.lang,
			)
		});
		cache.highlighted_lines[i] = line;
	}
}

fn rebuild_write_highlight_cache_full(raw_path: Option<&str>, file_content: &str) -> Option<WriteHighlightCache> {
	let lang = raw_path.and_then(get_language_from_path)?;
	let display_content = normalize_display_text(file_content);
	let normalized = replace_tabs(&display_content);
	Some(WriteHighlightCache {
		raw_path: raw_path.map(str::to_owned),
		lang: lang.to_owned(),
		raw_content: file_content.to_owned(),
		normalized_lines: normalized.split('\n').map(str::to_owned).collect(),
		highlighted_lines: highlight_code(&normalized, Some(lang)),
	})
}

fn update_write_highlight_cache_incremental(
	cache: Option<WriteHighlightCache>,
	raw_path: Option<&str>,
	file_content: &str,
	highlighter: &mut CodeHighlighter,
) -> Option<WriteHighlightCache> {
	let lang = raw_path.and_then(get_language_from_path);
	let lang = lang?;
	let Some(cache) = cache else {
		return rebuild_write_highlight_cache_full(raw_path, file_content);
	};
	if cache.lang != lang || cache.raw_path.as_deref() != raw_path || !file_content.starts_with(&cache.raw_content) {
		return rebuild_write_highlight_cache_full(raw_path, file_content);
	}
	if file_content.len() == cache.raw_content.len() {
		return Some(cache);
	}
	let mut cache = cache;
	let delta_raw = &file_content[cache.raw_content.len()..];
	let delta_display = normalize_display_text(delta_raw);
	let delta_normalized = replace_tabs(&delta_display);
	cache.raw_content = file_content.to_owned();
	if cache.normalized_lines.is_empty() {
		cache.normalized_lines.push(String::new());
		cache.highlighted_lines.push(String::new());
	}
	let segments: Vec<&str> = delta_normalized.split('\n').collect();
	let last_index = cache.normalized_lines.len() - 1;
	cache.normalized_lines[last_index].push_str(segments[0]);
	let last_normalized = cache.normalized_lines[last_index].clone();
	cache.highlighted_lines[last_index] = highlight_single_line(&last_normalized, &cache.lang);
	for segment in segments.iter().skip(1) {
		cache.normalized_lines.push((*segment).to_owned());
		cache
			.highlighted_lines
			.push(highlight_single_line(segment, &cache.lang));
	}
	refresh_write_highlight_prefix(&mut cache, highlighter);
	Some(cache)
}

fn trim_trailing_empty_lines(lines: &[String]) -> Vec<String> {
	let mut end = lines.len();
	while end > 0 && lines[end - 1].is_empty() {
		end -= 1;
	}
	lines[..end].to_vec()
}

#[allow(clippy::too_many_arguments)]
fn format_write_call(
	args: &Value,
	options: &ToolRenderResultOptions,
	theme: &Theme,
	cache: Option<&WriteHighlightCache>,
	highlighter: &mut CodeHighlighter,
	cwd: &str,
) -> String {
	let raw_path = {
		let file_path = args_field(args, "file_path");
		let value = if file_path.is_some_and(|value| !value.is_null()) {
			file_path.cloned()
		} else {
			args_field(args, "path").cloned()
		};
		str_value(value.as_ref())
	};
	let file_content = str_value(args_field(args, "content"));
	let path_display = render_tool_path(raw_path.as_deref(), theme, cwd, None);
	let mut text = format!("{} {path_display}", theme.fg("toolTitle", &theme.bold("write")));
	match file_content {
		None => {
			text.push_str(&format!(
				"\n\n{}",
				theme.fg("error", "[invalid content arg - expected string]")
			));
		}
		Some(file_content) if !file_content.is_empty() => {
			let lang = raw_path.as_deref().and_then(get_language_from_path);
			let rendered_lines: Vec<String> = match lang {
				Some(lang) => match cache {
					Some(cache) => cache.highlighted_lines.clone(),
					None => {
						let normalized = replace_tabs(&normalize_display_text(&file_content));
						(*highlighter.highlight(&normalized, Some(lang))).clone()
					}
				},
				None => normalize_display_text(&file_content)
					.split('\n')
					.map(str::to_owned)
					.collect(),
			};
			let lines = trim_trailing_empty_lines(&rendered_lines);
			let total_lines = lines.len();
			let max_lines = if options.expanded { total_lines } else { 10 };
			let display_lines = &lines[..max_lines.min(lines.len())];
			let remaining = total_lines.saturating_sub(max_lines);
			text.push_str("\n\n");
			text.push_str(
				&display_lines
					.iter()
					.map(|line| {
						if lang.is_some() {
							line.clone()
						} else {
							theme.fg("toolOutput", &replace_tabs(line))
						}
					})
					.collect::<Vec<_>>()
					.join("\n"),
			);
			if remaining > 0 {
				text.push_str(&format!(
					"{}{} {}",
					theme.fg("muted", &format!("\n... ({remaining} more lines, {total_lines} total,")),
					key_hint("app.tools.expand", "to expand"),
					theme.fg("muted", ")")
				));
			}
		}
		Some(_) => {}
	}
	text
}

fn format_write_result(result: &ToolResult, theme: &Theme, is_error: bool) -> Option<String> {
	if !is_error {
		return None;
	}
	let output = result
		.content
		.iter()
		.filter_map(|block| match block {
			rusty_ai::ContentBlock::Text(text) => Some(text.text.clone()),
			_ => None,
		})
		.collect::<Vec<_>>()
		.join("\n");
	if output.is_empty() {
		return None;
	}
	Some(format!("\n{}", theme.fg("error", &output)))
}

pub fn write_renderers() -> ToolRenderers {
	ToolRenderers {
		render_call: Some(Arc::new(|args, theme, context| {
			let render_args = args.clone();
			let text = context.with_state::<WriteState, _>(|state| {
				let raw_path = {
					let file_path = args_field(&render_args, "file_path");
					let value = if file_path.is_some_and(|value| !value.is_null()) {
						file_path.cloned()
					} else {
						args_field(&render_args, "path").cloned()
					};
					str_value(value.as_ref())
				};
				let file_content = str_value(args_field(&render_args, "content"));
				if file_content.is_some() && !context.args_complete {
					let cache = state.cache.take();
					state.cache = update_write_highlight_cache_incremental(
						cache,
						raw_path.as_deref(),
						file_content.as_deref().unwrap_or(""),
						&mut state.highlighter,
					);
				} else {
					state.cache = None;
				}
				let options = ToolRenderResultOptions {
					expanded: context.expanded,
					is_partial: context.is_partial,
				};
				format_write_call(
					&render_args,
					&options,
					theme,
					state.cache.as_ref(),
					&mut state.highlighter,
					&context.cwd,
				)
			});
			Box::new(Text::with_padding(text, 0, 0)) as Box<dyn Component>
		})),
		render_result: Some(Arc::new(|result, _options, theme, context| {
			let output = format_write_result(result, theme, context.is_error);
			match output {
				Some(output) => Box::new(Text::with_padding(output, 0, 0)) as Box<dyn Component>,
				None => Box::new(Container::new()) as Box<dyn Component>,
			}
		})),
		..ToolRenderers::default()
	}
}
