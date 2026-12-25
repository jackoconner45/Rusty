//! Port of `packages/coding-agent/src/modes/interactive/interactive-mode.ts` (core interactive mode).
//!
//! Extension UI/dialogs/widgets/custom components and runtime actions are bridged through
//! `extension_ui`; package-manager commands remain unsupported. Remaining port gaps are tracked in
//! `.coord/status/core.md`.

mod commands;
mod events;
mod extension_autocomplete;
mod extension_ui;
mod host;
mod panels;
mod selectors;

use std::cell::RefCell;
use std::collections::{HashMap, VecDeque};
use std::rc::{Rc, Weak};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, mpsc};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use rusty_ai::model_schema::ModelThinkingLevel;
use rusty_ai::types::{AssistantMessage, ImageContent, Model};
use rusty_tui::terminal::{ProcessTerminal, Terminal};
use rusty_tui::tui::{Component, Container, TuiStopOptions};
use rusty_tui::wheel_scroll::WheelScrollLines;
use serde_json::Value;

use crate::config::{APP_NAME, APP_TITLE, VERSION, get_agent_dir};
use crate::core::agent_session::{AgentSession, AgentSessionEvent, PromptOptions};
use crate::core::agent_session_runtime::{
	AgentSessionRuntime, AgentSessionRuntimeDiagnostic, ForkOptions, SwitchSessionOptions,
};
use crate::core::compaction::AgentMessage;
use crate::core::footer_data_provider::{BranchChangeSubscription, FooterDataProvider, ReadonlyFooterDataProvider};
use crate::core::keybindings::KeybindingsManager;
use crate::core::model_resolver::find_exact_model_reference_match;
use crate::core::settings_schema::{FullscreenExitOutput, QuietStartup, TuiMode};
use crate::modes::interactive::chat_viewport::SharedScrollView;
use crate::modes::interactive::components::assistant_message::AssistantMessageComponent;
use crate::modes::interactive::components::custom_editor::{CustomEditor, CustomEditorOptions};
use crate::modes::interactive::components::footer::FooterComponent;
use crate::modes::interactive::components::scoped_models_selector::ScopedModelsSelectorComponent;
use crate::modes::interactive::components::status_indicator::{
	IdleStatus, StatusIndicator, StatusIndicatorKind, WorkingStatusIndicator,
};
use crate::modes::interactive::components::themed_text::ThemedText;
use crate::modes::interactive::components::tool_execution::ToolExecutionComponent;
use crate::modes::interactive::components::trust_selector::TrustSelection;
use crate::modes::interactive::external_editor::{ExternalEditorResult, edit_in_external_editor_sync};
use crate::modes::interactive::interactive_mode::host::{
	HostBridge, InteractiveHost, SharedComponent, SharedContainer, ThemeUiBridge,
};
use crate::modes::interactive::model_catalog_refresh::refresh_model_catalogs;
use crate::modes::interactive::program_resume_reporter::ProgramResumeReporter;
use crate::modes::interactive::program_status_reporter::ProgramStatusReporter;
use crate::modes::interactive::theme::theme::{get_markdown_theme, on_theme_change, set_registered_themes, theme};
use crate::modes::interactive::theme::theme_controller::{
	InteractiveThemeController, InteractiveThemeControllerOptions, ThemeUi,
};
use crate::modes::interactive::tui_host::TuiHost;
use crate::modes::interactive::tui_renderer::{
	InteractiveTui, InteractiveTuiOptions, SharedTerminal, create_interactive_tui,
};
use crate::utils::image_convert::ensure_png_transcoder;
use crate::utils::paths::paths_equal;
use crate::utils::syntax_highlight::load_all_highlight_languages;
use crate::utils::tools_manager::{ToolStatus, ensure_tool};
use crate::utils::version_check::{LatestPiRelease, check_for_new_pi_version};
use tokio_util::sync::CancellationToken;

#[derive(Default)]
pub struct InteractiveModeOptions {
	pub migrated_providers: Vec<String>,
	pub startup_diagnostics: Vec<AgentSessionRuntimeDiagnostic>,
	pub model_fallback_message: Option<String>,
	pub auto_trust_on_reload_cwd: Option<String>,
	pub initial_message: Option<String>,
	pub initial_images: Vec<ImageContent>,
	pub initial_messages: Vec<String>,
	pub verbose: bool,
	pub tui_mode: Option<TuiMode>,
	pub initial_theme_setting: Option<String>,
	pub terminal: Option<Box<dyn Terminal>>,
	pub program_resume_token: Option<String>,
	pub program_resume_flags: Vec<String>,
}

pub(super) struct CompactionQueuedMessage {
	text: String,
	mode: &'static str,
}

#[derive(Debug, Clone)]
pub(super) enum EditorAction {
	Clear,
	CtrlD,
	Suspend,
	ThinkingCycle,
	ModelCycleForward,
	ModelCycleBackward,
	ModelSelect,
	ToolsExpand,
	ThinkingToggle,
	ExternalEditor,
	MessageCopy,
	FollowUp,
	Dequeue,
	SessionNew,
	SessionTree,
	SessionFork,
	SessionResume,
	PasteImage,
	Escape,
}

#[derive(Debug, Clone)]
pub(super) enum SettingsEvent {
	ShowImages(bool),
	ImageWidthCells(i64),
	EnableSkillCommands(bool),
	ModelThinkingLevel(String, String, ModelThinkingLevel),
	ModelThinkingLevelRemove(String, String),
	ThemeChange(String),
	ThemePreview(String),
	HideThinkingBlock(bool),
	MermaidRenderingMode(crate::core::settings_schema::MermaidRenderingMode),
	ShowLinkUrls(bool),
	EditorPaddingX(i64),
	OutputPad(i64),
	AutocompleteMaxVisible(i64),
	ClearOnShrink(bool),
	TuiMode(TuiMode),
	FullscreenScrollbar(rusty_tui::components::scroll_view::ScrollViewScrollbar),
	FullscreenCopyOnSelect(bool),
	FullscreenWheelScrollLines(WheelScrollLines),
	NoticeChange(String, bool),
}

pub(super) enum ScopedRefreshOutcome {
	Timeout,
	Failed(String),
	Completed(rusty_ai::models::ModelsRefreshResult),
}

#[allow(clippy::large_enum_variant)]
pub(super) enum UiCommand {
	StartupSubmit(String),
	PromptSubmit(String),
	Action(EditorAction),
	EditorChanged(bool),
	RightClickPaste,
	SelectorDone {
		token: u64,
	},
	ModelSelected {
		token: u64,
		model: Model,
		persist: bool,
	},
	ThinkingSelected {
		token: u64,
		level: ModelThinkingLevel,
		persist: bool,
	},
	UserMessageSelected {
		token: u64,
		entry_id: String,
	},
	TreeSelected {
		token: u64,
		entry_id: String,
	},
	TreeLabelChanged {
		entry_id: String,
		label: Option<String>,
	},
	TreeCopy(Option<String>),
	SessionSelected {
		token: u64,
		path: String,
	},
	ScopedModelsChanged {
		enabled_ids: Option<Vec<String>>,
		persist: bool,
	},
	TrustSelected {
		token: u64,
		selection: TrustSelection,
	},
	Settings(SettingsEvent),
	ShowError(String),
	ShowWarning(String),
	ShowNewVersion(LatestPiRelease),
	ShowStatus(String),
	RefreshModelCatalogs,
	InvalidateAndRender,
	Debug,
	Suspend,
	UpdateEditorBorderColor,
	ResetExtensionUI,
	ExtensionUi {
		method: String,
		args: Value,
		reply: mpsc::SyncSender<Result<Value, String>>,
	},
	ExtensionRuntimeAction {
		method: String,
		args: Value,
		reply: tokio::sync::oneshot::Sender<Result<Value, String>>,
	},
	ExtensionResourcesDiscovered {
		resources: crate::core::extensions::DiscoveredResources,
	},
	RebindSession {
		render_before_bind: bool,
	},
	PiLogoClick {
		column: i64,
		row: i64,
	},
}

