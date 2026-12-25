//! Port of `packages/tui/src/components/input.ts`.

use unicode_segmentation::UnicodeSegmentation;

use crate::keybindings::get_keybindings;
use crate::keys::decode_printable_key;
use crate::kill_ring::KillRing;
use crate::tui::{CURSOR_MARKER, Component, TuiMouseEvent, TuiMouseEventResult, render_fake_cursor};
use crate::undo_stack::UndoStack;
use crate::utils::{is_whitespace_char, slice_by_column, truncate_to_width, visible_width};
use crate::word_navigation::{find_word_backward, find_word_forward};

#[derive(Clone)]
struct InputState {
	value: String,
	cursor: usize,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum LastAction {
	Kill,
	Yank,
	TypeWord,
	None,
}

type StyleFn = Box<dyn Fn(&str) -> String>;
type SubmitFn = Box<dyn FnMut(&str)>;
type EscapeFn = Box<dyn FnMut()>;

fn char_len(s: &str) -> usize {
	s.chars().count()
}

fn take_chars(s: &str, n: usize) -> String {
	s.chars().take(n).collect()
}

fn skip_chars(s: &str, n: usize) -> String {
	s.chars().skip(n).collect()
}

fn last_grapheme_len(text: &str) -> usize {
	text.graphemes(true).next_back().map(char_len).unwrap_or(1)
}

fn first_grapheme_len(text: &str) -> usize {
	text.graphemes(true).next().map(char_len).unwrap_or(1)
}

pub struct Input {
	value: String,
	cursor: usize,
	prompt: String,
	placeholder: String,
	placeholder_style: StyleFn,
	rendered_start_column: usize,
	pub focused: bool,
	paste_buffer: String,
	is_in_paste: bool,
	kill_ring: KillRing,
	last_action: LastAction,
	undo_stack: UndoStack<InputState>,
	on_submit: Option<SubmitFn>,
	on_escape: Option<EscapeFn>,
}

impl Default for Input {
	fn default() -> Self {
		Self::new("> ", "")
	}
}

impl Input {
	pub fn new(prompt: impl Into<String>, placeholder: impl Into<String>) -> Self {
		Self {
			value: String::new(),
			cursor: 0,
			prompt: prompt.into(),
			placeholder: placeholder.into(),
			placeholder_style: Box::new(|text| text.to_string()),
			rendered_start_column: 0,
			focused: false,
			paste_buffer: String::new(),
			is_in_paste: false,
			kill_ring: KillRing::new(),
			last_action: LastAction::None,
			undo_stack: UndoStack::new(),
			on_submit: None,
			on_escape: None,
		}
	}

	pub fn set_placeholder_style(&mut self, style: Box<dyn Fn(&str) -> String>) {
		self.placeholder_style = style;
	}

	pub fn set_on_submit(&mut self, callback: Box<dyn FnMut(&str)>) {
		self.on_submit = Some(callback);
	}

	pub fn set_on_escape(&mut self, callback: Box<dyn FnMut()>) {
		self.on_escape = Some(callback);
	}

	pub fn get_value(&self) -> &str {
		&self.value
	}

	pub fn set_value(&mut self, value: impl Into<String>) {
		let value = value.into();
		self.last_action = LastAction::None;
		if value != self.value {
			self.push_undo();
		}
		self.value = value;
		self.cursor = char_len(&self.value);
	}

	fn push_undo(&mut self) {
		self.undo_stack.push(&InputState {
			value: self.value.clone(),
			cursor: self.cursor,
		});
	}

	fn undo(&mut self) {
		if let Some(snapshot) = self.undo_stack.pop() {
			self.value = snapshot.value;
			self.cursor = snapshot.cursor;
			self.last_action = LastAction::None;
		}
	}

	fn insert_character(&mut self, ch: &str) {
		if ch.chars().any(is_whitespace_char) || self.last_action != LastAction::TypeWord {
			self.push_undo();
		}
		self.last_action = LastAction::TypeWord;
		let before = take_chars(&self.value, self.cursor);
		let after = skip_chars(&self.value, self.cursor);
		self.value = format!("{}{}{}", before, ch, after);
		self.cursor += char_len(ch);
	}

