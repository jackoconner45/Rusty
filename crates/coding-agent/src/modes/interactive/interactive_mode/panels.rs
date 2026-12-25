//! Rendering helpers for the interactive mode: header, loaded resources, messages, and
//! session entries.

use std::cell::{Cell, RefCell};
use std::path::Path;
use std::rc::Rc;

use rusty_ai::model_schema::ModelThinkingLevel;
use rusty_ai::types::{AssistantMessage, ContentBlock, MessageContent, StopReason, Usage};
use rusty_tui::components::markdown::{DefaultTextStyle, Markdown, MarkdownTheme};
use rusty_tui::components::spacer::Spacer;
use rusty_tui::terminal_image::{get_capabilities, hyperlink};
use rusty_tui::tui::{Component, Container, TuiMouseEvent, TuiMouseEventResult, TuiMouseEventType};

use super::host::{SharedComponent, SharedContainer};
use super::*;
use crate::config::{APP_NAME, APP_TITLE, VERSION, get_agent_dir, get_changelog_path, uses_default_agent_dir};
use crate::core::agent_session::{AgentSession, parse_skill_block};
use crate::core::cache_stats::{CACHE_TTL_MS, CacheMiss, collect_cache_misses};
use crate::core::compaction::{
	AgentMessage, BranchSummaryMessage, CompactionSummaryMessage, CustomMessage, session_entry_to_context_messages,
};
use crate::core::diagnostics::{DiagnosticType, ResourceDiagnostic};
use crate::core::session_manager::SessionEntry;
use crate::core::tools::renderers::with_built_in_renderers;
use crate::modes::interactive::chat_viewport::{ChatViewportOptions, create_chat_viewport};
use crate::modes::interactive::components::assistant_message::AssistantMessageComponent;
use crate::modes::interactive::components::bash_execution::BashExecutionComponent;
use crate::modes::interactive::components::branch_summary_message::BranchSummaryMessageComponent;
use crate::modes::interactive::components::compacted_history_notice::CompactedHistoryNoticeComponent;
use crate::modes::interactive::components::compaction_summary_message::CompactionSummaryMessageComponent;
use crate::modes::interactive::components::custom_entry::CustomEntryComponent;
use crate::modes::interactive::components::custom_message::CustomMessageComponent;
use crate::modes::interactive::components::footer::format_tokens;
use crate::modes::interactive::components::keybinding_hints::{
	KeyTextFormatOptions, format_key_text, key_display_text, key_hint, key_text, raw_key_hint,
};
use crate::modes::interactive::components::markdown_transform::MarkdownTransformer;
use crate::modes::interactive::components::mermaid::{MermaidTransformerOptions, create_mermaid_markdown_transformer};
use crate::modes::interactive::components::rust_logo::{
	LOGO_HEIGHT, LOGO_WIDTH, rust_logo_lines, rust_wordmark, supports_rust_logo,
};
use crate::modes::interactive::components::skill_invocation_message::SkillInvocationMessageComponent;
use crate::modes::interactive::components::themed_text::ThemedText;
use crate::modes::interactive::components::tool_execution::{
	ToolExecutionComponent, ToolExecutionOptions, ToolExecutionResult,
};
use crate::modes::interactive::components::user_message::UserMessageComponent;
use crate::modes::interactive::theme::theme::{get_markdown_theme, theme};
use crate::utils::changelog::{get_new_entries, normalize_changelog_links, parse_changelog};
use crate::utils::paths::shorten_home_path;
use crate::utils::version_check::LatestPiRelease;

pub(super) const DEFAULT_HIDDEN_THINKING_LABEL: &str = "Thinking...";
pub(super) const DEFAULT_WORKING_MESSAGE: &str = "Working";

pub(super) fn now_ms() -> i64 {
	std::time::SystemTime::now()
		.duration_since(std::time::UNIX_EPOCH)
		.map(|duration| duration.as_millis() as i64)
		.unwrap_or(0)
}

/// Format a crash timestamp the way the terminal-side reference does (`Date#toLocaleString`).
#[allow(unsafe_code)]
pub(super) fn format_crash_time(timestamp: &str) -> String {
	let Some(ms) = crate::utils::time::parse_iso_ms(timestamp) else {
		return timestamp.to_string();
	};
	let seconds = ms.div_euclid(1000) as libc::time_t;
	let mut tm: libc::tm = unsafe { std::mem::zeroed() };
	#[cfg(windows)]
	let failed = unsafe { libc::localtime_s(&mut tm, &seconds) } != 0;
	#[cfg(not(windows))]
	let failed = unsafe { libc::localtime_r(&seconds, &mut tm) }.is_null();
	if failed {
		return timestamp.to_string();
	}
	let year = tm.tm_year + 1900;
	let month = tm.tm_mon + 1;
	let day = tm.tm_mday;
	let hour = tm.tm_hour;
	let minute = tm.tm_min;
	let second = tm.tm_sec;
	let locale = std::env::var("LC_ALL")
		.ok()
		.filter(|value| !value.is_empty())
		.or_else(|| std::env::var("LC_TIME").ok().filter(|value| !value.is_empty()))
		.or_else(|| std::env::var("LANG").ok().filter(|value| !value.is_empty()))
		.unwrap_or_default()
		.to_lowercase();
	if locale.starts_with("en_us") || locale.starts_with("en-us") {
		let (hour12, suffix) = {
			let hour = hour % 12;
			let hour = if hour == 0 { 12 } else { hour };
			(hour, if tm.tm_hour < 12 { "AM" } else { "PM" })
		};
		format!("{month}/{day}/{year}, {hour12}:{minute:02}:{second:02} {suffix}")
	} else {
		format!("{day:02}/{month:02}/{year:04}, {hour:02}:{minute:02}:{second:02}")
	}
}

#[derive(Clone, Copy)]
struct ReasoningDropKind {
	provider: &'static str,
	dropped_type: &'static str,
	singular: &'static str,
	plural: &'static str,
}

struct DroppedReasoning {
	kind: ReasoningDropKind,
	count: usize,
	reasons: Vec<String>,
}

fn get_dropped_reasoning(message: &AssistantMessage) -> Option<DroppedReasoning> {
	for diagnostic in message.diagnostics.as_deref().unwrap_or(&[]) {
		let kind = match diagnostic.diagnostic_type.as_str() {
			"anthropic_input_transformations" => ReasoningDropKind {
				provider: "Anthropic",
				dropped_type: "thinking_dropped",
				singular: "thinking block",
				plural: "thinking blocks",
			},
			"openai_input_transformations" => ReasoningDropKind {
				provider: "OpenAI",
				dropped_type: "reasoning",
				singular: "reasoning item",
				plural: "reasoning items",
			},
			_ => continue,
		};
		let Some(transformations) = diagnostic
			.details
			.as_ref()
			.and_then(|details| details.get("transformations"))
			.and_then(Value::as_array)
		else {
			continue;
		};
		let dropped: Vec<&Value> = transformations
			.iter()
			.filter(|item| item.get("type").and_then(Value::as_str) == Some(kind.dropped_type))
			.collect();
		if dropped.is_empty() {
			continue;
		}
		let count = dropped.len();
		let mut reasons = Vec::new();
		for item in dropped {
			if let Some(reason) = item.get("reason").and_then(Value::as_str)
				&& !reasons.iter().any(|existing| existing == reason)
			{
				reasons.push(reason.to_string());
			}
		}
		return Some(DroppedReasoning { kind, count, reasons });
	}
	None
}

fn quote_if_needed(value: &str) -> String {
	if !value.is_empty()
		&& value
			.chars()
			.all(|c| c.is_ascii_alphanumeric() || "_-./~:@".contains(c))
	{
		return value.to_string();
	}
	format!("'{}'", value.replace('\'', "'\\''"))
}

