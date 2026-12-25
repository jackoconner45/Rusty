//! Port of `packages/tui/src/autocomplete.ts`.
//!
//! Provides the autocomplete types and a provider that completes slash commands and `@`/path file
//! references. File searches shell out to `fd` like the reference; Rust's synchronous callback
//! surface runs the same `fd` invocation and processing in place.

use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use crate::fuzzy::fuzzy_filter;

fn char_len(text: &str) -> usize {
	text.chars().count()
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AutocompleteItem {
	pub value: String,
	pub label: String,
	pub description: Option<String>,
	pub trigger: Option<String>,
}

impl AutocompleteItem {
	pub fn new(value: impl Into<String>, label: impl Into<String>) -> Self {
		Self {
			value: value.into(),
			label: label.into(),
			description: None,
			trigger: None,
		}
	}
}

/// Callback receiving async argument completion items.
pub type ArgumentCompletionCallback = Box<dyn FnOnce(Option<Vec<AutocompleteItem>>)>;
/// Deferred delivery of async argument completion items.
pub type PendingArgumentCompletion = Box<dyn FnOnce(ArgumentCompletionCallback)>;

/// Result of a command's argument completer. `Pending` models an async completion delivered later; `Invalid`
/// models a malformed provider result, which the combined provider ignores.
pub enum ArgumentCompletionsResult {
	Ready(Option<Vec<AutocompleteItem>>),
	Pending(PendingArgumentCompletion),
	Invalid,
}

pub type ArgumentCompletions = Box<dyn Fn(&str) -> ArgumentCompletionsResult>;

pub struct SlashCommand {
	pub name: String,
	pub description: Option<String>,
	pub argument_hint: Option<String>,
	pub get_argument_completions: Option<ArgumentCompletions>,
}

impl SlashCommand {
	pub fn new(name: impl Into<String>) -> Self {
		Self {
			name: name.into(),
			description: None,
			argument_hint: None,
			get_argument_completions: None,
		}
	}
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AutocompleteSuggestions {
	pub items: Vec<AutocompleteItem>,
	pub prefix: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AppliedCompletion {
	pub lines: Vec<String>,
	pub cursor_line: usize,
	pub cursor_col: usize,
}

/// Provider interface. Synchronous in this port.
pub trait AutocompleteProvider {
	fn trigger_characters(&self) -> Vec<String> {
		Vec::new()
	}

	fn get_suggestions(
		&self,
		lines: &[String],
		cursor_line: usize,
		cursor_col: usize,
		force: bool,
	) -> Option<AutocompleteSuggestions>;

	fn apply_completion(
		&self,
		lines: &[String],
		cursor_line: usize,
		cursor_col: usize,
		item: &AutocompleteItem,
		prefix: &str,
	) -> AppliedCompletion;

	fn should_trigger_file_completion(&self, _lines: &[String], _cursor_line: usize, _cursor_col: usize) -> bool {
		true
	}

	/// Start a suggestion request. Synchronous providers can keep the default; asynchronous ones
	/// deliver later through the callback. The editor validates the request id before applying.
	fn request_suggestions(
		&self,
		lines: &[String],
		cursor_line: usize,
		cursor_col: usize,
		force: bool,
		_request_id: u64,
		deliver: Box<dyn FnOnce(Option<AutocompleteSuggestions>)>,
	) {
		deliver(self.get_suggestions(lines, cursor_line, cursor_col, force));
	}

	/// Abort an in-flight request (if the provider supports cancellation).
	fn cancel_request(&self, _request_id: u64) {}
}

pub enum CommandEntry {
	Slash(SlashCommand),
	Item(AutocompleteItem),
}

const PATH_DELIMITERS: &[char] = &[' ', '\t', '"', '\'', '='];

fn wrapper_closer(ch: char) -> Option<char> {
	match ch {
		'(' => Some(')'),
		'[' => Some(']'),
		'{' => Some('}'),
		'<' => Some('>'),
		'`' => Some('`'),
		_ => None,
	}
}

fn is_separator(ch: char) -> bool {
	ch.is_whitespace() || crate::utils::is_cjk_punctuation(ch)
}

pub fn to_display_path(value: &str) -> String {
	value.replace('\\', "/")
}

fn escape_regex(value: &str) -> String {
	let mut out = String::with_capacity(value.len());
	for ch in value.chars() {
		if ".*+?^${}()|[]\\".contains(ch) {
			out.push('\\');
		}
		out.push(ch);
	}
	out
}

/// Build the `fd` path pattern the reference uses for file completion.
pub fn build_fd_path_query(query: &str) -> String {
	let normalized = to_display_path(query);
	if !normalized.contains('/') {
		return escape_regex(&normalized);
	}
	let has_trailing_separator = normalized.ends_with('/');
	let trimmed = normalized.trim_matches('/');
	if trimmed.is_empty() {
		return normalized;
	}
	let segments: Vec<String> = trimmed.split('/').filter(|s| !s.is_empty()).map(escape_regex).collect();
	let mut pattern = segments.join("[\\\\/]");
	if has_trailing_separator {
		pattern.push_str("[\\\\/]");
	}
	pattern
}

/// Byte offset just past the last path delimiter or autocomplete separator, if any.
fn find_last_delimiter_end(text: &str) -> Option<usize> {
	let mut last = None;
	for (index, ch) in text.char_indices() {
		if PATH_DELIMITERS.contains(&ch) || is_separator(ch) {
			last = Some(index + ch.len_utf8());
		}
	}
	last
}

/// Strip opening wrappers before a path, keeping one whose closer appears later in the token.
fn strip_leading_wrappers(token: &str) -> String {
	let mut chars: Vec<char> = token.chars().collect();
	while !chars.is_empty() {
		match wrapper_closer(chars[0]) {
			Some(closer) if !chars[1..].contains(&closer) => {
				chars.remove(0);
			}
			_ => break,
		}
	}
	chars.into_iter().collect()
}

fn find_unclosed_quote_start(text: &str) -> Option<usize> {
	let mut in_quotes = false;
	let mut quote_start = None;
	for (index, ch) in text.char_indices() {
		if ch == '"' {
			in_quotes = !in_quotes;
			if in_quotes {
				quote_start = Some(index);
			}
		}
	}
	if in_quotes { quote_start } else { None }
}

fn is_token_start(text: &str, index: usize) -> bool {
	let mut start = index;
	while start > 0 {
		let prev = text[..start].chars().next_back().unwrap();
		if wrapper_closer(prev).is_some() {
			start -= prev.len_utf8();
		} else {
			break;
		}
	}
	if start == 0 {
		return true;
	}
	let prev = text[..start].chars().next_back().unwrap();
	PATH_DELIMITERS.contains(&prev) || is_separator(prev)
}

fn extract_quoted_prefix(text: &str) -> Option<String> {
	let quote_start = find_unclosed_quote_start(text)?;
	if quote_start > 0 && text.as_bytes().get(quote_start - 1) == Some(&b'@') {
		if !is_token_start(text, quote_start - 1) {
			return None;
		}
		return Some(text[quote_start - 1..].to_string());
	}
	if !is_token_start(text, quote_start) {
		return None;
	}
	Some(text[quote_start..].to_string())
}

/// Split a path prefix into raw text and its `@`/quoted markers.
pub fn parse_path_prefix(prefix: &str) -> (String, bool, bool) {
	if let Some(rest) = prefix.strip_prefix("@\"") {
		(rest.to_string(), true, true)
	} else if let Some(rest) = prefix.strip_prefix('"') {
		(rest.to_string(), false, true)
	} else if let Some(rest) = prefix.strip_prefix('@') {
		(rest.to_string(), true, false)
	} else {
		(prefix.to_string(), false, false)
	}
}

fn current_token(text: &str) -> String {
	let token = match find_last_delimiter_end(text) {
		Some(pos) => &text[pos..],
		None => text,
	};
	strip_leading_wrappers(token)
}

fn extract_at_prefix(text: &str) -> Option<String> {
	if let Some(quoted) = extract_quoted_prefix(text)
		&& quoted.starts_with("@\"")
	{
		return Some(quoted);
	}
	let token = current_token(text);
	if token.starts_with('@') { Some(token) } else { None }
}

fn extract_path_prefix(text: &str, force_extract: bool) -> Option<String> {
	if let Some(quoted) = extract_quoted_prefix(text) {
		return Some(quoted);
	}
	let path_prefix = current_token(text);
	if force_extract {
		return Some(path_prefix);
	}
	if path_prefix.contains('/') || path_prefix.starts_with('.') || path_prefix.starts_with("~/") {
		return Some(path_prefix);
	}
	if path_prefix.is_empty() && !text.is_empty() && text.chars().next_back().map(is_separator).unwrap_or(false) {
		return Some(path_prefix);
	}
	None
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct FdEntry {
	path: String,
	is_directory: bool,
}

fn home_dir() -> String {
	std::env::var("HOME")
		.or_else(|_| std::env::var("USERPROFILE"))
		.unwrap_or_default()
}

fn expand_home_path(path: &str) -> String {
	if let Some(rest) = path.strip_prefix("~/") {
		let home = home_dir();
		let mut expanded = if rest.is_empty() {
			home.trim_end_matches('/').to_string()
		} else {
			format!("{}/{}", home.trim_end_matches('/'), rest)
		};
		if path.ends_with('/') && !expanded.ends_with('/') {
			expanded.push('/');
		}
		return expanded;
	}
	if path == "~" {
		return home_dir();
	}
	path.to_string()
}

fn node_dirname(path: &str) -> String {
	let trimmed = path.trim_end_matches('/');
	if trimmed.is_empty() {
		return "/".to_string();
	}
	match trimmed.rfind('/') {
		None => ".".to_string(),
		Some(0) => "/".to_string(),
		Some(index) => trimmed[..index].to_string(),
	}
}

fn node_basename(path: &str) -> String {
	let trimmed = path.trim_end_matches('/');
	if trimmed.is_empty() {
		return String::new();
	}
	match trimmed.rfind('/') {
		Some(index) => trimmed[index + 1..].to_string(),
		None => trimmed.to_string(),
	}
}

fn node_join(a: &str, b: &str) -> String {
	let mut absolute = false;
	let mut segments: Vec<&str> = Vec::new();
	for part in [a, b] {
		if part.starts_with('/') {
			absolute = true;
		}
		for segment in part.split('/') {
			match segment {
				"" | "." => {}
				".." => {
					if segments.last().is_some_and(|last| *last != "..") {
						segments.pop();
					} else if !absolute {
						segments.push("..");
					}
				}
				other => segments.push(other),
			}
		}
	}
	let joined = segments.join("/");
	if absolute { format!("/{joined}") } else { joined }
}

fn walk_directory_with_fd(
	base_dir: &str,
	fd_path: &str,
	query: &str,
	max_results: usize,
	max_depth: Option<usize>,
) -> Vec<FdEntry> {
	let mut args: Vec<String> = vec![
		String::from("--base-directory"),
		base_dir.to_string(),
		String::from("--max-results"),
		max_results.to_string(),
		String::from("--type"),
		String::from("f"),
		String::from("--type"),
		String::from("d"),
		String::from("--follow"),
		String::from("--hidden"),
		String::from("--exclude"),
		String::from(".git"),
		String::from("--exclude"),
		String::from(".git/*"),
		String::from("--exclude"),
		String::from(".git/**"),
	];
	if let Some(max_depth) = max_depth {
		args.push(String::from("--max-depth"));
		args.push(max_depth.to_string());
	}
	if to_display_path(query).contains('/') {
		args.push(String::from("--full-path"));
	}
	if !query.is_empty() {
		args.push(String::from("--"));
		args.push(build_fd_path_query(query));
	}
	let output = match Command::new(fd_path)
		.args(&args)
		.stdin(Stdio::null())
		.stdout(Stdio::piped())
		.stderr(Stdio::piped())
		.output()
	{
		Ok(output) if output.status.success() => output,
		_ => return Vec::new(),
	};
	let stdout = String::from_utf8_lossy(&output.stdout);
	let trimmed = stdout.trim();
	if trimmed.is_empty() {
		return Vec::new();
	}
	let mut results = Vec::new();
	for line in trimmed.split('\n').filter(|line| !line.is_empty()) {
		let display_line = to_display_path(line);
		let display_line = display_line.strip_prefix("./").unwrap_or(&display_line).to_string();
		let is_directory = display_line.ends_with('/');
		let normalized_path = display_line.strip_suffix('/').unwrap_or(&display_line);
		if normalized_path == ".git" || normalized_path.starts_with(".git/") || normalized_path.contains("/.git/") {
			continue;
		}
		results.push(FdEntry {
			path: display_line,
			is_directory,
		});
	}
	results
}

fn score_entry(file_path: &str, query: &str, is_directory: bool) -> i64 {
	let file_name = node_basename(file_path).to_lowercase();
	let lower_query = query.to_lowercase();
	let lower_path = file_path.to_lowercase();
	let mut score = if file_name == lower_query {
		100
	} else if file_name.starts_with(&lower_query) {
		80
	} else if file_name.contains(&lower_query) {
		50
	} else if lower_path.contains(&lower_query) {
		30
	} else {
		0
	};
	if is_directory && score > 0 {
		score += 10;
	}
	score
}

/// Quote and prefix a completion value like the reference `buildCompletionValue`.
fn build_completion_value(path: &str, is_at_prefix: bool, is_quoted_prefix: bool) -> String {
	let prefix = if is_at_prefix { "@" } else { "" };
	let text = if is_at_prefix && path.starts_with('!') {
		format!("./{}", path)
	} else {
		path.to_string()
	};
	let has_separator = text.chars().any(is_separator);
	let single_segment_absolute = text.starts_with('/') && text.len() > 1 && !text[1..].contains('/');
	let needs_quotes = is_quoted_prefix || has_separator || (is_at_prefix && single_segment_absolute);
	if !needs_quotes {
		format!("{}{}", prefix, text)
	} else {
		format!("{}\"{}\"", prefix, text)
	}
}

enum SuggestionsOutcome {
	Ready(Option<AutocompleteSuggestions>),
	Pending {
		prefix: String,
		pending: PendingArgumentCompletion,
	},
}

/// Combined provider for slash commands and file paths.
pub struct CombinedAutocompleteProvider {
	commands: Vec<CommandEntry>,
	base_path: PathBuf,
	fd_path: Option<String>,
}

#[derive(Debug, Clone)]
struct ScopedFuzzyQuery {
	base_dir: String,
	query: String,
	display_base: String,
}

impl CombinedAutocompleteProvider {
	pub fn new(commands: Vec<CommandEntry>, base_path: impl Into<PathBuf>) -> Self {
		Self {
			commands,
			base_path: base_path.into(),
			fd_path: None,
		}
	}

	pub fn new_with_fd_path(
		commands: Vec<CommandEntry>,
		base_path: impl Into<PathBuf>,
		fd_path: Option<String>,
	) -> Self {
		Self {
			commands,
			base_path: base_path.into(),
			fd_path,
		}
	}

	fn resolve_scoped_fuzzy_query(&self, raw_query: &str) -> Option<ScopedFuzzyQuery> {
		let normalized_query = to_display_path(raw_query);
		let slash_index = normalized_query.rfind('/')?;
		let display_base = normalized_query[..=slash_index].to_string();
		let query = normalized_query[slash_index + 1..].to_string();
		let base_dir = if display_base.starts_with("~/") {
			expand_home_path(&display_base)
		} else if display_base.starts_with('/') {
			display_base.clone()
		} else {
			node_join(&self.base_path.to_string_lossy(), &display_base)
		};
		if !Path::new(&base_dir)
			.metadata()
			.map(|metadata| metadata.is_dir())
			.unwrap_or(false)
		{
			return None;
		}
		Some(ScopedFuzzyQuery {
			base_dir,
			query,
			display_base,
		})
	}

	fn scoped_path_for_display(display_base: &str, relative_path: &str) -> String {
		let normalized = to_display_path(relative_path);
		if display_base == "/" {
			format!("/{normalized}")
		} else {
			format!("{}{}", to_display_path(display_base), normalized)
		}
	}

	fn get_base_dir_suggestions(&self, base_dir: &str, query: &str) -> Vec<FdEntry> {
		let Some(fd_path) = &self.fd_path else {
			return Vec::new();
		};
		walk_directory_with_fd(base_dir, fd_path, query, 100, Some(1))
	}

	fn get_fuzzy_file_suggestions(&self, query: &str, is_quoted_prefix: bool) -> Vec<AutocompleteItem> {
		let Some(fd_path) = &self.fd_path else {
			return Vec::new();
		};
		let scoped = self.resolve_scoped_fuzzy_query(query);
		let fd_base_dir = scoped
			.as_ref()
			.map(|scoped| scoped.base_dir.clone())
			.unwrap_or_else(|| self.base_path.to_string_lossy().into_owned());
		let fd_query = scoped
			.as_ref()
			.map(|scoped| scoped.query.clone())
			.unwrap_or_else(|| query.to_string());
		let base_entries = self.get_base_dir_suggestions(&fd_base_dir, &fd_query);
		let recursive_entries = walk_directory_with_fd(&fd_base_dir, fd_path, &fd_query, 100, None);
		let mut seen_paths: HashSet<String> = base_entries.iter().map(|entry| entry.path.clone()).collect();
		let mut entries = base_entries;
		for entry in recursive_entries {
			if seen_paths.insert(entry.path.clone()) {
				entries.push(entry);
			}
		}
		let mut scored: Vec<(FdEntry, i64)> = entries
			.into_iter()
			.filter_map(|entry| {
				let score = if fd_query.is_empty() {
					1
				} else {
					score_entry(&entry.path, &fd_query, entry.is_directory)
				};
				(score > 0).then_some((entry, score))
			})
			.collect();
		scored.sort_by(|a, b| {
			b.1.cmp(&a.1)
				.then_with(|| {
					let a_depth = to_display_path(&a.0.path)
						.split('/')
						.filter(|segment| !segment.is_empty())
						.count();
					let b_depth = to_display_path(&b.0.path)
						.split('/')
						.filter(|segment| !segment.is_empty())
						.count();
					a_depth.cmp(&b_depth)
				})
				.then_with(|| a.0.path.chars().count().cmp(&b.0.path.chars().count()))
				.then_with(|| a.0.path.cmp(&b.0.path))
		});
		scored.truncate(20);
		scored
			.into_iter()
			.map(|(entry, _)| {
				let path_without_slash = if entry.is_directory {
					entry.path.strip_suffix('/').unwrap_or(&entry.path)
				} else {
					&entry.path
				};
				let display_path = match &scoped {
					Some(scoped) => Self::scoped_path_for_display(&scoped.display_base, path_without_slash),
					None => path_without_slash.to_string(),
				};
				let entry_name = node_basename(path_without_slash);
				let completion_path = if entry.is_directory {
					format!("{display_path}/")
				} else {
					display_path.clone()
				};
				let value = build_completion_value(&completion_path, true, is_quoted_prefix);
				AutocompleteItem {
					value,
					label: if entry.is_directory {
						format!("{entry_name}/")
					} else {
						entry_name
					},
					description: Some(display_path),
					trigger: Some("@".to_string()),
				}
			})
			.collect()
	}

	fn get_file_suggestions(&self, prefix: &str) -> Vec<AutocompleteItem> {
		let (raw_prefix, is_at_prefix, is_quoted_prefix) = parse_path_prefix(prefix);
		let mut expanded_prefix = raw_prefix.clone();
		if expanded_prefix.starts_with('~') {
			expanded_prefix = expand_home_path(&expanded_prefix);
		}
		let is_root_prefix = raw_prefix.is_empty()
			|| raw_prefix == "./"
			|| raw_prefix == "../"
			|| raw_prefix == "~"
			|| raw_prefix == "~/"
			|| raw_prefix == "/"
			|| (is_at_prefix && raw_prefix.is_empty());
		let base_dir = self.base_path.to_string_lossy().into_owned();
		let (search_dir, search_prefix) = if is_root_prefix || raw_prefix.ends_with('/') {
			let dir = if raw_prefix.starts_with('~') || expanded_prefix.starts_with('/') {
				expanded_prefix.clone()
			} else {
				node_join(&base_dir, &expanded_prefix)
			};
			(dir, String::new())
		} else {
			let dir = node_dirname(&expanded_prefix);
			let file = node_basename(&expanded_prefix);
			let search_dir = if raw_prefix.starts_with('~') || expanded_prefix.starts_with('/') {
				dir
			} else {
				node_join(&base_dir, &dir)
			};
			(search_dir, file)
		};
		let Ok(read) = std::fs::read_dir(&search_dir) else {
			return Vec::new();
		};
		let lower_prefix = search_prefix.to_lowercase();
		let mut suggestions = Vec::new();
		for entry in read.flatten() {
			let name = entry.file_name().to_string_lossy().to_string();
			if !name.to_lowercase().starts_with(&lower_prefix) {
				continue;
			}
			let file_type = entry.file_type().ok();
			let mut is_directory = file_type.map(|kind| kind.is_dir()).unwrap_or(false);
			if !is_directory && file_type.is_some_and(|kind| kind.is_symlink()) {
				is_directory = std::fs::metadata(Path::new(&search_dir).join(&name))
					.map(|metadata| metadata.is_dir())
					.unwrap_or(false);
			}
			let display_prefix = raw_prefix.as_str();
			let relative_path = if display_prefix.ends_with('/') {
				format!("{display_prefix}{name}")
			} else if display_prefix.contains('/') || display_prefix.contains('\\') {
				if let Some(home_relative_dir) = display_prefix.strip_prefix("~/") {
					let dir = node_dirname(home_relative_dir);
					if dir == "." {
						format!("~/{name}")
					} else {
						format!("~/{}", node_join(&dir, &name))
					}
				} else if display_prefix.starts_with('/') {
					let dir = node_dirname(display_prefix);
					if dir == "/" {
						format!("/{name}")
					} else {
						format!("{dir}/{name}")
					}
				} else {
					let mut joined = node_join(&node_dirname(display_prefix), &name);
					if display_prefix.starts_with("./") && !joined.starts_with("./") {
						joined = format!("./{joined}");
					}
					joined
				}
			} else if display_prefix.starts_with('~') {
				format!("~/{name}")
			} else {
				name.clone()
			};
			let relative_path = to_display_path(&relative_path);
			let path_value = if is_directory {
				format!("{relative_path}/")
			} else {
				relative_path
			};
			let value = build_completion_value(&path_value, is_at_prefix, is_quoted_prefix);
			suggestions.push(AutocompleteItem {
				value,
				label: if is_directory { format!("{name}/") } else { name },
				description: None,
				trigger: if is_at_prefix { Some("@".to_string()) } else { None },
			});
		}
		suggestions.sort_by(|a, b| {
			let a_dir = a.label.ends_with('/');
			let b_dir = b.label.ends_with('/');
			if a_dir && !b_dir {
				return std::cmp::Ordering::Less;
			}
			if !a_dir && b_dir {
				return std::cmp::Ordering::Greater;
			}
			a.label
				.to_lowercase()
				.cmp(&b.label.to_lowercase())
				.then_with(|| a.label.cmp(&b.label))
		});
		suggestions
	}

	fn command_items(&self) -> Vec<(String, AutocompleteItem)> {
		self.commands
			.iter()
			.map(|entry| match entry {
				CommandEntry::Slash(command) => {
					let hint = command.argument_hint.clone();
					let desc = command.description.clone().unwrap_or_default();
					let full_desc = match hint {
						Some(hint) => {
							if desc.is_empty() {
								hint
							} else {
								format!("{} — {}", hint, desc)
							}
						}
						None => desc,
					};
					(
						command.name.clone(),
						AutocompleteItem {
							value: command.name.clone(),
							label: command.name.clone(),
							description: if full_desc.is_empty() { None } else { Some(full_desc) },
							trigger: None,
						},
					)
				}
				CommandEntry::Item(item) => (item.value.clone(), item.clone()),
			})
			.collect()
	}
}

impl CombinedAutocompleteProvider {
	fn suggestions_outcome(
		&self,
		lines: &[String],
		cursor_line: usize,
		cursor_col: usize,
		force: bool,
	) -> SuggestionsOutcome {
		let current_line = lines.get(cursor_line).map(|s| s.as_str()).unwrap_or("");
		let text_before = current_line.chars().take(cursor_col).collect::<String>();

		if let Some(at_prefix) = extract_at_prefix(&text_before) {
			let (raw_prefix, _is_at, is_quoted) = parse_path_prefix(&at_prefix);
			let items = self.get_fuzzy_file_suggestions(&raw_prefix, is_quoted);
			if items.is_empty() {
				return SuggestionsOutcome::Ready(None);
			}
			return SuggestionsOutcome::Ready(Some(AutocompleteSuggestions {
				items,
				prefix: at_prefix,
			}));
		}

		let command_text = text_before.trim_start().to_string();
		if !force && command_text.starts_with('/') {
			if let Some(space) = command_text.find(' ') {
				let command_name = &command_text[1..space];
				let argument_text = &command_text[space + 1..];
				for entry in &self.commands {
					if let CommandEntry::Slash(command) = entry
						&& command.name == command_name
						&& let Some(get) = &command.get_argument_completions
					{
						return match get(argument_text) {
							ArgumentCompletionsResult::Ready(items) => SuggestionsOutcome::Ready(match items {
								Some(items) if !items.is_empty() => Some(AutocompleteSuggestions {
									items,
									prefix: argument_text.to_string(),
								}),
								_ => None,
							}),
							ArgumentCompletionsResult::Pending(pending) => SuggestionsOutcome::Pending {
								prefix: argument_text.to_string(),
								pending,
							},
							ArgumentCompletionsResult::Invalid => SuggestionsOutcome::Ready(None),
						};
					}
				}
				return SuggestionsOutcome::Ready(None);
			}
			let prefix = &command_text[1..];
			let command_items = self.command_items();
			let bare_matches: Vec<(String, AutocompleteItem)> = fuzzy_filter(
				&command_items,
				prefix,
				|(name, _)| {
					name.strip_prefix("skill:")
						.map(str::to_string)
						.unwrap_or_else(|| name.clone())
				},
				None::<fn(&(String, AutocompleteItem)) -> f64>,
			);
			let bare_names: HashSet<&str> = bare_matches.iter().map(|(name, _)| name.as_str()).collect();
			let remaining_skills: Vec<(String, AutocompleteItem)> = command_items
				.iter()
				.filter(|(name, _)| name.starts_with("skill:") && !bare_names.contains(name.as_str()))
				.cloned()
				.collect();
			let full_matches: Vec<(String, AutocompleteItem)> = fuzzy_filter(
				&remaining_skills,
				prefix,
				|(name, _)| name.clone(),
				None::<fn(&(String, AutocompleteItem)) -> f64>,
			);
			let items: Vec<AutocompleteItem> = bare_matches
				.into_iter()
				.chain(full_matches)
				.map(|(_, item)| item)
				.collect();
			if items.is_empty() {
				return SuggestionsOutcome::Ready(None);
			}
			return SuggestionsOutcome::Ready(Some(AutocompleteSuggestions {
				items,
				prefix: command_text,
			}));
		}

		if let Some(path_prefix) = extract_path_prefix(&text_before, force) {
			let items = self.get_file_suggestions(&path_prefix);
			if items.is_empty() {
				return SuggestionsOutcome::Ready(None);
			}
			return SuggestionsOutcome::Ready(Some(AutocompleteSuggestions {
				items,
				prefix: path_prefix,
			}));
		}
		SuggestionsOutcome::Ready(None)
	}
}

impl AutocompleteProvider for CombinedAutocompleteProvider {
	fn trigger_characters(&self) -> Vec<String> {
		vec!["@".to_string(), "#".to_string()]
	}

	fn get_suggestions(
		&self,
		lines: &[String],
		cursor_line: usize,
		cursor_col: usize,
		force: bool,
	) -> Option<AutocompleteSuggestions> {
		match self.suggestions_outcome(lines, cursor_line, cursor_col, force) {
			SuggestionsOutcome::Ready(suggestions) => suggestions,
			SuggestionsOutcome::Pending { .. } => None,
		}
	}

	fn request_suggestions(
		&self,
		lines: &[String],
		cursor_line: usize,
		cursor_col: usize,
		force: bool,
		_request_id: u64,
		deliver: Box<dyn FnOnce(Option<AutocompleteSuggestions>)>,
	) {
		match self.suggestions_outcome(lines, cursor_line, cursor_col, force) {
			SuggestionsOutcome::Ready(suggestions) => deliver(suggestions),
			SuggestionsOutcome::Pending { prefix, pending } => {
				pending(Box::new(move |items| {
					let suggestions = match items {
						Some(items) if !items.is_empty() => Some(AutocompleteSuggestions { items, prefix }),
						_ => None,
					};
					deliver(suggestions);
				}));
			}
		}
	}

	fn apply_completion(
		&self,
		lines: &[String],
		cursor_line: usize,
		cursor_col: usize,
		item: &AutocompleteItem,
		prefix: &str,
	) -> AppliedCompletion {
		let mut lines = lines.to_vec();
		let current_line = lines.get(cursor_line).cloned().unwrap_or_default();
		let chars: Vec<char> = current_line.chars().collect();
		let prefix_len = char_len(prefix);
		let before_prefix: String = chars[..cursor_col.saturating_sub(prefix_len).min(chars.len())]
			.iter()
			.collect();
		let after_cursor: String = chars[cursor_col.min(chars.len())..].iter().collect();
		let is_quoted_prefix = prefix.starts_with('"') || prefix.starts_with("@\"");
		let has_leading_quote_after = after_cursor.starts_with('"');
		let has_trailing_quote_in_item = item.value.ends_with('"');
		let adjusted_after = if is_quoted_prefix && has_trailing_quote_in_item && has_leading_quote_after {
			after_cursor.chars().skip(1).collect::<String>()
		} else {
			after_cursor
		};
		let is_slash_command = prefix.starts_with('/')
			&& before_prefix.trim().is_empty()
			&& !prefix.chars().skip(1).collect::<String>().contains('/');
		let is_directory = item.label.ends_with('/');
		let has_trailing_quote = item.value.ends_with('"');
		let cursor_offset = if is_directory && has_trailing_quote {
			char_len(&item.value).saturating_sub(1)
		} else {
			char_len(&item.value)
		};
		let (new_line, new_col) = if is_slash_command {
			(
				format!("{}/{} {}", before_prefix, item.value, adjusted_after),
				before_prefix.chars().count() + char_len(&item.value) + 2,
			)
		} else if prefix.starts_with('@') {
			let suffix = if is_directory { "" } else { " " };
			(
				format!("{}{}{}{}", before_prefix, item.value, suffix, adjusted_after),
				before_prefix.chars().count() + cursor_offset + suffix.chars().count(),
			)
		} else {
			(
				format!("{}{}{}", before_prefix, item.value, adjusted_after),
				before_prefix.chars().count() + cursor_offset,
			)
		};
		if cursor_line < lines.len() {
			lines[cursor_line] = new_line;
		}
		AppliedCompletion {
			lines,
			cursor_line,
			cursor_col: new_col,
		}
	}

	fn should_trigger_file_completion(&self, lines: &[String], cursor_line: usize, cursor_col: usize) -> bool {
		let current_line = lines.get(cursor_line).map(|s| s.as_str()).unwrap_or("");
		let text_before: String = current_line.chars().take(cursor_col).collect();
		let trimmed = text_before.trim();
		!(trimmed.starts_with('/') && !trimmed.contains(' '))
	}
}

#[cfg(test)]
mod tests {
	use super::*;

	#[test]
	fn fd_query() {
		assert_eq!(build_fd_path_query("src/ma"), "src[\\\\/]ma");
		assert_eq!(build_fd_path_query("abc"), "abc");
	}

	#[test]
	fn slash_suggestions() {
		let provider = CombinedAutocompleteProvider::new(
			vec![
				CommandEntry::Slash(SlashCommand::new("help")),
				CommandEntry::Slash(SlashCommand::new("hello")),
			],
			"/tmp",
		);
		let lines = vec!["/he".to_string()];
		let suggestions = provider.get_suggestions(&lines, 0, 3, false).unwrap();
		assert_eq!(suggestions.items.len(), 2);
	}

	#[test]
	fn applies_completion() {
		let provider = CombinedAutocompleteProvider::new(Vec::new(), "/tmp");
		let item = AutocompleteItem::new("hello", "hello");
		let result = provider.apply_completion(&["/he".to_string()], 0, 3, &item, "/he");
		assert_eq!(result.lines[0], "/hello ");
		assert_eq!(result.cursor_col, 7);
	}

	#[test]
	fn path_prefix_split() {
		assert_eq!(parse_path_prefix("@\"foo"), ("foo".to_string(), true, true));
		assert_eq!(parse_path_prefix("\"foo"), ("foo".to_string(), false, true));
		assert_eq!(parse_path_prefix("@foo"), ("foo".to_string(), true, false));
		assert_eq!(parse_path_prefix("foo"), ("foo".to_string(), false, false));
	}

	#[test]
	fn fd_query_trailing_slash() {
		assert_eq!(build_fd_path_query("src/"), "src[\\\\/]");
	}

	#[test]
	fn trigger_file_completion_rules() {
		let provider = CombinedAutocompleteProvider::new(Vec::new(), "/tmp");
		assert!(!provider.should_trigger_file_completion(&["/he".to_string()], 0, 3));
		assert!(!provider.should_trigger_file_completion(&["  /cmd".to_string()], 0, 6));
		assert!(provider.should_trigger_file_completion(&["/cmd arg ".to_string()], 0, 9));
		assert!(provider.should_trigger_file_completion(&["abc".to_string()], 0, 3));
	}

	#[test]
	fn slash_command_filter_matches_reference() {
		let provider = CombinedAutocompleteProvider::new(
			vec![
				CommandEntry::Slash(SlashCommand::new("skill:deep-research")),
				CommandEntry::Slash(SlashCommand::new("skill:research-idea")),
				CommandEntry::Slash(SlashCommand::new("skill:to-sidecar")),
				CommandEntry::Slash(SlashCommand::new("skill:brainstorm")),
				CommandEntry::Slash(SlashCommand::new("model")),
			],
			"/tmp",
		);
		let values = |prefix: &str| -> Vec<String> {
			let line = format!("/{prefix}");
			let len = line.chars().count();
			provider
				.get_suggestions(&[line], 0, len, false)
				.map(|suggestions| suggestions.items.into_iter().map(|item| item.value).collect())
				.unwrap_or_default()
		};

		let idea = values("idea");
		assert_eq!(idea[0], "skill:research-idea");
		assert!(
			idea.iter().position(|value| value == "skill:deep-research")
				> idea.iter().position(|value| value == "skill:research-idea")
		);
		assert!(values("mod").iter().any(|value| value == "model"));
		assert!(values("skill:side").iter().any(|value| value == "skill:to-sidecar"));
		let skills: Vec<String> = values("skill")
			.into_iter()
			.filter(|value| value.starts_with("skill:"))
			.collect();
		assert_eq!(
			skills,
			vec![
				"skill:deep-research",
				"skill:research-idea",
				"skill:to-sidecar",
				"skill:brainstorm",
			]
		);
		assert!(values("skbra").iter().any(|value| value == "skill:brainstorm"));

		let whitespace =
			CombinedAutocompleteProvider::new(vec![CommandEntry::Slash(SlashCommand::new("model"))], "/tmp");
		for (line, expected) in [(" /", " /model "), ("  /mod", "  /model "), ("\t/mod", "\t/model ")] {
			let len = line.chars().count();
			let result = whitespace
				.get_suggestions(&[line.to_string()], 0, len, false)
				.expect("suggestions");
			assert_eq!(result.prefix, line.trim_start());
			assert_eq!(
				result.items.iter().map(|item| item.value.clone()).collect::<Vec<_>>(),
				vec!["model"]
			);
			let applied = whitespace.apply_completion(&[line.to_string()], 0, len, &result.items[0], &result.prefix);
			assert_eq!(applied.lines[0], expected);
			assert_eq!(applied.cursor_col, expected.chars().count());
		}

		let seen = std::rc::Rc::new(std::cell::RefCell::new(Vec::new()));
		let seen_closure = seen.clone();
		let mut command = SlashCommand::new("model");
		command.get_argument_completions = Some(Box::new(move |prefix: &str| {
			seen_closure.borrow_mut().push(prefix.to_string());
			if prefix == "son" {
				ArgumentCompletionsResult::Ready(Some(vec![AutocompleteItem::new("sonnet", "sonnet")]))
			} else {
				ArgumentCompletionsResult::Ready(None)
			}
		}));
		let arguments = CombinedAutocompleteProvider::new(vec![CommandEntry::Slash(command)], "/tmp");
		let line = "  /model son";
		let len = line.chars().count();
		let result = arguments
			.get_suggestions(&[line.to_string()], 0, len, false)
			.expect("argument suggestions");
		assert_eq!(result.prefix, "son");
		let applied = arguments.apply_completion(&[line.to_string()], 0, len, &result.items[0], &result.prefix);
		assert_eq!(applied.lines[0], "  /model sonnet");
		assert_eq!(*seen.borrow(), vec!["son".to_string()]);
	}

	fn temp_dir(label: &str) -> PathBuf {
		let nanos = std::time::SystemTime::now()
			.duration_since(std::time::UNIX_EPOCH)
			.map(|duration| duration.as_nanos())
			.unwrap_or(0);
		let dir = std::env::temp_dir().join(format!("rusty-autocomplete-{label}-{}-{nanos}", std::process::id()));
		let _ = std::fs::remove_dir_all(&dir);
		std::fs::create_dir_all(&dir).unwrap();
		dir
	}

	#[test]
	fn direct_file_suggestions_match_reference_paths_and_order() {
		let root = temp_dir("direct");
		std::fs::create_dir_all(root.join("sub")).unwrap();
		std::fs::write(root.join("alpha.txt"), "a").unwrap();
		std::fs::write(root.join("Beta.txt"), "b").unwrap();
		std::fs::write(root.join("sub/inner.txt"), "i").unwrap();
		let provider = CombinedAutocompleteProvider::new(Vec::new(), root.clone());

		let root_items = provider.get_file_suggestions("");
		assert_eq!(
			root_items.iter().map(|item| item.label.clone()).collect::<Vec<_>>(),
			vec!["sub/", "alpha.txt", "Beta.txt"]
		);
		assert_eq!(root_items[0].value, "sub/");
		assert_eq!(root_items[1].value, "alpha.txt");

		let relative = provider.get_file_suggestions("./al");
		assert_eq!(relative.len(), 1);
		assert_eq!(relative[0].value, "./alpha.txt");
		let nested = provider.get_file_suggestions("sub/");
		assert_eq!(nested.len(), 1);
		assert_eq!(nested[0].value, "sub/inner.txt");
		let quoted = provider.get_file_suggestions("@\"al");
		assert_eq!(quoted.len(), 1);
		assert_eq!(quoted[0].value, "@\"alpha.txt\"");
		assert_eq!(quoted[0].trigger.as_deref(), Some("@"));
		let _ = std::fs::remove_dir_all(&root);
	}

	#[cfg(unix)]
	fn write_fake_fd(root: &Path, name: &str, args_log: &Path, body: &str) -> String {
		use std::os::unix::fs::PermissionsExt;
		let script = root.join(name);
		let content = format!("#!/bin/sh\nprintf '%s\\n' \"$@\" > '{}'\n{body}\n", args_log.display());
		std::fs::write(&script, content).unwrap();
		let mut permissions = std::fs::metadata(&script).unwrap().permissions();
		permissions.set_mode(0o755);
		std::fs::set_permissions(&script, permissions).unwrap();
		script.to_string_lossy().into_owned()
	}

	#[cfg(unix)]
	#[test]
	fn fuzzy_file_suggestions_use_fd_args_scoring_and_scoped_display() {
		let root = temp_dir("fuzzy");
		let args_log = root.join("args.log");
		let body =
			"printf '%s\\n' 'src/app.ts' 'src/alpha/' 'other/app.js' './-config.ts' '.git/config' 'foo/.git/bar'";
		let script = write_fake_fd(&root, "fd", &args_log, body);
		let provider = CombinedAutocompleteProvider::new_with_fd_path(Vec::new(), root.clone(), Some(script.clone()));

		let items = provider.get_fuzzy_file_suggestions("app", false);
		assert_eq!(
			items.iter().map(|item| item.label.clone()).collect::<Vec<_>>(),
			vec!["app.ts", "app.js"]
		);
		assert_eq!(items[0].value, "@src/app.ts");
		assert_eq!(items[0].description.as_deref(), Some("src/app.ts"));
		assert_eq!(items[1].value, "@other/app.js");

		let directories = provider.get_fuzzy_file_suggestions("alpha", false);
		assert_eq!(directories.len(), 1);
		assert_eq!(directories[0].label, "alpha/");
		assert_eq!(directories[0].value, "@src/alpha/");
		assert_eq!(directories[0].description.as_deref(), Some("src/alpha"));

		let config = provider.get_fuzzy_file_suggestions("config", false);
		assert_eq!(config.len(), 1);
		assert_eq!(config[0].value, "@-config.ts");
		assert_eq!(config[0].description.as_deref(), Some("-config.ts"));

		let full_path_items = provider.get_fuzzy_file_suggestions("src/ap", false);
		assert!(!full_path_items.is_empty());
		let logged = std::fs::read_to_string(&args_log).unwrap();
		assert!(logged.contains("--full-path"), "{logged}");
		assert!(logged.contains("src[\\\\/]ap"), "{logged}");

		std::fs::create_dir_all(root.join("src")).unwrap();
		let scoped_log = root.join("scoped.log");
		let scoped_script = write_fake_fd(&root, "fd-scoped", &scoped_log, "printf '%s\\n' 'app.ts'");
		let scoped_provider =
			CombinedAutocompleteProvider::new_with_fd_path(Vec::new(), root.clone(), Some(scoped_script));
		let scoped_items = scoped_provider.get_fuzzy_file_suggestions("src/ap", false);
		assert_eq!(scoped_items.len(), 1);
		assert_eq!(scoped_items[0].value, "@src/app.ts");
		assert_eq!(scoped_items[0].description.as_deref(), Some("src/app.ts"));
		let scoped_args = std::fs::read_to_string(&scoped_log).unwrap();
		assert!(!scoped_args.contains("--full-path"), "{scoped_args}");
		let _ = std::fs::remove_dir_all(&root);
	}
}