pub(super) type CommandQueue = Rc<RefCell<VecDeque<UiCommand>>>;
pub(super) type CacheWarmingNotice = (Rc<RefCell<ThemedText>>, Rc<RefCell<f64>>, Option<String>);

fn component_id(component: &dyn Component) -> usize {
	component as *const dyn Component as *const () as usize
}

async fn tmux_show_value(option: &str) -> Option<String> {
	let mut command = tokio::process::Command::new("tmux");
	command
		.args(["show", "-gv", option])
		.stdin(std::process::Stdio::null())
		.stdout(std::process::Stdio::piped())
		.stderr(std::process::Stdio::null())
		.kill_on_drop(true);
	let child = command.spawn().ok()?;
	let output = tokio::time::timeout(Duration::from_secs(2), child.wait_with_output())
		.await
		.ok()?
		.ok()?;
	if !output.status.success() {
		return None;
	}
	Some(String::from_utf8_lossy(&output.stdout).trim().to_string())
}

async fn check_tmux_keyboard_setup() -> Option<String> {
	let _ = std::env::var("TMUX").ok().filter(|value| !value.is_empty())?;
	let (extended_keys, extended_keys_format) = tokio::join!(
		tmux_show_value("extended-keys"),
		tmux_show_value("extended-keys-format")
	);
	let extended_keys = extended_keys?;
	if extended_keys != "on" && extended_keys != "always" {
		return Some(String::from(
			"tmux extended-keys is off. Modified Enter keys may not work. Add `set -g extended-keys on` to ~/.tmux.conf and restart tmux.",
		));
	}
	if extended_keys_format.as_deref() == Some("xterm") {
		return Some(format!(
			"tmux extended-keys-format is xterm. {APP_TITLE} works best with csi-u. Add `set -g extended-keys-format csi-u` to ~/.tmux.conf and restart tmux."
		));
	}
	None
}

pub(super) fn now_seconds() -> f64 {
	SystemTime::now()
		.duration_since(UNIX_EPOCH)
		.map(|duration| duration.as_secs_f64())
		.unwrap_or(0.0)
}

const ANTHROPIC_SUBSCRIPTION_AUTH_WARNING: &str = "Anthropic subscription auth is active. Third-party harness usage draws from extra usage and is billed per token, not your Claude plan limits. Manage extra usage at https://claude.ai/settings/usage. Disable this warning in /settings.";

fn is_anthropic_subscription_auth_key(api_key: Option<&str>) -> bool {
	api_key.is_some_and(|key| key.starts_with("sk-ant-oat"))
}

pub struct InteractiveMode {
	pub(super) runtime: AgentSessionRuntime,
	pub(super) options: InteractiveModeOptions,
	pub(super) renderer: Rc<RefCell<InteractiveTui>>,
	pub(super) bridge: Rc<HostBridge>,
	pub(super) host: Rc<dyn TuiHost>,
	pub(super) terminal: SharedTerminal,
	pub(super) theme_controller: InteractiveThemeController,
	pub(super) commands: CommandQueue,
	pub(super) keybindings: KeybindingsManager,
	pub(super) header_container: Rc<RefCell<Container>>,
	pub(super) loaded_resources_container: Rc<RefCell<Container>>,
	pub(super) chat_container: Rc<RefCell<Container>>,
	pub(super) document_container: Rc<RefCell<Container>>,
	pub(super) pending_messages_container: Rc<RefCell<Container>>,
	pub(super) status_container: Rc<RefCell<Container>>,
	pub(super) widget_container_above: Rc<RefCell<Container>>,
	pub(super) widget_container_below: Rc<RefCell<Container>>,
	pub(super) extension_widgets: Vec<(String, Vec<String>, String)>,
	pub(super) editor_container: Rc<RefCell<Container>>,
	pub(super) footer_container: Rc<RefCell<Container>>,
	pub(super) default_editor: Rc<RefCell<CustomEditor>>,
	pub(super) editor_component_id: Option<usize>,
	pub(super) footer: Rc<RefCell<FooterComponent>>,
	pub(super) footer_data: Arc<FooterDataProvider>,
	pub(super) tool_components: Vec<Weak<RefCell<ToolExecutionComponent>>>,
	pub(super) assistant_components: Vec<Weak<RefCell<AssistantMessageComponent>>>,
	pub(super) streaming_widget_id: Option<usize>,
	pub(super) transcript_scroll_view: Option<SharedScrollView>,
	pub(super) _branch_subscription: Option<BranchChangeSubscription>,
	pub(super) is_initialized: bool,
	pub(super) version: String,
	pub(super) tool_output_expanded: bool,
	pub(super) hide_thinking_block: bool,
	pub(super) output_pad: usize,
	pub(super) hidden_thinking_label: String,
	pub(super) working_message: Option<String>,
	pub(super) working_visible: bool,
	pub(super) working_indicator_options: Option<rusty_tui::components::loader::LoaderIndicatorOptions>,
	pub(super) extension_header_active: bool,
	pub(super) extension_footer_active: bool,
	pub(super) extension_footer_factory: Option<u64>,
	pub(super) editor_component_factory: Option<u64>,
	pub(super) autocomplete_factories: Vec<u64>,
	pub(super) extension_terminal_input_listeners: Vec<(u64, u64)>,
	pub(super) extension_overlay_handles: Vec<rusty_tui::tui::OverlayHandle>,
	pub(super) active_status_indicator: Option<StatusIndicator>,
	pub(super) active_working_indicator_embedded: bool,
	pub(super) idle_status: IdleStatus,
	pub(super) streaming_component: Option<Rc<RefCell<AssistantMessageComponent>>>,
	pub(super) streaming_message: Option<AssistantMessage>,
	pub(super) pending_tools: HashMap<String, Rc<RefCell<ToolExecutionComponent>>>,
	pub(super) compaction_queued_messages: Vec<CompactionQueuedMessage>,
	pub(super) is_bash_mode: bool,
	pub(super) bash_component: Option<Rc<RefCell<BashExecutionComponent>>>,
	pub(super) last_sigint_time: f64,
	pub(super) last_escape_time: f64,
	pub(super) managed_tool_status_started: bool,
	pub(super) selector_token: u64,
	pub(super) active_selector_token: Option<u64>,
	pub(super) active_selector_dispose: Option<Box<dyn FnMut()>>,
	pub(super) program_status: ProgramStatusReporter,
	pub(super) program_resume: Option<ProgramResumeReporter>,
	pub(super) unsubscribe_id: Option<u64>,
	pub(super) event_receiver: mpsc::Receiver<AgentSessionEvent>,
	pub(super) shutdown: Arc<AtomicBool>,
	pub(super) signal_shutdown: Arc<AtomicBool>,
	pub(super) shutdown_requested: bool,
	pub(super) is_shutting_down: bool,
	pub(super) retry_escape_active: bool,
	pub(super) compaction_escape_active: bool,
	pub(super) auto_trust_on_reload_cwd: Option<String>,
	pub(super) bug_report_hint_shown: bool,
	pub(super) install_change_warning_shown: bool,
	pub(super) entries_rendered_by_boundary_compaction: std::collections::HashSet<String>,
	pub(super) anthropic_subscription_warning_shown: bool,
	pub(super) pending_bash_components: Vec<Rc<RefCell<BashExecutionComponent>>>,
	pub(super) skill_commands: HashMap<String, String>,
	pub(super) scoped_models_selector: Option<Rc<RefCell<ScopedModelsSelectorComponent>>>,
	pub(super) scoped_models_refresh_cancel: Option<tokio_util::sync::CancellationToken>,
	pub(super) scoped_models_refresh_receiver: Option<mpsc::Receiver<ScopedRefreshOutcome>>,
	pub(super) scoped_models_enabled_ids: Option<Vec<String>>,
	pub(super) scoped_models_selection_changed: bool,
	pub(super) scoped_models_initially_scoped: bool,
	pub(super) last_status_message: Rc<RefCell<String>>,
	pub(super) last_status_spacer_id: Option<usize>,
	pub(super) last_status_text: Option<Rc<RefCell<ThemedText>>>,
	pub(super) last_status_text_id: Option<usize>,
	pub(super) builtin_header: Option<Rc<RefCell<panels::BuiltInHeader>>>,
	pub(super) expandable_texts: Vec<Weak<RefCell<panels::ExpandableText>>>,
	pub(super) cache_warming_notice: Option<CacheWarmingNotice>,
	pub(super) cache_warming_notice_id: Option<usize>,
	pub(super) active_status_indicator_kind: Option<StatusIndicatorKind>,
	pub(super) fullscreen_viewport_installed: bool,
	pub(super) loaded_resources_shown: bool,
	pub(super) startup_notices_shown: bool,
	pub(super) fd_path: Option<String>,
	pub(super) remote_commands: Arc<Mutex<mpsc::Sender<UiCommand>>>,
	pub(super) remote_command_receiver: mpsc::Receiver<UiCommand>,
}

