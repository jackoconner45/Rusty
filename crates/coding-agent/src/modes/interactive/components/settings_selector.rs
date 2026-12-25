//! Port of `packages/coding-agent/src/modes/interactive/components/settings-selector.ts`.
#![allow(clippy::type_complexity)]

use std::cell::RefCell;
use std::collections::{BTreeMap, HashMap};
use std::rc::Rc;

use rusty_agent::types::QueueMode;
use rusty_ai::model_schema::ModelThinkingLevel;
use rusty_ai::models::get_supported_thinking_levels;
use rusty_ai::types::Model;
use rusty_tui::components::scroll_view::ScrollViewScrollbar;
use rusty_tui::components::select_list::{SelectItem, SelectListLayoutOptions};
use rusty_tui::components::settings_list::{
	SettingItem, SettingsList, SettingsListOptions, SubmenuDone, SubmenuFactory,
};
use rusty_tui::components::text::Text;
use rusty_tui::terminal_image::{ImageProtocol, get_capabilities};
use rusty_tui::tui::Component;
use rusty_tui::wheel_scroll::WheelScrollLines;

use super::dynamic_border::DynamicBorder;
use super::keybinding_hints::key_display_text;
use super::settings_submenu::{
	SelectSubmenu, SteppedSubmenu, SteppedSubmenuOptions, SteppedSubmenuStep, SteppedSubmenuText,
};
use crate::core::http_dispatcher::{HTTP_IDLE_TIMEOUT_CHOICES, format_http_idle_timeout_ms};
use crate::core::settings_manager::{SessionShareDestination, TransportSetting};
use crate::core::settings_schema::{
	CacheWarmingMode, DefaultProjectTrust, FullscreenExitOutput, MermaidRenderingMode, QuietStartup, TuiMode,
};
use crate::modes::interactive::theme::theme::{
	SYSTEM_THEME_NAME, TerminalTheme, get_settings_list_theme, parse_auto_theme_setting, theme,
};

pub type WarningSettings = BTreeMap<String, bool>;
pub type NoticeSettings = BTreeMap<String, bool>;

const WARNING_TOGGLES: &[(&str, &str, &str)] = &[(
	"anthropicExtraUsage",
	"Anthropic extra usage",
	"Warn when Anthropic subscription auth may use paid extra usage",
)];
const NOTICE_TOGGLES: &[(&str, &str, &str)] = &[
	(
		"cacheMisses",
		"Cache misses",
		"Show a notice when a response re-bills a significant part of the prompt cache",
	),
	(
		"cacheWarming",
		"Cache warming",
		"Show the cost of cache warming requests",
	),
	(
		"compactionCosts",
		"Compaction costs",
		"Show the cost of compactions and branch summaries",
	),
	(
		"reasoningDrops",
		"Reasoning drops",
		"Show a notice when a provider drops reasoning items from a request",
	),
];

const CLEAR_OVERRIDE_VALUE: &str = "__clear__";
const AUTOMATIC_THEME_VALUE: &str = "/";

pub struct SettingsConfig {
	pub auto_compact: bool,
	pub default_model: String,
	pub current_model: Option<Model>,
	pub available_default_models: Vec<Model>,
	pub show_images: bool,
	pub image_width_cells: i64,
	pub auto_resize_images: bool,
	pub block_images: bool,
	pub enable_skill_commands: bool,
	pub steering_mode: QueueMode,
	pub follow_up_mode: QueueMode,
	pub transport: TransportSetting,
	pub session_share_destination: SessionShareDestination,
	pub http_idle_timeout_ms: i64,
	pub cache_warming_mode: CacheWarmingMode,
	pub thinking_level: ModelThinkingLevel,
	pub available_thinking_levels: Vec<ModelThinkingLevel>,
	pub model_thinking_levels: HashMap<String, ModelThinkingLevel>,
	pub current_theme: String,
	pub terminal_theme: TerminalTheme,
	pub available_themes: Vec<String>,
	pub hide_thinking_block: bool,
	pub mermaid_rendering_mode: MermaidRenderingMode,
	pub show_link_urls: bool,
	pub collapse_changelog: bool,
	pub double_escape_action: String,
	pub tree_filter_mode: String,
	pub show_hardware_cursor: bool,
	pub editor_padding_x: i64,
	pub output_pad: i64,
	pub autocomplete_max_visible: i64,
	pub quiet_startup: QuietStartup,
	pub default_project_trust: DefaultProjectTrust,
	pub clear_on_shrink: bool,
	pub show_terminal_progress: bool,
	pub tui_mode: TuiMode,
	pub fullscreen_exit_output: FullscreenExitOutput,
	pub fullscreen_scrollbar: ScrollViewScrollbar,
	pub fullscreen_copy_on_select: bool,
	pub fullscreen_wheel_scroll_lines: WheelScrollLines,
	pub warnings: WarningSettings,
	pub notices: NoticeSettings,
}

pub struct SettingsCallbacks {
	pub on_auto_compact_change: Box<dyn FnMut(bool)>,
	pub on_show_images_change: Box<dyn FnMut(bool)>,
	pub on_image_width_cells_change: Box<dyn FnMut(i64)>,
	pub on_auto_resize_images_change: Box<dyn FnMut(bool)>,
	pub on_block_images_change: Box<dyn FnMut(bool)>,
	pub on_enable_skill_commands_change: Box<dyn FnMut(bool)>,
	pub on_steering_mode_change: Box<dyn FnMut(QueueMode)>,
	pub on_follow_up_mode_change: Box<dyn FnMut(QueueMode)>,
	pub on_transport_change: Box<dyn FnMut(TransportSetting)>,
	pub on_session_share_destination_change: Box<dyn FnMut(SessionShareDestination)>,
	pub on_http_idle_timeout_ms_change: Box<dyn FnMut(i64)>,
	pub on_cache_warming_mode_change: Box<dyn FnMut(CacheWarmingMode)>,
	pub on_model_thinking_level_change: Box<dyn FnMut(String, String, ModelThinkingLevel)>,
	pub on_model_thinking_level_remove: Box<dyn FnMut(String, String)>,
	pub on_theme_change: Box<dyn FnMut(String)>,
	pub on_theme_preview: Option<Box<dyn FnMut(String)>>,
	pub on_hide_thinking_block_change: Box<dyn FnMut(bool)>,
	pub on_mermaid_rendering_mode_change: Box<dyn FnMut(MermaidRenderingMode)>,
	pub on_show_link_urls_change: Box<dyn FnMut(bool)>,
	pub on_collapse_changelog_change: Box<dyn FnMut(bool)>,
	pub on_double_escape_action_change: Box<dyn FnMut(String)>,
	pub on_tree_filter_mode_change: Box<dyn FnMut(String)>,
	pub on_show_hardware_cursor_change: Box<dyn FnMut(bool)>,
	pub on_editor_padding_x_change: Box<dyn FnMut(i64)>,
	pub on_output_pad_change: Box<dyn FnMut(i64)>,
	pub on_autocomplete_max_visible_change: Box<dyn FnMut(i64)>,
	pub on_quiet_startup_change: Box<dyn FnMut(QuietStartup)>,
	pub on_default_project_trust_change: Box<dyn FnMut(DefaultProjectTrust)>,
	pub on_clear_on_shrink_change: Box<dyn FnMut(bool)>,
	pub on_show_terminal_progress_change: Box<dyn FnMut(bool)>,
	pub on_tui_mode_change: Box<dyn FnMut(TuiMode)>,
	pub on_fullscreen_exit_output_change: Box<dyn FnMut(FullscreenExitOutput)>,
	pub on_fullscreen_scrollbar_change: Box<dyn FnMut(ScrollViewScrollbar)>,
	pub on_fullscreen_copy_on_select_change: Box<dyn FnMut(bool)>,
	pub on_fullscreen_wheel_scroll_lines_change: Box<dyn FnMut(WheelScrollLines)>,
	pub on_warnings_change: Box<dyn FnMut(WarningSettings)>,
	pub on_notice_change: Box<dyn FnMut(String, bool)>,
	pub on_cancel: Box<dyn FnMut()>,
}