fn get_resume_args(session: &AgentSession) -> Option<Vec<String>> {
	let manager = session
		.session_manager
		.lock()
		.unwrap_or_else(|poisoned| poisoned.into_inner());
	if !manager.is_persisted() {
		return None;
	}
	let session_file = manager.get_session_file()?.to_string_lossy().into_owned();
	if !Path::new(&session_file).exists() {
		return None;
	}
	let mut args = vec![APP_NAME.to_string()];
	if !uses_default_agent_dir() {
		args.push("--agent-dir".to_string());
		args.push(get_agent_dir());
	}
	if let Some(custom_session_dir) = manager.get_custom_session_dir() {
		args.push("--session-dir".to_string());
		args.push(custom_session_dir.to_string());
	}
	// An ID only finds files in the session directory; a file opened from elsewhere is resumed by its path.
	let in_session_dir = Path::new(&session_file)
		.parent()
		.zip(manager.get_session_dir())
		.is_some_and(|(parent, dir)| paths_equal(&parent.to_string_lossy(), &dir.to_string_lossy()));
	args.push("--session".to_string());
	args.push(if in_session_dir {
		manager.get_session_id().to_string()
	} else {
		session_file
	});
	Some(args)
}

/// The resume command as shell text for the user to copy.
pub fn format_resume_command(session: &AgentSession) -> Option<String> {
	use std::io::IsTerminal;
	if !std::io::stdout().is_terminal() {
		return None;
	}
	get_resume_args(session).map(|args| {
		args.iter()
			.map(|arg| quote_if_needed(arg))
			.collect::<Vec<_>>()
			.join(" ")
	})
}

/// The command a terminal runs to bring this session back (OSC 7577).
pub(super) fn get_program_resume_command(
	session: &AgentSession,
	resume_flags: &[String],
) -> Option<rusty_tui::program_resume::ProgramResumeCommand> {
	let mut argv = get_resume_args(session)?;
	let cwd = {
		let manager = session
			.session_manager
			.lock()
			.unwrap_or_else(|poisoned| poisoned.into_inner());
		manager.get_cwd().to_string()
	};
	if !resume_flags.is_empty() {
		let current = std::env::current_dir()
			.map(|dir| dir.to_string_lossy().into_owned())
			.unwrap_or_default();
		if !paths_equal(&cwd, &current) {
			return None;
		}
	}
	argv.extend(resume_flags.iter().cloned());
	Some(rusty_tui::program_resume::ProgramResumeCommand { argv, cwd: Some(cwd) })
}

/// Text with expandable collapsed/expanded variants.
pub(crate) struct ExpandableText {
	pub state: Rc<Cell<bool>>,
	inner: ThemedText,
}

impl ExpandableText {
	pub fn new(
		get_collapsed: Box<dyn Fn() -> String>,
		get_expanded: Box<dyn Fn() -> String>,
		expanded: bool,
		padding_x: usize,
		padding_y: usize,
	) -> Self {
		let state = Rc::new(Cell::new(expanded));
		let collapsed: Rc<dyn Fn() -> String> = Rc::from(get_collapsed);
		let expanded_builder: Rc<dyn Fn() -> String> = Rc::from(get_expanded);
		let state_for_build = Rc::clone(&state);
		let inner = ThemedText::new(
			Box::new(move || {
				if state_for_build.get() {
					expanded_builder()
				} else {
					collapsed()
				}
			}),
			padding_x,
			padding_y,
		);
		Self { state, inner }
	}

	pub fn set_expanded(&mut self, expanded: bool) {
		self.state.set(expanded);
		self.inner.invalidate();
	}
}

impl Component for ExpandableText {
	fn render(&mut self, width: usize) -> Vec<String> {
		self.inner.render(width)
	}

	fn invalidate(&mut self) {
		self.inner.invalidate();
	}
}

/// Built-in header: key hints, with the logo's first two lines carrying the version and first hint.
/// Clicking the logo (the first two lines, after one column of padding) plays the 3D easter egg.
pub(crate) struct BuiltInHeader {
	inner: ExpandableText,
	on_logo_click: Option<Box<dyn FnMut(i64, i64)>>,
}

impl BuiltInHeader {
	pub fn set_expanded(&mut self, expanded: bool) {
		self.inner.set_expanded(expanded);
	}
}

impl Component for BuiltInHeader {
	fn render(&mut self, width: usize) -> Vec<String> {
		self.inner.render(width)
	}

	fn invalidate(&mut self) {
		self.inner.invalidate();
	}

	fn handle_mouse(&mut self, event: &TuiMouseEvent) -> Option<TuiMouseEventResult> {
		if event.event_type != TuiMouseEventType::Click
			|| event.y >= LOGO_HEIGHT as i32
			|| event.x < 1
			|| event.x > LOGO_WIDTH as i32
		{
			return None;
		}
		let Some(callback) = &mut self.on_logo_click else {
			return None;
		};
		callback((event.screen_x - event.x + 1) as i64, (event.screen_y - event.y) as i64);
		Some(TuiMouseEventResult::handled())
	}
}

impl InteractiveMode {
	pub(super) fn should_show_startup_header(&self) -> bool {
		let __session = self.session();
		let settings = __session
			.settings_manager
			.lock()
			.unwrap_or_else(|poisoned| poisoned.into_inner());
		self.options.verbose || settings.get_quiet_startup() != QuietStartup::All
	}

	pub(super) fn should_show_startup_details(&self) -> bool {
		let __session = self.session();
		let settings = __session
			.settings_manager
			.lock()
			.unwrap_or_else(|poisoned| poisoned.into_inner());
		self.options.verbose || settings.get_quiet_startup() == QuietStartup::Off
	}

	pub(super) fn get_startup_expansion_state(&self) -> bool {
		self.options.verbose || self.tool_output_expanded
	}

	pub(super) fn model_scope_notice(&self) -> Option<String> {
		let session = self.session();
		if !self.should_show_startup_details() {
			return None;
		}
		let scoped = session.get_scoped_models();
		if scoped.is_empty() {
			return None;
		}
		let model_list = scoped
			.iter()
			.map(|item| match &item.thinking_level {
				Some(level) => format!("{}:{}", item.model.id, thinking_level_name(*level)),
				None => item.model.id.clone(),
			})
			.collect::<Vec<_>>()
			.join(", ");
		let cycle_keys = self.keybindings.get_keys("app.model.cycleForward");
		let cycle_hint = if cycle_keys.is_empty() {
			String::new()
		} else {
			theme().fg(
				"muted",
				&format!(
					" ({} to cycle)",
					format_key_text(&cycle_keys.join("/"), KeyTextFormatOptions { capitalize: true })
				),
			)
		};
		Some(theme().fg("dim", &format!("Model scope: {model_list}{cycle_hint}")))
	}

	pub(super) fn show_fullscreen_model_scope_notice(&mut self) {
		if self.model_scope_notice().is_none() {
			return;
		}
		let session = self.session();
		let keybindings = self.keybindings.clone();
		let options = self.options.verbose;
		self.header_container.borrow_mut().add_child(Box::new(ThemedText::new(
			Box::new(move || model_scope_notice_for(&session, &keybindings, options)),
			1,
			0,
		)));
		self.header_container.borrow_mut().add_child(Box::new(Spacer::new(1.0)));
	}

