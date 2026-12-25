//! Interactive mode command handling: editor actions, prompt submission, slash commands, and dialogs.

use std::cell::RefCell;
use std::rc::Rc;

use async_trait::async_trait;
use futures::channel::oneshot;
use rusty_ai::auth::types::{AuthEvent, AuthInteraction, AuthPrompt, AuthSelectOption, LoginOptions};
use rusty_ai::model_schema::ModelThinkingLevel;
use rusty_ai::models::{ModelsRefreshOptions, ModelsRefreshResult};
use rusty_ai::providers::preferred::compare_providers;
use rusty_tui::components::spacer::Spacer;
use rusty_tui::program_status::ProgramKind;
use rusty_tui::tui::Component;

use super::host::SharedComponent;
use super::panels::{DEFAULT_HIDDEN_THINKING_LABEL, DEFAULT_WORKING_MESSAGE};
use super::*;
use crate::config::{APP_NAME, get_auth_path, get_changelog_path, get_docs_path};
use crate::core::agent_session::StreamingBehavior;
use crate::core::agent_session::{CycleDirection, ModelMutationOptions};
use crate::core::defaults::DEFAULT_THINKING_LEVEL;
use crate::core::model_resolver::default_model_per_provider;
use crate::core::model_runtime::AuthOperationError;
use crate::core::provider_matching::find_matching_providers;
use crate::core::radius::RADIUS_PROVIDER_ID;
use crate::core::settings_schema::TuiMode;
use crate::core::virtual_models::get_branch_selection;
use crate::modes::interactive::components::bash_execution::BashExecutionComponent;
use crate::modes::interactive::components::extension_editor::{ExtensionEditorComponent, ExtensionEditorOptions};
use crate::modes::interactive::components::extension_selector::{ExtensionSelectorComponent, ExtensionSelectorOptions};
use crate::modes::interactive::components::login_dialog::LoginDialogComponent;
use crate::modes::interactive::components::oauth_selector::{
	AuthMethod, AuthSelectorMode, AuthSelectorProvider, AuthSelectorStatus, AuthType as SelectorAuthType,
	OAuthSelectorComponent, format_auth_selector_provider_status,
};
use crate::modes::interactive::components::radius_login_selector::{RadiusOption, create_login_menu_selector};
use crate::modes::interactive::components::status_indicator::StatusIndicatorKind;
use crate::modes::interactive::components::themed_text::ThemedText;
use crate::modes::interactive::program_status_reporter::BlockedStatus;
use crate::modes::interactive::session_share::{InteractiveOverlayHost, SessionShareContext, share_session};
use crate::utils::changelog::{normalize_changelog_links, parse_changelog};
use crate::utils::clipboard::{copy_to_clipboard, read_clipboard_text};
use crate::utils::clipboard_image::{extension_for_image_mime_type, read_clipboard_image};
use std::path::Path;

pub(super) struct OverlayHostBridge {
	editor_container: Rc<RefCell<rusty_tui::tui::Container>>,
	default_editor: Rc<RefCell<CustomEditor>>,
	renderer: Rc<RefCell<InteractiveTui>>,
	bridge: Rc<HostBridge>,
	chat_container: Rc<RefCell<rusty_tui::tui::Container>>,
	output_pad: usize,
}

impl OverlayHostBridge {
	pub(super) fn from_mode(mode: &InteractiveMode) -> Self {
		Self {
			editor_container: Rc::clone(&mode.editor_container),
			default_editor: Rc::clone(&mode.default_editor),
			renderer: Rc::clone(&mode.renderer),
			bridge: Rc::clone(&mode.bridge),
			chat_container: Rc::clone(&mode.chat_container),
			output_pad: mode.output_pad,
		}
	}
}

impl InteractiveOverlayHost for OverlayHostBridge {
	fn show_overlay(&mut self, component: Box<dyn Component>) {
		let id = component.as_ref() as *const dyn Component as *const () as usize;
		{
			let mut container = self.editor_container.borrow_mut();
			container.clear();
			container.add_child(component);
		}
		if let Ok(mut renderer) = self.renderer.try_borrow_mut() {
			renderer.set_focus_component_id(Some(id));
		}
		self.bridge.render_requested.set(true);
	}

	fn restore_editor(&mut self) {
		let component: Box<dyn Component> = Box::new(SharedComponent::new(Rc::clone(&self.default_editor)));
		let id = component.as_ref() as *const dyn Component as *const () as usize;
		{
			let mut container = self.editor_container.borrow_mut();
			container.clear();
			container.add_child(component);
		}
		if let Ok(mut renderer) = self.renderer.try_borrow_mut() {
			renderer.set_focus_component_id(Some(id));
		}
		self.default_editor.borrow_mut().invalidate();
		self.bridge.render_requested.set(true);
	}

	fn show_status(&mut self, message: &str) {
		let message = message.to_string();
		self.chat_container
			.borrow_mut()
			.add_child(Box::new(rusty_tui::components::spacer::Spacer::new(1.0)));
		self.chat_container.borrow_mut().add_child(Box::new(
			crate::modes::interactive::components::themed_text::ThemedText::new(
				Box::new(move || theme().fg("dim", &message)),
				1,
				0,
			),
		));
		self.bridge.render_requested.set(true);
	}

	fn show_error(&mut self, message: &str) {
		let message = format!("Error: {message}");
		let output_pad = self.output_pad;
		self.chat_container
			.borrow_mut()
			.add_child(Box::new(rusty_tui::components::spacer::Spacer::new(1.0)));
		self.chat_container.borrow_mut().add_child(Box::new(
			crate::modes::interactive::components::themed_text::ThemedText::new(
				Box::new(move || theme().fg("error", &message)),
				output_pad,
				0,
			),
		));
		self.bridge.render_requested.set(true);
	}
}

const RADIUS_LOGIN_INTRO: &str = "Radius is a service crafted for Pi by the builders of Pi, Earendil Works";

#[cfg(unix)]
static CTRL_Z_RESUMED: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

#[cfg(unix)]
extern "C" fn mark_ctrl_z_resumed(_signal: libc::c_int) {
	CTRL_Z_RESUMED.store(true, std::sync::atomic::Ordering::SeqCst);
}

impl crate::core::provider_matching::ProviderLike for AuthSelectorProvider {
	fn id(&self) -> &str {
		&self.id
	}

	fn name(&self) -> &str {
		&self.name
	}
}

enum LoginInteractionMessage {
	Prompt {
		prompt: AuthPrompt,
		respond: oneshot::Sender<Result<String, String>>,
	},
	Notify {
		event: AuthEvent,
	},
}

struct LoginInteraction {
	sender: Mutex<mpsc::Sender<LoginInteractionMessage>>,
	signal: tokio_util::sync::CancellationToken,
}

#[async_trait]
impl AuthInteraction for LoginInteraction {
	fn signal(&self) -> tokio_util::sync::CancellationToken {
		self.signal.clone()
	}

	async fn prompt(&self, prompt: AuthPrompt) -> Result<String, String> {
		let (respond, receiver) = oneshot::channel();
		if self
			.sender
			.lock()
			.unwrap_or_else(|poisoned| poisoned.into_inner())
			.send(LoginInteractionMessage::Prompt { prompt, respond })
			.is_err()
		{
			return Err("Login cancelled".to_string());
		}
		receiver.await.map_err(|_| "Login cancelled".to_string())?
	}

	fn notify(&self, event: AuthEvent) {
		let _ = self
			.sender
			.lock()
			.unwrap_or_else(|poisoned| poisoned.into_inner())
			.send(LoginInteractionMessage::Notify { event });
	}
}

enum LoginAuthChoice {
	Provider(AuthSelectorProvider),
	AuthType(SelectorAuthType),
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum ProviderLoginOutcome {
	Done,
	Cancelled,
}

type LoginCancelState = Rc<RefCell<Option<(bool, Option<String>)>>>;

impl InteractiveMode {
	pub(super) fn initial_setup_submit_handler(&mut self, queue: CommandQueue) {
		self.default_editor.borrow_mut().set_on_submit(Box::new(move |text| {
			queue.borrow_mut().push_back(UiCommand::StartupSubmit(text.to_string()));
		}));
	}

	pub(super) fn setup_key_handlers(&mut self) {
		let queue = Rc::clone(&self.commands);
		let register = |editor: &mut CustomEditor, action: &str, target: EditorAction, queue: &CommandQueue| {
			let queue = Rc::clone(queue);
			editor.on_action(
				action,
				Box::new(move || queue.borrow_mut().push_back(UiCommand::Action(target.clone()))),
			);
		};
		{
			let mut editor = self.default_editor.borrow_mut();
			register(&mut editor, "app.clear", EditorAction::Clear, &queue);
			register(&mut editor, "app.suspend", EditorAction::Suspend, &queue);
			register(&mut editor, "app.thinking.cycle", EditorAction::ThinkingCycle, &queue);
			register(
				&mut editor,
				"app.model.cycleForward",
				EditorAction::ModelCycleForward,
				&queue,
			);
			register(
				&mut editor,
				"app.model.cycleBackward",
				EditorAction::ModelCycleBackward,
				&queue,
			);
			register(&mut editor, "app.model.select", EditorAction::ModelSelect, &queue);
			register(&mut editor, "app.tools.expand", EditorAction::ToolsExpand, &queue);
			register(&mut editor, "app.thinking.toggle", EditorAction::ThinkingToggle, &queue);
			register(&mut editor, "app.editor.external", EditorAction::ExternalEditor, &queue);
			register(&mut editor, "app.message.copy", EditorAction::MessageCopy, &queue);
			register(&mut editor, "app.message.followUp", EditorAction::FollowUp, &queue);
			register(&mut editor, "app.message.dequeue", EditorAction::Dequeue, &queue);
			register(&mut editor, "app.session.new", EditorAction::SessionNew, &queue);
			register(&mut editor, "app.session.tree", EditorAction::SessionTree, &queue);
			register(&mut editor, "app.session.fork", EditorAction::SessionFork, &queue);
			register(&mut editor, "app.session.resume", EditorAction::SessionResume, &queue);
			let change_queue = Rc::clone(&queue);
			editor.set_on_change(Box::new(move |text| {
				let is_bash = text.trim_start().starts_with('!');
				change_queue.borrow_mut().push_back(UiCommand::EditorChanged(is_bash));
			}));
			let escape_queue = Rc::clone(&queue);
			editor.on_escape = Some(Box::new(move || {
				escape_queue
					.borrow_mut()
					.push_back(UiCommand::Action(EditorAction::Escape));
			}));
			let ctrl_d_queue = Rc::clone(&queue);
			editor.on_ctrl_d = Some(Box::new(move || {
				ctrl_d_queue
					.borrow_mut()
					.push_back(UiCommand::Action(EditorAction::CtrlD));
			}));
			let paste_queue = Rc::clone(&queue);
			editor.on_paste_image = Some(Box::new(move || {
				paste_queue
					.borrow_mut()
					.push_back(UiCommand::Action(EditorAction::PasteImage));
			}));
		}
	}

	pub(super) fn setup_editor_submit_handler(&mut self) {
		let queue = Rc::clone(&self.commands);
		self.default_editor.borrow_mut().set_on_submit(Box::new(move |text| {
			queue.borrow_mut().push_back(UiCommand::PromptSubmit(text.to_string()));
		}));
	}

	pub(super) fn setup_autocomplete_provider(&mut self) {
		use crate::core::slash_commands::BUILTIN_SLASH_COMMANDS;
		use rusty_tui::autocomplete::{AutocompleteItem, CombinedAutocompleteProvider, CommandEntry, SlashCommand};
		let session = self.session();
		let cwd = session
			.session_manager
			.lock()
			.unwrap_or_else(|poisoned| poisoned.into_inner())
			.get_cwd()
			.to_string();
		let mut commands: Vec<CommandEntry> = Vec::new();
		for builtin in BUILTIN_SLASH_COMMANDS {
			let mut command = SlashCommand::new(builtin.name);
			command.description = Some(builtin.description.to_string());
			command.argument_hint = builtin.argument_hint.map(str::to_string);
			if builtin.name == "model" {
				let session = session.clone();
				command.get_argument_completions = Some(Box::new(move |prefix: &str| {
					let models = if session.get_scoped_models().is_empty() {
						session.model_runtime.get_available_snapshot()
					} else {
						session
							.get_scoped_models()
							.into_iter()
							.map(|scoped| scoped.model)
							.collect()
					};
					let prefix_lower = prefix.to_ascii_lowercase();
					let items: Vec<AutocompleteItem> = models
						.into_iter()
						.filter(|model| {
							let haystack = format!(
								"{} {} {}",
								model.provider,
								model.id,
								model.label.clone().unwrap_or_default()
							)
							.to_ascii_lowercase();
							haystack.contains(&prefix_lower)
						})
						.map(|model| {
							let mut item =
								AutocompleteItem::new(format!("{}/{}", model.provider, model.id), model.id.clone());
							item.description = Some(match &model.label {
								Some(label) => format!("{} · {}", model.provider, label),
								None => model.provider.to_string(),
							});
							item
						})
						.collect();
					rusty_tui::autocomplete::ArgumentCompletionsResult::Ready(if items.is_empty() {
						None
					} else {
						Some(items)
					})
				}));
			}
			if builtin.name == "thinking" {
				let session = session.clone();
				command.get_argument_completions = Some(Box::new(move |prefix: &str| {
					let levels: Vec<AutocompleteItem> = session
						.get_available_thinking_levels()
						.into_iter()
						.filter(|level| thinking_level_str(*level).contains(&prefix.to_ascii_lowercase()))
						.map(|level| {
							let name = thinking_level_str(level).to_string();
							AutocompleteItem::new(name.clone(), name)
						})
						.collect();
					rusty_tui::autocomplete::ArgumentCompletionsResult::Ready(if levels.is_empty() {
						None
					} else {
						Some(levels)
					})
				}));
			}
			commands.push(CommandEntry::Slash(command));
		}
		// Extension commands.
		if let Some(runner) = session.extension_runner() {
			for command in runner.commands() {
				let mut slash = SlashCommand::new(command.name.clone());
				slash.description = command.description.clone();
				let runner_for_completions = Arc::clone(&runner);
				let command_name = command.name.clone();
				slash.get_argument_completions = Some(Box::new(move |prefix: &str| {
					let items = runner_for_completions
						.command_argument_completions(&command_name, prefix)
						.unwrap_or_default()
						.into_iter()
						.map(|value| {
							let label = value.get("value").and_then(Value::as_str).unwrap_or("");
							let description = value
								.get("label")
								.and_then(Value::as_str)
								.or_else(|| value.get("description").and_then(Value::as_str))
								.unwrap_or("");
							AutocompleteItem::new(label, description)
						})
						.collect::<Vec<_>>();
					rusty_tui::autocomplete::ArgumentCompletionsResult::Ready(if items.is_empty() {
						None
					} else {
						Some(items)
					})
				}));
				commands.push(CommandEntry::Slash(slash));
			}
		}
		// Prompt templates.
		for template in session.get_prompt_templates() {
			let mut command = SlashCommand::new(template.name.clone());
			command.description = Some(template.description.clone());
			command.argument_hint = template.argument_hint.clone();
			commands.push(CommandEntry::Slash(command));
		}
		// Skill commands.
		self.skill_commands.clear();
		let enabled = {
			let settings = session
				.settings_manager
				.lock()
				.unwrap_or_else(|poisoned| poisoned.into_inner());
			settings.get_enable_skill_commands()
		};
		if enabled {
			let skills = session
				.resource_loader
				.lock()
				.unwrap_or_else(|poisoned| poisoned.into_inner())
				.get_skills()
				.skills;
			for skill in skills {
				let command_name = format!("skill:{}", skill.name);
				self.skill_commands
					.insert(command_name.clone(), skill.file_path.clone());
				let mut command = SlashCommand::new(command_name);
				command.description = Some(skill.description.clone());
				commands.push(CommandEntry::Slash(command));
			}
		}
		let base_provider = CombinedAutocompleteProvider::new_with_fd_path(
			commands,
			std::path::PathBuf::from(cwd),
			self.fd_path.clone(),
		);
		let mut provider: Box<dyn rusty_tui::autocomplete::AutocompleteProvider> = Box::new(base_provider);
		let mut autocomplete_errors = Vec::new();
		if let Some(runner) = session.extension_runner() {
			for factory_id in self.autocomplete_factories.clone() {
				let base = serde_json::json!({"triggerCharacters": provider.trigger_characters()});
				match runner.invoke_autocomplete_factory(factory_id, base) {
					Ok(value) => {
						if let Some(provider_id) = value.get("providerId").and_then(Value::as_u64) {
							let triggers = value
								.get("triggerCharacters")
								.and_then(Value::as_array)
								.map(|items| items.iter().filter_map(Value::as_str).map(str::to_string).collect())
								.unwrap_or_default();
							provider = Box::new(super::extension_autocomplete::ExtensionAutocompleteProvider::new(
								Arc::clone(&runner),
								provider_id.to_string(),
								triggers,
								provider,
							));
						}
					}
					Err(error) => autocomplete_errors.push(format!("Extension autocomplete provider failed: {error}")),
				}
			}
		}
		self.default_editor.borrow_mut().set_autocomplete_provider(provider);
		for error in autocomplete_errors {
			self.show_warning(&error);
		}
	}

