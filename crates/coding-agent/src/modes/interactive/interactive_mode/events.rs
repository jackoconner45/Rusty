//! Agent-session event handling for interactive mode.

use std::cell::RefCell;
use std::rc::Rc;

use rusty_ai::types::{AssistantMessage, ContentBlock, StopReason, Usage};
use rusty_ai::utils::retry::is_retryable_assistant_error;
use rusty_tui::components::spacer::Spacer;

use super::host::SharedComponent;
use super::panels::now_ms;
use super::*;
use crate::config::{InstallChange, VERSION, detect_install_change};
use crate::core::agent_session::{AgentSessionEvent, CompactionReason};
use crate::core::compaction::session_entry_to_context_messages;
use crate::modes::interactive::components::assistant_message::AssistantMessageComponent;
use crate::modes::interactive::components::compaction_summary_message::CompactionSummaryMessageComponent;
use crate::modes::interactive::components::status_indicator::{
	BranchSummaryStatusIndicator, CompactionStatusIndicator, RetryStatusIndicator, StatusIndicatorKind,
};
use crate::modes::interactive::components::tool_execution::ToolExecutionResult;

impl InteractiveMode {
	pub(super) async fn handle_event(&mut self, event: AgentSessionEvent) {
		if !self.is_initialized {
			let _ = self.init().await;
		}
		self.footer.borrow_mut().invalidate();
		self.program_status.handle_event(&event);
		if matches!(
			event,
			AgentSessionEvent::MessageStart { .. } | AgentSessionEvent::AgentSettled { .. }
		) && let Some(program_resume) = &mut self.program_resume
		{
			program_resume.report_if_none();
		}
		match event {
			AgentSessionEvent::AgentStart => {
				self.pending_tools.clear();
				self.retry_escape_active = false;
			}
			AgentSessionEvent::TurnStart => {
				let __session = self.session();
				let show_progress = __session
					.settings_manager
					.lock()
					.unwrap_or_else(|poisoned| poisoned.into_inner())
					.get_show_terminal_progress();
				if show_progress {
					self.host.set_progress(true);
				}
				if self.working_visible {
					if self.active_status_indicator_kind != Some(StatusIndicatorKind::Working) {
						self.show_working_status_indicator();
					}
				} else {
					self.clear_status_indicator(None);
				}
				self.request_render();
			}
			AgentSessionEvent::QueueUpdate { .. } => {
				self.update_pending_messages_display();
				self.request_render();
			}
			AgentSessionEvent::EntryAppended { entry } => {
				let entry_type = entry.get("type").and_then(Value::as_str).unwrap_or("").to_string();
				if let Some(entry_id) = entry.get("id").and_then(Value::as_str).map(str::to_string)
					&& self.entries_rendered_by_boundary_compaction.remove(&entry_id)
				{
					return;
				}
				if entry_type == "usage" {
					if entry.get("kind").and_then(Value::as_str) == Some("cache_warm") {
						self.add_cache_warming_usage(&entry);
					}
					self.request_render();
				} else if entry_type == "custom" {
					self.add_custom_entry_to_chat(&entry);
					self.request_render();
				} else if entry_type == "custom_message" && entry.get("display").and_then(Value::as_bool) == Some(true)
				{
					let entry_id = entry.get("id").and_then(Value::as_str).map(str::to_string);
					let timestamp = entry.get("timestamp").and_then(Value::as_str).map(str::to_string);
					for message in session_entry_to_context_messages(&entry) {
						self.add_message_to_chat(&message, entry_id.as_deref(), timestamp.as_deref(), false);
					}
					self.request_render();
				} else if entry_type == "compaction" {
					let __session = self.session();
					let entries = __session
						.session_manager
						.lock()
						.unwrap_or_else(|poisoned| poisoned.into_inner())
						.build_context_entries();
					let entry_id = entry.get("id").and_then(Value::as_str).map(str::to_string);
					let first_id = entries
						.first()
						.and_then(|first| first.get("id"))
						.and_then(Value::as_str)
						.map(str::to_string);
					if first_id == entry_id
						&& let Some(entry_id) = entry_id
					{
						self.chat_container.borrow_mut().clear();
						let branch = {
							let session = self.session();
							let manager = session
								.session_manager
								.lock()
								.unwrap_or_else(|poisoned| poisoned.into_inner());
							manager.get_branch(None)
						};
						let compaction_index = branch.iter().position(|candidate| {
							candidate.get("id").and_then(Value::as_str) == Some(entry_id.as_str())
						});
						let entries_after_compaction: std::collections::HashSet<String> = compaction_index
							.map(|index| {
								branch
									.iter()
									.skip(index + 1)
									.filter_map(|candidate| {
										candidate.get("id").and_then(Value::as_str).map(str::to_string)
									})
									.collect()
							})
							.unwrap_or_default();
						let retained_entries: Vec<_> = entries.iter().skip(1).cloned().collect();
						let kept_entries: Vec<_> = retained_entries
							.iter()
							.filter(|candidate| {
								candidate
									.get("id")
									.and_then(Value::as_str)
									.is_none_or(|id| !entries_after_compaction.contains(id))
							})
							.cloned()
							.collect::<Vec<_>>();
						let tokens_before = entry.get("tokensBefore").and_then(Value::as_f64).unwrap_or(0.0);
						self.render_kept_entries_below_notice(&kept_entries, tokens_before);
						let timestamp = entry.get("timestamp").and_then(Value::as_str).map(str::to_string);
						for message in session_entry_to_context_messages(&entry) {
							self.add_message_to_chat(&message, Some(entry_id.as_str()), timestamp.as_deref(), false);
						}
						if let Some(usage) = entry
							.get("usage")
							.cloned()
							.and_then(|value| serde_json::from_value::<Usage>(value).ok())
						{
							self.add_compaction_cost_notice("compaction", &usage);
						}
						let after_entries: Vec<_> = retained_entries
							.into_iter()
							.filter(|candidate| {
								candidate
									.get("id")
									.and_then(Value::as_str)
									.is_some_and(|id| entries_after_compaction.contains(id))
							})
							.collect();
						self.render_session_entries(&after_entries, false, false);
						self.entries_rendered_by_boundary_compaction
							.extend(entries_after_compaction);
						self.footer.borrow_mut().invalidate();
						self.request_render();
					}
				}
			}
			AgentSessionEvent::SessionInfoChanged { .. } => {
				self.update_terminal_title();
				self.footer.borrow_mut().invalidate();
				self.request_render();
			}
			AgentSessionEvent::ThinkingLevelChanged { .. } => {
				self.footer.borrow_mut().invalidate();
				self.update_editor_border_color();
				self.request_render();
			}
			AgentSessionEvent::MessageStart { message } => match &message {
				AgentMessage::Custom(_) => {
					self.add_message_to_chat(&message, None, None, false);
					self.request_render();
				}
				AgentMessage::User(_) => {
					self.add_message_to_chat(&message, None, None, false);
					self.update_pending_messages_display();
					self.request_render();
				}
				AgentMessage::Assistant(assistant) => {
					let component = AssistantMessageComponent::with_options(
						None,
						self.hide_thinking_block,
						self.get_markdown_theme_with_settings(),
						self.hidden_thinking_label.clone(),
						self.output_pad,
						self.markdown_transformers(),
						None,
						None,
					);
					let rc = Rc::new(RefCell::new(component));
					rc.borrow_mut().update_content(assistant.clone(), true);
					self.assistant_components.push(Rc::downgrade(&rc));
					let wrapper: Box<dyn Component> = Box::new(SharedComponent::new(Rc::clone(&rc)));
					let wrapper_id = wrapper.as_ref() as *const dyn Component as *const () as usize;
					self.streaming_widget_id = Some(wrapper_id);
					self.chat_container.borrow_mut().add_child(wrapper);
					self.streaming_component = Some(rc);
					self.streaming_message = Some(assistant.clone());
					self.request_render();
				}
				_ => {}
			},
			AgentSessionEvent::MessageUpdate { message, .. } => {
				if let Some(streaming) = self.streaming_component.clone()
					&& let AgentMessage::Assistant(assistant) = &message
				{
					self.streaming_message = Some(assistant.clone());
					streaming.borrow_mut().update_content(assistant.clone(), true);
					for block in assistant.content.clone() {
						if let ContentBlock::ToolCall(call) = block {
							if let Some(component) = self.pending_tools.get(&call.id) {
								component.borrow_mut().update_args(Value::Object(call.arguments));
							} else {
								let component =
									self.create_tool_component(&call.name, &call.id, Value::Object(call.arguments));
								self.pending_tools.insert(call.id.clone(), component);
							}
						}
					}
					self.request_render();
				}
			}
			AgentSessionEvent::MessageEnd { message } => {
				if !matches!(message, AgentMessage::Assistant(_)) {
					return;
				}
				if let Some(streaming) = self.streaming_component.clone()
					&& let AgentMessage::Assistant(mut assistant) = message.clone()
				{
					self.streaming_message = Some(assistant.clone());
					let mut error_message: Option<String> = None;
					if assistant.stop_reason == StopReason::Aborted {
						let __session = self.session();
						let retry_attempt = __session.retry_attempt();
						let message = if retry_attempt > 0 {
							format!(
								"Aborted after {retry_attempt} retry attempt{}",
								if retry_attempt > 1 { "s" } else { "" }
							)
						} else {
							"Operation aborted".to_string()
						};
						assistant.error_message = Some(message.clone());
						error_message = Some(message);
					}
					streaming.borrow_mut().update_content(assistant.clone(), false);
					if assistant.stop_reason == StopReason::Aborted || assistant.stop_reason == StopReason::Error {
						let error_message = error_message
							.or_else(|| assistant.error_message.clone())
							.unwrap_or_else(|| "Error".to_string());
						for component in self.pending_tools.values() {
							component.borrow_mut().update_result(
								ToolExecutionResult {
									content: vec![ContentBlock::text(error_message.clone())],
									is_error: true,
									..Default::default()
								},
								false,
							);
						}
						self.pending_tools.clear();
						self.maybe_suggest_bug_report(&assistant);
					} else {
						for component in self.pending_tools.values() {
							component.borrow_mut().set_args_complete();
						}
						self.maybe_show_thinking_drop_notice(&assistant);
						self.maybe_show_cache_miss_notice(&assistant);
					}
					self.streaming_component = None;
					self.streaming_message = None;
					self.streaming_widget_id = None;
					self.footer.borrow_mut().invalidate();
				}
				self.request_render();
			}
			AgentSessionEvent::ToolExecutionStart {
				tool_call_id,
				tool_name,
				args,
				parent_tool_call_id,
			} => {
				if parent_tool_call_id.is_some() {
					return;
				}
				let component = if let Some(component) = self.pending_tools.get(&tool_call_id) {
					Rc::clone(component)
				} else {
					let component = self.create_tool_component(&tool_name, &tool_call_id, args);
					self.pending_tools.insert(tool_call_id.clone(), Rc::clone(&component));
					component
				};
				component.borrow_mut().mark_execution_started();
				self.request_render();
			}
			AgentSessionEvent::ToolExecutionUpdate {
				tool_call_id,
				partial_result,
				..
			} => {
				if let Some(component) = self.pending_tools.get(&tool_call_id) {
					component.borrow_mut().update_result(
						ToolExecutionResult {
							content: partial_result.content.clone(),
							details: partial_result.details.clone(),
							is_error: false,
							duration_ms: None,
						},
						true,
					);
					self.request_render();
				}
			}
			AgentSessionEvent::ToolExecutionEnd {
				tool_call_id,
				result,
				is_error,
				duration_ms,
				..
			} => {
				if is_error {
					self.maybe_show_install_change_warning();
				}
				if let Some(component) = self.pending_tools.remove(&tool_call_id) {
					component.borrow_mut().update_result(
						ToolExecutionResult {
							content: result.content.clone(),
							details: result.details.clone(),
							is_error,
							duration_ms: duration_ms.map(|value| value as f64),
						},
						false,
					);
					self.request_render();
				}
			}
			AgentSessionEvent::AgentEnd { .. } => {
				let __session = self.session();
				let show_progress = __session
					.settings_manager
					.lock()
					.unwrap_or_else(|poisoned| poisoned.into_inner())
					.get_show_terminal_progress();
				if show_progress {
					self.host.set_progress(false);
				}
				self.clear_status_indicator(Some(StatusIndicatorKind::Working));
				if let Some(wrapper_id) = self.streaming_widget_id.take() {
					let mut chat = self.chat_container.borrow_mut();
					if let Some(index) = chat
						.children
						.iter()
						.position(|child| child.as_ref() as *const dyn Component as *const () as usize == wrapper_id)
					{
						chat.children.remove(index);
					}
				}
				self.streaming_component = None;
				self.streaming_message = None;
				self.pending_tools.clear();
				self.request_render();
			}
			AgentSessionEvent::AgentSettled { .. } => {
				self.flush_pending_bash_components();
				self.request_render();
				self.check_shutdown_requested().await;
			}
			AgentSessionEvent::CompactionStart { reason } => {
				let __session = self.session();
				let show_progress = __session
					.settings_manager
					.lock()
					.unwrap_or_else(|poisoned| poisoned.into_inner())
					.get_show_terminal_progress();
				if show_progress {
					self.host.set_progress(true);
				}
				self.compaction_escape_active = true;
				let indicator =
					CompactionStatusIndicator::new(Rc::clone(&self.host), compaction_status_reason(reason), None);
				self.show_status_indicator(indicator);
				self.request_render();
			}
			AgentSessionEvent::CompactionEnd {
				reason,
				result,
				aborted,
				will_retry,
				error_message,
			} => {
				let __session = self.session();
				let show_progress = __session
					.settings_manager
					.lock()
					.unwrap_or_else(|poisoned| poisoned.into_inner())
					.get_show_terminal_progress();
				if show_progress {
					self.host.set_progress(false);
				}
				self.compaction_escape_active = false;
				self.clear_status_indicator(Some(StatusIndicatorKind::Compaction));
				if aborted {
					if reason == CompactionReason::Manual {
						self.show_error("Compaction cancelled");
					} else {
						self.show_status("Auto-compaction cancelled");
					}
				} else if let Some(result) = result {
					self.chat_container.borrow_mut().clear();
					let __session = self.session();
					let entries = __session
						.session_manager
						.lock()
						.unwrap_or_else(|poisoned| poisoned.into_inner())
						.build_context_entries();
					if entries.len() > 1 {
						self.render_kept_entries_below_notice(&entries[1..], result.tokens_before);
					}
					self.chat_container.borrow_mut().add_child(Box::new(Spacer::new(1.0)));
					let summary_message = crate::core::messages::CompactionSummaryMessage {
						role: "compactionSummary".to_string(),
						summary: result.summary.clone(),
						tokens_before: result.tokens_before,
						timestamp: now_ms(),
					};
					let component = CompactionSummaryMessageComponent::new(
						summary_message,
						self.get_markdown_theme_with_settings(),
						self.output_pad,
						self.markdown_transformers(),
						None,
						None,
					);
					self.chat_container.borrow_mut().add_child(Box::new(component));
					if let Some(usage) = &result.usage {
						self.add_compaction_cost_notice("compaction", usage);
					}
					self.footer.borrow_mut().invalidate();
				} else if let Some(error_message) = error_message {
					if reason == CompactionReason::Manual {
						self.show_error(&error_message);
					} else {
						self.chat_container.borrow_mut().add_child(Box::new(Spacer::new(1.0)));
						let message = error_message;
						self.chat_container.borrow_mut().add_child(Box::new(
							crate::modes::interactive::components::themed_text::ThemedText::new(
								Box::new(move || theme().fg("error", &message)),
								1,
								0,
							),
						));
					}
				}
				self.flush_compaction_queue(will_retry).await;
				self.request_render();
			}
			AgentSessionEvent::AutoRetryStart {
				attempt,
				max_attempts,
				delay_ms,
				..
			} => {
				self.retry_escape_active = true;
				let indicator = RetryStatusIndicator::new(Rc::clone(&self.host), attempt, max_attempts, delay_ms);
				self.show_status_indicator(indicator);
				self.request_render();
			}
			AgentSessionEvent::AutoRetryEnd {
				success,
				attempt,
				final_error,
			} => {
				self.retry_escape_active = false;
				self.clear_status_indicator(Some(StatusIndicatorKind::Retry));
				if !success {
					self.show_error(&format!(
						"Retry failed after {attempt} attempts: {}",
						final_error.unwrap_or_else(|| "Unknown error".to_string())
					));
				}
				self.request_render();
			}
			AgentSessionEvent::SummarizationRetryScheduled {
				attempt,
				max_attempts,
				delay_ms,
				error_message,
			} => {
				self.show_error(&error_message);
				let indicator = RetryStatusIndicator::new(Rc::clone(&self.host), attempt, max_attempts, delay_ms);
				self.show_status_indicator(indicator);
				self.request_render();
			}
			AgentSessionEvent::SummarizationRetryAttemptStart { source, reason } => {
				self.clear_status_indicator(Some(StatusIndicatorKind::Retry));
				if source == "branchSummary" {
					let indicator = BranchSummaryStatusIndicator::new(Rc::clone(&self.host));
					self.show_status_indicator(indicator);
				} else {
					let indicator = CompactionStatusIndicator::new(
						Rc::clone(&self.host),
						compaction_status_reason(reason.unwrap_or(CompactionReason::Manual)),
						None,
					);
					self.show_status_indicator(indicator);
				}
				self.request_render();
			}
			AgentSessionEvent::SummarizationRetryFinished => {
				self.clear_status_indicator(Some(StatusIndicatorKind::Retry));
				self.request_render();
			}
			AgentSessionEvent::TurnEnd { .. } => {}
			AgentSessionEvent::BashExecutionUpdate { .. } => {}
		}
	}

