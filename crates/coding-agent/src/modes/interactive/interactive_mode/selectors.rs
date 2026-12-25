//! Selector construction and result handling for interactive mode.

use std::collections::{BTreeMap, HashMap};
use std::rc::Rc;
use std::sync::Arc;

use rusty_ai::model_schema::ModelThinkingLevel;
use rusty_ai::types::Model;
use rusty_tui::components::scroll_view::ScrollViewScrollbar;
use rusty_tui::tui::Component;
use tokio_util::sync::CancellationToken;

use super::*;
use crate::core::defaults::DEFAULT_THINKING_LEVEL;
use crate::core::http_dispatcher::{
	DEFAULT_HTTP_IDLE_TIMEOUT_MS, configure_http_dispatcher, format_http_idle_timeout_ms,
};
use crate::core::model_resolver::resolve_model_scope_from_models;
use crate::core::settings_schema::{CacheWarmingMode, MermaidRenderingMode, QuietStartup, TuiMode};
use crate::modes::interactive::components::model_selector::{DefaultModelReference, ModelSelectorComponent};
use crate::modes::interactive::components::scoped_models_selector::{
	ModelsCallbacks, ModelsConfig, ScopedModelsSelectorComponent,
};
use crate::modes::interactive::components::session_selector::{
	SessionListRef, SessionSelectorComponent, SessionSelectorOptions, all_scope_loader, current_scope_loader,
};
use crate::modes::interactive::components::session_selector_search::SessionInfo;
use crate::modes::interactive::components::settings_selector::{
	NoticeSettings, SettingsCallbacks, SettingsConfig, SettingsSelectorComponent, WarningSettings,
};
use crate::modes::interactive::components::thinking_selector::ThinkingSelectorComponent;
use crate::modes::interactive::components::tree_selector::TreeSelectorComponent;
use crate::modes::interactive::components::trust_selector::{TrustSelectorComponent, TrustSelectorOptions};
use crate::modes::interactive::components::user_message_selector::{UserMessageItem, UserMessageSelectorComponent};
use crate::modes::interactive::model_catalog_refresh::refresh_model_catalogs;
use crate::modes::interactive::theme::system_theme::SYSTEM_THEME_NAME;
use crate::modes::interactive::theme::theme::{get_available_themes, get_terminal_theme};

impl InteractiveMode {
	pub(super) fn install_selector_token(
		&mut self,
		token: u64,
		component: Box<dyn Component>,
		focus_id: Option<usize>,
		dispose: Option<Box<dyn FnMut()>>,
	) {
		self.dispose_active_selector();
		self.active_selector_token = Some(token);
		self.active_selector_dispose = dispose;
		let component_id = focus_id.unwrap_or_else(|| component.as_ref() as *const dyn Component as *const () as usize);
		self.install_editor_component(component);
		self.renderer.borrow_mut().set_focus_component_id(Some(component_id));
		self.request_render();
	}

	pub(super) fn show_model_selector(&mut self, initial_search_input: Option<String>) {
		let token = {
			self.selector_token += 1;
			self.selector_token
		};
		let session = self.session();
		let settings = session
			.settings_manager
			.lock()
			.unwrap_or_else(|poisoned| poisoned.into_inner());
		let default_model = settings
			.get_default_provider()
			.zip(settings.get_default_model())
			.map(|(provider, id)| DefaultModelReference { provider, id });
		drop(settings);
		let queue_select = Rc::clone(&self.commands);
		let queue_default = Rc::clone(&self.commands);
		let queue_cancel = Rc::clone(&self.commands);
		let selector = ModelSelectorComponent::new(
			Rc::clone(&self.host),
			session.model(),
			Arc::clone(&session.model_runtime),
			session.get_scoped_models(),
			Box::new(move |model| {
				queue_select.borrow_mut().push_back(UiCommand::ModelSelected {
					token,
					model,
					persist: false,
				});
			}),
			Box::new(move || {
				queue_cancel.borrow_mut().push_back(UiCommand::SelectorDone { token });
			}),
			initial_search_input.as_deref(),
			Some(Box::new(move |model| {
				queue_default.borrow_mut().push_back(UiCommand::ModelSelected {
					token,
					model,
					persist: true,
				});
			})),
			default_model,
		);
		let dispose = {
			let queue = Rc::clone(&self.commands);
			Box::new(move || {
				let _ = queue;
			})
		};
		self.install_selector_token(token, Box::new(selector), None, Some(dispose));
	}

