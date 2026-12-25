//! Golden-frame driver for `rusty-tui`.
//!
//! Reads a scenario JSON describing a deterministic component tree and writes the exact output the
//! Rust renderer produces. Mirrors `parity/ts/frame-dump.ts`; outputs must match byte for byte.
//!
//! Usage: cargo run -p rusty-tui --bin frame-dump -- <scenario.json>

use std::cell::RefCell;
use std::collections::HashMap;
use std::io::Write;
use std::rc::Rc;

use rusty_tui::colors::{Color, TerminalColorMode, TextStyle, parse_color, style_text};
use rusty_tui::components::r#box::Box as BoxComponent;
use rusty_tui::components::cancellable_loader::CancellableLoader;
use rusty_tui::components::editor::{Editor, EditorTheme};
use rusty_tui::components::h_stack::HStack;
use rusty_tui::components::image::{Image, ImageOptions, ImageTheme};
use rusty_tui::components::loader::{Loader, LoaderIndicatorOptions};
use rusty_tui::components::markdown::{Markdown, MarkdownOptions, MarkdownTheme};
use rusty_tui::components::scroll_view::{
	ScrollView, ScrollViewFollow, ScrollViewOptions, ScrollViewOverscroll, ScrollViewScrollToOptions,
	ScrollViewScrollbar,
};
use rusty_tui::components::select_list::{SelectItem, SelectList, SelectListLayoutOptions, SelectListTheme};
use rusty_tui::components::settings_list::{SettingItem, SettingsList, SettingsListOptions, SettingsListTheme};
use rusty_tui::components::spacer::Spacer;
use rusty_tui::components::text::Text;
use rusty_tui::components::truncated_text::TruncatedText;
use rusty_tui::components::v_stack::VStack;
use rusty_tui::latex::render_latex;
use rusty_tui::program_resume::{
	ProgramResumeCommand, ProgramResumeSender, format_program_resume, format_program_resume_clear,
};
use rusty_tui::program_status::{ProgramKind, ProgramState, ProgramStatus, format_program_status};
use rusty_tui::terminal::{Terminal, TerminalEvent};
use rusty_tui::terminal_image::{ImageDimensions, ImageProtocol, TerminalCapabilities, set_capabilities};
use rusty_tui::tui::{
	Component, OverlayAnchor, OverlayHandle, OverlayMargin, OverlayMarginSpec, OverlayOptions, SizeValue, Tui,
	TuiStopOptions,
};
use rusty_tui::tui_alt_screen::{TuiAltScreen, TuiAltScreenOptions};
use rusty_tui::tui_main_screen::TuiMainScreen;
use rusty_tui::wheel_scroll::WheelScrollLines;
use serde::Deserialize;
use serde_json::Value;

#[derive(Deserialize)]
struct Scenario {
	#[serde(default)]
	mode: Option<String>,
	#[serde(default)]
	width: Option<usize>,
	#[serde(default)]
	root: Option<Node>,
	#[serde(default)]
	columns: Option<usize>,
	#[serde(default)]
	rows: Option<usize>,
	#[serde(default)]
	capabilities: Option<CapabilitiesSpec>,
	#[serde(default)]
	options: Option<AltOptionsSpec>,
	#[serde(default)]
	operations: Option<Vec<Operation>>,
}

#[derive(Deserialize)]
#[serde(tag = "op", rename_all = "kebab-case", rename_all_fields = "camelCase")]
enum Operation {
	Add {
		id: String,
		component: Box<Node>,
	},
	Remove {
		id: String,
	},
	SetText {
		id: String,
		text: String,
	},
	ForceRender,
	Resize {
		columns: usize,
		rows: usize,
	},
	Key {
		data: String,
	},
	Stop,
	Write {
		data: String,
	},
	Focus {
		id: String,
	},
	Overlay {
		id: String,
		component: Box<Node>,
		#[serde(default)]
		options: Option<Box<OverlayOptionsSpec>>,
	},
	OverlayHide {
		id: String,
	},
	OverlaySetHidden {
		id: String,
		hidden: bool,
	},
	OverlayFocus {
		id: String,
	},
	OverlayUnfocus {
		id: String,
	},
	SetLayoutRoot {
		#[serde(default)]
		component: Option<Box<Node>>,
	},
}

#[derive(Deserialize, Default, Clone)]
#[serde(rename_all = "camelCase")]
struct CapabilitiesSpec {
	#[serde(default)]
	images: Option<Value>,
	#[serde(default)]
	true_color: Option<bool>,
	#[serde(default)]
	hyperlinks: Option<bool>,
}