	pub(super) fn dispose_active_selector(&mut self) {
		self.active_selector_token = None;
		if let Some(mut dispose) = self.active_selector_dispose.take() {
			dispose();
		}
		if let Some(cancel) = self.scoped_models_refresh_cancel.take() {
			cancel.cancel();
		}
		self.scoped_models_refresh_receiver = None;
		self.scoped_models_selector = None;
	}

	pub(super) fn restore_editor_slot(&mut self) {
		if let Some(factory_id) = self.editor_component_factory
			&& let Some(runner) = self.session().extension_runner()
			&& let Ok(value) = runner.invoke_component_factory(factory_id)
			&& let Some(component_id) = value.get("componentId").and_then(Value::as_u64)
		{
			let component = runner.make_component(component_id);
			let id = self.install_editor_component(component);
			self.editor_component_id = Some(id);
			return;
		}
		let wrapper: Box<dyn Component> = Box::new(SharedComponent::new(Rc::clone(&self.default_editor)));
		let id = wrapper.as_ref() as *const dyn Component as *const () as usize;
		{
			let mut container = self.editor_container.borrow_mut();
			container.clear();
			container.add_child(wrapper);
		}
		self.editor_component_id = Some(id);
		self.renderer.borrow_mut().set_focus_component_id(Some(id));
		self.default_editor.borrow_mut().invalidate();
		self.request_render();
	}

	pub(super) fn install_editor_component(&mut self, component: Box<dyn Component>) -> usize {
		let id = component.as_ref() as *const dyn Component as *const () as usize;
		{
			let mut container = self.editor_container.borrow_mut();
			container.clear();
			container.add_child(component);
		}
		self.renderer.borrow_mut().set_focus_component_id(Some(id));
		self.request_render();
		id
	}

	pub(super) fn dispose_selector_token(&mut self, token: u64) {
		if self.active_selector_token == Some(token) {
			self.dispose_active_selector();
			self.restore_editor_slot();
		}
	}

	pub(super) fn clear_status_indicator(&mut self, kind: Option<StatusIndicatorKind>) {
		if let Some(kind) = kind
			&& self.active_status_indicator_kind != Some(kind)
		{
			return;
		}
		if let Some(indicator) = self.active_status_indicator.take() {
			indicator.dispose();
		}
		if let Some(indicator) = self.default_editor.borrow_mut().take_working_status_indicator() {
			indicator.dispose();
		}
		let was_embedded = self.active_working_indicator_embedded;
		self.active_working_indicator_embedded = false;
		self.active_status_indicator_kind = None;
		self.status_container.borrow_mut().clear();
		let mode_regular = !self.bridge.fullscreen.get();
		let clear_on_shrink = if let Ok(renderer) = self.renderer.try_borrow() {
			renderer.get_clear_on_shrink()
		} else {
			false
		};
		if !was_embedded && mode_regular && clear_on_shrink {
			// Idle status keeps the status line area from collapsing in regular mode.
			self.status_container
				.borrow_mut()
				.add_child(Box::new(self.idle_status.clone()));
		}
		self.request_render();
	}

	pub(super) fn show_status_indicator(&mut self, indicator: StatusIndicator) {
		if let Some(previous) = self.active_status_indicator.take() {
			previous.dispose();
		}
		self.active_status_indicator_kind = Some(indicator.kind);
		self.active_working_indicator_embedded = true;
		self.status_container.borrow_mut().clear();
		self.default_editor
			.borrow_mut()
			.set_working_status_indicator(Some(indicator));
	}

	pub(super) fn show_working_status_indicator(&mut self) {
		let message = self
			.working_message
			.clone()
			.unwrap_or_else(|| DEFAULT_WORKING_MESSAGE.to_string());
		let indicator = WorkingStatusIndicator::new(
			Rc::clone(&self.host),
			&message,
			self.working_indicator_options.clone(),
			None,
		);
		self.show_status_indicator(indicator);
	}

	pub(super) async fn handle_command(&mut self, command: UiCommand) {
		match command {
			UiCommand::StartupSubmit(text) => {
				self.default_editor.borrow_mut().set_text(&text);
				self.show_status("Startup is still in progress");
			}
			UiCommand::PromptSubmit(text) => self.handle_submit(text).await,
			UiCommand::Action(action) => self.handle_action(action).await,
			UiCommand::EditorChanged(is_bash_mode) => {
				let was = self.is_bash_mode;
				self.is_bash_mode = is_bash_mode;
				if was != is_bash_mode {
					self.update_editor_border_color();
				}
			}
			UiCommand::RightClickPaste => {
				if let Some(text) = read_clipboard_text().await
					&& !text.is_empty()
				{
					self.default_editor
						.borrow_mut()
						.insert_text_at_cursor(&format!("\x1b[200~{text}\x1b[201~"));
					self.request_render();
				}
			}
			UiCommand::SelectorDone { token } => self.dispose_selector_token(token),
			UiCommand::ModelSelected { token, model, persist } => {
				self.dispose_selector_token(token);
				let result = self
					.session()
					.set_model(model.clone(), Some(ModelMutationOptions { persist }))
					.await;
				if let Err(error) = result {
					self.show_error(&error);
				}
				self.update_available_provider_count();
				self.footer.borrow_mut().invalidate();
				self.update_editor_border_color();
				if persist {
					self.show_status(&format!("Default model: {}/{}", model.provider, model.id));
				} else {
					self.show_status(&format!("Model: {}", model.id));
				}
				self.maybe_warn_about_anthropic_subscription_auth(Some(model.clone()))
					.await;
			}
			UiCommand::ThinkingSelected { token, level, persist } => {
				self.dispose_selector_token(token);
				self.select_thinking_level(level, persist);
			}
			UiCommand::UserMessageSelected { token, entry_id } => {
				self.dispose_selector_token(token);
				match self.runtime.fork(&entry_id, None).await {
					Ok(result) => {
						if result.cancelled {
							self.request_render();
							return;
						}
						self.default_editor
							.borrow_mut()
							.set_text(&result.selected_text.unwrap_or_default());
						self.show_status("Forked to new session");
					}
					Err(error) => {
						self.handle_fatal_runtime_error("Failed to fork session", &error.to_string())
							.await;
					}
				}
			}
			UiCommand::TreeSelected { token, entry_id } => {
				self.handle_tree_selected(token, entry_id).await;
			}
			UiCommand::TreeCopy(text) => {
				let Some(text) = text else {
					self.show_error("Selected entry has no text to copy");
					return;
				};
				match copy_to_clipboard(&text).await {
					Ok(()) => self.show_status("Copied selected message to clipboard"),
					Err(error) => self.show_error(&error),
				}
			}
			UiCommand::TreeLabelChanged { entry_id, label } => {
				let session = self.session();
				let mut manager = session
					.session_manager
					.lock()
					.unwrap_or_else(|poisoned| poisoned.into_inner());
				let _ = manager.append_label_change(&entry_id, label.as_deref());
				drop(manager);
				self.request_render();
			}
			UiCommand::SessionSelected { token, path } => {
				self.dispose_selector_token(token);
				self.handle_resume_session(&path).await;
			}
			UiCommand::ScopedModelsChanged { enabled_ids, persist } => {
				self.scoped_models_selection_changed = true;
				self.scoped_models_enabled_ids = enabled_ids.clone();
				self.apply_scoped_models_change(enabled_ids, persist).await;
			}
			UiCommand::TrustSelected { token, selection } => {
				self.dispose_selector_token(token);
				let trust_store = crate::core::trust::ProjectTrustStore::new(&get_agent_dir());
				let _ = trust_store.set_many(&selection.updates);
				self.show_status(&format!(
					"Saved trust decision: {}. Restart {APP_NAME} for this to take effect.",
					if selection.trusted { "trusted" } else { "untrusted" }
				));
			}
			UiCommand::Settings(event) => self.handle_settings_event(event).await,
			UiCommand::ShowError(message) => self.show_error(&message),
			UiCommand::ShowWarning(message) => self.show_warning(&message),
			UiCommand::ShowNewVersion(release) => self.show_new_version_notification(release),
			UiCommand::ShowStatus(message) => self.show_status(&message),
			UiCommand::RefreshModelCatalogs => {
				self.update_available_provider_count();
				self.footer.borrow_mut().invalidate();
				self.request_render();
			}
			UiCommand::InvalidateAndRender => {
				if self.is_initialized {
					self.renderer.borrow_mut().invalidate();
					self.request_render();
				}
			}
			UiCommand::Debug => self.handle_debug_command(),
			UiCommand::Suspend => self.handle_ctrl_z(),
			UiCommand::UpdateEditorBorderColor => self.update_editor_border_color(),
			UiCommand::ExtensionUi { method, args, reply } => {
				let result = self.handle_extension_ui_request(&method, &args).await;
				let _ = reply.send(result);
			}
			UiCommand::ExtensionRuntimeAction { method, args, reply } => {
				let result = self.handle_extension_runtime_action(&method, &args).await;
				let _ = reply.send(result);
			}
			UiCommand::ExtensionResourcesDiscovered { resources } => {
				let session = self.session();
				let _ = session.apply_discovered_resources(resources);
				let themes = session
					.resource_loader
					.lock()
					.unwrap_or_else(|poisoned| poisoned.into_inner())
					.get_themes()
					.themes;
				crate::modes::interactive::theme::theme::set_registered_themes(themes);
				self.setup_autocomplete_provider();
				self.request_render();
			}
			UiCommand::ResetExtensionUI => {
				self.loaded_resources_container.borrow_mut().clear();
				self.footer_data.clear_extension_statuses();
				self.footer.borrow_mut().invalidate();
				self.default_editor.borrow_mut().on_extension_shortcut = None;
				self.update_terminal_title();
				self.working_message = None;
				self.working_visible = true;
				self.working_indicator_options = None;
				self.hidden_thinking_label = DEFAULT_HIDDEN_THINKING_LABEL.to_string();
				for (_, listener_id) in self.extension_terminal_input_listeners.drain(..) {
					self.renderer.borrow_mut().remove_input_listener(listener_id);
				}
				self.editor_component_factory = None;
				self.restore_editor_slot();
				self.autocomplete_factories.clear();
				self.setup_autocomplete_provider();
				self.extension_footer_active = false;
				self.extension_footer_factory = None;
				self.footer_container.borrow_mut().clear();
				self.footer_container
					.borrow_mut()
					.add_child(Box::new(super::host::SharedComponent::new(Rc::clone(&self.footer))));
				self.extension_header_active = false;
				if self.should_show_startup_header() {
					self.render_builtin_header();
				} else {
					let mut container = self.header_container.borrow_mut();
					container.clear();
					container.add_child(Box::new(rusty_tui::components::text::Text::with_padding("", 0, 0)));
				}
			}
			UiCommand::RebindSession { render_before_bind } => {
				self.rebind_current_session(render_before_bind).await;
				self.theme_controller.apply_from_settings();
				self.install_extension_bridge();
				self.render_extension_widgets();
				self.setup_autocomplete_provider();
				let diagnostics = self.runtime.take_unreported_diagnostics();
				for diagnostic in diagnostics {
					match diagnostic.diagnostic_type.as_str() {
						"error" => self.show_error(&diagnostic.message),
						"warning" => self.show_warning(&diagnostic.message),
						_ => self.show_status(&diagnostic.message),
					}
				}
			}
			UiCommand::PiLogoClick { column, row } => {
				let host: Rc<dyn TuiHost> = Rc::clone(&self.host);
				let mut renderer = self.renderer.borrow_mut();
				crate::modes::interactive::components::easter_egg_3d_lazy::play_pi_logo_3d(
					&mut renderer,
					host,
					column,
					row,
				);
			}
		}
	}

	pub(super) async fn handle_action(&mut self, action: EditorAction) {
		match action {
			EditorAction::Clear => self.handle_ctrl_c(),
			EditorAction::CtrlD => self.shutdown_requested = true,
			EditorAction::Suspend => self.handle_ctrl_z(),
			EditorAction::ThinkingCycle => self.cycle_thinking_level(),
			EditorAction::ModelCycleForward => self.cycle_model("forward").await,
			EditorAction::ModelCycleBackward => self.cycle_model("backward").await,
			EditorAction::ModelSelect => self.show_model_selector(None),
			EditorAction::ToolsExpand => self.toggle_tool_output_expansion(),
			EditorAction::ThinkingToggle => self.toggle_thinking_block_visibility(),
			EditorAction::ExternalEditor => {
				let command = {
					let session = self.session();
					let settings = session
						.settings_manager
						.lock()
						.unwrap_or_else(|poisoned| poisoned.into_inner());
					settings.get_external_editor_command()
				};
				let content = self.default_editor.borrow().get_expanded_text();
				self.run_external_editor(&command, &content);
			}
			EditorAction::MessageCopy => self.handle_copy_command(true, true).await,
			EditorAction::FollowUp => self.handle_follow_up().await,
			EditorAction::Dequeue => self.handle_dequeue().await,
			EditorAction::SessionNew => self.handle_clear_command().await,
			EditorAction::SessionTree => self.show_tree_selector(None),
			EditorAction::SessionFork => self.show_user_message_selector(),
			EditorAction::SessionResume => self.show_session_selector().await,
			EditorAction::PasteImage => self.handle_clipboard_paste().await,
			EditorAction::Escape => self.handle_escape().await,
		}
	}

	pub(super) fn handle_ctrl_c(&mut self) {
		let now = now_seconds();
		if now - self.last_sigint_time < 0.5 {
			self.shutdown_requested = true;
		} else {
			self.default_editor.borrow_mut().set_text("");
			self.request_render();
			self.last_sigint_time = now;
		}
	}