	pub(super) async fn show_scoped_models_selector(&mut self) {
		let token = {
			self.selector_token += 1;
			self.selector_token
		};
		let session = self.session();
		let all_models = session.model_runtime.get_available_snapshot();
		let session_scoped = session.get_scoped_models();
		let session_scoped_empty = session_scoped.is_empty();
		let enabled_ids = if session_scoped_empty {
			configured_enabled_ids(&session, &all_models)
		} else {
			Some(
				session_scoped
					.iter()
					.map(|scoped| format!("{}/{}", scoped.model.provider, scoped.model.id))
					.collect(),
			)
		};
		let queue_change = Rc::clone(&self.commands);
		let queue_persist = Rc::clone(&self.commands);
		let queue_cancel = Rc::clone(&self.commands);
		let component = Rc::new(RefCell::new(ScopedModelsSelectorComponent::new(
			ModelsConfig {
				all_models,
				enabled_model_ids: enabled_ids.clone(),
				refresh_status: Some("Refreshing model catalogs…".to_string()),
			},
			ModelsCallbacks {
				on_change: Box::new(move |enabled_ids| {
					queue_change.borrow_mut().push_back(UiCommand::ScopedModelsChanged {
						enabled_ids,
						persist: false,
					});
				}),
				on_persist: Box::new(move |enabled_ids| {
					queue_persist.borrow_mut().push_back(UiCommand::ScopedModelsChanged {
						enabled_ids,
						persist: true,
					});
				}),
				on_cancel: Box::new(move || {
					queue_cancel.borrow_mut().push_back(UiCommand::SelectorDone { token });
				}),
			},
		)));
		let cancel = CancellationToken::new();
		let (sender, receiver) = std::sync::mpsc::channel::<ScopedRefreshOutcome>();
		if let Ok(handle) = tokio::runtime::Handle::try_current() {
			let runtime = Arc::clone(&session.model_runtime);
			let task_cancel = cancel.clone();
			handle.spawn(async move {
				let outcome = tokio::select! {
					_ = tokio::time::sleep(std::time::Duration::from_secs(15)) => {
						task_cancel.cancel();
						ScopedRefreshOutcome::Timeout
					}
					result = refresh_model_catalogs(Arc::clone(&runtime), Some(task_cancel.clone())) => {
						match result {
							Ok(result) if result.aborted && task_cancel.is_cancelled() => ScopedRefreshOutcome::Timeout,
							Ok(result) => ScopedRefreshOutcome::Completed(result),
							Err(error) => ScopedRefreshOutcome::Failed(error.to_string()),
						}
					}
				};
				let _ = sender.send(outcome);
			});
		}
		let dispose_cancel = cancel.clone();
		self.install_selector_token(
			token,
			Box::new(SharedComponent::new(Rc::clone(&component))),
			None,
			Some(Box::new(move || dispose_cancel.cancel())),
		);
		self.scoped_models_selector = Some(component);
		self.scoped_models_refresh_cancel = Some(cancel);
		self.scoped_models_refresh_receiver = Some(receiver);
		self.scoped_models_enabled_ids = enabled_ids;
		self.scoped_models_selection_changed = false;
		self.scoped_models_initially_scoped = !session_scoped_empty;
	}

	pub(super) async fn sync_scoped_models_refresh(&mut self) {
		let outcome = match self
			.scoped_models_refresh_receiver
			.as_ref()
			.and_then(|receiver| receiver.try_recv().ok())
		{
			Some(outcome) => outcome,
			None => return,
		};
		self.scoped_models_refresh_receiver = None;
		let Some(selector) = self.scoped_models_selector.clone() else {
			return;
		};
		let session = self.session();
		let all_models = session.model_runtime.get_available_snapshot();
		if !self.scoped_models_selection_changed && !self.scoped_models_initially_scoped {
			let configured = configured_enabled_ids(&session, &all_models);
			self.scoped_models_enabled_ids = configured.clone();
			selector.borrow_mut().update_models(all_models, Some(configured));
		} else {
			selector.borrow_mut().update_models(all_models, None);
		}
		if let Some(ids) = self.scoped_models_enabled_ids.clone() {
			self.apply_scoped_models_change(Some(ids), false).await;
		}
		let (message, kind): (String, &'static str) = match outcome {
			ScopedRefreshOutcome::Timeout => ("Model refresh timed out; showing cached models.".to_string(), "warning"),
			ScopedRefreshOutcome::Failed(error) => (format!("Could not refresh model catalogs: {error}"), "warning"),
			ScopedRefreshOutcome::Completed(result) => {
				if result.aborted {
					("Model refresh timed out; showing cached models.".to_string(), "warning")
				} else if !result.errors.is_empty() {
					let providers = result.errors.keys().cloned().collect::<Vec<_>>().join(", ");
					(
						format!("Could not refresh {providers}; showing cached models."),
						"warning",
					)
				} else {
					("Model catalogs refreshed.".to_string(), "success")
				}
			}
		};
		selector.borrow_mut().set_refresh_status(message, kind);
		self.request_render();
	}