	pub(super) fn render_builtin_header(&mut self) {
		let show_details = self.should_show_startup_details();
		let expanded = self.get_startup_expansion_state();
		let version = self.version.clone();
		let queue = Rc::clone(&self.commands);
		let expanded_instructions = {
			move || -> String {
				[
					key_hint("app.interrupt", "to interrupt"),
					key_hint("app.clear", "to clear"),
					raw_key_hint(&format!("{} twice", key_text("app.clear")), "to exit"),
					key_hint("app.exit", "to exit (empty)"),
					key_hint("app.suspend", "to suspend"),
					key_hint("tui.editor.deleteToLineEnd", "to delete to end"),
					key_hint("app.thinking.cycle", "to cycle thinking level"),
					raw_key_hint(
						&format!(
							"{}/{}",
							key_text("app.model.cycleForward"),
							key_text("app.model.cycleBackward")
						),
						"to cycle models",
					),
					key_hint("app.model.select", "to select model"),
					key_hint("app.tools.expand", "to expand tools"),
					key_hint("app.thinking.toggle", "to expand thinking"),
					key_hint("app.editor.external", "for external editor"),
					raw_key_hint("/", "for commands"),
					raw_key_hint("!", "to run bash"),
					raw_key_hint("!!", "to run bash (no context)"),
					key_hint("app.message.followUp", "to queue follow-up"),
					key_hint("app.message.dequeue", "to edit all queued messages"),
					key_hint("app.clipboard.pasteImage", "to paste files on macOS, images, or text"),
					raw_key_hint("drop files", "to attach"),
				]
				.join("\n")
			}
		};
		let compact_instructions = move || -> String {
			let parts = [
				key_hint("app.interrupt", "interrupt"),
				raw_key_hint(
					&format!("{}/{}", key_text("app.clear"), key_text("app.exit")),
					"clear/exit",
				),
				raw_key_hint("/", "commands"),
				raw_key_hint("!", "bash"),
				key_hint("app.tools.expand", "more"),
			];
			parts.join(theme().fg("muted", " · ").as_str())
		};
		let show_logo = supports_rust_logo();
		let compact_version = version.clone();
		let expanded_text = {
			let version = version.clone();
			move || {
				let onboarding = theme().fg(
					"dim",
					&format!(
						"{APP_TITLE} can explain its own features and look up its docs. Ask it how to use or extend {APP_TITLE}."
					),
				);
				format!(
					"{}\n\n{onboarding}",
					header_text(show_logo, &version, &expanded_instructions())
				)
			}
		};
		let collapsed = {
			move || {
				let details = if show_details { " and loaded resources" } else { "" };
				let compact_onboarding = theme().fg(
					"dim",
					&format!(
						"Press {} to show full startup help{details}.",
						key_text("app.tools.expand")
					),
				);
				let onboarding = theme().fg(
					"dim",
					&format!(
						"{APP_TITLE} can explain its own features and look up its docs. Ask it how to use or extend {APP_TITLE}."
					),
				);
				format!(
					"{}\n{compact_onboarding}\n\n{onboarding}",
					header_text(show_logo, &compact_version, &compact_instructions())
				)
			}
		};

		let on_logo_click: Option<Box<dyn FnMut(i64, i64)>> = if show_logo {
			let queue = Rc::clone(&queue);
			Some(Box::new(move |column, row| {
				queue.borrow_mut().push_back(UiCommand::PiLogoClick { column, row });
			}))
		} else {
			None
		};
		let header = Rc::new(RefCell::new(BuiltInHeader {
			inner: ExpandableText::new(Box::new(collapsed), Box::new(expanded_text), expanded, 1, 0),
			on_logo_click,
		}));
		self.builtin_header = Some(Rc::clone(&header));
		{
			let mut container = self.header_container.borrow_mut();
			container.clear();
			container.add_child(Box::new(Spacer::new(1.0)));
			container.add_child(Box::new(SharedComponent::new(header)));
			container.add_child(Box::new(Spacer::new(1.0)));
		}
	}

	pub(super) fn render_widgets(&mut self) {
		self.widget_container_above.borrow_mut().clear();
		self.widget_container_below.borrow_mut().clear();
		self.widget_container_above
			.borrow_mut()
			.add_child(Box::new(Spacer::new(1.0)));
	}

	pub(super) fn mount_interactive_tui(&mut self) {
		let __session = self.session();
		let tui_mode = __session
			.settings_manager
			.lock()
			.unwrap_or_else(|poisoned| poisoned.into_inner())
			.get_tui_mode();
		let fullscreen = self.bridge.fullscreen.get();
		// Base children in the TUI tree (focus lookup / regular-mode rendering).
		{
			let mut renderer = self.renderer.borrow_mut();
			renderer.add_child(Box::new(SharedContainer::new(Rc::clone(&self.document_container))));
			renderer.add_child(Box::new(SharedContainer::new(Rc::clone(
				&self.pending_messages_container,
			))));
			renderer.add_child(Box::new(SharedContainer::new(Rc::clone(&self.status_container))));
			renderer.add_child(Box::new(SharedContainer::new(Rc::clone(&self.widget_container_above))));
			renderer.add_child(Box::new(SharedContainer::new(Rc::clone(&self.editor_container))));
			renderer.add_child(Box::new(SharedContainer::new(Rc::clone(&self.widget_container_below))));
			renderer.add_child(Box::new(SharedContainer::new(Rc::clone(&self.footer_container))));
		}
		if fullscreen && !self.fullscreen_viewport_installed {
			let scrollbar = {
				let __session = self.session();
				let settings = __session
					.settings_manager
					.lock()
					.unwrap_or_else(|poisoned| poisoned.into_inner());
				match settings.get_fullscreen_scrollbar().as_str() {
					"always" => rusty_tui::components::scroll_view::ScrollViewScrollbar::Always,
					"hidden" | "never" | "off" => rusty_tui::components::scroll_view::ScrollViewScrollbar::Hidden,
					_ => rusty_tui::components::scroll_view::ScrollViewScrollbar::Auto,
				}
			};
			let viewport = create_chat_viewport(ChatViewportOptions {
				document: Box::new(SharedContainer::new(Rc::clone(&self.document_container))),
				pending_messages: Box::new(SharedContainer::new(Rc::clone(&self.pending_messages_container))),
				status: Box::new(SharedContainer::new(Rc::clone(&self.status_container))),
				editor: Box::new(SharedContainer::new(Rc::clone(&self.editor_container))),
				footer: Box::new(SharedContainer::new(Rc::clone(&self.footer_container))),
				widgets_above: Some(Box::new(SharedContainer::new(Rc::clone(&self.widget_container_above)))),
				widgets_below: Some(Box::new(SharedContainer::new(Rc::clone(&self.widget_container_below)))),
				scrollbar: Some(scrollbar),
				scrollbar_track_style: Some(Box::new(|text| theme().fg("scrollbarTrack", text))),
				scrollbar_thumb_style: Some(Box::new(|text| theme().fg("scrollbarThumb", text))),
			});
			self.transcript_scroll_view = Some(viewport.transcript);
			self.renderer
				.borrow_mut()
				.set_layout_root(Some(Box::new(viewport.root)));
			self.fullscreen_viewport_installed = true;
		}
		let _ = tui_mode;
		let queue = Rc::clone(&self.commands);
		self.renderer.borrow_mut().set_on_debug(Some(Box::new(move || {
			queue.borrow_mut().push_back(UiCommand::Debug);
		})));
		let queue = Rc::clone(&self.commands);
		self.renderer
			.borrow_mut()
			.set_suspend_signal_handler(Some(Box::new(move || {
				queue.borrow_mut().push_back(UiCommand::Suspend);
			})));
	}