	pub(super) fn maybe_suggest_bug_report(&mut self, message: &AssistantMessage) {
		if message.stop_reason != StopReason::Error || is_retryable_assistant_error(message) {
			return;
		}
		let error = message.error_message.clone().unwrap_or_default().to_ascii_lowercase();
		if error.contains("abort") || error.contains("cancel") {
			return;
		}
		if self.maybe_show_install_change_warning() {
			return;
		}
		if self.bug_report_hint_shown {
			return;
		}
		self.bug_report_hint_shown = true;
		self.chat_container.borrow_mut().add_child(Box::new(
			crate::modes::interactive::components::themed_text::ThemedText::new(
				Box::new(move || {
					theme().fg(
						"muted",
						&format!("If this looks like a {APP_NAME} bug, use /bug to send a report to the developers."),
					)
				}),
				1,
				0,
			),
		));
	}

	pub(super) fn maybe_show_install_change_warning(&mut self) -> bool {
		if self.install_change_warning_shown {
			return true;
		}
		let Some(change) = detect_install_change(None) else {
			return false;
		};
		self.install_change_warning_shown = true;
		let cause = match change {
			InstallChange::Updated { version } => {
				format!("{APP_NAME} was updated to {version} while this session was running ({VERSION})")
			}
			InstallChange::Removed => {
				format!("The {APP_NAME} installation this session runs from was removed or replaced")
			}
		};
		let resume_command = super::panels::format_resume_command(&self.session());
		let restart = match resume_command {
			Some(command) => format!("Restart with `{command}` to continue this session."),
			None => format!("Restart {APP_NAME}."),
		};
		self.show_warning(&format!(
			"{cause}. Features that load code on demand can fail until restart. {restart}"
		));
		true
	}