	pub(super) async fn apply_scoped_models_change(&mut self, enabled_ids: Option<Vec<String>>, persist: bool) {
		let session = self.session();
		let available = session.model_runtime.get_available_snapshot();
		let available_ids: std::collections::HashSet<String> = available
			.iter()
			.map(|model| format!("{}/{}", model.provider, model.id))
			.collect();
		let all_enabled = enabled_ids
			.as_ref()
			.is_some_and(|ids| available_ids.iter().all(|id| ids.contains(id)));
		if persist {
			let patterns = if enabled_ids.is_none() || all_enabled {
				None
			} else {
				enabled_ids.clone()
			};
			session
				.settings_manager
				.lock()
				.unwrap_or_else(|poisoned| poisoned.into_inner())
				.set_enabled_models(patterns);
			self.show_status("Model selection saved to settings");
		}
		let has_enabled_available = enabled_ids
			.as_ref()
			.is_some_and(|ids| ids.iter().any(|id| available_ids.contains(id)));
		if let Some(ids) = &enabled_ids
			&& has_enabled_available
			&& !all_enabled
		{
			let scoped = resolve_model_scope_from_models(ids, &available)
				.scoped_models
				.into_iter()
				.map(|scoped| crate::core::agent_session::ScopedModel {
					model: scoped.model,
					thinking_level: scoped.thinking_level,
				})
				.collect();
			session.set_scoped_models(scoped);
		} else {
			session.set_scoped_models(Vec::new());
		}
		self.update_available_provider_count();
		self.request_render();
	}

	pub(super) fn show_thinking_selector(&mut self) {
		let token = {
			self.selector_token += 1;
			self.selector_token
		};
		let session = self.session();
		let current_level = session.thinking_level();
		let available_levels = session.get_available_thinking_levels();
		let default_level = session
			.settings_manager
			.lock()
			.unwrap_or_else(|poisoned| poisoned.into_inner())
			.get_default_thinking_level();
		let queue_select = Rc::clone(&self.commands);
		let queue_default = Rc::clone(&self.commands);
		let queue_cancel = Rc::clone(&self.commands);
		let selector = ThinkingSelectorComponent::new(
			current_level,
			available_levels,
			Box::new(move |level| {
				queue_select.borrow_mut().push_back(UiCommand::ThinkingSelected {
					token,
					level,
					persist: false,
				});
			}),
			Box::new(move || {
				queue_cancel.borrow_mut().push_back(UiCommand::SelectorDone { token });
			}),
			Some(Box::new(move |level| {
				queue_default.borrow_mut().push_back(UiCommand::ThinkingSelected {
					token,
					level,
					persist: true,
				});
			})),
			default_level,
		);
		self.install_selector_token(token, Box::new(selector), None, None);
	}

	pub(super) fn show_user_message_selector(&mut self) {
		let token = {
			self.selector_token += 1;
			self.selector_token
		};
		let session = self.session();
		let user_messages = session.get_user_messages_for_forking();
		if user_messages.is_empty() {
			self.show_status("No messages to fork from");
			return;
		}
		let initial_selected_id = user_messages.last().map(|message| message.entry_id.clone());
		let items: Vec<UserMessageItem> = user_messages
			.into_iter()
			.map(|message| UserMessageItem {
				id: message.entry_id,
				text: message.text,
				timestamp: None,
			})
			.collect();
		let queue_select = Rc::clone(&self.commands);
		let queue_cancel = Rc::clone(&self.commands);
		let selector = UserMessageSelectorComponent::new(
			items,
			Box::new(move |entry_id| {
				queue_select
					.borrow_mut()
					.push_back(UiCommand::UserMessageSelected { token, entry_id });
			}),
			Box::new(move || {
				queue_cancel.borrow_mut().push_back(UiCommand::SelectorDone { token });
			}),
			initial_selected_id.as_deref(),
		);
		self.install_selector_token(token, Box::new(selector), None, None);
	}

	pub(super) fn show_tree_selector(&mut self, initial_selected_id: Option<String>) {
		let token = {
			self.selector_token += 1;
			self.selector_token
		};
		let session = self.session();
		let (tree, real_leaf_id) = {
			let manager = session
				.session_manager
				.lock()
				.unwrap_or_else(|poisoned| poisoned.into_inner());
			(manager.get_tree(), manager.get_leaf_id().map(str::to_string))
		};
		if tree.is_empty() {
			self.show_status("No entries in session");
			return;
		}
		let terminal_height = self.host.terminal_rows();
		let queue_select = Rc::clone(&self.commands);
		let queue_cancel = Rc::clone(&self.commands);
		let queue_label = Rc::clone(&self.commands);
		let queue_copy = Rc::clone(&self.commands);
		let mut selector = TreeSelectorComponent::new(
			tree,
			real_leaf_id.as_deref(),
			terminal_height,
			Box::new(move |entry_id| {
				queue_select
					.borrow_mut()
					.push_back(UiCommand::TreeSelected { token, entry_id });
			}),
			Box::new(move || {
				queue_cancel.borrow_mut().push_back(UiCommand::SelectorDone { token });
			}),
			Some(Box::new(move |entry_id, label| {
				queue_label
					.borrow_mut()
					.push_back(UiCommand::TreeLabelChanged { entry_id, label });
			})),
			initial_selected_id.as_deref(),
			None,
		);
		selector.on_copy = Some(Box::new(move |text| {
			queue_copy.borrow_mut().push_back(UiCommand::TreeCopy(text));
		}));
		self.install_selector_token(token, Box::new(selector), None, None);
	}