// Use the bash execution component through a shared wrapper type alias for readability.
pub(super) type BashExecutionComponent = crate::modes::interactive::components::bash_execution::BashExecutionComponent;

impl InteractiveMode {
	// Root runtime hook APIs take Arc despite the callbacks capturing interactive-thread Rc queues.
	#[allow(clippy::arc_with_non_send_sync)]
	pub fn new(mut runtime: AgentSessionRuntime, mut options: InteractiveModeOptions) -> Self {
		let session = runtime.session().clone();
		let (
			tui_mode,
			show_hardware_cursor,
			editor_padding_x,
			autocomplete_max_visible,
			copy_on_select,
			wheel_scroll_lines,
		) = {
			let settings = session
				.settings_manager
				.lock()
				.unwrap_or_else(|poisoned| poisoned.into_inner());
			let tui_mode = options.tui_mode.unwrap_or_else(|| settings.get_tui_mode());
			let wheel_scroll_lines = match settings.get_fullscreen_wheel_scroll_lines() {
				Value::Number(number) => number
					.as_f64()
					.map(WheelScrollLines::Fixed)
					.unwrap_or(WheelScrollLines::Auto),
				_ => WheelScrollLines::Auto,
			};
			(
				tui_mode,
				settings.get_show_hardware_cursor(),
				settings.get_editor_padding_x().max(0) as usize,
				settings.get_autocomplete_max_visible().max(1) as usize,
				settings.get_fullscreen_copy_on_select(),
				wheel_scroll_lines,
			)
		};
		options.tui_mode = Some(tui_mode);

		let commands: CommandQueue = Rc::new(RefCell::new(VecDeque::new()));
		let shared_terminal = SharedTerminal::new(
			options
				.terminal
				.take()
				.unwrap_or_else(|| Box::new(ProcessTerminal::new()) as Box<dyn Terminal>),
		);
		let bridge = Rc::new(HostBridge::new(shared_terminal.clone()));
		bridge.fullscreen.set(tui_mode == TuiMode::Fullscreen);
		let on_right_click_paste = {
			let queue = Rc::clone(&commands);
			Box::new(move || queue.borrow_mut().push_back(UiCommand::RightClickPaste))
		};
		let renderer = Rc::new(RefCell::new(create_interactive_tui(InteractiveTuiOptions {
			tui_mode,
			show_hardware_cursor,
			log_directory: get_agent_dir(),
			terminal: Some(shared_terminal.boxed()),
			on_right_click_paste: Some(on_right_click_paste),
			fullscreen_copy_on_select: Some(copy_on_select),
			fullscreen_wheel_scroll_lines: Some(wheel_scroll_lines),
		})));
		let host: Rc<dyn TuiHost> = Rc::new(InteractiveHost {
			bridge: Rc::clone(&bridge),
		});
		let theme_ui: Rc<dyn ThemeUi> = Rc::new(ThemeUiBridge {
			renderer: Rc::downgrade(&renderer),
			bridge: Rc::clone(&bridge),
		});

		let header_container = Rc::new(RefCell::new(Container::new()));
		let loaded_resources_container = Rc::new(RefCell::new(Container::new()));
		let chat_container = Rc::new(RefCell::new(Container::new()));
		let document_container = Rc::new(RefCell::new(Container::new()));
		{
			let mut document = document_container.borrow_mut();
			document.add_child(Box::new(SharedContainer::new(Rc::clone(&header_container))));
			document.add_child(Box::new(SharedContainer::new(Rc::clone(&loaded_resources_container))));
			document.add_child(Box::new(SharedContainer::new(Rc::clone(&chat_container))));
		}
		let pending_messages_container = Rc::new(RefCell::new(Container::new()));
		let status_container = Rc::new(RefCell::new(Container::new()));
		let widget_container_above = Rc::new(RefCell::new(Container::new()));
		let widget_container_below = Rc::new(RefCell::new(Container::new()));
		let editor_container = Rc::new(RefCell::new(Container::new()));
		let footer_container = Rc::new(RefCell::new(Container::new()));

		let keybindings = KeybindingsManager::create(None);
		rusty_tui::keybindings::set_keybindings(keybindings.tui_manager());
		let default_editor = Rc::new(RefCell::new(CustomEditor::new(
			keybindings.clone(),
			Some(CustomEditorOptions {
				padding_x: Some(editor_padding_x),
				autocomplete_max_visible: Some(autocomplete_max_visible),
				embed_working_status: true,
			}),
		)));
		let editor_component_id = {
			let wrapper: Box<dyn Component> = Box::new(SharedComponent::new(Rc::clone(&default_editor)));
			let id = component_id(wrapper.as_ref());
			editor_container.borrow_mut().add_child(wrapper);
			Some(id)
		};

		let cwd = session
			.session_manager
			.lock()
			.unwrap_or_else(|poisoned| poisoned.into_inner())
			.get_cwd()
			.to_string();
		let footer_data = Arc::new(FooterDataProvider::new(&cwd));
		let footer_data_trait: Arc<dyn ReadonlyFooterDataProvider> =
			Arc::clone(&footer_data) as Arc<dyn ReadonlyFooterDataProvider>;
		let mut footer_component = FooterComponent::new(session.clone(), footer_data_trait);
		footer_component.set_auto_compact_enabled(session.auto_compaction_enabled());
		let footer = Rc::new(RefCell::new(footer_component));
		footer_container
			.borrow_mut()
			.add_child(Box::new(SharedComponent::new(Rc::clone(&footer))));

		let (hide_thinking_block, output_pad) = {
			let settings = session
				.settings_manager
				.lock()
				.unwrap_or_else(|poisoned| poisoned.into_inner());
			(
				settings.get_hide_thinking_block(),
				settings.get_output_pad().max(0) as usize,
			)
		};
		let themes = session
			.resource_loader
			.lock()
			.unwrap_or_else(|poisoned| poisoned.into_inner())
			.get_themes()
			.themes;
		set_registered_themes(themes);
		let theme_controller = {
			let settings = Arc::clone(&session.settings_manager);
			let queue_error = Rc::clone(&commands);
			let queue_changed = Rc::clone(&commands);
			InteractiveThemeController::new(
				theme_ui,
				InteractiveThemeControllerOptions {
					get_theme_setting: Box::new(move || {
						settings
							.lock()
							.unwrap_or_else(|poisoned| poisoned.into_inner())
							.get_theme_setting()
					}),
					show_error: Box::new(move |message| {
						queue_error.borrow_mut().push_back(UiCommand::ShowError(message))
					}),
					on_changed: Box::new(move || {
						queue_changed.borrow_mut().push_back(UiCommand::UpdateEditorBorderColor)
					}),
					initial_theme_setting: options.initial_theme_setting.clone(),
				},
			)
		};

		// Runtime replacement hooks route through the interactive run loop.
		{
			let queue = Rc::clone(&commands);
			runtime.set_before_session_invalidate(Some(Arc::new(move || {
				queue.borrow_mut().push_back(UiCommand::ResetExtensionUI);
			})));
			let queue = Rc::clone(&commands);
			runtime.set_rebind_session(Some(Arc::new(move |_session: AgentSession| {
				let queue = Rc::clone(&queue);
				Box::pin(async move {
					queue.borrow_mut().push_back(UiCommand::RebindSession {
						render_before_bind: true,
					});
					Ok(())
				})
			})));
		}

		let (remote_sender, remote_command_receiver) = mpsc::channel::<UiCommand>();
		let remote_commands = Arc::new(Mutex::new(remote_sender));
		let (event_sender, event_receiver) = mpsc::channel::<AgentSessionEvent>();
		let event_sender = Arc::new(Mutex::new(event_sender));
		let unsubscribe_id = Some(session.subscribe(Box::new(move |event| {
			if let Ok(sender) = event_sender.lock() {
				let _ = sender.send(event);
			}
		})));

		let session_manager = Arc::clone(&session.session_manager);
		let program_status = ProgramStatusReporter::new(
			Rc::clone(&host),
			Box::new(move || {
				session_manager
					.lock()
					.unwrap_or_else(|poisoned| poisoned.into_inner())
					.get_session_name()
			}),
		);
		let program_resume = options.program_resume_token.clone().map(|token| {
			let session = session.clone();
			let flags = options.program_resume_flags.clone();
			ProgramResumeReporter::new(
				token,
				Rc::clone(&host),
				Box::new(move || panels::get_program_resume_command(&session, &flags)),
			)
		});

		let auto_trust_on_reload_cwd = options.auto_trust_on_reload_cwd.clone();
		let version = VERSION.to_string();
		let default_editor_rc = Rc::clone(&default_editor);
		let footer_rc = Rc::clone(&footer);
		let footer_data_arc = Arc::clone(&footer_data);

		Self {
			runtime,
			options,
			renderer,
			bridge,
			host,
			terminal: shared_terminal,
			theme_controller,
			commands,
			keybindings,
			header_container,
			loaded_resources_container,
			chat_container,
			document_container,
			pending_messages_container,
			status_container,
			widget_container_above,
			widget_container_below,
			extension_widgets: Vec::new(),
			editor_container,
			footer_container,
			default_editor: default_editor_rc,
			editor_component_id,
			footer: footer_rc,
			footer_data: footer_data_arc,
			tool_components: Vec::new(),
			assistant_components: Vec::new(),
			streaming_widget_id: None,
			transcript_scroll_view: None,
			_branch_subscription: None,
			is_initialized: false,
			version,
			tool_output_expanded: false,
			hide_thinking_block,
			output_pad,
			hidden_thinking_label: panels::DEFAULT_HIDDEN_THINKING_LABEL.to_string(),
			working_message: None,
			working_visible: true,
			working_indicator_options: None,
			extension_header_active: false,
			extension_footer_active: false,
			extension_footer_factory: None,
			editor_component_factory: None,
			autocomplete_factories: Vec::new(),
			extension_terminal_input_listeners: Vec::new(),
			extension_overlay_handles: Vec::new(),
			active_status_indicator: None,
			active_working_indicator_embedded: false,
			idle_status: IdleStatus,
			streaming_component: None,
			streaming_message: None,
			pending_tools: HashMap::new(),
			compaction_queued_messages: Vec::new(),
			is_bash_mode: false,
			bash_component: None,
			last_sigint_time: 0.0,
			last_escape_time: 0.0,
			managed_tool_status_started: false,
			selector_token: 0,
			active_selector_token: None,
			active_selector_dispose: None,
			program_status,
			program_resume,
			unsubscribe_id,
			event_receiver,
			shutdown: Arc::new(AtomicBool::new(false)),
			signal_shutdown: Arc::new(AtomicBool::new(false)),
			shutdown_requested: false,
			is_shutting_down: false,
			retry_escape_active: false,
			compaction_escape_active: false,
			auto_trust_on_reload_cwd,
			bug_report_hint_shown: false,
			install_change_warning_shown: false,
			entries_rendered_by_boundary_compaction: std::collections::HashSet::new(),
			anthropic_subscription_warning_shown: false,
			pending_bash_components: Vec::new(),
			skill_commands: HashMap::new(),
			scoped_models_selector: None,
			scoped_models_refresh_cancel: None,
			scoped_models_refresh_receiver: None,
			scoped_models_enabled_ids: None,
			scoped_models_selection_changed: false,
			scoped_models_initially_scoped: false,
			last_status_message: Rc::new(RefCell::new(String::new())),
			last_status_spacer_id: None,
			last_status_text: None,
			last_status_text_id: None,
			builtin_header: None,
			expandable_texts: Vec::new(),
			cache_warming_notice: None,
			cache_warming_notice_id: None,
			active_status_indicator_kind: None,
			fullscreen_viewport_installed: false,
			loaded_resources_shown: false,
			startup_notices_shown: false,
			fd_path: None,
			remote_commands,
			remote_command_receiver,
		}
	}

