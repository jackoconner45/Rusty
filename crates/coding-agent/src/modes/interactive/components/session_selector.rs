//! Port of `packages/coding-agent/src/modes/interactive/components/session-selector.ts`.
//!
//! Simplification in this first pass: both scope loaders are awaited in the async constructor (the
//! reference starts loading the current scope and loads "all" lazily), and rename/delete callbacks
//! are synchronous/local so the Component input handler remains synchronous. Progress partial lists
//! are accepted in the callback but only final results are applied.

use crate::core::session_manager::{SessionInfo as CoreSessionInfo, SessionManager};
use std::collections::HashMap;
use std::future::Future;
use std::pin::Pin;
use std::sync::{Arc, Mutex};
use std::time::{SystemTime, UNIX_EPOCH};

use rusty_tui::components::input::Input;
use rusty_tui::components::text::Text;
use rusty_tui::tui::{Component, TuiMouseEvent, TuiMouseEventResult};
use rusty_tui::utils::{truncate_to_width, visible_width};
use tokio_util::sync::CancellationToken;

use super::dynamic_border::DynamicBorder;
use super::keybinding_hints::{get_keybindings, key_hint, key_text};
use super::session_selector_search::{
	NameFilter, SessionInfo, SessionListProgress, SortMode, filter_and_sort_sessions, has_session_name,
};
use crate::core::keybindings::KeybindingsManager;
use crate::modes::interactive::theme::theme::theme;
use crate::utils::paths::{canonicalize_path, get_path_comparison_key, shorten_home_path};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SessionScope {
	Current,
	All,
}

pub type SessionProgressCallback = Arc<dyn Fn(SessionListProgress, Option<Vec<SessionInfo>>) + Send + Sync>;
pub type SessionsLoader = Arc<
	dyn Fn(
			SessionProgressCallback,
			CancellationToken,
		) -> Pin<Box<dyn Future<Output = Result<Vec<SessionInfo>, String>>>>
		+ Send
		+ Sync,
>;
pub type RenameSessionCallback = Arc<dyn Fn(String, Option<String>) -> Result<(), String> + Send + Sync>;

pub struct SessionSelectorOptions {
	pub rename_session: Option<RenameSessionCallback>,
	pub show_rename_hint: Option<bool>,
	pub keybindings: Option<KeybindingsManager>,
}

struct TreeNode {
	session: SessionInfo,
	children: Vec<TreeNode>,
	latest_activity: i64,
}