	fn handle_backspace(&mut self) {
		self.last_action = LastAction::None;
		if self.cursor > 0 {
			self.push_undo();
			let before = take_chars(&self.value, self.cursor);
			let len = last_grapheme_len(&before);
			let prefix = take_chars(&self.value, self.cursor - len);
			let suffix = skip_chars(&self.value, self.cursor);
			self.value = format!("{}{}", prefix, suffix);
			self.cursor -= len;
		}
	}

	fn handle_forward_delete(&mut self) {
		self.last_action = LastAction::None;
		if self.cursor < char_len(&self.value) {
			self.push_undo();
			let after = skip_chars(&self.value, self.cursor);
			let len = first_grapheme_len(&after);
			let prefix = take_chars(&self.value, self.cursor);
			let suffix = skip_chars(&self.value, self.cursor + len);
			self.value = format!("{}{}", prefix, suffix);
		}
	}

	fn delete_to_line_start(&mut self) {
		if self.cursor == 0 {
			return;
		}
		self.push_undo();
		let deleted = take_chars(&self.value, self.cursor);
		self.kill_ring
			.push(&deleted, true, self.last_action == LastAction::Kill);
		self.last_action = LastAction::Kill;
		self.value = skip_chars(&self.value, self.cursor);
		self.cursor = 0;
	}

	fn delete_to_line_end(&mut self) {
		if self.cursor >= char_len(&self.value) {
			return;
		}
		self.push_undo();
		let deleted = skip_chars(&self.value, self.cursor);
		self.kill_ring
			.push(&deleted, false, self.last_action == LastAction::Kill);
		self.last_action = LastAction::Kill;
		self.value = take_chars(&self.value, self.cursor);
	}

	fn delete_word_backwards(&mut self) {
		if self.cursor == 0 {
			return;
		}
		let was_kill = self.last_action == LastAction::Kill;
		self.push_undo();
		let old_cursor = self.cursor;
		self.move_word_backwards();
		let delete_from = self.cursor;
		self.cursor = old_cursor;
		let deleted = take_chars(&skip_chars(&self.value, delete_from), self.cursor - delete_from);
		self.kill_ring.push(&deleted, true, was_kill);
		self.last_action = LastAction::Kill;
		let prefix = take_chars(&self.value, delete_from);
		let suffix = skip_chars(&self.value, self.cursor);
		self.value = format!("{}{}", prefix, suffix);
		self.cursor = delete_from;
	}

	fn delete_word_forward(&mut self) {
		if self.cursor >= char_len(&self.value) {
			return;
		}
		let was_kill = self.last_action == LastAction::Kill;
		self.push_undo();
		let old_cursor = self.cursor;
		self.move_word_forwards();
		let delete_to = self.cursor;
		self.cursor = old_cursor;
		let deleted = take_chars(&skip_chars(&self.value, self.cursor), delete_to - self.cursor);
		self.kill_ring.push(&deleted, false, was_kill);
		self.last_action = LastAction::Kill;
		let prefix = take_chars(&self.value, self.cursor);
		let suffix = skip_chars(&self.value, delete_to);
		self.value = format!("{}{}", prefix, suffix);
	}

	fn yank(&mut self) {
		let text = match self.kill_ring.peek() {
			Some(text) => text.to_string(),
			None => return,
		};
		self.push_undo();
		let before = take_chars(&self.value, self.cursor);
		let after = skip_chars(&self.value, self.cursor);
		self.value = format!("{}{}{}", before, text, after);
		self.cursor += char_len(&text);
		self.last_action = LastAction::Yank;
	}