	pub(super) fn session(&self) -> AgentSession {
		self.runtime.session().clone()
	}

	pub(super) fn request_render(&self) {
		self.bridge.take_render_request();
		self.bridge.render_requested.set(true);
		if let Ok(mut renderer) = self.renderer.try_borrow_mut() {
			renderer.request_render();
		}
	}

	pub(super) fn poll_and_render(&mut self) {
		if let Ok(mut editor) = self.default_editor.try_borrow_mut() {
			editor.advance_autocomplete_time(8.0);
		}
		if let Ok(mut renderer) = self.renderer.try_borrow_mut() {
			renderer.poll_terminal_events();
			let rows = renderer.terminal_rows();
			let cols = renderer.terminal_columns();
			let size_changed = self.bridge.rows.get() != rows || self.bridge.cols.get() != cols;
			self.bridge.update_size(rows, cols);
			// Fullscreen resize events only mark the alt screen dirty; request a frame here so
			// both screens reflow on terminal size changes.
			if size_changed {
				renderer.request_render();
			}
		}
		self.flush_host_requests();
	}

	pub(super) fn flush_host_requests(&mut self) {
		if self.bridge.take_invalidate_request()
			&& let Ok(mut renderer) = self.renderer.try_borrow_mut()
		{
			renderer.invalidate();
		}
		if self.bridge.start_requested.replace(false)
			&& let Ok(mut renderer) = self.renderer.try_borrow_mut()
		{
			renderer.start();
			renderer.request_render();
		}
		if self.bridge.stop_requested.replace(false)
			&& let Ok(mut renderer) = self.renderer.try_borrow_mut()
		{
			renderer.stop_with_options(TuiStopOptions::default());
		}
		if self.bridge.take_render_request()
			&& let Ok(mut renderer) = self.renderer.try_borrow_mut()
		{
			renderer.request_render();
		}
	}