	pub(super) async fn handle_tree_selected(&mut self, token: u64, entry_id: String) {
		self.dispose_selector_token(token);
		let session = self.session();
		let entry = {
			let manager = session
				.session_manager
				.lock()
				.unwrap_or_else(|poisoned| poisoned.into_inner());
			manager.get_entry(&entry_id).cloned()
		};
		let is_current_leaf = {
			let manager = session
				.session_manager
				.lock()
				.unwrap_or_else(|poisoned| poisoned.into_inner());
			manager.get_leaf_id().map(str::to_string).as_deref() == Some(entry_id.as_str())
		};
		if is_current_leaf
			&& entry.as_ref().is_some_and(|entry| {
				crate::core::agent_session::resolve_tree_navigation_target(entry)
					.new_leaf_id
					.as_deref() == Some(entry_id.as_str())
			}) {
			self.show_status("Already at this point");
			return;
		}
		let skip_prompt = session
			.settings_manager
			.lock()
			.unwrap_or_else(|poisoned| poisoned.into_inner())
			.get_branch_summary_skip_prompt();
		let mut wants_summary = false;
		let mut custom_instructions: Option<String> = None;
		if !skip_prompt {
			loop {
				let choice = self
					.show_extension_selector(
						"Summarize branch?",
						vec![
							"No summary".to_string(),
							"Summarize".to_string(),
							"Summarize with custom prompt".to_string(),
						],
					)
					.await;
				let Some(choice) = choice else {
					self.show_tree_selector(Some(entry_id));
					return;
				};
				wants_summary = choice != "No summary";
				if choice == "Summarize with custom prompt" {
					match self
						.show_extension_editor("Custom summarization instructions", None)
						.await
					{
						Some(value) => custom_instructions = Some(value),
						None => continue,
					}
				}
				break;
			}
		}
		if session.is_streaming() {
			let _ = self.restore_queued_messages_to_editor_with_count(false).await;
			let _ = session.abort().await;
		}
		if session.is_compacting() {
			self.show_error(
				"Wait for the current compaction or tree navigation to finish before navigating the session tree.",
			);
			return;
		}
		if wants_summary {
			let indicator = crate::modes::interactive::components::status_indicator::BranchSummaryStatusIndicator::new(
				Rc::clone(&self.host),
			);
			self.chat_container
				.borrow_mut()
				.add_child(Box::new(rusty_tui::components::spacer::Spacer::new(1.0)));
			self.show_status_indicator(indicator);
			self.request_render();
		}
		let result = session
			.navigate_tree(
				&entry_id,
				Some(crate::core::agent_session::NavigateTreeOptions {
					summarize: wants_summary,
					custom_instructions,
					replace_instructions: false,
					label: None,
				}),
			)
			.await;
		if wants_summary {
			self.clear_status_indicator(Some(StatusIndicatorKind::BranchSummary));
		}
		match result {
			Ok(result) => {
				if result.aborted.unwrap_or(false) {
					self.show_status("Branch summarization cancelled");
					self.show_tree_selector(Some(entry_id));
					return;
				}
				if result.cancelled {
					self.show_status("Navigation cancelled");
					return;
				}
				self.chat_container.borrow_mut().clear();
				self.render_initial_messages();
				if let Some(editor_text) = result.editor_text
					&& self.default_editor.borrow().get_text().trim().is_empty()
				{
					self.default_editor.borrow_mut().set_text(&editor_text);
				}
				self.show_status("Navigated to selected point");
				self.flush_compaction_queue(false).await;
			}
			Err(error) => self.show_error(&error),
		}
	}