#[derive(Clone)]
struct FlatSessionNode {
	session: SessionInfo,
	depth: usize,
	is_last: bool,
	ancestor_continues: Vec<bool>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum SelectorMode {
	List,
	Rename,
}

struct HeaderState {
	loading: bool,
	progress: Option<SessionListProgress>,
	show_path: bool,
	confirming_delete_path: Option<String>,
	status_message: Option<(bool, String)>, // true = error
	show_rename_hint: bool,
}

fn session_path_key(path: &str) -> String {
	get_path_comparison_key(&canonicalize_path(path))
}

fn format_session_date(modified_ms: i64) -> String {
	let now = SystemTime::now()
		.duration_since(UNIX_EPOCH)
		.map(|duration| duration.as_millis() as i64)
		.unwrap_or(0);
	let diff_ms = now - modified_ms;
	let diff_mins = diff_ms.div_euclid(60_000);
	let diff_hours = diff_ms.div_euclid(3_600_000);
	let diff_days = diff_ms.div_euclid(86_400_000);
	if diff_mins < 1 {
		"now".to_string()
	} else if diff_mins < 60 {
		format!("{diff_mins}m")
	} else if diff_hours < 24 {
		format!("{diff_hours}h")
	} else if diff_days < 7 {
		format!("{diff_days}d")
	} else if diff_days < 30 {
		format!("{}w", diff_days / 7)
	} else if diff_days < 365 {
		format!("{}mo", diff_days / 30)
	} else {
		format!("{}y", diff_days / 365)
	}
}

fn build_session_tree(sessions: Vec<SessionInfo>) -> Vec<TreeNode> {
	let mut by_path: HashMap<String, TreeNode> = HashMap::new();
	for session in &sessions {
		let key = session_path_key(&session.path);
		let modified = session.modified_ms().unwrap_or(0);
		by_path.insert(
			key,
			TreeNode {
				session: session.clone(),
				children: Vec::new(),
				latest_activity: modified,
			},
		);
	}
	let mut roots = Vec::new();
	for session in sessions {
		let key = session_path_key(&session.path);
		let parent_key = session.parent_session_path.as_deref().map(session_path_key);
		let node = by_path.remove(&key).expect("session inserted");
		if let Some(parent_key) = parent_key
			&& by_path.contains_key(&parent_key)
		{
			by_path.get_mut(&parent_key).unwrap().children.push(node);
		} else {
			roots.push(node);
		}
	}
	fn update(node: &mut TreeNode) -> i64 {
		let mut latest = node.session.modified_ms().unwrap_or(0);
		for child in &mut node.children {
			latest = latest.max(update(child));
		}
		node.latest_activity = latest;
		latest
	}
	for root in &mut roots {
		update(root);
	}
	fn sort_nodes(nodes: &mut Vec<TreeNode>) {
		nodes.sort_by_key(|a| std::cmp::Reverse(a.latest_activity));
		for node in nodes {
			sort_nodes(&mut node.children);
		}
	}
	sort_nodes(&mut roots);
	roots
}

fn flatten_tree(roots: Vec<TreeNode>) -> Vec<FlatSessionNode> {
	fn walk(
		node: TreeNode,
		depth: usize,
		ancestor_continues: Vec<bool>,
		is_last: bool,
		result: &mut Vec<FlatSessionNode>,
	) {
		result.push(FlatSessionNode {
			session: node.session,
			depth,
			is_last,
			ancestor_continues: ancestor_continues.clone(),
		});
		let child_count = node.children.len();
		for (index, child) in node.children.into_iter().enumerate() {
			let child_is_last = index == child_count - 1;
			let mut continues = ancestor_continues.clone();
			continues.push(if depth > 0 { !is_last } else { false });
			walk(child, depth + 1, continues, child_is_last, result);
		}
	}
	let mut result = Vec::new();
	let count = roots.len();
	for (index, root) in roots.into_iter().enumerate() {
		walk(root, 0, Vec::new(), index == count - 1, &mut result);
	}
	result
}

fn delete_session_file(session_path: &str) -> Result<&'static str, String> {
	let trash = if session_path.starts_with('-') {
		std::process::Command::new("trash").arg("--").arg(session_path).status()
	} else {
		std::process::Command::new("trash").arg(session_path).status()
	};
	let path_missing = !std::path::Path::new(session_path).exists();
	if matches!(trash, Ok(status) if status.success()) || path_missing {
		return Ok("trash");
	}
	std::fs::remove_file(session_path).map_err(|error| error.to_string())?;
	Ok("unlink")
}

/// Loader for the current-folder scope using the core `SessionManager::list` API.
pub fn current_scope_loader(cwd: impl Into<String>, session_dir: Option<String>) -> SessionsLoader {
	let cwd = cwd.into();
	Arc::new(move |progress: SessionProgressCallback, cancel: CancellationToken| {
		let cwd = cwd.clone();
		let session_dir = session_dir.clone();
		Box::pin(async move {
			let on_progress = move |loaded: usize, total: usize, partial: Option<&[CoreSessionInfo]>| {
				progress(
					SessionListProgress { loaded, total },
					partial.map(|sessions| sessions.to_vec()),
				);
			};
			SessionManager::list(&cwd, session_dir.as_deref(), Some(&on_progress), Some(&cancel)).await
		})
	})
}

/// Loader for all projects using the core `SessionManager::list_all` API.
pub fn all_scope_loader(session_dir: Option<String>) -> SessionsLoader {
	Arc::new(move |progress: SessionProgressCallback, cancel: CancellationToken| {
		let session_dir = session_dir.clone();
		Box::pin(async move {
			let on_progress = move |loaded: usize, total: usize, partial: Option<&[CoreSessionInfo]>| {
				progress(
					SessionListProgress { loaded, total },
					partial.map(|sessions| sessions.to_vec()),
				);
			};
			SessionManager::list_all(session_dir.as_deref(), Some(&on_progress), Some(&cancel)).await
		})
	})
}