	pub(super) fn show_loaded_resources(&mut self, force: bool, show_diagnostics_when_quiet: bool) {
		let session = self.session();
		let loaded = {
			let loader = session
				.resource_loader
				.lock()
				.unwrap_or_else(|poisoned| poisoned.into_inner());
			let skills = loader.get_skills();
			let prompts = loader.get_prompts();
			let themes = loader.get_themes();
			let system_prompt_source = loader.get_system_prompt_source();
			let append_sources = loader.get_append_system_prompt_sources();
			let agents_files = loader.get_agents_files();
			(
				skills,
				prompts,
				themes,
				system_prompt_source,
				append_sources,
				agents_files,
			)
		};
		let (skills_result, prompts_result, themes_result, system_prompt_source, append_sources, agents_files) = loaded;
		self.loaded_resources_container.borrow_mut().clear();

		let show_listing = force || self.should_show_startup_details();
		let show_diagnostics = show_listing || show_diagnostics_when_quiet;
		if !show_listing && !show_diagnostics {
			return;
		}
		let expanded = self.get_startup_expansion_state();
		self.expandable_texts.clear();
		let mut expandables: Vec<Weak<RefCell<ExpandableText>>> = Vec::new();
		let mut add_section = |container: &mut Container,
		                       collapsed: Box<dyn Fn() -> String>,
		                       expanded_body: Box<dyn Fn() -> String>,
		                       section_expanded: bool| {
			let component = Rc::new(RefCell::new(ExpandableText::new(
				collapsed,
				expanded_body,
				section_expanded,
				0,
				0,
			)));
			container.add_child(Box::new(SharedComponent::new(Rc::clone(&component))));
			container.add_child(Box::new(Spacer::new(1.0)));
			expandables.push(Rc::downgrade(&component));
		};

		if show_listing {
			let mut context_files: Vec<String> = Vec::new();
			if let Some(source) = &system_prompt_source {
				context_files.push(source.path.clone());
			}
			context_files.extend(append_sources.iter().map(|source| source.path.clone()));
			context_files.extend(agents_files.iter().map(|file| file.path.clone()));
			if !context_files.is_empty() {
				let files = context_files.clone();
				let collapsed = Box::new(move || {
					let labels: Vec<String> = files.iter().map(|path| shorten_home_path(path, None)).collect();
					format!(
						"{}\n{}",
						theme().fg("mdHeading", "[Context]"),
						theme().fg("dim", &format!("  {}", labels.join(", ")))
					)
				});
				let files = context_files.clone();
				let expanded_body = Box::new(move || {
					let lines = files
						.iter()
						.map(|path| theme().fg("dim", &format!("  {}", shorten_home_path(path, None))))
						.collect::<Vec<_>>()
						.join("\n");
					format!("{}\n{}", theme().fg("mdHeading", "[Context]"), lines)
				});
				let mut container = self.loaded_resources_container.borrow_mut();
				if !container.children.is_empty() {
					container.add_child(Box::new(Spacer::new(1.0)));
				}
				add_section(&mut container, collapsed, expanded_body, expanded);
			}
			if !skills_result.skills.is_empty() {
				let names: Vec<String> = skills_result.skills.iter().map(|skill| skill.name.clone()).collect();
				let paths: Vec<(String, String)> = skills_result
					.skills
					.iter()
					.map(|skill| (skill.name.clone(), shorten_home_path(&skill.file_path, None)))
					.collect();
				let collapsed = Box::new({
					let names = names.clone();
					move || {
						let mut sorted = names.clone();
						sorted.sort();
						format!(
							"{}\n{}",
							theme().fg("mdHeading", "[Skills]"),
							theme().fg("dim", &format!("  {}", sorted.join(", ")))
						)
					}
				});
				let expanded_body = Box::new(move || {
					let mut lines = vec![theme().fg("mdHeading", "[Skills]")];
					for (_, path) in &paths {
						lines.push(theme().fg("dim", &format!("  {path}")));
					}
					lines.join("\n")
				});
				let mut container = self.loaded_resources_container.borrow_mut();
				add_section(&mut container, collapsed, expanded_body, expanded);
			}
			let templates = session.get_prompt_templates();
			if !templates.is_empty() {
				let names: Vec<String> = templates.iter().map(|template| format!("/{}", template.name)).collect();
				let paths: Vec<(String, String)> = templates
					.iter()
					.map(|template| {
						(
							format!("/{}", template.name),
							shorten_home_path(&template.file_path, None),
						)
					})
					.collect();
				let collapsed = Box::new({
					let names = names.clone();
					move || {
						let mut sorted = names.clone();
						sorted.sort();
						format!(
							"{}\n{}",
							theme().fg("mdHeading", "[Prompts]"),
							theme().fg("dim", &format!("  {}", sorted.join(", ")))
						)
					}
				});
				let expanded_body = Box::new(move || {
					let mut lines = vec![theme().fg("mdHeading", "[Prompts]")];
					for (name, path) in &paths {
						lines.push(theme().fg("dim", &format!("  {name} {path}")));
					}
					lines.join("\n")
				});
				let mut container = self.loaded_resources_container.borrow_mut();
				add_section(&mut container, collapsed, expanded_body, expanded);
			}
		}

		if show_diagnostics {
			let mut container = self.loaded_resources_container.borrow_mut();
			let format_diagnostics = |diagnostics: &[ResourceDiagnostic]| -> String {
				let mut lines = Vec::new();
				for diagnostic in diagnostics {
					let color = if diagnostic.diagnostic_type == DiagnosticType::Error {
						"error"
					} else {
						"warning"
					};
					if let Some(path) = &diagnostic.path {
						lines.push(theme().fg(color, &format!("  {}", shorten_home_path(path, None))));
						lines.push(theme().fg(color, &format!("    {}", diagnostic.message)));
					} else {
						lines.push(theme().fg(color, &format!("  {}", diagnostic.message)));
					}
				}
				lines.join("\n")
			};
			let skill_diagnostics = skills_result.diagnostics.clone();
			if !skill_diagnostics.is_empty() {
				add_section(
					&mut container,
					Box::new({
						let diagnostics = skill_diagnostics.clone();
						move || {
							format!(
								"{}\n{}",
								theme().fg("warning", "[Skill warnings]"),
								format_diagnostics(&diagnostics)
							)
						}
					}),
					Box::new(move || {
						format!(
							"{}\n{}",
							theme().fg("warning", "[Skill warnings]"),
							format_diagnostics(&skill_diagnostics)
						)
					}),
					true,
				);
			}
			let prompt_diagnostics = prompts_result.diagnostics.clone();
			if !prompt_diagnostics.is_empty() {
				add_section(
					&mut container,
					Box::new({
						let diagnostics = prompt_diagnostics.clone();
						move || {
							format!(
								"{}\n{}",
								theme().fg("warning", "[Prompt conflicts]"),
								format_diagnostics(&diagnostics)
							)
						}
					}),
					Box::new(move || {
						format!(
							"{}\n{}",
							theme().fg("warning", "[Prompt conflicts]"),
							format_diagnostics(&prompt_diagnostics)
						)
					}),
					true,
				);
			}
			let theme_diagnostics = themes_result.diagnostics.clone();
			if !theme_diagnostics.is_empty() {
				add_section(
					&mut container,
					Box::new({
						let diagnostics = theme_diagnostics.clone();
						move || {
							format!(
								"{}\n{}",
								theme().fg("warning", "[Theme conflicts]"),
								format_diagnostics(&diagnostics)
							)
						}
					}),
					Box::new(move || {
						format!(
							"{}\n{}",
							theme().fg("warning", "[Theme conflicts]"),
							format_diagnostics(&theme_diagnostics)
						)
					}),
					true,
				);
			}
		}
		self.expandable_texts = expandables;
		self.loaded_resources_shown = true;
	}

	pub(super) fn render_project_trust_warning_if_needed(&mut self) {
		let session = self.session();
		let trusted = {
			let settings = session
				.settings_manager
				.lock()
				.unwrap_or_else(|poisoned| poisoned.into_inner());
			settings.is_project_trusted()
		};
		let cwd = session
			.session_manager
			.lock()
			.unwrap_or_else(|poisoned| poisoned.into_inner())
			.get_cwd()
			.to_string();
		if trusted || !crate::core::trust::has_trust_requiring_project_resources(&cwd) {
			return;
		}
		if !self.chat_container.borrow().children.is_empty() {
			self.chat_container.borrow_mut().add_child(Box::new(Spacer::new(1.0)));
		}
		self.chat_container.borrow_mut().add_child(Box::new(ThemedText::new(
			Box::new(move || {
				theme().fg(
					"warning",
					&format!(
						"This project is not trusted. Project {} resources and packages are ignored. Use /trust to save a trust decision, then restart {APP_NAME}.",
						crate::config::CONFIG_DIR_NAME
					),
				)
			}),
			1,
			0,
		)));
	}

	fn notice_enabled(&self, key: &str) -> bool {
		self.session()
			.settings_manager
			.lock()
			.unwrap_or_else(|poisoned| poisoned.into_inner())
			.get_notices()
			.get(key)
			.and_then(Value::as_bool)
			.unwrap_or(false)
	}

