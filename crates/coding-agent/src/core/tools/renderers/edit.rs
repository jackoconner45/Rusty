//! Port of `packages/coding-agent/src/core/tools/renderers/edit.ts`.

use std::sync::Arc;

use rusty_tui::components::Box as TuiBox;
use rusty_tui::components::spacer::Spacer;
use rusty_tui::components::text::Text;
use rusty_tui::tui::{Component, Container};
use serde_json::Value;

use crate::core::tools::edit_diff::{Edit, access_error_text, compute_edits_diff};
use crate::core::tools::render_utils::{args_field, detail_f64, detail_str, render_tool_path, str_value};
use crate::core::tools::renderers::types::ToolRenderers;
use crate::core::tools::tool::ToolResult;
use crate::modes::interactive::components::diff::{RenderDiffOptions, render_diff};
use crate::modes::interactive::theme::theme::Theme;

#[derive(Clone, PartialEq)]
enum EditPreview {
	Diff {
		diff: String,
		first_changed_line: Option<i64>,
	},
	Error(String),
}

impl EditPreview {
	fn diff(&self) -> Option<&str> {
		match self {
			EditPreview::Diff { diff, .. } => Some(diff),
			EditPreview::Error(_) => None,
		}
	}
	fn error(&self) -> Option<&str> {
		match self {
			EditPreview::Error(error) => Some(error),
			EditPreview::Diff { .. } => None,
		}
	}
}

#[derive(Default)]
struct EditState {
	preview: Option<EditPreview>,
	preview_args_key: Option<String>,
	settled_error: bool,
}

fn arg_raw_path(args: &Value) -> Option<String> {
	let file_path = args_field(args, "file_path");
	let value = if file_path.is_some_and(|value| !value.is_null()) {
		file_path.cloned()
	} else {
		args_field(args, "path").cloned()
	};
	str_value(value.as_ref())
}

fn format_edit_call(args: &Value, theme: &Theme, cwd: &str) -> String {
	let path_display = render_tool_path(arg_raw_path(args).as_deref(), theme, cwd, None);
	format!("{} {path_display}", theme.fg("toolTitle", &theme.bold("edit")))
}

fn get_renderable_preview_input(args: &Value) -> Option<(String, Vec<Edit>)> {
	let path = match args_field(args, "path") {
		Some(Value::String(path)) => path.clone(),
		_ => match args_field(args, "file_path") {
			Some(Value::String(path)) => path.clone(),
			_ => return None,
		},
	};
	if let Some(Value::Array(edits)) = args_field(args, "edits")
		&& !edits.is_empty()
		&& edits.iter().all(|edit| {
			edit.get("oldText").is_some_and(Value::is_string) && edit.get("newText").is_some_and(Value::is_string)
		}) {
		let parsed = edits
			.iter()
			.map(|edit| Edit {
				old_text: edit["oldText"].as_str().unwrap_or_default().to_owned(),
				new_text: edit["newText"].as_str().unwrap_or_default().to_owned(),
			})
			.collect();
		return Some((path, parsed));
	}
	if let (Some(Value::String(old_text)), Some(Value::String(new_text))) =
		(args_field(args, "oldText"), args_field(args, "newText"))
	{
		return Some((
			path,
			vec![Edit {
				old_text: old_text.clone(),
				new_text: new_text.clone(),
			}],
		));
	}
	None
}

fn preview_input_args_key(preview_input: &Option<(String, Vec<Edit>)>) -> Option<String> {
	let (path, edits) = preview_input.as_ref()?;
	let edits_json: Vec<Value> = edits
		.iter()
		.map(|edit| {
			serde_json::json!({
				"oldText": edit.old_text,
				"newText": edit.new_text,
			})
		})
		.collect();
	Some(
		serde_json::json!({
			"path": path,
			"edits": edits_json,
		})
		.to_string(),
	)
}

fn preview_diff(preview: Option<&EditPreview>) -> Option<&str> {
	preview.and_then(EditPreview::diff)
}

fn preview_error(preview: Option<&EditPreview>) -> Option<&str> {
	preview.and_then(EditPreview::error)
}

fn result_text(result: &ToolResult) -> String {
	result
		.content
		.iter()
		.filter_map(|block| match block {
			rusty_ai::ContentBlock::Text(text) => Some(text.text.clone()),
			_ => None,
		})
		.collect::<Vec<_>>()
		.join("\n")
}

fn format_edit_result(
	args: &Value,
	preview: Option<&EditPreview>,
	result: &ToolResult,
	theme: &Theme,
	is_error: bool,
) -> Option<String> {
	let raw_path = arg_raw_path(args);
	let preview_diff = preview_diff(preview);
	let preview_error = preview_error(preview);
	if is_error {
		let error_text = result_text(result);
		if error_text.is_empty() || Some(error_text.as_str()) == preview_error {
			return None;
		}
		return Some(theme.fg("error", &error_text));
	}
	let result_diff = detail_str(&result.details, "diff");
	if let Some(result_diff) = result_diff
		&& preview_diff != Some(result_diff)
	{
		return Some(render_diff(result_diff, RenderDiffOptions { file_path: raw_path }));
	}
	None
}