macro_rules! noop {
	($($arg:pat),*) => { Box::new(|$($arg),*| {}) };
}
impl Default for SettingsCallbacks {
	fn default() -> Self {
		Self {
			on_auto_compact_change: noop!(_),
			on_show_images_change: noop!(_),
			on_image_width_cells_change: noop!(_),
			on_auto_resize_images_change: noop!(_),
			on_block_images_change: noop!(_),
			on_enable_skill_commands_change: noop!(_),
			on_steering_mode_change: noop!(_),
			on_follow_up_mode_change: noop!(_),
			on_transport_change: noop!(_),
			on_session_share_destination_change: noop!(_),
			on_http_idle_timeout_ms_change: noop!(_),
			on_cache_warming_mode_change: noop!(_),
			on_model_thinking_level_change: noop!(_, _, _),
			on_model_thinking_level_remove: noop!(_, _),
			on_theme_change: noop!(_),
			on_theme_preview: None,
			on_hide_thinking_block_change: noop!(_),
			on_mermaid_rendering_mode_change: noop!(_),
			on_show_link_urls_change: noop!(_),
			on_collapse_changelog_change: noop!(_),
			on_double_escape_action_change: noop!(_),
			on_tree_filter_mode_change: noop!(_),
			on_show_hardware_cursor_change: noop!(_),
			on_editor_padding_x_change: noop!(_),
			on_output_pad_change: noop!(_),
			on_autocomplete_max_visible_change: noop!(_),
			on_quiet_startup_change: noop!(_),
			on_default_project_trust_change: noop!(_),
			on_clear_on_shrink_change: noop!(_),
			on_show_terminal_progress_change: noop!(_),
			on_tui_mode_change: noop!(_),
			on_fullscreen_exit_output_change: noop!(_),
			on_fullscreen_scrollbar_change: noop!(_),
			on_fullscreen_copy_on_select_change: noop!(_),
			on_fullscreen_wheel_scroll_lines_change: noop!(_),
			on_warnings_change: noop!(_),
			on_notice_change: noop!(_, _),
			on_cancel: noop!(),
		}
	}
}

fn queue_mode_value(mode: QueueMode) -> &'static str {
	match mode {
		QueueMode::All => "all",
		QueueMode::OneAtATime => "one-at-a-time",
	}
}
fn parse_queue_mode(value: &str) -> QueueMode {
	if value == "all" {
		QueueMode::All
	} else {
		QueueMode::OneAtATime
	}
}
fn parse_quiet_startup(value: &str) -> QuietStartup {
	match value {
		"true" => QuietStartup::All,
		"header" => QuietStartup::Header,
		_ => QuietStartup::Off,
	}
}
fn parse_default_project_trust(label: &str) -> Option<DefaultProjectTrust> {
	match label {
		"Ask" => Some(DefaultProjectTrust::Ask),
		"Always trust" => Some(DefaultProjectTrust::Always),
		"Never trust" => Some(DefaultProjectTrust::Never),
		_ => None,
	}
}
fn default_project_trust_label(value: DefaultProjectTrust) -> &'static str {
	match value {
		DefaultProjectTrust::Ask => "Ask",
		DefaultProjectTrust::Always => "Always trust",
		DefaultProjectTrust::Never => "Never trust",
	}
}
fn parse_tui_mode(value: &str) -> TuiMode {
	if value == "fullscreen" {
		TuiMode::Fullscreen
	} else {
		TuiMode::Regular
	}
}
fn parse_fullscreen_exit_output(value: &str) -> FullscreenExitOutput {
	if value == "resume-hint" {
		FullscreenExitOutput::ResumeHint
	} else {
		FullscreenExitOutput::Transcript
	}
}
fn parse_scrollbar(value: &str) -> ScrollViewScrollbar {
	match value {
		"auto" => ScrollViewScrollbar::Auto,
		"always" => ScrollViewScrollbar::Always,
		_ => ScrollViewScrollbar::Hidden,
	}
}
fn parse_mermaid(value: &str) -> MermaidRenderingMode {
	match value {
		"off" => MermaidRenderingMode::Off,
		"final" => MermaidRenderingMode::Final,
		_ => MermaidRenderingMode::Streaming,
	}
}
fn parse_share_destination(value: &str) -> SessionShareDestination {
	SessionShareDestination::parse(value).unwrap_or(SessionShareDestination::Auto)
}
fn parse_transport(value: &str) -> TransportSetting {
	TransportSetting::parse(value).unwrap_or(TransportSetting::Auto)
}
fn wheel_lines_string(lines: WheelScrollLines) -> String {
	match lines {
		WheelScrollLines::Auto => "auto".to_string(),
		WheelScrollLines::Fixed(value) => {
			if value.fract() == 0.0 {
				format!("{}", value as i64)
			} else {
				format!("{value}")
			}
		}
	}
}
fn parse_wheel_lines(value: &str) -> WheelScrollLines {
	if value == "auto" {
		WheelScrollLines::Auto
	} else {
		WheelScrollLines::Fixed(value.parse::<f64>().unwrap_or(1.0))
	}
}

fn thinking_name(level: ModelThinkingLevel) -> &'static str {
	match level {
		ModelThinkingLevel::Off => "off",
		ModelThinkingLevel::Minimal => "minimal",
		ModelThinkingLevel::Low => "low",
		ModelThinkingLevel::Medium => "medium",
		ModelThinkingLevel::High => "high",
		ModelThinkingLevel::Xhigh => "xhigh",
		ModelThinkingLevel::Max => "max",
	}
}
fn parse_thinking(value: &str) -> Option<ModelThinkingLevel> {
	match value {
		"off" => Some(ModelThinkingLevel::Off),
		"minimal" => Some(ModelThinkingLevel::Minimal),
		"low" => Some(ModelThinkingLevel::Low),
		"medium" => Some(ModelThinkingLevel::Medium),
		"high" => Some(ModelThinkingLevel::High),
		"xhigh" => Some(ModelThinkingLevel::Xhigh),
		"max" => Some(ModelThinkingLevel::Max),
		_ => None,
	}
}
fn thinking_description(level: ModelThinkingLevel) -> &'static str {
	match level {
		ModelThinkingLevel::Off => "No reasoning",
		ModelThinkingLevel::Minimal => "Very brief reasoning",
		ModelThinkingLevel::Low => "Light reasoning",
		ModelThinkingLevel::Medium => "Moderate reasoning",
		ModelThinkingLevel::High => "Deep reasoning",
		ModelThinkingLevel::Xhigh => "Extra-high reasoning",
		ModelThinkingLevel::Max => "Maximum reasoning",
	}
}
fn model_key(model: &Model) -> String {
	format!("{}/{}", model.provider, model.id)
}
fn model_display_label(model: &Model) -> String {
	format!("{} [{}]", model.id, model.provider)
}
fn overrides_summary(map: &HashMap<String, ModelThinkingLevel>) -> String {
	if map.is_empty() {
		"none".to_string()
	} else {
		format!("{} configured", map.len())
	}
}