#[derive(Deserialize, Default, Clone)]
#[serde(rename_all = "camelCase")]
struct AltOptionsSpec {
	#[serde(default)]
	wheel_scroll_lines: Option<Value>,
	#[serde(default)]
	mouse: Option<bool>,
	#[serde(default)]
	copy_on_select: Option<bool>,
	#[serde(default)]
	scroll_to_end_indicator: Option<String>,
	#[serde(default)]
	scroll_to_end_indicator_style: Option<Style>,
	#[serde(default)]
	search_match_style: Option<Style>,
	#[serde(default)]
	search_current_match_style: Option<Style>,
}

#[derive(Deserialize, Default, Clone)]
#[serde(rename_all = "camelCase")]
struct OverlayOptionsSpec {
	#[serde(default)]
	width: Option<Value>,
	#[serde(default)]
	min_width: Option<usize>,
	#[serde(default)]
	max_height: Option<Value>,
	#[serde(default)]
	anchor: Option<String>,
	#[serde(default)]
	offset_x: Option<i64>,
	#[serde(default)]
	offset_y: Option<i64>,
	#[serde(default)]
	row: Option<Value>,
	#[serde(default)]
	col: Option<Value>,
	#[serde(default)]
	margin: Option<Value>,
	#[serde(default)]
	non_capturing: Option<bool>,
}

#[derive(Deserialize, Default, Clone)]
#[serde(rename_all = "camelCase")]
struct SelectListThemeSpec {
	#[serde(default)]
	selected_prefix: Option<Style>,
	#[serde(default)]
	selected_text: Option<Style>,
	#[serde(default)]
	description: Option<Style>,
	#[serde(default)]
	scroll_info: Option<Style>,
	#[serde(default)]
	no_match: Option<Style>,
}