	pub(super) async fn show_session_selector(&mut self) {
		let token = {
			self.selector_token += 1;
			self.selector_token
		};
		let session = self.session();
		let (cwd, custom_dir, current_file) = {
			let manager = session
				.session_manager
				.lock()
				.unwrap_or_else(|poisoned| poisoned.into_inner());
			(
				manager.get_cwd().to_string(),
				manager.get_custom_session_dir().map(str::to_string),
				manager
					.get_session_file()
					.map(|path| path.to_string_lossy().into_owned()),
			)
		};
		let current_loader = current_scope_loader(cwd, custom_dir.clone());
		let all_loader = all_scope_loader(custom_dir.clone());
		let remote_select = Arc::clone(&self.remote_commands);
		let remote_cancel = Arc::clone(&self.remote_commands);
		let remote_exit = Arc::clone(&self.remote_commands);
		let remote_render = Arc::clone(&self.remote_commands);
		let keybindings = self.keybindings.clone();
		let options = SessionSelectorOptions {
			rename_session: Some(Arc::new(
				|session_file_path: String, next_name: Option<String>| -> Result<(), String> {
					let next = next_name.unwrap_or_default().trim().to_string();
					if next.is_empty() {
						return Ok(());
					}
					let mut manager = crate::core::session_manager::SessionManager::open(&session_file_path)?;
					manager.append_session_info(Some(&next))?;
					Ok(())
				},
			)),
			show_rename_hint: Some(true),
			keybindings: Some(keybindings),
		};
		let selector = SessionSelectorComponent::new(
			current_loader,
			all_loader,
			Box::new(move |path| {
				let _ = remote_select
					.lock()
					.unwrap_or_else(|poisoned| poisoned.into_inner())
					.send(UiCommand::SessionSelected { token, path });
			}),
			Box::new(move || {
				let _ = remote_cancel
					.lock()
					.unwrap_or_else(|poisoned| poisoned.into_inner())
					.send(UiCommand::SelectorDone { token });
			}),
			Box::new(move || {
				let _ = remote_exit
					.lock()
					.unwrap_or_else(|poisoned| poisoned.into_inner())
					.send(UiCommand::Action(EditorAction::CtrlD));
			}),
			Box::new(move || {
				let _ = remote_render
					.lock()
					.unwrap_or_else(|poisoned| poisoned.into_inner())
					.send(UiCommand::UpdateEditorBorderColor);
			}),
			Some(options),
			current_file,
		)
		.await;
		let _ = (
			std::marker::PhantomData::<SessionInfo>,
			std::marker::PhantomData::<SessionListRef<'_>>,
		);
		self.install_selector_token(token, Box::new(selector), None, None);
	}

	pub(super) fn show_trust_selector(&mut self) {
		let token = {
			self.selector_token += 1;
			self.selector_token
		};
		let session = self.session();
		let cwd = session
			.session_manager
			.lock()
			.unwrap_or_else(|poisoned| poisoned.into_inner())
			.get_cwd()
			.to_string();
		let trust_store = crate::core::trust::ProjectTrustStore::new(&get_agent_dir());
		let saved_decision = trust_store.get_entry(&cwd).ok().flatten();
		let project_trusted = session
			.settings_manager
			.lock()
			.unwrap_or_else(|poisoned| poisoned.into_inner())
			.is_project_trusted();
		let queue_select = Rc::clone(&self.commands);
		let queue_cancel = Rc::clone(&self.commands);
		let selector = TrustSelectorComponent::new(TrustSelectorOptions {
			cwd,
			saved_decision,
			project_trusted,
			on_select: Box::new(move |selection| {
				queue_select
					.borrow_mut()
					.push_back(UiCommand::TrustSelected { token, selection });
			}),
			on_cancel: Box::new(move || {
				queue_cancel.borrow_mut().push_back(UiCommand::SelectorDone { token });
			}),
		});
		self.install_selector_token(token, Box::new(selector), None, None);
	}