	#[allow(unsafe_code)]
	pub(super) fn handle_ctrl_z(&mut self) {
		if cfg!(target_os = "windows") {
			self.show_status("Suspend to background is not supported on Windows");
			return;
		}
		#[cfg(unix)]
		{
			use std::sync::atomic::Ordering;
			CTRL_Z_RESUMED.store(false, Ordering::SeqCst);
			// Ignore SIGINT while suspended so Ctrl+C in the terminal does not kill the backgrounded process.
			let previous_sigint = unsafe { libc::signal(libc::SIGINT, libc::SIG_IGN) };
			unsafe {
				libc::signal(libc::SIGCONT, mark_ctrl_z_resumed as *const () as libc::sighandler_t);
			}
			if let Ok(mut renderer) = self.renderer.try_borrow_mut() {
				renderer.stop_with_options(TuiStopOptions::default());
			}
			unsafe {
				libc::kill(0, libc::SIGTSTP);
			}
			unsafe {
				libc::signal(libc::SIGCONT, libc::SIG_DFL);
				libc::signal(libc::SIGINT, previous_sigint);
			}
			if let Ok(mut renderer) = self.renderer.try_borrow_mut() {
				renderer.start();
			}
			if let Some(program_resume) = &mut self.program_resume {
				program_resume.report_again();
			}
			if let Ok(mut renderer) = self.renderer.try_borrow_mut() {
				renderer.request_render();
			}
			let _ = CTRL_Z_RESUMED.load(Ordering::SeqCst);
		}
	}

	pub(super) async fn handle_escape(&mut self) {
		let session = self.session();
		if session.is_streaming() {
			self.restore_queued_messages_to_editor(true).await;
		} else if self.compaction_escape_active {
			session.abort_compaction();
		} else if self.retry_escape_active {
			session.abort_retry();
		} else if session.is_bash_running() {
			session.abort_bash();
		} else if self.is_bash_mode {
			self.default_editor.borrow_mut().set_text("");
			self.is_bash_mode = false;
			self.update_editor_border_color();
		} else if self.default_editor.borrow().get_text().trim().is_empty() {
			let action = {
				let settings = session
					.settings_manager
					.lock()
					.unwrap_or_else(|poisoned| poisoned.into_inner());
				settings.get_double_escape_action()
			};
			if action != "none" {
				let now = now_seconds();
				if now - self.last_escape_time < 0.5 {
					if action == "tree" {
						self.show_tree_selector(None);
					} else {
						self.show_user_message_selector();
					}
					self.last_escape_time = 0.0;
				} else {
					self.last_escape_time = now;
				}
			}
		}
	}

	pub(super) fn cycle_thinking_level(&mut self) {
		let session = self.session();
		let new_level = session.cycle_thinking_level(Some(ModelMutationOptions { persist: false }));
		match new_level {
			None => self.show_status("Current model does not support thinking"),
			Some(level) => {
				self.footer.borrow_mut().invalidate();
				self.update_editor_border_color();
				self.show_status(&format!("Thinking level: {}", thinking_level_str(level)));
			}
		}
	}

	pub(super) async fn cycle_model(&mut self, direction: &str) {
		let session = self.session();
		let cycle_direction = match direction {
			"forward" => CycleDirection::Forward,
			_ => CycleDirection::Backward,
		};
		match session.cycle_model(cycle_direction, None).await {
			Ok(None) => {
				let message = if session.get_scoped_models().is_empty() {
					"Only one model available"
				} else {
					"Only one model in scope"
				};
				self.show_status(message);
			}
			Ok(Some(result)) => {
				self.footer.borrow_mut().invalidate();
				self.update_editor_border_color();
				let thinking_str = if result.model.reasoning && result.thinking_level != ModelThinkingLevel::Off {
					format!(" (thinking: {})", thinking_level_str(result.thinking_level))
				} else {
					String::new()
				};
				self.show_status(&format!("Switched to {}{}", result.model.name, thinking_str));
				self.maybe_warn_about_anthropic_subscription_auth(Some(result.model.clone()))
					.await;
			}
			Err(error) => self.show_error(&error),
		}
	}

	pub(super) fn toggle_tool_output_expansion(&mut self) {
		self.set_tools_expanded(!self.tool_output_expanded);
	}

	pub(super) fn set_tools_expanded(&mut self, expanded: bool) {
		if expanded == self.tool_output_expanded {
			return;
		}
		self.tool_output_expanded = expanded;
		if let Some(header) = &self.builtin_header
			&& let Ok(mut header) = header.try_borrow_mut()
		{
			header.set_expanded(expanded);
		}
		self.expandable_texts.retain(|weak| {
			if let Some(text) = weak.upgrade() {
				if let Ok(mut text) = text.try_borrow_mut() {
					text.set_expanded(expanded);
				}
				true
			} else {
				false
			}
		});
		self.tool_components.retain(|weak| {
			if let Some(component) = weak.upgrade() {
				component.borrow_mut().set_expanded(expanded);
				true
			} else {
				false
			}
		});
		self.show_status(&format!(
			"Tool output: {}",
			if expanded { "expanded" } else { "collapsed" }
		));
	}

	pub(super) fn toggle_thinking_block_visibility(&mut self) {
		self.hide_thinking_block = !self.hide_thinking_block;
		{
			let __session = self.session();
			let settings = __session.settings_manager;
			settings
				.lock()
				.unwrap_or_else(|poisoned| poisoned.into_inner())
				.set_hide_thinking_block(self.hide_thinking_block);
		}
		self.assistant_components.retain(|weak| {
			if let Some(component) = weak.upgrade() {
				component.borrow_mut().set_hide_thinking_block(self.hide_thinking_block);
				true
			} else {
				false
			}
		});
		self.show_status(&format!(
			"Thinking blocks: {}",
			if self.hide_thinking_block { "hidden" } else { "visible" }
		));
	}

	pub(super) async fn handle_clipboard_paste(&mut self) {
		let result = async {
			if let Some(file_paths) = crate::utils::clipboard::read_clipboard_file_paths().await {
				if file_paths.iter().any(|path| path.chars().any(char::is_control)) {
					return Err("Clipboard file path contains control characters".to_string());
				}
				let paths = if self.is_bash_mode {
					file_paths
						.iter()
						.map(|path| {
							if !path.is_empty()
								&& path.chars().all(|c| c.is_ascii_alphanumeric() || "_-./~:@".contains(c))
							{
								path.clone()
							} else {
								format!("'{}'", path.replace('\'', "'\\''"))
							}
						})
						.collect::<Vec<_>>()
						.join(" ")
				} else {
					file_paths.join("\n")
				};
				self.default_editor.borrow_mut().insert_text_at_cursor(&paths);
				self.request_render();
				return Ok(());
			}
			match read_clipboard_image(None).await {
				Ok(Some(image)) => {
					let ext = extension_for_image_mime_type(&image.mime_type).unwrap_or("png");
					let file_name = format!("rusty-clipboard-{}.{ext}", rand::random::<u32>());
					let file_path = std::env::temp_dir().join(file_name);
					std::fs::write(&file_path, image.bytes).map_err(|error| error.to_string())?;
					self.default_editor
						.borrow_mut()
						.insert_text_at_cursor(&file_path.to_string_lossy());
					self.request_render();
					return Ok(());
				}
				Ok(None) => {}
				Err(error) => return Err(error),
			}
			if let Some(text) = read_clipboard_text().await {
				self.default_editor.borrow_mut().insert_text_at_cursor(&text);
				self.request_render();
			}
			Ok(())
		}
		.await;
		if let Err(error) = result {
			self.show_error(&format!("Failed to paste from clipboard: {error}"));
		}
	}

	pub(super) async fn handle_follow_up(&mut self) {
		let text = self.default_editor.borrow().get_expanded_text().trim().to_string();
		if text.is_empty() {
			return;
		}
		let session = self.session();
		if session.is_compacting() {
			self.queue_compaction_message(text, "followUp");
			return;
		}
		if session.is_streaming() {
			self.default_editor.borrow_mut().add_to_history(&text);
			self.default_editor.borrow_mut().set_text("");
			if let Err(error) = session
				.prompt(
					&text,
					Some(PromptOptions {
						streaming_behavior: Some(StreamingBehavior::FollowUp),
						..Default::default()
					}),
				)
				.await
			{
				self.show_error(&error);
			}
			self.update_pending_messages_display();
			self.request_render();
		} else {
			self.default_editor.borrow_mut().set_text("");
			self.handle_submit(text).await;
		}
	}

	pub(super) async fn handle_dequeue(&mut self) {
		let restored = self.restore_queued_messages_to_editor_with_count(false).await;
		if restored == 0 {
			self.show_status("No queued messages to restore");
		} else {
			self.show_status(&format!(
				"Restored {restored} queued message{} to editor",
				if restored > 1 { "s" } else { "" }
			));
		}
	}

	pub(super) async fn restore_queued_messages_to_editor(&mut self, abort: bool) {
		let _ = self.restore_queued_messages_to_editor_with_count(abort).await;
	}

	pub(super) async fn restore_queued_messages_to_editor_with_count(&mut self, abort: bool) -> usize {
		let session = self.session();
		let cleared = session.clear_queue();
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
		self.compaction_queued_messages.clear();
		let all_queued: Vec<String> = cleared
			.steering
			.iter()
			.chain(cleared.follow_up.iter())
			.chain(compaction_steering.iter())
			.chain(compaction_follow_up.iter())
			.cloned()
			.collect();
		if all_queued.is_empty() {
			self.update_pending_messages_display();
			if abort {
				let __session = self.session();
				let _ = __session.abort().await;
			}
			return 0;
		}
		let queued_text = all_queued.join("\n\n");
		let current_text = self.default_editor.borrow().get_expanded_text();
		let combined_text = [queued_text, current_text]
			.into_iter()
			.filter(|text| !text.trim().is_empty())
			.collect::<Vec<_>>()
			.join("\n\n");
		self.default_editor.borrow_mut().set_text(&combined_text);
		self.update_pending_messages_display();
		if abort {
			let __session = self.session();
			let _ = __session.abort().await;
		}
		all_queued.len()
	}

	pub(super) fn queue_compaction_message(&mut self, text: String, mode: &'static str) {
		self.compaction_queued_messages.push(CompactionQueuedMessage {
			text: text.clone(),
			mode,
		});
		self.default_editor.borrow_mut().add_to_history(&text);
		self.default_editor.borrow_mut().set_text("");
		self.update_pending_messages_display();
		self.show_status("Queued message for after compaction");
	}

	pub(super) async fn flush_compaction_queue(&mut self, will_retry: bool) {
		if self.compaction_queued_messages.is_empty() {
			return;
		}
		let queued = std::mem::take(&mut self.compaction_queued_messages);
		self.update_pending_messages_display();
		let session = self.session();
		for message in queued {
			let result: Result<(), String> = if will_retry {
				if message.mode == "followUp" {
					session.follow_up(&message.text, None, None).await.map(|_| ())
				} else {
					session.steer(&message.text, None, None).await.map(|_| ())
				}
			} else {
				session
					.prompt(
						&message.text,
						Some(PromptOptions {
							streaming_behavior: Some(if message.mode == "followUp" {
								StreamingBehavior::FollowUp
							} else {
								StreamingBehavior::Steer
							}),
							..Default::default()
						}),
					)
					.await
			};
			if let Err(error) = result {
				self.show_error(&format!("Failed to send queued message: {error}"));
				break;
			}
		}
		self.update_pending_messages_display();
	}

	pub(super) fn spawn_prompt_request(
		&self,
		text: String,
		options: Option<crate::core::agent_session::PromptOptions>,
	) {
		let session = self.session();
		let sender = Arc::clone(&self.remote_commands);
		tokio::spawn(async move {
			if let Err(error) = session.prompt(&text, options).await
				&& let Ok(sender) = sender.lock()
			{
				let _ = sender.send(UiCommand::ShowError(error));
			}
		});
	}

	pub(super) async fn handle_submit(&mut self, raw_text: String) {
		let text = raw_text.trim().to_string();
		if text.is_empty() {
			return;
		}
		let session = self.session();
		let clear_editor = |mode: &mut InteractiveMode| mode.default_editor.borrow_mut().set_text("");
		if text == "/settings" {
			self.show_settings_selector();
			clear_editor(self);
			return;
		}
		if text == "/scoped-models" {
			clear_editor(self);
			self.show_scoped_models_selector().await;
			return;
		}
		if text == "/model" || text.starts_with("/model ") {
			let search = text.strip_prefix("/model ").map(|value| value.trim().to_string());
			clear_editor(self);
			self.handle_model_command(search).await;
			return;
		}
		if text == "/thinking" || text.starts_with("/thinking ") {
			let search = text.strip_prefix("/thinking ").map(|value| value.trim().to_string());
			clear_editor(self);
			self.handle_thinking_command(search);
			return;
		}
		if text == "/export" || text.starts_with("/export ") {
			self.handle_export_command(&text).await;
			clear_editor(self);
			return;
		}
		if text == "/import" || text.starts_with("/import ") {
			self.handle_import_command(&text).await;
			clear_editor(self);
			return;
		}
		if text == "/share" {
			self.handle_share_command().await;
			clear_editor(self);
			return;
		}
		if text == "/bug" || text.starts_with("/bug ") {
			let hint = text.strip_prefix("/bug ").map(|value| value.trim().to_string());
			clear_editor(self);
			self.handle_bug_command(hint).await;
			return;
		}
		if text == "/copy" {
			self.handle_copy_command(false, false).await;
			clear_editor(self);
			return;
		}
		if text == "/name" || text.starts_with("/name ") {
			self.handle_name_command(&text);
			clear_editor(self);
			return;
		}
		if text == "/session" {
			self.handle_session_command();
			clear_editor(self);
			return;
		}
		if text == "/changelog" {
			self.handle_changelog_command();
			clear_editor(self);
			return;
		}
		if text == "/hotkeys" {
			self.handle_hotkeys_command();
			clear_editor(self);
			return;
		}
		if text == "/fork" {
			self.show_user_message_selector();
			clear_editor(self);
			return;
		}
		if text == "/clone" {
			clear_editor(self);
			self.handle_clone_command().await;
			return;
		}
		if text == "/tree" {
			self.show_tree_selector(None);
			clear_editor(self);
			return;
		}
		if text == "/trust" {
			self.show_trust_selector();
			clear_editor(self);
			return;
		}
		if text == "/login" || text.starts_with("/login ") {
			clear_editor(self);
			self.handle_login_command(text.strip_prefix("/login ").map(|value| value.trim().to_string()))
				.await;
			return;
		}
		if text == "/logout" {
			clear_editor(self);
			self.handle_logout_command().await;
			return;
		}
		if text == "/new" {
			clear_editor(self);
			self.handle_clear_command().await;
			return;
		}
		if text == "/compact" || text.starts_with("/compact ") {
			let instructions = text.strip_prefix("/compact ").map(|value| value.trim().to_string());
			clear_editor(self);
			self.handle_compact_command(instructions).await;
			return;
		}
		if text == "/reload" {
			clear_editor(self);
			self.handle_reload_command().await;
			return;
		}
		if text == "/debug" {
			self.handle_debug_command();
			clear_editor(self);
			return;
		}
		if text == "/arminsayshi" {
			self.handle_armin_says_hi();
			clear_editor(self);
			return;
		}
		if text == "/dementedelves" {
			self.handle_demented_delves();
			clear_editor(self);
			return;
		}
		if text == "/resume" {
			self.show_session_selector().await;
			clear_editor(self);
			return;
		}
		if text == "/quit" {
			clear_editor(self);
			self.shutdown_requested = true;
			return;
		}
		if text.starts_with('!') {
			let (command, is_excluded) = match text.strip_prefix("!!") {
				Some(rest) => (rest.trim().to_string(), true),
				None => (text.strip_prefix('!').unwrap_or_default().trim().to_string(), false),
			};
			if !command.is_empty() {
				if session.is_bash_running() {
					self.show_warning(&format!(
						"A bash command is already running. Press {} to cancel it first.",
						crate::modes::interactive::components::keybinding_hints::key_text("app.interrupt")
					));
					self.default_editor.borrow_mut().set_text(&text);
					return;
				}
				self.default_editor.borrow_mut().add_to_history(&text);
				self.handle_bash_command(&command, is_excluded).await;
				self.is_bash_mode = false;
				self.update_editor_border_color();
				return;
			}
		}
		if session.is_compacting() {
			self.queue_compaction_message(text, "steer");
			return;
		}
		if session.is_streaming() {
			self.default_editor.borrow_mut().add_to_history(&text);
			self.default_editor.borrow_mut().set_text("");
			self.spawn_prompt_request(
				text.clone(),
				Some(PromptOptions {
					streaming_behavior: Some(StreamingBehavior::Steer),
					..Default::default()
				}),
			);
			self.update_pending_messages_display();
			self.request_render();
			return;
		}
		self.flush_pending_bash_components();
		self.default_editor.borrow_mut().add_to_history(&text);
		self.default_editor.borrow_mut().set_text("");
		self.spawn_prompt_request(text.clone(), None);
	}

