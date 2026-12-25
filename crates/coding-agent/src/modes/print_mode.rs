//! Port of `packages/coding-agent/src/modes/print-mode.ts`.

use rusty_ai::types::{ContentBlock, ImageContent, Message as RustyMessage, StopReason};
use serde_json::Value;
use tokio::sync::mpsc::UnboundedReceiver;

use crate::core::agent_session::{AgentSessionEvent, PromptOptions};
use crate::core::agent_session_runtime::AgentSessionRuntime;
use crate::core::output_guard::{flush_raw_stdout, write_raw_stdout};
use crate::modes::json_event::to_json_event;
use crate::utils::shell::kill_tracked_detached_children;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PrintModeMode {
	Text,
	Json,
}

#[derive(Debug, Clone)]
pub struct PrintModeOptions {
	pub mode: PrintModeMode,
	pub messages: Vec<String>,
	pub initial_message: Option<String>,
	pub initial_images: Vec<ImageContent>,
}

impl Default for PrintModeOptions {
	fn default() -> Self {
		Self {
			mode: PrintModeMode::Text,
			messages: Vec::new(),
			initial_message: None,
			initial_images: Vec::new(),
		}
	}
}

fn stop_reason_name(reason: StopReason) -> &'static str {
	match reason {
		StopReason::Pending => "pending",
		StopReason::Stop => "stop",
		StopReason::Length => "length",
		StopReason::ToolUse => "tool_use",
		StopReason::Error => "error",
		StopReason::Aborted => "aborted",
		StopReason::Deferred => "deferred",
	}
}

struct PrintSignals {
	receiver: UnboundedReceiver<i32>,
	task: tokio::task::JoinHandle<()>,
}

/// Register the SIGTERM/SIGHUP handlers the reference installs for the whole print-mode run.
/// Only the first signal reaches `receiver`; a repeated signal exits the process immediately.
fn register_signal_handlers() -> Option<PrintSignals> {
	#[cfg(unix)]
	{
		use tokio::signal::unix::{Signal, SignalKind, signal};

		let terminate: Option<Signal> = signal(SignalKind::terminate()).ok();
		let hangup: Option<Signal> = signal(SignalKind::hangup()).ok();
		if terminate.is_none() && hangup.is_none() {
			return None;
		}
		let (sender, receiver) = tokio::sync::mpsc::unbounded_channel::<i32>();
		let task = tokio::spawn(async move {
			let mut terminate = terminate;
			let mut hangup = hangup;
			let mut signal_count = 0usize;
			loop {
				let exit_code = tokio::select! {
					_ = async {
						match terminate.as_mut() {
							Some(signal) => {
								signal.recv().await;
							}
							None => std::future::pending::<()>().await,
						}
					} => 143,
					_ = async {
						match hangup.as_mut() {
							Some(signal) => {
								signal.recv().await;
							}
							None => std::future::pending::<()>().await,
						}
					} => 129,
				};
				signal_count += 1;
				kill_tracked_detached_children();
				if signal_count > 1 {
					std::process::exit(exit_code);
				}
				let _ = sender.send(exit_code);
			}
		});
		Some(PrintSignals { receiver, task })
	}
	#[cfg(not(unix))]
	{
		None
	}
}

fn text_output(session: &crate::core::agent_session::AgentSession) -> i32 {
	let state = session.state();
	let Some(RustyMessage::Assistant(assistant)) = state.messages.last() else {
		return 0;
	};
	if assistant.stop_reason == StopReason::Error || assistant.stop_reason == StopReason::Aborted {
		let message = assistant
			.error_message
			.clone()
			.filter(|value| !value.is_empty())
			.unwrap_or_else(|| format!("Request {}", stop_reason_name(assistant.stop_reason)));
		eprintln!("{message}");
		return 1;
	}
	for content in &assistant.content {
		if let ContentBlock::Text(text) = content {
			write_raw_stdout(&format!("{}\n", text.text));
		}
	}
	if assistant.stop_reason == StopReason::Length {
		eprintln!("Response was truncated: the model reached its output token limit.");
		1
	} else {
		0
	}
}

