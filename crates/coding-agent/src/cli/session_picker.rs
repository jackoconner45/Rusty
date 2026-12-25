//! Port of `packages/coding-agent/src/cli/session-picker.ts`.

use std::future::Future;
use std::pin::Pin;
use std::sync::{Arc, Mutex};

use futures::channel::oneshot;
use tokio_util::sync::CancellationToken;

use crate::cli::startup_ui::{create_startup_tui, start_startup_tui};
use crate::core::keybindings::KeybindingsManager;
use crate::core::session_manager::{SessionInfo, SessionManager};
use crate::core::settings_manager::SettingsManager;
use crate::modes::interactive::components::session_selector::{
	SessionSelectorComponent, SessionSelectorOptions, SessionsLoader,
};
use crate::modes::interactive::components::session_selector_search::SessionListProgress;
use crate::utils::flush_stdout::flush_stdout;

/// Loader for sessions in the current project.
pub fn current_sessions_loader(cwd: String, session_dir: Option<String>) -> SessionsLoader {
	Arc::new(move |progress_callback, cancel: CancellationToken| {
		let cwd = cwd.clone();
		let session_dir = session_dir.clone();
		Box::pin(async move {
			let progress = move |loaded: usize, total: usize, partial: Option<&[SessionInfo]>| {
				progress_callback(
					SessionListProgress { loaded, total },
					partial.map(|sessions| sessions.to_vec()),
				);
			};
			SessionManager::list(&cwd, session_dir.as_deref(), Some(&progress), Some(&cancel)).await
		}) as Pin<Box<dyn Future<Output = Result<Vec<SessionInfo>, String>>>>
	})
}

/// Loader for all project sessions.
pub fn all_sessions_loader(session_dir: Option<String>) -> SessionsLoader {
	Arc::new(move |progress_callback, cancel: CancellationToken| {
		let session_dir = session_dir.clone();
		Box::pin(async move {
			let progress = move |loaded: usize, total: usize, partial: Option<&[SessionInfo]>| {
				progress_callback(
					SessionListProgress { loaded, total },
					partial.map(|sessions| sessions.to_vec()),
				);
			};
			SessionManager::list_all(session_dir.as_deref(), Some(&progress), Some(&cancel)).await
		}) as Pin<Box<dyn Future<Output = Result<Vec<SessionInfo>, String>>>>
	})
}

/// Show the TUI session selector and return the selected session path, or `None` if cancelled.
pub async fn select_session(
	current_sessions: SessionsLoader,
	all_sessions: SessionsLoader,
	settings_manager: &Arc<Mutex<SettingsManager>>,
) -> Option<String> {
	let mut tui = create_startup_tui(settings_manager).await;
	let (sender, receiver) = oneshot::channel::<Option<String>>();
	let sender = Arc::new(Mutex::new(Some(sender)));
	let sender_for_select = Arc::clone(&sender);
	let on_select = Box::new(move |path: String| {
		if let Some(sender) = sender_for_select
			.lock()
			.unwrap_or_else(|poisoned| poisoned.into_inner())
			.take()
		{
			let _ = sender.send(Some(path));
		}
	});
	let sender_for_cancel = Arc::clone(&sender);
	let on_cancel = Box::new(move || {
		if let Some(sender) = sender_for_cancel
			.lock()
			.unwrap_or_else(|poisoned| poisoned.into_inner())
			.take()
		{
			let _ = sender.send(None);
		}
	});
	let sender_for_exit = Arc::clone(&sender);
	let on_exit = Box::new(move || {
		if let Some(sender) = sender_for_exit
			.lock()
			.unwrap_or_else(|poisoned| poisoned.into_inner())
			.take()
		{
			let _ = sender.send(None);
		}
	});
	let keybindings = KeybindingsManager::create(None);
	let selector = SessionSelectorComponent::new(
		current_sessions,
		all_sessions,
		on_select,
		on_cancel,
		on_exit,
		Box::new(|| {}),
		Some(SessionSelectorOptions {
			rename_session: None,
			show_rename_hint: Some(false),
			keybindings: Some(keybindings),
		}),
		None,
	)
	.await;
	tui.add_child(Box::new(selector));
	tui.set_focus(Some(0));
	start_startup_tui(&tui, settings_manager);
	let selected = receiver.await.ok().flatten();
	tui.stop();
	flush_stdout().await;
	selected
}