fn toggle_submenu(
	toggles: &'static [(&'static str, &'static str, &'static str)],
	values: Rc<RefCell<BTreeMap<String, bool>>>,
	defaults: BTreeMap<String, bool>,
	callbacks: Rc<RefCell<SettingsCallbacks>>,
	notice: bool,
	done: SubmenuDone,
) -> Box<dyn Component> {
	let mut items = Vec::new();
	for (key, label, description) in toggles {
		let current = values
			.borrow()
			.get(*key)
			.copied()
			.or_else(|| defaults.get(*key).copied())
			.unwrap_or(false);
		let mut item = SettingItem::new(*key, *label, if current { "true" } else { "false" });
		item.description = Some((*description).to_string());
		item.values = Some(vec!["true".into(), "false".into()]);
		items.push(item);
	}
	let on_cancel = Rc::clone(&done);
	let values_for_change = Rc::clone(&values);
	let callbacks_for_change = Rc::clone(&callbacks);
	let list = SettingsList::new(
		items,
		toggles.len().min(10),
		get_settings_list_theme(),
		Box::new(move |id: &str, new_value: &str| {
			let enabled = new_value == "true";
			values_for_change.borrow_mut().insert(id.to_string(), enabled);
			if notice {
				(callbacks_for_change.borrow_mut().on_notice_change)(id.to_string(), enabled);
			} else {
				let snapshot = values_for_change.borrow().clone();
				(callbacks_for_change.borrow_mut().on_warnings_change)(snapshot);
			}
		}),
		Box::new(move || (on_cancel)(None, None)),
		SettingsListOptions::default(),
	);
	Box::new(ToggleSubmenuComponent { list })
}