	pub(super) async fn handle_bash_command(&mut self, command: &str, exclude_from_context: bool) {
		let session = self.session();
		let mut component =
			BashExecutionComponent::new(command, Rc::clone(&self.host), exclude_from_context, self.output_pad);
		component.set_expanded(self.tool_output_expanded);
		let component = Rc::new(RefCell::new(component));
		let streaming = session.is_streaming();
		if streaming {
			self.pending_messages_container
				.borrow_mut()
				.add_child(Box::new(SharedComponent::new(Rc::clone(&component))));
			self.pending_bash_components.push(Rc::clone(&component));
		} else {
			self.chat_container
				.borrow_mut()
				.add_child(Box::new(SharedComponent::new(Rc::clone(&component))));
		}
		self.bash_component = Some(Rc::clone(&component));
		self.request_render();
		let result = session.execute_bash(
			command,
			None,
			Some(crate::core::agent_session::ExecuteBashOptions {
				exclude_from_context,
				id: None,
				operations: None,
			}),
		);
		match result {
			Ok(bash_result) => {
				if !bash_result.output.is_empty() {
					component.borrow_mut().append_output(&bash_result.output);
				}
				component.borrow_mut().set_complete(
					bash_result.exit_code,
					bash_result.cancelled,
					None,
					bash_result.full_output_path.clone(),
					bash_result.full_output_error.clone(),
				);
			}
			Err(error) => {
				component.borrow_mut().set_complete(None, false, None, None, None);
				self.show_error(&format!("Bash command failed: {error}"));
			}
		}
		self.bash_component = None;
		self.request_render();
	}

	pub(super) async fn handle_reload_command(&mut self) {
		let session = self.session();
		if session.is_streaming() {
			self.show_warning("Wait for the current response to finish before reloading.");
			return;
		}
		if session.is_compacting() {
			self.show_warning("Wait for compaction to finish before reloading.");
			return;
		}
		{
			let mut container = self.editor_container.borrow_mut();
			container.clear();
			container.add_child(Box::new(LoadedBox::new()));
		}
		self.request_render();
		let reload_result = session.reload(None).await;
		self.restore_editor_slot();
		// Rebind after reload (resources/session state refreshed in place).
		match reload_result {
			Ok(()) => {
				self.rebind_current_session(false).await;
				self.loaded_resources_container.borrow_mut().clear();
				self.extension_widgets.clear();
				self.install_extension_bridge();
				self.render_extension_widgets();
				self.setup_autocomplete_provider();
				self.show_loaded_resources(false, true);
				let saved = self.maybe_save_implicit_project_trust_after_reload();
				let models_json_error = session.model_runtime.get_error();
				if let Some(error) = models_json_error {
					self.show_warning(&format!("models.json error: {error}"));
				}
				if let Some(error) = self.keybindings.get_load_error().map(str::to_string) {
					self.show_warning(&error);
				}
				self.show_status(if saved {
					"Reloaded keybindings, extensions, skills, prompts, themes, and context files; saved project trust"
				} else {
					"Reloaded keybindings, extensions, skills, prompts, themes, and context files"
				});
			}
			Err(error) => self.show_error(&format!("Reload failed: {error}")),
		}
	}

	async fn handle_export_command(&mut self, text: &str) {
		let output_path = get_path_command_argument(text, "/export");
		let session = self.session();
		let result = async {
			if let Some(path) = output_path.as_deref()
				&& path.ends_with(".jsonl")
			{
				let file_path = session.export_to_jsonl(Some(path));
				Ok::<String, String>(file_path)
			} else {
				session
					.export_to_html(output_path.as_deref(), None)
					.await
					.map_err(|error| error.to_string())
			}
		}
		.await;
		match result {
			Ok(file_path) => self.show_status(&format!("Session exported to: {file_path}")),
			Err(error) => self.show_error(&format!("Failed to export session: {error}")),
		}
	}

	async fn handle_import_command(&mut self, text: &str) {
		let Some(input_path) = get_path_command_argument(text, "/import") else {
			self.show_error("Usage: /import <path.jsonl>");
			return;
		};
		let confirmed = self
			.show_extension_confirm("Import session", &format!("Replace current session with {input_path}?"))
			.await;
		if !confirmed {
			self.show_status("Import cancelled");
			return;
		}
		self.clear_status_indicator(None);
		match self.runtime.import_from_jsonl(&input_path, None).await {
			Ok(result) => {
				if result.cancelled {
					self.show_status("Import cancelled");
				} else {
					self.show_status(&format!("Session imported from: {input_path}"));
				}
			}
			Err(error) => {
				self.handle_fatal_runtime_error("Failed to import session", &error.to_string())
					.await
			}
		}
		clear_editor(self);
		let _ = text;
	}

	async fn handle_share_command(&mut self) {
		let session = self.session();
		let host = Box::new(OverlayHostBridge::from_mode(self));
		let mut context = SessionShareContext {
			session,
			ui: Rc::clone(&self.host),
			host,
		};
		share_session(&mut context).await;
		self.restore_editor_slot();
	}

	async fn handle_bug_command(&mut self, hint: Option<String>) {
		let session = self.session();
		let host = Box::new(OverlayHostBridge::from_mode(self));
		let mut context = crate::modes::interactive::bug_report::BugReportContext {
			session,
			ui: Rc::clone(&self.host),
			keybindings: self.keybindings.clone(),
			host,
		};
		crate::modes::interactive::bug_report::report_bug(&mut context, hint).await;
		self.restore_editor_slot();
	}

	async fn handle_copy_command(&mut self, flash_confirmation: bool, prefer_selection: bool) {
		if prefer_selection
			&& self.bridge.fullscreen.get()
			&& !self.renderer.borrow().get_copy_on_select()
			&& self.renderer.borrow().has_active_selection()
		{
			let copied = self.renderer.borrow_mut().copy_active_selection_to_clipboard();
			if copied {
				return;
			}
		}
		let __session = self.session();
		let text = __session.get_last_assistant_text();
		let Some(text) = text else {
			self.show_error("No agent messages to copy yet.");
			return;
		};
		match copy_to_clipboard(&text).await {
			Ok(()) => {
				if flash_confirmation && self.bridge.fullscreen.get() {
					self.renderer.borrow_mut().flash("Copied!", None);
				} else {
					self.show_status("Copied last agent message to clipboard");
				}
			}
			Err(error) => self.show_error(&error),
		}
	}

	fn handle_name_command(&mut self, text: &str) {
		let name = text.strip_prefix("/name").unwrap_or("").trim().to_string();
		if name.is_empty() {
			let __session = self.session();
			let current_name = __session
				.session_manager
				.lock()
				.unwrap_or_else(|poisoned| poisoned.into_inner())
				.get_session_name();
			if let Some(current_name) = current_name {
				self.chat_container.borrow_mut().add_child(Box::new(Spacer::new(1.0)));
				let message = format!("Session name: {current_name}");
				self.chat_container.borrow_mut().add_child(Box::new(ThemedText::new(
					Box::new(move || theme().fg("dim", &message)),
					1,
					0,
				)));
			} else {
				self.show_warning("Usage: /name <name>");
			}
			self.request_render();
			return;
		}
		let session = self.session();
		session.set_session_name(&name);
		let session_name = session
			.session_manager
			.lock()
			.unwrap_or_else(|poisoned| poisoned.into_inner())
			.get_session_name();
		if session_name.as_deref() != Some(name.as_str()) {
			self.show_warning(&format!(
				"Session name was normalized from {name:?} to {:?}",
				session_name.clone().unwrap_or_default()
			));
		}
		self.chat_container.borrow_mut().add_child(Box::new(Spacer::new(1.0)));
		let display_name = session_name.unwrap_or(name);
		let message = format!("Session name set: {display_name}");
		self.chat_container.borrow_mut().add_child(Box::new(ThemedText::new(
			Box::new(move || theme().fg("dim", &message)),
			1,
			0,
		)));
		self.request_render();
	}

	fn handle_session_command(&mut self) {
		let session = self.session();
		let stats = session.get_session_stats();
		let session_name = session
			.session_manager
			.lock()
			.unwrap_or_else(|poisoned| poisoned.into_inner())
			.get_session_name();
		let mut info = format!("{}\n\n", theme().bold("Session Info"));
		if let Some(name) = &session_name {
			info += &format!("{} {}\n", theme().fg("dim", "Name:"), name);
		}
		info += &format!(
			"{} {}\n",
			theme().fg("dim", "File:"),
			stats.session_file.clone().unwrap_or_else(|| "In-memory".to_string())
		);
		info += &format!("{} {}\n\n", theme().fg("dim", "ID:"), stats.session_id);
		info += &format!("{}\n", theme().bold("Messages"));
		info += &format!("{} {}\n", theme().fg("dim", "Total:"), stats.total_messages);
		info += &format!("{} {}\n", theme().fg("dim", "User:"), stats.user_messages);
		info += &format!("{} {}\n", theme().fg("dim", "Assistant:"), stats.assistant_messages);
		info += &format!(
			"{} {} calls, {} results\n\n",
			theme().fg("dim", "Tools:"),
			stats.tool_calls,
			stats.tool_results
		);
		info += &format!("{}\n", theme().bold("Tokens"));
		let prompt_tokens = stats.tokens.input + stats.tokens.cache_read + stats.tokens.cache_write;
		info += &format!("{} {}\n", theme().fg("dim", "Input:"), format_count(prompt_tokens));
		if prompt_tokens > 0.0 && (stats.tokens.cache_read > 0.0 || stats.tokens.cache_write > 0.0) {
			info += &format!(
				"  {} {} ({:.1}%)\n",
				theme().fg("dim", "Cached:"),
				format_count(stats.tokens.cache_read),
				(stats.tokens.cache_read / prompt_tokens) * 100.0
			);
			info += &format!(
				"  {} {}\n",
				theme().fg("dim", "Uncached:"),
				format_count(stats.tokens.input + stats.tokens.cache_write)
			);
		}
		info += &format!(
			"{} {}\n",
			theme().fg("dim", "Output:"),
			format_count(stats.tokens.output)
		);
		info += &format!("{} {}\n", theme().fg("dim", "Total:"), format_count(stats.tokens.total));
		info += &format!("\n{}\n", theme().bold("Cost"));
		info += &format!("{} ${:.3}", theme().fg("dim", "Total:"), stats.cost);
		self.chat_container.borrow_mut().add_child(Box::new(Spacer::new(1.0)));
		self.chat_container
			.borrow_mut()
			.add_child(Box::new(ThemedText::new(Box::new(move || info.clone()), 1, 0)));
		self.request_render();
	}

	fn handle_changelog_command(&mut self) {
		let changelog_path = get_changelog_path();
		let mut all_entries = parse_changelog(Path::new(&changelog_path));
		all_entries.reverse();
		let changelog_markdown = if all_entries.is_empty() {
			"No changelog entries found.".to_string()
		} else {
			all_entries
				.iter()
				.map(|entry| {
					normalize_changelog_links(
						&entry.content,
						&format!("{}.{}.{}", entry.major, entry.minor, entry.patch),
					)
				})
				.collect::<Vec<_>>()
				.join("\n\n")
		};
		self.chat_container.borrow_mut().add_child(Box::new(Spacer::new(1.0)));
		self.chat_container.borrow_mut().add_child(Box::new(
			crate::modes::interactive::components::dynamic_border::DynamicBorder::new(None),
		));
		self.chat_container.borrow_mut().add_child(Box::new(ThemedText::new(
			Box::new(|| theme().bold(&theme().fg("accent", "What's New"))),
			1,
			0,
		)));
		self.chat_container.borrow_mut().add_child(Box::new(Spacer::new(1.0)));
		self.chat_container
			.borrow_mut()
			.add_child(Box::new(self.create_changelog_markdown(&changelog_markdown, 1, 1)));
		self.chat_container.borrow_mut().add_child(Box::new(
			crate::modes::interactive::components::dynamic_border::DynamicBorder::new(None),
		));
		self.request_render();
	}

	fn handle_hotkeys_command(&mut self) {
		let key = |name: &str| crate::modes::interactive::components::keybinding_hints::key_display_text(name);
		let hotkeys = format!(
			"**Navigation**\n| Key | Action |\n|-----|--------|\n| `{}` / `{}` / `{}` / `{}` | Move cursor / browse history |\n| `{}` / `{}` | Move by word |\n| `{}` | Start of line |\n| `{}` | End of line |\n| `{}` / `{}` | Scroll by page |\n\n**Editing**\n| Key | Action |\n|-----|--------|\n| `{}` | Send message |\n| `{}` | New line |\n| `{}` | Delete word backwards |\n| `{}` | Delete word forwards |\n| `{}` | Delete to start of line |\n| `{}` | Delete to end of line |\n| `{}` | Paste the most-recently-deleted text |\n| `{}` | Cycle through the deleted text after pasting |\n| `{}` | Undo |\n\n**Other**\n| Key | Action |\n|-----|--------|\n| `{}` | Path completion / accept autocomplete |\n| `{}` | Cancel autocomplete |\n| `{}` | Abort streaming or running bash command |\n| `{}` | Clear editor (first) / exit (second) |\n| `{}` | Exit (when editor is empty) |\n| `{}` | Suspend to background |\n| `{}` | Cycle thinking level |\n| `{}` / `{}` | Cycle models |\n| `{}` | Open model selector |\n| `{}` | Toggle tool output expansion |\n| `{}` | Toggle thinking block visibility |\n| `{}` | Edit message in external editor |\n| `{}` | Copy selection or last assistant message |\n| `{}` | Queue follow-up message |\n| `{}` | Restore queued messages |\n| `{}` | Paste files on macOS, images, or text from clipboard |\n| `/` | Slash commands |\n| `!` | Run bash command |\n| `!!` | Run bash command (excluded from context) |\n",
			key("tui.editor.cursorUp"),
			key("tui.editor.cursorDown"),
			key("tui.editor.cursorLeft"),
			key("tui.editor.cursorRight"),
			key("tui.editor.cursorWordLeft"),
			key("tui.editor.cursorWordRight"),
			key("tui.editor.cursorLineStart"),
			key("tui.editor.cursorLineEnd"),
			key("tui.editor.pageUp"),
			key("tui.editor.pageDown"),
			key("tui.input.submit"),
			key("tui.input.newLine"),
			key("tui.editor.deleteWordBackward"),
			key("tui.editor.deleteWordForward"),
			key("tui.editor.deleteToLineStart"),
			key("tui.editor.deleteToLineEnd"),
			key("tui.editor.yank"),
			key("tui.editor.yankPop"),
			key("tui.editor.undo"),
			key("tui.input.tab"),
			key("tui.select.cancel"),
			key("app.interrupt"),
			key("app.clear"),
			key("app.exit"),
			key("app.suspend"),
			key("app.thinking.cycle"),
			key("app.model.cycleForward"),
			key("app.model.cycleBackward"),
			key("app.model.select"),
			key("app.tools.expand"),
			key("app.thinking.toggle"),
			key("app.editor.external"),
			key("app.message.copy"),
			key("app.message.followUp"),
			key("app.message.dequeue"),
			key("app.clipboard.pasteImage"),
		);
		self.chat_container.borrow_mut().add_child(Box::new(Spacer::new(1.0)));
		self.chat_container.borrow_mut().add_child(Box::new(
			crate::modes::interactive::components::dynamic_border::DynamicBorder::new(None),
		));
		self.chat_container.borrow_mut().add_child(Box::new(ThemedText::new(
			Box::new(|| theme().bold(&theme().fg("accent", "Keyboard Shortcuts"))),
			1,
			0,
		)));
		self.chat_container.borrow_mut().add_child(Box::new(Spacer::new(1.0)));
		self.chat_container
			.borrow_mut()
			.add_child(Box::new(rusty_tui::components::markdown::Markdown::with_style(
				hotkeys.trim(),
				1,
				1,
				self.get_markdown_theme_with_settings()
					.unwrap_or_else(get_markdown_theme),
				None,
				None,
			)));
		self.chat_container.borrow_mut().add_child(Box::new(
			crate::modes::interactive::components::dynamic_border::DynamicBorder::new(None),
		));
		self.request_render();
	}