pub struct SessionSelectorComponent {
	keybindings: KeybindingsManager,
	scope: SessionScope,
	sort_mode: SortMode,
	name_filter: NameFilter,
	current_sessions: Vec<SessionInfo>,
	all_sessions: Vec<SessionInfo>,
	filtered_sessions: Vec<FlatSessionNode>,
	selected_index: usize,
	selection_touched: bool,
	pending_selected_path: Option<String>,
	show_cwd: bool,
	search_input: Input,
	header: HeaderState,
	current_session_path_key: Option<String>,
	on_select: Box<dyn FnMut(String) + Send>,
	on_cancel: Box<dyn FnMut() + Send>,
	#[allow(dead_code)]
	on_exit: Box<dyn FnMut() + Send>,
	request_render: Box<dyn Fn() + Send + Sync>,
	rename_session: Option<RenameSessionCallback>,
	mode: SelectorMode,
	rename_input: Input,
	rename_target_path: Option<String>,
	focused: bool,
	max_visible: usize,
}

impl SessionSelectorComponent {
	#[allow(clippy::too_many_arguments)]
	pub async fn new(
		current_sessions_loader: SessionsLoader,
		all_sessions_loader: SessionsLoader,
		on_select: Box<dyn FnMut(String) + Send>,
		on_cancel: Box<dyn FnMut() + Send>,
		#[allow(dead_code)] on_exit: Box<dyn FnMut() + Send>,
		request_render: Box<dyn Fn() + Send + Sync>,
		options: Option<SessionSelectorOptions>,
		current_session_file_path: Option<String>,
	) -> Self {
		let options = options.unwrap_or(SessionSelectorOptions {
			rename_session: None,
			show_rename_hint: None,
			keybindings: None,
		});
		let keybindings = options
			.keybindings
			.unwrap_or_else(super::keybinding_hints::get_keybindings);
		let progress = Arc::new(Mutex::new(None::<SessionListProgress>));
		let progress_for_current = Arc::clone(&progress);
		let cancel = CancellationToken::new();
		let mut current_sessions = Vec::new();
		let mut all_sessions = Vec::new();
		let mut status_message = None;
		match (current_sessions_loader)(
			Arc::new(move |progress_value, _partial| {
				*progress_for_current.lock().unwrap() = Some(progress_value);
			}),
			cancel.clone(),
		)
		.await
		{
			Ok(sessions) => current_sessions = sessions,
			Err(error) => status_message = Some((true, format!("Failed to load sessions: {error}"))),
		}
		let progress_for_all = Arc::clone(&progress);
		match (all_sessions_loader)(
			Arc::new(move |progress_value, _partial| {
				*progress_for_all.lock().unwrap() = Some(progress_value);
			}),
			cancel,
		)
		.await
		{
			Ok(sessions) => all_sessions = sessions,
			Err(error) => {
				if status_message.is_none() {
					status_message = Some((true, format!("Failed to load sessions: {error}")));
				}
			}
		}
		let can_rename = options.rename_session.is_some();
		let show_rename_hint = options.show_rename_hint.unwrap_or(can_rename);
		let mut component = Self {
			keybindings,
			scope: SessionScope::Current,
			sort_mode: SortMode::Threaded,
			name_filter: NameFilter::All,
			current_sessions,
			all_sessions,
			filtered_sessions: Vec::new(),
			selected_index: 0,
			selection_touched: false,
			pending_selected_path: None,
			show_cwd: false,
			search_input: Input::default(),
			header: HeaderState {
				loading: false,
				progress: None,
				show_path: false,
				confirming_delete_path: None,
				status_message,
				show_rename_hint,
			},
			current_session_path_key: current_session_file_path.as_deref().map(session_path_key),
			on_select,
			on_cancel,
			on_exit,
			request_render,
			rename_session: options.rename_session,
			mode: SelectorMode::List,
			rename_input: Input::default(),
			rename_target_path: None,
			focused: false,
			max_visible: 10,
		};
		component.filter_sessions("");
		component
	}

	fn sessions_for_scope(&self) -> &[SessionInfo] {
		match self.scope {
			SessionScope::Current => &self.current_sessions,
			SessionScope::All => &self.all_sessions,
		}
	}