	pub(super) fn maybe_show_thinking_drop_notice(&mut self, message: &AssistantMessage) {
		if !self.notice_enabled("reasoningDrops") {
			return;
		}
		let Some(dropped) = get_dropped_reasoning(message) else {
			return;
		};
		let branch = {
			let session = self.session();
			let manager = session
				.session_manager
				.lock()
				.unwrap_or_else(|poisoned| poisoned.into_inner());
			manager.get_branch(None)
		};
		for entry in branch.iter().rev() {
			if entry.get("type").and_then(Value::as_str) != Some("message") {
				continue;
			}
			let Some(message) = entry.get("message").cloned() else {
				continue;
			};
			if message.get("role").and_then(Value::as_str) != Some("assistant") {
				continue;
			}
			if let Ok(previous_message) = serde_json::from_value::<AssistantMessage>(message)
				&& let Some(previous) = get_dropped_reasoning(&previous_message)
				&& previous.kind.dropped_type == dropped.kind.dropped_type
				&& dropped.count <= previous.count
			{
				return;
			}
			break;
		}
		let noun = if dropped.count == 1 {
			dropped.kind.singular
		} else {
			dropped.kind.plural
		};
		let reasons = if dropped.reasons.is_empty() {
			String::new()
		} else {
			format!(": {}", dropped.reasons.join(", "))
		};
		let text = format!(
			"{} dropped {} {}{} (details in session)",
			dropped.kind.provider, dropped.count, noun, reasons
		);
		let mut chat = self.chat_container.borrow_mut();
		chat.add_child(Box::new(Spacer::new(1.0)));
		chat.add_child(Box::new(ThemedText::new(
			Box::new(move || theme().fg("warning", &text)),
			1,
			0,
		)));
	}

	pub(super) fn maybe_show_cache_miss_notice(&mut self, message: &AssistantMessage) {
		if !self.notice_enabled("cacheMisses") {
			return;
		}
		let session = self.session();
		let entries = {
			let manager = session
				.session_manager
				.lock()
				.unwrap_or_else(|poisoned| poisoned.into_inner());
			manager.get_entries()
		};
		if let Some(miss) =
			crate::core::cache_stats::detect_cache_miss(&entries, message, session.model_runtime.as_ref())
		{
			self.add_cache_miss_notice(&miss);
		}
	}

	pub(super) fn add_cache_miss_notice(&mut self, miss: &CacheMiss) {
		if miss.missed_tokens < 20_000.0 && miss.missed_cost < 0.1 {
			return;
		}
		let cost = if miss.missed_cost >= 0.01 {
			format!(" (~${:.2})", miss.missed_cost)
		} else {
			String::new()
		};
		let re_billed = format!("{} tokens re-billed{cost}", format_tokens(miss.missed_tokens));
		let label = if miss.model_changed {
			String::from("Cache miss after model switch")
		} else if miss.idle_ms >= CACHE_TTL_MS {
			format!(
				"Cache miss after {}m idle",
				(miss.idle_ms as f64 / 60_000.0).round() as i64
			)
		} else {
			String::from("Cache miss")
		};
		let text = format!("{label}: {re_billed}");
		let mut chat = self.chat_container.borrow_mut();
		chat.add_child(Box::new(Spacer::new(1.0)));
		chat.add_child(Box::new(ThemedText::new(
			Box::new(move || theme().fg("warning", &text)),
			1,
			0,
		)));
	}

	pub(super) fn add_compaction_cost_notice(&mut self, kind: &str, usage: &Usage) {
		if !self.notice_enabled("compactionCosts") {
			return;
		}
		let tokens = usage.input + usage.output + usage.cache_read + usage.cache_write;
		let cost = if usage.cost.total >= 0.01 {
			format!(" (~${:.2})", usage.cost.total)
		} else {
			String::new()
		};
		let label = if kind == "compaction" {
			"Compaction"
		} else {
			"Branch summary"
		};
		let text = format!("{label}: {} tokens billed{cost}", format_tokens(tokens));
		let mut chat = self.chat_container.borrow_mut();
		chat.add_child(Box::new(Spacer::new(1.0)));
		chat.add_child(Box::new(ThemedText::new(
			Box::new(move || theme().fg("warning", &text)),
			1,
			0,
		)));
	}

	pub(super) fn render_kept_entries_below_notice(&mut self, entries: &[SessionEntry], tokens_before: f64) {
		let notice_id = {
			let mut chat = self.chat_container.borrow_mut();
			let spacer: Box<dyn Component> = Box::new(Spacer::new(1.0));
			let notice: Box<dyn Component> =
				Box::new(CompactedHistoryNoticeComponent::new(tokens_before, self.output_pad));
			let notice_id = component_id(notice.as_ref());
			chat.add_child(spacer);
			chat.add_child(notice);
			notice_id
		};
		self.render_session_entries(entries, false, false);
		let mut chat = self.chat_container.borrow_mut();
		let len = chat.children.len();
		if len >= 2 && component_id(chat.children[len - 1].as_ref()) == notice_id {
			chat.children.truncate(len - 2);
		}
	}

	pub(super) fn render_initial_messages(&mut self) {
		let __session = self.session();
		let entries = __session
			.session_manager
			.lock()
			.unwrap_or_else(|poisoned| poisoned.into_inner())
			.build_context_entries();
		self.render_session_entries(&entries, true, true);
		self.render_project_trust_warning_if_needed();
		let __session = self.session();
		let all_entries = __session
			.session_manager
			.lock()
			.unwrap_or_else(|poisoned| poisoned.into_inner())
			.get_entries();
		let compaction_count = all_entries
			.iter()
			.filter(|entry| entry.get("type").and_then(Value::as_str) == Some("compaction"))
			.count();
		if compaction_count > 0 {
			let times = if compaction_count == 1 {
				"1 time".to_string()
			} else {
				format!("{compaction_count} times")
			};
			self.show_status(&format!("Session compacted {times}"));
		}
	}

	pub(super) fn render_session_entries(
		&mut self,
		entries: &[SessionEntry],
		update_footer: bool,
		populate_history: bool,
	) {
		if self.bridge.fullscreen.get()
			&& let Ok(mut renderer) = self.renderer.try_borrow_mut()
		{
			renderer.reset_text_selection();
		}
		if update_footer {
			self.footer.borrow_mut().invalidate();
			self.update_editor_border_color();
		}
		self.pending_tools.clear();
		let cache_misses_by_entry: HashMap<String, CacheMiss> = if self.notice_enabled("cacheMisses") {
			let session = self.session();
			let all_entries = {
				let manager = session
					.session_manager
					.lock()
					.unwrap_or_else(|poisoned| poisoned.into_inner());
				manager.get_entries()
			};
			let misses = collect_cache_misses(&all_entries, session.model_runtime.as_ref());
			let mut by_entry = HashMap::new();
			for (index, miss) in misses {
				if let Some(id) = all_entries
					.get(index)
					.and_then(|entry| entry.get("id"))
					.and_then(Value::as_str)
				{
					by_entry.insert(id.to_string(), miss);
				}
			}
			by_entry
		} else {
			HashMap::new()
		};
		let mut rendered_pending: HashMap<String, Rc<RefCell<ToolExecutionComponent>>> = HashMap::new();
		for entry in entries {
			let entry_type = entry.get("type").and_then(Value::as_str).unwrap_or("");
			if entry_type == "usage" {
				if entry.get("kind").and_then(Value::as_str) == Some("cache_warm") {
					self.add_cache_warming_usage(entry);
				}
				continue;
			}
			if entry_type == "custom" {
				self.add_custom_entry_to_chat(entry);
				continue;
			}
			let id = entry.get("id").and_then(Value::as_str).map(str::to_string);
			let timestamp = entry.get("timestamp").and_then(Value::as_str).map(str::to_string);
			let messages = session_entry_to_context_messages(entry);
			let messages_len = messages.len();
			for message in messages {
				match &message {
					AgentMessage::Assistant(assistant) => {
						self.add_message_to_chat(&message, id.as_deref(), timestamp.as_deref(), false);
						for block in &assistant.content {
							let ContentBlock::ToolCall(call) = block else {
								continue;
							};
							let component =
								self.create_tool_component(&call.name, &call.id, Value::Object(call.arguments.clone()));
							if assistant.stop_reason == StopReason::Aborted
								|| assistant.stop_reason == StopReason::Error
							{
								let error_message = if assistant.stop_reason == StopReason::Aborted {
									let __session = self.session();
									let retry_attempt = __session.retry_attempt();
									if retry_attempt > 0 {
										format!(
											"Aborted after {retry_attempt} retry attempt{}",
											if retry_attempt > 1 { "s" } else { "" }
										)
									} else {
										"Operation aborted".to_string()
									}
								} else {
									assistant.error_message.clone().unwrap_or_else(|| "Error".to_string())
								};
								component.borrow_mut().update_result(
									ToolExecutionResult {
										content: vec![ContentBlock::text(error_message)],
										is_error: true,
										..Default::default()
									},
									false,
								);
							} else {
								rendered_pending.insert(call.id.clone(), component);
							}
						}
						if assistant.stop_reason != StopReason::Aborted
							&& assistant.stop_reason != StopReason::Error
							&& let Some(entry_id) = id.as_deref()
							&& let Some(miss) = cache_misses_by_entry.get(entry_id)
						{
							self.add_cache_miss_notice(miss);
						}
					}
					AgentMessage::ToolResult(result) => {
						if let Some(component) = rendered_pending.remove(&result.tool_call_id) {
							let content = result.content.clone();
							let is_error = result.is_error;
							let details = result.details.clone().unwrap_or(Value::Null);
							component.borrow_mut().update_result(
								ToolExecutionResult {
									content,
									details,
									is_error,
									duration_ms: None,
								},
								false,
							);
						}
					}
					AgentMessage::CompactionSummary(summary) => {
						self.chat_container.borrow_mut().add_child(Box::new(Spacer::new(1.0)));
						let component = CompactionSummaryMessageComponent::new(
							to_messages_compaction(summary),
							self.get_markdown_theme_with_settings(),
							self.output_pad,
							self.markdown_transformers(),
							id.clone(),
							timestamp.clone(),
						);
						self.chat_container.borrow_mut().add_child(Box::new(component));
					}
					AgentMessage::BranchSummary(summary) => {
						self.chat_container.borrow_mut().add_child(Box::new(Spacer::new(1.0)));
						let component = BranchSummaryMessageComponent::new(
							to_messages_branch(summary),
							self.get_markdown_theme_with_settings(),
							self.output_pad,
							self.markdown_transformers(),
							id.clone(),
							timestamp.clone(),
						);
						self.chat_container.borrow_mut().add_child(Box::new(component));
					}
					_ => {
						self.add_message_to_chat(&message, id.as_deref(), timestamp.as_deref(), populate_history);
					}
				}
			}
			if messages_len > 0
				&& (entry_type == "compaction" || entry_type == "branch_summary")
				&& let Some(usage) = entry
					.get("usage")
					.cloned()
					.and_then(|value| serde_json::from_value::<Usage>(value).ok())
			{
				self.add_compaction_cost_notice(entry_type, &usage);
			}
		}
		for (tool_call_id, component) in rendered_pending {
			self.pending_tools.insert(tool_call_id, component);
		}
		self.request_render();
	}

