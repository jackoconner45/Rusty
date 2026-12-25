//! Port of `packages/tui/src/components/editor.ts`: multi-line editor with wrapping, history,
//! kill ring, paste markers, undo, cursor jump and mouse cursor placement.

use std::cell::RefCell;
use std::collections::BTreeMap;
use std::rc::Rc;

use unicode_segmentation::UnicodeSegmentation;

use crate::autocomplete::{AutocompleteItem, AutocompleteProvider, AutocompleteSuggestions};
use crate::components::select_list::{SelectItem, SelectList, SelectListLayoutOptions, SelectListTheme};
use crate::keybindings::get_keybindings;
use crate::keys::{decode_printable_key, matches_key};
use crate::kill_ring::KillRing;
use crate::tui::{
	CURSOR_MARKER, Component, TuiMouseButton, TuiMouseEvent, TuiMouseEventResult, TuiMouseEventType, render_fake_cursor,
};
use crate::undo_stack::UndoStack;
use crate::utils::{is_cjk_punctuation, is_whitespace_char, slice_by_column, visible_width};
use crate::word_navigation::{find_word_backward, find_word_forward};

fn char_len(s: &str) -> usize {
	s.chars().count()
}

fn take_chars(s: &str, n: usize) -> String {
	s.chars().take(n).collect()
}

fn skip_chars(s: &str, n: usize) -> String {
	s.chars().skip(n).collect()
}