	fn filter_sessions(&mut self, query: &str) {
		let trimmed = query.trim();
		let source: Vec<SessionInfo> = self
			.sessions_for_scope()
			.iter()
			.filter(|session| self.name_filter == NameFilter::All || has_session_name(session))
			.cloned()
			.collect();
		if self.sort_mode == SortMode::Threaded && trimmed.is_empty() {
			self.filtered_sessions = flatten_tree(build_session_tree(source));
		} else {
			self.filtered_sessions = filter_and_sort_sessions(source, query, self.sort_mode, NameFilter::All)
				.into_iter()
				.map(|session| FlatSessionNode {
					session,
					depth: 0,
					is_last: true,
					ancestor_continues: Vec::new(),
				})
				.collect();
		}
		if !self.filtered_sessions.is_empty() {
			self.selected_index = self.selected_index.min(self.filtered_sessions.len() - 1);
		} else {
			self.selected_index = 0;
		}
	}

	pub fn get_selected_session_path(&self) -> Option<String> {
		self.filtered_sessions
			.get(self.selected_index)
			.map(|node| node.session.path.clone())
	}

	pub fn set_sort_mode(&mut self, sort_mode: SortMode) {
		self.sort_mode = sort_mode;
		let query = self.search_input.get_value().to_string();
		self.filter_sessions(&query);
	}

	pub fn set_name_filter(&mut self, name_filter: NameFilter) {
		self.name_filter = name_filter;
		let query = self.search_input.get_value().to_string();
		self.filter_sessions(&query);
	}

	pub fn set_sessions(&mut self, sessions: Vec<SessionInfo>, show_cwd: bool, partial: bool) {
		let selected_path = if self.selection_touched {
			self.pending_selected_path
				.clone()
				.or_else(|| self.get_selected_session_path())
		} else {
			None
		};
		match self.scope {
			SessionScope::Current => self.current_sessions = sessions,
			SessionScope::All => self.all_sessions = sessions,
		}
		self.show_cwd = show_cwd;
		let query = self.search_input.get_value().to_string();
		self.filter_sessions(&query);
		if !self.selection_touched {
			self.selected_index = 0;
		} else if let Some(selected_path) = selected_path {
			if let Some(index) = self
				.filtered_sessions
				.iter()
				.position(|node| node.session.path == selected_path)
			{
				self.selected_index = index;
				self.pending_selected_path = None;
			} else if partial {
				self.pending_selected_path = Some(selected_path);
			} else {
				self.pending_selected_path = None;
			}
		}
	}

	fn is_current_session_path(&self, path: &str) -> bool {
		self.current_session_path_key
			.as_deref()
			.is_some_and(|key| key == session_path_key(path))
	}

	fn build_tree_prefix(node: &FlatSessionNode) -> String {
		if node.depth == 0 {
			return String::new();
		}
		let parts: String = node
			.ancestor_continues
			.iter()
			.map(|continues| if *continues { "│  " } else { "   " })
			.collect();
		format!("{parts}{}", if node.is_last { "└─ " } else { "├─ " })
	}