	pub(super) async fn handle_clear_command(&mut self) {
		self.clear_status_indicator(None);
		match self.runtime.new_session(None).await {
			Ok(result) => {
				if result.cancelled {
					return;
				}
				self.chat_container.borrow_mut().add_child(Box::new(Spacer::new(1.0)));
				self.chat_container.borrow_mut().add_child(Box::new(ThemedText::new(
					Box::new(|| theme().fg("accent", "✓ New session started")),
					1,
					1,
				)));
				self.request_render();
			}
			Err(error) => {
				self.handle_fatal_runtime_error("Failed to create session", &error.to_string())
					.await
			}
		}
	}

	pub(super) async fn handle_clone_command(&mut self) {
		let __session = self.session();
		let leaf_id = __session
			.session_manager
			.lock()
			.unwrap_or_else(|poisoned| poisoned.into_inner())
			.get_leaf_id()
			.map(str::to_string);
		let Some(leaf_id) = leaf_id else {
			self.show_status("Nothing to clone yet");
			return;
		};
		match self
			.runtime
			.fork(
				&leaf_id,
				Some(ForkOptions {
					position: Some(crate::core::agent_session_runtime::ForkPosition::At),
					with_session: None,
				}),
			)
			.await
		{
			Ok(result) => {
				if result.cancelled {
					self.request_render();
					return;
				}
				self.default_editor.borrow_mut().set_text("");
				self.show_status("Cloned to new session");
			}
			Err(error) => {
				self.handle_fatal_runtime_error("Failed to fork session", &error.to_string())
					.await
			}
		}
	}

	pub(super) async fn handle_compact_command(&mut self, custom_instructions: Option<String>) {
		self.clear_status_indicator(None);
		let __session = self.session();
		let _ = __session.compact(custom_instructions.as_deref()).await;
	}

	pub(super) async fn handle_resume_session(&mut self, path: &str) {
		self.clear_status_indicator(None);
		match self
			.runtime
			.switch_session(
				path,
				Some(SwitchSessionOptions {
					project_trust_context_factory: Some(Arc::new(|_cwd| {
						crate::core::agent_session_runtime::ProjectTrustContext::default()
					})),
					..Default::default()
				}),
			)
			.await
		{
			Ok(result) => {
				if result.cancelled {
					return;
				}
				self.show_status("Resumed session");
			}
			Err(error) => {
				self.handle_fatal_runtime_error("Failed to resume session", &error.to_string())
					.await
			}
		}
	}

	fn handle_debug_command(&mut self) {
		let debug_log_path = crate::config::get_debug_log_path();
		let session = self.session();
		let width = self.bridge.cols.get();
		let height = self.bridge.rows.get();
		let all_lines = self.renderer.borrow_mut().render(width);
		let mut debug_data = format!(
			"Debug output at {}\nTerminal: {width}x{height}\nTotal lines: {}\n\n=== All rendered lines with visible widths ===\n",
			crate::utils::time::now_iso(),
			all_lines.len()
		);
		for (index, line) in all_lines.iter().enumerate() {
			let width = rusty_tui::utils::visible_width(line);
			let escaped = serde_json::to_string(line).unwrap_or_else(|_| String::from("\"\""));
			debug_data.push_str(&format!("[{index}] (w={width}) {escaped}\n"));
		}
		debug_data.push_str("\n=== Agent messages (JSONL) ===\n");
		for message in session.messages() {
			debug_data.push_str(&serde_json::to_string(&message).unwrap_or_default());
			debug_data.push('\n');
		}
		if let Some(parent) = Path::new(&debug_log_path).parent() {
			let _ = std::fs::create_dir_all(parent);
		}
		if let Err(error) = std::fs::write(&debug_log_path, debug_data) {
			self.show_error(&format!("Failed to write debug log: {error}"));
			return;
		}
		self.chat_container.borrow_mut().add_child(Box::new(Spacer::new(1.0)));
		self.chat_container.borrow_mut().add_child(Box::new(ThemedText::new(
			Box::new(move || {
				format!(
					"{}\n{}",
					theme().fg("accent", "✓ Debug log written"),
					theme().fg("muted", &debug_log_path)
				)
			}),
			1,
			1,
		)));
		self.request_render();
	}

	fn handle_armin_says_hi(&mut self) {
		let host: Rc<dyn TuiHost> = Rc::clone(&self.host);
		let mut renderer = self.renderer.borrow_mut();
		if crate::modes::interactive::components::easter_egg_3d_lazy::play_armin_3d(&mut renderer, host) {
			return;
		}
		drop(renderer);
		self.chat_container.borrow_mut().add_child(Box::new(Spacer::new(1.0)));
		let armin = crate::modes::interactive::components::armin::ArminComponent::new(Rc::clone(&self.host));
		self.chat_container.borrow_mut().add_child(Box::new(armin));
		self.request_render();
	}

	fn handle_demented_delves(&mut self) {
		self.chat_container.borrow_mut().add_child(Box::new(Spacer::new(1.0)));
		self.chat_container.borrow_mut().add_child(Box::new(
			crate::modes::interactive::components::earendil_announcement::EarendilAnnouncementComponent::new(),
		));
		self.request_render();
	}

	async fn handle_model_command(&mut self, search_term: Option<String>) {
		let Some(search_term) = search_term else {
			self.show_model_selector(None);
			return;
		};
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
		if let Some(model) = find_exact_model_reference_match(&search_term, &models) {
			match session
				.set_model(model.clone(), Some(ModelMutationOptions { persist: false }))
				.await
			{
				Ok(()) => {
					self.footer.borrow_mut().invalidate();
					self.update_editor_border_color();
					self.show_status(&format!("Model: {}", model.id));
					self.maybe_warn_about_anthropic_subscription_auth(Some(model.clone()))
						.await;
				}
				Err(error) => self.show_error(&error),
			}
			return;
		}
		self.show_model_selector(Some(search_term));
	}

	fn handle_thinking_command(&mut self, search_term: Option<String>) {
		let __session = self.session();
		let available = __session.get_available_thinking_levels();
		let Some(search_term) = search_term else {
			self.show_thinking_selector();
			return;
		};
		let normalized = search_term.trim().to_ascii_lowercase();
		let Some(level) = available
			.iter()
			.copied()
			.find(|candidate| thinking_level_str(*candidate).eq_ignore_ascii_case(&normalized))
		else {
			self.show_error(&format!(
				"Unknown thinking level \"{search_term}\". Available levels: {}.",
				available
					.iter()
					.map(|level| thinking_level_str(*level))
					.collect::<Vec<_>>()
					.join(", ")
			));
			return;
		};
		self.select_thinking_level(level, false);
	}

	pub(super) fn select_thinking_level(&mut self, level: ModelThinkingLevel, persist: bool) {
		let session = self.session();
		session.set_thinking_level(level, Some(ModelMutationOptions { persist }));
		self.footer.borrow_mut().invalidate();
		self.update_editor_border_color();
		let message = if persist {
			format!("Default thinking level: {}", thinking_level_str(level))
		} else {
			format!("Thinking level: {}", thinking_level_str(level))
		};
		self.show_status(&message);
	}

	fn login_provider_options(&self, auth_type: Option<SelectorAuthType>) -> Vec<AuthSelectorProvider> {
		let session = self.session();
		let runtime = &session.model_runtime;
		let mut options = Vec::new();
		for provider in runtime.get_providers() {
			let id = provider.id();
			let auth = provider.auth();
			let auth_status = runtime.get_provider_auth_status(id);
			let status = if auth_status.configured {
				let resolved_type = if runtime.is_using_oauth(id) {
					SelectorAuthType::OAuth
				} else {
					SelectorAuthType::ApiKey
				};
				Some(AuthSelectorStatus::Configured {
					auth_type: resolved_type,
					source: auth_status.label.clone().or(auth_status.source.clone()),
				})
			} else if auth_status.source.as_deref() == Some("stored") {
				Some(AuthSelectorStatus::Unresolved)
			} else {
				None
			};
			let subscription = auth.oauth.as_ref().map(|oauth| oauth.is_subscription());
			if (auth_type.is_none() || auth_type == Some(SelectorAuthType::OAuth))
				&& let Some(oauth) = &auth.oauth
			{
				options.push(AuthSelectorProvider {
					id: id.to_string(),
					name: provider.name().to_string(),
					auth_type: SelectorAuthType::OAuth,
					method: Some(AuthMethod {
						name: oauth.name().to_string(),
						can_login: true,
						login_label: oauth.login_label().map(str::to_string),
						signed_in_label: oauth.signed_in_label().map(str::to_string),
					}),
					status: status.clone(),
					subscription,
				});
			}
			if (auth_type.is_none() || auth_type == Some(SelectorAuthType::ApiKey))
				&& let Some(api_key) = &auth.api_key
			{
				options.push(AuthSelectorProvider {
					id: id.to_string(),
					name: provider.name().to_string(),
					auth_type: SelectorAuthType::ApiKey,
					method: Some(AuthMethod {
						name: api_key.name().to_string(),
						can_login: api_key.has_login(),
						login_label: None,
						signed_in_label: None,
					}),
					status: status.clone(),
					subscription,
				});
			}
		}
		// Stable: a provider's account option was pushed before its API key option.
		options.sort_by(|a, b| compare_providers((&a.id, &a.name), (&b.id, &b.name)));
		options
	}

	async fn logout_provider_options(&self) -> Result<Vec<AuthSelectorProvider>, String> {
		let session = self.session();
		let credentials = session.model_runtime.list_credentials(None).await?;
		let mut options: Vec<AuthSelectorProvider> = credentials
			.into_iter()
			.map(|info| {
				let auth_type = if info.credential_type == "oauth" {
					SelectorAuthType::OAuth
				} else {
					SelectorAuthType::ApiKey
				};
				let provider = session.model_runtime.get_provider(&info.provider_id);
				let name = provider
					.as_ref()
					.map(|provider| provider.name().to_string())
					.unwrap_or_else(|| info.provider_id.clone());
				let subscription = provider
					.as_ref()
					.and_then(|provider| provider.auth().oauth.as_ref().map(|oauth| oauth.is_subscription()));
				AuthSelectorProvider {
					id: info.provider_id,
					name,
					auth_type,
					method: None,
					status: Some(AuthSelectorStatus::Configured {
						auth_type,
						source: Some("stored credential".to_string()),
					}),
					subscription,
				}
			})
			.collect();
		options.sort_by(|a, b| compare_providers((&a.id, &a.name), (&b.id, &b.name)));
		Ok(options)
	}

	async fn handle_logout_command(&mut self) {
		let provider_options = match self.logout_provider_options().await {
			Ok(options) => options,
			Err(error) => {
				self.show_error(&format!("Could not read stored credentials: {error}"));
				return;
			}
		};
		if provider_options.is_empty() {
			self.show_status(
                "No stored credentials to remove. /logout only removes credentials saved by /login; environment variables and models.json config are unchanged.",
            );
			return;
		}
		let (sender, mut receiver) = oneshot::channel::<Option<AuthSelectorProvider>>();
		let sender = Rc::new(RefCell::new(Some(sender)));
		let options_for_select = provider_options.clone();
		let select_sender = Rc::clone(&sender);
		let cancel_sender = Rc::clone(&sender);
		let ui = Rc::clone(&self.host);
		let selector = OAuthSelectorComponent::new(
			AuthSelectorMode::Logout,
			provider_options,
			Box::new(move |provider_id, _auth_type| {
				let selected = options_for_select
					.iter()
					.find(|provider| provider.id == provider_id)
					.cloned();
				if let Some(sender) = select_sender.borrow_mut().take() {
					let _ = sender.send(selected);
				}
			}),
			Box::new(move || {
				if let Some(sender) = cancel_sender.borrow_mut().take() {
					let _ = sender.send(None);
				}
			}),
			None,
			Some(ui),
		);
		self.install_editor_component(Box::new(selector));
		let selected = self.wait_for(|| receiver.try_recv().ok().flatten()).await;
		self.restore_editor_slot();
		let Some(option) = selected else {
			return;
		};
		let session = self.session();
		match session.model_runtime.logout_with_error(&option.id, None).await {
			Ok(()) => {
				self.update_available_provider_count();
				self.footer.borrow_mut().invalidate();
				let message = if option.auth_type == SelectorAuthType::OAuth {
					format!("Logged out of {}", option.name)
				} else {
					format!(
						"Removed stored API key for {}. Environment variables and models.json config are unchanged.",
						option.name
					)
				};
				self.show_status(&message);
			}
			Err(AuthOperationError::CredentialSynchronization(error)) => self.show_error(&format!(
				"Credentials removed for {}, but local model state could not be synchronized: {error}",
				option.name
			)),
			Err(error) => self.show_error(&format!("Logout failed: {error}")),
		}
	}

	async fn handle_login_command(&mut self, provider: Option<String>) {
		let Some(provider_ref) = provider else {
			self.login_auth_type_flow(None).await;
			return;
		};
		let provider_ref = provider_ref.trim().to_string();
		let options = self.login_provider_options(None);
		let matched: Vec<AuthSelectorProvider> = find_matching_providers(&options, &provider_ref)
			.into_iter()
			.cloned()
			.collect();
		if matched.len() == 1 {
			self.start_provider_login(matched[0].clone()).await;
			return;
		}
		if matched.len() > 1 {
			let ids: std::collections::HashSet<&str> = matched.iter().map(|provider| provider.id.as_str()).collect();
			if ids.len() == 1 {
				self.login_matched_provider_flow(matched).await;
				return;
			}
		}
		self.login_provider_flow(None, Some(provider_ref)).await;
	}

