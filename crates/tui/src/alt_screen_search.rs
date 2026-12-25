//! Port of `packages/tui/src/alt-screen-search.ts`.

use unicode_segmentation::UnicodeSegmentation;

use crate::components::input::Input;
use crate::keybindings::get_keybindings;
use crate::tui::Component;
use crate::utils::{strip_terminal_sequences, truncate_to_width, visible_width};

#[derive(Debug, Clone, Copy, PartialEq)]
struct SearchSourceSpan {
	text_start: usize,
	text_end: usize,
	row: usize,
	start_col: usize,
	end_col: usize,
	linear_columns: bool,
}

#[derive(Default)]
struct SearchCorpus {
	text: String,
	spans: Vec<SearchSourceSpan>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AltScreenSearchSegment {
	pub row: usize,
	pub start_col: usize,
	pub end_col: usize,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AltScreenSearchMatch {
	pub segments: Vec<AltScreenSearchSegment>,
}

fn build_search_corpus(lines: &[String]) -> SearchCorpus {
	let mut corpus = SearchCorpus::default();
	let mut text_length = 0usize;
	let mut pending_separator = false;
	let append_separator = |corpus: &mut SearchCorpus, text_length: &mut usize, pending: &mut bool| {
		if *pending {
			corpus.text.push(' ');
			*text_length += 1;
			*pending = false;
		}
	};

	for (row, raw_line) in lines.iter().enumerate() {
		let line = strip_terminal_sequences(raw_line);
		let mut column = 0usize;
		let printable_ascii = line.bytes().all(|b| (0x20..=0x7e).contains(&b));
		if printable_ascii {
			let chars: Vec<char> = line.chars().collect();
			let mut index = 0usize;
			while index < chars.len() {
				if chars[index] == ' ' {
					if text_length > 0 {
						pending_separator = true;
					}
					column += 1;
					index += 1;
					continue;
				}
				let mut end = index + 1;
				while end < chars.len() && chars[end] != ' ' {
					end += 1;
				}
				append_separator(&mut corpus, &mut text_length, &mut pending_separator);
				let text: String = chars[index..end].iter().collect();
				let len = text.chars().count();
				corpus.spans.push(SearchSourceSpan {
					text_start: text_length,
					text_end: text_length + len,
					row,
					start_col: column,
					end_col: column + len,
					linear_columns: true,
				});
				corpus.text.push_str(&text);
				text_length += len;
				column += len;
				index = end;
			}
		} else {
			for grapheme in line.graphemes(true) {
				let width = visible_width(grapheme);
				if grapheme.chars().all(|c| c.is_whitespace()) {
					if text_length > 0 {
						pending_separator = true;
					}
					column += width;
					continue;
				}
				append_separator(&mut corpus, &mut text_length, &mut pending_separator);
				let len = grapheme.chars().count();
				corpus.spans.push(SearchSourceSpan {
					text_start: text_length,
					text_end: text_length + len,
					row,
					start_col: column,
					end_col: column + width,
					linear_columns: false,
				});
				corpus.text.push_str(grapheme);
				text_length += len;
				column += width;
			}
		}
		if text_length > 0 {
			pending_separator = true;
		}
	}
	corpus
}

fn normalize_query(query: &str) -> String {
	let mut out = String::with_capacity(query.len());
	let mut pending_space = false;
	for ch in query.chars() {
		if ch.is_whitespace() {
			pending_space = !out.is_empty();
		} else {
			if pending_space {
				out.push(' ');
				pending_space = false;
			}
			out.push(ch);
		}
	}
	out
}

fn chars_equal_ignore_case(a: char, b: char) -> bool {
	a == b || a.to_lowercase().eq(b.to_lowercase())
}

fn find_search_corpus_matches(corpus: &SearchCorpus, normalized_query: &str) -> Vec<AltScreenSearchMatch> {
	if normalized_query.is_empty() {
		return Vec::new();
	}
	let text: Vec<char> = corpus.text.chars().collect();
	let query: Vec<char> = normalized_query.chars().collect();
	let mut matches: Vec<AltScreenSearchMatch> = Vec::new();
	let mut span_index = 0usize;

	let mut start_index = 0usize;
	while start_index + query.len() <= text.len() {
		let is_match = query
			.iter()
			.enumerate()
			.all(|(offset, q)| chars_equal_ignore_case(text[start_index + offset], *q));
		if !is_match {
			start_index += 1;
			continue;
		}
		let start = start_index;
		let end = start + query.len();
		while span_index < corpus.spans.len() && corpus.spans[span_index].text_end <= start {
			span_index += 1;
		}
		let mut segments: Vec<AltScreenSearchSegment> = Vec::new();
		for span in &corpus.spans[span_index.min(corpus.spans.len())..] {
			if span.text_start >= end {
				break;
			}
			if span.text_end <= start {
				continue;
			}
			let (start_col, end_col) = if span.linear_columns {
				(
					span.start_col + start.max(span.text_start) - span.text_start,
					span.start_col + end.min(span.text_end) - span.text_start,
				)
			} else {
				(span.start_col, span.end_col)
			};
			if let Some(previous) = segments.last_mut()
				&& previous.row == span.row
				&& start_col <= previous.end_col
			{
				previous.end_col = previous.end_col.max(end_col);
			} else {
				segments.push(AltScreenSearchSegment {
					row: span.row,
					start_col,
					end_col,
				});
			}
		}
		while span_index < corpus.spans.len() && corpus.spans[span_index].text_end <= end {
			span_index += 1;
		}
		if !segments.is_empty() {
			matches.push(AltScreenSearchMatch { segments });
		}
		start_index = end;
	}
	matches
}

#[derive(Debug, Clone)]
pub struct AltScreenSearchResult {
	pub matches: Vec<AltScreenSearchMatch>,
	pub changed: bool,
}

/// Cache the searchable corpus and matches while rendered transcript lines remain unchanged.
#[derive(Default)]
pub struct AltScreenSearchIndex {
	source_lines: Option<Vec<String>>,
	corpus: Option<SearchCorpus>,
	normalized_query: Option<String>,
	matches: Vec<AltScreenSearchMatch>,
}

impl AltScreenSearchIndex {
	pub fn search(&mut self, lines: &[String], query: &str) -> AltScreenSearchResult {
		let mut source_changed = self.source_lines.as_ref().map(|l| l.len()) != Some(lines.len());
		if !source_changed && let Some(previous) = &self.source_lines {
			for (index, line) in lines.iter().enumerate() {
				if previous.get(index) != Some(line) {
					source_changed = true;
					break;
				}
			}
		}
		if source_changed || self.corpus.is_none() {
			self.source_lines = Some(lines.to_vec());
			self.corpus = Some(build_search_corpus(lines));
		}
		let normalized = normalize_query(query);
		let changed = source_changed || self.normalized_query.as_deref() != Some(normalized.as_str());
		if changed {
			self.normalized_query = Some(normalized.clone());
			self.matches = find_search_corpus_matches(self.corpus.as_ref().unwrap(), &normalized);
		}
		AltScreenSearchResult {
			matches: self.matches.clone(),
			changed,
		}
	}
}

pub fn find_alt_screen_search_matches(lines: &[String], query: &str) -> Vec<AltScreenSearchMatch> {
	let normalized = normalize_query(query);
	if normalized.is_empty() {
		return Vec::new();
	}
	find_search_corpus_matches(&build_search_corpus(lines), &normalized)
}

pub fn get_alt_screen_search_match_key(search_match: &AltScreenSearchMatch) -> String {
	let first = search_match.segments.first();
	let last = search_match.segments.last();
	match (first, last) {
		(Some(first), Some(last)) => format!("{}:{}:{}:{}", first.row, first.start_col, last.row, last.end_col),
		_ => String::new(),
	}
}

type QueryChangeFn = Box<dyn Fn(&str)>;
type NavigationStyleFn = Box<dyn Fn(&str, bool) -> String>;

#[derive(Default)]
pub struct AltScreenSearchShared {
	pub query: String,
	pub result_count: i64,
	pub result_index: i64,
	pub previous_button_start: i64,
	pub previous_button_end: i64,
	pub next_button_start: i64,
	pub next_button_end: i64,
	pub hovered_navigation_direction: Option<i32>,
}

pub struct AltScreenSearchComponent {
	input: Input,
	on_query_change: QueryChangeFn,
	navigation_button_style: NavigationStyleFn,
	shared: std::rc::Rc<std::cell::RefCell<AltScreenSearchShared>>,
	focused: bool,
}

impl AltScreenSearchComponent {
	pub fn new(on_query_change: QueryChangeFn) -> Self {
		Self::with_navigation_button_style(on_query_change, Box::new(|text, _hovered| text.to_string()))
	}

	pub fn with_navigation_button_style(
		on_query_change: QueryChangeFn,
		navigation_button_style: NavigationStyleFn,
	) -> Self {
		let mut input = Input::new(" ", "Find in transcript");
		input.set_placeholder_style(Box::new(|text| format!("\x1b[2m{}\x1b[22m", text)));
		let shared = AltScreenSearchShared {
			result_index: -1,
			previous_button_start: -1,
			previous_button_end: -1,
			next_button_start: -1,
			next_button_end: -1,
			..Default::default()
		};
		Self {
			input,
			on_query_change,
			navigation_button_style,
			shared: std::rc::Rc::new(std::cell::RefCell::new(shared)),
			focused: false,
		}
	}

	pub fn shared(&self) -> std::rc::Rc<std::cell::RefCell<AltScreenSearchShared>> {
		self.shared.clone()
	}

	pub fn query(&self) -> String {
		self.input.get_value().to_string()
	}

	pub fn set_result(&mut self, index: i64, count: i64) {
		let mut shared = self.shared.borrow_mut();
		shared.result_index = index;
		shared.result_count = count;
	}

	pub fn get_navigation_direction_at(&self, row: usize, column: i64) -> Option<i32> {
		let shared = self.shared.borrow();
		if row != 2 {
			return None;
		}
		if column >= shared.previous_button_start && column < shared.previous_button_end {
			return Some(-1);
		}
		if column >= shared.next_button_start && column < shared.next_button_end {
			return Some(1);
		}
		None
	}

	pub fn set_hovered_navigation_direction(&mut self, direction: Option<i32>) -> bool {
		let mut shared = self.shared.borrow_mut();
		if direction == shared.hovered_navigation_direction {
			return false;
		}
		shared.hovered_navigation_direction = direction;
		true
	}
}

fn format_key(key: Option<&String>) -> String {
	match key {
		Some(key) => key
			.split('+')
			.map(|part| {
				if cfg!(target_os = "macos") && part.eq_ignore_ascii_case("alt") {
					"Option".to_string()
				} else {
					let mut chars = part.chars();
					match chars.next() {
						Some(first) => first.to_uppercase().collect::<String>() + chars.as_str(),
						None => String::new(),
					}
				}
			})
			.collect::<Vec<_>>()
			.join("+"),
		None => "Unbound".to_string(),
	}
}

impl Component for AltScreenSearchComponent {
	fn is_focusable(&self) -> bool {
		true
	}
	fn set_focused(&mut self, focused: bool) {
		self.focused = focused;
		self.input.focused = focused;
	}
	fn focused(&self) -> bool {
		self.focused
	}
	fn invalidate(&mut self) {
		self.input.invalidate();
	}

	fn handle_input(&mut self, data: &str) {
		let previous = self.input.get_value().to_string();
		self.input.handle_input(data);
		let query = self.input.get_value().to_string();
		self.shared.borrow_mut().query = query.clone();
		if query != previous {
			(self.on_query_change)(&query);
		}
	}

	fn render(&mut self, width: usize) -> Vec<String> {
		let safe_width = width.max(1);
		let inner_width = safe_width.saturating_sub(2);
		let keybindings = get_keybindings();
		let previous_key = format_key(keybindings.get_keys("tui.altScreen.searchPrevious").first());
		let next_key = format_key(keybindings.get_keys("tui.altScreen.searchNext").first());
		let query = self.input.get_value().to_string();
		let (result_count, result_index, hovered_direction) = {
			let shared = self.shared.borrow();
			(
				shared.result_count,
				shared.result_index,
				shared.hovered_navigation_direction,
			)
		};
		let result = if query.is_empty() {
			String::new()
		} else if result_count == 0 {
			"No matches".to_string()
		} else {
			format!("{}/{}", result_index + 1, result_count)
		};
		let result_space = inner_width.saturating_sub(3);
		let visible_result = truncate_to_width(&result, result_space, "", false);
		let result_text = if visible_result.is_empty() {
			String::new()
		} else {
			format!("\x1b[2m {} \x1b[22m", visible_result)
		};
		let input_width = inner_width.saturating_sub(visible_width(&result_text));
		self.input.focused = self.focused;
		let input_line = self
			.input
			.render(input_width.max(1))
			.into_iter()
			.next()
			.unwrap_or_default();
		let input_line = truncate_to_width(&input_line, input_width, "", false);
		let input_padding = " ".repeat(input_width.saturating_sub(visible_width(&input_line)));
		let content = format!("{}{}{}", input_line, input_padding, result_text);

		let mut previous_button = format!("↑ {}", previous_key);
		let mut next_button = format!("↓ {}", next_key);
		let mut separator = " · ".to_string();
		let outer_gap_width = 1usize;
		let available_controls_width = inner_width.saturating_sub(outer_gap_width * 2 + 1);
		let mut controls_width =
			visible_width(&previous_button) + visible_width(&separator) + visible_width(&next_button);
		if controls_width > available_controls_width {
			previous_button = "↑".to_string();
			next_button = "↓".to_string();
			separator = " ".to_string();
			controls_width = visible_width(&previous_button) + visible_width(&separator) + visible_width(&next_button);
		}
		let show_buttons = controls_width <= available_controls_width;
		let rendered_buttons = if show_buttons {
			format!(
				"{}{}{}",
				(self.navigation_button_style)(&previous_button, hovered_direction == Some(-1)),
				separator,
				(self.navigation_button_style)(&next_button, hovered_direction == Some(1))
			)
		} else {
			String::new()
		};
		let outer_gaps_width = if show_buttons { outer_gap_width * 2 } else { 0 };
		let right_rule_width = if !rendered_buttons.is_empty() && inner_width > controls_width + outer_gaps_width {
			1
		} else {
			0
		};
		let left_rule_width = inner_width
			.saturating_sub(if show_buttons { controls_width } else { 0 })
			.saturating_sub(outer_gaps_width)
			.saturating_sub(right_rule_width);
		let previous_start = 1 + left_rule_width + outer_gap_width;
		{
			let mut shared = self.shared.borrow_mut();
			shared.previous_button_start = if show_buttons { previous_start as i64 } else { -1 };
			shared.previous_button_end = if show_buttons {
				(previous_start + visible_width(&previous_button)) as i64
			} else {
				-1
			};
			shared.next_button_start = if show_buttons {
				shared.previous_button_end + visible_width(&separator) as i64
			} else {
				-1
			};
			shared.next_button_end = if show_buttons {
				shared.next_button_start + visible_width(&next_button) as i64
			} else {
				-1
			};
		}

		if safe_width == 1 {
			return vec!["┌".to_string(), "│".to_string(), "└".to_string()];
		}
		vec![
			format!("┌{}┐", "─".repeat(inner_width)),
			format!("│{}│", content),
			format!(
				"└{}{}{}{}{}┘",
				"─".repeat(left_rule_width),
				if !rendered_buttons.is_empty() { " " } else { "" },
				rendered_buttons,
				if !rendered_buttons.is_empty() { " " } else { "" },
				"─".repeat(right_rule_width)
			),
		]
	}
}

#[cfg(test)]
mod tests {
	use super::*;

	#[test]
	fn finds_matches() {
		let lines = vec!["hello world".to_string(), "world again".to_string()];
		let matches = find_alt_screen_search_matches(&lines, "world");
		assert_eq!(matches.len(), 2);
		assert_eq!(matches[0].segments[0].row, 0);
		assert_eq!(matches[1].segments[0].row, 1);
	}

	#[test]
	fn index_caches() {
		let mut index = AltScreenSearchIndex::default();
		let lines = vec!["alpha beta".to_string()];
		let first = index.search(&lines, "beta");
		assert!(first.changed);
		assert_eq!(first.matches.len(), 1);
		let second = index.search(&lines, "beta");
		assert!(!second.changed);
	}

	#[test]
	fn match_spans_rows() {
		let lines = vec!["foo".to_string(), String::new(), "bar".to_string()];
		let matches = find_alt_screen_search_matches(&lines, "foo bar");
		assert_eq!(matches.len(), 1);
		assert_eq!(matches[0].segments.len(), 2);
		assert_eq!(matches[0].segments[0].row, 0);
		assert_eq!(matches[0].segments[1].row, 2);
	}

	#[test]
	fn match_key_is_stable() {
		let lines = vec!["alpha beta".to_string()];
		let matches = find_alt_screen_search_matches(&lines, "beta");
		assert_eq!(get_alt_screen_search_match_key(&matches[0]), "0:6:0:10");
	}
	#[test]
	fn searches_normalized_transcript_across_rows() {
		let lines = vec!["alpha QUICK".to_string(), "brown fox".to_string()];
		let matches = find_alt_screen_search_matches(&lines, "quick brown");
		assert_eq!(matches.len(), 1);
		assert_eq!(matches[0].segments.len(), 2);
		assert_eq!(matches[0].segments[0].row, 0);
		assert_eq!(matches[0].segments[0].start_col, 6);
		assert_eq!(matches[0].segments[0].end_col, 11);
		assert_eq!(matches[0].segments[1].row, 1);
		assert_eq!(matches[0].segments[1].start_col, 0);
		assert_eq!(matches[0].segments[1].end_col, 5);
	}

	#[test]
	fn maps_ascii_and_unicode_matches_to_rendered_columns() {
		let lines = vec!["\x1b[31mfoo  bar\x1b[0m".to_string(), "A界🙂e\u{0301}Z".to_string()];
		let matches = find_alt_screen_search_matches(&lines, "oo   bar\nA界🙂e\u{0301}");
		assert_eq!(matches.len(), 1);
		let segments = &matches[0].segments;
		assert_eq!(segments.len(), 3);
		assert_eq!((segments[0].row, segments[0].start_col, segments[0].end_col), (0, 1, 3));
		assert_eq!((segments[1].row, segments[1].start_col, segments[1].end_col), (0, 5, 8));
		assert_eq!((segments[2].row, segments[2].start_col, segments[2].end_col), (1, 0, 6));
	}

	#[test]
	fn index_reuses_matches_and_reports_changes() {
		let mut index = AltScreenSearchIndex::default();
		let lines = vec!["alpha needle".to_string(), "omega".to_string()];
		let initial = index.search(&lines, "needle");
		assert!(initial.changed);
		assert_eq!(initial.matches.len(), 1);
		let cached = index.search(&lines, "needle");
		assert!(!cached.changed);
		assert_eq!(cached.matches, initial.matches);
		let changed_query = index.search(&lines, "omega");
		assert!(changed_query.changed);
		assert_ne!(changed_query.matches, initial.matches);
		assert_eq!(changed_query.matches[0].segments[0].row, 1);
		assert_eq!(changed_query.matches[0].segments[0].start_col, 0);
		assert_eq!(changed_query.matches[0].segments[0].end_col, 5);
		let changed_lines = index.search(&["alpha needle".to_string(), "no match".to_string()], "omega");
		assert!(changed_lines.changed);
		assert!(changed_lines.matches.is_empty());
	}

	#[test]
	fn search_component_renders_placeholder_controls_and_results() {
		let mut component = AltScreenSearchComponent::new(Box::new(|_| {}));
		let rendered = component.render(48);
		let lines: Vec<String> = rendered.iter().map(|line| strip_terminal_sequences(line)).collect();
		assert_eq!(lines.len(), 3);
		assert!(lines.iter().all(|line| visible_width(line) == 48));
		assert!(lines[0].starts_with('┌') && lines[0].ends_with('┐'));
		assert!(lines[1].contains("Find in transcript"));
		assert!(rendered[1].contains("\x1b[2m"));
		assert!(lines[2].contains("↑ Shift+Enter · ↓ Enter"));
		let controls = &lines[2];
		let cell_col = |sub: &str| -> i64 {
			let byte = controls.find(sub).unwrap();
			visible_width(&controls[..byte]) as i64
		};
		let up = cell_col("↑");
		let down = cell_col("↓");
		let dot = cell_col("·");
		let shift = cell_col("Shift+Enter");
		let last_enter = {
			let byte = controls.rfind("Enter").unwrap();
			visible_width(&controls[..byte]) as i64
		};
		assert_eq!(component.get_navigation_direction_at(2, up), Some(-1));
		assert_eq!(component.get_navigation_direction_at(2, shift + 5), Some(-1));
		assert_eq!(component.get_navigation_direction_at(2, dot), None);
		assert_eq!(component.get_navigation_direction_at(2, down), Some(1));
		assert_eq!(component.get_navigation_direction_at(2, last_enter + 2), Some(1));
		component.handle_input("n");
		component.set_result(0, 2);
		let populated_render = component.render(48);
		let populated: Vec<String> = populated_render
			.iter()
			.map(|line| strip_terminal_sequences(line))
			.collect();
		assert!(populated[1].contains('n'));
		assert!(populated[1].contains("1/2"));
		assert!(populated_render[1].contains("\x1b[2m 1/2 \x1b[22m"));
		assert!(!populated.iter().any(|line| line.contains("Find in transcript")));
	}
}