	fn render_header(&self, width: usize) -> Vec<String> {
		let th = theme();
		let title = match self.scope {
			SessionScope::Current => "Resume Session (Current Folder)",
			SessionScope::All => "Resume Session (All)",
		};
		let left_text = th.bold(title);
		let sort_label = match self.sort_mode {
			SortMode::Threaded => "Threaded",
			SortMode::Recent => "Recent",
			SortMode::Relevance => "Fuzzy",
		};
		let sort_text = format!("{}{}", th.fg("muted", "Sort: "), th.fg("accent", sort_label));
		let name_label = match self.name_filter {
			NameFilter::All => "All",
			NameFilter::Named => "Named",
		};
		let name_text = format!("{}{}", th.fg("muted", "Name: "), th.fg("accent", name_label));
		let scope_text = if self.header.loading {
			let progress_text = self
				.header
				.progress
				.map(|p| format!("{}/{}", p.loaded, p.total))
				.unwrap_or_else(|| "...".to_string());
			format!(
				"{}{}",
				th.fg("muted", "○ Current Folder | "),
				th.fg("accent", &format!("Loading {progress_text}"))
			)
		} else {
			match self.scope {
				SessionScope::Current => {
					format!("{}{}", th.fg("accent", "◉ Current Folder"), th.fg("muted", " | ○ All"))
				}
				SessionScope::All => format!("{}{}", th.fg("muted", "○ Current Folder | "), th.fg("accent", "◉ All")),
			}
		};
		let right_text = truncate_to_width(&format!("{scope_text}  {name_text}  {sort_text}"), width, "", false);
		let available_left = width.saturating_sub(visible_width(&right_text) + 1);
		let left = truncate_to_width(&left_text, available_left, "", false);
		let spacing = width.saturating_sub(visible_width(&left) + visible_width(&right_text));
		let line = format!("{left}{}{right_text}", " ".repeat(spacing));
		let (hint1, hint2) = if self.header.confirming_delete_path.is_some() {
			(
				th.fg(
					"error",
					&truncate_to_width(
						&format!(
							"Delete session? {} · {}",
							key_hint("tui.select.confirm", "confirm"),
							key_hint("tui.select.cancel", "cancel")
						),
						width,
						"…",
						false,
					),
				),
				String::new(),
			)
		} else if let Some((is_error, message)) = &self.header.status_message {
			let color = if *is_error { "error" } else { "accent" };
			(
				th.fg(color, &truncate_to_width(message, width, "…", false)),
				String::new(),
			)
		} else {
			let path_state = if self.header.show_path { "(on)" } else { "(off)" };
			let sep = th.fg("muted", " · ");
			let hint1 = format!(
				"{}{}{}",
				key_hint("tui.input.tab", "scope"),
				sep,
				th.fg("muted", "re:<pattern> regex · \"phrase\" exact")
			);
			let mut hint2_parts = vec![
				key_hint("app.session.toggleSort", "sort"),
				key_hint("app.session.toggleNamedFilter", "named"),
				key_hint("app.session.delete", "delete"),
				key_hint("app.session.togglePath", &format!("path {path_state}")),
			];
			if self.header.show_rename_hint {
				hint2_parts.push(key_hint("app.session.rename", "rename"));
			}
			(
				truncate_to_width(&hint1, width, "…", false),
				truncate_to_width(&hint2_parts.join(&sep), width, "…", false),
			)
		};
		vec![line, hint1, hint2]
	}