	pub fn add_message_to_chat(
		&mut self,
		message: &AgentMessage,
		message_id: Option<&str>,
		timestamp: Option<&str>,
		populate_history: bool,
	) {
		let message_id = message_id.map(str::to_string);
		let timestamp = timestamp.map(str::to_string);
		match message {
			AgentMessage::BashExecution(bash) => {
				let mut component = BashExecutionComponent::new(
					&bash.command,
					Rc::clone(&self.host),
					bash.exclude_from_context.unwrap_or(false),
					self.output_pad,
				);
				if !bash.output.is_empty() {
					component.append_output(&bash.output);
				}
				component.set_complete(
					bash.exit_code.map(|code| code as i32),
					bash.cancelled,
					None,
					bash.full_output_path.clone(),
					bash.full_output_error.clone(),
				);
				component.set_expanded(self.tool_output_expanded);
				self.chat_container.borrow_mut().add_child(Box::new(component));
			}
			AgentMessage::Custom(custom) => {
				if custom.display {
					let renderer = self
						.session()
						.extension_runner()
						.and_then(|runner| runner.message_renderer_functions().remove(&custom.custom_type));
					let component = CustomMessageComponent::new(
						to_messages_custom(custom),
						renderer,
						self.get_markdown_theme_with_settings(),
						self.output_pad,
						self.markdown_transformers(),
						message_id.clone(),
						timestamp.clone(),
					);
					let component = Rc::new(RefCell::new(component));
					self.chat_container
						.borrow_mut()
						.add_child(Box::new(SharedComponent::new(component)));
				}
			}
			AgentMessage::CompactionSummary(summary) => {
				self.chat_container.borrow_mut().add_child(Box::new(Spacer::new(1.0)));
				let component = CompactionSummaryMessageComponent::new(
					to_messages_compaction(summary),
					self.get_markdown_theme_with_settings(),
					self.output_pad,
					self.markdown_transformers(),
					message_id.clone(),
					timestamp.clone(),
				);
				self.chat_container.borrow_mut().add_child(Box::new(component));
			}
			AgentMessage::BranchSummary(summary) => {
				self.chat_container.borrow_mut().add_child(Box::new(Spacer::new(1.0)));
				let component = BranchSummaryMessageComponent::new(
					to_messages_branch(summary),
					self.get_markdown_theme_with_settings(),
					self.output_pad,
					self.markdown_transformers(),
					message_id.clone(),
					timestamp.clone(),
				);
				self.chat_container.borrow_mut().add_child(Box::new(component));
			}
			AgentMessage::System(_) => {}
			AgentMessage::User(user) => {
				let text_content = super::panels::get_user_message_text(&user.content);
				if text_content.is_empty() {
					return;
				}
				if !self.chat_container.borrow().children.is_empty() {
					self.chat_container.borrow_mut().add_child(Box::new(Spacer::new(1.0)));
				}
				if let Some(skill_block) = parse_skill_block(&text_content) {
					let component = SkillInvocationMessageComponent::new(
						skill_block.clone(),
						self.get_markdown_theme_with_settings(),
						self.output_pad,
						self.markdown_transformers(),
						message_id.clone(),
						timestamp.clone(),
					);
					self.chat_container.borrow_mut().add_child(Box::new(component));
					if let Some(user_message) = &skill_block.user_message {
						self.chat_container.borrow_mut().add_child(Box::new(Spacer::new(1.0)));
						let user_component = UserMessageComponent::with_options(
							user_message.clone(),
							self.get_markdown_theme_with_settings(),
							self.output_pad,
							self.markdown_transformers(),
							message_id.clone(),
							timestamp.clone(),
						);
						self.chat_container.borrow_mut().add_child(Box::new(user_component));
					}
				} else {
					let user_component = UserMessageComponent::with_options(
						text_content.clone(),
						self.get_markdown_theme_with_settings(),
						self.output_pad,
						self.markdown_transformers(),
						message_id.clone(),
						timestamp.clone(),
					);
					self.chat_container.borrow_mut().add_child(Box::new(user_component));
				}
				if populate_history {
					self.default_editor.borrow_mut().add_to_history(&text_content);
				}
			}
			AgentMessage::Assistant(assistant) => {
				let component = AssistantMessageComponent::with_options(
					Some(assistant.clone()),
					self.hide_thinking_block,
					self.get_markdown_theme_with_settings(),
					self.hidden_thinking_label.clone(),
					self.output_pad,
					self.markdown_transformers(),
					message_id.clone(),
					timestamp.clone(),
				);
				self.chat_container.borrow_mut().add_child(Box::new(component));
			}
			AgentMessage::ToolResult(_) => {}
		}
	}

	pub(super) fn add_custom_entry_to_chat(&mut self, entry: &SessionEntry) {
		let custom_type = entry
			.get("customType")
			.and_then(Value::as_str)
			.unwrap_or("")
			.to_string();
		let renderer = self
			.session()
			.extension_runner()
			.and_then(|runner| runner.entry_renderer_functions().remove(&custom_type));
		let Some(renderer) = renderer else {
			return;
		};
		let custom_entry = crate::modes::interactive::components::custom_entry::CustomEntry {
			custom_type,
			data: entry.get("data").cloned(),
		};
		let mut component = CustomEntryComponent::new(custom_entry, renderer, self.output_pad);
		component.set_expanded(self.tool_output_expanded);
		if !component.has_content() {
			return;
		}
		let mut chat = self.chat_container.borrow_mut();
		let index = self.streaming_widget_id.and_then(|id| {
			chat.children
				.iter()
				.position(|child| child.as_ref() as *const dyn Component as *const () as usize == id)
		});
		match index {
			Some(index) => chat.children.insert(index, Box::new(component)),
			None => chat.add_child(Box::new(component)),
		}
		drop(chat);
		self.request_render();
	}