struct ToggleSubmenuComponent {
	list: SettingsList,
}
impl Component for ToggleSubmenuComponent {
	fn render(&mut self, width: usize) -> Vec<String> {
		self.list.render(width)
	}
	fn handle_input(&mut self, data: &str) {
		self.list.handle_input(data);
	}
	fn invalidate(&mut self) {
		self.list.invalidate();
	}
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum ThemeMode {
	Single,
	Automatic,
}

struct ThemeState {
	callbacks: Rc<RefCell<SettingsCallbacks>>,
	available_themes: Vec<String>,
	terminal_theme: TerminalTheme,
	original_theme_setting: String,
	mode: ThemeMode,
	single_theme: String,
	light_theme: String,
	dark_theme: String,
}

impl ThemeState {
	fn get_automatic_theme_setting(&self) -> String {
		format!("{}/{}", self.light_theme, self.dark_theme)
	}
	fn get_theme_setting(&self) -> String {
		if self.mode == ThemeMode::Automatic {
			self.get_automatic_theme_setting()
		} else {
			self.single_theme.clone()
		}
	}
	fn get_active_automatic_theme(&self) -> String {
		if self.terminal_theme == TerminalTheme::Light {
			self.light_theme.clone()
		} else {
			self.dark_theme.clone()
		}
	}
	fn preview(&self, value: &str) {
		if let Some(callback) = &mut self.callbacks.borrow_mut().on_theme_preview {
			callback(value.to_string());
		}
	}
}

fn theme_items(available: &[String], current: &str) -> Vec<SelectItem> {
	available
		.iter()
		.map(|name| SelectItem {
			value: name.clone(),
			label: format!("{}{}", if name == current { "✓ " } else { "  " }, name),
			description: if name == SYSTEM_THEME_NAME {
				Some("Theme created from your terminal's colors".to_string())
			} else {
				None
			},
		})
		.collect()
}

fn single_mode_theme_items(available: &[String], current: &str) -> Vec<SelectItem> {
	let mut items = theme_items(available, current);
	if let Some(index) = items.iter().position(|item| item.value == SYSTEM_THEME_NAME) {
		let system = items.remove(index);
		items.insert(0, system);
	}
	items.insert(
		1.min(items.len()),
		SelectItem {
			value: AUTOMATIC_THEME_VALUE.to_string(),
			label: "  automatic".to_string(),
			description: Some("Use separate themes for light and dark terminal appearance".into()),
		},
	);
	items
}

fn preferred_theme(available: &[String], preferred: Option<&str>, fallback: &str) -> String {
	if let Some(preferred) = preferred
		&& available.iter().any(|theme| theme == preferred)
	{
		return preferred.to_string();
	}
	if available.iter().any(|theme| theme == fallback) {
		return fallback.to_string();
	}
	available.first().cloned().unwrap_or_else(|| fallback.to_string())
}

fn default_automatic_themes(current: &str, available: &[String]) -> (String, String) {
	if let Some((light, dark)) = parse_auto_theme_setting(Some(current)) {
		return (light, dark);
	}
	let current_fixed = (!current.contains('/')).then_some(current);
	let name = preferred_theme(available, current_fixed, SYSTEM_THEME_NAME);
	(name.clone(), name)
}

#[allow(clippy::large_enum_variant)]
enum ThemeActive {
	Single(SelectSubmenu),
	Automatic(SettingsList),
}

struct ThemeSubmenu {
	state: Rc<RefCell<ThemeState>>,
	pending: Rc<RefCell<Option<ThemeMode>>>,
	done: Rc<RefCell<Box<dyn FnMut(Option<String>)>>>,
	active: ThemeActive,
}

fn build_theme_select(
	state: Rc<RefCell<ThemeState>>,
	done: Rc<RefCell<Box<dyn FnMut(Option<String>)>>>,
	title: &str,
	description: &str,
	current_value: &str,
	light: bool,
) -> SelectSubmenu {
	let available = state.borrow().available_themes.clone();
	let items = theme_items(&available, current_value);
	let state_select = Rc::clone(&state);
	let state_cancel = Rc::clone(&state);
	let state_preview = Rc::clone(&state);
	let done_select = Rc::clone(&done);
	let done_cancel = Rc::clone(&done);
	SelectSubmenu::new(
		title,
		description,
		items,
		current_value,
		Box::new(move |value: String| {
			{
				let mut state = state_select.borrow_mut();
				if light {
					state.light_theme = value.clone();
				} else {
					state.dark_theme = value.clone();
				}
				let setting = state.get_automatic_theme_setting();
				let mut callbacks = state.callbacks.borrow_mut();
				if let Some(callback) = &mut callbacks.on_theme_preview {
					callback(setting);
				}
			}
			(done_select.borrow_mut())(Some(value));
		}),
		Box::new(move || {
			let preview = state_cancel.borrow().get_theme_setting();
			state_cancel.borrow().preview(&preview);
			(done_cancel.borrow_mut())(None);
		}),
		Some(Box::new(move |value: String| {
			let preview = if value.is_empty() {
				state_preview.borrow().get_theme_setting()
			} else {
				value
			};
			state_preview.borrow().preview(&preview);
		})),
		None,
	)
}

fn build_theme_auto(state: Rc<RefCell<ThemeState>>, done: Rc<RefCell<Box<dyn FnMut(Option<String>)>>>) -> SettingsList {
	let (light_current, dark_current) = {
		let state = state.borrow();
		(state.light_theme.clone(), state.dark_theme.clone())
	};
	let light_state = Rc::clone(&state);
	let light_done = Rc::clone(&done);
	let dark_state = Rc::clone(&state);
	let dark_done = Rc::clone(&done);
	let mut items = vec![
		SettingItem {
			id: "light-theme".into(),
			label: "Light theme".into(),
			description: Some("Theme to use in automatic mode when the terminal is light".into()),
			current_value: light_current.clone(),
			values: None,
			submenu: Some(Rc::new(move |current_value: &str, _done: SubmenuDone| {
				Box::new(build_theme_select(
					Rc::clone(&light_state),
					Rc::clone(&light_done),
					"Light Theme",
					"Select the theme to use for light terminal appearance",
					current_value,
					true,
				)) as Box<dyn Component>
			}) as SubmenuFactory),
		},
		SettingItem {
			id: "dark-theme".into(),
			label: "Dark theme".into(),
			description: Some("Theme to use in automatic mode when the terminal is dark".into()),
			current_value: dark_current,
			values: None,
			submenu: Some(Rc::new(move |current_value: &str, _done: SubmenuDone| {
				Box::new(build_theme_select(
					Rc::clone(&dark_state),
					Rc::clone(&dark_done),
					"Dark Theme",
					"Select the theme to use for dark terminal appearance",
					current_value,
					false,
				)) as Box<dyn Component>
			}) as SubmenuFactory),
		},
	];
	items.push(SettingItem {
		id: "apply".into(),
		label: "Apply".into(),
		description: Some("Save and go back".into()),
		current_value: "save and go back".into(),
		values: Some(vec!["save and go back".into()]),
		submenu: None,
	});
	items.push(SettingItem {
		id: "single-mode".into(),
		label: "Change mode".into(),
		description: Some("Switch to one theme for light and dark".into()),
		current_value: "switch to single theme".into(),
		values: Some(vec!["switch to single theme".into()]),
		submenu: None,
	});

	let change_state = Rc::clone(&state);
	let change_pending = {
		// pending is read through a thread-local-free shared cell set by the ThemeSubmenu wrapper below.
		Rc::new(RefCell::new(None::<ThemeMode>))
	};
	let _ = &change_pending;
	let done_apply = Rc::clone(&done);
	let cancel_state = Rc::clone(&state);
	let cancel_done = Rc::clone(&done);
	SettingsList::new(
		items,
		items_len_min(4),
		get_settings_list_theme(),
		Box::new(move |id: &str, _new_value: &str| match id {
			"single-mode" => {
				let mut state = change_state.borrow_mut();
				state.mode = ThemeMode::Single;
				state.single_theme = state.get_active_automatic_theme();
				let preview = state.single_theme.clone();
				state.preview(&preview);
				{
					let callbacks = state.callbacks.borrow_mut();
					let _ = callbacks;
				}
				// Switch handled by parent render/input state via pending below.
				state.mode = ThemeMode::Single;
			}
			"apply" => {
				let setting = change_state.borrow().get_automatic_theme_setting();
				(done_apply.borrow_mut())(Some(setting));
			}
			_ => {}
		}),
		Box::new(move || {
			let preview = cancel_state.borrow().original_theme_setting.clone();
			cancel_state.borrow().preview(&preview);
			(cancel_done.borrow_mut())(None);
		}),
		SettingsListOptions::default(),
	)
}

fn items_len_min(n: usize) -> usize {
	n.min(10)
}

impl ThemeSubmenu {
	fn new(
		current_theme_setting: String,
		terminal_theme: TerminalTheme,
		available_themes: Vec<String>,
		callbacks: Rc<RefCell<SettingsCallbacks>>,
		done: SubmenuDone,
	) -> Self {
		let auto_theme = parse_auto_theme_setting(Some(&current_theme_setting));
		let automatic = default_automatic_themes(&current_theme_setting, &available_themes);
		let fixed_theme = if auto_theme.is_some() || current_theme_setting.contains('/') {
			None
		} else {
			Some(current_theme_setting.as_str())
		};
		let mode = if auto_theme.is_some() {
			ThemeMode::Automatic
		} else {
			ThemeMode::Single
		};
		let state = Rc::new(RefCell::new(ThemeState {
			callbacks: Rc::clone(&callbacks),
			available_themes: available_themes.clone(),
			terminal_theme,
			original_theme_setting: current_theme_setting.clone(),
			mode,
			single_theme: String::new(),
			light_theme: automatic.0.clone(),
			dark_theme: automatic.1.clone(),
		}));
		let single = {
			let state_ref = state.borrow();
			preferred_theme(
				&available_themes,
				fixed_theme.or_else(|| {
					(state_ref.mode == ThemeMode::Automatic)
						.then(|| state_ref.get_active_automatic_theme())
						.as_deref()
						.map(|s| s.to_string())
						.as_deref()
						.map(|_| "")
						.or(None)
				}),
				SYSTEM_THEME_NAME,
			)
		};
		// Simpler: compute single theme without borrowing temporary string.
		let single_theme = if let Some(fixed) = fixed_theme {
			preferred_theme(&available_themes, Some(fixed), SYSTEM_THEME_NAME)
		} else if auto_theme.is_some() {
			let active = {
				let s = state.borrow();
				s.get_active_automatic_theme()
			};
			preferred_theme(&available_themes, Some(&active), SYSTEM_THEME_NAME)
		} else {
			preferred_theme(&available_themes, None, SYSTEM_THEME_NAME)
		};
		let _ = single;
		state.borrow_mut().single_theme = single_theme.clone();
		let pending = Rc::new(RefCell::new(None::<ThemeMode>));
		let done_rc: Rc<RefCell<Box<dyn FnMut(Option<String>)>>> =
			Rc::new(RefCell::new(Box::new(move |value: Option<String>| {
				done(value.as_deref(), None);
			})));
		let active = if mode == ThemeMode::Automatic {
			ThemeActive::Automatic(build_theme_auto(Rc::clone(&state), Rc::clone(&done_rc)))
		} else {
			ThemeActive::Single(build_theme_single(
				Rc::clone(&state),
				Rc::clone(&done_rc),
				Rc::clone(&pending),
			))
		};
		Self {
			state,
			pending,
			done: done_rc,
			active,
		}
	}