	async fn login_auth_type_flow(&mut self, provider_options: Option<Vec<AuthSelectorProvider>>) {
		loop {
			let Some(choice) = self.show_login_auth_type_selector(provider_options.clone()).await else {
				return;
			};
			match choice {
				LoginAuthChoice::Provider(option) => {
					let outcome = self.start_provider_login(option).await;
					if outcome == ProviderLoginOutcome::Done {
						return;
					}
				}
				LoginAuthChoice::AuthType(auth_type) => loop {
					let Some(option) = self.show_login_provider_selector(Some(auth_type), None).await else {
						break;
					};
					let outcome = self.start_provider_login(option).await;
					if outcome == ProviderLoginOutcome::Done {
						return;
					}
				},
			}
		}
	}

	async fn login_matched_provider_flow(&mut self, provider_options: Vec<AuthSelectorProvider>) {
		let auth_types: std::collections::HashSet<SelectorAuthType> =
			provider_options.iter().map(|provider| provider.auth_type).collect();
		if auth_types.len() == 1 {
			self.start_provider_login(provider_options[0].clone()).await;
			return;
		}
		loop {
			let Some(choice) = self.show_login_auth_type_selector(Some(provider_options.clone())).await else {
				return;
			};
			let LoginAuthChoice::Provider(option) = choice else {
				return;
			};
			let outcome = self.start_provider_login(option).await;
			if outcome == ProviderLoginOutcome::Done {
				return;
			}
		}
	}

	async fn login_provider_flow(&mut self, auth_type: Option<SelectorAuthType>, initial_search: Option<String>) {
		loop {
			let Some(option) = self
				.show_login_provider_selector(auth_type, initial_search.clone())
				.await
			else {
				if auth_type.is_some() {
					self.login_auth_type_flow(None).await;
				}
				return;
			};
			let outcome = self.start_provider_login(option).await;
			if outcome == ProviderLoginOutcome::Done {
				return;
			}
		}
	}

	async fn show_login_auth_type_selector(
		&mut self,
		provider_options: Option<Vec<AuthSelectorProvider>>,
	) -> Option<LoginAuthChoice> {
		let radius_option = if provider_options.is_none() {
			self.login_provider_options(Some(SelectorAuthType::OAuth))
				.into_iter()
				.find(|provider| provider.id == RADIUS_PROVIDER_ID)
		} else {
			None
		};
		let radius_text = radius_option
			.as_ref()
			.map(|provider| format!("Sign in with {}", provider.name));
		let radius_label = radius_option.as_ref().map(|provider| {
			format!(
				"{}{}",
				radius_text.as_deref().unwrap_or(""),
				format_auth_selector_provider_status(provider)
			)
		});
		let oauth_provider = provider_options.as_ref().and_then(|options| {
			options
				.iter()
				.find(|provider| provider.auth_type == SelectorAuthType::OAuth)
		});
		let oauth_login_label =
			oauth_provider.and_then(|provider| provider.method.as_ref().and_then(|method| method.login_label.clone()));
		let subscription_label = oauth_login_label.unwrap_or_else(|| "Sign in with an account".to_string());
		let api_key_label = "Sign in with an API key".to_string();
		let (has_oauth, has_api_key) = match &provider_options {
			Some(options) => (
				options
					.iter()
					.any(|provider| provider.auth_type == SelectorAuthType::OAuth),
				options
					.iter()
					.any(|provider| provider.auth_type == SelectorAuthType::ApiKey),
			),
			None => (true, true),
		};
		let mut labels: Vec<String> = Vec::new();
		let mut choices: Vec<LoginAuthChoice> = Vec::new();
		if has_oauth {
			labels.push(subscription_label.clone());
			choices.push(LoginAuthChoice::AuthType(SelectorAuthType::OAuth));
		}
		if has_api_key {
			labels.push(api_key_label.clone());
			choices.push(LoginAuthChoice::AuthType(SelectorAuthType::ApiKey));
		}
		if let (Some(label), Some(option)) = (radius_label.clone(), radius_option.clone()) {
			labels.push(label);
			choices.push(LoginAuthChoice::Provider(option));
		}
		if labels.is_empty() {
			self.show_status("No login methods available.");
			return None;
		}
		let title = match &provider_options {
			Some(options) => {
				let provider_name = options
					.first()
					.map(|provider| provider.name.clone())
					.unwrap_or_default();
				format!("Select authentication method for {provider_name}:")
			}
			None => "Select authentication method:".to_string(),
		};
		let (sender, mut receiver) = oneshot::channel::<Option<String>>();
		let sender = Rc::new(RefCell::new(Some(sender)));
		let select_sender = Rc::clone(&sender);
		let cancel_sender = Rc::clone(&sender);
		let ui = Rc::clone(&self.host);
		let on_select = Box::new(move |label: String| {
			if let Some(sender) = select_sender.borrow_mut().take() {
				let _ = sender.send(Some(label));
			}
		});
		let on_cancel = Box::new(move || {
			if let Some(sender) = cancel_sender.borrow_mut().take() {
				let _ = sender.send(None);
			}
		});
		let component: Box<dyn Component> = if let (Some(label), Some(text)) = (radius_label, radius_text) {
			Box::new(create_login_menu_selector(
				ui,
				&title,
				labels.clone(),
				RadiusOption { label, text },
				on_select,
				on_cancel,
			))
		} else {
			Box::new(ExtensionSelectorComponent::new(
				&title,
				labels.clone(),
				on_select,
				on_cancel,
				Some(ExtensionSelectorOptions {
					ui: Some(ui),
					timeout: None,
					on_toggle_tools_expanded: None,
					description: None,
				}),
			))
		};
		self.install_editor_component(component);
		let chosen = self.wait_for(|| receiver.try_recv().ok().flatten()).await;
		self.restore_editor_slot();
		let chosen = chosen?;
		if let Some(options) = provider_options {
			let auth_type = if chosen == subscription_label {
				SelectorAuthType::OAuth
			} else if chosen == api_key_label {
				SelectorAuthType::ApiKey
			} else {
				return None;
			};
			return options
				.into_iter()
				.find(|provider| provider.auth_type == auth_type)
				.map(LoginAuthChoice::Provider);
		}
		let index = labels.iter().position(|label| *label == chosen)?;
		choices.into_iter().nth(index)
	}

	async fn show_login_provider_selector(
		&mut self,
		auth_type: Option<SelectorAuthType>,
		initial_search: Option<String>,
	) -> Option<AuthSelectorProvider> {
		let provider_options = self.login_provider_options(auth_type);
		if provider_options.is_empty() {
			let message = match auth_type {
				Some(SelectorAuthType::OAuth) => "No account providers available.",
				Some(SelectorAuthType::ApiKey) => "No API key providers available.",
				None => "No login providers available.",
			};
			self.show_status(message);
			return None;
		}
		let (sender, mut receiver) = oneshot::channel::<Option<AuthSelectorProvider>>();
		let sender = Rc::new(RefCell::new(Some(sender)));
		let options_for_select = provider_options.clone();
		let select_sender = Rc::clone(&sender);
		let cancel_sender = Rc::clone(&sender);
		let selector = OAuthSelectorComponent::new(
			AuthSelectorMode::Login,
			provider_options,
			Box::new(move |provider_id, selected_auth_type| {
				let selected = options_for_select
					.iter()
					.find(|provider| provider.id == provider_id && provider.auth_type == selected_auth_type)
					.cloned();
				if let Some(sender) = select_sender.borrow_mut().take() {
					let _ = sender.send(selected);
				}
			}),
			Box::new(move || {
				if let Some(sender) = cancel_sender.borrow_mut().take() {
					let _ = sender.send(None);
				}
			}),
			initial_search.as_deref(),
			Some(Rc::clone(&self.host)),
		);
		self.install_editor_component(Box::new(selector));
		let selected = self.wait_for(|| receiver.try_recv().ok().flatten()).await;
		self.restore_editor_slot();
		selected
	}

	async fn start_provider_login(&mut self, option: AuthSelectorProvider) -> ProviderLoginOutcome {
		match option.auth_type {
			SelectorAuthType::OAuth => self.show_login_dialog_flow(&option).await,
			SelectorAuthType::ApiKey => {
				if option.method.as_ref().is_some_and(|method| method.can_login) {
					self.show_api_key_login_dialog_flow(&option).await
				} else {
					self.show_ambient_auth_dialog_flow(&option).await
				}
			}
		}
	}

	fn install_login_dialog(&mut self, dialog: &Rc<RefCell<LoginDialogComponent>>) {
		let component: Box<dyn Component> = Box::new(SharedComponent::new(Rc::clone(dialog)));
		self.install_editor_component(component);
		self.request_render();
	}

	fn start_login_task(
		&self,
		provider_id: &str,
		auth_type: SelectorAuthType,
		signal: tokio_util::sync::CancellationToken,
	) -> (
		mpsc::Receiver<LoginInteractionMessage>,
		mpsc::Receiver<Result<(), AuthOperationError>>,
	) {
		let (interaction_sender, interaction_receiver) = mpsc::channel();
		let (completion_sender, completion_receiver) = mpsc::channel();
		let runtime = Arc::clone(&self.session().model_runtime);
		let settings = Arc::clone(&self.session().settings_manager);
		let device_id: Arc<dyn Fn() -> String + Send + Sync> = Arc::new(move || {
			settings
				.lock()
				.unwrap_or_else(|poisoned| poisoned.into_inner())
				.get_or_create_device_id()
		});
		let login_options = LoginOptions {
			device_id: Some(device_id),
			agent_name: None,
		};
		let provider_id = provider_id.to_string();
		let ai_auth_type = match auth_type {
			SelectorAuthType::OAuth => rusty_ai::auth::types::AuthType::OAuth,
			SelectorAuthType::ApiKey => rusty_ai::auth::types::AuthType::ApiKey,
		};
		if let Ok(handle) = tokio::runtime::Handle::try_current() {
			handle.spawn(async move {
				let interaction = LoginInteraction {
					sender: Mutex::new(interaction_sender),
					signal,
				};
				let result = runtime
					.login_with_error(&provider_id, ai_auth_type, &interaction, Some(login_options))
					.await
					.map(|_| ());
				let _ = completion_sender.send(result);
			});
		} else {
			let _ = completion_sender.send(Err(AuthOperationError::Message(
				"Login requires an async runtime".to_string(),
			)));
		}
		(interaction_receiver, completion_receiver)
	}

	async fn drive_login_dialog(
		&mut self,
		dialog: &Rc<RefCell<LoginDialogComponent>>,
		provider_id: &str,
		interaction_rx: &mut mpsc::Receiver<LoginInteractionMessage>,
		completion_rx: &mut mpsc::Receiver<Result<(), AuthOperationError>>,
		cancelled: &LoginCancelState,
	) -> Result<(), AuthOperationError> {
		loop {
			self.poll_and_render();
			self.bridge.poll_timers();
			self.flush_host_requests();
			let cancel_state = cancelled.borrow().clone();
			if let Some((_success, message)) = cancel_state {
				return Err(AuthOperationError::Message(
					message.unwrap_or_else(|| "Login cancelled".to_string()),
				));
			}
			match completion_rx.try_recv() {
				Ok(result) => return result,
				Err(mpsc::TryRecvError::Disconnected) => {
					return Err(AuthOperationError::Message("Login cancelled".to_string()));
				}
				Err(mpsc::TryRecvError::Empty) => {}
			}
			loop {
				match interaction_rx.try_recv() {
					Ok(LoginInteractionMessage::Notify { event }) => {
						self.notify_auth_dialog(dialog, event);
					}
					Ok(LoginInteractionMessage::Prompt { prompt, respond }) => {
						let answer = self.show_auth_prompt(dialog, prompt, provider_id).await;
						let _ = respond.send(answer);
					}
					Err(mpsc::TryRecvError::Empty) | Err(mpsc::TryRecvError::Disconnected) => break,
				}
			}
			tokio::time::sleep(Duration::from_millis(8)).await;
		}
	}

	fn notify_auth_dialog(&mut self, dialog: &Rc<RefCell<LoginDialogComponent>>, event: AuthEvent) {
		match event {
			AuthEvent::AuthUrl { url, instructions } => {
				dialog.borrow_mut().show_auth(&url, instructions.as_deref());
			}
			AuthEvent::DeviceCode {
				user_code,
				verification_uri,
				open_browser_on_confirm,
				copy_code_on_confirm,
				interval_seconds,
				expires_in_seconds,
			} => {
				let mut dialog = dialog.borrow_mut();
				dialog.show_device_code(rusty_ai::compat::extension_oauth_types::OAuthDeviceCodeInfo {
					user_code,
					verification_uri,
					open_browser_on_confirm,
					copy_code_on_confirm,
					interval_seconds,
					expires_in_seconds: Some(expires_in_seconds),
				});
				dialog.show_waiting("Waiting for authentication...");
			}
			AuthEvent::Info { message, links } => {
				dialog.borrow_mut().show_info(&message, &links, false);
			}
			AuthEvent::Progress { message } => {
				dialog.borrow_mut().show_progress(&message);
			}
		}
		self.request_render();
	}

	async fn show_auth_prompt(
		&mut self,
		dialog: &Rc<RefCell<LoginDialogComponent>>,
		prompt: AuthPrompt,
		provider_id: &str,
	) -> Result<String, String> {
		match prompt {
			AuthPrompt::Select { message, options, .. } => {
				self.show_auth_select_prompt(dialog, &message, options, provider_id)
					.await
			}
			AuthPrompt::ManualCode { message, .. } => {
				let mut receiver = dialog.borrow_mut().show_manual_input(&message);
				self.wait_for(|| match receiver.try_recv() {
					Ok(Some(value)) => Some(value),
					Ok(None) => None,
					Err(_) => Some(Err("Login cancelled".to_string())),
				})
				.await
			}
			AuthPrompt::Text {
				message, placeholder, ..
			}
			| AuthPrompt::Secret {
				message, placeholder, ..
			} => {
				let mut receiver = dialog.borrow_mut().show_prompt(&message, placeholder.as_deref());
				self.wait_for(|| match receiver.try_recv() {
					Ok(Some(value)) => Some(value),
					Ok(None) => None,
					Err(_) => Some(Err("Login cancelled".to_string())),
				})
				.await
			}
		}
	}

	async fn show_auth_select_prompt(
		&mut self,
		dialog: &Rc<RefCell<LoginDialogComponent>>,
		message: &str,
		options: Vec<AuthSelectOption>,
		provider_id: &str,
	) -> Result<String, String> {
		let labels: Vec<String> = options.iter().map(|option| option.label.clone()).collect();
		let (sender, mut receiver) = oneshot::channel::<Option<String>>();
		let sender = Rc::new(RefCell::new(Some(sender)));
		let select_sender = Rc::clone(&sender);
		let cancel_sender = Rc::clone(&sender);
		let description = if provider_id == RADIUS_PROVIDER_ID {
			Some(RADIUS_LOGIN_INTRO.to_string())
		} else {
			None
		};
		let ui = Rc::clone(&self.host);
		let selector = ExtensionSelectorComponent::new(
			message,
			labels,
			Box::new(move |label| {
				if let Some(sender) = select_sender.borrow_mut().take() {
					let _ = sender.send(Some(label));
				}
			}),
			Box::new(move || {
				if let Some(sender) = cancel_sender.borrow_mut().take() {
					let _ = sender.send(None);
				}
			}),
			Some(ExtensionSelectorOptions {
				ui: Some(ui),
				timeout: None,
				on_toggle_tools_expanded: None,
				description,
			}),
		);
		self.install_editor_component(Box::new(selector));
		let chosen = self.wait_for(|| receiver.try_recv().ok().flatten()).await;
		self.install_login_dialog(dialog);
		let Some(label) = chosen else {
			return Err("Login cancelled".to_string());
		};
		options
			.iter()
			.find(|option| option.label == label)
			.map(|option| option.id.clone())
			.ok_or_else(|| "Login cancelled".to_string())
	}