	fn yank_pop(&mut self) {
		if self.last_action != LastAction::Yank || self.kill_ring.len() <= 1 {
			return;
		}
		self.push_undo();
		let prev_text = self.kill_ring.peek().unwrap_or("").to_string();
		let prev_len = char_len(&prev_text);
		let prefix = take_chars(&self.value, self.cursor.saturating_sub(prev_len));
		let suffix = skip_chars(&self.value, self.cursor);
		self.value = format!("{}{}", prefix, suffix);
		self.cursor = self.cursor.saturating_sub(prev_len);
		self.kill_ring.rotate();
		let text = self.kill_ring.peek().unwrap_or("").to_string();
		let before = take_chars(&self.value, self.cursor);
		let after = skip_chars(&self.value, self.cursor);
		self.value = format!("{}{}{}", before, text, after);
		self.cursor += char_len(&text);
		self.last_action = LastAction::Yank;
	}

	fn move_word_backwards(&mut self) {
		if self.cursor == 0 {
			return;
		}
		self.last_action = LastAction::None;
		self.cursor = find_word_backward(&self.value, self.cursor);
	}

	fn move_word_forwards(&mut self) {
		if self.cursor >= char_len(&self.value) {
			return;
		}
		self.last_action = LastAction::None;
		self.cursor = find_word_forward(&self.value, self.cursor);
	}

	fn handle_paste(&mut self, pasted: &str) {
		self.last_action = LastAction::None;
		self.push_undo();
		let cleaned = pasted.replace(['\r', '\n'], "").replace('\t', "    ");
		let before = take_chars(&self.value, self.cursor);
		let after = skip_chars(&self.value, self.cursor);
		self.value = format!("{}{}{}", before, cleaned, after);
		self.cursor += char_len(&cleaned);
	}
}

impl Component for Input {
	fn invalidate(&mut self) {}

	fn handle_input(&mut self, data: &str) {
		let mut data = data.to_string();
		if data.contains("\x1b[200~") {
			self.is_in_paste = true;
			self.paste_buffer.clear();
			data = data.replace("\x1b[200~", "");
		}
		if self.is_in_paste {
			self.paste_buffer.push_str(&data);
			if let Some(end_index) = self.paste_buffer.find("\x1b[201~") {
				let paste_content = self.paste_buffer[..end_index].to_string();
				self.handle_paste(&paste_content);
				self.is_in_paste = false;
				let remaining = self.paste_buffer[end_index + 6..].to_string();
				self.paste_buffer.clear();
				if !remaining.is_empty() {
					self.handle_input(&remaining);
				}
			}
			return;
		}

		let kb = get_keybindings();
		let data = data.as_str();

		if kb.matches(data, "tui.select.cancel") {
			if let Some(callback) = &mut self.on_escape {
				callback();
			}
			return;
		}
		if kb.matches(data, "tui.editor.undo") {
			self.undo();
			return;
		}
		if kb.matches(data, "tui.input.submit") || data == "\n" {
			let value = self.value.clone();
			if let Some(callback) = &mut self.on_submit {
				callback(&value);
			}
			return;
		}
		if kb.matches(data, "tui.editor.deleteCharBackward") {
			self.handle_backspace();
			return;
		}
		if kb.matches(data, "tui.editor.deleteCharForward") {
			self.handle_forward_delete();
			return;
		}
		if kb.matches(data, "tui.editor.deleteWordBackward") {
			self.delete_word_backwards();
			return;
		}
		if kb.matches(data, "tui.editor.deleteWordForward") {
			self.delete_word_forward();
			return;
		}
		if kb.matches(data, "tui.editor.deleteToLineStart") {
			self.delete_to_line_start();
			return;
		}
		if kb.matches(data, "tui.editor.deleteToLineEnd") {
			self.delete_to_line_end();
			return;
		}
		if kb.matches(data, "tui.editor.yank") {
			self.yank();
			return;
		}
		if kb.matches(data, "tui.editor.yankPop") {
			self.yank_pop();
			return;
		}
		if kb.matches(data, "tui.editor.cursorLeft") {
			self.last_action = LastAction::None;
			if self.cursor > 0 {
				let before = take_chars(&self.value, self.cursor);
				self.cursor -= last_grapheme_len(&before);
			}
			return;
		}
		if kb.matches(data, "tui.editor.cursorRight") {
			self.last_action = LastAction::None;
			if self.cursor < char_len(&self.value) {
				let after = skip_chars(&self.value, self.cursor);
				self.cursor += first_grapheme_len(&after);
			}
			return;
		}
		if kb.matches(data, "tui.editor.cursorLineStart") {
			self.last_action = LastAction::None;
			self.cursor = 0;
			return;
		}
		if kb.matches(data, "tui.editor.cursorLineEnd") {
			self.last_action = LastAction::None;
			self.cursor = char_len(&self.value);
			return;
		}
		if kb.matches(data, "tui.editor.cursorWordLeft") {
			self.move_word_backwards();
			return;
		}
		if kb.matches(data, "tui.editor.cursorWordRight") {
			self.move_word_forwards();
			return;
		}

		if let Some(printable) = decode_printable_key(data) {
			self.insert_character(&printable);
			return;
		}

		let has_control = data.chars().any(|ch| {
			let code = ch as u32;
			code < 32 || code == 0x7f || (0x80..=0x9f).contains(&code)
		});
		if !has_control {
			self.insert_character(data);
		}
	}