#[derive(Deserialize, Default, Clone)]
#[serde(rename_all = "camelCase")]
struct SettingsListThemeSpec {
	#[serde(default)]
	label: Option<Style>,
	#[serde(default)]
	value: Option<Style>,
	#[serde(default)]
	description: Option<Style>,
	#[serde(default)]
	cursor: Option<String>,
	#[serde(default)]
	hint: Option<Style>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct SelectItemSpec {
	value: String,
	label: String,
	#[serde(default)]
	description: Option<String>,
}

#[derive(Deserialize, Default)]
#[serde(rename_all = "camelCase")]
struct SelectListLayoutSpec {
	#[serde(default)]
	min_primary_column_width: Option<usize>,
	#[serde(default)]
	max_primary_column_width: Option<usize>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct SettingItemSpec {
	id: String,
	label: String,
	#[serde(default)]
	description: Option<String>,
	current_value: String,
	#[serde(default)]
	values: Option<Vec<String>>,
}

#[derive(Deserialize, Default)]
#[serde(rename_all = "camelCase")]
struct LoaderIndicatorSpec {
	#[serde(default)]
	frames: Option<Vec<String>>,
	#[serde(default)]
	interval_ms: Option<u64>,
}

#[derive(Deserialize, Default)]
#[serde(rename_all = "camelCase")]
struct ScrollViewOptionsSpec {
	#[serde(default)]
	follow: Option<String>,
	#[serde(default)]
	primary: Option<bool>,
	#[serde(default)]
	overscroll: Option<String>,
	#[serde(default)]
	scrollbar: Option<String>,
	#[serde(default)]
	scrollbar_track_style: Option<Style>,
	#[serde(default)]
	scrollbar_thumb_style: Option<Style>,
	#[serde(default)]
	scrollbar_hide_delay_ms: Option<u64>,
}

#[derive(Deserialize, Default)]
#[serde(rename_all = "camelCase")]
struct DimensionsSpec {
	width_px: u32,
	height_px: u32,
}

#[derive(Deserialize)]
#[serde(rename_all = "lowercase")]
enum ProgramStateSpec {
	Idle,
	Working,
	Blocked,
	Done,
	Error,
	Clear,
}

#[derive(Deserialize)]
#[serde(rename_all = "lowercase")]
enum ProgramKindSpec {
	Permission,
	Question,
	Auth,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct ProgramResumeSenderSpec {
	token: String,
	pid: i64,
	time: i64,
}

#[derive(Deserialize)]
#[serde(tag = "type", rename_all = "kebab-case", rename_all_fields = "camelCase")]
enum Node {
	Text {
		text: String,
		#[serde(default)]
		padding_x: Option<usize>,
		#[serde(default)]
		padding_y: Option<usize>,
		#[serde(default)]
		style: Option<Style>,
	},
	TruncatedText {
		text: String,
		#[serde(default)]
		padding_x: Option<usize>,
		#[serde(default)]
		padding_y: Option<usize>,
	},
	Spacer {
		#[serde(default)]
		lines: Option<f64>,
	},
	Box {
		#[serde(default)]
		padding_x: Option<usize>,
		#[serde(default)]
		padding_y: Option<usize>,
		children: Vec<Node>,
	},
	VStack {
		#[serde(default)]
		gap: Option<usize>,
		children: Vec<Node>,
	},
	HStack {
		#[serde(default)]
		gap: Option<usize>,
		children: Vec<Node>,
	},
	Markdown {
		text: String,
	},
	Latex {
		text: String,
	},
	Editor {
		#[serde(default)]
		text: Option<String>,
		#[serde(default)]
		keys: Option<Vec<String>>,
		#[serde(default)]
		padding_x: Option<usize>,
		#[serde(default)]
		terminal_rows: Option<usize>,
		#[serde(default)]
		autocomplete_max_visible: Option<usize>,
		#[serde(default)]
		focused: Option<bool>,
		#[serde(default)]
		border_color: Option<Style>,
		#[serde(default)]
		select_list_theme: Option<SelectListThemeSpec>,
	},
	SelectList {
		items: Vec<SelectItemSpec>,
		#[serde(default)]
		max_visible: Option<usize>,
		#[serde(default)]
		selected_index: Option<usize>,
		#[serde(default)]
		filter: Option<String>,
		#[serde(default)]
		layout: Option<SelectListLayoutSpec>,
		#[serde(default)]
		theme: Option<SelectListThemeSpec>,
	},
	SettingsList {
		items: Vec<SettingItemSpec>,
		#[serde(default)]
		max_visible: Option<usize>,
		#[serde(default)]
		enable_search: Option<bool>,
		#[serde(default)]
		selected: Option<String>,
		#[serde(default)]
		keys: Option<Vec<String>>,
		#[serde(default)]
		theme: Option<SettingsListThemeSpec>,
	},
	Loader {
		#[serde(default)]
		message: Option<String>,
		#[serde(default)]
		indicator: Option<LoaderIndicatorSpec>,
		#[serde(default)]
		spinner_style: Option<Style>,
		#[serde(default)]
		message_style: Option<Style>,
	},
	CancellableLoader {
		#[serde(default)]
		message: Option<String>,
		#[serde(default)]
		indicator: Option<LoaderIndicatorSpec>,
		#[serde(default)]
		spinner_style: Option<Style>,
		#[serde(default)]
		message_style: Option<Style>,
	},
	ScrollView {
		child: Box<Node>,
		#[serde(default)]
		options: Option<ScrollViewOptionsSpec>,
		#[serde(default)]
		scroll_top: Option<i64>,
	},
	Image {
		data: String,
		#[serde(default)]
		mime_type: Option<String>,
		#[serde(default)]
		filename: Option<String>,
		#[serde(default)]
		max_width_cells: Option<u32>,
		#[serde(default)]
		max_height_cells: Option<u32>,
		#[serde(default)]
		image_id: Option<u32>,
		#[serde(default)]
		dimensions: Option<DimensionsSpec>,
		#[serde(default)]
		fallback_style: Option<Style>,
	},
	ProgramStatus {
		state: ProgramStateSpec,
		#[serde(default)]
		app: Option<String>,
		#[serde(default)]
		kind: Option<ProgramKindSpec>,
		#[serde(default)]
		message: Option<String>,
	},
	ProgramResume {
		argv: Vec<String>,
		#[serde(default)]
		cwd: Option<String>,
		sender: ProgramResumeSenderSpec,
		#[serde(default)]
		clear: Option<bool>,
	},
}

#[derive(Deserialize, Default, Clone)]
#[serde(rename_all = "camelCase")]
struct Style {
	#[serde(default)]
	fg: Option<Value>,
	#[serde(default)]
	bg: Option<Value>,
	#[serde(default)]
	bold: bool,
	#[serde(default)]
	dim: bool,
	#[serde(default)]
	italic: bool,
	#[serde(default)]
	underline: bool,
	#[serde(default)]
	strikethrough: bool,
	#[serde(default)]
	inverse: bool,
}

fn color_from_value(value: &Value) -> Color {
	match value {
		Value::Number(n) => Color::Indexed(n.as_u64().unwrap_or(0) as u8),
		Value::String(s) => parse_color(s).expect("invalid color in scenario"),
		_ => panic!("unsupported color value in scenario"),
	}
}

fn apply_style(text: &str, style: &Option<Style>) -> String {
	let style = match style {
		Some(style) => style,
		None => return text.to_string(),
	};
	let text_style = TextStyle {
		fg: style.fg.as_ref().map(color_from_value),
		bg: style.bg.as_ref().map(color_from_value),
		bold: style.bold,
		dim: style.dim,
		italic: style.italic,
		underline: style.underline,
		strikethrough: style.strikethrough,
		inverse: style.inverse,
	};
	style_text(text, &text_style, TerminalColorMode::Truecolor)
}

type BoolStyleFn = Rc<dyn Fn(&str, bool) -> String>;

fn styled_box(style: &Option<Style>) -> Box<dyn Fn(&str) -> String> {
	let style = style.clone();
	Box::new(move |text: &str| apply_style(text, &style))
}

fn styled_rc(style: &Option<Style>) -> Rc<dyn Fn(&str) -> String> {
	let style = style.clone();
	Rc::new(move |text: &str| apply_style(text, &style))
}

fn select_list_theme(spec: &Option<SelectListThemeSpec>) -> SelectListTheme {
	let spec = spec.clone().unwrap_or_default();
	SelectListTheme {
		selected_prefix: styled_rc(&spec.selected_prefix),
		selected_text: styled_rc(&spec.selected_text),
		description: styled_rc(&spec.description),
		scroll_info: styled_rc(&spec.scroll_info),
		no_match: styled_rc(&spec.no_match),
	}
}

fn settings_list_theme(spec: &Option<SettingsListThemeSpec>) -> SettingsListTheme {
	let spec = spec.clone().unwrap_or_default();
	let label_style = spec.label.clone();
	let label: BoolStyleFn = Rc::new(move |text, _selected| apply_style(text, &label_style));
	let value_style = spec.value.clone();
	let value: BoolStyleFn = Rc::new(move |text, _selected| apply_style(text, &value_style));
	SettingsListTheme {
		label,
		value,
		description: styled_rc(&spec.description),
		cursor: spec.cursor.unwrap_or_else(|| "> ".to_string()),
		hint: styled_rc(&spec.hint),
	}
}

struct LinesComponent(Vec<String>);

impl Component for LinesComponent {
	fn render(&mut self, _width: usize) -> Vec<String> {
		self.0.clone()
	}
	fn invalidate(&mut self) {}
}

fn loader_indicator(indicator: &Option<LoaderIndicatorSpec>) -> Option<LoaderIndicatorOptions> {
	indicator.as_ref().map(|indicator| LoaderIndicatorOptions {
		frames: indicator.frames.clone(),
		interval_ms: indicator.interval_ms,
	})
}

fn build_loader(
	message: &Option<String>,
	indicator: &Option<LoaderIndicatorSpec>,
	spinner_style: &Option<Style>,
	message_style: &Option<Style>,
	cancellable: bool,
) -> Box<dyn Component> {
	let message = message.clone().unwrap_or_else(|| "Loading...".to_string());
	if cancellable {
		Box::new(CancellableLoader::new(
			None,
			styled_box(spinner_style),
			styled_box(message_style),
			&message,
			loader_indicator(indicator),
		))
	} else {
		Box::new(Loader::new(
			None,
			styled_box(spinner_style),
			styled_box(message_style),
			&message,
			loader_indicator(indicator),
		))
	}
}

fn build(node: &Node) -> Box<dyn Component> {
	match node {
		Node::Text {
			text,
			padding_x,
			padding_y,
			style,
		} => Box::new(Text::with_padding(
			apply_style(text, style),
			padding_x.unwrap_or(0),
			padding_y.unwrap_or(0),
		)),
		Node::TruncatedText {
			text,
			padding_x,
			padding_y,
		} => Box::new(TruncatedText::with_padding(
			text.clone(),
			padding_x.unwrap_or(0),
			padding_y.unwrap_or(0),
		)),
		Node::Spacer { lines } => Box::new(Spacer::new(lines.unwrap_or(1.0))),
		Node::Box {
			padding_x,
			padding_y,
			children,
		} => {
			let mut boxed = BoxComponent::new(padding_x.unwrap_or(1), padding_y.unwrap_or(0));
			for child in children {
				boxed.add_child(build(child));
			}
			Box::new(boxed)
		}
		Node::VStack { gap, children } => {
			let mut stack = VStack::with_gap(gap.unwrap_or(0));
			for child in children {
				stack.add_child(build(child));
			}
			Box::new(stack)
		}
		Node::HStack { gap, children } => {
			let mut stack = HStack::with_gap(gap.unwrap_or(0));
			for child in children {
				stack.add_child(build(child));
			}
			Box::new(stack)
		}
		Node::Markdown { text } => Box::new(
			Markdown::new(text.clone(), 0, 0, MarkdownTheme::default()).with_options(MarkdownOptions {
				hyperlinks: None,
				preserve_ordered_list_markers: false,
				..Default::default()
			}),
		),
		Node::Latex { text } => {
			let lines = match render_latex(text) {
				Some(rendered) => rendered.split('\n').map(str::to_string).collect(),
				None => Vec::new(),
			};
			Box::new(LinesComponent(lines))
		}
		Node::Editor {
			text,
			keys,
			padding_x,
			terminal_rows,
			autocomplete_max_visible,
			focused,
			border_color,
			select_list_theme: theme,
		} => {
			let mut editor = Editor::new();
			editor.set_padding_x(padding_x.unwrap_or(0));
			if let Some(max_visible) = autocomplete_max_visible {
				editor.set_autocomplete_max_visible(*max_visible);
			}
			editor.set_terminal_rows(terminal_rows.unwrap_or(24));
			editor.set_editor_theme(EditorTheme {
				border_color: styled_rc(border_color),
				select_list: select_list_theme(theme),
			});
			if let Some(text) = text {
				editor.set_text(text);
			}
			if let Some(keys) = keys {
				for key in keys {
					editor.handle_input(key);
				}
			}
			editor.focused = focused.unwrap_or(false);
			Box::new(editor)
		}
		Node::SelectList {
			items,
			max_visible,
			selected_index,
			filter,
			layout,
			theme,
		} => {
			let items: Vec<SelectItem> = items
				.iter()
				.map(|item| match &item.description {
					Some(description) => {
						SelectItem::with_description(item.value.clone(), item.label.clone(), description.clone())
					}
					None => SelectItem::new(item.value.clone(), item.label.clone()),
				})
				.collect();
			let mut list = SelectList::new(
				items,
				max_visible.unwrap_or(5),
				select_list_theme(theme),
				SelectListLayoutOptions {
					min_primary_column_width: layout.as_ref().and_then(|layout| layout.min_primary_column_width),
					max_primary_column_width: layout.as_ref().and_then(|layout| layout.max_primary_column_width),
					truncate_primary: None,
				},
			);
			if let Some(filter) = filter {
				list.set_filter(filter);
			}
			if let Some(index) = selected_index {
				list.set_selected_index(*index);
			}
			Box::new(list)
		}
		Node::SettingsList {
			items,
			max_visible,
			enable_search,
			selected,
			keys,
			theme,
		} => {
			let items: Vec<SettingItem> = items
				.iter()
				.map(|item| {
					let mut setting = SettingItem::new(item.id.clone(), item.label.clone(), item.current_value.clone());
					setting.description = item.description.clone();
					setting.values = item.values.clone();
					setting
				})
				.collect();
			let mut list = SettingsList::new(
				items,
				max_visible.unwrap_or(5),
				settings_list_theme(theme),
				Box::new(|_, _| {}),
				Box::new(|| {}),
				SettingsListOptions {
					enable_search: *enable_search,
				},
			);
			if let Some(selected) = selected {
				list.select_item(selected);
			}
			if let Some(keys) = keys {
				for key in keys {
					list.handle_input(key);
				}
			}
			Box::new(list)
		}
		Node::Loader {
			message,
			indicator,
			spinner_style,
			message_style,
		} => build_loader(message, indicator, spinner_style, message_style, false),
		Node::CancellableLoader {
			message,
			indicator,
			spinner_style,
			message_style,
		} => build_loader(message, indicator, spinner_style, message_style, true),
		Node::ScrollView {
			child,
			options,
			scroll_top,
		} => {
			let mut scroll_options = ScrollViewOptions::default();
			if let Some(spec) = options {
				scroll_options.follow = match spec.follow.as_deref() {
					Some("end") => ScrollViewFollow::End,
					_ => ScrollViewFollow::None,
				};
				if let Some(primary) = spec.primary {
					scroll_options.primary = primary;
				}
				scroll_options.overscroll = match spec.overscroll.as_deref() {
					Some("contain") => ScrollViewOverscroll::Contain,
					_ => ScrollViewOverscroll::Chain,
				};
				scroll_options.scrollbar = match spec.scrollbar.as_deref() {
					Some("auto") => ScrollViewScrollbar::Auto,
					Some("always") => ScrollViewScrollbar::Always,
					_ => ScrollViewScrollbar::Hidden,
				};
				if spec.scrollbar_track_style.is_some() {
					scroll_options.scrollbar_track_style = Some(styled_box(&spec.scrollbar_track_style));
				}
				if spec.scrollbar_thumb_style.is_some() {
					scroll_options.scrollbar_thumb_style = Some(styled_box(&spec.scrollbar_thumb_style));
				}
				scroll_options.scrollbar_hide_delay_ms = spec.scrollbar_hide_delay_ms;
			}
			let mut view = ScrollView::new(build(child), scroll_options);
			if let Some(scroll_top) = scroll_top {
				view.scroll_to(*scroll_top, ScrollViewScrollToOptions::default());
			}
			Box::new(view)
		}
		Node::Image {
			data,
			mime_type,
			filename,
			max_width_cells,
			max_height_cells,
			image_id,
			dimensions,
			fallback_style,
		} => {
			let options = ImageOptions {
				max_width_cells: *max_width_cells,
				max_height_cells: *max_height_cells,
				filename: filename.clone(),
				image_id: *image_id,
			};
			let dimensions = dimensions.as_ref().map(|dimensions| ImageDimensions {
				width_px: dimensions.width_px,
				height_px: dimensions.height_px,
			});
			Box::new(Image::new(
				data.clone(),
				mime_type.clone().unwrap_or_else(|| "image/png".to_string()),
				ImageTheme {
					fallback_color: styled_box(fallback_style),
				},
				options,
				dimensions,
			))
		}
		Node::ProgramStatus {
			state,
			app,
			kind,
			message,
		} => {
			let state = match state {
				ProgramStateSpec::Idle => ProgramState::Idle,
				ProgramStateSpec::Working => ProgramState::Working,
				ProgramStateSpec::Blocked => ProgramState::Blocked,
				ProgramStateSpec::Done => ProgramState::Done,
				ProgramStateSpec::Error => ProgramState::Error,
				ProgramStateSpec::Clear => ProgramState::Clear,
			};
			let kind = kind.as_ref().map(|kind| match kind {
				ProgramKindSpec::Permission => ProgramKind::Permission,
				ProgramKindSpec::Question => ProgramKind::Question,
				ProgramKindSpec::Auth => ProgramKind::Auth,
			});
			let status = ProgramStatus {
				state,
				app: app.clone(),
				kind,
				message: message.clone(),
			};
			Box::new(LinesComponent(vec![format_program_status(&status)]))
		}
		Node::ProgramResume {
			argv,
			cwd,
			sender,
			clear,
		} => {
			let sender = ProgramResumeSender {
				token: sender.token.clone(),
				pid: sender.pid,
				time: sender.time,
			};
			let sequence = if clear.unwrap_or(false) {
				Some(format_program_resume_clear(&sender))
			} else {
				format_program_resume(
					&ProgramResumeCommand {
						argv: argv.clone(),
						cwd: cwd.clone(),
					},
					&sender,
				)
			};
			Box::new(LinesComponent(sequence.into_iter().collect()))
		}
	}
}

fn apply_capabilities(spec: &Option<CapabilitiesSpec>) {
	let Some(spec) = spec else {
		return;
	};
	let images = match spec.images.as_ref().and_then(Value::as_str) {
		Some("kitty") => ImageProtocol::Kitty,
		Some("iterm2") => ImageProtocol::Iterm2,
		_ => ImageProtocol::None,
	};
	set_capabilities(TerminalCapabilities {
		images,
		true_color: spec.true_color.unwrap_or(false),
		hyperlinks: spec.hyperlinks.unwrap_or(false),
	});
}

fn build_alt_options(spec: &Option<AltOptionsSpec>) -> TuiAltScreenOptions {
	let mut options = TuiAltScreenOptions::default();
	let Some(spec) = spec else {
		return options;
	};
	if let Some(value) = &spec.wheel_scroll_lines {
		options.wheel_scroll_lines = Some(match value {
			Value::Number(number) => WheelScrollLines::Fixed(number.as_f64().unwrap_or(1.0)),
			Value::String(text) if text == "auto" => WheelScrollLines::Auto,
			Value::String(text) => WheelScrollLines::Fixed(text.parse().unwrap_or(1.0)),
			_ => WheelScrollLines::Fixed(1.0),
		});
	}
	options.mouse = spec.mouse;
	options.copy_on_select = spec.copy_on_select;
	if let Some(label) = &spec.scroll_to_end_indicator {
		let label = label.clone();
		let style = spec.scroll_to_end_indicator_style.clone();
		options.scroll_to_end_indicator = Some(Box::new(move || apply_style(&label, &style)));
	}
	if spec.search_match_style.is_some() {
		options.search_match_style = Some(styled_box(&spec.search_match_style));
	}
	if spec.search_current_match_style.is_some() {
		options.search_current_match_style = Some(styled_box(&spec.search_current_match_style));
	}
	options
}

fn parse_size(value: &Value) -> Option<SizeValue> {
	match value {
		Value::Number(number) => number.as_i64().map(SizeValue::Number),
		Value::String(text) => text
			.strip_suffix('%')
			.and_then(|percent| percent.parse::<f64>().ok())
			.map(SizeValue::Percent),
		_ => None,
	}
}

fn parse_anchor(value: &str) -> Option<OverlayAnchor> {
	match value {
		"center" => Some(OverlayAnchor::Center),
		"top-left" => Some(OverlayAnchor::TopLeft),
		"top-right" => Some(OverlayAnchor::TopRight),
		"bottom-left" => Some(OverlayAnchor::BottomLeft),
		"bottom-right" => Some(OverlayAnchor::BottomRight),
		"top-center" => Some(OverlayAnchor::TopCenter),
		"bottom-center" => Some(OverlayAnchor::BottomCenter),
		"left-center" => Some(OverlayAnchor::LeftCenter),
		"right-center" => Some(OverlayAnchor::RightCenter),
		_ => None,
	}
}

fn parse_margin(value: &Value) -> OverlayMarginSpec {
	match value {
		Value::Number(number) => OverlayMarginSpec::Number(number.as_i64().unwrap_or(0)),
		Value::Object(map) => {
			let edge = |key: &str| map.get(key).and_then(Value::as_i64).unwrap_or(0);
			OverlayMarginSpec::Edges(OverlayMargin {
				top: edge("top"),
				right: edge("right"),
				bottom: edge("bottom"),
				left: edge("left"),
			})
		}
		_ => OverlayMarginSpec::None,
	}
}

fn build_overlay_options(spec: Option<&OverlayOptionsSpec>) -> Option<OverlayOptions> {
	let spec = spec?;
	let mut options = OverlayOptions {
		width: spec.width.as_ref().and_then(parse_size),
		min_width: spec.min_width,
		max_height: spec.max_height.as_ref().and_then(parse_size),
		anchor: spec.anchor.as_deref().and_then(parse_anchor),
		offset_x: spec.offset_x,
		offset_y: spec.offset_y,
		row: spec.row.as_ref().and_then(parse_size),
		col: spec.col.as_ref().and_then(parse_size),
		margin: spec.margin.as_ref().map(parse_margin),
		visible: None,
		non_capturing: spec.non_capturing,
	};
	// Keep all fields explicit so future option additions do not silently drop scenario input.
	options.non_capturing = spec.non_capturing;
	Some(options)
}

struct RecordingState {
	output: String,
	columns: usize,
	rows: usize,
	on_input: Option<Box<dyn FnMut(String)>>,
	on_resize: Option<Box<dyn Fn()>>,
}

struct RecordingTerminal {
	state: Rc<RefCell<RecordingState>>,
}

impl Terminal for RecordingTerminal {
	fn start(&mut self, on_input: Box<dyn FnMut(String)>, on_resize: Box<dyn Fn()>) {
		let mut state = self.state.borrow_mut();
		state.on_input = Some(on_input);
		state.on_resize = Some(on_resize);
	}
	fn stop(&mut self) {}
	fn restore_on_exit(&mut self, _before: &str, _after: &str) {}
	fn drain_input(&mut self) {}
	fn take_events(&mut self) -> Vec<TerminalEvent> {
		Vec::new()
	}
	fn write(&mut self, data: &str) {
		self.state.borrow_mut().output.push_str(data);
	}
	fn columns(&self) -> usize {
		self.state.borrow().columns
	}
	fn rows(&self) -> usize {
		self.state.borrow().rows
	}
	fn kitty_protocol_active(&self) -> bool {
		false
	}
	fn move_by(&mut self, _lines: i32) {}
	fn hide_cursor(&mut self) {}
	fn show_cursor(&mut self) {}
	fn clear_line(&mut self) {}
	fn clear_from_cursor(&mut self) {}
	fn clear_screen(&mut self) {}
	fn set_title(&mut self, _title: &str) {}
	fn set_progress(&mut self, _active: bool) {}
	fn set_program_status(&mut self, _status: ProgramStatus) {}
}

fn component_addr(component: &dyn Component) -> usize {
	let ptr: *const dyn Component = component;
	ptr as *const () as usize
}

fn run_terminal(scenario: Scenario) {
	let is_alt = scenario.mode.as_deref() == Some("alt");
	apply_capabilities(&scenario.capabilities);
	let columns = scenario.columns.unwrap_or(80);
	let rows = scenario.rows.unwrap_or(24);
	let state = Rc::new(RefCell::new(RecordingState {
		output: String::new(),
		columns,
		rows,
		on_input: None,
		on_resize: None,
	}));
	let terminal = RecordingTerminal { state: state.clone() };
	let mut tui: Box<dyn Tui> = if is_alt {
		Box::new(TuiAltScreen::with_options(
			Box::new(terminal),
			None,
			None,
			build_alt_options(&scenario.options),
		))
	} else {
		Box::new(TuiMainScreen::new(Box::new(terminal)))
	};
	let mut components: HashMap<String, usize> = HashMap::new();
	let mut overlays: HashMap<String, OverlayHandle> = HashMap::new();
	tui.start();
	for operation in scenario.operations.unwrap_or_default() {
		match operation {
			Operation::Add { id, component } => {
				let built = build(component.as_ref());
				let addr = component_addr(built.as_ref());
				components.insert(id, addr);
				tui.add_child(built);
			}
			Operation::Remove { id } => {
				if let Some(addr) = components.remove(&id) {
					tui.remove_child_by_id(addr);
				}
			}
			Operation::SetText { id, text } => {
				if let Some(&addr) = components.get(&id) {
					let mut visitor = |component: &mut dyn Component| component.set_text_content(&text);
					tui.with_child_mut(addr, &mut visitor);
				}
			}
			Operation::Focus { id } => {
				if let Some(&addr) = components.get(&id) {
					tui.set_focus_component_id(Some(addr));
				}
			}
			Operation::SetLayoutRoot { component } => {
				tui.set_layout_root(component.as_deref().map(build));
			}
			Operation::Overlay { id, component, options } => {
				let handle = tui.show_overlay(build(component.as_ref()), build_overlay_options(options.as_deref()));
				overlays.insert(id, handle);
			}
			Operation::OverlayHide { id } => {
				if let Some(handle) = overlays.remove(&id) {
					handle.hide();
				}
			}
			Operation::OverlaySetHidden { id, hidden } => {
				if let Some(handle) = overlays.get(&id) {
					handle.set_hidden(hidden);
				}
			}
			Operation::OverlayFocus { id } => {
				if let Some(handle) = overlays.get(&id) {
					handle.focus();
				}
			}
			Operation::OverlayUnfocus { id } => {
				if let Some(handle) = overlays.get(&id) {
					handle.unfocus();
				}
			}
			Operation::ForceRender => {
				tui.request_render(true);
			}
			Operation::Resize { columns, rows } => {
				{
					let mut s = state.borrow_mut();
					s.columns = columns;
					s.rows = rows;
				}
				let callback = state.borrow_mut().on_resize.take();
				if let Some(callback) = callback {
					callback();
					state.borrow_mut().on_resize = Some(callback);
				}
				if is_alt {
					tui.request_render(false);
				}
			}
			Operation::Key { data } => {
				let callback = state.borrow_mut().on_input.take();
				if let Some(mut callback) = callback {
					callback(data);
					state.borrow_mut().on_input = Some(callback);
				}
			}
			Operation::Stop => {
				tui.stop_with_options(TuiStopOptions::default());
			}
			Operation::Write { data } => {
				state.borrow_mut().output.push_str(&data);
			}
		}
	}
	tui.stop();
	let output = state.borrow().output.clone();
	let mut stdout = std::io::stdout();
	stdout.write_all(output.as_bytes()).unwrap();
}

fn main() {
	let args: Vec<String> = std::env::args().collect();
	let scenario_path = match args.get(1) {
		Some(path) => path,
		None => {
			eprintln!("usage: frame-dump <scenario.json>");
			std::process::exit(2);
		}
	};
	let text = std::fs::read_to_string(scenario_path).expect("read scenario");
	let scenario: Scenario = serde_json::from_str(&text).expect("parse scenario");
	if matches!(scenario.mode.as_deref(), Some("terminal") | Some("alt")) {
		run_terminal(scenario);
		return;
	}
	apply_capabilities(&scenario.capabilities);
	let width = scenario.width.expect("missing field `width`");
	let root = scenario.root.expect("missing field `root`");
	let mut root = build(&root);
	let lines = root.render(width);
	let mut stdout = std::io::stdout();
	stdout.write_all(lines.join("\n").as_bytes()).unwrap();
	stdout.write_all(b"\n").unwrap();
}