fn is_cjk_break(ch: char) -> bool {
	let cp = ch as u32;
	matches!(cp,
		0x2e80..=0x2eff | 0x3000..=0x303f
		| 0x3040..=0x309f | 0x30a0..=0x30ff | 0x3100..=0x312f | 0x3130..=0x318f
		| 0x31f0..=0x31ff | 0x3400..=0x4dbf | 0x4e00..=0x9fff | 0xa960..=0xa97f
		| 0xac00..=0xd7af | 0xd7b0..=0xd7ff | 0xf900..=0xfaff | 0x1100..=0x11ff
		| 0x20000..=0x2fa1f)
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TextChunk {
	pub text: String,
	pub start_index: usize,
	pub end_index: usize,
}

#[derive(Clone)]
struct Segment {
	text: String,
	index: usize,
	width: usize,
}

/// True when `segment` is a paste marker for one of the valid paste ids.
pub fn is_paste_marker(segment: &str, valid_ids: &[u32]) -> bool {
	if segment.len() < 10 || !segment.starts_with("[paste #") || !segment.ends_with(']') {
		return false;
	}
	let inner = &segment[8..segment.len() - 1];
	let mut parts = inner.split(' ');
	let Some(id_part) = parts.next() else { return false };
	if !id_part.bytes().all(|b| b.is_ascii_digit()) {
		return false;
	}
	let Ok(id) = id_part.parse::<u32>() else { return false };
	if !valid_ids.contains(&id) {
		return false;
	}
	match (parts.next(), parts.next(), parts.next()) {
		(None, None, None) => true,
		(Some(count), Some(kind), None) => {
			(kind == "chars" && count.bytes().all(|b| b.is_ascii_digit()))
				|| kind == "lines" && count.starts_with('+') && count[1..].bytes().all(|b| b.is_ascii_digit())
		}
		_ => false,
	}
}

fn find_marker_spans(text: &str, valid_ids: &[u32]) -> Vec<(usize, usize)> {
	let mut spans = Vec::new();
	let bytes = text.as_bytes();
	let mut search = 0usize;
	while let Some(offset) = text[search..].find("[paste #") {
		let start_byte = search + offset;
		let rest = &text[start_byte..];
		if rest.len() < 10 {
			break;
		}
		// Find closing ]; markers contain no '[' inside.
		let Some(end_rel) = rest.find(']') else { break };
		let candidate = &rest[..end_rel + 1];
		if is_paste_marker(candidate, valid_ids) {
			let start_char = text[..start_byte].chars().count();
			let end_char = start_char + candidate.chars().count();
			spans.push((start_char, end_char));
			search = start_byte + end_rel + 1;
		} else {
			search = start_byte + 9;
		}
		let _ = bytes;
	}
	spans
}

fn simplify_markers_for_word_nav(text: &str, cursor: usize, valid_ids: &[u32]) -> (String, usize, Vec<usize>) {
	let spans = find_marker_spans(text, valid_ids);
	let chars: Vec<char> = text.chars().collect();
	let mut simplified = String::new();
	let mut mapping: Vec<usize> = vec![0usize];
	let mut original = 0usize;
	for (start, end) in spans {
		while original < start && original < chars.len() {
			simplified.push(chars[original]);
			original += 1;
			mapping.push(original);
		}
		if original >= start && original < end {
			simplified.push('x');
			original = end.min(chars.len());
			mapping.push(original);
		}
	}
	while original < chars.len() {
		simplified.push(chars[original]);
		original += 1;
		mapping.push(original);
	}
	let mut sim_cursor = mapping.len().saturating_sub(1);
	for (index, &mapped) in mapping.iter().enumerate() {
		if mapped == cursor {
			sim_cursor = index;
			break;
		}
		if mapped > cursor {
			sim_cursor = index.saturating_sub(1);
			break;
		}
	}
	(simplified, sim_cursor, mapping)
}

fn find_word_backward_marked(text: &str, cursor: usize, valid_ids: &[u32]) -> usize {
	let (simplified, sim_cursor, mapping) = simplify_markers_for_word_nav(text, cursor, valid_ids);
	let result = find_word_backward(&simplified, sim_cursor);
	mapping.get(result).copied().unwrap_or_else(|| char_len(text))
}

fn find_word_forward_marked(text: &str, cursor: usize, valid_ids: &[u32]) -> usize {
	let (simplified, sim_cursor, mapping) = simplify_markers_for_word_nav(text, cursor, valid_ids);
	let result = find_word_forward(&simplified, sim_cursor);
	mapping.get(result).copied().unwrap_or_else(|| char_len(text))
}

fn segment_text(text: &str, valid_ids: &[u32]) -> Vec<Segment> {
	let marker_spans = find_marker_spans(text, valid_ids);
	let mut segments: Vec<Segment> = Vec::new();
	let mut char_index = 0usize;
	let mut span_index = 0usize;
	let mut byte_index = 0usize;
	while byte_index < text.len() {
		if span_index < marker_spans.len() && char_index == marker_spans[span_index].0 {
			let (start, end) = marker_spans[span_index];
			span_index += 1;
			let marker_text: String = text.chars().skip(start).take(end - start).collect();
			let width = visible_width(&marker_text);
			segments.push(Segment {
				text: marker_text.clone(),
				index: char_index,
				width,
			});
			byte_index += marker_text.len();
			char_index += char_len(&marker_text);
			continue;
		}
		let grapheme = text[byte_index..].graphemes(true).next().unwrap_or("");
		if grapheme.is_empty() {
			break;
		}
		segments.push(Segment {
			text: grapheme.to_string(),
			index: char_index,
			width: visible_width(grapheme),
		});
		byte_index += grapheme.len();
		char_index += char_len(grapheme);
	}
	segments
}

fn wrap_segments(line: &str, max_width: usize, segments: &[Segment], valid_ids: &[u32]) -> Vec<TextChunk> {
	if line.is_empty() || max_width == 0 {
		return vec![TextChunk {
			text: String::new(),
			start_index: 0,
			end_index: 0,
		}];
	}
	let line_width = visible_width(line);
	if line_width <= max_width {
		return vec![TextChunk {
			text: line.to_string(),
			start_index: 0,
			end_index: char_len(line),
		}];
	}
	let mut chunks = Vec::new();
	let mut current_width = 0usize;
	let mut chunk_start = 0usize;
	let mut wrap_opp_index: Option<usize> = None;
	let mut wrap_opp_width = 0usize;
	let slice_chars =
		|start: usize, end: usize| -> String { line.chars().skip(start).take(end.saturating_sub(start)).collect() };
	for (i, seg) in segments.iter().enumerate() {
		let grapheme = &seg.text;
		let g_width = seg.width;
		let char_index = seg.index;
		let is_marker = is_paste_marker(grapheme, valid_ids);
		let is_ws = !is_marker && grapheme.chars().all(is_whitespace_char);
		if current_width + g_width > max_width {
			if let Some(opp) = wrap_opp_index
				&& current_width - wrap_opp_width + g_width <= max_width
			{
				chunks.push(TextChunk {
					text: slice_chars(chunk_start, opp),
					start_index: chunk_start,
					end_index: opp,
				});
				chunk_start = opp;
				current_width -= wrap_opp_width;
			} else if chunk_start < char_index {
				chunks.push(TextChunk {
					text: slice_chars(chunk_start, char_index),
					start_index: chunk_start,
					end_index: char_index,
				});
				chunk_start = char_index;
				current_width = 0;
			}
			wrap_opp_index = None;
		}
		if g_width > max_width {
			let sub_segments = segment_text(grapheme, &[]);
			let sub_chunks = wrap_segments(grapheme, max_width, &sub_segments, &[]);
			for chunk in &sub_chunks[..sub_chunks.len().saturating_sub(1)] {
				chunks.push(TextChunk {
					text: chunk.text.clone(),
					start_index: char_index + chunk.start_index,
					end_index: char_index + chunk.end_index,
				});
			}
			if let Some(last) = sub_chunks.last() {
				chunk_start = char_index + last.start_index;
				current_width = visible_width(&last.text);
			}
			wrap_opp_index = None;
			continue;
		}
		current_width += g_width;
		if let Some(next) = segments.get(i + 1) {
			let next_is_marker = is_paste_marker(&next.text, valid_ids);
			let next_is_ws = !next_is_marker && next.text.chars().all(is_whitespace_char);
			if is_ws && (next_is_marker || !next_is_ws) {
				wrap_opp_index = Some(next.index);
				wrap_opp_width = current_width;
			} else if !is_ws && !next_is_ws {
				let is_cjk = !is_marker && grapheme.chars().any(is_cjk_break);
				let next_is_cjk = !next_is_marker && next.text.chars().any(is_cjk_break);
				if is_cjk || next_is_cjk {
					wrap_opp_index = Some(next.index);
					wrap_opp_width = current_width;
				}
			}
		}
	}
	let total = char_len(line);
	chunks.push(TextChunk {
		text: slice_chars(chunk_start, total),
		start_index: chunk_start,
		end_index: total,
	});
	chunks
}

/// Split a line into word-wrapped chunks (ports `wordWrapLine`).
pub fn word_wrap_line(line: &str, max_width: usize) -> Vec<TextChunk> {
	let segments = segment_text(line, &[]);
	wrap_segments(line, max_width, &segments, &[])
}

/// Wrap with caller-provided pre-segmented `(text, char_index)` segments (reference `wordWrapLine`
/// `preSegmented` parameter).
pub fn word_wrap_line_with_segments(line: &str, max_width: usize, segments: &[(String, usize)]) -> Vec<TextChunk> {
	let segs: Vec<Segment> = segments
		.iter()
		.map(|(text, index)| Segment {
			text: text.clone(),
			index: *index,
			width: visible_width(text),
		})
		.collect();
	wrap_segments(line, max_width, &segs, &[])
}

#[derive(Clone)]
struct EditorState {
	lines: Vec<String>,
	cursor_line: usize,
	cursor_col: usize,
}

#[derive(Clone)]
struct EditorSnapshot {
	state: EditorState,
	pastes: BTreeMap<u32, String>,
	paste_counter: u32,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum LastAction {
	Kill,
	Yank,
	TypeWord,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum JumpMode {
	Forward,
	Backward,
}

#[derive(Clone)]
struct VisualLine {
	logical_line: usize,
	start_col: usize,
	length: usize,
	text: String,
}

#[derive(Clone)]
struct VisualLayout {
	width: usize,
	lines: Vec<String>,
	vpaste_ids: Vec<u32>,
	rows: Vec<VisualLine>,
	first_rows: Vec<usize>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum AutocompleteState {
	Regular,
	Force,
}

#[derive(Clone)]
struct AutocompleteToken {
	line: usize,
	start: isize,
	before: String,
	text: String,
	prefix: String,
}

#[derive(Clone)]
struct RemovedTrigger {
	trigger: String,
	line: usize,
	col: usize,
	before: String,
	inserted: String,
}

#[derive(Clone, Copy)]
struct AutocompleteOptions {
	force: bool,
	explicit_tab: bool,
}

#[derive(Clone, Copy)]
struct PendingAutocomplete {
	start_token: u64,
	due_ms: f64,
	options: AutocompleteOptions,
}

#[derive(Clone)]
struct InFlightAutocomplete {
	request_id: u64,
	start_token: u64,
	snapshot_text: String,
	snapshot_line: usize,
	snapshot_col: usize,
	options: AutocompleteOptions,
}

struct CompletionView {
	lines: Vec<String>,
	cursor_col: usize,
	trigger: Option<RemovedTrigger>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum ApplyCompletionResult {
	Applied,
	Stale,
	None,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum ConfirmCompletionResult {
	None,
	Applied,
	Submit,
}

fn slice_chars_range(text: &str, start: usize, end: usize) -> String {
	if end <= start {
		return String::new();
	}
	text.chars().skip(start).take(end - start).collect()
}

fn starts_with_at_char(text: &str, start: usize, pattern: &str) -> bool {
	let text_chars: Vec<char> = text.chars().collect();
	let pat_chars: Vec<char> = pattern.chars().collect();
	if start + pat_chars.len() > text_chars.len() {
		return false;
	}
	text_chars[start..start + pat_chars.len()] == pat_chars
}

fn is_autocomplete_separator(ch: char) -> bool {
	ch.is_whitespace() || is_cjk_punctuation(ch)
}

fn editor_token_start(text: &str, index: usize) -> bool {
	let mut start = index;
	while start > 0 {
		let prev = text[..start].chars().next_back().unwrap();
		if "([{<`".contains(prev) {
			start -= prev.len_utf8();
		} else {
			break;
		}
	}
	if start == 0 {
		return true;
	}
	let prev = text[..start].chars().next_back().unwrap();
	prev == ' '
		|| prev == '\t'
		|| prev == '"'
		|| prev == '\''
		|| prev == '='
		|| is_whitespace_char(prev)
		|| is_cjk_punctuation(prev)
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

fn token_trigger_matches(text: &str, triggers: &[String]) -> bool {
	if let Some(quote_start) = find_unclosed_quote_start(text) {
		if quote_start > 0 && text[..quote_start].ends_with('@') {
			let at_index = quote_start - 1;
			if editor_token_start(text, at_index) && triggers.iter().any(|t| t == "@") {
				return true;
			}
		}
		return false;
	}
	let chars: Vec<char> = text.chars().collect();
	let mut token_start = 0usize;
	for (index, ch) in chars.iter().enumerate() {
		if is_autocomplete_separator(*ch) {
			token_start = index + 1;
		}
	}
	let token: String = chars[token_start..].iter().collect();
	let mut token_str = token.as_str();
	while let Some(first) = token_str.chars().next()
		&& "([{<`".contains(first)
	{
		token_str = &token_str[first.len_utf8()..];
	}
	let Some(first) = token_str.chars().next() else {
		return false;
	};
	if !triggers.iter().any(|t| t.starts_with(first)) {
		return false;
	}
	if first == '@' && token_str.starts_with("@\"") {
		let rest = &token_str[2..];
		return !rest.contains('"');
	}
	true
}

fn removed_trigger_token_ok(token: &str) -> bool {
	if let Some(rest) = token.strip_prefix('"') {
		return !rest.contains('"');
	}
	!token.chars().any(is_autocomplete_separator)
}

type AutocompleteDelivery = Rc<RefCell<Option<(u64, Option<AutocompleteSuggestions>)>>>;
type SubmitFn = Box<dyn FnMut(&str)>;
type ChangeFn = Box<dyn FnMut(&str)>;
pub type StyleFn = Rc<dyn Fn(&str) -> String>;

/// Context passed to an additive top-border renderer installed on [`Editor`].
///
/// `default_border` is already styled with the editor's current border color, so a renderer can
/// fall back to it unchanged. Returning a custom border must keep the same visible width.
#[derive(Clone)]
pub struct TopBorderContext {
	pub width: usize,
	pub hidden_line_count: usize,
	pub border_color: StyleFn,
	pub default_border: String,
}

/// Callback installed with [`Editor::set_top_border_renderer`] to render the editor top border.
pub type TopBorderRenderer = Rc<dyn Fn(&TopBorderContext) -> String>;

#[derive(Clone)]
pub struct EditorTheme {
	pub border_color: StyleFn,
	pub select_list: SelectListTheme,
}

impl Default for EditorTheme {
	fn default() -> Self {
		Self {
			border_color: Rc::new(|text: &str| text.to_string()),
			select_list: SelectListTheme::plain(),
		}
	}
}

pub struct Editor {
	state: EditorState,
	pub focused: bool,
	padding_x: usize,
	terminal_rows: usize,
	border_color: StyleFn,
	top_border_renderer: Option<TopBorderRenderer>,
	select_list_theme: SelectListTheme,
	last_width: usize,
	visual_layout: Option<Rc<VisualLayout>>,
	scroll_offset: usize,
	rendered_visible_line_count: usize,
	autocomplete_max_visible: usize,
	pastes: BTreeMap<u32, String>,
	paste_counter: u32,
	paste_buffer: String,
	is_in_paste: bool,
	history: Vec<String>,
	history_index: isize,
	history_draft: Option<EditorState>,
	kill_ring: KillRing,
	last_action: Option<LastAction>,
	jump_mode: Option<JumpMode>,
	preferred_visual_col: Option<usize>,
	snapped_from_cursor_col: Option<usize>,
	undo: UndoStack<EditorSnapshot>,
	autocomplete_provider: Option<Box<dyn AutocompleteProvider>>,
	autocomplete_list: Option<SelectList>,
	autocomplete_items: Vec<AutocompleteItem>,
	autocomplete_prefix: String,
	autocomplete_state: Option<AutocompleteState>,
	autocomplete_token: Option<AutocompleteToken>,
	removed_trigger: Option<RemovedTrigger>,
	autocomplete_trigger_characters: Vec<String>,
	autocomplete_start_token: u64,
	autocomplete_request_id: u64,
	autocomplete_in_flight: Option<InFlightAutocomplete>,
	autocomplete_result: AutocompleteDelivery,
	autocomplete_debounce: Option<PendingAutocomplete>,
	autocomplete_now_ms: f64,
	on_submit: Option<SubmitFn>,
	on_change: Option<ChangeFn>,
	pub disable_submit: bool,
}

impl Default for Editor {
	fn default() -> Self {
		Self::new()
	}
}

impl Editor {
	pub fn new() -> Self {
		Self {
			state: EditorState {
				lines: vec![String::new()],
				cursor_line: 0,
				cursor_col: 0,
			},
			focused: false,
			padding_x: 0,
			terminal_rows: 24,
			border_color: Rc::new(|text: &str| text.to_string()),
			top_border_renderer: None,
			select_list_theme: SelectListTheme::plain(),
			last_width: 80,
			visual_layout: None,
			scroll_offset: 0,
			rendered_visible_line_count: 1,
			autocomplete_max_visible: 5,
			pastes: BTreeMap::new(),
			paste_counter: 0,
			paste_buffer: String::new(),
			is_in_paste: false,
			history: Vec::new(),
			history_index: -1,
			history_draft: None,
			kill_ring: KillRing::new(),
			last_action: None,
			jump_mode: None,
			preferred_visual_col: None,
			snapped_from_cursor_col: None,
			undo: UndoStack::new(),
			autocomplete_provider: None,
			autocomplete_list: None,
			autocomplete_items: Vec::new(),
			autocomplete_prefix: String::new(),
			autocomplete_state: None,
			autocomplete_token: None,
			removed_trigger: None,
			autocomplete_trigger_characters: vec!["@".to_string(), "#".to_string()],
			autocomplete_start_token: 0,
			autocomplete_request_id: 0,
			autocomplete_in_flight: None,
			autocomplete_result: Rc::new(RefCell::new(None)),
			autocomplete_debounce: None,
			autocomplete_now_ms: 0.0,
			on_submit: None,
			on_change: None,
			disable_submit: false,
		}
	}

	pub fn with_options(padding_x: usize, autocomplete_max_visible: usize) -> Self {
		let mut editor = Self::new();
		editor.padding_x = padding_x;
		editor.autocomplete_max_visible = autocomplete_max_visible.clamp(3, 20);
		editor
	}

	pub fn with_theme(theme: EditorTheme) -> Self {
		let mut editor = Self::new();
		editor.set_editor_theme(theme);
		editor
	}

	pub fn set_editor_theme(&mut self, theme: EditorTheme) {
		self.border_color = theme.border_color;
		self.select_list_theme = theme.select_list;
	}

	pub fn get_editor_theme(&self) -> EditorTheme {
		EditorTheme {
			border_color: self.border_color.clone(),
			select_list: self.select_list_theme.clone(),
		}
	}

	pub fn set_select_list_theme(&mut self, theme: SelectListTheme) {
		self.select_list_theme = theme;
	}

	pub fn set_terminal_rows(&mut self, rows: usize) {
		self.terminal_rows = rows;
	}

	pub fn set_border_color(&mut self, color: StyleFn) {
		self.border_color = color;
	}

	/// Install or clear a custom top-border renderer. Passing `None` restores the default border.
	pub fn set_top_border_renderer(&mut self, renderer: Option<TopBorderRenderer>) {
		self.top_border_renderer = renderer;
	}

	pub fn get_padding_x(&self) -> usize {
		self.padding_x
	}
	pub fn set_padding_x(&mut self, padding: usize) {
		if self.padding_x != padding {
			self.padding_x = padding;
		}
	}
	pub fn set_padding(&mut self, x: usize, _y: usize) {
		self.set_padding_x(x);
	}
	pub fn get_autocomplete_max_visible(&self) -> usize {
		self.autocomplete_max_visible
	}
	pub fn set_autocomplete_max_visible(&mut self, max_visible: usize) {
		self.autocomplete_max_visible = max_visible.clamp(3, 20);
	}
	pub fn is_showing_autocomplete(&self) -> bool {
		self.autocomplete_state.is_some()
	}

	pub fn advance_autocomplete_time(&mut self, ms: f64) {
		self.autocomplete_now_ms += ms;
		if let Some(pending) = self.autocomplete_debounce
			&& self.autocomplete_now_ms >= pending.due_ms
		{
			self.autocomplete_debounce = None;
			self.start_autocomplete_request(pending.start_token, pending.options);
		}
	}

	/// Deliver an asynchronous provider result (call after the provider resolves or from a host timer).
	pub fn flush_autocomplete(&mut self) {
		self.process_autocomplete_delivery();
	}

	pub fn set_autocomplete_provider(&mut self, provider: Box<dyn AutocompleteProvider>) {
		self.cancel_autocomplete();
		self.removed_trigger = None;
		let trigger_characters = provider.trigger_characters();
		self.autocomplete_provider = Some(provider);
		self.set_autocomplete_trigger_characters(trigger_characters);
	}

	fn set_autocomplete_trigger_characters(&mut self, trigger_characters: Vec<String>) {
		let mut next: Vec<String> = vec!["@".to_string(), "#".to_string()];
		for character in trigger_characters {
			if character.chars().count() != 1
				|| character == "/"
				|| character.chars().all(is_whitespace_char)
				|| next.contains(&character)
			{
				continue;
			}
			next.push(character);
		}
		self.autocomplete_trigger_characters = next;
	}

	fn is_in_trigger_context(&mut self) -> bool {
		let text = self.completion_text_before_cursor();
		token_trigger_matches(&text, &self.autocomplete_trigger_characters)
	}

	fn get_autocomplete_debounce_ms(&mut self, options: AutocompleteOptions) -> f64 {
		if options.explicit_tab || options.force {
			return 0.0;
		}
		if token_trigger_matches(
			&self.completion_text_before_cursor(),
			&self.autocomplete_trigger_characters,
		) {
			20.0
		} else {
			0.0
		}
	}

	fn completion_text_before_cursor(&mut self) -> String {
		let view = self.completion_view();
		let line = view.lines.get(self.state.cursor_line).cloned().unwrap_or_default();
		slice_chars_range(&line, 0, view.cursor_col)
	}

	fn completion_view(&mut self) -> CompletionView {
		let lines = self.state.lines.clone();
		let cursor_line = self.state.cursor_line;
		let mut cursor_col = self.state.cursor_col;
		let Some(trigger) = self.removed_trigger.clone() else {
			return CompletionView {
				lines,
				cursor_col,
				trigger: None,
			};
		};
		let line = lines.get(cursor_line).cloned().unwrap_or_default();
		let token_ok =
			trigger.line == cursor_line && cursor_col >= trigger.col && line.starts_with(&trigger.before) && {
				let token = slice_chars_range(&line, trigger.col, cursor_col);
				token.starts_with(&trigger.inserted) && removed_trigger_token_ok(&token)
			};
		if !token_ok {
			self.removed_trigger = None;
			return CompletionView {
				lines,
				cursor_col,
				trigger: None,
			};
		}
		let mut view_lines = lines;
		let original_line = view_lines.get(cursor_line).cloned().unwrap_or_default();
		view_lines[cursor_line] = format!(
			"{}{}{}",
			trigger.before,
			trigger.trigger,
			skip_chars(&original_line, trigger.col)
		);
		cursor_col += char_len(&trigger.trigger);
		CompletionView {
			lines: view_lines,
			cursor_col,
			trigger: Some(trigger),
		}
	}

	fn get_best_autocomplete_match_index(items: &[AutocompleteItem], prefix: &str) -> i32 {
		if prefix.is_empty() {
			return -1;
		}
		let mut first_prefix = -1;
		for (i, item) in items.iter().enumerate() {
			if item.value == prefix {
				return i as i32;
			}
			if first_prefix == -1 && item.value.starts_with(prefix) {
				first_prefix = i as i32;
			}
		}
		first_prefix
	}

	fn try_trigger_autocomplete(&mut self, explicit_tab: bool) {
		self.request_autocomplete(AutocompleteOptions {
			force: false,
			explicit_tab,
		});
	}

	fn handle_tab_completion(&mut self) {
		if self.autocomplete_provider.is_none() {
			return;
		}
		let text = self.completion_text_before_cursor();
		if self.is_in_slash_command_name_context(&text) {
			self.request_autocomplete(AutocompleteOptions {
				force: false,
				explicit_tab: true,
			});
		} else {
			self.request_autocomplete(AutocompleteOptions {
				force: true,
				explicit_tab: true,
			});
		}
	}

	fn request_autocomplete(&mut self, options: AutocompleteOptions) {
		if self.autocomplete_provider.is_none() {
			return;
		}
		if options.force {
			let view = self.completion_view();
			if let Some(provider) = &self.autocomplete_provider {
				let should =
					provider.should_trigger_file_completion(&view.lines, self.state.cursor_line, view.cursor_col);
				if !should {
					return;
				}
			}
		}
		self.cancel_autocomplete_request();
		self.autocomplete_start_token += 1;
		let start_token = self.autocomplete_start_token;
		let debounce_ms = self.get_autocomplete_debounce_ms(options);
		if debounce_ms > 0.0 {
			self.autocomplete_debounce = Some(PendingAutocomplete {
				start_token,
				due_ms: self.autocomplete_now_ms + debounce_ms,
				options,
			});
			return;
		}
		self.start_autocomplete_request(start_token, options);
	}

	fn start_autocomplete_request(&mut self, start_token: u64, options: AutocompleteOptions) {
		if start_token != self.autocomplete_start_token || self.autocomplete_provider.is_none() {
			return;
		}
		self.autocomplete_request_id += 1;
		let request_id = self.autocomplete_request_id;
		let snapshot_text = self.get_text();
		let snapshot_line = self.state.cursor_line;
		let snapshot_col = self.state.cursor_col;
		let view = self.completion_view();
		let slot = self.autocomplete_result.clone();
		self.autocomplete_in_flight = Some(InFlightAutocomplete {
			request_id,
			start_token,
			snapshot_text,
			snapshot_line,
			snapshot_col,
			options,
		});
		let cursor_line = self.state.cursor_line;
		if let Some(provider) = &self.autocomplete_provider {
			provider.request_suggestions(
				&view.lines,
				cursor_line,
				view.cursor_col,
				options.force,
				request_id,
				Box::new(move |suggestions| {
					*slot.borrow_mut() = Some((request_id, suggestions));
				}),
			);
		}
		self.process_autocomplete_delivery();
	}

	fn process_autocomplete_delivery(&mut self) {
		let delivered = self.autocomplete_result.borrow_mut().take();
		let Some((request_id, suggestions)) = delivered else {
			return;
		};
		let Some(in_flight) = self.autocomplete_in_flight.clone() else {
			return;
		};
		if request_id != in_flight.request_id
			|| in_flight.start_token != self.autocomplete_start_token
			|| self.autocomplete_provider.is_none()
			|| self.get_text() != in_flight.snapshot_text
			|| self.state.cursor_line != in_flight.snapshot_line
			|| self.state.cursor_col != in_flight.snapshot_col
		{
			return;
		}
		self.autocomplete_in_flight = None;
		match suggestions {
			Some(suggestions) if !suggestions.items.is_empty() => {
				if in_flight.options.force && in_flight.options.explicit_tab && suggestions.items.len() == 1 {
					let item = suggestions.items[0].clone();
					self.insert_completion(&item, &suggestions.prefix);
					self.changed();
				} else {
					self.apply_autocomplete_suggestions(&suggestions, in_flight.options.force);
				}
			}
			_ => self.cancel_autocomplete(),
		}
	}

	fn apply_autocomplete_suggestions(&mut self, suggestions: &AutocompleteSuggestions, force: bool) {
		self.autocomplete_prefix = suggestions.prefix.clone();
		let view = self.completion_view();
		let line = view.lines.get(self.state.cursor_line).cloned().unwrap_or_default();
		let start = view.cursor_col as isize - char_len(&suggestions.prefix) as isize;
		self.autocomplete_token = Some(AutocompleteToken {
			line: self.state.cursor_line,
			start,
			before: slice_chars_range(&line, 0, start.max(0) as usize),
			text: slice_chars_range(&line, start.max(0) as usize, view.cursor_col),
			prefix: suggestions.prefix.clone(),
		});
		let items: Vec<SelectItem> = suggestions
			.items
			.iter()
			.map(|item| SelectItem {
				value: item.value.clone(),
				label: item.label.clone(),
				description: item.description.clone(),
			})
			.collect();
		let mut layout = SelectListLayoutOptions::default();
		if suggestions.prefix.starts_with('/') {
			layout.min_primary_column_width = Some(12);
			layout.max_primary_column_width = Some(32);
		}
		let mut list = SelectList::new(
			items,
			self.autocomplete_max_visible,
			self.select_list_theme.clone(),
			layout,
		);
		let best = Self::get_best_autocomplete_match_index(&suggestions.items, &suggestions.prefix);
		if best >= 0 {
			list.set_selected_index(best as usize);
		}
		self.autocomplete_list = Some(list);
		self.autocomplete_items = suggestions.items.clone();
		self.autocomplete_state = Some(if force {
			AutocompleteState::Force
		} else {
			AutocompleteState::Regular
		});
	}

	fn insert_completion(&mut self, item: &AutocompleteItem, prefix: &str) {
		if self.autocomplete_provider.is_none() {
			return;
		}
		self.push_undo_snapshot();
		self.last_action = None;
		let view = self.completion_view();
		let cursor_line = self.state.cursor_line;
		let result = self.autocomplete_provider.as_ref().unwrap().apply_completion(
			&view.lines,
			cursor_line,
			view.cursor_col,
			item,
			prefix,
		);
		self.state.lines = if result.lines.is_empty() {
			vec![String::new()]
		} else {
			result.lines
		};
		self.state.cursor_line = result.cursor_line.min(self.state.lines.len().saturating_sub(1));
		self.set_cursor_col(result.cursor_col);
		self.removed_trigger = None;
		let mut start = view.cursor_col as isize - char_len(prefix) as isize;
		let mut line = self.state.lines.get(cursor_line).cloned().unwrap_or_default();
		let mut cursor_col = result.cursor_col;
		let view_line = view.lines.get(cursor_line).cloned().unwrap_or_default();
		if result.cursor_line != cursor_line
			|| start < 0
			|| !line.starts_with(&slice_chars_range(&view_line, 0, start as usize))
		{
			return;
		}
		if let Some(shown) = &view.trigger
			&& shown.col < start as usize
		{
			line = format!(
				"{}{}",
				slice_chars_range(&line, 0, shown.col),
				skip_chars(&line, shown.col + char_len(&shown.trigger))
			);
			start -= char_len(&shown.trigger) as isize;
			cursor_col = cursor_col.saturating_sub(char_len(&shown.trigger));
		}
		if let Some(trigger) = &item.trigger
			&& item.value.starts_with(trigger)
			&& starts_with_at_char(&line, start as usize, trigger)
			&& cursor_col >= start as usize + char_len(trigger)
		{
			line = format!(
				"{}{}",
				slice_chars_range(&line, 0, start as usize),
				skip_chars(&line, start as usize + char_len(trigger))
			);
			cursor_col -= char_len(trigger);
			let inserted_end = cursor_col.min(start as usize + char_len(&item.value).saturating_sub(char_len(trigger)));
			self.removed_trigger = Some(RemovedTrigger {
				trigger: trigger.clone(),
				line: cursor_line,
				col: start as usize,
				before: slice_chars_range(&line, 0, start as usize),
				inserted: slice_chars_range(&line, start as usize, inserted_end),
			});
		}
		self.state.lines[cursor_line] = line;
		self.set_cursor_col(cursor_col);
	}

	fn current_autocomplete_prefix(&mut self) -> Option<String> {
		let token = self.autocomplete_token.clone()?;
		if token.start < 0 || self.state.cursor_line != token.line {
			return None;
		}
		let view = self.completion_view();
		let line = view.lines.get(token.line).cloned().unwrap_or_default();
		if view.cursor_col < token.start as usize || !line.starts_with(&token.before) {
			return None;
		}
		let text = slice_chars_range(&line, token.start as usize, view.cursor_col);
		if text == token.text {
			Some(token.prefix)
		} else {
			Some(text)
		}
	}

	fn cancel_autocomplete_request(&mut self) {
		self.autocomplete_start_token += 1;
		self.autocomplete_debounce = None;
		if let Some(in_flight) = self.autocomplete_in_flight.take()
			&& let Some(provider) = &self.autocomplete_provider
		{
			provider.cancel_request(in_flight.request_id);
		}
	}

	fn clear_autocomplete_ui(&mut self) {
		self.autocomplete_state = None;
		self.autocomplete_list = None;
		self.autocomplete_items.clear();
		self.autocomplete_prefix.clear();
		self.autocomplete_token = None;
	}

	fn cancel_autocomplete(&mut self) {
		self.cancel_autocomplete_request();
		self.clear_autocomplete_ui();
	}

	fn confirm_autocomplete(&mut self) -> ConfirmCompletionResult {
		let text_before = self.completion_text_before_cursor();
		let submits_command =
			self.autocomplete_prefix.starts_with('/') && self.is_in_slash_command_name_context(&text_before);
		let applied = self.apply_selected_completion();
		match applied {
			ApplyCompletionResult::None => ConfirmCompletionResult::None,
			ApplyCompletionResult::Stale => ConfirmCompletionResult::Applied,
			ApplyCompletionResult::Applied => {
				if submits_command {
					ConfirmCompletionResult::Submit
				} else {
					self.changed();
					ConfirmCompletionResult::Applied
				}
			}
		}
	}

	fn apply_selected_completion(&mut self) -> ApplyCompletionResult {
		if self.autocomplete_state.is_none() || self.autocomplete_list.is_none() || self.autocomplete_provider.is_none()
		{
			return ApplyCompletionResult::None;
		}
		let Some(list) = &self.autocomplete_list else {
			return ApplyCompletionResult::None;
		};
		let Some(_) = list.get_selected_item() else {
			return ApplyCompletionResult::None;
		};
		let selected_index = list.selected_index();
		let Some(item) = self.autocomplete_items.get(selected_index).cloned() else {
			return ApplyCompletionResult::None;
		};
		let prefix = self.current_autocomplete_prefix();
		if let Some(prefix) = &prefix {
			self.insert_completion(&item, prefix);
		}
		self.cancel_autocomplete();
		if prefix.is_none() {
			ApplyCompletionResult::Stale
		} else {
			ApplyCompletionResult::Applied
		}
	}

	fn update_autocomplete(&mut self) {
		if self.autocomplete_state.is_none() || self.autocomplete_provider.is_none() {
			return;
		}
		let force = self.autocomplete_state == Some(AutocompleteState::Force);
		self.request_autocomplete(AutocompleteOptions {
			force,
			explicit_tab: false,
		});
	}

	pub fn is_in_slash_command_context(&self, text_before_cursor: &str) -> bool {
		self.state.cursor_line == 0 && text_before_cursor.trim_start().starts_with('/')
	}

	pub fn is_in_slash_command_name_context(&self, text_before_cursor: &str) -> bool {
		self.is_in_slash_command_context(text_before_cursor) && !text_before_cursor.trim_start().contains(' ')
	}

	fn is_at_start_of_message(&self) -> bool {
		if self.state.cursor_line != 0 {
			return false;
		}
		let line = self
			.state
			.lines
			.get(self.state.cursor_line)
			.cloned()
			.unwrap_or_default();
		let before = slice_chars_range(&line, 0, self.state.cursor_col);
		let trimmed = before.trim();
		trimmed.is_empty() || trimmed == "/"
	}

	pub fn set_on_submit(&mut self, callback: Box<dyn FnMut(&str)>) {
		self.on_submit = Some(callback);
	}
	pub fn set_on_change(&mut self, callback: Box<dyn FnMut(&str)>) {
		self.on_change = Some(callback);
	}
	pub fn submit(&mut self) {
		self.submit_value();
	}

	pub fn get_text(&self) -> String {
		self.state.lines.join("\n")
	}
	pub fn get_lines(&self) -> Vec<String> {
		self.state.lines.clone()
	}
	pub fn get_cursor(&self) -> (usize, usize) {
		(self.state.cursor_line, self.state.cursor_col)
	}
	pub fn get_expanded_text(&self) -> String {
		self.expand_paste_markers(&self.state.lines.join("\n"))
	}

	pub fn add_to_history(&mut self, text: &str) {
		let trimmed = text.trim();
		if trimmed.is_empty() {
			return;
		}
		if let Some(existing) = self.history.iter().position(|entry| entry == trimmed) {
			self.history.remove(existing);
		}
		self.history.insert(0, trimmed.to_string());
		if self.history.len() > 100 {
			self.history.pop();
		}
	}

	pub fn set_text(&mut self, text: &str) {
		self.cancel_autocomplete();
		self.last_action = None;
		self.exit_history_browsing();
		let normalized = Self::normalize_text(text);
		if self.get_text() != normalized {
			self.push_undo_snapshot();
		}
		self.pastes.clear();
		self.paste_counter = 0;
		self.set_text_internal(&normalized, false);
	}

	fn set_text_internal(&mut self, text: &str, place_start: bool) {
		self.removed_trigger = None;
		let lines: Vec<String> = text.split('\n').map(|s| s.to_string()).collect();
		self.state.lines = if lines.is_empty() { vec![String::new()] } else { lines };
		self.state.cursor_line = if place_start { 0 } else { self.state.lines.len() - 1 };
		let cursor_col = if place_start {
			0
		} else {
			char_len(&self.state.lines[self.state.cursor_line])
		};
		self.set_cursor_col(cursor_col);
		self.scroll_offset = 0;
		let current = self.get_text();
		if let Some(callback) = &mut self.on_change {
			callback(&current);
		}
	}

	pub fn insert_text_at_cursor(&mut self, text: &str) {
		if text.is_empty() {
			return;
		}
		self.cancel_autocomplete();
		self.push_undo_snapshot();
		self.last_action = None;
		self.exit_history_browsing();
		self.insert_text_at_cursor_internal(text);
	}

	fn normalize_text(text: &str) -> String {
		text.replace("\r\n", "\n").replace('\r', "\n").replace('\t', "    ")
	}

	fn changed(&mut self) {
		let current = self.get_text();
		if let Some(callback) = &mut self.on_change {
			callback(&current);
		}
	}

	fn valid_paste_ids(&self) -> Vec<u32> {
		self.pastes.keys().copied().collect()
	}

	fn segments(&self, text: &str) -> Vec<Segment> {
		segment_text(text, &self.valid_paste_ids())
	}

	fn push_undo_snapshot(&mut self) {
		self.undo.push(&EditorSnapshot {
			state: self.state.clone(),
			pastes: self.pastes.clone(),
			paste_counter: self.paste_counter,
		});
	}

	fn undo(&mut self) {
		self.exit_history_browsing();
		if let Some(snapshot) = self.undo.pop() {
			self.state = snapshot.state;
			self.pastes = snapshot.pastes;
			self.paste_counter = snapshot.paste_counter;
			self.removed_trigger = None;
			self.last_action = None;
			self.preferred_visual_col = None;
			self.changed();
		}
	}

	fn insert_text_at_cursor_internal(&mut self, text: &str) {
		if text.is_empty() {
			return;
		}
		let normalized = Self::normalize_text(text);
		let inserted_lines: Vec<String> = normalized.split('\n').map(|s| s.to_string()).collect();
		let current_line = self.state.lines[self.state.cursor_line].clone();
		let before = take_chars(&current_line, self.state.cursor_col);
		let after = skip_chars(&current_line, self.state.cursor_col);
		if inserted_lines.len() == 1 {
			self.state.lines[self.state.cursor_line] = format!("{}{}{}", before, normalized, after);
			self.set_cursor_col(self.state.cursor_col + char_len(&normalized));
		} else {
			let last_line = inserted_lines.last().cloned().unwrap_or_default();
			let mut new_lines: Vec<String> = self.state.lines[..self.state.cursor_line].to_vec();
			new_lines.push(format!("{}{}", before, inserted_lines[0]));
			for line in &inserted_lines[1..inserted_lines.len() - 1] {
				new_lines.push(line.clone());
			}
			new_lines.push(format!("{}{}", last_line, after));
			new_lines.extend_from_slice(&self.state.lines[self.state.cursor_line + 1..]);
			self.state.lines = new_lines;
			self.state.cursor_line += inserted_lines.len() - 1;
			self.set_cursor_col(char_len(&last_line));
		}
		self.changed();
	}

	fn insert_character(&mut self, ch: &str, skip_coalescing: bool) {
		self.exit_history_browsing();
		if !skip_coalescing {
			let whitespace = ch.chars().all(is_whitespace_char);
			if whitespace || self.last_action != Some(LastAction::TypeWord) {
				self.push_undo_snapshot();
			}
			self.last_action = Some(LastAction::TypeWord);
		}
		let line = self.state.lines[self.state.cursor_line].clone();
		let before = take_chars(&line, self.state.cursor_col);
		let after = skip_chars(&line, self.state.cursor_col);
		self.state.lines[self.state.cursor_line] = format!("{}{}{}", before, ch, after);
		self.set_cursor_col(self.state.cursor_col + char_len(ch));
		self.changed();
		if self.autocomplete_state.is_none() {
			if ch == "/" && self.is_at_start_of_message() {
				self.try_trigger_autocomplete(false);
			} else if self.autocomplete_trigger_characters.iter().any(|t| t == ch) {
				if self.is_in_trigger_context() {
					self.try_trigger_autocomplete(false);
				}
			} else if ch.chars().all(|c| c.is_ascii_alphanumeric() || ".-_".contains(c)) || ch.chars().any(is_cjk_break)
			{
				let text_before = self.completion_text_before_cursor();
				if self.is_in_slash_command_context(&text_before) || self.is_in_trigger_context() {
					self.try_trigger_autocomplete(false);
				}
			}
		} else {
			self.update_autocomplete();
		}
	}

	fn expand_paste_markers(&self, text: &str) -> String {
		let mut result = text.to_string();
		for (id, content) in &self.pastes {
			let marker = format!("[paste #{}", id);
			if let Some(index) = result.find(&marker) {
				// Replace all markers for this id by scanning.
				let mut output = String::new();
				let mut rest = result.as_str();
				while let Some(pos) = rest.find(&marker) {
					output.push_str(&rest[..pos]);
					let after = &rest[pos..];
					if let Some(close) = after.find(']') {
						output.push_str(content);
						rest = &after[close + 1..];
					} else {
						output.push_str(after);
						rest = "";
						break;
					}
				}
				output.push_str(rest);
				result = output;
				let _ = index;
			}
		}
		result
	}

	fn handle_paste(&mut self, pasted_text: &str) {
		self.cancel_autocomplete();
		self.exit_history_browsing();
		self.last_action = None;
		self.push_undo_snapshot();
		let decoded = decode_paste_ctrl_letters(pasted_text);
		let clean = Self::normalize_text(&decoded);
		let mut filtered: String = clean.chars().filter(|c| *c == '\n' || (*c as u32) >= 32).collect();
		if filtered.starts_with('/') || filtered.starts_with('~') || filtered.starts_with('.') {
			let line = self.state.lines[self.state.cursor_line].clone();
			if self.state.cursor_col > 0 {
				let before_char = take_chars(&line, self.state.cursor_col).chars().last();
				if before_char.map(|c| c.is_alphanumeric() || c == '_').unwrap_or(false) {
					filtered = format!(" {}", filtered);
				}
			}
		}
		let pasted_lines = filtered.split('\n').count();
		let total_chars = char_len(&filtered);
		if pasted_lines > 10 || total_chars > 1000 {
			self.paste_counter += 1;
			let paste_id = self.paste_counter;
			self.pastes.insert(paste_id, filtered.clone());
			let marker = if pasted_lines > 10 {
				format!("[paste #{} +{} lines]", paste_id, pasted_lines)
			} else {
				format!("[paste #{} {} chars]", paste_id, total_chars)
			};
			self.insert_text_at_cursor_internal(&marker);
			return;
		}
		self.insert_text_at_cursor_internal(&filtered);
	}

	fn set_cursor_col(&mut self, col: usize) {
		self.state.cursor_col = col;
		self.preferred_visual_col = None;
		self.snapped_from_cursor_col = None;
	}

	fn exit_history_browsing(&mut self) {
		self.history_index = -1;
		self.history_draft = None;
	}

	fn is_editor_empty(&self) -> bool {
		self.state.lines.len() == 1 && self.state.lines[0].is_empty()
	}

	fn navigate_history(&mut self, direction: i32) {
		self.last_action = None;
		if self.history.is_empty() {
			return;
		}
		let new_index = self.history_index - direction as isize;
		if new_index < -1 || new_index >= self.history.len() as isize {
			return;
		}
		if self.history_index == -1 && new_index >= 0 {
			self.push_undo_snapshot();
			self.history_draft = Some(self.state.clone());
		}
		self.history_index = new_index;
		if self.history_index == -1 {
			if let Some(draft) = self.history_draft.take() {
				self.state = draft;
				self.preferred_visual_col = None;
				self.snapped_from_cursor_col = None;
				self.scroll_offset = 0;
				self.changed();
			} else {
				self.set_text_internal("", false);
			}
		} else {
			let text = self.history[self.history_index as usize].clone();
			self.set_text_internal(&text, direction == -1);
		}
	}

	fn get_visual_layout(&mut self, width: usize) -> Rc<VisualLayout> {
		let width = width.max(1);
		let lines = if self.state.lines.is_empty() {
			vec![String::new()]
		} else {
			self.state.lines.clone()
		};
		let paste_ids = self.valid_paste_ids();
		if let Some(previous) = &self.visual_layout
			&& previous.width == width
			&& previous.lines == lines
			&& previous.vpaste_ids == paste_ids
		{
			return previous.clone();
		}
		let mut chunks: BTreeMap<String, Vec<TextChunk>> = BTreeMap::new();
		let mut rows = Vec::new();
		let mut first_rows = Vec::new();
		for (index, line) in lines.iter().enumerate() {
			let line_chunks = if let Some(existing) = chunks.get(line) {
				existing.clone()
			} else if visible_width(line) <= width {
				vec![TextChunk {
					text: line.clone(),
					start_index: 0,
					end_index: char_len(line),
				}]
			} else {
				let segments = self.segments(line);
				wrap_segments(line, width, &segments, &paste_ids)
			};
			chunks.insert(line.clone(), line_chunks.clone());
			first_rows.push(rows.len());
			for chunk in line_chunks {
				rows.push(VisualLine {
					logical_line: index,
					start_col: chunk.start_index,
					length: chunk.end_index.saturating_sub(chunk.start_index),
					text: chunk.text,
				});
			}
		}
		let layout = VisualLayout {
			width,
			lines,
			vpaste_ids: paste_ids,
			rows,
			first_rows,
		};
		let layout = Rc::new(layout);
		self.visual_layout = Some(layout.clone());
		layout
	}

	fn find_visual_line_at(layout: &VisualLayout, line: usize, col: usize) -> usize {
		let rows = &layout.rows;
		let Some(&first) = layout.first_rows.get(line) else {
			return rows.len().saturating_sub(1);
		};
		let mut row = first;
		while row + 1 < rows.len() && rows[row + 1].logical_line == line && rows[row + 1].start_col <= col {
			row += 1;
		}
		row
	}

	fn find_current_visual_line(&mut self, width: usize) -> (Rc<VisualLayout>, usize) {
		let layout = self.get_visual_layout(width);
		let current = Self::find_visual_line_at(&layout, self.state.cursor_line, self.state.cursor_col);
		(layout, current)
	}

	fn compute_vertical_move_column(
		&mut self,
		current_visual_col: usize,
		source_max: usize,
		target_max: usize,
	) -> usize {
		let has_preferred = self.preferred_visual_col.is_some();
		let cursor_in_middle = current_visual_col < source_max;
		let target_too_short = target_max < current_visual_col;
		if !has_preferred || cursor_in_middle {
			if target_too_short {
				self.preferred_visual_col = Some(current_visual_col);
				return target_max;
			}
			self.preferred_visual_col = None;
			return current_visual_col;
		}
		let preferred = self.preferred_visual_col.unwrap();
		let target_cant_fit_preferred = target_max < preferred;
		if target_too_short || target_cant_fit_preferred {
			return target_max;
		}
		self.preferred_visual_col = None;
		preferred
	}

	fn move_to_visual_line(&mut self, layout: &VisualLayout, current_visual_line: usize, target_visual_line: usize) {
		let Some(current_vl) = layout.rows.get(current_visual_line) else {
			return;
		};
		let Some(target_vl) = layout.rows.get(target_visual_line) else {
			return;
		};
		let current_visual_col = if let Some(snapped) = self.snapped_from_cursor_col {
			let vl_index = Self::find_visual_line_at(layout, current_vl.logical_line, snapped);
			snapped.saturating_sub(layout.rows.get(vl_index).map(|r| r.start_col).unwrap_or(0))
		} else {
			self.state.cursor_col.saturating_sub(current_vl.start_col)
		};
		let is_last_source = current_visual_line == layout.rows.len() - 1
			|| layout.rows[current_visual_line + 1].logical_line != current_vl.logical_line;
		let source_max = if is_last_source {
			current_vl.length
		} else {
			current_vl.length.saturating_sub(1)
		};
		let is_last_target = target_visual_line == layout.rows.len() - 1
			|| layout.rows[target_visual_line + 1].logical_line != target_vl.logical_line;
		let target_max = if is_last_target {
			target_vl.length
		} else {
			target_vl.length.saturating_sub(1)
		};
		let move_to_visual_col = self.compute_vertical_move_column(current_visual_col, source_max, target_max);
		self.state.cursor_line = target_vl.logical_line;
		let target_col = target_vl.start_col + move_to_visual_col;
		let line_len = char_len(&self.state.lines[target_vl.logical_line]);
		self.state.cursor_col = target_col.min(line_len);
		// Snap to paste-marker boundaries.
		let line = self.state.lines[target_vl.logical_line].clone();
		for segment in self.segments(&line) {
			if segment.index > self.state.cursor_col {
				break;
			}
			if char_len(&segment.text) <= 1 {
				continue;
			}
			if self.state.cursor_col < segment.index + char_len(&segment.text) {
				let is_continuation = segment.index < target_vl.start_col;
				let is_moving_down = target_visual_line > current_visual_line;
				if is_continuation && is_moving_down {
					let segment_end = segment.index + char_len(&segment.text);
					let mut next = target_visual_line + 1;
					while next < layout.rows.len()
						&& layout.rows[next].logical_line == target_vl.logical_line
						&& layout.rows[next].start_col < segment_end
					{
						next += 1;
					}
					if next < layout.rows.len() {
						self.move_to_visual_line(layout, current_visual_line, next);
						return;
					}
				}
				self.snapped_from_cursor_col = Some(self.state.cursor_col);
				self.state.cursor_col = segment.index;
				return;
			}
		}
		self.snapped_from_cursor_col = None;
	}

	fn move_cursor(&mut self, delta_line: i32, delta_col: i32) {
		self.last_action = None;
		let (layout, current_visual_line) = self.find_current_visual_line(self.last_width);
		if delta_line != 0 {
			let target = current_visual_line as i32 + delta_line;
			if target >= 0 && (target as usize) < layout.rows.len() {
				self.move_to_visual_line(&layout, current_visual_line, target as usize);
			}
		}
		if delta_col != 0 {
			let line = self.state.lines[self.state.cursor_line].clone();
			if delta_col > 0 {
				if self.state.cursor_col < char_len(&line) {
					let after = skip_chars(&line, self.state.cursor_col);
					let valid_ids = self.valid_paste_ids();
					let len = segment_text(&after, &valid_ids)
						.first()
						.map(|segment| char_len(&segment.text))
						.unwrap_or(1);
					self.set_cursor_col(self.state.cursor_col + len);
				} else if self.state.cursor_line < self.state.lines.len() - 1 {
					self.state.cursor_line += 1;
					self.set_cursor_col(0);
				} else if let Some(vl) = layout.rows.get(current_visual_line) {
					self.preferred_visual_col = Some(self.state.cursor_col.saturating_sub(vl.start_col));
				}
			} else if self.state.cursor_col > 0 {
				let before = take_chars(&line, self.state.cursor_col);
				let valid_ids = self.valid_paste_ids();
				let len = segment_text(&before, &valid_ids)
					.last()
					.map(|segment| char_len(&segment.text))
					.unwrap_or(1);
				self.set_cursor_col(self.state.cursor_col - len);
			} else if self.state.cursor_line > 0 {
				self.state.cursor_line -= 1;
				let prev_len = char_len(&self.state.lines[self.state.cursor_line]);
				self.set_cursor_col(prev_len);
			}
		}
		if self.autocomplete_state.is_some() {
			self.update_autocomplete();
		}
	}

	fn page_scroll(&mut self, direction: i32) {
		self.last_action = None;
		let page_size = (self.terminal_rows as f64 * 0.3).floor().max(5.0) as i32;
		let (layout, current) = self.find_current_visual_line(self.last_width);
		let target =
			(current as i32 + direction * page_size).clamp(0, layout.rows.len().saturating_sub(1) as i32) as usize;
		self.move_to_visual_line(&layout, current, target);
	}

	fn move_to_line_start(&mut self) {
		self.last_action = None;
		self.set_cursor_col(0);
	}
	fn move_to_line_end(&mut self) {
		self.last_action = None;
		let len = char_len(&self.state.lines[self.state.cursor_line]);
		self.set_cursor_col(len);
	}

	fn add_new_line(&mut self) {
		self.cancel_autocomplete();
		self.exit_history_browsing();
		self.last_action = None;
		self.push_undo_snapshot();
		let line = self.state.lines[self.state.cursor_line].clone();
		let before = take_chars(&line, self.state.cursor_col);
		let after = skip_chars(&line, self.state.cursor_col);
		self.state.lines[self.state.cursor_line] = before;
		self.state.lines.insert(self.state.cursor_line + 1, after);
		self.state.cursor_line += 1;
		self.set_cursor_col(0);
		self.changed();
	}

	fn submit_value(&mut self) {
		self.cancel_autocomplete();
		self.removed_trigger = None;
		self.exit_history_browsing();
		let result = self
			.expand_paste_markers(&self.state.lines.join("\n"))
			.trim()
			.to_string();
		self.state = EditorState {
			lines: vec![String::new()],
			cursor_line: 0,
			cursor_col: 0,
		};
		self.visual_layout = None;
		self.pastes.clear();
		self.paste_counter = 0;
		self.scroll_offset = 0;
		self.undo.clear();
		self.last_action = None;
		self.changed();
		if let Some(callback) = &mut self.on_submit {
			callback(&result);
		}
	}

	fn handle_backspace(&mut self) {
		self.exit_history_browsing();
		self.last_action = None;
		if self.state.cursor_col > 0 {
			self.push_undo_snapshot();
			let line = self.state.lines[self.state.cursor_line].clone();
			let before = take_chars(&line, self.state.cursor_col);
			let segments = self.segments(&before);
			let last_segment = segments.last().cloned();
			let grapheme_len = last_segment.as_ref().map(|s| char_len(&s.text)).unwrap_or(1);
			if let Some(seg) = &last_segment
				&& is_paste_marker(&seg.text, &self.valid_paste_ids())
			{
				let inner = &seg.text[8..seg.text.len() - 1];
				let id: u32 = inner.split(' ').next().unwrap_or("0").parse().unwrap_or(0);
				self.pastes.remove(&id);
				self.paste_counter = self.paste_counter.saturating_sub(1);
				let higher: Vec<u32> = self.pastes.keys().copied().filter(|k| *k > id).collect();
				for old in higher {
					if let Some(content) = self.pastes.remove(&old) {
						self.pastes.insert(old - 1, content);
					}
				}
				// Renumber markers in all lines.
				let lines = self.state.lines.clone();
				self.state.lines = lines.iter().map(|line| renumber_paste_markers(line, id)).collect();
			}
			let line2 = self.state.lines[self.state.cursor_line].clone();
			let prefix = take_chars(&line2, self.state.cursor_col - grapheme_len);
			let suffix = skip_chars(&line2, self.state.cursor_col);
			self.state.lines[self.state.cursor_line] = format!("{}{}", prefix, suffix);
			self.set_cursor_col(self.state.cursor_col - grapheme_len);
		} else if self.state.cursor_line > 0 {
			self.push_undo_snapshot();
			let current = self.state.lines.remove(self.state.cursor_line);
			let prev_len = char_len(&self.state.lines[self.state.cursor_line - 1]);
			self.state.lines[self.state.cursor_line - 1].push_str(&current);
			self.state.cursor_line -= 1;
			self.set_cursor_col(prev_len);
		}
		self.changed();
		if self.autocomplete_state.is_some() {
			self.update_autocomplete();
		} else {
			let text_before = self.completion_text_before_cursor();
			if self.is_in_slash_command_context(&text_before) || self.is_in_trigger_context() {
				self.try_trigger_autocomplete(false);
			}
		}
	}

	fn delete_forward(&mut self) {
		self.exit_history_browsing();
		self.last_action = None;
		let line = self.state.lines[self.state.cursor_line].clone();
		if self.state.cursor_col < char_len(&line) {
			self.push_undo_snapshot();
			let after = skip_chars(&line, self.state.cursor_col);
			let valid_ids = self.valid_paste_ids();
			let len = segment_text(&after, &valid_ids)
				.first()
				.map(|segment| char_len(&segment.text))
				.unwrap_or(1);
			let prefix = take_chars(&line, self.state.cursor_col);
			let suffix = skip_chars(&line, self.state.cursor_col + len);
			self.state.lines[self.state.cursor_line] = format!("{}{}", prefix, suffix);
		} else if self.state.cursor_line < self.state.lines.len() - 1 {
			self.push_undo_snapshot();
			let next = self.state.lines.remove(self.state.cursor_line + 1);
			self.state.lines[self.state.cursor_line].push_str(&next);
		}
		self.changed();
		if self.autocomplete_state.is_some() {
			self.update_autocomplete();
		} else {
			let text_before = self.completion_text_before_cursor();
			if self.is_in_slash_command_context(&text_before) || self.is_in_trigger_context() {
				self.try_trigger_autocomplete(false);
			}
		}
	}

	fn delete_to_start_of_line(&mut self) {
		self.exit_history_browsing();
		let line = self.state.lines[self.state.cursor_line].clone();
		if self.state.cursor_col > 0 {
			self.push_undo_snapshot();
			let deleted = take_chars(&line, self.state.cursor_col);
			self.kill_ring
				.push(&deleted, true, self.last_action == Some(LastAction::Kill));
			self.last_action = Some(LastAction::Kill);
			self.state.lines[self.state.cursor_line] = skip_chars(&line, self.state.cursor_col);
			self.set_cursor_col(0);
		} else if self.state.cursor_line > 0 {
			self.push_undo_snapshot();
			self.kill_ring
				.push("\n", true, self.last_action == Some(LastAction::Kill));
			self.last_action = Some(LastAction::Kill);
			let prev_len = char_len(&self.state.lines[self.state.cursor_line - 1]);
			let current = self.state.lines.remove(self.state.cursor_line);
			self.state.lines[self.state.cursor_line - 1].push_str(&current);
			self.state.cursor_line -= 1;
			self.set_cursor_col(prev_len);
		}
		self.changed();
	}

	fn delete_to_end_of_line(&mut self) {
		self.exit_history_browsing();
		let line = self.state.lines[self.state.cursor_line].clone();
		if self.state.cursor_col < char_len(&line) {
			self.push_undo_snapshot();
			let deleted = skip_chars(&line, self.state.cursor_col);
			self.kill_ring
				.push(&deleted, false, self.last_action == Some(LastAction::Kill));
			self.last_action = Some(LastAction::Kill);
			self.state.lines[self.state.cursor_line] = take_chars(&line, self.state.cursor_col);
		} else if self.state.cursor_line < self.state.lines.len() - 1 {
			self.push_undo_snapshot();
			self.kill_ring
				.push("\n", false, self.last_action == Some(LastAction::Kill));
			self.last_action = Some(LastAction::Kill);
			let next = self.state.lines.remove(self.state.cursor_line + 1);
			self.state.lines[self.state.cursor_line].push_str(&next);
		}
		self.changed();
	}

	fn delete_word_backwards(&mut self) {
		self.exit_history_browsing();
		let line = self.state.lines[self.state.cursor_line].clone();
		if self.state.cursor_col == 0 {
			if self.state.cursor_line > 0 {
				self.push_undo_snapshot();
				self.kill_ring
					.push("\n", true, self.last_action == Some(LastAction::Kill));
				self.last_action = Some(LastAction::Kill);
				let prev_len = char_len(&self.state.lines[self.state.cursor_line - 1]);
				let current = self.state.lines.remove(self.state.cursor_line);
				self.state.lines[self.state.cursor_line - 1].push_str(&current);
				self.state.cursor_line -= 1;
				self.set_cursor_col(prev_len);
				self.changed();
			}
			return;
		}
		self.push_undo_snapshot();
		let was_kill = self.last_action == Some(LastAction::Kill);
		let valid_ids = self.valid_paste_ids();
		let target = find_word_backward_marked(&line, self.state.cursor_col, &valid_ids);
		let deleted = take_chars(&skip_chars(&line, target), self.state.cursor_col - target);
		self.kill_ring.push(&deleted, true, was_kill);
		self.last_action = Some(LastAction::Kill);
		self.state.lines[self.state.cursor_line] = format!(
			"{}{}",
			take_chars(&line, target),
			skip_chars(&line, self.state.cursor_col)
		);
		self.set_cursor_col(target);
		self.changed();
	}

	fn delete_word_forward(&mut self) {
		self.exit_history_browsing();
		let line = self.state.lines[self.state.cursor_line].clone();
		if self.state.cursor_col >= char_len(&line) {
			if self.state.cursor_line < self.state.lines.len() - 1 {
				self.push_undo_snapshot();
				self.kill_ring
					.push("\n", false, self.last_action == Some(LastAction::Kill));
				self.last_action = Some(LastAction::Kill);
				let next = self.state.lines.remove(self.state.cursor_line + 1);
				self.state.lines[self.state.cursor_line].push_str(&next);
				self.changed();
			}
			return;
		}
		self.push_undo_snapshot();
		let was_kill = self.last_action == Some(LastAction::Kill);
		let valid_ids = self.valid_paste_ids();
		let target = find_word_forward_marked(&line, self.state.cursor_col, &valid_ids);
		let deleted = take_chars(
			&skip_chars(&line, self.state.cursor_col),
			target - self.state.cursor_col,
		);
		self.kill_ring.push(&deleted, false, was_kill);
		self.last_action = Some(LastAction::Kill);
		self.state.lines[self.state.cursor_line] = format!(
			"{}{}",
			take_chars(&line, self.state.cursor_col),
			skip_chars(&line, target)
		);
		self.changed();
	}

	fn insert_yanked_text(&mut self, text: &str) {
		self.exit_history_browsing();
		let lines: Vec<String> = text.split('\n').map(|s| s.to_string()).collect();
		if lines.len() == 1 {
			let current = self.state.lines[self.state.cursor_line].clone();
			let before = take_chars(&current, self.state.cursor_col);
			let after = skip_chars(&current, self.state.cursor_col);
			self.state.lines[self.state.cursor_line] = format!("{}{}{}", before, text, after);
			self.set_cursor_col(self.state.cursor_col + char_len(text));
		} else {
			let current = self.state.lines[self.state.cursor_line].clone();
			let before = take_chars(&current, self.state.cursor_col);
			let after = skip_chars(&current, self.state.cursor_col);
			let last_line = lines.last().cloned().unwrap_or_default();
			let mut new_lines: Vec<String> = self.state.lines[..self.state.cursor_line].to_vec();
			new_lines.push(format!("{}{}", before, lines[0]));
			for line in &lines[1..lines.len() - 1] {
				new_lines.push(line.clone());
			}
			let last_index = self.state.cursor_line + lines.len() - 1;
			new_lines.push(format!("{}{}", last_line, after));
			new_lines.extend_from_slice(&self.state.lines[self.state.cursor_line + 1..]);
			self.state.lines = new_lines;
			self.state.cursor_line = last_index;
			self.set_cursor_col(char_len(&last_line));
		}
		self.changed();
	}

	fn delete_yanked_text(&mut self) {
		let Some(yanked) = self.kill_ring.peek().map(|s| s.to_string()) else {
			return;
		};
		let yank_lines: Vec<String> = yanked.split('\n').map(|s| s.to_string()).collect();
		if yank_lines.len() == 1 {
			let line = self.state.lines[self.state.cursor_line].clone();
			let delete_len = char_len(&yanked);
			let before = take_chars(&line, self.state.cursor_col.saturating_sub(delete_len));
			let after = skip_chars(&line, self.state.cursor_col);
			self.state.lines[self.state.cursor_line] = format!("{}{}", before, after);
			self.set_cursor_col(self.state.cursor_col - delete_len);
		} else {
			let start_line = self.state.cursor_line.saturating_sub(yank_lines.len() - 1);
			let start_len = char_len(&self.state.lines[start_line]);
			let first_len = char_len(&yank_lines[0]);
			let start_col = start_len.saturating_sub(first_len);
			let after_cursor = skip_chars(&self.state.lines[self.state.cursor_line], self.state.cursor_col);
			let before_yank = take_chars(&self.state.lines[start_line], start_col);
			let replacement = format!("{}{}", before_yank, after_cursor);
			let remove_count = yank_lines.len().min(self.state.lines.len() - start_line);
			self.state
				.lines
				.splice(start_line..start_line + remove_count, [replacement]);
			self.state.cursor_line = start_line;
			self.set_cursor_col(start_col);
		}
		self.changed();
	}

	fn yank(&mut self) {
		if self.kill_ring.is_empty() {
			return;
		}
		self.push_undo_snapshot();
		let text = self.kill_ring.peek().unwrap_or("").to_string();
		self.insert_yanked_text(&text);
		self.last_action = Some(LastAction::Yank);
	}

	fn yank_pop(&mut self) {
		if self.last_action != Some(LastAction::Yank) || self.kill_ring.len() <= 1 {
			return;
		}
		self.push_undo_snapshot();
		self.delete_yanked_text();
		self.kill_ring.rotate();
		let text = self.kill_ring.peek().unwrap_or("").to_string();
		self.insert_yanked_text(&text);
		self.last_action = Some(LastAction::Yank);
	}

	fn jump_to_char(&mut self, ch: char, direction: JumpMode) {
		self.last_action = None;
		let forward = direction == JumpMode::Forward;
		let line_count = self.state.lines.len();
		let start_line = self.state.cursor_line;
		let mut line_idx = start_line as i32;
		loop {
			if forward {
				if line_idx as usize >= line_count {
					break;
				}
			} else if line_idx < 0 {
				break;
			}
			let line_index = line_idx as usize;
			let line = self.state.lines[line_index].clone();
			let is_current = line_index == start_line;
			let found = if forward {
				let chars: Vec<char> = line.chars().collect();
				let start = if is_current { self.state.cursor_col + 1 } else { 0 };
				chars
					.iter()
					.skip(start)
					.position(|c| *c == ch)
					.map(|offset| start + offset)
			} else {
				let chars: Vec<char> = line.chars().collect();
				let end = if is_current { self.state.cursor_col } else { chars.len() };
				if end == 0 {
					None
				} else {
					chars[..end].iter().rposition(|c| *c == ch)
				}
			};
			if let Some(col) = found {
				self.state.cursor_line = line_index;
				self.set_cursor_col(col);
				return;
			}
			line_idx += if forward { 1 } else { -1 };
		}
	}

	fn handle_input_impl(&mut self, mut data: String) {
		let kb = get_keybindings();
		if let Some(mode) = self.jump_mode {
			if kb.matches(&data, "tui.editor.jumpForward") || kb.matches(&data, "tui.editor.jumpBackward") {
				self.jump_mode = None;
				return;
			}
			let printable = decode_printable_key(&data).or_else(|| {
				if data.chars().next().map(|c| (c as u32) >= 32).unwrap_or(false) {
					Some(data.clone())
				} else {
					None
				}
			});
			if let Some(printable) = printable {
				self.jump_mode = None;
				if let Some(ch) = printable.chars().next() {
					self.jump_to_char(ch, mode);
				}
				return;
			}
			self.jump_mode = None;
		}
		if data.contains("\x1b[200~") {
			self.is_in_paste = true;
			self.paste_buffer.clear();
			data = data.replace("\x1b[200~", "");
		}
		if self.is_in_paste {
			self.paste_buffer.push_str(&data);
			if let Some(end_index) = self.paste_buffer.find("\x1b[201~") {
				let paste_content = self.paste_buffer[..end_index].to_string();
				if !paste_content.is_empty() {
					self.handle_paste(&paste_content);
				}
				self.is_in_paste = false;
				let remaining = self.paste_buffer[end_index + 6..].to_string();
				self.paste_buffer.clear();
				if !remaining.is_empty() {
					self.handle_input_impl(remaining);
				}
			}
			return;
		}
		if kb.matches(&data, "tui.input.copy") {
			return;
		}
		if kb.matches(&data, "tui.editor.undo") {
			self.undo();
			return;
		}
		if self.autocomplete_state.is_some() && self.autocomplete_list.is_some() {
			if kb.matches(&data, "tui.select.cancel") {
				self.cancel_autocomplete();
				return;
			}
			if kb.matches(&data, "tui.select.up")
				|| kb.matches(&data, "tui.select.down")
				|| kb.matches(&data, "tui.select.pageUp")
				|| kb.matches(&data, "tui.select.pageDown")
			{
				if let Some(list) = &mut self.autocomplete_list {
					list.handle_input(&data);
				}
				return;
			}
			if kb.matches(&data, "tui.input.tab") {
				if self.apply_selected_completion() == ApplyCompletionResult::Applied {
					self.changed();
				}
				return;
			}
			if kb.matches(&data, "tui.select.confirm") {
				match self.confirm_autocomplete() {
					ConfirmCompletionResult::Applied => return,
					ConfirmCompletionResult::None | ConfirmCompletionResult::Submit => {}
				}
			}
		}
		if kb.matches(&data, "tui.input.tab") && self.autocomplete_state.is_none() {
			self.handle_tab_completion();
			return;
		}
		if kb.matches(&data, "tui.editor.deleteToLineEnd") {
			self.delete_to_end_of_line();
			return;
		}
		if kb.matches(&data, "tui.editor.deleteToLineStart") {
			self.delete_to_start_of_line();
			return;
		}
		if kb.matches(&data, "tui.editor.deleteWordBackward") {
			self.delete_word_backwards();
			return;
		}
		if kb.matches(&data, "tui.editor.deleteWordForward") {
			self.delete_word_forward();
			return;
		}
		if kb.matches(&data, "tui.editor.deleteCharBackward") {
			self.handle_backspace();
			return;
		}
		if kb.matches(&data, "tui.editor.deleteCharForward") {
			self.delete_forward();
			return;
		}
		if kb.matches(&data, "tui.editor.yank") {
			self.yank();
			return;
		}
		if kb.matches(&data, "tui.editor.yankPop") {
			self.yank_pop();
			return;
		}
		if kb.matches(&data, "tui.editor.historyPrevious") {
			self.navigate_history(-1);
			return;
		}
		if kb.matches(&data, "tui.editor.historyNext") {
			self.navigate_history(1);
			return;
		}
		if kb.matches(&data, "tui.editor.cursorLineStart") {
			self.move_to_line_start();
			return;
		}
		if kb.matches(&data, "tui.editor.cursorLineEnd") {
			self.move_to_line_end();
			return;
		}
		if kb.matches(&data, "tui.editor.cursorWordLeft") {
			self.last_action = None;
			let line = self.state.lines[self.state.cursor_line].clone();
			if self.state.cursor_col == 0 {
				if self.state.cursor_line > 0 {
					self.state.cursor_line -= 1;
					let len = char_len(&self.state.lines[self.state.cursor_line]);
					self.set_cursor_col(len);
				}
			} else {
				let valid_ids = self.valid_paste_ids();
				let col = find_word_backward_marked(&line, self.state.cursor_col, &valid_ids);
				self.set_cursor_col(col);
			}
			return;
		}
		if kb.matches(&data, "tui.editor.cursorWordRight") {
			self.last_action = None;
			let line = self.state.lines[self.state.cursor_line].clone();
			if self.state.cursor_col >= char_len(&line) {
				if self.state.cursor_line < self.state.lines.len() - 1 {
					self.state.cursor_line += 1;
					self.set_cursor_col(0);
				}
			} else {
				let valid_ids = self.valid_paste_ids();
				let col = find_word_forward_marked(&line, self.state.cursor_col, &valid_ids);
				self.set_cursor_col(col);
			}
			return;
		}
		let is_newline = kb.matches(&data, "tui.input.newLine")
			|| (data.starts_with('\n') && data.len() > 1)
			|| data == "\x1b\r"
			|| data == "\x1b[13;2~"
			|| (data.len() > 1 && data.contains('\x1b') && data.contains('\r'))
			|| data == "\n";
		if is_newline {
			self.add_new_line();
			return;
		}
		if kb.matches(&data, "tui.input.submit") {
			if self.disable_submit {
				return;
			}
			let line = self.state.lines[self.state.cursor_line].clone();
			let before = take_chars(&line, self.state.cursor_col);
			if self.state.cursor_col > 0 && before.ends_with('\\') {
				self.handle_backspace();
				self.add_new_line();
				return;
			}
			self.submit_value();
			return;
		}
		if kb.matches(&data, "tui.editor.cursorUp") {
			let (layout, current) = self.find_current_visual_line(self.last_width);
			let on_first = current == 0;
			if on_first && (self.is_editor_empty() || self.history_index > -1 || self.state.cursor_col == 0) {
				self.navigate_history(-1);
			} else if on_first {
				self.move_to_line_start();
			} else {
				let _ = layout;
				self.move_cursor(-1, 0);
			}
			return;
		}
		if kb.matches(&data, "tui.editor.cursorDown") {
			let (layout, current) = self.find_current_visual_line(self.last_width);
			let on_last = current == layout.rows.len().saturating_sub(1);
			if self.history_index > -1 && on_last {
				self.navigate_history(1);
			} else if on_last {
				self.move_to_line_end();
			} else {
				self.move_cursor(1, 0);
			}
			return;
		}
		if kb.matches(&data, "tui.editor.cursorRight") {
			self.move_cursor(0, 1);
			return;
		}
		if kb.matches(&data, "tui.editor.cursorLeft") {
			self.move_cursor(0, -1);
			return;
		}
		if kb.matches(&data, "tui.editor.pageUp") {
			self.page_scroll(-1);
			return;
		}
		if kb.matches(&data, "tui.editor.pageDown") {
			self.page_scroll(1);
			return;
		}
		if kb.matches(&data, "tui.editor.jumpForward") {
			self.jump_mode = Some(JumpMode::Forward);
			return;
		}
		if kb.matches(&data, "tui.editor.jumpBackward") {
			self.jump_mode = Some(JumpMode::Backward);
			return;
		}
		if matches_key(&data, "shift+space") {
			self.insert_character(" ", false);
			return;
		}
		if let Some(printable) = decode_printable_key(&data) {
			self.insert_character(&printable, false);
			return;
		}
		if data.chars().next().map(|c| (c as u32) >= 32).unwrap_or(false) {
			self.insert_character(&data, false);
		}
	}

	fn render_top_border(&self, width: usize, hidden_line_count: usize) -> String {
		let border = if hidden_line_count > 0 {
			create_scroll_border('↑', hidden_line_count, width)
		} else {
			"─".repeat(width)
		};
		let default_border = (self.border_color)(&border);
		if let Some(renderer) = &self.top_border_renderer {
			renderer(&TopBorderContext {
				width,
				hidden_line_count,
				border_color: self.border_color.clone(),
				default_border,
			})
		} else {
			default_border
		}
	}

	fn render_bottom_border(&self, width: usize, hidden_line_count: usize) -> String {
		let border = if hidden_line_count > 0 {
			create_scroll_border('↓', hidden_line_count, width)
		} else {
			"─".repeat(width)
		};
		(self.border_color)(&border)
	}

	fn layout_rows(
		&self,
		layout: &VisualLayout,
		start: usize,
		end: usize,
		cursor_row: usize,
	) -> Vec<(String, bool, Option<usize>)> {
		let mut lines = Vec::new();
		for index in start..end.min(layout.rows.len()) {
			let row = &layout.rows[index];
			if index != cursor_row {
				lines.push((row.text.clone(), false, None));
				continue;
			}
			let cursor_pos = self
				.state
				.cursor_col
				.saturating_sub(row.start_col)
				.min(char_len(&row.text));
			lines.push((row.text.clone(), true, Some(cursor_pos)));
		}
		lines
	}

	fn handle_mouse_click(&mut self, event: &TuiMouseEvent) -> Option<TuiMouseEventResult> {
		if event.event_type != TuiMouseEventType::Click || event.button != TuiMouseButton::Left {
			return None;
		}
		if event.y <= 0 || event.y as usize > self.rendered_visible_line_count {
			return Some(TuiMouseEventResult {
				handled: true,
				focus: true,
				..Default::default()
			});
		}
		let layout = self.get_visual_layout(self.last_width);
		let visual_line_index = self.scroll_offset + event.y as usize - 1;
		let Some(visual_line) = layout.rows.get(visual_line_index) else {
			return Some(TuiMouseEventResult {
				handled: true,
				focus: true,
				..Default::default()
			});
		};
		let logical_line = self.state.lines[visual_line.logical_line].clone();
		let chunk: String = logical_line
			.chars()
			.skip(visual_line.start_col)
			.take(visual_line.length)
			.collect();
		let max_padding = event.width.max(1).saturating_sub(1) as usize / 2;
		let padding_x = self.padding_x.min(max_padding);
		let target_column = (event.x as usize).saturating_sub(padding_x);
		let segments = self.segments(&chunk);
		let mut visible_column = 0usize;
		let mut target_index = char_len(&chunk);
		let mut last_grapheme_index = 0usize;
		for seg in &segments {
			let next_column = visible_column + seg.width;
			last_grapheme_index = seg.index;
			if target_column < next_column {
				target_index = seg.index;
				break;
			}
			visible_column = next_column;
		}
		let is_last = visual_line_index == layout.rows.len() - 1
			|| layout.rows[visual_line_index + 1].logical_line != visual_line.logical_line;
		let chunk_len = char_len(&chunk);
		if !is_last && target_index == chunk_len && chunk_len > 0 {
			target_index = last_grapheme_index;
		}
		self.state.cursor_line = visual_line.logical_line;
		self.set_cursor_col(visual_line.start_col + target_index);
		self.last_action = None;
		self.exit_history_browsing();
		Some(TuiMouseEventResult {
			handled: true,
			focus: true,
			..Default::default()
		})
	}
}

fn decode_paste_ctrl_letters(text: &str) -> String {
	let mut out = String::new();
	let mut rest = text;
	while let Some(start) = rest.find("\x1b[") {
		out.push_str(&rest[..start]);
		let after = &rest[start + 2..];
		if let Some(end) = after.find('u') {
			let body = &after[..end];
			let mut parts = body.split(';');
			if let (Some(code), Some(modifier), None) = (parts.next(), parts.next(), parts.next())
				&& modifier == "5"
				&& let Ok(cp) = code.parse::<u32>()
			{
				if (97..=122).contains(&cp) {
					out.push((cp - 96) as u8 as char);
				} else if (65..=90).contains(&cp) {
					out.push((cp - 64) as u8 as char);
				} else {
					out.push_str(&rest[start..start + 2 + end + 1]);
				}
				rest = &after[end + 1..];
				continue;
			}
		}
		out.push_str("\x1b[");
		rest = after;
	}
	out.push_str(rest);
	out
}

fn renumber_paste_markers(text: &str, removed_id: u32) -> String {
	let mut output = String::new();
	let mut rest = text;
	while let Some(pos) = rest.find("[paste #") {
		output.push_str(&rest[..pos]);
		let after = &rest[pos + 8..];
		let digit_end = after.bytes().position(|b| !b.is_ascii_digit()).unwrap_or(after.len());
		if digit_end == 0 {
			output.push_str("[paste #");
			rest = after;
			continue;
		}
		let id: u32 = after[..digit_end].parse().unwrap_or(0);
		let remainder = &after[digit_end..];
		if let Some(close) = remainder.find(']') {
			let suffix = &remainder[..close];
			let whole = format!("[paste #{}{}]", id, suffix);
			if id <= removed_id {
				output.push_str(&whole);
			} else {
				output.push_str(&format!("[paste #{}{}]", id - 1, suffix));
			}
			rest = &remainder[close + 1..];
		} else {
			output.push_str("[paste #");
			output.push_str(&after[..digit_end]);
			rest = remainder;
		}
	}
	output.push_str(rest);
	output
}

fn create_scroll_border(direction: char, hidden_line_count: usize, width: usize) -> String {
	let label = format!(" {} {} more ", direction, hidden_line_count);
	let label_width = visible_width(&label);
	if label_width + 2 <= width {
		let left = (width - label_width) / 2;
		let right = width - left - label_width;
		return format!("{}{}{}", "─".repeat(left), label, "─".repeat(right));
	}
	let indicator = format!("─── {} {} more ", direction, hidden_line_count);
	let indicator_width = visible_width(&indicator);
	if indicator_width <= width {
		return format!("{}{}", indicator, "─".repeat(width - indicator_width));
	}
	let ellipsis: String = "...".chars().take(width).collect();
	let ellipsis_width = visible_width(&ellipsis);
	let indicator_part = slice_by_column(&indicator, 0, width.saturating_sub(ellipsis_width), true);
	format!("{}{}", indicator_part, ellipsis)
}

impl Component for Editor {
	fn is_focusable(&self) -> bool {
		true
	}
	fn captures_viewport_input(&self) -> bool {
		self.autocomplete_state.is_some()
	}
	fn set_focused(&mut self, focused: bool) {
		self.focused = focused;
	}
	fn focused(&self) -> bool {
		self.focused
	}

	fn invalidate(&mut self) {
		self.visual_layout = None;
	}

	fn handle_input(&mut self, data: &str) {
		self.handle_input_impl(data.to_string());
	}

	fn handle_mouse(&mut self, event: &TuiMouseEvent) -> Option<TuiMouseEventResult> {
		self.handle_mouse_click(event)
	}

	fn render(&mut self, width: usize) -> Vec<String> {
		let max_padding = width.saturating_sub(1) / 2;
		let padding_x = self.padding_x.min(max_padding);
		let content_width = width.saturating_sub(padding_x * 2).max(1);
		let layout_width = content_width.saturating_sub(if padding_x > 0 { 0 } else { 1 }).max(1);
		self.last_width = layout_width;
		let layout = self.get_visual_layout(layout_width);
		let row_count = layout.rows.len();
		let max_visible_lines = ((self.terminal_rows as f64 * 0.3).floor() as usize).max(5);
		let (_, current_visual_line) = self.find_current_visual_line(layout_width);
		if current_visual_line < self.scroll_offset {
			self.scroll_offset = current_visual_line;
		} else if current_visual_line >= self.scroll_offset + max_visible_lines {
			self.scroll_offset = current_visual_line - max_visible_lines + 1;
		}
		let max_scroll_offset = row_count.saturating_sub(max_visible_lines);
		self.scroll_offset = self.scroll_offset.min(max_scroll_offset);
		let visible_lines = self.layout_rows(
			&layout,
			self.scroll_offset,
			self.scroll_offset + max_visible_lines,
			current_visual_line,
		);
		self.rendered_visible_line_count = visible_lines.len();
		let visible_line_count = visible_lines.len();
		let mut result = Vec::new();
		let left_padding = " ".repeat(padding_x);
		let right_padding = left_padding.clone();
		result.push(self.render_top_border(width, self.scroll_offset));
		let emit_cursor = self.focused;
		for (text, has_cursor, cursor_pos) in visible_lines {
			let mut display_text = text;
			let mut line_visible_width = visible_width(&display_text);
			let mut cursor_in_padding = false;
			if has_cursor && let Some(cursor_pos) = cursor_pos {
				let before = take_chars(&display_text, cursor_pos);
				let after = skip_chars(&display_text, cursor_pos);
				let marker = if emit_cursor { CURSOR_MARKER } else { "" };
				if !after.is_empty() {
					let segments = self.segments(&after);
					let first = segments.first().map(|s| s.text.clone()).unwrap_or_default();
					let rest_after = skip_chars(&after, char_len(&first));
					let cursor = render_fake_cursor(&first);
					display_text = format!("{}{}{}{}", before, marker, cursor, rest_after);
				} else {
					let cursor = render_fake_cursor(" ");
					display_text = format!("{}{}{}", before, marker, cursor);
					line_visible_width += 1;
					if line_visible_width > content_width && padding_x > 0 {
						cursor_in_padding = true;
					}
				}
			}
			let padding = " ".repeat(content_width.saturating_sub(line_visible_width));
			let line_right = if cursor_in_padding {
				skip_chars(&right_padding, 1)
			} else {
				right_padding.clone()
			};
			result.push(format!("{}{}{}{}", left_padding, display_text, padding, line_right));
		}
		let lines_below = row_count.saturating_sub(self.scroll_offset + visible_line_count);
		result.push(self.render_bottom_border(width, lines_below));
		if self.autocomplete_state.is_some()
			&& let Some(list) = &mut self.autocomplete_list
		{
			let lines = list.render(content_width);
			for line in lines {
				let line_width = visible_width(&line);
				let padding = " ".repeat(content_width.saturating_sub(line_width));
				result.push(format!("{}{}{}{}", left_padding, line, padding, right_padding));
			}
		}
		if result.is_empty() {
			vec!["─".repeat(width)]
		} else {
			result
		}
	}
}

#[cfg(test)]
mod tests {
	use super::*;

	fn text(editor: &Editor) -> String {
		editor.get_text()
	}

	#[test]
	fn types_and_newlines() {
		let mut editor = Editor::new();
		editor.handle_input("hello");
		editor.handle_input("\n");
		editor.handle_input("world");
		assert_eq!(text(&editor), "hello\nworld");
		assert_eq!(editor.get_cursor(), (1, 5));
	}

	#[test]
	fn backspace_merges_lines() {
		let mut editor = Editor::new();
		editor.handle_input("ab");
		editor.add_new_line();
		editor.handle_input("cd");
		editor.handle_input("\x7f");
		editor.handle_input("\x7f");
		editor.handle_input("\x7f");
		assert_eq!(text(&editor), "ab");
		assert_eq!(editor.get_cursor(), (0, 2));
	}

	#[test]
	fn renders_cursor_marker() {
		let mut editor = Editor::new();
		editor.handle_input("hi");
		editor.focused = true;
		let lines = editor.render(10);
		assert!(lines.iter().any(|line| line.contains(CURSOR_MARKER)));
		assert_eq!(visible_width(&lines[0]), 10);
	}

	#[test]
	fn arrows_and_delete() {
		let mut editor = Editor::new();
		editor.handle_input("abc");
		editor.handle_input("\x1b[D");
		editor.handle_input("\x1b[D");
		editor.handle_input("\x1b[3~");
		assert_eq!(text(&editor), "ac");
	}

	#[test]
	fn undo_restores_previous_unit() {
		let mut editor = Editor::new();
		editor.handle_input("ab");
		editor.handle_input(" ");
		editor.handle_input("\x1f");
		assert_eq!(text(&editor), "ab");
	}

	#[test]
	fn undo_coalesces_consecutive_word_chars() {
		let mut editor = Editor::new();
		editor.handle_input("ab");
		editor.handle_input("\x1f");
		assert_eq!(text(&editor), "");
	}

	#[test]
	fn delete_word_backwards() {
		let mut editor = Editor::new();
		editor.handle_input("hello world");
		editor.handle_input("\x17");
		assert_eq!(text(&editor), "hello ");
	}

	#[test]
	fn history_navigation_cycles_and_restores_draft() {
		let mut editor = Editor::new();
		editor.add_to_history("one");
		editor.add_to_history("two");
		editor.handle_input("\x1b[A");
		assert_eq!(text(&editor), "two");
		editor.handle_input("\x1b[A");
		assert_eq!(text(&editor), "one");
		editor.handle_input("\x1b[B");
		editor.handle_input("\x1b[B");
		assert_eq!(text(&editor), "");
	}

	#[test]
	fn kill_ring_yank_and_pop() {
		let mut editor = Editor::new();
		editor.handle_input("hello world");
		editor.handle_input("\x17");
		editor.handle_input("\x19");
		assert_eq!(text(&editor), "hello world");
	}

	#[test]
	fn paste_marker_collapses_large_paste() {
		let mut editor = Editor::new();
		let paste: String = (0..20).map(|i| format!("line{}\n", i)).collect();
		editor.handle_paste(&paste);
		assert!(text(&editor).starts_with("[paste #1 +21 lines]"));
		assert_eq!(editor.get_expanded_text().trim_end(), paste.trim_end());
	}

	#[test]
	fn word_wrap_line_respects_word_boundaries() {
		let chunks = word_wrap_line("hello world", 5);
		assert_eq!(
			chunks.iter().map(|c| c.text.as_str()).collect::<Vec<_>>(),
			vec!["hello", " ", "world"]
		);
	}

	#[test]
	fn history_deduplicates_and_limits() {
		let mut editor = Editor::new();
		for i in 0..105 {
			editor.add_to_history(&format!("cmd{}", i));
		}
		assert_eq!(editor.history.len(), 100);
		editor.add_to_history("cmd104");
		assert_eq!(editor.history.len(), 100);
		assert_eq!(editor.history[0], "cmd104");
		editor.add_to_history("   ");
		assert_eq!(editor.history.len(), 100);
	}

	#[test]
	fn kill_ring_accumulates_and_yank_pop_cycles() {
		let mut editor = Editor::new();
		editor.handle_input("one two three");
		editor.handle_input("\x17");
		assert_eq!(text(&editor), "one two ");
		editor.handle_input("\x17");
		assert_eq!(text(&editor), "one ");
		editor.handle_input("\x19");
		assert_eq!(text(&editor), "one two three");
	}

	#[test]
	fn delete_to_end_and_start_push_kill_ring() {
		let mut editor = Editor::new();
		editor.handle_input("hello world");
		editor.handle_input("\x01");
		editor.handle_input("\x0b");
		assert_eq!(text(&editor), "");
		editor.handle_input("\x19");
		assert_eq!(text(&editor), "hello world");
		editor.handle_input("\x01");
		editor.handle_input("\x04"); // ctrl+d? delete forward at start deletes 'h'
		assert_eq!(text(&editor), "ello world");
	}

	#[test]
	fn jump_mode_moves_to_character() {
		let mut editor = Editor::new();
		editor.handle_input("hello world");
		editor.handle_input("\x1b[H");
		editor.handle_input("\x1b[93;5u");
		editor.handle_input("l");
		assert_eq!(editor.get_cursor(), (0, 2));
	}

	#[test]
	fn backslash_enter_inserts_newline_and_plain_enter_submits() {
		let mut editor = Editor::new();
		let submitted = Rc::new(std::cell::RefCell::new(String::new()));
		let captured = submitted.clone();
		editor.set_on_submit(Box::new(move |value| {
			*captured.borrow_mut() = value.to_string();
		}));
		editor.handle_input("\\");
		editor.handle_input("\r");
		assert_eq!(text(&editor), "\n");
		editor.handle_input("\x1f");
		editor.handle_input("\\");
		editor.handle_input("x");
		editor.handle_input("\r");
		assert_eq!(*submitted.borrow(), "\\x");
	}

	#[test]
	fn unicode_graphemes_and_editing() {
		let mut editor = Editor::new();
		editor.handle_input("😀");
		editor.handle_input("👍");
		editor.handle_input("🎉");
		editor.handle_input("\x1b[D");
		editor.handle_input("\x1b[D");
		editor.handle_input("x");
		assert_eq!(text(&editor), "😀x👍🎉");
		editor.handle_input("\x1b[C");
		editor.handle_input("\x1b[C");
		editor.handle_input("\x7f");
		assert_eq!(text(&editor), "😀x👍");
	}

	#[test]
	fn scroll_border_indicator_and_top_bottom_borders() {
		let mut editor = Editor::new();
		for i in 0..20 {
			if i > 0 {
				editor.handle_input("\n");
			}
			editor.handle_input(&format!("line{}", i));
		}
		let lines = editor.render(30);
		assert!(lines[0].starts_with("─"));
		assert!(lines[0].contains("more") || lines.iter().any(|l| l.contains("more")));
		assert!(lines.last().unwrap().starts_with("─"));
		assert_eq!(visible_width(&lines[0]), 30);
	}

	#[test]
	fn autocomplete_tab_lists_and_applies_slash_command() {
		let provider = crate::autocomplete::CombinedAutocompleteProvider::new(
			vec![
				crate::autocomplete::CommandEntry::Slash(crate::autocomplete::SlashCommand {
					name: "help".to_string(),
					description: None,
					argument_hint: None,
					get_argument_completions: None,
				}),
				crate::autocomplete::CommandEntry::Slash(crate::autocomplete::SlashCommand {
					name: "hello".to_string(),
					description: None,
					argument_hint: None,
					get_argument_completions: None,
				}),
			],
			"/tmp",
		);
		let mut editor = Editor::new();
		editor.set_autocomplete_provider(Box::new(provider));
		editor.handle_input("/");
		editor.handle_input("h");
		editor.handle_input("e");
		assert!(editor.is_showing_autocomplete());
		editor.handle_input("\t");
		assert!(!editor.is_showing_autocomplete());
		assert!(text(&editor).starts_with('/'));
	}

	type RequestLog = Rc<RefCell<Vec<(u64, Vec<String>, usize, usize, bool)>>>;
	type PendingDeliver = Rc<RefCell<BTreeMap<u64, Box<dyn FnOnce(Option<AutocompleteSuggestions>)>>>>;

	struct TestAsyncProvider {
		requests: RequestLog,
		canceled: Rc<RefCell<Vec<u64>>>,
		pending: PendingDeliver,
		triggers: Vec<String>,
		allow_force: bool,
	}
	impl TestAsyncProvider {
		fn new(triggers: Vec<String>, allow_force: bool) -> Self {
			Self {
				requests: Rc::new(RefCell::new(Vec::new())),
				canceled: Rc::new(RefCell::new(Vec::new())),
				pending: Rc::new(RefCell::new(BTreeMap::new())),
				triggers,
				allow_force,
			}
		}
	}
	impl AutocompleteProvider for TestAsyncProvider {
		fn trigger_characters(&self) -> Vec<String> {
			self.triggers.clone()
		}
		fn get_suggestions(
			&self,
			_lines: &[String],
			_cursor_line: usize,
			_cursor_col: usize,
			_force: bool,
		) -> Option<AutocompleteSuggestions> {
			None
		}
		fn apply_completion(
			&self,
			lines: &[String],
			cursor_line: usize,
			cursor_col: usize,
			item: &AutocompleteItem,
			prefix: &str,
		) -> crate::autocomplete::AppliedCompletion {
			let mut new_lines = lines.to_vec();
			let line = new_lines.get(cursor_line).cloned().unwrap_or_default();
			let chars: Vec<char> = line.chars().collect();
			let prefix_len = char_len(prefix);
			let start = cursor_col.saturating_sub(prefix_len).min(chars.len());
			let before: String = chars[..start].iter().collect();
			let after: String = chars[cursor_col.min(chars.len())..].iter().collect();
			let new_line = format!("{}{}{}", before, item.value, after);
			new_lines[cursor_line] = new_line;
			crate::autocomplete::AppliedCompletion {
				lines: new_lines,
				cursor_line,
				cursor_col: start + char_len(&item.value),
			}
		}
		fn should_trigger_file_completion(&self, _lines: &[String], _cursor_line: usize, _cursor_col: usize) -> bool {
			self.allow_force
		}
		fn request_suggestions(
			&self,
			lines: &[String],
			cursor_line: usize,
			cursor_col: usize,
			force: bool,
			request_id: u64,
			deliver: Box<dyn FnOnce(Option<AutocompleteSuggestions>)>,
		) {
			self.requests
				.borrow_mut()
				.push((request_id, lines.to_vec(), cursor_line, cursor_col, force));
			self.pending.borrow_mut().insert(request_id, deliver);
		}
		fn cancel_request(&self, request_id: u64) {
			self.canceled.borrow_mut().push(request_id);
		}
	}

	#[test]
	fn autocomplete_debounces_symbol_triggers_and_resolves_async() {
		let provider = TestAsyncProvider::new(vec!["$".to_string(), "-".to_string()], true);
		let requests = provider.requests.clone();
		let mut editor = Editor::new();
		editor.set_autocomplete_provider(Box::new(provider));
		editor.set_text("查看，");
		editor.handle_input("@");
		editor.advance_autocomplete_time(19.0);
		assert!(requests.borrow().is_empty());
		editor.advance_autocomplete_time(1.0);
		assert_eq!(requests.borrow().len(), 1);
		assert_eq!(requests.borrow()[0].1, vec!["查看，@".to_string()]);
		editor.flush_autocomplete();
		let provider2 = TestAsyncProvider::new(vec![], true);
		let _ = provider2;
	}

	#[test]
	fn autocomplete_cancels_in_flight_and_ignores_stale_results() {
		let provider = TestAsyncProvider::new(vec![], true);
		let requests = provider.requests.clone();
		let pending = provider.pending.clone();
		let canceled = provider.canceled.clone();
		let mut editor = Editor::new();
		editor.set_autocomplete_provider(Box::new(provider));
		editor.handle_input("/");
		assert_eq!(requests.borrow().len(), 1);
		editor.handle_input("h");
		assert_eq!(requests.borrow().len(), 2);
		assert_eq!(*canceled.borrow(), vec![1]);
		// Stale result for request 1 must be ignored.
		if let Some(deliver) = pending.borrow_mut().remove(&1) {
			deliver(Some(AutocompleteSuggestions {
				items: vec![AutocompleteItem::new("stale", "stale")],
				prefix: "/".to_string(),
			}));
		}
		editor.flush_autocomplete();
		assert!(!editor.is_showing_autocomplete());
		if let Some(deliver) = pending.borrow_mut().remove(&2) {
			deliver(Some(AutocompleteSuggestions {
				items: vec![AutocompleteItem::new("hello", "hello")],
				prefix: "/h".to_string(),
			}));
		}
		editor.flush_autocomplete();
		assert!(editor.is_showing_autocomplete());
		editor.handle_input("e");
		// Editing starts a new request; the old list stays until it resolves.
		assert_eq!(requests.borrow().len(), 3);
		assert_eq!(*canceled.borrow(), vec![1]);
	}

	#[test]
	fn autocomplete_removed_trigger_round_trip() {
		let provider = TestAsyncProvider::new(vec![], true);
		let requests = provider.requests.clone();
		let pending = provider.pending.clone();
		let mut editor = Editor::new();
		editor.set_autocomplete_provider(Box::new(provider));
		editor.set_text("@sr");
		editor.handle_input("\t");
		assert_eq!(requests.borrow().len(), 1);
		assert_eq!(requests.borrow()[0].1, vec!["@sr".to_string()]);
		assert_eq!(requests.borrow()[0].3, 3);
		let item = AutocompleteItem {
			value: "@src/".to_string(),
			label: "src/".to_string(),
			description: None,
			trigger: Some("@".to_string()),
		};
		if let Some(deliver) = pending.borrow_mut().remove(&1) {
			deliver(Some(AutocompleteSuggestions {
				items: vec![item],
				prefix: "@sr".to_string(),
			}));
		}
		editor.flush_autocomplete();
		assert_eq!(editor.get_text(), "src/");
		assert_eq!(editor.get_cursor(), (0, 4));
		assert!(editor.removed_trigger.is_some());
		assert_eq!(editor.completion_text_before_cursor(), "@src/");
		editor.handle_input("\t");
		assert_eq!(requests.borrow().len(), 2);
		assert_eq!(requests.borrow()[1].1, vec!["@src/".to_string()]);
		assert_eq!(requests.borrow()[1].3, 5);
		// Replacing text forgets the removed trigger.
		editor.set_text("plain");
		assert!(editor.removed_trigger.is_none());
	}

	#[test]
	fn autocomplete_stale_list_applies_to_current_token() {
		let provider = TestAsyncProvider::new(vec![], true);
		let pending = provider.pending.clone();
		let mut editor = Editor::new();
		editor.set_autocomplete_provider(Box::new(provider));
		editor.set_text("@s");
		editor.handle_input("\t");
		let item1 = AutocompleteItem {
			value: "@src/".to_string(),
			label: "src/".to_string(),
			description: None,
			trigger: Some("@".to_string()),
		};
		let item2 = AutocompleteItem {
			value: "@srv/".to_string(),
			label: "srv/".to_string(),
			description: None,
			trigger: Some("@".to_string()),
		};
		if let Some(deliver) = pending.borrow_mut().remove(&1) {
			deliver(Some(AutocompleteSuggestions {
				items: vec![item1, item2],
				prefix: "@s".to_string(),
			}));
		}
		editor.flush_autocomplete();
		assert!(editor.is_showing_autocomplete());
		// Type another character while the list is open; the stale list applies to the new token.
		editor.handle_input("r");
		editor.handle_input("\t");
		assert_eq!(editor.get_text(), "src/");
	}
	#[test]
	fn editor_theme_and_select_list_theme_api() {
		let border_style: Rc<dyn Fn(&str) -> String> = Rc::new(|text: &str| format!("<{}>", text));
		let accent: Rc<dyn Fn(&str) -> String> = Rc::new(|text: &str| format!("[{}]", text));
		let identity: Rc<dyn Fn(&str) -> String> = accent.clone();
		let select_list = SelectListTheme {
			selected_prefix: accent.clone(),
			selected_text: identity.clone(),
			description: identity.clone(),
			scroll_info: identity.clone(),
			no_match: identity,
		};
		let theme = EditorTheme {
			border_color: border_style.clone(),
			select_list,
		};
		let mut editor = Editor::with_theme(theme);
		assert!(Rc::ptr_eq(&editor.get_editor_theme().border_color, &border_style));
		assert!(Rc::ptr_eq(
			&editor.get_editor_theme().select_list.selected_prefix,
			&accent
		));
		let lines = editor.render(10);
		assert!(lines[0].starts_with('<') && lines[0].ends_with('>'));
		let new_theme = EditorTheme::default();
		editor.set_editor_theme(new_theme);
		let lines = editor.render(10);
		assert!(lines[0].starts_with('─'));
	}
}