	pub(super) fn show_settings_selector(&mut self) {
		let token = {
			self.selector_token += 1;
			self.selector_token
		};
		let session = self.session();
		let settings_manager = Arc::clone(&session.settings_manager);
		let (
			default_provider,
			default_model,
			show_images,
			image_width_cells,
			auto_resize_images,
			block_images,
			enable_skill_commands,
			transport,
			session_share_destination,
			http_idle_timeout_ms,
			cache_warming_mode,
			thinking_level,
			model_thinking_levels,
			hide_thinking_block,
			mermaid_rendering_mode,
			show_link_urls,
			collapse_changelog,
			double_escape_action,
			tree_filter_mode,
			show_hardware_cursor,
			editor_padding_x,
			output_pad,
			autocomplete_max_visible,
			quiet_startup,
			default_project_trust,
			clear_on_shrink,
			show_terminal_progress,
			fullscreen_exit_output,
			fullscreen_scrollbar,
			fullscreen_copy_on_select,
			fullscreen_wheel_scroll_lines,
			warnings,
			notices,
		) = {
			let settings = settings_manager.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
			let fullscreen_wheel = match settings.get_fullscreen_wheel_scroll_lines() {
				Value::Number(number) => number
					.as_f64()
					.map(WheelScrollLines::Fixed)
					.unwrap_or(WheelScrollLines::Auto),
				_ => WheelScrollLines::Auto,
			};
			let scrollbar = match settings.get_fullscreen_scrollbar().as_str() {
				"always" => ScrollViewScrollbar::Always,
				"hidden" | "never" | "off" => ScrollViewScrollbar::Hidden,
				_ => ScrollViewScrollbar::Auto,
			};
			let warnings: WarningSettings = settings
				.get_warnings()
				.iter()
				.filter_map(|(key, value)| value.as_bool().map(|value| (key.clone(), value)))
				.collect::<BTreeMap<_, _>>();
			let notices: NoticeSettings = settings
				.get_notices()
				.iter()
				.filter_map(|(key, value)| value.as_bool().map(|value| (key.clone(), value)))
				.collect::<BTreeMap<_, _>>();
			let model_thinking_levels: HashMap<String, ModelThinkingLevel> =
				settings.get_all_model_thinking_levels().into_iter().collect();
			(
				settings.get_default_provider(),
				settings.get_default_model(),
				settings.get_show_images(),
				settings.get_image_width_cells(),
				settings.get_image_auto_resize(),
				settings.get_block_images(),
				settings.get_enable_skill_commands(),
				settings.get_transport(),
				settings.get_session_share_destination(),
				settings
					.get_http_idle_timeout_ms()
					.unwrap_or(DEFAULT_HTTP_IDLE_TIMEOUT_MS),
				settings.get_cache_warming_mode(),
				settings.get_default_thinking_level(),
				model_thinking_levels,
				settings.get_hide_thinking_block(),
				settings.get_mermaid_rendering_mode(),
				settings.get_show_link_urls(),
				settings.get_collapse_changelog(),
				settings.get_double_escape_action(),
				settings.get_tree_filter_mode(),
				settings.get_show_hardware_cursor(),
				settings.get_editor_padding_x(),
				settings.get_output_pad(),
				settings.get_autocomplete_max_visible(),
				settings.get_quiet_startup(),
				settings.get_default_project_trust(),
				settings.get_clear_on_shrink(),
				settings.get_show_terminal_progress(),
				settings.get_fullscreen_exit_output(),
				scrollbar,
				settings.get_fullscreen_copy_on_select(),
				fullscreen_wheel,
				warnings,
				notices,
			)
		};
		let default_model_string = default_provider
			.zip(default_model)
			.map(|(provider, model)| format!("{provider}/{model}"))
			.unwrap_or_else(|| "not set".to_string());
		let config = SettingsConfig {
			auto_compact: session.auto_compaction_enabled(),
			default_model: default_model_string,
			current_model: session.model(),
			available_default_models: session.model_runtime.get_available_snapshot(),
			show_images,
			image_width_cells,
			auto_resize_images,
			block_images,
			enable_skill_commands,
			steering_mode: session.steering_mode(),
			follow_up_mode: session.follow_up_mode(),
			transport,
			session_share_destination,
			http_idle_timeout_ms,
			cache_warming_mode,
			thinking_level: thinking_level.unwrap_or(DEFAULT_THINKING_LEVEL),
			available_thinking_levels: crate::core::defaults::THINKING_LEVEL_OPTIONS.to_vec(),
			model_thinking_levels,
			current_theme: self
				.theme_controller
				.get_theme_selection()
				.unwrap_or_else(|| SYSTEM_THEME_NAME.to_string()),
			terminal_theme: get_terminal_theme(),
			available_themes: get_available_themes(),
			hide_thinking_block,
			mermaid_rendering_mode,
			show_link_urls,
			collapse_changelog,
			double_escape_action,
			tree_filter_mode,
			show_hardware_cursor,
			editor_padding_x,
			output_pad,
			autocomplete_max_visible,
			quiet_startup,
			default_project_trust,
			clear_on_shrink,
			show_terminal_progress,
			tui_mode: if self.bridge.fullscreen.get() {
				TuiMode::Fullscreen
			} else {
				TuiMode::Regular
			},
			fullscreen_exit_output,
			fullscreen_scrollbar,
			fullscreen_copy_on_select,
			fullscreen_wheel_scroll_lines,
			warnings,
			notices,
		};
		let settings_for_callbacks = Arc::clone(&session.settings_manager);
		let make_queue = || Rc::clone(&self.commands);
		let callbacks = SettingsCallbacks {
			on_auto_compact_change: {
				let session = session.clone();
				let queue = make_queue();
				let footer = Rc::clone(&self.footer);
				Box::new(move |enabled| {
					session.set_auto_compaction_enabled(enabled);
					footer.borrow_mut().set_auto_compact_enabled(enabled);
					queue.borrow_mut().push_back(UiCommand::UpdateEditorBorderColor);
				})
			},
			on_show_images_change: {
				let queue = make_queue();
				Box::new(move |enabled| {
					queue
						.borrow_mut()
						.push_back(UiCommand::Settings(SettingsEvent::ShowImages(enabled)))
				})
			},
			on_image_width_cells_change: {
				let queue = make_queue();
				Box::new(move |width| {
					queue
						.borrow_mut()
						.push_back(UiCommand::Settings(SettingsEvent::ImageWidthCells(width)))
				})
			},
			on_auto_resize_images_change: {
				let settings = Arc::clone(&settings_for_callbacks);
				Box::new(move |enabled| {
					settings
						.lock()
						.unwrap_or_else(|poisoned| poisoned.into_inner())
						.set_image_auto_resize(enabled)
				})
			},
			on_block_images_change: {
				let settings = Arc::clone(&settings_for_callbacks);
				Box::new(move |blocked| {
					settings
						.lock()
						.unwrap_or_else(|poisoned| poisoned.into_inner())
						.set_block_images(blocked)
				})
			},
			on_enable_skill_commands_change: {
				let queue = make_queue();
				Box::new(move |enabled| {
					queue
						.borrow_mut()
						.push_back(UiCommand::Settings(SettingsEvent::EnableSkillCommands(enabled)))
				})
			},
			on_steering_mode_change: {
				let session = session.clone();
				Box::new(move |mode| session.set_steering_mode(mode))
			},
			on_follow_up_mode_change: {
				let session = session.clone();
				Box::new(move |mode| session.set_follow_up_mode(mode))
			},
			on_transport_change: {
				let settings = Arc::clone(&settings_for_callbacks);
				Box::new(move |transport| {
					settings
						.lock()
						.unwrap_or_else(|poisoned| poisoned.into_inner())
						.set_transport(transport)
				})
			},
			on_session_share_destination_change: {
				let settings = Arc::clone(&settings_for_callbacks);
				Box::new(move |destination| {
					settings
						.lock()
						.unwrap_or_else(|poisoned| poisoned.into_inner())
						.set_session_share_destination(destination)
				})
			},
			on_http_idle_timeout_ms_change: {
				let settings = Arc::clone(&settings_for_callbacks);
				let queue = make_queue();
				Box::new(move |timeout_ms| {
					let _ = settings
						.lock()
						.unwrap_or_else(|poisoned| poisoned.into_inner())
						.set_http_idle_timeout_ms(timeout_ms);
					let _ = configure_http_dispatcher(timeout_ms);
					queue.borrow_mut().push_back(UiCommand::ShowStatus(format!(
						"HTTP idle timeout: {}",
						format_http_idle_timeout_ms(timeout_ms)
					)));
				})
			},
			on_cache_warming_mode_change: {
				let session = session.clone();
				let queue = make_queue();
				Box::new(move |mode: CacheWarmingMode| {
					session.set_cache_warming_mode(mode);
					queue
						.borrow_mut()
						.push_back(UiCommand::ShowStatus(format!("Cache warming: {}", mode.as_str())));
				})
			},
			on_model_thinking_level_change: {
				let queue = make_queue();
				Box::new(move |provider, model_id, level| {
					queue
						.borrow_mut()
						.push_back(UiCommand::Settings(SettingsEvent::ModelThinkingLevel(
							provider, model_id, level,
						)))
				})
			},
			on_model_thinking_level_remove: {
				let queue = make_queue();
				Box::new(move |provider, model_id| {
					queue
						.borrow_mut()
						.push_back(UiCommand::Settings(SettingsEvent::ModelThinkingLevelRemove(
							provider, model_id,
						)))
				})
			},
			on_theme_change: {
				let queue = make_queue();
				Box::new(move |theme_setting| {
					queue
						.borrow_mut()
						.push_back(UiCommand::Settings(SettingsEvent::ThemeChange(theme_setting)))
				})
			},
			on_theme_preview: Some({
				let queue = make_queue();
				Box::new(move |theme_name| {
					queue
						.borrow_mut()
						.push_back(UiCommand::Settings(SettingsEvent::ThemePreview(theme_name)))
				})
			}),
			on_hide_thinking_block_change: {
				let queue = make_queue();
				Box::new(move |hidden| {
					queue
						.borrow_mut()
						.push_back(UiCommand::Settings(SettingsEvent::HideThinkingBlock(hidden)))
				})
			},
			on_mermaid_rendering_mode_change: {
				let queue = make_queue();
				Box::new(move |mode: MermaidRenderingMode| {
					queue
						.borrow_mut()
						.push_back(UiCommand::Settings(SettingsEvent::MermaidRenderingMode(mode)))
				})
			},
			on_show_link_urls_change: {
				let queue = make_queue();
				Box::new(move |show| {
					queue
						.borrow_mut()
						.push_back(UiCommand::Settings(SettingsEvent::ShowLinkUrls(show)))
				})
			},
			on_collapse_changelog_change: {
				let settings = Arc::clone(&settings_for_callbacks);
				Box::new(move |collapsed| {
					settings
						.lock()
						.unwrap_or_else(|poisoned| poisoned.into_inner())
						.set_collapse_changelog(collapsed)
				})
			},
			on_double_escape_action_change: {
				let settings = Arc::clone(&settings_for_callbacks);
				Box::new(move |action| {
					settings
						.lock()
						.unwrap_or_else(|poisoned| poisoned.into_inner())
						.set_double_escape_action(&action)
				})
			},
			on_tree_filter_mode_change: {
				let settings = Arc::clone(&settings_for_callbacks);
				Box::new(move |mode| {
					settings
						.lock()
						.unwrap_or_else(|poisoned| poisoned.into_inner())
						.set_tree_filter_mode(&mode)
				})
			},
			on_show_hardware_cursor_change: {
				let settings = Arc::clone(&settings_for_callbacks);
				let renderer = Rc::clone(&self.renderer);
				Box::new(move |enabled| {
					settings
						.lock()
						.unwrap_or_else(|poisoned| poisoned.into_inner())
						.set_show_hardware_cursor(enabled);
					if let Ok(mut renderer) = renderer.try_borrow_mut() {
						renderer.set_show_hardware_cursor(enabled);
					}
				})
			},
			on_editor_padding_x_change: {
				let queue = make_queue();
				Box::new(move |padding| {
					queue
						.borrow_mut()
						.push_back(UiCommand::Settings(SettingsEvent::EditorPaddingX(padding)))
				})
			},
			on_output_pad_change: {
				let queue = make_queue();
				Box::new(move |padding| {
					queue
						.borrow_mut()
						.push_back(UiCommand::Settings(SettingsEvent::OutputPad(padding)))
				})
			},
			on_autocomplete_max_visible_change: {
				let queue = make_queue();
				Box::new(move |max_visible| {
					queue
						.borrow_mut()
						.push_back(UiCommand::Settings(SettingsEvent::AutocompleteMaxVisible(max_visible)))
				})
			},
			on_quiet_startup_change: {
				let settings = Arc::clone(&settings_for_callbacks);
				Box::new(move |quiet: QuietStartup| {
					settings
						.lock()
						.unwrap_or_else(|poisoned| poisoned.into_inner())
						.set_quiet_startup(quiet)
				})
			},
			on_default_project_trust_change: {
				let settings = Arc::clone(&settings_for_callbacks);
				Box::new(move |trust| {
					settings
						.lock()
						.unwrap_or_else(|poisoned| poisoned.into_inner())
						.set_default_project_trust(trust)
				})
			},
			on_clear_on_shrink_change: {
				let queue = make_queue();
				Box::new(move |enabled| {
					queue
						.borrow_mut()
						.push_back(UiCommand::Settings(SettingsEvent::ClearOnShrink(enabled)))
				})
			},
			on_show_terminal_progress_change: {
				let settings = Arc::clone(&settings_for_callbacks);
				Box::new(move |enabled| {
					settings
						.lock()
						.unwrap_or_else(|poisoned| poisoned.into_inner())
						.set_show_terminal_progress(enabled)
				})
			},
			on_tui_mode_change: {
				let queue = make_queue();
				Box::new(move |mode| {
					queue
						.borrow_mut()
						.push_back(UiCommand::Settings(SettingsEvent::TuiMode(mode)))
				})
			},
			on_fullscreen_exit_output_change: {
				let settings = Arc::clone(&settings_for_callbacks);
				Box::new(move |output| {
					settings
						.lock()
						.unwrap_or_else(|poisoned| poisoned.into_inner())
						.set_fullscreen_exit_output(output)
				})
			},
			on_fullscreen_scrollbar_change: {
				let queue = make_queue();
				Box::new(move |mode| {
					queue
						.borrow_mut()
						.push_back(UiCommand::Settings(SettingsEvent::FullscreenScrollbar(mode)))
				})
			},
			on_fullscreen_copy_on_select_change: {
				let queue = make_queue();
				Box::new(move |enabled| {
					queue
						.borrow_mut()
						.push_back(UiCommand::Settings(SettingsEvent::FullscreenCopyOnSelect(enabled)))
				})
			},
			on_fullscreen_wheel_scroll_lines_change: {
				let queue = make_queue();
				Box::new(move |lines| {
					queue
						.borrow_mut()
						.push_back(UiCommand::Settings(SettingsEvent::FullscreenWheelScrollLines(lines)))
				})
			},
			on_warnings_change: {
				let settings = Arc::clone(&settings_for_callbacks);
				Box::new(move |warnings: WarningSettings| {
					let map: serde_json::Map<String, Value> = warnings
						.into_iter()
						.map(|(key, value)| (key, Value::Bool(value)))
						.collect();
					settings
						.lock()
						.unwrap_or_else(|poisoned| poisoned.into_inner())
						.set_warnings(map)
				})
			},
			on_notice_change: {
				let queue = make_queue();
				Box::new(move |key, shown| {
					queue
						.borrow_mut()
						.push_back(UiCommand::Settings(SettingsEvent::NoticeChange(key, shown)))
				})
			},
			on_cancel: {
				let queue = make_queue();
				Box::new(move || queue.borrow_mut().push_back(UiCommand::SelectorDone { token }))
			},
		};
		let selector = SettingsSelectorComponent::new(config, callbacks);
		self.install_selector_token(token, Box::new(selector), None, None);
	}
}

fn configured_enabled_ids(
	session: &crate::core::agent_session::AgentSession,
	all_models: &[Model],
) -> Option<Vec<String>> {
	let settings = session
		.settings_manager
		.lock()
		.unwrap_or_else(|poisoned| poisoned.into_inner());
	match settings.get_enabled_models() {
		Some(patterns) => {
			let resolved = resolve_model_scope_from_models(&patterns, all_models);
			let mut ids: Vec<String> = resolved
				.scoped_models
				.iter()
				.map(|scoped| format!("{}/{}", scoped.model.provider, scoped.model.id))
				.collect();
			for diagnostic in &resolved.diagnostics {
				if diagnostic.code == "no-match" && !ids.contains(&diagnostic.pattern) {
					ids.push(diagnostic.pattern.clone());
				}
			}
			Some(ids)
		}
		None => None,
	}
}