fn set_edit_preview(state: &mut EditState, preview: EditPreview, args_key: Option<String>) -> bool {
	let changed = match (&state.preview, &preview) {
		(None, _) => true,
		(Some(EditPreview::Error(current)), EditPreview::Error(next)) => current != next,
		(Some(EditPreview::Error(_)), EditPreview::Diff { .. })
		| (Some(EditPreview::Diff { .. }), EditPreview::Error(_)) => true,
		(
			Some(EditPreview::Diff {
				diff: current_diff,
				first_changed_line: current_line,
			}),
			EditPreview::Diff {
				diff: next_diff,
				first_changed_line: next_line,
			},
		) => current_diff != next_diff || current_line != next_line,
	};
	state.preview = Some(preview);
	state.preview_args_key = args_key;
	changed
}

fn get_edit_header_bg_token(preview: Option<&EditPreview>, settled_error: bool) -> &'static str {
	match preview {
		Some(EditPreview::Error(_)) => "toolErrorBg",
		Some(EditPreview::Diff { .. }) => "toolSuccessBg",
		None => {
			if settled_error {
				"toolErrorBg"
			} else {
				"toolPendingBg"
			}
		}
	}
}

fn build_edit_call_component(
	args: &Value,
	preview: Option<&EditPreview>,
	settled_error: bool,
	theme: &Theme,
	cwd: &str,
	output_pad: f64,
) -> TuiBox {
	let bg_token = get_edit_header_bg_token(preview, settled_error);
	let padding_x = output_pad.max(0.0) as usize;
	let mut component = TuiBox::with_bg(
		padding_x,
		1,
		Box::new(move |text| crate::modes::interactive::theme::theme::theme().bg(bg_token, text)),
	);
	component.add_child(Box::new(Text::with_padding(format_edit_call(args, theme, cwd), 0, 0)));
	if let Some(preview) = preview {
		component.add_child(Box::new(Spacer::new(1.0)));
		let body = match preview {
			EditPreview::Error(error) => theme.fg("error", error),
			EditPreview::Diff { diff, .. } => render_diff(diff, RenderDiffOptions::default()),
		};
		component.add_child(Box::new(Text::with_padding(body, 0, 0)));
	}
	component
}

pub fn edit_renderers() -> ToolRenderers {
	ToolRenderers {
		render_call: Some(Arc::new(|args, theme, context| {
			let args = args.clone();
			let preview_input = get_renderable_preview_input(&args);
			let args_key = preview_input_args_key(&preview_input);
			let cwd = context.cwd.clone();
			let output_pad = context.output_pad;
			let preview = context.with_state::<EditState, _>(|state| {
				if state.preview_args_key != args_key {
					state.preview = None;
					state.preview_args_key = args_key.clone();
					state.settled_error = false;
				}
				if context.args_complete
					&& let Some((path, edits)) = &preview_input
					&& state.preview.is_none()
				{
					let preview = match compute_edits_diff(path, edits, &cwd) {
						Ok(diff) => EditPreview::Diff {
							diff: diff.diff,
							first_changed_line: diff.first_changed_line.map(|line| line as i64),
						},
						Err(error) => EditPreview::Error(access_error_text(&error)),
					};
					set_edit_preview(state, preview, args_key.clone());
				}
				state.preview.clone()
			});
			let settled_error = context.with_state::<EditState, bool>(|state| state.settled_error);
			Box::new(build_edit_call_component(
				&args,
				preview.as_ref(),
				settled_error,
				theme,
				&cwd,
				output_pad,
			)) as Box<dyn Component>
		})),
		render_result: Some(Arc::new(|result, _options, theme, context| {
			let args = context.args.clone();
			let preview_input = get_renderable_preview_input(&args);
			let args_key = preview_input_args_key(&preview_input);
			let result_diff = if !context.is_error {
				detail_str(&result.details, "diff").map(str::to_owned)
			} else {
				None
			};
			let first_line = detail_f64(&result.details, "firstChangedLine").map(|line| line as i64);
			let is_error = context.is_error;
			let output_pad = context.output_pad;
			let output = context.with_state::<EditState, _>(|state| {
				if let Some(diff) = result_diff {
					set_edit_preview(
						state,
						EditPreview::Diff {
							diff,
							first_changed_line: first_line,
						},
						args_key,
					);
				}
				if state.settled_error != is_error {
					state.settled_error = is_error;
				}
				format_edit_result(&args, state.preview.as_ref(), result, theme, is_error)
			});
			let mut component = Container::new();
			if let Some(output) = output {
				component.add_child(Box::new(Spacer::new(1.0)));
				component.add_child(Box::new(Text::with_padding(output, output_pad.max(0.0) as usize, 0)));
			}
			Box::new(component) as Box<dyn Component>
		})),
		..ToolRenderers::default()
	}
}