	async fn show_login_dialog_flow(&mut self, option: &AuthSelectorProvider) -> ProviderLoginOutcome {
		let previous_model = self.session().model();
		let login_label = self
			.session()
			.model_runtime
			.get_provider(&option.id)
			.and_then(|provider| {
				provider
					.auth()
					.oauth
					.as_ref()
					.and_then(|oauth| oauth.login_label().map(str::to_string))
			});
		let cancelled: LoginCancelState = Rc::new(RefCell::new(None));
		let cancelled_cb = Rc::clone(&cancelled);
		let dialog = Rc::new(RefCell::new(LoginDialogComponent::new(
			Rc::clone(&self.host),
			&option.id,
			Box::new(move |success, message| {
				*cancelled_cb.borrow_mut() = Some((success, message));
			}),
			Some(&option.name),
			login_label.as_deref(),
		)));
		self.install_login_dialog(&dialog);
		let signal = dialog.borrow().signal();
		self.program_status.set_blocked(
			"login",
			Some(BlockedStatus {
				kind: ProgramKind::Auth,
				message: format!("Log in to {}", option.name),
			}),
		);
		let (mut interaction_rx, mut completion_rx) =
			self.start_login_task(&option.id, SelectorAuthType::OAuth, signal);
		let result = self
			.drive_login_dialog(&dialog, &option.id, &mut interaction_rx, &mut completion_rx, &cancelled)
			.await;
		self.program_status.set_blocked("login", None);
		self.restore_editor_slot();
		match result {
			Ok(()) => {
				self.complete_provider_authentication(option, previous_model, SelectorAuthType::OAuth)
					.await;
				ProviderLoginOutcome::Done
			}
			Err(AuthOperationError::Message(message)) if message == "Login cancelled" => {
				ProviderLoginOutcome::Cancelled
			}
			Err(AuthOperationError::CredentialSynchronization(error)) => {
				self.show_error(&format!(
					"Logged in to {}, but local model state could not be synchronized: {error}",
					option.name
				));
				ProviderLoginOutcome::Done
			}
			Err(AuthOperationError::Message(message)) => {
				self.show_error(&format!("Failed to login to {}: {message}", option.name));
				ProviderLoginOutcome::Done
			}
		}
	}

	async fn show_api_key_login_dialog_flow(&mut self, option: &AuthSelectorProvider) -> ProviderLoginOutcome {
		let previous_model = self.session().model();
		let cancelled: LoginCancelState = Rc::new(RefCell::new(None));
		let cancelled_cb = Rc::clone(&cancelled);
		let dialog = Rc::new(RefCell::new(LoginDialogComponent::new(
			Rc::clone(&self.host),
			&option.id,
			Box::new(move |success, message| {
				*cancelled_cb.borrow_mut() = Some((success, message));
			}),
			Some(&option.name),
			None,
		)));
		if option.id == "amazon-bedrock" {
			let docs_path = Path::new(&get_docs_path()).join("providers.md");
			let lines = vec![
				theme().fg(
					"text",
					"You can also use an AWS profile, IAM keys, or role-based credentials.",
				),
				theme().fg("muted", "See:"),
				theme().fg("accent", &format!("  {}", docs_path.to_string_lossy())),
			];
			dialog.borrow_mut().show_details(&lines);
		}
		self.install_login_dialog(&dialog);
		let signal = dialog.borrow().signal();
		self.program_status.set_blocked(
			"login",
			Some(BlockedStatus {
				kind: ProgramKind::Auth,
				message: format!("Log in to {}", option.name),
			}),
		);
		let (mut interaction_rx, mut completion_rx) =
			self.start_login_task(&option.id, SelectorAuthType::ApiKey, signal);
		let result = self
			.drive_login_dialog(&dialog, &option.id, &mut interaction_rx, &mut completion_rx, &cancelled)
			.await;
		self.program_status.set_blocked("login", None);
		self.restore_editor_slot();
		match result {
			Ok(()) => {
				self.complete_provider_authentication(option, previous_model, SelectorAuthType::ApiKey)
					.await;
				ProviderLoginOutcome::Done
			}
			Err(AuthOperationError::Message(message)) if message == "Login cancelled" => {
				ProviderLoginOutcome::Cancelled
			}
			Err(AuthOperationError::CredentialSynchronization(error)) => {
				self.show_error(&format!(
					"Saved API key for {}, but local model state could not be synchronized: {error}",
					option.name
				));
				ProviderLoginOutcome::Done
			}
			Err(AuthOperationError::Message(message)) => {
				self.show_error(&format!("Failed to save API key for {}: {message}", option.name));
				ProviderLoginOutcome::Done
			}
		}
	}

	async fn show_ambient_auth_dialog_flow(&mut self, option: &AuthSelectorProvider) -> ProviderLoginOutcome {
		let method_name = option
			.method
			.as_ref()
			.map(|method| method.name.clone())
			.unwrap_or_else(|| "Authentication".to_string());
		let closed: LoginCancelState = Rc::new(RefCell::new(None));
		let closed_cb = Rc::clone(&closed);
		let dialog = Rc::new(RefCell::new(LoginDialogComponent::new(
			Rc::clone(&self.host),
			&option.id,
			Box::new(move |success, message| {
				*closed_cb.borrow_mut() = Some((success, message));
			}),
			Some(&option.name),
			Some(&format!("{} setup", option.name)),
		)));
		dialog
			.borrow_mut()
			.show_info(&format!("{method_name} is configured outside {APP_NAME}."), &[], true);
		self.install_login_dialog(&dialog);
		loop {
			self.poll_and_render();
			self.bridge.poll_timers();
			self.flush_host_requests();
			if closed.borrow().is_some() {
				break;
			}
			tokio::time::sleep(Duration::from_millis(8)).await;
		}
		self.restore_editor_slot();
		ProviderLoginOutcome::Cancelled
	}

	async fn complete_provider_authentication(
		&mut self,
		option: &AuthSelectorProvider,
		previous_model: Option<Model>,
		auth_type: SelectorAuthType,
	) {
		let action_label = if auth_type == SelectorAuthType::OAuth {
			self.session()
				.model_runtime
				.get_provider(&option.id)
				.and_then(|provider| {
					provider
						.auth()
						.oauth
						.as_ref()
						.and_then(|oauth| oauth.signed_in_label().map(str::to_string))
				})
				.unwrap_or_else(|| format!("Logged in to {}", option.name))
		} else {
			format!("Saved API key for {}", option.name)
		};
		let unknown_previous = previous_model
			.as_ref()
			.is_some_and(|model| model.provider == "unknown" && model.id == "unknown" && model.api == "unknown");
		let session = self.session();
		let available = session.model_runtime.get_available_snapshot();
		let provider = session.model_runtime.get_provider(&option.id);
		let account_default = provider
			.as_ref()
			.is_some_and(|provider| provider.get_default_model_id().is_some());
		let default_model_id = default_model_per_provider(&option.id).map(str::to_string);
		let account_refresh =
			account_default && provider.as_ref().is_some_and(|provider| provider.has_refresh_models());
		let defer_selection = unknown_previous
			&& (account_refresh
				|| default_model_id.as_deref().is_some_and(|id| {
					!available
						.iter()
						.any(|model| model.provider == option.id && model.id == id)
				}));
		if defer_selection {
			let auth_path = get_auth_path();
			self.show_status(&format!(
				"{action_label}. Credentials saved to {auth_path}. Refreshing model catalog…"
			));
			if let Some(warning) = self.refresh_provider_catalog(&option.id, &action_label).await {
				self.show_warning(&warning);
			}
			let unchanged = self.session().model().as_ref().is_some_and(|current| {
				previous_model
					.as_ref()
					.is_some_and(|previous| previous.provider == current.provider && previous.id == current.id)
			});
			if unchanged {
				self.finish_provider_authentication(&option.id, &action_label, previous_model.as_ref())
					.await;
			}
		} else {
			self.finish_provider_authentication(&option.id, &action_label, previous_model.as_ref())
				.await;
			if let Some(warning) = self.refresh_provider_catalog(&option.id, &action_label).await {
				self.show_warning(&warning);
			}
		}
		self.update_available_provider_count();
		self.footer.borrow_mut().invalidate();
		self.request_render();
	}

	async fn finish_provider_authentication(
		&mut self,
		provider_id: &str,
		action_label: &str,
		previous_model: Option<&Model>,
	) {
		let mut selected_model: Option<Model> = None;
		let mut selection_error: Option<String> = None;
		let unknown_previous = previous_model
			.is_some_and(|model| model.provider == "unknown" && model.id == "unknown" && model.api == "unknown");
		if unknown_previous {
			let session = self.session();
			let available = session.model_runtime.get_available_snapshot();
			let provider_models: Vec<Model> = available
				.into_iter()
				.filter(|model| model.provider == provider_id)
				.collect();
			let provider = session.model_runtime.get_provider(provider_id);
			let account_default = provider
				.as_ref()
				.is_some_and(|provider| provider.get_default_model_id().is_some());
			let default_model_id = default_model_per_provider(provider_id).map(str::to_string);
			if !account_default && default_model_id.is_none() {
				selection_error = Some(format!(
					"{action_label}, but no default model is configured for provider \"{provider_id}\". Use /model to select a model."
				));
			} else if provider_models.is_empty() {
				selection_error = Some(format!(
					"{action_label}, but no models are available for that provider. Use /model to select a model."
				));
			} else {
				let find = |provider: &str, id: &str| -> Option<Model> {
					if provider == provider_id {
						provider_models.iter().find(|model| model.id == id).cloned()
					} else {
						None
					}
				};
				if account_default {
					let branch = {
						let manager = session
							.session_manager
							.lock()
							.unwrap_or_else(|poisoned| poisoned.into_inner());
						manager.get_branch(None)
					};
					let previous = get_branch_selection(&branch, |provider, model_id| {
						session.model_runtime.get_model(provider, model_id)
					});
					if let Some(previous) = previous {
						selected_model = find(&previous.provider, &previous.model_id);
					}
					if selected_model.is_none() {
						let (default_provider, default_model) = {
							let settings = session
								.settings_manager
								.lock()
								.unwrap_or_else(|poisoned| poisoned.into_inner());
							(settings.get_default_provider(), settings.get_default_model())
						};
						if let (Some(provider), Some(id)) = (default_provider, default_model) {
							selected_model = find(&provider, &id);
						}
					}
				}
				if selected_model.is_none()
					&& let Some(id) = default_model_id.as_deref()
				{
					selected_model = find(provider_id, id);
				}
				if selected_model.is_none() && (account_default || provider_id == RADIUS_PROVIDER_ID) {
					selected_model = provider_models.first().cloned();
				}
				if selected_model.is_none() {
					selection_error = Some(format!(
						"{action_label}, but its default model \"{}\" is not available. Use /model to select a model.",
						default_model_id.unwrap_or_else(|| "undefined".to_string())
					));
				} else if let Some(model) = selected_model.clone() {
					let persist = !account_default;
					match session
						.set_model(model.clone(), Some(ModelMutationOptions { persist }))
						.await
					{
						Ok(()) => selected_model = Some(model),
						Err(error) => {
							selected_model = None;
							selection_error = Some(format!(
								"{action_label}, but selecting its default model failed: {error}. Use /model to select a model."
							));
						}
					}
				}
			}
		}
		self.update_available_provider_count();
		self.footer.borrow_mut().invalidate();
		self.update_editor_border_color();
		let auth_path = get_auth_path();
		if let Some(model) = selected_model {
			self.show_status(&format!(
				"{action_label}. Selected {}. Credentials saved to {auth_path}",
				model.id
			));
			self.maybe_warn_about_anthropic_subscription_auth(Some(model)).await;
		} else {
			self.show_status(&format!("{action_label}. Credentials saved to {auth_path}"));
			if let Some(error) = selection_error {
				self.show_error(&error);
			} else {
				self.maybe_warn_about_anthropic_subscription_auth(None).await;
			}
		}
	}

	async fn refresh_provider_catalog(&mut self, provider_id: &str, action_label: &str) -> Option<String> {
		let Ok(handle) = tokio::runtime::Handle::try_current() else {
			return None;
		};
		let runtime = Arc::clone(&self.session().model_runtime);
		let provider_id = provider_id.to_string();
		let (sender, receiver) = mpsc::channel::<Result<ModelsRefreshResult, String>>();
		handle.spawn(async move {
			let cancel = tokio_util::sync::CancellationToken::new();
			let result = tokio::select! {
				_ = tokio::time::sleep(Duration::from_secs(15)) => {
					cancel.cancel();
					Ok(ModelsRefreshResult { aborted: true, errors: Default::default() })
				}
				result = runtime.refresh(ModelsRefreshOptions {
					providers: Some(vec![provider_id]),
					cancel: Some(cancel.clone()),
					..Default::default()
				}) => Ok(result),
			};
			let _ = sender.send(result);
		});
		let result = self
			.wait_for(|| match receiver.try_recv() {
				Ok(result) => Some(result),
				Err(mpsc::TryRecvError::Disconnected) => Some(Err("refresh task terminated".to_string())),
				Err(mpsc::TryRecvError::Empty) => None,
			})
			.await;
		match result {
			Ok(result) if result.aborted => Some(format!(
				"{action_label}, but its model catalog refresh timed out; using cached models."
			)),
			Ok(result) if !result.errors.is_empty() => Some(format!(
				"{action_label}, but its model catalog could not be refreshed; using cached models."
			)),
			Ok(_) => None,
			Err(error) => Some(format!(
				"{action_label}, but its model catalog could not be refreshed: {error}"
			)),
		}
	}