	pub(super) fn add_cache_warming_usage(&mut self, entry: &crate::core::session_manager::SessionEntry) {
		let __session = self.session();
		let enabled = __session
			.settings_manager
			.lock()
			.unwrap_or_else(|poisoned| poisoned.into_inner())
			.get_notices()
			.get("cacheWarming")
			.and_then(Value::as_bool)
			.unwrap_or(false);
		if !enabled {
			return;
		}
		let cost = entry
			.get("usage")
			.and_then(|usage| usage.get("cost"))
			.and_then(|cost| cost.get("total"))
			.and_then(Value::as_f64)
			.unwrap_or(0.0);
		let note = entry.get("note").and_then(Value::as_str).map(str::to_string);
		let previous = self.cache_warming_notice.clone();
		let last_matches = self.cache_warming_notice_id.is_some_and(|id| {
			self.chat_container
				.borrow()
				.children
				.last()
				.is_some_and(|child| component_id(child.as_ref()) == id)
		});
		if let Some((component, total, previous_note)) = previous
			&& last_matches
			&& previous_note == note
		{
			*total.borrow_mut() += cost;
			component.borrow_mut().invalidate();
			self.request_render();
			return;
		}
		let total = Rc::new(RefCell::new(cost));
		let note_for_closure = note.clone();
		let total_for_closure = Rc::clone(&total);
		let component = Rc::new(RefCell::new(
			crate::modes::interactive::components::themed_text::ThemedText::new(
				Box::new(move || {
					let cost = *total_for_closure.borrow();
					let text = crate::core::cache_warmer::format_cache_warming_usage(cost, note_for_closure.as_deref());
					theme().fg("dim", &text)
				}),
				1,
				0,
			),
		));
		let wrapper: Box<dyn Component> = Box::new(SharedComponent::new(Rc::clone(&component)));
		let wrapper_id = component_id(wrapper.as_ref());
		{
			let mut chat = self.chat_container.borrow_mut();
			chat.add_child(Box::new(Spacer::new(1.0)));
			chat.add_child(wrapper);
		}
		self.cache_warming_notice = Some((component, total, note));
		self.cache_warming_notice_id = Some(wrapper_id);
		self.request_render();
	}
}

fn compaction_status_reason(
	reason: CompactionReason,
) -> crate::modes::interactive::components::status_indicator::CompactionStatusReason {
	match reason {
		CompactionReason::Manual => {
			crate::modes::interactive::components::status_indicator::CompactionStatusReason::Manual
		}
		CompactionReason::Threshold => {
			crate::modes::interactive::components::status_indicator::CompactionStatusReason::Threshold
		}
		CompactionReason::Overflow => {
			crate::modes::interactive::components::status_indicator::CompactionStatusReason::Overflow
		}
	}
}