	fn render_list(&mut self, width: usize) -> Vec<String> {
		let th = theme();
		let mut lines = self.search_input.render(width);
		lines.push(String::new());
		if self.filtered_sessions.is_empty() {
			let empty_message = if self.name_filter == NameFilter::Named {
				let toggle_key = key_text("app.session.toggleNamedFilter");
				if self.show_cwd {
					format!("  No named sessions found. Press {toggle_key} to show all.")
				} else {
					format!(
						"  No named sessions in current folder. Press {toggle_key} to show all, or {} to view all.",
						key_text("tui.input.tab")
					)
				}
			} else if self.show_cwd {
				"  No sessions found".to_string()
			} else {
				format!(
					"  No sessions in current folder. Press {} to view all.",
					key_text("tui.input.tab")
				)
			};
			lines.push(th.fg("muted", &truncate_to_width(&empty_message, width, "…", false)));
			return lines;
		}
		let start_index = self
			.selected_index
			.saturating_sub(self.max_visible / 2)
			.min(self.filtered_sessions.len().saturating_sub(self.max_visible));
		let end_index = (start_index + self.max_visible).min(self.filtered_sessions.len());
		for index in start_index..end_index {
			let node = self.filtered_sessions[index].clone();
			let session = &node.session;
			let is_selected = index == self.selected_index;
			let is_confirming_delete = self.header.confirming_delete_path.as_deref() == Some(session.path.as_str());
			let is_current = self.is_current_session_path(&session.path);
			let prefix = Self::build_tree_prefix(&node);
			let has_name = session.name.as_deref().is_some_and(|name| !name.is_empty());
			let display_text = session.name.as_deref().unwrap_or(&session.first_message);
			let normalized_message: String = display_text
				.chars()
				.map(|ch| {
					if (ch as u32) < 0x20 || ch as u32 == 0x7f {
						' '
					} else {
						ch
					}
				})
				.collect::<String>()
				.trim()
				.to_string();
			let age = format_session_date(session.modified_ms().unwrap_or(0));
			let mut right_part = format!("{} {age}", session.message_count);
			if self.show_cwd && !session.cwd.is_empty() {
				right_part = format!("{} {right_part}", shorten_home_path(&session.cwd, None));
			}
			if self.header.show_path {
				right_part = format!("{} {right_part}", shorten_home_path(&session.path, None));
			}
			let cursor = if is_selected {
				th.fg("accent", "› ")
			} else {
				"  ".to_string()
			};
			let prefix_width = visible_width(&prefix);
			let right_width = visible_width(&right_part) + 2;
			let available_for_msg = width.saturating_sub(2 + prefix_width + right_width).max(10);
			let truncated_msg = truncate_to_width(&normalized_message, available_for_msg, "…", false);
			let message_color = if is_confirming_delete {
				Some("error")
			} else if is_current {
				Some("accent")
			} else if has_name {
				Some("warning")
			} else {
				None
			};
			let mut styled_msg = message_color
				.map(|color| th.fg(color, &truncated_msg))
				.unwrap_or(truncated_msg);
			if is_selected {
				styled_msg = th.bold(&styled_msg);
			}
			let left_part = format!("{cursor}{}{styled_msg}", th.fg("dim", &prefix));
			let left_width = visible_width(&left_part);
			let spacing = width.saturating_sub(left_width + visible_width(&right_part)).max(1);
			let styled_right = th.fg(if is_confirming_delete { "error" } else { "dim" }, &right_part);
			let mut line = format!("{left_part}{}{styled_right}", " ".repeat(spacing));
			if is_selected {
				line = th.bg("selectedBg", &line);
			}
			lines.push(truncate_to_width(&line, width, "", false));
		}
		if start_index > 0 || end_index < self.filtered_sessions.len() {
			let scroll_text = format!("  ({}/{})", self.selected_index + 1, self.filtered_sessions.len());
			lines.push(th.fg("muted", &truncate_to_width(&scroll_text, width, "", false)));
		}
		lines
	}

	fn render_rename(&mut self, width: usize) -> Vec<String> {
		let th = theme();
		let mut lines = Vec::new();
		lines.extend(Text::with_padding(th.bold("Rename Session"), 1, 0).render(width));
		lines.push(String::new());
		lines.extend(self.rename_input.render(width));
		lines.push(String::new());
		lines.extend(
			Text::with_padding(
				th.fg(
					"muted",
					&format!(
						"{} to save · {} to cancel",
						key_text("tui.input.submit"),
						key_text("tui.select.cancel")
					),
				),
				1,
				0,
			)
			.render(width),
		);
		lines
	}

	fn base_layout(&mut self, width: usize, content: Vec<String>, show_header: bool) -> Vec<String> {
		let mut border = DynamicBorder::new(Some(Box::new(|text| theme().fg("accent", text))));
		let mut lines = vec![String::new()];
		lines.extend(border.render(width));
		lines.push(String::new());
		if show_header {
			lines.extend(self.render_header(width));
			lines.push(String::new());
		}
		lines.extend(content);
		lines.push(String::new());
		let mut bottom = DynamicBorder::new(Some(Box::new(|text| theme().fg("accent", text))));
		lines.extend(bottom.render(width));
		lines
	}

	fn enter_rename_mode(&mut self, session_path: &str, current_name: Option<String>) {
		self.mode = SelectorMode::Rename;
		self.rename_target_path = Some(session_path.to_string());
		self.rename_input.set_value(current_name.unwrap_or_default());
		self.rename_input.focused = self.focused;
		(self.request_render)();
	}

	fn exit_rename_mode(&mut self) {
		self.mode = SelectorMode::List;
		self.rename_target_path = None;
		(self.request_render)();
	}