	pub(super) fn run_external_editor(&mut self, command: &str, content: &str) {
		if self.bridge.fullscreen.get() {
			// The fullscreen transcript dump replaces the main screen saved when switching modes.
		}
		if let Ok(mut renderer) = self.renderer.try_borrow_mut() {
			renderer.stop_with_options(TuiStopOptions::default());
		}
		let result = edit_in_external_editor_sync(crate::modes::interactive::external_editor::ExternalEditorOptions {
			command: command.to_string(),
			content: content.to_string(),
		});
		match result {
			ExternalEditorResult::Complete { content } => {
				self.default_editor.borrow_mut().set_text(&content);
			}
			ExternalEditorResult::Failed { message } => {
				self.show_status(&message);
			}
		}
		if let Ok(mut renderer) = self.renderer.try_borrow_mut() {
			renderer.start();
			renderer.request_render();
		}
	}

	pub(super) fn show_error(&mut self, message: &str) {
		let mut chat = self.chat_container.borrow_mut();
		chat.add_child(Box::new(rusty_tui::components::spacer::Spacer::new(1.0)));
		chat.add_child(Box::new(
			crate::modes::interactive::components::themed_text::ThemedText::new(
				Box::new({
					let message = format!("Error: {message}");
					move || theme().fg("error", &message)
				}),
				self.output_pad,
				0,
			),
		));
		drop(chat);
		self.request_render();
	}

	pub(super) fn show_warning(&mut self, message: &str) {
		let mut chat = self.chat_container.borrow_mut();
		chat.add_child(Box::new(rusty_tui::components::spacer::Spacer::new(1.0)));
		chat.add_child(Box::new(
			crate::modes::interactive::components::themed_text::ThemedText::new(
				Box::new({
					let message = format!("Warning: {message}");
					move || theme().fg("warning", &message)
				}),
				1,
				0,
			),
		));
		drop(chat);
		self.request_render();
	}

	/// Show a status message in the chat, reusing the previous status line when statuses are
	/// emitted back-to-back so repeated updates do not append new lines.
	pub(super) fn show_status(&mut self, message: &str) {
		let reuse = {
			let chat = self.chat_container.borrow();
			let children = &chat.children;
			let len = children.len();
			len >= 2
				&& self.last_status_text_id == Some(component_id(children[len - 1].as_ref()))
				&& self.last_status_spacer_id == Some(component_id(children[len - 2].as_ref()))
		};
		if reuse {
			*self.last_status_message.borrow_mut() = message.to_string();
			if let Some(text) = self.last_status_text.clone() {
				text.borrow_mut().invalidate();
			}
			self.request_render();
			return;
		}
		*self.last_status_message.borrow_mut() = message.to_string();
		let spacer: Box<dyn Component> = Box::new(rusty_tui::components::spacer::Spacer::new(1.0));
		let spacer_id = component_id(spacer.as_ref());
		let state = Rc::clone(&self.last_status_message);
		let text = Rc::new(RefCell::new(ThemedText::new(
			Box::new(move || theme().fg("dim", &state.borrow())),
			1,
			0,
		)));
		let wrapper: Box<dyn Component> = Box::new(SharedComponent::new(Rc::clone(&text)));
		let text_id = component_id(wrapper.as_ref());
		{
			let mut chat = self.chat_container.borrow_mut();
			chat.add_child(spacer);
			chat.add_child(wrapper);
		}
		self.last_status_spacer_id = Some(spacer_id);
		self.last_status_text_id = Some(text_id);
		self.last_status_text = Some(text);
		self.request_render();
	}

	pub(super) fn update_editor_border_color(&mut self) {
		let __session = self.session();
		let level = __session.thinking_level();
		let style: rusty_tui::components::editor::StyleFn = if self.is_bash_mode {
			Rc::new(move |text| theme().get_bash_mode_border_color()(text))
		} else {
			Rc::new(move |text| theme().get_thinking_border_color(level)(text))
		};
		self.default_editor.borrow_mut().set_border_color(style);
		if let Some(indicator) = &self.active_status_indicator {
			let _ = indicator;
		}
		self.request_render();
	}