	fn sync_pending(&mut self) {
		let pending = self.pending.borrow_mut().take();
		let Some(mode) = pending else { return };
		self.active = match mode {
			ThemeMode::Single => ThemeActive::Single(build_theme_single(
				Rc::clone(&self.state),
				Rc::clone(&self.done),
				Rc::clone(&self.pending),
			)),
			ThemeMode::Automatic => {
				ThemeActive::Automatic(build_theme_auto(Rc::clone(&self.state), Rc::clone(&self.done)))
			}
		};
	}
}

fn build_theme_single(
	state: Rc<RefCell<ThemeState>>,
	done: Rc<RefCell<Box<dyn FnMut(Option<String>)>>>,
	pending: Rc<RefCell<Option<ThemeMode>>>,
) -> SelectSubmenu {
	let (available, single_theme) = {
		let s = state.borrow();
		(s.available_themes.clone(), s.single_theme.clone())
	};
	let items = single_mode_theme_items(&available, &single_theme);
	let state_select = Rc::clone(&state);
	let state_cancel = Rc::clone(&state);
	let state_preview = Rc::clone(&state);
	let done_select = Rc::clone(&done);
	let done_cancel = Rc::clone(&done);
	let pending_select = Rc::clone(&pending);
	SelectSubmenu::new(
		"Theme",
		"Select a theme, or choose automatic to follow terminal appearance.",
		items,
		&single_theme,
		Box::new(move |value: String| {
			if value == AUTOMATIC_THEME_VALUE {
				let mut s = state_select.borrow_mut();
				s.mode = ThemeMode::Automatic;
				let preview = s.get_theme_setting();
				s.preview(&preview);
				*pending_select.borrow_mut() = Some(ThemeMode::Automatic);
			} else {
				state_select.borrow_mut().single_theme = value.clone();
				(done_select.borrow_mut())(Some(value));
			}
		}),
		Box::new(move || {
			let preview = state_cancel.borrow().original_theme_setting.clone();
			state_cancel.borrow().preview(&preview);
			(done_cancel.borrow_mut())(None);
		}),
		Some(Box::new(move |value: String| {
			let preview = if value == AUTOMATIC_THEME_VALUE {
				state_preview.borrow().get_automatic_theme_setting()
			} else {
				value
			};
			state_preview.borrow().preview(&preview);
		})),
		None,
	)
}

impl Component for ThemeSubmenu {
	fn render(&mut self, width: usize) -> Vec<String> {
		self.sync_pending();
		match &mut self.active {
			ThemeActive::Single(menu) => menu.render(width),
			ThemeActive::Automatic(list) => {
				let th = theme();
				let mut lines = Text::with_padding(th.bold(&th.fg("accent", "Automatic Theme")), 0, 0).render(width);
				lines.push(String::new());
				lines.extend(
					Text::with_padding(
						th.fg("muted", "Choose themes for terminal light and dark appearance."),
						0,
						0,
					)
					.render(width),
				);
				lines.extend(
					Text::with_padding(th.fg("muted", "Light/dark detection requires terminal support."), 0, 0)
						.render(width),
				);
				lines.push(String::new());
				lines.extend(list.render(width));
				lines
			}
		}
	}

	fn handle_input(&mut self, data: &str) {
		self.sync_pending();
		match &mut self.active {
			ThemeActive::Single(menu) => menu.handle_input(data),
			ThemeActive::Automatic(list) => list.handle_input(data),
		}
		// When automatic mode switched to single mode, the state changed inside the list; sync.
		if self.state.borrow().mode == ThemeMode::Single && matches!(self.active, ThemeActive::Automatic(_)) {
			self.pending.borrow_mut().replace(ThemeMode::Single);
		}
	}