/// Run in print (single-shot) mode and return the process exit code.
pub async fn run_print_mode(runtime: &mut AgentSessionRuntime, options: PrintModeOptions) -> i32 {
	let session = runtime.session().clone();
	let json_mode = options.mode == PrintModeMode::Json;
	session.set_extension_ui_mode(
		if json_mode {
			crate::core::extensions::ExtensionUiMode::Json
		} else {
			crate::core::extensions::ExtensionUiMode::Print
		},
		false,
	);
	if let Some(runner) = session.extension_runner() {
		if runner.has_handlers("session_start") {
			let _ = runner
				.emit_event(&serde_json::json!({"type": "session_start", "reason": "startup"}))
				.await;
		}
		if runner.has_handlers("resources_discover") {
			let resources = runner.discover_resources(&session.cwd(), "startup").await;
			if !resources.is_empty() {
				let _ = session.apply_discovered_resources(resources);
			}
		}
	}
	let signals = register_signal_handlers();
	let mut receiver = signals.map(|signals| (signals.receiver, signals.task));
	let mut signal_code: Option<i32> = None;

	if json_mode
		&& let Some(header) = session
			.session_manager
			.lock()
			.unwrap_or_else(|poisoned| poisoned.into_inner())
			.get_header()
			.cloned()
	{
		let value = Value::Object(header);
		write_raw_stdout(&format!(
			"{}\n",
			serde_json::to_string(&value).unwrap_or_else(|_| "{}".to_string())
		));
	}

	let listener = Box::new(move |event: AgentSessionEvent| {
		if json_mode {
			match to_json_event(&event) {
				Ok(value) => write_raw_stdout(&format!(
					"{}\n",
					serde_json::to_string(&value).unwrap_or_else(|_| "{}".to_string())
				)),
				Err(error) => eprintln!("{error}"),
			}
		}
	});
	let listener_id = session.subscribe(listener);

	let mut work = Box::pin({
		let session = session.clone();
		let initial_message = options.initial_message.clone();
		let images = options.initial_images.clone();
		let messages = options.messages.clone();
		async move {
			if let Some(initial_message) = initial_message.as_deref().filter(|value| !value.is_empty()) {
				session
					.prompt(
						initial_message,
						Some(PromptOptions {
							images,
							..Default::default()
						}),
					)
					.await?;
			}
			for message in &messages {
				session.prompt(message, None).await?;
			}
			Ok::<(), String>(())
		}
	});

	// The disposal future is created lazily from the reference's perspective (only polled once
	// the work completes or a signal requests shutdown); pinning it now keeps the borrow of
	// `runtime` in one place while the prompt future (which only holds cloned session handles)
	// keeps being driven so an abort can actually settle the agent run.
	let mut dispose = Box::pin(runtime.dispose());

	let mut work_result: Option<Result<(), String>> = None;
	let mut unsubscribed = false;
	let mut dispose_done = false;

	// Phase 1: run the prompts while listening for the first signal. A signal keeps the work
	// future alive: it is polled together with disposal below so Agent::abort can make it finish.
	if let Some((signal_receiver, _)) = receiver.as_mut() {
		loop {
			let completed = tokio::select! {
				result = work.as_mut() => Some(result),
				code = signal_receiver.recv() => {
					if signal_code.is_none() {
						signal_code = code;
					}
					None
				}
			};
			match completed {
				Some(result) => {
					work_result = Some(result);
					break;
				}
				None => {
					if signal_code.is_some() {
						if !unsubscribed {
							session.unsubscribe(listener_id);
							unsubscribed = true;
						}
						// Cancel the active agent run; phase 2 keeps polling both futures so it settles.
						session.agent.abort();
						break;
					}
				}
			}
		}
	} else {
		work_result = Some(work.as_mut().await);
	}

	let mut exit_code = 0;
	if signal_code.is_none() {
		match work_result.as_ref() {
			Some(Ok(())) => {
				if !json_mode {
					exit_code = text_output(&session);
				}
			}
			Some(Err(message)) => {
				eprintln!("{message}");
				exit_code = 1;
			}
			None => {}
		}
	} else {
		exit_code = signal_code.unwrap_or(143);
	}

	if !unsubscribed {
		session.unsubscribe(listener_id);
	}
	if let Some(code) = signal_code {
		exit_code = code;
	}

	// Phase 2: dispose the runtime. If the prompt future is still pending (signal path), keep
	// polling it alongside disposal so `session.abort()` can finish waiting for the agent idle.
	// While waiting, a first signal during normal final disposal is recorded and overrides the
	// exit code; a repeated signal is handled by the signal task (process exit).
	while !dispose_done {
		let poll_work = work_result.is_none();
		match receiver.as_mut() {
			Some((signal_receiver, _)) => {
				let late_signal = signal_code.is_none();
				tokio::select! {
					_ = dispose.as_mut() => {
						dispose_done = true;
					}
					result = work.as_mut(), if poll_work => {
						work_result = Some(result);
					}
					code = signal_receiver.recv(), if late_signal => {
						if signal_code.is_none() {
							signal_code = code;
						}
						session.agent.abort();
					}
				}
				if let Some(code) = signal_code {
					exit_code = code;
				}
			}
			None => {
				if poll_work {
					tokio::select! {
						_ = dispose.as_mut() => {
							dispose_done = true;
						}
						result = work.as_mut() => {
							work_result = Some(result);
						}
					}
				} else {
					dispose.as_mut().await;
					dispose_done = true;
				}
			}
		}
	}

	if let Some(code) = signal_code {
		exit_code = code;
	}
	if let Some((_, task)) = receiver {
		task.abort();
	}
	flush_raw_stdout().await;
	exit_code
}