	pub(super) fn create_tool_component(
		&mut self,
		tool_name: &str,
		tool_call_id: &str,
		args: Value,
	) -> Rc<RefCell<ToolExecutionComponent>> {
		let session = self.session();
		let base_renderers = session
			.get_tool_definition(tool_name)
			.and_then(|definition| with_built_in_renderers(tool_name, Some(definition.renderers())));
		let tool_definition = match session.extension_runner() {
			Some(runner) => runner
				.resolve_tool_renderers(tool_name, base_renderers.clone())
				.or(base_renderers),
			None => base_renderers,
		};
		let (show_images, image_width_cells) = {
			let settings = session
				.settings_manager
				.lock()
				.unwrap_or_else(|poisoned| poisoned.into_inner());
			(settings.get_show_images(), settings.get_image_width_cells() as f64)
		};
		let cwd = session
			.session_manager
			.lock()
			.unwrap_or_else(|poisoned| poisoned.into_inner())
			.get_cwd()
			.to_string();
		let mut component = ToolExecutionComponent::new(
			tool_name,
			tool_call_id,
			args,
			ToolExecutionOptions {
				show_images: Some(show_images),
				image_width_cells: Some(image_width_cells),
				output_pad: Some(self.output_pad),
			},
			tool_definition,
			Rc::clone(&self.host),
			cwd,
		);
		component.set_expanded(self.tool_output_expanded);
		let component = Rc::new(RefCell::new(component));
		self.chat_container
			.borrow_mut()
			.add_child(Box::new(SharedComponent::new(Rc::clone(&component))));
		self.tool_components.push(Rc::downgrade(&component));
		component
	}

	pub(super) fn get_markdown_theme_with_settings(&self) -> Option<MarkdownTheme> {
		let __session = self.session();
		let settings = __session
			.settings_manager
			.lock()
			.unwrap_or_else(|poisoned| poisoned.into_inner());
		let mut markdown = get_markdown_theme();
		markdown.code_block_indent = settings.get_code_block_indent();
		markdown.show_link_urls = settings.get_show_link_urls();
		Some(markdown)
	}

	pub(super) fn markdown_transformers(&self) -> Vec<MarkdownTransformer> {
		let __session = self.session();
		let settings = __session.settings_manager.clone();
		let mut transformers = vec![create_mermaid_markdown_transformer(MermaidTransformerOptions {
			get_mode: Rc::new(move || {
				settings
					.lock()
					.unwrap_or_else(|poisoned| poisoned.into_inner())
					.get_mermaid_rendering_mode()
			}),
			theme: Some(theme()),
		})];
		if let Some(runner) = __session.extension_runner() {
			transformers.extend(runner.markdown_transformer_functions());
		}
		transformers
	}

	pub(super) fn create_changelog_markdown(&self, markdown: &str, padding_x: usize, padding_y: usize) -> Markdown {
		self.create_changelog_markdown_with_style(markdown, padding_x, padding_y, None)
	}

	pub(super) fn create_changelog_markdown_with_style(
		&self,
		markdown: &str,
		padding_x: usize,
		padding_y: usize,
		default_text_style: Option<DefaultTextStyle>,
	) -> Markdown {
		let transform = crate::modes::interactive::components::markdown_transform::create_markdown_transform(
			"changelog",
			Rc::new(|| false),
			self.markdown_transformers(),
			None,
			None,
		);
		Markdown::with_style(
			markdown,
			padding_x,
			padding_y,
			self.get_markdown_theme_with_settings()
				.unwrap_or_else(get_markdown_theme),
			default_text_style,
			Some(rusty_tui::components::markdown::MarkdownOptions {
				transform: Some(transform),
				..Default::default()
			}),
		)
	}

	fn get_changelog_for_display(&self) -> Option<String> {
		let session = self.session();
		if !session.messages().is_empty() {
			return None;
		}
		let last_version = session
			.settings_manager
			.lock()
			.unwrap_or_else(|poisoned| poisoned.into_inner())
			.get_last_changelog_version();
		let entries = parse_changelog(Path::new(&get_changelog_path()));
		let set_version = || {
			let session = self.session();
			let mut settings = session
				.settings_manager
				.lock()
				.unwrap_or_else(|poisoned| poisoned.into_inner());
			settings.set_last_changelog_version(VERSION);
		};
		let Some(last_version) = last_version else {
			set_version();
			return None;
		};
		let Some(new_entries) = get_new_entries(&entries, &last_version) else {
			set_version();
			return None;
		};
		if new_entries.is_empty() {
			return None;
		}
		set_version();
		Some(
			new_entries
				.iter()
				.map(|entry| {
					let version = format!("{}.{}.{}", entry.major, entry.minor, entry.patch);
					normalize_changelog_links(&entry.content, &version)
				})
				.collect::<Vec<_>>()
				.join("\n\n"),
		)
	}

	pub(super) fn show_startup_notices_if_needed(&mut self) {
		if self.startup_notices_shown {
			return;
		}
		self.startup_notices_shown = true;
		let Some(changelog_markdown) = self.get_changelog_for_display() else {
			return;
		};
		let collapse = self
			.session()
			.settings_manager
			.lock()
			.unwrap_or_else(|poisoned| poisoned.into_inner())
			.get_collapse_changelog();
		let mut children: Vec<Box<dyn Component>> = Vec::new();
		if !self.chat_container.borrow().children.is_empty() {
			children.push(Box::new(Spacer::new(1.0)));
		}
		children.push(Box::new(
			crate::modes::interactive::components::dynamic_border::DynamicBorder::default(),
		));
		if collapse {
			let version = regex::Regex::new(r"##\s+\[?(\d+\.\d+\.\d+)]?")
				.ok()
				.and_then(|regex| regex.captures(&changelog_markdown))
				.map(|captures| captures[1].to_string())
				.unwrap_or_else(|| self.version.clone());
			let condensed = format!(
				"Updated to v{version}. Use {} to view full changelog.",
				theme().bold("/changelog")
			);
			children.push(Box::new(rusty_tui::components::text::Text::with_padding(
				condensed, 1, 0,
			)));
		} else {
			children.push(Box::new(ThemedText::new(
				Box::new(|| theme().bold(&theme().fg("accent", "What's New"))),
				1,
				0,
			)));
			children.push(Box::new(Spacer::new(1.0)));
			children.push(Box::new(self.create_changelog_markdown_with_style(
				changelog_markdown.trim(),
				1,
				0,
				None,
			)));
			children.push(Box::new(Spacer::new(1.0)));
		}
		children.push(Box::new(
			crate::modes::interactive::components::dynamic_border::DynamicBorder::default(),
		));
		{
			let mut chat = self.chat_container.borrow_mut();
			for child in children {
				chat.add_child(child);
			}
		}
		self.request_render();
	}

	pub(super) fn show_new_version_notification(&mut self, release: LatestPiRelease) {
		let version = release.version.clone();
		let note = release
			.note
			.as_deref()
			.map(str::trim)
			.filter(|note| !note.is_empty())
			.map(str::to_string);
		let update_instruction = {
			let version = version.clone();
			move || {
				format!(
					"{}{}",
					theme().fg("muted", &format!("New version {version} is available. Run ")),
					theme().fg("accent", &format!("{APP_NAME} update")),
				)
			}
		};
		let changelog_line = || {
			let url = "https://pi.dev/changelog";
			let text = theme().fg("accent", url);
			let link = if get_capabilities().hyperlinks {
				hyperlink(&text, url)
			} else {
				text
			};
			format!("{}{}", theme().fg("muted", "Changelog: "), link)
		};
		let warning_border = || {
			crate::modes::interactive::components::dynamic_border::DynamicBorder::new(Some(Box::new(|text| {
				theme().fg("warning", text)
			})))
		};
		let mut children: Vec<Box<dyn Component>> = vec![
			Box::new(Spacer::new(1.0)),
			Box::new(warning_border()),
			Box::new(ThemedText::new(
				Box::new(move || {
					format!(
						"{}\n{}",
						theme().bold(&theme().fg("warning", "Update Available")),
						update_instruction()
					)
				}),
				1,
				0,
			)),
		];
		if let Some(note) = note {
			children.push(Box::new(Spacer::new(1.0)));
			children.push(Box::new(self.create_changelog_markdown_with_style(
				&note,
				1,
				0,
				Some(DefaultTextStyle {
					color: Some(Box::new(|text| theme().fg("muted", text))),
					..Default::default()
				}),
			)));
			children.push(Box::new(Spacer::new(1.0)));
		}
		children.push(Box::new(ThemedText::new(Box::new(changelog_line), 1, 0)));
		children.push(Box::new(warning_border()));
		{
			let mut chat = self.chat_container.borrow_mut();
			for child in children {
				chat.add_child(child);
			}
		}
		self.request_render();
	}