	async fn handle_settings_event(&mut self, event: SettingsEvent) {
		let session = self.session();
		match event {
			SettingsEvent::ShowImages(enabled) => {
				session
					.settings_manager
					.lock()
					.unwrap_or_else(|poisoned| poisoned.into_inner())
					.set_show_images(enabled);
				// Existing tool components keep their construction-time option; rebuilt chat picks it up.
				self.rebuild_chat_from_messages();
			}
			SettingsEvent::ImageWidthCells(width) => {
				session
					.settings_manager
					.lock()
					.unwrap_or_else(|poisoned| poisoned.into_inner())
					.set_image_width_cells(width as f64);
				self.rebuild_chat_from_messages();
			}
			SettingsEvent::EnableSkillCommands(enabled) => {
				session
					.settings_manager
					.lock()
					.unwrap_or_else(|poisoned| poisoned.into_inner())
					.set_enable_skill_commands(enabled);
				self.setup_autocomplete_provider();
			}
			SettingsEvent::ModelThinkingLevel(provider, model_id, level) => {
				session
					.settings_manager
					.lock()
					.unwrap_or_else(|poisoned| poisoned.into_inner())
					.set_model_thinking_level(&provider, &model_id, level);
				if let Some(current) = session.model()
					&& current.provider == provider
					&& current.id == model_id
				{
					session.set_thinking_level(level, Some(ModelMutationOptions { persist: false }));
					self.footer.borrow_mut().invalidate();
					self.update_editor_border_color();
				}
			}
			SettingsEvent::ModelThinkingLevelRemove(provider, model_id) => {
				session
					.settings_manager
					.lock()
					.unwrap_or_else(|poisoned| poisoned.into_inner())
					.remove_model_thinking_level(&provider, &model_id);
				if let Some(current) = session.model()
					&& current.provider == provider
					&& current.id == model_id
				{
					let global = session
						.settings_manager
						.lock()
						.unwrap_or_else(|poisoned| poisoned.into_inner())
						.get_default_thinking_level()
						.unwrap_or(DEFAULT_THINKING_LEVEL);
					session.set_thinking_level(global, Some(ModelMutationOptions { persist: false }));
					self.footer.borrow_mut().invalidate();
					self.update_editor_border_color();
				}
			}
			SettingsEvent::ThemeChange(theme_setting) => {
				session
					.settings_manager
					.lock()
					.unwrap_or_else(|poisoned| poisoned.into_inner())
					.set_theme(&theme_setting);
				self.theme_controller.set_theme_setting(&theme_setting);
			}
			SettingsEvent::ThemePreview(theme_name) => self.theme_controller.preview(&theme_name),
			SettingsEvent::HideThinkingBlock(hidden) => {
				self.hide_thinking_block = hidden;
				session
					.settings_manager
					.lock()
					.unwrap_or_else(|poisoned| poisoned.into_inner())
					.set_hide_thinking_block(hidden);
				self.assistant_components.retain(|weak| {
					if let Some(component) = weak.upgrade() {
						component.borrow_mut().set_hide_thinking_block(hidden);
						true
					} else {
						false
					}
				});
			}
			SettingsEvent::MermaidRenderingMode(mode) => {
				session
					.settings_manager
					.lock()
					.unwrap_or_else(|poisoned| poisoned.into_inner())
					.set_mermaid_rendering_mode(mode);
				self.chat_container.borrow_mut().invalidate();
				self.request_render();
			}
			SettingsEvent::ShowLinkUrls(show) => {
				session
					.settings_manager
					.lock()
					.unwrap_or_else(|poisoned| poisoned.into_inner())
					.set_show_link_urls(show);
				self.rebuild_chat_from_messages();
			}
			SettingsEvent::EditorPaddingX(padding) => {
				session
					.settings_manager
					.lock()
					.unwrap_or_else(|poisoned| poisoned.into_inner())
					.set_editor_padding_x(padding);
				self.default_editor.borrow_mut().set_padding_x(padding.max(0) as usize);
			}
			SettingsEvent::OutputPad(padding) => {
				session
					.settings_manager
					.lock()
					.unwrap_or_else(|poisoned| poisoned.into_inner())
					.set_output_pad(padding);
				self.output_pad = padding.max(0) as usize;
				self.rebuild_chat_from_messages();
				self.update_pending_messages_display();
			}
			SettingsEvent::AutocompleteMaxVisible(max_visible) => {
				session
					.settings_manager
					.lock()
					.unwrap_or_else(|poisoned| poisoned.into_inner())
					.set_autocomplete_max_visible(max_visible);
				self.default_editor
					.borrow_mut()
					.set_autocomplete_max_visible(max_visible.max(1) as usize);
			}
			SettingsEvent::ClearOnShrink(enabled) => {
				session
					.settings_manager
					.lock()
					.unwrap_or_else(|poisoned| poisoned.into_inner())
					.set_clear_on_shrink(enabled);
				if let Ok(mut renderer) = self.renderer.try_borrow_mut() {
					renderer.set_clear_on_shrink(enabled);
				}
				if !enabled && self.active_status_indicator_kind.is_none() {
					self.status_container.borrow_mut().clear();
				}
			}
			SettingsEvent::TuiMode(mode) => {
				if self.switch_tui_mode(mode) {
					session
						.settings_manager
						.lock()
						.unwrap_or_else(|poisoned| poisoned.into_inner())
						.set_tui_mode(mode);
					if self.active_status_indicator_kind.is_none() {
						self.status_container.borrow_mut().clear();
					}
					self.show_status(&format!("TUI mode: {}", mode.as_str()));
				} else {
					self.show_status("Close active overlays before changing TUI mode");
				}
			}
			SettingsEvent::FullscreenScrollbar(mode) => {
				session
					.settings_manager
					.lock()
					.unwrap_or_else(|poisoned| poisoned.into_inner())
					.set_fullscreen_scrollbar(mode.as_str());
				if let Some(scroll) = &self.transcript_scroll_view {
					scroll.with_mut(|view| view.set_scrollbar(mode));
				}
			}
			SettingsEvent::FullscreenCopyOnSelect(enabled) => {
				session
					.settings_manager
					.lock()
					.unwrap_or_else(|poisoned| poisoned.into_inner())
					.set_fullscreen_copy_on_select(enabled);
				self.renderer.borrow_mut().set_copy_on_select(enabled);
			}
			SettingsEvent::FullscreenWheelScrollLines(lines) => {
				session
					.settings_manager
					.lock()
					.unwrap_or_else(|poisoned| poisoned.into_inner())
					.set_fullscreen_wheel_scroll_lines(match lines {
						WheelScrollLines::Auto => Value::String("auto".into()),
						WheelScrollLines::Fixed(value) => Value::from(value),
					});
				self.renderer.borrow_mut().set_wheel_scroll_lines(lines);
			}
			SettingsEvent::NoticeChange(key, shown) => {
				session
					.settings_manager
					.lock()
					.unwrap_or_else(|poisoned| poisoned.into_inner())
					.set_notice(&key, shown);
				self.rebuild_chat_from_messages();
			}
		}
	}

	pub(super) fn rebuild_chat_from_messages(&mut self) {
		self.chat_container.borrow_mut().clear();
		let __session = self.session();
		let entries = __session
			.session_manager
			.lock()
			.unwrap_or_else(|poisoned| poisoned.into_inner())
			.build_context_entries();
		self.render_session_entries(&entries, false, false);
		self.request_render();
	}

	pub(super) fn switch_tui_mode(&mut self, mode: TuiMode) -> bool {
		let currently_fullscreen = self.bridge.fullscreen.get();
		let target_fullscreen = mode == TuiMode::Fullscreen;
		if currently_fullscreen == target_fullscreen {
			return true;
		}
		if self.renderer.borrow().has_overlay() {
			return false;
		}
		{
			let mut renderer = self.renderer.borrow_mut();
			renderer.stop_with_options(TuiStopOptions { preserve_screen: true });
			renderer.set_focus_component_id(None);
		}
		let children = self.renderer.borrow_mut().take_children();
		// Detach the viewport layout root before switching modes.
		self.renderer.borrow_mut().set_layout_root(None);
		self.transcript_scroll_view = None;
		self.fullscreen_viewport_installed = false;
		let show_hardware_cursor = {
			let __session = self.session();
			let settings = __session
				.settings_manager
				.lock()
				.unwrap_or_else(|poisoned| poisoned.into_inner());
			let copy = settings.get_fullscreen_copy_on_select();
			let wheel = match settings.get_fullscreen_wheel_scroll_lines() {
				Value::Number(number) => number
					.as_f64()
					.map(WheelScrollLines::Fixed)
					.unwrap_or(WheelScrollLines::Auto),
				_ => WheelScrollLines::Auto,
			};
			(settings.get_show_hardware_cursor(), copy, wheel)
		};
		let (show_hardware_cursor, copy_on_select, wheel_scroll) = show_hardware_cursor;
		let mut next = create_interactive_tui(InteractiveTuiOptions {
			tui_mode: mode,
			show_hardware_cursor,
			log_directory: get_agent_dir(),
			terminal: Some(self.terminal.boxed()),
			on_right_click_paste: {
				let queue = Rc::clone(&self.commands);
				Some(Box::new(move || {
					queue.borrow_mut().push_back(UiCommand::RightClickPaste)
				}))
			},
			fullscreen_copy_on_select: Some(copy_on_select),
			fullscreen_wheel_scroll_lines: Some(wheel_scroll),
		});
		for child in children {
			next.add_child(child);
		}
		*self.renderer.borrow_mut() = next;
		self.bridge.fullscreen.set(target_fullscreen);
		self.options.tui_mode = Some(mode);
		self.fullscreen_viewport_installed = false;
		// Re-install the viewport when switching into fullscreen.
		if target_fullscreen {
			// Root children were re-attached above; replace with a viewport layout root.
		}
		self.mount_interactive_tui();
		self.renderer.borrow_mut().invalidate();
		if let Some(id) = self.editor_component_id {
			self.renderer.borrow_mut().set_focus_component_id(Some(id));
		}
		self.renderer.borrow_mut().start();
		self.theme_controller.rebind_tui();
		let session = self.session();
		if session.is_streaming() || session.is_compacting() {
			let __session = self.session();
			let show_progress = __session
				.settings_manager
				.lock()
				.unwrap_or_else(|poisoned| poisoned.into_inner())
				.get_show_terminal_progress();
			if show_progress {
				self.host.set_progress(true);
			}
		}
		true
	}

	// =========================================================================
	// Selector and dialog helpers
	// =========================================================================

	pub(super) async fn wait_for<F, T>(&mut self, mut poll: F) -> T
	where
		F: FnMut() -> Option<T>,
	{
		loop {
			self.poll_and_render();
			self.bridge.poll_timers();
			self.flush_host_requests();
			if let Some(value) = poll() {
				return value;
			}
			tokio::time::sleep(Duration::from_millis(8)).await;
		}
	}

	pub(super) async fn show_extension_selector(&mut self, title: &str, options: Vec<String>) -> Option<String> {
		let (sender, receiver) = oneshot::channel::<Option<String>>();
		let sender: Rc<RefCell<Option<oneshot::Sender<Option<String>>>>> = Rc::new(RefCell::new(Some(sender)));
		let submit_sender = Rc::clone(&sender);
		let cancel_sender = Rc::clone(&sender);
		let component = ExtensionSelectorComponent::new(
			title,
			options,
			Box::new(move |option| {
				if let Some(sender) = submit_sender.borrow_mut().take() {
					let _ = sender.send(Some(option));
				}
			}),
			Box::new(move || {
				if let Some(sender) = cancel_sender.borrow_mut().take() {
					let _ = sender.send(None);
				}
			}),
			None,
		);
		self.install_editor_component(Box::new(component));
		let mut receiver = receiver;
		let result = self.wait_for(|| receiver.try_recv().ok().flatten()).await;
		self.restore_editor_slot();
		result
	}

	pub(super) async fn show_extension_confirm(&mut self, title: &str, message: &str) -> bool {
		let result = self
			.show_extension_selector(
				&format!("{title}\n{message}"),
				vec!["Yes".to_string(), "No".to_string()],
			)
			.await;
		result.as_deref() == Some("Yes")
	}

	pub(super) async fn show_extension_editor(&mut self, title: &str, prefill: Option<&str>) -> Option<String> {
		let (sender, receiver) = oneshot::channel::<Option<String>>();
		let sender = Rc::new(RefCell::new(Some(sender)));
		let submit_sender = Rc::clone(&sender);
		let cancel_sender = Rc::clone(&sender);
		let __session = self.session();
		let external_command = __session
			.settings_manager
			.lock()
			.unwrap_or_else(|poisoned| poisoned.into_inner())
			.get_external_editor_command();
		let component = ExtensionEditorComponent::new(
			Rc::clone(&self.host),
			self.keybindings.clone(),
			title,
			prefill,
			Box::new(move |value| {
				if let Some(sender) = submit_sender.borrow_mut().take() {
					let _ = sender.send(Some(value));
				}
			}),
			Box::new(move || {
				if let Some(sender) = cancel_sender.borrow_mut().take() {
					let _ = sender.send(None);
				}
			}),
			Some(ExtensionEditorOptions {
				description: None,
				padding_x: None,
				autocomplete_max_visible: None,
			}),
			Some(external_command),
		);
		self.install_editor_component(Box::new(component));
		let mut receiver = receiver;
		let result = self.wait_for(|| receiver.try_recv().ok().flatten()).await;
		self.restore_editor_slot();
		result
	}
}

struct LoadedBox {
	component: Box<dyn Component>,
}

impl LoadedBox {
	fn new() -> Self {
		let border_color = Box::new(|text: &str| theme().fg("border", text));
		let mut container = Container::new();
		container.add_child(Box::new(
			crate::modes::interactive::components::dynamic_border::DynamicBorder::new(Some(border_color.clone())),
		));
		container.add_child(Box::new(Spacer::new(1.0)));
		container.add_child(Box::new(ThemedText::new(
			Box::new(|| {
				theme().fg(
					"muted",
					"Reloading keybindings, extensions, skills, prompts, themes, and context files...",
				)
			}),
			1,
			0,
		)));
		container.add_child(Box::new(Spacer::new(1.0)));
		container.add_child(Box::new(
			crate::modes::interactive::components::dynamic_border::DynamicBorder::new(Some(border_color)),
		));
		Self {
			component: Box::new(SharedContainer::new(Rc::new(RefCell::new(container)))),
		}
	}
}

impl Component for LoadedBox {
	fn render(&mut self, width: usize) -> Vec<String> {
		self.component.render(width)
	}

	fn invalidate(&mut self) {
		self.component.invalidate();
	}
}

fn thinking_level_str(level: ModelThinkingLevel) -> &'static str {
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

fn get_path_command_argument(text: &str, command: &str) -> Option<String> {
	if text == command {
		return None;
	}
	let rest = text.strip_prefix(&format!("{command} "))?;
	let args = rest.trim_start();
	if args.is_empty() {
		return None;
	}
	let first = args.chars().next()?;
	if first == '"' || first == '\'' {
		let closing = args[1..].find(first)? + 1;
		return Some(args[1..closing].to_string());
	}
	let end = args.find(char::is_whitespace).unwrap_or(args.len());
	Some(args[..end].to_string())
}

fn format_count(value: f64) -> String {
	let digits = value.round().abs() as u64;
	let text = digits.to_string();
	let mut out = String::new();
	for (index, ch) in text.chars().enumerate() {
		if index > 0 && (text.len() - index).is_multiple_of(3) {
			out.push(',');
		}
		out.push(ch);
	}
	if value < 0.0 { format!("-{out}") } else { out }
}

pub(super) fn clear_editor(mode: &mut InteractiveMode) {
	mode.default_editor.borrow_mut().set_text("");
}

#[cfg(test)]
mod login_interaction_tests {
	use super::*;

	#[tokio::test]
	async fn login_interaction_bridges_prompts_and_events() {
		let (sender, receiver) = mpsc::channel();
		let signal = tokio_util::sync::CancellationToken::new();
		let interaction = LoginInteraction {
			sender: Mutex::new(sender),
			signal: signal.clone(),
		};
		let prompt_task = tokio::spawn(async move {
			let result = interaction
				.prompt(AuthPrompt::Text {
					message: "API key?".to_string(),
					placeholder: None,
					signal: None,
				})
				.await;
			interaction.notify(AuthEvent::Progress {
				message: "working".to_string(),
			});
			result
		});
		let prompt_message = loop {
			if let Ok(message) = receiver.try_recv() {
				break message;
			}
			tokio::task::yield_now().await;
		};
		match prompt_message {
			LoginInteractionMessage::Prompt { prompt, respond } => {
				assert_eq!(prompt.message(), "API key?");
				let _ = respond.send(Ok("secret".to_string()));
			}
			_ => panic!("expected prompt message"),
		}
		assert_eq!(prompt_task.await.expect("prompt task"), Ok("secret".to_string()));
		let event_message = loop {
			if let Ok(message) = receiver.try_recv() {
				break message;
			}
			tokio::task::yield_now().await;
		};
		assert!(matches!(
			event_message,
			LoginInteractionMessage::Notify {
				event: AuthEvent::Progress { .. }
			}
		));
	}
}