	fn confirm_rename(&mut self) {
		let next = self.rename_input.get_value().trim().to_string();
		if next.is_empty() {
			return;
		}
		let target = self.rename_target_path.clone();
		if let (Some(target), Some(rename_session)) = (target, self.rename_session.as_ref()) {
			if let Err(error) = rename_session(target.clone(), Some(next.clone())) {
				self.header.status_message = Some((true, format!("Failed to rename: {error}")));
			} else {
				for session in self.current_sessions.iter_mut().chain(self.all_sessions.iter_mut()) {
					if session.path == target {
						session.name = Some(next.clone());
					}
				}
				let query = self.search_input.get_value().to_string();
				self.filter_sessions(&query);
			}
		}
		self.exit_rename_mode();
	}

	fn confirm_delete(&mut self) {
		let Some(path) = self.header.confirming_delete_path.take() else {
			return;
		};
		match delete_session_file(&path) {
			Ok(method) => {
				self.current_sessions.retain(|session| session.path != path);
				self.all_sessions.retain(|session| session.path != path);
				let query = self.search_input.get_value().to_string();
				self.filter_sessions(&query);
				let message = if method == "trash" {
					"Session moved to trash"
				} else {
					"Session deleted"
				};
				self.header.status_message = Some((false, message.to_string()));
			}
			Err(error) => {
				self.header.status_message = Some((true, format!("Failed to delete: {error}")));
			}
		}
		(self.request_render)();
	}

	fn handle_list_input(&mut self, key_data: &str) {
		let kb = self.keybindings.clone();
		if self.header.confirming_delete_path.is_some() {
			if kb.matches(key_data, "tui.select.confirm") {
				self.confirm_delete();
			} else if kb.matches(key_data, "tui.select.cancel") {
				self.header.confirming_delete_path = None;
				(self.request_render)();
			}
			return;
		}
		if kb.matches(key_data, "tui.input.tab") {
			self.scope = match self.scope {
				SessionScope::Current => SessionScope::All,
				SessionScope::All => SessionScope::Current,
			};
			self.show_cwd = self.scope == SessionScope::All;
			let query = self.search_input.get_value().to_string();
			self.filter_sessions(&query);
			self.selected_index = 0;
			(self.request_render)();
			return;
		}
		if kb.matches(key_data, "app.session.toggleSort") {
			self.sort_mode = match self.sort_mode {
				SortMode::Threaded => SortMode::Recent,
				SortMode::Recent => SortMode::Relevance,
				SortMode::Relevance => SortMode::Threaded,
			};
			let query = self.search_input.get_value().to_string();
			self.filter_sessions(&query);
			(self.request_render)();
			return;
		}
		if kb.matches(key_data, "app.session.toggleNamedFilter") {
			self.name_filter = match self.name_filter {
				NameFilter::All => NameFilter::Named,
				NameFilter::Named => NameFilter::All,
			};
			let query = self.search_input.get_value().to_string();
			self.filter_sessions(&query);
			(self.request_render)();
			return;
		}
		if kb.matches(key_data, "app.session.togglePath") {
			self.header.show_path = !self.header.show_path;
			(self.request_render)();
			return;
		}
		if kb.matches(key_data, "app.session.delete") {
			if let Some(path) = self.get_selected_session_path() {
				if self.is_current_session_path(&path) {
					self.header.status_message = Some((true, "Cannot delete the currently active session".to_string()));
				} else {
					self.header.confirming_delete_path = Some(path);
				}
			}
			(self.request_render)();
			return;
		}
		if kb.matches(key_data, "app.session.rename") {
			if self.rename_session.is_some()
				&& let Some(node) = self.filtered_sessions.get(self.selected_index)
			{
				let path = node.session.path.clone();
				let name = node.session.name.clone();
				self.enter_rename_mode(&path, name);
			}
			return;
		}
		if kb.matches(key_data, "app.session.deleteNoninvasive") {
			if !self.search_input.get_value().is_empty() {
				self.handle_search_input(key_data);
				return;
			}
			if let Some(path) = self.get_selected_session_path()
				&& !self.is_current_session_path(&path)
			{
				self.header.confirming_delete_path = Some(path);
			}
			(self.request_render)();
			return;
		}
		self.selection_touched = true;
		self.pending_selected_path = None;
		if kb.matches(key_data, "tui.select.up") {
			self.selected_index = self.selected_index.saturating_sub(1);
		} else if kb.matches(key_data, "tui.select.down") {
			if !self.filtered_sessions.is_empty() {
				self.selected_index = (self.selected_index + 1).min(self.filtered_sessions.len() - 1);
			}
		} else if kb.matches(key_data, "tui.select.pageUp") {
			self.selected_index = self.selected_index.saturating_sub(self.max_visible);
		} else if kb.matches(key_data, "tui.select.pageDown") {
			if !self.filtered_sessions.is_empty() {
				self.selected_index = (self.selected_index + self.max_visible).min(self.filtered_sessions.len() - 1);
			}
		} else if kb.matches(key_data, "tui.select.confirm") {
			if let Some(path) = self.get_selected_session_path() {
				(self.on_select)(path);
			}
		} else if kb.matches(key_data, "tui.select.cancel") {
			(self.on_cancel)();
		} else {
			self.handle_search_input(key_data);
		}
	}