	pub(super) fn update_pending_messages_display(&mut self) {
		self.pending_messages_container.borrow_mut().clear();
		for component in &self.pending_bash_components {
			self.pending_messages_container
				.borrow_mut()
				.add_child(Box::new(SharedComponent::new(Rc::clone(component))));
		}
		let session = self.session();
		let steering = session.get_steering_messages();
		let follow_up = session.get_follow_up_messages();
		let compaction_steering: Vec<String> = self
			.compaction_queued_messages
			.iter()
			.filter(|message| message.mode == "steer")
			.map(|message| message.text.clone())
			.collect();
		let compaction_follow_up: Vec<String> = self
			.compaction_queued_messages
			.iter()
			.filter(|message| message.mode == "followUp")
			.map(|message| message.text.clone())
			.collect();
		if !steering.is_empty()
			|| !follow_up.is_empty()
			|| !compaction_steering.is_empty()
			|| !compaction_follow_up.is_empty()
		{
			self.pending_messages_container
				.borrow_mut()
				.add_child(Box::new(Spacer::new(1.0)));
			for message in steering.iter().chain(compaction_steering.iter()) {
				self.pending_messages_container.borrow_mut().add_child(Box::new(
					rusty_tui::components::truncated_text::TruncatedText::new(
						theme().fg("dim", &format!("Steering: {message}")),
					),
				));
			}
			for message in follow_up.iter().chain(compaction_follow_up.iter()) {
				self.pending_messages_container.borrow_mut().add_child(Box::new(
					rusty_tui::components::truncated_text::TruncatedText::new(
						theme().fg("dim", &format!("Follow-up: {message}")),
					),
				));
			}
			let dequeue_hint = key_display_text("app.message.dequeue");
			self.pending_messages_container.borrow_mut().add_child(Box::new(
				rusty_tui::components::truncated_text::TruncatedText::new(
					theme().fg("dim", &format!("↳ {dequeue_hint} to edit all queued messages")),
				),
			));
		}
	}

	pub(super) fn flush_pending_bash_components(&mut self) {
		let pending = std::mem::take(&mut self.pending_bash_components);
		if pending.is_empty() {
			return;
		}
		self.pending_messages_container.borrow_mut().clear();
		for component in pending {
			self.chat_container
				.borrow_mut()
				.add_child(Box::new(SharedComponent::new(component)));
		}
		self.update_pending_messages_display();
	}
}

fn to_messages_compaction(summary: &CompactionSummaryMessage) -> crate::core::messages::CompactionSummaryMessage {
	crate::core::messages::CompactionSummaryMessage {
		role: "compactionSummary".to_string(),
		summary: summary.summary.clone(),
		tokens_before: summary.tokens_before,
		timestamp: summary.timestamp,
	}
}

fn to_messages_branch(summary: &BranchSummaryMessage) -> crate::core::messages::BranchSummaryMessage {
	crate::core::messages::BranchSummaryMessage {
		role: "branchSummary".to_string(),
		summary: summary.summary.clone(),
		from_id: summary.from_id.clone(),
		timestamp: summary.timestamp,
	}
}

fn to_messages_custom(custom: &CustomMessage) -> crate::core::messages::CustomMessage {
	crate::core::messages::CustomMessage {
		role: "custom".to_string(),
		custom_type: custom.custom_type.clone(),
		content: serde_json::to_value(&custom.content).unwrap_or(Value::Null),
		display: custom.display,
		details: custom.details.clone(),
		timestamp: custom.timestamp,
	}
}

fn thinking_level_name(level: ModelThinkingLevel) -> String {
	match level {
		ModelThinkingLevel::Off => "off",
		ModelThinkingLevel::Minimal => "minimal",
		ModelThinkingLevel::Low => "low",
		ModelThinkingLevel::Medium => "medium",
		ModelThinkingLevel::High => "high",
		ModelThinkingLevel::Xhigh => "xhigh",
		ModelThinkingLevel::Max => "max",
	}
	.to_string()
}

#[test]
fn rust_logo_header_keeps_its_two_lines_and_indents_hints_once() {
	crate::modes::interactive::theme::theme::init_theme(Some("dark"), false);
	let logo = rust_logo_lines();
	let collapsed = format!(
		"{}\ncompact onboarding\n\nonboarding",
		header_text(true, "1", "hint one\nhint two\nhint three")
	);
	let expanded = format!(
		"{}\n\nexpanded onboarding",
		header_text(true, "1", "hint one\nhint two\nhint three")
	);
	let mut header = BuiltInHeader {
		inner: ExpandableText::new(
			Box::new(move || collapsed.clone()),
			Box::new(move || expanded.clone()),
			false,
			1,
			0,
		),
		on_logo_click: Some(Box::new(|_, _| {})),
	};
	for (expanded, width) in [(false, 80), (false, 24), (true, 40)] {
		header.set_expanded(expanded);
		let lines = header.render(width);
		assert!(lines.len() >= 4);
		assert!(lines[0].starts_with(&format!(" {} ", logo[0])));
		assert!(lines[1].starts_with(&format!(" {} ", logo[1])));
		assert!(lines.iter().all(|line| rusty_tui::utils::visible_width(line) <= width));
	}
}

fn header_text(show_logo: bool, version: &str, hints: &str) -> String {
	let version = theme().fg("dim", &format!("v{version}"));
	if show_logo {
		let logo = rust_logo_lines();
		format!("{} {version}\n{} {hints}", logo[0], logo[1])
	} else {
		format!("{} {version}\n{hints}", rust_wordmark())
	}
}

fn model_scope_notice_for(
	session: &AgentSession,
	keybindings: &crate::core::keybindings::KeybindingsManager,
	verbose: bool,
) -> String {
	let should_details = {
		let settings = session
			.settings_manager
			.lock()
			.unwrap_or_else(|poisoned| poisoned.into_inner());
		verbose || settings.get_quiet_startup() == QuietStartup::Off
	};
	if !should_details {
		return String::new();
	}
	let scoped = session.get_scoped_models();
	if scoped.is_empty() {
		return String::new();
	}
	let model_list = scoped
		.iter()
		.map(|item| match &item.thinking_level {
			Some(level) => format!("{}:{}", item.model.id, thinking_level_name(*level)),
			None => item.model.id.clone(),
		})
		.collect::<Vec<_>>()
		.join(", ");
	let cycle_keys = keybindings.get_keys("app.model.cycleForward");
	let cycle_hint = if cycle_keys.is_empty() {
		String::new()
	} else {
		theme().fg(
			"muted",
			&format!(
				" ({} to cycle)",
				format_key_text(&cycle_keys.join("/"), KeyTextFormatOptions { capitalize: true })
			),
		)
	};
	theme().fg("dim", &format!("Model scope: {model_list}{cycle_hint}"))
}

pub(super) fn get_user_message_text(content: &MessageContent) -> String {
	match content {
		MessageContent::Text(text) => text.clone(),
		MessageContent::Blocks(blocks) => blocks
			.iter()
			.filter_map(|block| match block {
				ContentBlock::Text(text) => Some(text.text.clone()),
				_ => None,
			})
			.collect::<Vec<_>>()
			.join(""),
	}
}