	pub async fn init(&mut self) -> Result<(), String> {
		if self.is_initialized {
			return Ok(());
		}
		// Fullscreen renders on the alternate screen, so text printed to stdout here would stay in the shell
		// after exit. Fullscreen shows the notice in the header instead.
		if !self.bridge.fullscreen.get()
			&& let Some(notice) = self.model_scope_notice()
		{
			println!("{notice}");
		}

		// Keep one component tree and remount it when changing renderers.
		self.render_widgets();
		self.mount_interactive_tui();
		{
			let queue = Rc::clone(&self.commands);
			self.default_editor.borrow_mut().on_action(
				"app.clear",
				Box::new(move || queue.borrow_mut().push_back(UiCommand::Action(EditorAction::Clear))),
			);
			let queue = Rc::clone(&self.commands);
			self.default_editor.borrow_mut().on_ctrl_d = Some(Box::new(move || {
				queue.borrow_mut().push_back(UiCommand::Action(EditorAction::CtrlD));
			}));
			let queue = Rc::clone(&self.commands);
			self.initial_setup_submit_handler(queue);
			let queue = Rc::clone(&self.commands);
			self.default_editor.borrow_mut().on_escape = Some(Box::new(move || {
				queue.borrow_mut().push_back(UiCommand::Action(EditorAction::Escape));
			}));
			let queue = Rc::clone(&self.commands);
			self.default_editor.borrow_mut().on_paste_image = Some(Box::new(move || {
				queue
					.borrow_mut()
					.push_back(UiCommand::Action(EditorAction::PasteImage));
			}));
		}
		if let Some(id) = self.editor_component_id {
			self.renderer.borrow_mut().set_focus_component_id(Some(id));
		}

		// A theme file change invalidates cached output (such as box backgrounds) and keeps the editor border in sync.
		let theme_changed = Arc::clone(&self.bridge.theme_changed);
		on_theme_change(Some(Arc::new(move || {
			theme_changed.store(true, Ordering::SeqCst);
		})));

		self.renderer.borrow_mut().start();
		self.is_initialized = true;
		self.program_status.report();
		if let Some(program_resume) = &mut self.program_resume {
			program_resume.report();
		}
		let bridge = Rc::clone(&self.bridge);
		ensure_png_transcoder(move || {
			bridge.invalidate_requested.set(true);
			bridge.render_requested.set(true);
		});
		self.theme_controller.apply_from_settings();
		self.theme_controller.wait_for_terminal_colors().await;

		if self.should_show_startup_header() {
			self.render_builtin_header();
		} else {
			self.header_container
				.borrow_mut()
				.add_child(Box::new(rusty_tui::components::text::Text::with_padding("", 0, 0)));
		}
		if self.bridge.fullscreen.get() {
			self.show_fullscreen_model_scope_notice();
		}
		self.request_render();

		// Ensure fd and rg are available after mounting the TUI (downloads if missing, adds to PATH via getBinDir)
		let tool_statuses: Rc<RefCell<Vec<ToolStatus>>> = Rc::new(RefCell::new(Vec::new()));
		let statuses = Rc::clone(&tool_statuses);
		let on_status = move |status: ToolStatus| {
			statuses.borrow_mut().push(status);
		};
		self.fd_path = ensure_tool("fd", Some(&on_status)).await;
		let _rg = ensure_tool("rg", Some(&on_status)).await;
		for status in tool_statuses.borrow().iter() {
			self.show_managed_tool_status(status);
		}

		self.setup_key_handlers();
		self.setup_editor_submit_handler();
		self.setup_autocomplete_provider();
		self.request_render();

		self.rebind_current_session(false).await;
		self.install_extension_bridge();
		self.render_extension_widgets();

		self.render_initial_messages();

		let render_flag = Arc::clone(&self.bridge.render_flag);
		let subscription = self
			.footer_data
			.on_branch_change(move || render_flag.store(true, Ordering::SeqCst));
		self._branch_subscription = Some(subscription);

		self.update_available_provider_count();
		self.request_render();
		Ok(())
	}

	pub(super) fn show_managed_tool_status(&mut self, status: &ToolStatus) {
		if !self.managed_tool_status_started {
			self.chat_container
				.borrow_mut()
				.add_child(Box::new(rusty_tui::components::spacer::Spacer::new(1.0)));
			self.managed_tool_status_started = true;
		}
		let message = if status.kind == crate::utils::tools_manager::ToolStatusKind::Warning {
			format!("Warning: {}", status.message)
		} else {
			status.message.clone()
		};
		let color = if status.kind == crate::utils::tools_manager::ToolStatusKind::Warning {
			"warning"
		} else {
			"dim"
		};
		self.last_status_spacer_id = None;
		self.last_status_text_id = None;
		self.last_status_text = None;
		self.chat_container.borrow_mut().add_child(Box::new(
			crate::modes::interactive::components::themed_text::ThemedText::new(
				Box::new(move || theme().fg(color, &message)),
				1,
				0,
			),
		));
		self.request_render();
	}

	pub(super) fn update_available_provider_count(&self) {
		let session = self.session();
		let models = if session.get_scoped_models().is_empty() {
			session.model_runtime.get_available_snapshot()
		} else {
			session
				.get_scoped_models()
				.into_iter()
				.map(|scoped| scoped.model)
				.collect()
		};
		let providers: std::collections::HashSet<String> =
			models.into_iter().map(|model| model.provider.to_string()).collect();
		self.footer_data.set_available_provider_count(providers.len());
		self.footer.borrow_mut().invalidate();
	}

	pub(super) fn update_terminal_title(&mut self) {
		let session = self.session();
		let (cwd_basename, session_name) = {
			let manager = session
				.session_manager
				.lock()
				.unwrap_or_else(|poisoned| poisoned.into_inner());
			let cwd = manager.get_cwd().to_string();
			let basename = std::path::Path::new(&cwd)
				.file_name()
				.map(|name| name.to_string_lossy().into_owned())
				.unwrap_or_else(|| cwd.clone());
			(basename, manager.get_session_name())
		};
		let title = match session_name {
			Some(name) => format!("{APP_TITLE} - {name} - {cwd_basename}"),
			None => format!("{APP_TITLE} - {cwd_basename}"),
		};
		self.host.set_title(&title);
	}

	pub(super) async fn rebind_current_session(&mut self, render_before_bind: bool) {
		let session = self.session();
		if let Some(id) = self.unsubscribe_id.take() {
			session.unsubscribe(id);
		}
		self.program_status.reset();
		if let Some(program_resume) = &mut self.program_resume {
			program_resume.report();
		}
		self.apply_runtime_settings();

		if render_before_bind {
			self.render_current_session_state();
			self.subscribe_to_agent();
		}

		self.show_loaded_resources(false, true);
		self.show_startup_notices_if_needed();

		if !render_before_bind {
			self.subscribe_to_agent();
		}

		self.update_available_provider_count();
		self.update_editor_border_color();
		self.update_terminal_title();
	}

	pub(super) fn subscribe_to_agent(&mut self) {
		let session = self.session();
		if let Some(id) = self.unsubscribe_id.take() {
			session.unsubscribe(id);
		}
		let (sender, receiver) = mpsc::channel::<AgentSessionEvent>();
		let sender = Arc::new(Mutex::new(sender));
		let id = session.subscribe(Box::new(move |event| {
			if let Ok(sender) = sender.lock() {
				let _ = sender.send(event);
			}
		}));
		self.unsubscribe_id = Some(id);
		self.event_receiver = receiver;
	}

	pub(super) fn apply_runtime_settings(&mut self) {
		let session = self.session();
		let (
			editor_padding_x,
			autocomplete_max_visible,
			hide_thinking_block,
			output_pad,
			show_hardware_cursor,
			clear_on_shrink,
		) = {
			let settings = session
				.settings_manager
				.lock()
				.unwrap_or_else(|poisoned| poisoned.into_inner());
			(
				settings.get_editor_padding_x().max(0) as usize,
				settings.get_autocomplete_max_visible().max(1) as usize,
				settings.get_hide_thinking_block(),
				settings.get_output_pad().max(0) as usize,
				settings.get_show_hardware_cursor(),
				settings.get_clear_on_shrink(),
			)
		};
		self.hide_thinking_block = hide_thinking_block;
		self.output_pad = output_pad;
		{
			let mut editor = self.default_editor.borrow_mut();
			editor.set_padding_x(editor_padding_x);
			editor.set_autocomplete_max_visible(autocomplete_max_visible);
		}
		self.footer.borrow_mut().set_session(session.clone());
		self.footer
			.borrow_mut()
			.set_auto_compact_enabled(session.auto_compaction_enabled());
		let cwd = session
			.session_manager
			.lock()
			.unwrap_or_else(|poisoned| poisoned.into_inner())
			.get_cwd()
			.to_string();
		self.footer_data.set_cwd(&cwd);
		if let Ok(mut renderer) = self.renderer.try_borrow_mut() {
			renderer.set_show_hardware_cursor(show_hardware_cursor);
			renderer.set_clear_on_shrink(clear_on_shrink);
		}
		if !clear_on_shrink && self.active_status_indicator_kind.is_none() {
			self.status_container.borrow_mut().clear();
		}
	}