	fn handle_mouse(&mut self, event: &TuiMouseEvent) -> Option<TuiMouseEventResult> {
		if event.event_type != crate::tui::TuiMouseEventType::Press
			|| event.button != crate::tui::TuiMouseButton::Left
			|| event.y != 0
		{
			return None;
		}
		let visible_column = (event.x - 2).max(0) as usize;
		let target_column = self.rendered_start_column + visible_column;
		let mut current_column = 0usize;
		self.cursor = char_len(&self.value);
		let mut index = 0usize;
		for grapheme in self.value.graphemes(true) {
			let next_column = current_column + visible_width(grapheme);
			if target_column < next_column {
				self.cursor = index;
				break;
			}
			current_column = next_column;
			index += char_len(grapheme);
		}
		self.last_action = LastAction::None;
		Some(TuiMouseEventResult {
			handled: true,
			focus: true,
			..Default::default()
		})
	}

	fn render(&mut self, width: usize) -> Vec<String> {
		let prompt_width = visible_width(&self.prompt);
		let available_width = width as i64 - prompt_width as i64;
		if available_width <= 0 {
			return vec![truncate_to_width(&self.prompt, width, "", false)];
		}
		let available_width = available_width as usize;

		if self.value.is_empty() && !self.placeholder.is_empty() {
			let placeholder = truncate_to_width(&self.placeholder, available_width, "", false);
			let at_cursor = placeholder.graphemes(true).next().unwrap_or(" ");
			let at_len = char_len(at_cursor);
			let after_cursor = skip_chars(&placeholder, at_len);
			let marker = if self.focused { CURSOR_MARKER } else { "" };
			let cursor_char = render_fake_cursor(&(self.placeholder_style)(at_cursor));
			let text_with_cursor = format!("{}{}{}", marker, cursor_char, (self.placeholder_style)(&after_cursor));
			let pad = available_width.saturating_sub(visible_width(&text_with_cursor));
			return vec![format!("{}{}{}", self.prompt, text_with_cursor, " ".repeat(pad))];
		}

		let mut visible_text = String::new();
		let mut cursor_display = self.cursor;
		self.rendered_start_column = 0;
		let total_width = visible_width(&self.value);

		if total_width < available_width {
			visible_text = self.value.clone();
		} else {
			let scroll_width = if self.cursor == char_len(&self.value) {
				available_width.saturating_sub(1)
			} else {
				available_width
			};
			let cursor_col = visible_width(&take_chars(&self.value, self.cursor));
			if scroll_width > 0 {
				let half_width = scroll_width / 2;
				let start_col = if cursor_col < half_width {
					0
				} else if cursor_col > total_width.saturating_sub(half_width) {
					total_width.saturating_sub(scroll_width)
				} else {
					cursor_col.saturating_sub(half_width)
				};
				self.rendered_start_column = start_col;
				visible_text = slice_by_column(&self.value, start_col, scroll_width, true);
				let before = slice_by_column(&self.value, start_col, cursor_col.saturating_sub(start_col), true);
				cursor_display = char_len(&before);
			} else {
				visible_text.clear();
				cursor_display = 0;
			}
		}

		let after_cursor_text = skip_chars(&visible_text, cursor_display);
		let at_cursor = after_cursor_text.graphemes(true).next().unwrap_or(" ").to_string();
		let at_len = char_len(&at_cursor);
		let before_cursor = take_chars(&visible_text, cursor_display);
		let after_cursor = skip_chars(&visible_text, cursor_display + at_len);
		let marker = if self.focused { CURSOR_MARKER } else { "" };
		let cursor_char = render_fake_cursor(&at_cursor);
		let text_with_cursor = format!("{}{}{}{}", before_cursor, marker, cursor_char, after_cursor);
		let visual_length = visible_width(&text_with_cursor);
		let pad = available_width.saturating_sub(visual_length);
		vec![format!("{}{}{}", self.prompt, text_with_cursor, " ".repeat(pad))]
	}
}

#[cfg(test)]
mod tests {
	use super::*;