	fn invalidate(&mut self) {
		match &mut self.active {
			ThemeActive::Single(menu) => menu.invalidate(),
			ThemeActive::Automatic(list) => list.invalidate(),
		}
	}
}

fn simple_item(id: &str, label: &str, description: &str, current: impl Into<String>, values: &[&str]) -> SettingItem {
	SettingItem {
		id: id.to_string(),
		label: label.to_string(),
		description: Some(description.to_string()),
		current_value: current.into(),
		values: Some(values.iter().map(|value| (*value).to_string()).collect()),
		submenu: None,
	}
}

pub struct SettingsSelectorComponent {
	settings_list: SettingsList,
}

impl SettingsSelectorComponent {
	pub fn new(config: SettingsConfig, callbacks: SettingsCallbacks) -> Self {
		let callbacks = Rc::new(RefCell::new(callbacks));
		let supports_images = get_capabilities().images != ImageProtocol::None;
		let follow_up_key = key_display_text("app.message.followUp");
		let cycle_thinking_key = key_display_text("app.thinking.cycle");
		let current_warnings = Rc::new(RefCell::new(config.warnings.clone()));
		let current_notices = Rc::new(RefCell::new(config.notices.clone()));
		let current_model_thinking = Rc::new(RefCell::new(config.model_thinking_levels.clone()));
		let default_model_by_value: HashMap<String, Model> = config
			.available_default_models
			.iter()
			.map(|model| (model_key(model), model.clone()))
			.collect();
		let current_default_model_key = default_model_by_value
			.contains_key(&config.default_model)
			.then(|| config.default_model.clone());
		let current_model_key = config.current_model.as_ref().map(model_key);
		let current_theme = config.current_theme.clone();

		let mut items: Vec<SettingItem> = Vec::new();
		items.push(simple_item(
			"autocompact",
			"Auto-compact",
			"Automatically compact context when it gets too large",
			if config.auto_compact { "true" } else { "false" },
			&["true", "false"],
		));
		if supports_images {
			items.push(simple_item(
				"show-images",
				"Show images",
				"Render images inline in terminal",
				if config.show_images { "true" } else { "false" },
				&["true", "false"],
			));
			items.push(simple_item(
				"image-width-cells",
				"Image width",
				"Preferred inline image width in terminal cells",
				config.image_width_cells.to_string(),
				&["60", "80", "120"],
			));
		}
		items.push(simple_item(
			"auto-resize-images",
			"Auto-resize images",
			"Resize large images to 2000x2000 max for better model compatibility",
			if config.auto_resize_images { "true" } else { "false" },
			&["true", "false"],
		));
		items.push(simple_item(
			"block-images",
			"Block images",
			"Prevent images from being sent to LLM providers",
			if config.block_images { "true" } else { "false" },
			&["true", "false"],
		));
		items.push(simple_item(
			"skill-commands",
			"Skill commands",
			"Register skills as /skill:name commands",
			if config.enable_skill_commands { "true" } else { "false" },
			&["true", "false"],
		));
		items.push(simple_item(
			"show-hardware-cursor",
			"Show hardware cursor",
			"Use the terminal cursor instead of Pi's drawn cursor",
			if config.show_hardware_cursor { "true" } else { "false" },
			&["true", "false"],
		));
		items.push(simple_item(
			"editor-padding",
			"Editor padding",
			"Horizontal padding for input editor (0-3)",
			config.editor_padding_x.to_string(),
			&["0", "1", "2", "3"],
		));
		items.push(simple_item(
			"output-padding",
			"Output padding",
			"Horizontal padding for messages, tool output, and command output",
			config.output_pad.to_string(),
			&["0", "1"],
		));
		items.push(simple_item(
			"autocomplete-max-visible",
			"Autocomplete max items",
			"Max visible items in autocomplete dropdown (3-20)",
			config.autocomplete_max_visible.to_string(),
			&["3", "5", "7", "10", "15", "20"],
		));
		items.push(simple_item(
			"clear-on-shrink",
			"Clear on shrink",
			"Clear empty rows when content shrinks (may cause flicker)",
			if config.clear_on_shrink { "true" } else { "false" },
			&["true", "false"],
		));
		items.push(simple_item(
			"terminal-progress",
			"Terminal progress",
			"Show OSC 9;4 progress indicators in the terminal tab bar",
			if config.show_terminal_progress { "true" } else { "false" },
			&["true", "false"],
		));
		items.push(simple_item(
			"steering-mode",
			"Steering mode",
			"Enter while streaming queues steering messages. 'one-at-a-time': deliver one, wait for response. 'all': deliver all at once.",
			queue_mode_value(config.steering_mode),
			&["one-at-a-time", "all"],
		));
		items.push(simple_item(
			"follow-up-mode",
			"Follow-up mode",
			&format!("{follow_up_key} queues follow-up messages until agent stops. 'one-at-a-time': deliver one, wait for response. 'all': deliver all at once."),
			queue_mode_value(config.follow_up_mode),
			&["one-at-a-time", "all"],
		));
		items.push(simple_item(
			"transport",
			"Transport",
			"Preferred transport for providers that support multiple transports",
			config.transport.as_str(),
			&["sse", "websocket", "websocket-cached", "auto"],
		));
		items.push(simple_item(
			"share-destination",
			"Session share destination",
			"Where to upload sessions with /share (auto prefers Radius when authenticated, otherwise GitHub Gist)",
			config.session_share_destination.as_str(),
			&["auto", "gist", "radius"],
		));
		let http_labels: Vec<String> = HTTP_IDLE_TIMEOUT_CHOICES
			.iter()
			.map(|choice| choice.label.to_string())
			.collect();
		let http_label_refs: Vec<&str> = http_labels.iter().map(String::as_str).collect();
		items.push(simple_item(
			"http-idle-timeout",
			"HTTP idle timeout",
			"Maximum idle gap while waiting for HTTP headers or body chunks. Disable for local models that pause longer than five minutes.",
			format_http_idle_timeout_ms(config.http_idle_timeout_ms),
			&http_label_refs,
		));
		items.push(simple_item(
			"cache-warming-mode",
			"Cache warming",
			"off; streaming while the agent runs; idle also between runs while continuation stays profitable",
			config.cache_warming_mode.as_str(),
			&["off", "streaming", "idle"],
		));
		items.push(simple_item(
			"hide-thinking",
			"Hide thinking",
			"Hide thinking blocks in assistant responses",
			if config.hide_thinking_block { "true" } else { "false" },
			&["true", "false"],
		));
		items.push(simple_item(
			"mermaid-rendering",
			"Mermaid diagrams",
			"Render Mermaid code blocks as Unicode diagrams",
			config.mermaid_rendering_mode.as_str(),
			&["off", "final", "streaming"],
		));
		items.push(simple_item(
			"show-link-urls",
			"Show link URLs",
			"Print link targets after link text, also when the terminal makes links clickable",
			if config.show_link_urls { "true" } else { "false" },
			&["true", "false"],
		));
		items.push(simple_item(
			"collapse-changelog",
			"Collapse changelog",
			"Show condensed changelog after updates",
			if config.collapse_changelog { "true" } else { "false" },
			&["true", "false"],
		));
		items.push(simple_item(
			"quiet-startup",
			"Quiet startup",
			"Disable verbose printing at startup (header: keep only the startup header)",
			config.quiet_startup.as_str(),
			&["true", "header", "false"],
		));
		items.push(simple_item(
			"default-project-trust",
			"Default project trust",
			"Fallback behavior when no extension or saved trust decision decides project trust",
			default_project_trust_label(config.default_project_trust),
			&["Ask", "Always trust", "Never trust"],
		));
		items.push(simple_item(
			"double-escape-action",
			"Double-escape action",
			"Action when pressing Escape twice with empty editor",
			config.double_escape_action.clone(),
			&["tree", "fork", "none"],
		));
		items.push(simple_item(
			"tree-filter-mode",
			"Tree filter mode",
			"Default filter when opening /tree",
			config.tree_filter_mode.clone(),
			&["default", "no-tools", "user-only", "labeled-only", "all"],
		));

		let warnings_submenu: SubmenuFactory = {
			let values = Rc::clone(&current_warnings);
			let defaults: BTreeMap<String, bool> = WARNING_TOGGLES
				.iter()
				.map(|(key, _, _)| ((*key).to_string(), *key == "anthropicExtraUsage"))
				.collect();
			let callbacks_for_submenu = Rc::clone(&callbacks);
			Rc::new(move |_current: &str, done: SubmenuDone| {
				toggle_submenu(
					WARNING_TOGGLES,
					Rc::clone(&values),
					defaults.clone(),
					Rc::clone(&callbacks_for_submenu),
					false,
					done,
				)
			})
		};
		let notices_submenu: SubmenuFactory = {
			let values = Rc::clone(&current_notices);
			let defaults: BTreeMap<String, bool> = NOTICE_TOGGLES
				.iter()
				.map(|(key, _, _)| ((*key).to_string(), false))
				.collect();
			let callbacks_for_submenu = Rc::clone(&callbacks);
			Rc::new(move |_current: &str, done: SubmenuDone| {
				toggle_submenu(
					NOTICE_TOGGLES,
					Rc::clone(&values),
					defaults.clone(),
					Rc::clone(&callbacks_for_submenu),
					true,
					done,
				)
			})
		};
		items.push(SettingItem {
			id: "warnings".into(),
			label: "Warnings".into(),
			description: Some("Enable or disable individual warnings".into()),
			current_value: "configure".into(),
			values: None,
			submenu: Some(warnings_submenu),
		});
		items.push(SettingItem {
			id: "notices".into(),
			label: "Notices".into(),
			description: Some(
				"Notices about cache misses, cache warming, compaction costs and dropped reasoning".into(),
			),
			current_value: "configure".into(),
			values: None,
			submenu: Some(notices_submenu),
		});

		let model_thinking_submenu: SubmenuFactory = {
			let models = config.available_default_models.clone();
			let default_model_map = default_model_by_value.clone();
			let current_thinking = Rc::clone(&current_model_thinking);
			let callbacks_for_submenu = Rc::clone(&callbacks);
			let thinking_level_ref = config.thinking_level;
			let current_model_key = current_model_key.clone();
			let current_default_model_key = current_default_model_key.clone();
			Rc::new(move |_current: &str, done: SubmenuDone| {
				let model_step = SteppedSubmenuStep {
					key: "model".into(),
					title: SteppedSubmenuText::Static("Per-Model Thinking Level".into()),
					description: SteppedSubmenuText::Static("Select a model to configure".into()),
					options: {
						let models = models.clone();
						let current_thinking = Rc::clone(&current_thinking);
						let current_model_key = current_model_key.clone();
						let current_default_model_key = current_default_model_key.clone();
						Box::new(move |_ctx| {
							let mut sorted = models.clone();
							sorted.sort_by(|a, b| {
								let a_key = model_key(a);
								let b_key = model_key(b);
								let a_current = current_model_key.as_deref() == Some(a_key.as_str());
								let b_current = current_model_key.as_deref() == Some(b_key.as_str());
								if a_current != b_current {
									return if a_current {
										std::cmp::Ordering::Less
									} else {
										std::cmp::Ordering::Greater
									};
								}
								let a_default = current_default_model_key.as_deref() == Some(a_key.as_str());
								let b_default = current_default_model_key.as_deref() == Some(b_key.as_str());
								if a_default != b_default {
									return if a_default {
										std::cmp::Ordering::Less
									} else {
										std::cmp::Ordering::Greater
									};
								}
								a.provider.cmp(&b.provider)
							});
							let mut items: Vec<SelectItem> = sorted
								.iter()
								.map(|model| {
									let key = model_key(model);
									let override_level = current_thinking.borrow().get(&key).copied();
									SelectItem {
										value: key,
										label: format!(
											"{} {}",
											model.id,
											theme().fg("muted", &format!("[{}]", model.provider))
										),
										description: override_level.map(|level| thinking_name(level).to_string()),
									}
								})
								.collect();
							if items.is_empty() {
								items.push(SelectItem::with_description(
									"__none__",
									"No models available",
									"Log in to a provider or configure an API key first",
								));
							}
							items
						})
					},
					preselect: {
						let current_model_key = current_model_key.clone();
						let current_default_model_key = current_default_model_key.clone();
						Some(Box::new(move |_ctx| {
							current_model_key.clone().or(current_default_model_key.clone())
						}))
					},
					searchable: true,
					layout: Some(SelectListLayoutOptions {
						min_primary_column_width: Some(12),
						max_primary_column_width: Some(46),
						truncate_primary: None,
					}),
				};
				let level_step = SteppedSubmenuStep {
					key: "level".into(),
					title: SteppedSubmenuText::Dynamic({
						let default_model_map = default_model_map.clone();
						Box::new(move |ctx| {
							let model_key_value = ctx.get("model").cloned().unwrap_or_default();
							let label = default_model_map
								.get(&model_key_value)
								.map(model_display_label)
								.unwrap_or(model_key_value);
							format!("Thinking Level for {label}")
						})
					}),
					description: SteppedSubmenuText::Static("Select default thinking level for this model".into()),
					options: {
						let default_model_map = default_model_map.clone();
						let current_thinking = Rc::clone(&current_thinking);
						Box::new(move |ctx| {
							let model_key_value = ctx.get("model").cloned().unwrap_or_default();
							let Some(model) = default_model_map.get(&model_key_value) else {
								return Vec::new();
							};
							let levels: Vec<ModelThinkingLevel> = if model.reasoning {
								get_supported_thinking_levels(model)
							} else {
								vec![ModelThinkingLevel::Off]
							};
							let active = current_thinking.borrow().get(&model_key_value).copied();
							let mut items: Vec<SelectItem> = levels
								.into_iter()
								.map(|level| SelectItem {
									value: thinking_name(level).to_string(),
									label: format!(
										"{}{}",
										if Some(level) == active { "✓ " } else { "  " },
										thinking_name(level)
									),
									description: Some(thinking_description(level).to_string()),
								})
								.collect();
							if active.is_some() {
								items.push(SelectItem::with_description(
									CLEAR_OVERRIDE_VALUE,
									"  (clear override)",
									format!("Revert to global default ({})", thinking_name(thinking_level_ref)),
								));
							}
							items
						})
					},
					preselect: {
						let current_thinking = Rc::clone(&current_thinking);
						Some(Box::new(move |ctx| {
							let key = ctx.get("model")?;
							current_thinking
								.borrow()
								.get(key)
								.map(|level| thinking_name(*level).to_string())
						}))
					},
					searchable: false,
					layout: None,
				};
				let complete_thinking = Rc::clone(&current_thinking);
				let complete_callbacks = Rc::clone(&callbacks_for_submenu);
				let complete_models = default_model_map.clone();
				let cancel_thinking = Rc::clone(&current_thinking);
				let cancel_done = Rc::clone(&done);
				Box::new(SteppedSubmenu::new(
					vec![model_step, level_step],
					Box::new(move |selections: HashMap<String, String>| {
						let Some(model_key_value) = selections.get("model") else {
							return;
						};
						let Some(model) = complete_models.get(model_key_value) else {
							return;
						};
						let Some(level) = selections.get("level") else { return };
						if level == CLEAR_OVERRIDE_VALUE {
							complete_thinking.borrow_mut().remove(model_key_value);
							(complete_callbacks.borrow_mut().on_model_thinking_level_remove)(
								model.provider.clone(),
								model.id.clone(),
							);
						} else if let Some(parsed) = parse_thinking(level) {
							complete_thinking.borrow_mut().insert(model_key_value.clone(), parsed);
							(complete_callbacks.borrow_mut().on_model_thinking_level_change)(
								model.provider.clone(),
								model.id.clone(),
								parsed,
							);
						}
					}),
					Box::new(move || {
						let summary = overrides_summary(&cancel_thinking.borrow());
						cancel_done(Some(&summary), None);
					}),
					SteppedSubmenuOptions {
						start_at_step: None,
						initial_context: HashMap::new(),
						loop_steps: true,
					},
				)) as Box<dyn Component>
			})
		};
		items.push(SettingItem {
			id: "model-thinking".into(),
			label: "Default thinking level per model".into(),
			description: Some(format!(
				"Override the default thinking level for specific models. {cycle_thinking_key} cycles in-session."
			)),
			current_value: overrides_summary(&config.model_thinking_levels),
			values: None,
			submenu: Some(model_thinking_submenu),
		});

		items.push(simple_item(
			"tui-mode",
			"TUI mode",
			"Interface layout; regular mode uses the terminal's normal scrollback",
			config.tui_mode.as_str(),
			&["regular", "fullscreen"],
		));
		items.push(simple_item(
			"fullscreen-exit-output",
			"Fullscreen exit output",
			"Print the transcript or only a session resume hint when exiting fullscreen mode",
			config.fullscreen_exit_output.as_str(),
			&["transcript", "resume-hint"],
		));
		items.push(simple_item(
			"fullscreen-scrollbar",
			"Fullscreen scrollbar",
			"Scrollbar behavior in fullscreen mode; has no effect in regular mode",
			config.fullscreen_scrollbar.as_str(),
			&["auto", "always", "hidden"],
		));
		items.push(simple_item(
			"fullscreen-copy-on-select",
			"Fullscreen copy on select",
			&format!(
				"Automatically copy selected text in fullscreen mode; disable to copy selections with {}",
				key_display_text("app.message.copy")
			),
			if config.fullscreen_copy_on_select {
				"true"
			} else {
				"false"
			},
			&["true", "false"],
		));
		let current_wheel = wheel_lines_string(config.fullscreen_wheel_scroll_lines);
		let mut wheel_numbers: Vec<i64> = vec![1, 2, 3, 5, 10];
		if let WheelScrollLines::Fixed(value) = config.fullscreen_wheel_scroll_lines {
			wheel_numbers.push(value.round() as i64);
		}
		wheel_numbers.sort();
		wheel_numbers.dedup();
		let wheel_values: Vec<String> = std::iter::once("auto".to_string())
			.chain(wheel_numbers.into_iter().map(|value| value.to_string()))
			.collect();
		let wheel_value_refs: Vec<&str> = wheel_values.iter().map(String::as_str).collect();
		items.push(simple_item(
			"fullscreen-wheel-scroll-lines",
			"Fullscreen wheel scrolling",
			"Lines per mouse-wheel event in fullscreen mode; 'auto' speeds up fast wheel spins where the terminal does not",
			current_wheel,
			&wheel_value_refs,
		));
		let theme_submenu: SubmenuFactory = {
			let available = config.available_themes.clone();
			let terminal_theme = config.terminal_theme;
			let callbacks_for_submenu = Rc::clone(&callbacks);
			Rc::new(move |current_value: &str, done: SubmenuDone| {
				Box::new(ThemeSubmenu::new(
					current_value.to_string(),
					terminal_theme,
					available.clone(),
					Rc::clone(&callbacks_for_submenu),
					done,
				)) as Box<dyn Component>
			})
		};
		items.push(SettingItem {
			id: "theme".into(),
			label: "Theme".into(),
			description: Some("Color theme for the interface".into()),
			current_value: current_theme,
			values: None,
			submenu: Some(theme_submenu),
		});

		let on_change_callbacks = Rc::clone(&callbacks);
		let on_cancel_callbacks = Rc::clone(&callbacks);
		let settings_list = SettingsList::new(
			items,
			10,
			get_settings_list_theme(),
			Box::new(move |id: &str, new_value: &str| {
				let mut cb = on_change_callbacks.borrow_mut();
				let boolean = new_value == "true";
				match id {
					"autocompact" => (cb.on_auto_compact_change)(boolean),
					"show-images" => (cb.on_show_images_change)(boolean),
					"image-width-cells" => (cb.on_image_width_cells_change)(new_value.parse().unwrap_or(60)),
					"auto-resize-images" => (cb.on_auto_resize_images_change)(boolean),
					"block-images" => (cb.on_block_images_change)(boolean),
					"skill-commands" => (cb.on_enable_skill_commands_change)(boolean),
					"steering-mode" => (cb.on_steering_mode_change)(parse_queue_mode(new_value)),
					"follow-up-mode" => (cb.on_follow_up_mode_change)(parse_queue_mode(new_value)),
					"transport" => (cb.on_transport_change)(parse_transport(new_value)),
					"share-destination" => (cb.on_session_share_destination_change)(parse_share_destination(new_value)),
					"http-idle-timeout" => {
						if let Some(choice) = HTTP_IDLE_TIMEOUT_CHOICES
							.iter()
							.find(|choice| choice.label == new_value)
						{
							(cb.on_http_idle_timeout_ms_change)(choice.timeout_ms);
						}
					}
					"cache-warming-mode" => {
						if let Some(mode) = CacheWarmingMode::parse(new_value) {
							(cb.on_cache_warming_mode_change)(mode);
						}
					}
					"hide-thinking" => (cb.on_hide_thinking_block_change)(boolean),
					"mermaid-rendering" => (cb.on_mermaid_rendering_mode_change)(parse_mermaid(new_value)),
					"show-link-urls" => (cb.on_show_link_urls_change)(boolean),
					"collapse-changelog" => (cb.on_collapse_changelog_change)(boolean),
					"quiet-startup" => (cb.on_quiet_startup_change)(parse_quiet_startup(new_value)),
					"default-project-trust" => {
						if let Some(trust) = parse_default_project_trust(new_value) {
							(cb.on_default_project_trust_change)(trust);
						}
					}
					"double-escape-action" => (cb.on_double_escape_action_change)(new_value.to_string()),
					"tree-filter-mode" => (cb.on_tree_filter_mode_change)(new_value.to_string()),
					"show-hardware-cursor" => (cb.on_show_hardware_cursor_change)(boolean),
					"editor-padding" => (cb.on_editor_padding_x_change)(new_value.parse().unwrap_or(0)),
					"output-padding" => (cb.on_output_pad_change)(if new_value == "0" { 0 } else { 1 }),
					"autocomplete-max-visible" => {
						(cb.on_autocomplete_max_visible_change)(new_value.parse().unwrap_or(3))
					}
					"clear-on-shrink" => (cb.on_clear_on_shrink_change)(boolean),
					"terminal-progress" => (cb.on_show_terminal_progress_change)(boolean),
					"tui-mode" => (cb.on_tui_mode_change)(parse_tui_mode(new_value)),
					"fullscreen-exit-output" => {
						(cb.on_fullscreen_exit_output_change)(parse_fullscreen_exit_output(new_value))
					}
					"fullscreen-scrollbar" => (cb.on_fullscreen_scrollbar_change)(parse_scrollbar(new_value)),
					"fullscreen-copy-on-select" => (cb.on_fullscreen_copy_on_select_change)(boolean),
					"fullscreen-wheel-scroll-lines" => {
						(cb.on_fullscreen_wheel_scroll_lines_change)(parse_wheel_lines(new_value))
					}
					"theme" => (cb.on_theme_change)(new_value.to_string()),
					_ => {}
				}
			}),
			Box::new(move || (on_cancel_callbacks.borrow_mut().on_cancel)()),
			SettingsListOptions {
				enable_search: Some(true),
			},
		);
		let mut border = DynamicBorder::default();
		let mut bottom = DynamicBorder::default();
		let _ = (&mut border, &mut bottom);
		Self { settings_list }
	}

	pub fn get_settings_list(&self) -> &SettingsList {
		&self.settings_list
	}

	pub fn get_settings_list_mut(&mut self) -> &mut SettingsList {
		&mut self.settings_list
	}
}

impl Component for SettingsSelectorComponent {
	fn render(&mut self, width: usize) -> Vec<String> {
		let mut border = DynamicBorder::default();
		let mut bottom = DynamicBorder::default();
		let mut lines = border.render(width);
		lines.extend(self.settings_list.render(width));
		lines.extend(bottom.render(width));
		lines
	}

	fn handle_input(&mut self, data: &str) {
		self.settings_list.handle_input(data);
	}

	fn invalidate(&mut self) {
		self.settings_list.invalidate();
	}

	fn handle_mouse(&mut self, event: &rusty_tui::tui::TuiMouseEvent) -> Option<rusty_tui::tui::TuiMouseEventResult> {
		self.settings_list.handle_mouse(event)
	}

	fn captures_viewport_input(&self) -> bool {
		true
	}
}