	pub(super) fn render_current_session_state(&mut self) {
		self.loaded_resources_container.borrow_mut().clear();
		self.chat_container.borrow_mut().clear();
		self.pending_messages_container.borrow_mut().clear();
		self.pending_bash_components.clear();
		self.compaction_queued_messages.clear();
		self.streaming_component = None;
		self.streaming_message = None;
		self.pending_tools.clear();
		self.render_initial_messages();
	}

	pub(super) async fn handle_fatal_runtime_error(&mut self, prefix: &str, error: &str) {
		self.show_error(&format!("{prefix}: {error}"));
		let session = self.session();
		let (cwd, session_file) = {
			let manager = session
				.session_manager
				.lock()
				.unwrap_or_else(|poisoned| poisoned.into_inner());
			(
				manager.get_cwd().to_string(),
				manager
					.get_session_file()
					.map(|path| path.to_string_lossy().into_owned()),
			)
		};
		crate::core::crash_log::record_crash(
			crate::core::crash_log::CrashInput {
				kind: "fatal_error".to_string(),
				message: error.to_string(),
				stack: None,
				session_file,
				cwd,
			},
			None,
		);
		crate::modes::interactive::theme::theme::stop_theme_watcher();
		self.stop(Some(FullscreenExitOutput::Transcript));
		crate::utils::flush_stdout::flush_stdout().await;
		std::process::exit(1);
	}

	pub(super) fn maybe_save_implicit_project_trust_after_reload(&mut self) -> bool {
		let __session = self.session();
		let cwd = __session
			.session_manager
			.lock()
			.unwrap_or_else(|poisoned| poisoned.into_inner())
			.get_cwd()
			.to_string();
		if self.auto_trust_on_reload_cwd.as_deref() != Some(cwd.as_str()) {
			return false;
		}
		let session = self.session();
		let trusted = {
			let settings = session
				.settings_manager
				.lock()
				.unwrap_or_else(|poisoned| poisoned.into_inner());
			settings.is_project_trusted()
		};
		if !trusted || !crate::core::trust::has_trust_requiring_project_resources(&cwd) {
			return false;
		}
		let trust_store = crate::core::trust::ProjectTrustStore::new(&get_agent_dir());
		match trust_store.get(&cwd) {
			Ok(Some(_)) => {
				self.auto_trust_on_reload_cwd = None;
				false
			}
			Ok(None) => match trust_store.set(&cwd, Some(true)) {
				Ok(()) => {
					self.auto_trust_on_reload_cwd = None;
					true
				}
				Err(error) => {
					self.show_warning(&format!("Could not save project trust after reload: {error}"));
					false
				}
			},
			Err(error) => {
				self.show_warning(&format!("Could not save project trust after reload: {error}"));
				false
			}
		}
	}

	pub(super) fn on_theme_changed(&mut self) {
		if let Ok(mut renderer) = self.renderer.try_borrow_mut() {
			renderer.invalidate();
		}
		self.update_editor_border_color();
		self.request_render();
	}

	fn fullscreen_exit_output(&self) -> Option<FullscreenExitOutput> {
		if !self.bridge.fullscreen.get() {
			return None;
		}
		let session = self.session();
		let settings = session
			.settings_manager
			.lock()
			.unwrap_or_else(|poisoned| poisoned.into_inner());
		Some(settings.get_fullscreen_exit_output())
	}

	pub(super) async fn shutdown(&mut self, from_signal: bool) {
		if self.is_shutting_down {
			return;
		}
		self.is_shutting_down = true;
		self.theme_controller.disable_auto_sync();
		self.host.drain_input(1000);
		let resume_command = if from_signal {
			None
		} else {
			panels::format_resume_command(&self.session())
		};
		let exit_output = self.fullscreen_exit_output();
		if from_signal {
			self.runtime.dispose().await;
			self.stop(exit_output);
		} else {
			if let Some(program_resume) = &mut self.program_resume {
				program_resume.clear();
			}
			self.stop(exit_output);
			self.runtime.dispose().await;
			if let Some(command) = resume_command {
				println!("\x1b[2mTo resume this session:\x1b[0m\n{command}");
			}
		}
		crate::utils::flush_stdout::flush_stdout().await;
	}

	pub(super) async fn maybe_warn_about_anthropic_subscription_auth(&mut self, model: Option<Model>) {
		let warnings = {
			let session = self.session();
			let settings = session
				.settings_manager
				.lock()
				.unwrap_or_else(|poisoned| poisoned.into_inner());
			settings.get_warnings()
		};
		if warnings.get("anthropicExtraUsage").and_then(Value::as_bool) == Some(false) {
			return;
		}
		if self.anthropic_subscription_warning_shown {
			return;
		}
		let Some(model) = model.or_else(|| self.session().model()) else {
			return;
		};
		if model.provider != "anthropic" {
			return;
		}
		let session = self.session();
		if let Ok(Some(check)) = session.model_runtime.check_auth("anthropic", None).await
			&& check.credential_type == rusty_ai::auth::AuthType::OAuth
		{
			self.anthropic_subscription_warning_shown = true;
			self.show_warning(ANTHROPIC_SUBSCRIPTION_AUTH_WARNING);
			return;
		}
		if let Ok(Some(auth)) = session.model_runtime.get_auth("anthropic", None).await
			&& is_anthropic_subscription_auth_key(auth.auth.api_key.as_deref())
		{
			self.anthropic_subscription_warning_shown = true;
			self.show_warning(ANTHROPIC_SUBSCRIPTION_AUTH_WARNING);
		}
	}