	fn handle_search_input(&mut self, key_data: &str) {
		let previous_query = self.search_input.get_value().to_string();
		self.search_input.handle_input(key_data);
		let query = self.search_input.get_value().to_string();
		if query == previous_query {
			return;
		}
		self.filter_sessions(&query);
		if query.trim().is_empty() {
			return;
		}
		self.selected_index = 0;
		self.selection_touched = false;
		self.pending_selected_path = None;
	}
}

impl Component for SessionSelectorComponent {
	fn render(&mut self, width: usize) -> Vec<String> {
		match self.mode {
			SelectorMode::List => {
				let list_lines = self.render_list(width);
				self.base_layout(width, list_lines, true)
			}
			SelectorMode::Rename => {
				let rename_lines = self.render_rename(width);
				self.base_layout(width, rename_lines, false)
			}
		}
	}

	fn handle_input(&mut self, key_data: &str) {
		if self.mode == SelectorMode::Rename {
			let kb = get_keybindings();
			if kb.matches(key_data, "tui.select.cancel") {
				self.exit_rename_mode();
				return;
			}
			if kb.matches(key_data, "tui.input.submit") || kb.matches(key_data, "tui.select.confirm") {
				self.confirm_rename();
				return;
			}
			self.rename_input.handle_input(key_data);
			return;
		}
		self.handle_list_input(key_data);
	}

	fn invalidate(&mut self) {
		self.search_input.invalidate();
		self.rename_input.invalidate();
	}

	fn is_focusable(&self) -> bool {
		true
	}

	fn set_focused(&mut self, focused: bool) {
		self.focused = focused;
		self.search_input.focused = focused;
		self.rename_input.focused = focused && self.mode == SelectorMode::Rename;
	}

	fn focused(&self) -> bool {
		self.focused
	}

	fn captures_viewport_input(&self) -> bool {
		self.mode != SelectorMode::Rename
	}

	fn handle_mouse(&mut self, _event: &TuiMouseEvent) -> Option<TuiMouseEventResult> {
		None
	}
}

impl SessionSelectorComponent {
	pub fn captures_viewport_input(&self) -> bool {
		self.mode != SelectorMode::Rename
	}

	pub fn focused(&self) -> bool {
		self.focused
	}

	pub fn set_focused(&mut self, focused: bool) {
		self.focused = focused;
		self.search_input.focused = focused;
		self.rename_input.focused = focused && self.mode == SelectorMode::Rename;
	}

	pub fn get_session_list(&mut self) -> SessionListRef<'_> {
		SessionListRef { component: self }
	}
}

/// View onto the selector's list child matching `getSessionList()` in the reference.
pub struct SessionListRef<'a> {
	component: &'a mut SessionSelectorComponent,
}

impl SessionListRef<'_> {
	pub fn get_selected_session_path(&self) -> Option<String> {
		self.component.get_selected_session_path()
	}

	pub fn set_sort_mode(&mut self, sort_mode: SortMode) {
		self.component.set_sort_mode(sort_mode);
	}

	pub fn set_name_filter(&mut self, name_filter: NameFilter) {
		self.component.set_name_filter(name_filter);
	}

	pub fn set_sessions(&mut self, sessions: Vec<SessionInfo>, show_cwd: bool, partial: bool) {
		self.component.set_sessions(sessions, show_cwd, partial);
	}
}