	#[test]
	fn types_and_renders() {
		let mut input = Input::new("> ", "");
		input.handle_input("hi");
		assert_eq!(input.get_value(), "hi");
		let line = input.render(10);
		assert_eq!(line.len(), 1);
		assert_eq!(visible_width(&line[0]), 10);
	}

	#[test]
	fn backspace_and_cursor() {
		let mut input = Input::new("", "");
		input.handle_input("abc");
		input.handle_input("\x7f");
		assert_eq!(input.get_value(), "ab");
		input.handle_input("\x1b[D");
		input.handle_input("X");
		assert_eq!(input.get_value(), "aXb");
	}

	#[test]
	fn paste_strips_newlines() {
		let mut input = Input::new("", "");
		input.handle_input("\x1b[200~a\nb\tc\x1b[201~");
		assert_eq!(input.get_value(), "ab    c");
	}

	#[test]
	fn kill_and_yank() {
		let mut input = Input::new("", "");
		input.handle_input("hello world");
		input.handle_input("\x15"); // ctrl+u delete to line start
		assert_eq!(input.get_value(), "");
		input.handle_input("\x19"); // ctrl+y yank
		assert_eq!(input.get_value(), "hello world");
	}

	#[test]
	fn horizontal_scroll_keeps_width() {
		let mut input = Input::new("> ", "");
		input.set_value("abcdefghijklmnopqrstuvwxyz");
		let line = input.render(10);
		assert_eq!(visible_width(&line[0]), 10);
	}

	#[test]
	fn submits_value_including_backslash() {
		use std::cell::RefCell;
		use std::rc::Rc;
		let submitted = Rc::new(RefCell::new(None));
		let sink = submitted.clone();
		let mut input = Input::new("> ", "");
		input.set_on_submit(Box::new(move |value| *sink.borrow_mut() = Some(value.to_string())));
		for ch in ["h", "e", "l", "l", "o", "\\", "\r"] {
			input.handle_input(ch);
		}
		assert_eq!(submitted.borrow().as_deref(), Some("hello\\"));
	}

	#[test]
	fn set_value_puts_cursor_at_end() {
		let mut input = Input::new("> ", "");
		input.set_value("son");
		for ch in ["n", "e", "t"] {
			input.handle_input(ch);
		}
		assert_eq!(input.get_value(), "sonnet");
		input.handle_input("\x7f");
		assert_eq!(input.get_value(), "sonne");
	}

	#[test]
	fn set_value_is_one_undo_step() {
		let mut input = Input::new("> ", "");
		for ch in ["f", "o", "o"] {
			input.handle_input(ch);
		}
		input.set_value("");
		input.handle_input("x");
		input.handle_input("\x1b[45;5u"); // ctrl+- undo removes "x"
		assert_eq!(input.get_value(), "");
		input.handle_input("\x1b[45;5u"); // undo restores the value before setValue
		assert_eq!(input.get_value(), "foo");
	}
}