	pub async fn run(&mut self) -> Result<(), String> {
		self.init().await?;
		{
			let session = self.session();
			if let Some(runner) = session.extension_runner() {
				let runner = Arc::clone(&runner);
				let cwd = session.cwd();
				let sender = Arc::clone(&self.remote_commands);
				tokio::spawn(async move {
					if runner.has_handlers("session_start") {
						let _ = runner
							.emit_event(&serde_json::json!({"type": "session_start", "reason": "startup"}))
							.await;
					}
					if runner.has_handlers("resources_discover") {
						let resources = runner.discover_resources(&cwd, "startup").await;
						if !resources.is_empty()
							&& let Ok(sender) = sender.lock()
						{
							let _ = sender.send(UiCommand::ExtensionResourcesDiscovered { resources });
						}
					}
				});
			}
		}
		#[cfg(unix)]
		{
			use tokio::signal::unix::{SignalKind, signal};
			for kind in [SignalKind::terminate(), SignalKind::hangup()] {
				let flag = Arc::clone(&self.signal_shutdown);
				if let Ok(mut stream) = signal(kind) {
					tokio::spawn(async move {
						if stream.recv().await.is_some() {
							flag.store(true, Ordering::SeqCst);
						}
					});
				}
			}
		}
		// Start the delayed startup network work before showing warnings, matching the reference order.
		let offline = std::env::var("RUSTY_OFFLINE").is_ok_and(|value| !value.is_empty());
		if !offline {
			let sender = self.remote_commands.clone();
			let runtime = Arc::clone(&self.session().model_runtime);
			tokio::spawn(async move {
				let cancel = CancellationToken::new();
				let timeout_cancel = cancel.clone();
				let timeout = tokio::spawn(async move {
					tokio::time::sleep(Duration::from_secs(15)).await;
					timeout_cancel.cancel();
				});
				let _ = refresh_model_catalogs(runtime, Some(cancel)).await;
				timeout.abort();
				if let Ok(sender) = sender.lock() {
					let _ = sender.send(UiCommand::RefreshModelCatalogs);
				}
			});
		}
		{
			let sender = self.remote_commands.clone();
			tokio::spawn(async move {
				if let Some(release) = check_for_new_pi_version(VERSION).await
					&& let Ok(sender) = sender.lock()
				{
					let _ = sender.send(UiCommand::ShowNewVersion(release));
				}
			});
		}
		{
			let sender = self.remote_commands.clone();
			tokio::spawn(async move {
				if let Some(warning) = check_tmux_keyboard_setup().await
					&& let Ok(sender) = sender.lock()
				{
					let _ = sender.send(UiCommand::ShowWarning(warning));
				}
			});
		}
		{
			let sender = self.remote_commands.clone();
			tokio::spawn(async move {
				load_all_highlight_languages().await;
				if let Ok(sender) = sender.lock() {
					let _ = sender.send(UiCommand::InvalidateAndRender);
				}
			});
		}
		// Startup diagnostics and warnings.
		for diagnostic in self.options.startup_diagnostics.clone() {
			match diagnostic.diagnostic_type.as_str() {
				"error" => self.show_error(&diagnostic.message),
				"warning" => self.show_warning(&diagnostic.message),
				_ => self.show_status(&diagnostic.message),
			}
		}
		if let Some(error) = self.keybindings.get_load_error().map(str::to_string) {
			self.show_warning(&error);
		}
		if !self.options.migrated_providers.is_empty() {
			self.show_warning(&format!(
				"Migrated credentials to auth.json: {}",
				self.options.migrated_providers.join(", ")
			));
		}
		if let Some(message) = self.options.model_fallback_message.clone() {
			self.show_warning(&message);
		}
		if let Some(crash) = crate::core::crash_log::take_unnotified_crash(None, panels::now_ms()) {
			let when = panels::format_crash_time(&crash.timestamp);
			self.show_warning(&if crash.kind == "terminal_lost" {
				format!(
					"{APP_NAME} exited on {when} because its terminal went away ({}). Use /resume to continue that session.",
					crash.message
				)
			} else {
				format!(
					"{APP_NAME} crashed on {when} ({}). Run /bug to report it; the crash details are attached automatically.",
					crash.message
				)
			});
		}
		self.maybe_warn_about_anthropic_subscription_auth(None).await;

		if let Some(initial) = self.options.initial_message.clone() {
			let images = self.options.initial_images.clone();
			self.spawn_prompt_request(
				initial,
				Some(PromptOptions {
					images,
					..Default::default()
				}),
			);
		}
		for message in self.options.initial_messages.clone() {
			self.spawn_prompt_request(message, None);
		}

		loop {
			if self.shutdown.load(Ordering::SeqCst)
				|| self.shutdown_requested
				|| self.signal_shutdown.load(Ordering::SeqCst)
				|| self.is_shutting_down
			{
				break;
			}
			self.poll_and_render();
			self.bridge.poll_timers();
			if rusty_tui::terminal::take_suspend_signal_requested() {
				self.renderer.borrow_mut().notify_suspend_signal();
			}
			if self.bridge.theme_changed.swap(false, Ordering::SeqCst) {
				self.on_theme_changed();
			}
			// Drain agent events.
			loop {
				let event = match self.event_receiver.try_recv() {
					Ok(event) => event,
					Err(_) => break,
				};
				self.handle_event(event).await;
			}
			// Drain UI commands.
			let mut commands: Vec<UiCommand> = {
				let mut queue = self.commands.borrow_mut();
				queue.drain(..).collect()
			};
			while let Ok(command) = self.remote_command_receiver.try_recv() {
				commands.push(command);
			}
			for command in commands {
				if self.shutdown_requested
					|| self.shutdown.load(Ordering::SeqCst)
					|| self.signal_shutdown.load(Ordering::SeqCst)
					|| self.is_shutting_down
				{
					break;
				}
				self.handle_command(command).await;
			}
			self.sync_scoped_models_refresh().await;
			self.flush_host_requests();
			if let Some((command, content)) = self.bridge.take_external_editor_request() {
				self.run_external_editor(&command, &content);
			}
			tokio::time::sleep(Duration::from_millis(8)).await;
		}
		self.shutdown(self.signal_shutdown.load(Ordering::SeqCst)).await;
		Ok(())
	}

	pub(super) async fn check_shutdown_requested(&mut self) {
		if self.shutdown_requested {
			self.shutdown_requested = false;
			self.shutdown(false).await;
		}
	}

	pub fn stop(&mut self, fullscreen_exit_output: Option<FullscreenExitOutput>) {
		self.dispose_active_selector();
		let show_progress = {
			let session = self.session();
			let settings = session
				.settings_manager
				.lock()
				.unwrap_or_else(|poisoned| poisoned.into_inner());
			settings.get_show_terminal_progress()
		};
		if show_progress {
			self.host.set_progress(false);
		}
		self.clear_status_indicator(None);
		self.theme_controller.disable_auto_sync();
		self.footer.borrow_mut().dispose();
		self.footer_data.dispose();
		if let Some(id) = self.unsubscribe_id.take() {
			self.session().unsubscribe(id);
		}
		if self.is_initialized {
			if let Ok(mut renderer) = self.renderer.try_borrow_mut() {
				let preserve = fullscreen_exit_output.is_some();
				renderer.stop_with_options(TuiStopOptions {
					preserve_screen: preserve,
				});
			}
			self.is_initialized = false;
		}
	}

	pub fn runtime(&self) -> &AgentSessionRuntime {
		&self.runtime
	}

	pub fn runtime_mut(&mut self) -> &mut AgentSessionRuntime {
		&mut self.runtime
	}

	/// Stop the interactive UI and dispose the owned AgentSessionRuntime (services/model runtime).
	pub async fn dispose(&mut self) {
		self.stop(None);
		self.runtime.dispose().await;
	}
}

#[cfg(test)]
mod anthropic_auth_warning_tests {
	use super::*;

	#[test]
	fn subscription_auth_keys_are_recognized_by_prefix() {
		assert!(is_anthropic_subscription_auth_key(Some("sk-ant-oat01-example")));
		assert!(!is_anthropic_subscription_auth_key(Some("sk-ant-api03-example")));
		assert!(!is_anthropic_subscription_auth_key(None));
	}
}
