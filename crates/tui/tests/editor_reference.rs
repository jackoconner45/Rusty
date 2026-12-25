//! Ported reference cases from `packages/tui/test/editor.test.ts` (non-autocomplete sections).

use std::cell::RefCell;
use std::rc::Rc;

use rusty_tui::components::editor::{
	Editor, EditorTheme, TopBorderContext, word_wrap_line, word_wrap_line_with_segments,
};
use rusty_tui::tui::{CURSOR_MARKER, Component, FAKE_CURSOR_START, render_fake_cursor};
use rusty_tui::utils::{strip_terminal_sequences, visible_width};

fn editor() -> Editor {
	let mut editor = Editor::new();
	editor.set_terminal_rows(24);
	editor
}

fn keys(editor: &mut Editor, inputs: &[&str]) {
	for input in inputs {
		editor.handle_input(input);
	}
}

fn chars_slice(line: &str, start: usize, end: usize) -> String {
	line.chars().skip(start).take(end.saturating_sub(start)).collect()
}

#[test]
fn history_does_nothing_on_up_when_empty() {
	let mut e = editor();
	e.handle_input("\x1b[A");
	assert_eq!(e.get_text(), "");
}

#[test]
fn history_up_shows_most_recent_when_empty() {
	let mut e = editor();
	e.add_to_history("first prompt");
	e.add_to_history("second prompt");
	e.handle_input("\x1b[A");
	assert_eq!(e.get_text(), "second prompt");
}

#[test]
fn history_cycles_on_repeated_up_and_stops_at_oldest() {
	let mut e = editor();
	e.add_to_history("first");
	e.add_to_history("second");
	e.add_to_history("third");
	for expected in ["third", "second", "first", "first"] {
		e.handle_input("\x1b[A");
		assert_eq!(e.get_text(), expected);
	}
}

#[test]
fn history_up_moves_to_start_before_entering_from_draft() {
	let mut e = editor();
	e.add_to_history("prompt");
	e.set_text("draft");
	keys(&mut e, &["\x1b[D", "\x1b[D"]);
	e.handle_input("\x1b[A");
	assert_eq!(e.get_text(), "draft");
	assert_eq!(e.get_cursor(), (0, 0));
	e.handle_input("\x1b[A");
	assert_eq!(e.get_text(), "prompt");
	e.handle_input("\x1b[B");
	assert_eq!(e.get_text(), "draft");
	assert_eq!(e.get_cursor(), (0, 0));
}

#[test]
fn history_down_navigates_forward() {
	let mut e = editor();
	e.add_to_history("first");
	e.add_to_history("second");
	e.add_to_history("third");
	e.set_text("draft");
	keys(&mut e, &["\x1b[A", "\x1b[A", "\x1b[A", "\x1b[A"]);
	e.handle_input("\x1b[B");
	assert_eq!(e.get_text(), "second");
	e.handle_input("\x1b[B");
	assert_eq!(e.get_text(), "third");
	e.handle_input("\x1b[B");
	assert_eq!(e.get_text(), "draft");
}

#[test]
fn history_exits_on_typing_and_settext() {
	let mut e = editor();
	e.add_to_history("old prompt");
	e.handle_input("\x1b[A");
	e.handle_input("x");
	assert_eq!(e.get_text(), "xold prompt");
	let mut e = editor();
	e.add_to_history("first");
	e.add_to_history("second");
	e.handle_input("\x1b[A");
	e.set_text("");
	e.handle_input("\x1b[A");
	assert_eq!(e.get_text(), "second");
}

#[test]
fn history_dedupes_and_reorders() {
	let mut e = editor();
	e.add_to_history("");
	e.add_to_history("   ");
	e.add_to_history("valid");
	e.handle_input("\x1b[A");
	assert_eq!(e.get_text(), "valid");
	e.handle_input("\x1b[A");
	assert_eq!(e.get_text(), "valid");
	let mut e = editor();
	e.add_to_history("same");
	e.add_to_history("same");
	e.handle_input("\x1b[A");
	assert_eq!(e.get_text(), "same");
	e.handle_input("\x1b[A");
	assert_eq!(e.get_text(), "same");
	let mut e = editor();
	for prompt in ["first", "second", "first"] {
		e.add_to_history(prompt);
	}
	e.handle_input("\x1b[A");
	assert_eq!(e.get_text(), "first");
	e.handle_input("\x1b[A");
	assert_eq!(e.get_text(), "second");
	e.handle_input("\x1b[A");
	assert_eq!(e.get_text(), "second");
}

#[test]
fn history_readd_does_not_grow() {
	let mut e = editor();
	for prompt in ["p1", "p2", "p3", "p4", "p5"] {
		e.add_to_history(prompt);
	}
	for prompt in ["p1", "p2", "p3"] {
		e.add_to_history(prompt);
	}
	let mut seen = Vec::new();
	for _ in 0..6 {
		e.handle_input("\x1b[A");
		seen.push(e.get_text());
	}
	assert_eq!(seen, vec!["p3", "p2", "p1", "p5", "p4", "p4"]);
}

#[test]
fn history_up_moves_cursor_when_content_exists() {
	let mut e = editor();
	e.add_to_history("history item");
	e.set_text("line1\nline2");
	e.handle_input("\x1b[A");
	e.handle_input("X");
	assert_eq!(e.get_text(), "line1X\nline2");
}

#[test]
fn history_limit_100_entries() {
	let mut e = editor();
	for i in 0..105 {
		e.add_to_history(&format!("prompt {}", i));
	}
	for _ in 0..100 {
		e.handle_input("\x1b[A");
	}
	assert_eq!(e.get_text(), "prompt 5");
	e.handle_input("\x1b[A");
	assert_eq!(e.get_text(), "prompt 5");
}

#[test]
fn history_up_places_cursor_at_start_and_down_at_end() {
	let mut e = editor();
	e.add_to_history("older entry");
	e.add_to_history("line1\nline2\nline3");
	e.handle_input("\x1b[A");
	assert_eq!(e.get_text(), "line1\nline2\nline3");
	assert_eq!(e.get_cursor(), (0, 0));
	e.handle_input("\x1b[A");
	assert_eq!(e.get_text(), "older entry");
	assert_eq!(e.get_cursor(), (0, 0));

	let mut e = editor();
	e.add_to_history("older entry");
	e.add_to_history("line1\nline2\nline3");
	e.add_to_history("newer entry");
	keys(&mut e, &["\x1b[A", "\x1b[A", "\x1b[A"]);
	e.handle_input("\x1b[B");
	assert_eq!(e.get_text(), "line1\nline2\nline3");
	assert_eq!(e.get_cursor(), (2, 5));
	e.handle_input("\x1b[B");
	assert_eq!(e.get_text(), "newer entry");
}

#[test]
fn history_opposite_direction_cursor_movement_in_multiline_entry() {
	let mut e = editor();
	e.add_to_history("line1\nline2\nline3");
	e.handle_input("\x1b[A");
	assert_eq!(e.get_cursor(), (0, 0));
	e.handle_input("\x1b[B");
	assert_eq!(e.get_text(), "line1\nline2\nline3");
	assert_eq!(e.get_cursor(), (1, 0));
	e.handle_input("\x1b[A");
	assert_eq!(e.get_text(), "line1\nline2\nline3");
	assert_eq!(e.get_cursor(), (0, 0));
}

#[test]
fn state_accessors_cursor_and_lines_copy() {
	let mut e = editor();
	assert_eq!(e.get_cursor(), (0, 0));
	keys(&mut e, &["a", "b", "c"]);
	assert_eq!(e.get_cursor(), (0, 3));
	e.handle_input("\x1b[D");
	assert_eq!(e.get_cursor(), (0, 2));
	e.set_text("a\nb");
	let mut lines = e.get_lines();
	assert_eq!(lines, vec!["a", "b"]);
	lines[0] = "mutated".to_string();
	assert_eq!(e.get_lines(), vec!["a", "b"]);
}

#[test]
fn backslash_enter_workaround() {
	let mut e = editor();
	e.handle_input("\\");
	assert_eq!(e.get_text(), "\\");
	e.handle_input("\r");
	assert_eq!(e.get_text(), "\n");
	let mut e = editor();
	e.handle_input("\\");
	e.handle_input("x");
	let submitted = Rc::new(RefCell::new(None::<String>));
	let capture = submitted.clone();
	e.set_on_submit(Box::new(move |text| *capture.borrow_mut() = Some(text.to_string())));
	e.handle_input("\r");
	assert_eq!(*submitted.borrow(), Some("\\x".to_string()));
	let mut e = editor();
	keys(&mut e, &["\\", "\\", "\\"]);
	assert_eq!(e.get_text(), "\\\\\\");
	e.handle_input("\r");
	assert_eq!(e.get_text(), "\\\\\n");
}

#[test]
fn csi_u_printable_handling() {
	let mut e = editor();
	e.handle_input("\x1b[99;9u");
	assert_eq!(e.get_text(), "");
	e.handle_input("\x1b[69;2u");
	assert_eq!(e.get_text(), "E");
	let mut e = editor();
	e.handle_input("\x1b[27;2;69~");
	assert_eq!(e.get_text(), "E");
}

#[test]
fn unicode_editing_and_graphemes() {
	let mut e = editor();
	for ch in ["H", "e", "l", "l", "o", " ", "ä", "ö", "ü", " ", "😀"] {
		e.handle_input(ch);
	}
	assert_eq!(e.get_text(), "Hello äöü 😀");
	let mut e = editor();
	for ch in ["ä", "ö", "ü"] {
		e.handle_input(ch);
	}
	e.handle_input("\x7f");
	assert_eq!(e.get_text(), "äö");
	let mut e = editor();
	keys(&mut e, &["😀", "👍"]);
	e.handle_input("\x7f");
	assert_eq!(e.get_text(), "😀");
	let mut e = editor();
	keys(&mut e, &["ä", "ö", "ü", "\x1b[D", "\x1b[D", "x"]);
	assert_eq!(e.get_text(), "äxöü");
	let mut e = editor();
	keys(&mut e, &["😀", "👍", "🎉", "\x1b[D", "\x1b[D", "x"]);
	assert_eq!(e.get_text(), "😀x👍🎉");
	let mut e = editor();
	keys(&mut e, &["ä", "ö", "ü", "\n", "Ä", "Ö", "Ü"]);
	assert_eq!(e.get_text(), "äöü\nÄÖÜ");
	e.set_text("Hällö Wörld! 😀 äöüÄÖÜß");
	assert_eq!(e.get_text(), "Hällö Wörld! 😀 äöüÄÖÜß");
}

#[test]
fn scroll_indicators_center_and_truncate_with_color() {
	let width = 40;
	let mut e = editor();
	e.set_text(
		&(0..20)
			.map(|index| format!("line {}", index))
			.collect::<Vec<_>>()
			.join("\n"),
	);
	e.render(width);
	for _ in 0..10 {
		e.handle_input("\x1b[A");
	}
	let lines = e.render(width);
	assert_eq!(
		strip_terminal_sequences(&lines[0]),
		format!("{} ↑ 9 more {}", "─".repeat(15), "─".repeat(15))
	);
	assert_eq!(
		strip_terminal_sequences(lines.last().unwrap()),
		format!("{} ↓ 4 more {}", "─".repeat(15), "─".repeat(15))
	);

	let width = 10;
	let mut e = editor();
	let border_style: Rc<dyn Fn(&str) -> String> = Rc::new(|text| format!("\x1b[35m{}\x1b[39m", text));
	e.set_editor_theme(EditorTheme {
		border_color: border_style.clone(),
		..Default::default()
	});
	e.set_text(
		&(0..20)
			.map(|index| format!("line {}", index))
			.collect::<Vec<_>>()
			.join("\n"),
	);
	e.render(width);
	for _ in 0..10 {
		e.handle_input("\x1b[A");
	}
	let lines = e.render(width);
	let top = &lines[0];
	let bottom = lines.last().unwrap();
	assert!(strip_terminal_sequences(top).starts_with("─── ↑"));
	assert!(strip_terminal_sequences(bottom).starts_with("─── ↓"));
	assert_eq!(*top, border_style(&strip_terminal_sequences(top)));
	assert_eq!(*bottom, border_style(&strip_terminal_sequences(bottom)));
	for line in &lines {
		assert_eq!(visible_width(line), width);
	}
}

#[test]
fn grapheme_wrapping_widths_and_cjk() {
	for text in [
		"Hello ✅ World",
		"✅✅✅✅✅✅",
		"ำabc",
		"ຳabc",
		"日本語テスト",
		"Test ✅ OK 日本",
		"0123456789✅",
	] {
		for width in [8usize, 10, 11, 16, 20] {
			let mut e = editor();
			e.set_text(text);
			for line in e.render(width) {
				assert!(
					visible_width(&line) <= width || width == 10 && text == "日本",
					"line width {} > {} for {:?}: {:?}",
					visible_width(&line),
					width,
					text,
					line
				);
			}
		}
	}
	let mut e = editor();
	e.set_text("日本語テスト");
	let lines = e.render(11);
	let content: Vec<String> = lines[1..lines.len() - 1]
		.iter()
		.map(|line| strip_terminal_sequences(line).trim().to_string())
		.collect();
	assert_eq!(content, vec!["日本語テス", "ト"]);
	let mut e = editor();
	e.set_text("Test ✅ OK 日本");
	let lines = e.render(16);
	assert_eq!(lines.len(), 3);
}

#[test]
fn renders_cursor_on_wide_chars_and_at_end_before_wrap() {
	let mut e = editor();
	e.set_text("A✅B");
	let lines = e.render(20);
	assert!(lines[1].contains(FAKE_CURSOR_START));
	assert_eq!(visible_width(&lines[1]), 20);

	for padding_x in [0usize, 1] {
		let mut e = Editor::with_options(padding_x, 5);
		for _ in 0..9 {
			e.handle_input("a");
		}
		let lines = e.render(10 + padding_x);
		let content = &lines[1..lines.len() - 1];
		assert_eq!(content.len(), 1);
		assert!(content[0].ends_with(&render_fake_cursor(" ")));
		e.handle_input("a");
		let lines = e.render(10 + padding_x);
		let content = &lines[1..lines.len() - 1];
		assert_eq!(content.len(), 2);
	}
}

#[test]
fn word_wrap_line_cases_match_reference() {
	fn texts(line: &str, width: usize) -> Vec<String> {
		word_wrap_line(line, width).into_iter().map(|c| c.text).collect()
	}
	assert_eq!(texts("hello world", 5), vec!["hello", " ", "world"]);
	assert_eq!(texts("hello world test", 11), vec!["hello ", "world test"]);
	assert_eq!(texts("hello world test", 12), vec!["hello world ", "test"]);
	assert_eq!(texts("aaaaaaaaaaaa aaaa", 12), vec!["aaaaaaaaaaaa", " aaaa"]);
	assert_eq!(texts("      aaaaaaaaaaaa", 12), vec!["      ", "aaaaaaaaaaaa"]);
	assert_eq!(
		texts("Lorem ipsum dolor sit amet,    consectetur", 30),
		vec!["Lorem ipsum dolor sit ", "amet,    consectetur"]
	);
	assert_eq!(
		texts("Lorem ipsum dolor sit amet,              consectetur", 30),
		vec!["Lorem ipsum dolor sit ", "amet,              consectetur"]
	);
	assert_eq!(
		texts("Lorem ipsum dolor sit amet,               consectetur", 30),
		vec!["Lorem ipsum dolor sit ", "amet,               ", "consectetur"]
	);
	assert_eq!(
		texts("Lorem ipsum dolor sit amet,                         consectetur", 30),
		vec![
			"Lorem ipsum dolor sit ",
			"amet,                         ",
			"consectetur"
		]
	);
	assert_eq!(
		texts("Lorem ipsum dolor sit amet,                          consectetur", 30),
		vec![
			"Lorem ipsum dolor sit ",
			"amet,                         ",
			" consectetur"
		]
	);
	assert_eq!(
		texts(
			"Lorem ipsum dolor sit amet,                                     consectetur",
			30
		),
		vec![
			"Lorem ipsum dolor sit ",
			"amet,                         ",
			"            consectetur"
		]
	);
	let line = format!(" {}你", "a".repeat(186));
	let chunks = word_wrap_line(&line, 187);
	for chunk in &chunks {
		assert!(visible_width(&chunk.text) <= 187);
	}
	let joined: String = chunks
		.iter()
		.map(|c| chars_slice(&line, c.start_index, c.end_index))
		.collect();
	assert_eq!(joined, line);

	let marker = "[paste #1 +20 lines]".to_string();
	let line = format!("A{}B", marker);
	let segments = vec![
		("A".to_string(), 0usize),
		(marker.clone(), 1usize),
		("B".to_string(), 1 + marker.chars().count()),
	];
	let chunks = word_wrap_line_with_segments(&line, 10, &segments);
	for chunk in &chunks {
		assert!(visible_width(&chunk.text) <= 10);
	}
	let joined: String = chunks
		.iter()
		.map(|c| chars_slice(&line, c.start_index, c.end_index))
		.collect();
	assert_eq!(joined, line);

	let line = format!("{} hello world", marker);
	let mut segments: Vec<(String, usize)> = vec![(marker.clone(), 0)];
	let index = marker.chars().count();
	for (offset, ch) in " hello world".chars().enumerate() {
		segments.push((ch.to_string(), index + offset));
	}
	let chunks = word_wrap_line_with_segments(&line, 10, &segments);
	for chunk in &chunks {
		assert!(visible_width(&chunk.text) <= 10);
	}
	assert_eq!(chunks.last().unwrap().text, "world");
	let joined: String = chunks
		.iter()
		.map(|c| chars_slice(&line, c.start_index, c.end_index))
		.collect();
	assert_eq!(joined, line);
}

#[test]
fn word_wrap_rendered_cases() {
	let mut e = editor();
	e.set_text("Word1 Word2 Word3 Word4 Word5 Word6");
	for line in e.render(20) {
		assert!(visible_width(&line) <= 20);
	}
	let mut e = editor();
	e.set_text("Check https://example.com/very/long/path/that/exceeds/width here");
	for line in e.render(30) {
		assert_eq!(visible_width(&line), 30);
	}
	e.set_text("Word1   Word2    Word3");
	let lines = e.render(50);
	assert!(strip_terminal_sequences(&lines[1]).trim().contains("Word1   Word2"));
	e.set_text("");
	assert_eq!(e.render(40).len(), 3);
	e.set_text("1234567890");
	assert_eq!(e.render(11).len(), 3);
	let _ = CURSOR_MARKER;
	keys(&mut e, &["\x1b[A"]);
}

#[test]
fn kill_ring_delete_and_yank_variants() {
	let mut e = editor();
	e.set_text("foo bar baz");
	e.handle_input("\x17");
	assert_eq!(e.get_text(), "foo bar ");
	e.handle_input("\x01");
	e.handle_input("\x19");
	assert_eq!(e.get_text(), "bazfoo bar ");

	let mut e = editor();
	e.set_text("hello world");
	e.handle_input("\x01");
	for _ in 0..6 {
		e.handle_input("\x1b[C");
	}
	e.handle_input("\x15");
	assert_eq!(e.get_text(), "world");
	e.handle_input("\x19");
	assert_eq!(e.get_text(), "hello world");

	let mut e = editor();
	e.set_text("hello world");
	e.handle_input("\x01");
	e.handle_input("\x0b");
	assert_eq!(e.get_text(), "");
	e.handle_input("\x19");
	assert_eq!(e.get_text(), "hello world");

	let mut e = editor();
	e.set_text("test");
	e.handle_input("\x19");
	assert_eq!(e.get_text(), "test");
}

#[test]
fn kill_ring_alt_y_cycles_and_resets() {
	let mut e = editor();
	for round in ["first", "second", "third"] {
		e.set_text(round);
		e.handle_input("\x17");
	}
	assert_eq!(e.get_text(), "");
	e.handle_input("\x19");
	assert_eq!(e.get_text(), "third");
	e.handle_input("\x1by");
	assert_eq!(e.get_text(), "second");
	e.handle_input("\x1by");
	assert_eq!(e.get_text(), "first");
	e.handle_input("\x1by");
	assert_eq!(e.get_text(), "third");

	let mut e = editor();
	e.set_text("test");
	e.handle_input("\x17");
	e.set_text("other");
	e.handle_input("x");
	assert_eq!(e.get_text(), "otherx");
	e.handle_input("\x1by");
	assert_eq!(e.get_text(), "otherx");

	let mut e = editor();
	e.set_text("only");
	e.handle_input("\x17");
	e.handle_input("\x19");
	assert_eq!(e.get_text(), "only");
	e.handle_input("\x1by");
	assert_eq!(e.get_text(), "only");
}

#[test]
fn kill_ring_accumulates_and_break_cases() {
	let mut e = editor();
	e.set_text("one two three");
	keys(&mut e, &["\x17", "\x17", "\x17"]);
	assert_eq!(e.get_text(), "");
	e.handle_input("\x19");
	assert_eq!(e.get_text(), "one two three");

	let mut e = editor();
	e.set_text("line1\nline2\nline3");
	for expected in ["line1\nline2\n", "line1\nline2", "line1\n", "line1", ""] {
		e.handle_input("\x15");
		assert_eq!(e.get_text(), expected);
	}
	e.handle_input("\x19");
	assert_eq!(e.get_text(), "line1\nline2\nline3");

	let mut e = editor();
	e.set_text("prefix|suffix");
	e.handle_input("\x01");
	for _ in 0..6 {
		e.handle_input("\x1b[C");
	}
	keys(&mut e, &["\x0b", "\x0b"]);
	assert_eq!(e.get_text(), "prefix");
	e.handle_input("\x19");
	assert_eq!(e.get_text(), "prefix|suffix");

	let mut e = editor();
	e.set_text("foo bar baz");
	e.handle_input("\x17");
	e.handle_input("x");
	e.handle_input("\x17");
	e.handle_input("\x19");
	assert_eq!(e.get_text(), "foo bar x");
	e.handle_input("\x1by");
	assert_eq!(e.get_text(), "foo bar baz");

	let mut e = editor();
	e.set_text("first");
	e.handle_input("\x17");
	e.set_text("second");
	e.handle_input("\x17");
	e.set_text("");
	e.handle_input("\x19");
	assert_eq!(e.get_text(), "second");
	e.handle_input("x");
	e.handle_input("\x1by");
	assert_eq!(e.get_text(), "secondx");
}

#[test]
fn kill_ring_rotation_and_multiline_coalescing() {
	let mut e = editor();
	for round in ["first", "second", "third"] {
		e.set_text(round);
		e.handle_input("\x17");
	}
	e.set_text("");
	e.handle_input("\x19");
	e.handle_input("\x1by");
	assert_eq!(e.get_text(), "second");
	e.handle_input("x");
	e.set_text("");
	e.handle_input("\x19");
	assert_eq!(e.get_text(), "second");

	let mut e = editor();
	e.set_text("1\n2\n3");
	for expected in ["1\n2\n", "1\n2", "1\n", "1", ""] {
		e.handle_input("\x17");
		assert_eq!(e.get_text(), expected);
	}
	e.handle_input("\x19");
	assert_eq!(e.get_text(), "1\n2\n3");

	let mut e = editor();
	keys(&mut e, &["a", "b", "\n", "c", "d", "\x1b[A", "\x05"]);
	keys(&mut e, &["\x0b", "\x0b"]);
	assert_eq!(e.get_text(), "ab");
	e.handle_input("\x19");
	assert_eq!(e.get_text(), "ab\ncd");
}

#[test]
fn yank_in_middle_and_yank_pop_multiline() {
	let mut e = editor();
	e.set_text("word");
	e.handle_input("\x17");
	e.set_text("hello world");
	e.handle_input("\x01");
	for _ in 0..6 {
		e.handle_input("\x1b[C");
	}
	e.handle_input("\x19");
	assert_eq!(e.get_text(), "hello wordworld");

	let mut e = editor();
	e.set_text("FIRST");
	e.handle_input("\x17");
	e.set_text("SECOND");
	e.handle_input("\x17");
	e.set_text("hello world");
	e.handle_input("\x01");
	for _ in 0..6 {
		e.handle_input("\x1b[C");
	}
	e.handle_input("\x19");
	assert_eq!(e.get_text(), "hello SECONDworld");
	e.handle_input("\x1by");
	assert_eq!(e.get_text(), "hello FIRSTworld");

	let mut e = editor();
	e.set_text("SINGLE");
	e.handle_input("\x17");
	e.set_text("A\nB");
	keys(&mut e, &["\x15", "\x15", "\x15"]);
	e.set_text("hello world");
	e.handle_input("\x01");
	for _ in 0..6 {
		e.handle_input("\x1b[C");
	}
	e.handle_input("\x19");
	assert_eq!(e.get_text(), "hello A\nBworld");
	e.handle_input("\x1by");
	assert_eq!(e.get_text(), "hello SINGLEworld");
}

#[test]
fn alt_d_deletes_word_forward_and_newline() {
	let mut e = editor();
	e.set_text("hello world test");
	e.handle_input("\x01");
	e.handle_input("\x1bd");
	assert_eq!(e.get_text(), " world test");
	e.handle_input("\x1bd");
	assert_eq!(e.get_text(), " test");
	e.handle_input("\x19");
	assert_eq!(e.get_text(), "hello world test");

	let mut e = editor();
	e.set_text("line1\nline2");
	e.handle_input("\x1b[A");
	e.handle_input("\x05");
	e.handle_input("\x1bd");
	assert_eq!(e.get_text(), "line1line2");
	e.handle_input("\x19");
	assert_eq!(e.get_text(), "line1\nline2");
}

#[test]
fn undo_empty_and_coalescing() {
	let mut e = editor();
	e.handle_input("\x1b[45;5u");
	assert_eq!(e.get_text(), "");

	let mut e = editor();
	for ch in ["h", "e", "l", "l", "o", " ", "w", "o", "r", "l", "d"] {
		e.handle_input(ch);
	}
	assert_eq!(e.get_text(), "hello world");
	e.handle_input("\x1b[45;5u");
	assert_eq!(e.get_text(), "hello");
	e.handle_input("\x1b[45;5u");
	assert_eq!(e.get_text(), "");

	let mut e = editor();
	for ch in ["h", "e", "l", "l", "o", " ", " "] {
		e.handle_input(ch);
	}
	for expected in ["hello ", "hello", ""] {
		e.handle_input("\x1b[45;5u");
		assert_eq!(e.get_text(), expected);
	}

	let mut e = editor();
	for ch in ["h", "e", "l", "l", "o", "\n", "w", "o", "r", "l", "d"] {
		e.handle_input(ch);
	}
	for expected in ["hello\n", "hello", ""] {
		e.handle_input("\x1b[45;5u");
		assert_eq!(e.get_text(), expected);
	}
}

#[test]
fn undo_deletes_and_editing_ops() {
	let mut e = editor();
	e.set_text("abcdef");
	e.handle_input("\x1b[27;2;127~");
	e.handle_input("\x1b[127;2u");
	assert_eq!(e.get_text(), "abcd");
	e.handle_input("\x1b[H");
	e.handle_input("\x1b[3;2~");
	assert_eq!(e.get_text(), "bcd");

	let mut e = editor();
	for ch in ["h", "e", "l", "l", "o"] {
		e.handle_input(ch);
	}
	e.handle_input("\x7f");
	assert_eq!(e.get_text(), "hell");
	e.handle_input("\x1b[45;5u");
	assert_eq!(e.get_text(), "hello");

	let mut e = editor();
	for ch in ["h", "e", "l", "l", "o"] {
		e.handle_input(ch);
	}
	e.handle_input("\x01");
	e.handle_input("\x1b[C");
	e.handle_input("\x1b[3~");
	assert_eq!(e.get_text(), "hllo");
	e.handle_input("\x1b[45;5u");
	assert_eq!(e.get_text(), "hello");

	let mut e = editor();
	for ch in ["h", "e", "l", "l", "o", " ", "w", "o", "r", "l", "d"] {
		e.handle_input(ch);
	}
	e.handle_input("\x17");
	assert_eq!(e.get_text(), "hello ");
	e.handle_input("\x1b[45;5u");
	assert_eq!(e.get_text(), "hello world");
}

#[test]
fn undo_ctrl_k_and_ctrl_u() {
	let mut e = editor();
	for ch in ["h", "e", "l", "l", "o", " ", "w", "o", "r", "l", "d"] {
		e.handle_input(ch);
	}
	e.handle_input("\x01");
	for _ in 0..6 {
		e.handle_input("\x1b[C");
	}
	e.handle_input("\x0b");
	assert_eq!(e.get_text(), "hello ");
	e.handle_input("\x1b[45;5u");
	assert_eq!(e.get_text(), "hello world");
	e.handle_input("|");
	assert_eq!(e.get_text(), "hello |world");

	let mut e = editor();
	for ch in ["h", "e", "l", "l", "o", " ", "w", "o", "r", "l", "d"] {
		e.handle_input(ch);
	}
	e.handle_input("\x01");
	for _ in 0..6 {
		e.handle_input("\x1b[C");
	}
	e.handle_input("\x15");
	assert_eq!(e.get_text(), "world");
	e.handle_input("\x1b[45;5u");
	assert_eq!(e.get_text(), "hello world");
}

#[test]
fn undo_yank_and_paste_atomic() {
	let mut e = editor();
	for ch in ["h", "e", "l", "l", "o", " "] {
		e.handle_input(ch);
	}
	keys(&mut e, &["\x17", "\x19"]);
	assert_eq!(e.get_text(), "hello ");
	e.handle_input("\x1b[45;5u");
	assert_eq!(e.get_text(), "");

	let mut e = editor();
	e.set_text("hello world");
	e.handle_input("\x01");
	for _ in 0..5 {
		e.handle_input("\x1b[C");
	}
	e.handle_input("\x1b[200~beep boop\x1b[201~");
	assert_eq!(e.get_text(), "hellobeep boop world");
	e.handle_input("\x1b[45;5u");
	assert_eq!(e.get_text(), "hello world");
	e.handle_input("|");
	assert_eq!(e.get_text(), "hello| world");

	let mut e = editor();
	e.set_text("hello world");
	e.handle_input("\x01");
	for _ in 0..5 {
		e.handle_input("\x1b[C");
	}
	e.handle_input("\x1b[200~line1\nline2\nline3\x1b[201~");
	assert_eq!(e.get_text(), "helloline1\nline2\nline3 world");
	e.handle_input("\x1b[45;5u");
	assert_eq!(e.get_text(), "hello world");
}

#[test]
fn paste_csi_ctrl_decoding_and_no_autocomplete() {
	let mut e = editor();
	e.handle_input("\x1b[200~line1\x1b[106;5uline2\x1b[106;5uline3\x1b[201~");
	assert_eq!(e.get_text(), "line1\nline2\nline3");

	let calls = Rc::new(RefCell::new(0usize));
	struct NoopProvider {
		calls: Rc<RefCell<usize>>,
	}
	impl rusty_tui::autocomplete::AutocompleteProvider for NoopProvider {
		fn get_suggestions(
			&self,
			_lines: &[String],
			_cursor_line: usize,
			_cursor_col: usize,
			_force: bool,
		) -> Option<rusty_tui::autocomplete::AutocompleteSuggestions> {
			*self.calls.borrow_mut() += 1;
			None
		}
		fn apply_completion(
			&self,
			lines: &[String],
			cursor_line: usize,
			cursor_col: usize,
			item: &rusty_tui::autocomplete::AutocompleteItem,
			prefix: &str,
		) -> rusty_tui::autocomplete::AppliedCompletion {
			let mut lines = lines.to_vec();
			let chars: Vec<char> = lines[cursor_line].chars().collect();
			let start = cursor_col.saturating_sub(prefix.chars().count());
			let before: String = chars[..start].iter().collect();
			let after: String = chars[cursor_col.min(chars.len())..].iter().collect();
			lines[cursor_line] = format!("{}{}{}", before, item.value, after);
			rusty_tui::autocomplete::AppliedCompletion {
				lines,
				cursor_line,
				cursor_col: start + item.value.chars().count(),
			}
		}
	}
	let mut e = editor();
	e.set_autocomplete_provider(Box::new(NoopProvider { calls: calls.clone() }));
	e.handle_input("\x1b[200~look at @node_modules/react/index.js please\x1b[201~");
	assert_eq!(e.get_text(), "look at @node_modules/react/index.js please");
	assert_eq!(*calls.borrow(), 0);
	assert!(!e.is_showing_autocomplete());
}

#[test]
fn insert_text_at_cursor_and_line_endings() {
	let mut e = editor();
	e.set_text("hello world");
	e.handle_input("\x01");
	for _ in 0..5 {
		e.handle_input("\x1b[C");
	}
	e.insert_text_at_cursor("/tmp/image.png");
	assert_eq!(e.get_text(), "hello/tmp/image.png world");
	e.handle_input("\x1b[45;5u");
	assert_eq!(e.get_text(), "hello world");
	e.handle_input("|");
	assert_eq!(e.get_text(), "hello| world");

	let mut e = editor();
	e.set_text("hello world");
	e.handle_input("\x01");
	for _ in 0..5 {
		e.handle_input("\x1b[C");
	}
	e.insert_text_at_cursor("line1\nline2\nline3");
	assert_eq!(e.get_text(), "helloline1\nline2\nline3 world");
	assert_eq!(e.get_cursor(), (2, 5));
	e.handle_input("\x1b[45;5u");
	assert_eq!(e.get_text(), "hello world");

	let mut e = editor();
	e.set_text("");
	e.insert_text_at_cursor("a\r\nb\r\nc");
	assert_eq!(e.get_text(), "a\nb\nc");
	e.handle_input("\x1b[45;5u");
	assert_eq!(e.get_text(), "");
	e.insert_text_at_cursor("x\ry\rz");
	assert_eq!(e.get_text(), "x\ny\nz");
}

#[test]
fn undo_settext_submit_history_and_cursor_units() {
	let mut e = editor();
	for ch in ["h", "e", "l", "l", "o", " ", "w", "o", "r", "l", "d"] {
		e.handle_input(ch);
	}
	e.set_text("");
	e.handle_input("\x1b[45;5u");
	assert_eq!(e.get_text(), "hello world");

	let mut e = editor();
	let submitted = Rc::new(RefCell::new(None::<String>));
	let capture = submitted.clone();
	e.set_on_submit(Box::new(move |text| *capture.borrow_mut() = Some(text.to_string())));
	keys(&mut e, &["h", "e", "l", "l", "o", "\r"]);
	assert_eq!(*submitted.borrow(), Some("hello".to_string()));
	assert_eq!(e.get_text(), "");
	e.handle_input("\x1b[45;5u");
	assert_eq!(e.get_text(), "");

	let mut e = editor();
	e.add_to_history("hello");
	keys(&mut e, &["w", "o", "r", "l", "d", "\x17", "\x1b[A"]);
	assert_eq!(e.get_text(), "hello");
	e.handle_input("\x1b[45;5u");
	assert_eq!(e.get_text(), "");
	e.handle_input("\x1b[45;5u");
	assert_eq!(e.get_text(), "world");

	let mut e = editor();
	for prompt in ["first", "second", "third"] {
		e.add_to_history(prompt);
	}
	keys(&mut e, &["c", "u", "r", "r", "e", "n", "t", "\x17"]);
	assert_eq!(e.get_text(), "");
	keys(&mut e, &["\x1b[A", "\x1b[A", "\x1b[A"]);
	assert_eq!(e.get_text(), "first");
	e.handle_input("\x1b[45;5u");
	assert_eq!(e.get_text(), "");
	e.handle_input("\x1b[45;5u");
	assert_eq!(e.get_text(), "current");

	let mut e = editor();
	for ch in ["h", "e", "l", "l", "o", " ", "w", "o", "r", "l", "d"] {
		e.handle_input(ch);
	}
	for _ in 0..5 {
		e.handle_input("\x1b[D");
	}
	for ch in ["l", "o", "l"] {
		e.handle_input(ch);
	}
	assert_eq!(e.get_text(), "hello lolworld");
	e.handle_input("\x1b[45;5u");
	assert_eq!(e.get_text(), "hello world");
	e.handle_input("|");
	assert_eq!(e.get_text(), "hello |world");
}

#[test]
fn noop_delete_does_not_push_undo() {
	let mut e = editor();
	for ch in ["h", "e", "l", "l", "o"] {
		e.handle_input(ch);
	}
	keys(&mut e, &["\x17", "\x17", "\x17"]);
	assert_eq!(e.get_text(), "");
	e.handle_input("\x1b[45;5u");
	assert_eq!(e.get_text(), "hello");
}

#[test]
fn undo_restores_autocomplete() {
	struct TestProvider;
	impl rusty_tui::autocomplete::AutocompleteProvider for TestProvider {
		fn get_suggestions(
			&self,
			lines: &[String],
			_cursor_line: usize,
			cursor_col: usize,
			_force: bool,
		) -> Option<rusty_tui::autocomplete::AutocompleteSuggestions> {
			let text = lines.first().cloned().unwrap_or_default();
			let prefix: String = text.chars().take(cursor_col).collect();
			if prefix == "di" {
				Some(rusty_tui::autocomplete::AutocompleteSuggestions {
					items: vec![rusty_tui::autocomplete::AutocompleteItem::new("dist/", "dist/")],
					prefix: "di".to_string(),
				})
			} else {
				None
			}
		}
		fn apply_completion(
			&self,
			lines: &[String],
			cursor_line: usize,
			cursor_col: usize,
			item: &rusty_tui::autocomplete::AutocompleteItem,
			prefix: &str,
		) -> rusty_tui::autocomplete::AppliedCompletion {
			let mut lines = lines.to_vec();
			let chars: Vec<char> = lines[cursor_line].chars().collect();
			let start = cursor_col.saturating_sub(prefix.chars().count());
			let before: String = chars[..start].iter().collect();
			let after: String = chars[cursor_col.min(chars.len())..].iter().collect();
			lines[cursor_line] = format!("{}{}{}", before, item.value, after);
			rusty_tui::autocomplete::AppliedCompletion {
				lines,
				cursor_line,
				cursor_col: start + item.value.chars().count(),
			}
		}
		fn should_trigger_file_completion(&self, _lines: &[String], _cursor_line: usize, _cursor_col: usize) -> bool {
			true
		}
	}
	let mut e = editor();
	e.set_autocomplete_provider(Box::new(TestProvider));
	keys(&mut e, &["d", "i"]);
	assert_eq!(e.get_text(), "di");
	e.handle_input("\t");
	assert_eq!(e.get_text(), "dist/");
	assert!(!e.is_showing_autocomplete());
	e.handle_input("\x1b[45;5u");
	assert_eq!(e.get_text(), "di");
}

#[test]
fn jump_forward_and_backward_with_cases_and_cancel() {
	let mut e = editor();
	e.set_text("hello world");
	e.handle_input("\x01");
	e.handle_input("\x1d");
	e.handle_input("o");
	assert_eq!(e.get_cursor(), (0, 4));

	let mut e = editor();
	e.set_text("hello world");
	e.handle_input("\x01");
	for _ in 0..4 {
		e.handle_input("\x1b[C");
	}
	keys(&mut e, &["\x1d", "o"]);
	assert_eq!(e.get_cursor(), (0, 7));

	let mut e = editor();
	e.set_text("abc\ndef\nghi");
	keys(&mut e, &["\x1b[A", "\x1b[A", "\x01", "\x1d", "g"]);
	assert_eq!(e.get_cursor(), (2, 0));

	let mut e = editor();
	e.set_text("hello world");
	keys(&mut e, &["\x1b\x1d", "o"]);
	assert_eq!(e.get_cursor(), (0, 7));

	let mut e = editor();
	e.set_text("abc\ndef\nghi");
	keys(&mut e, &["\x1b\x1d", "a"]);
	assert_eq!(e.get_cursor(), (0, 0));

	let mut e = editor();
	e.set_text("hello world");
	e.handle_input("\x01");
	keys(&mut e, &["\x1d", "z"]);
	assert_eq!(e.get_cursor(), (0, 0));

	let mut e = editor();
	e.set_text("hello world");
	keys(&mut e, &["\x1b\x1d", "z"]);
	assert_eq!(e.get_cursor(), (0, 11));

	let mut e = editor();
	e.set_text("Hello World");
	e.handle_input("\x01");
	keys(&mut e, &["\x1d", "h"]);
	assert_eq!(e.get_cursor(), (0, 0));
	keys(&mut e, &["\x1d", "W"]);
	assert_eq!(e.get_cursor(), (0, 6));

	let mut e = editor();
	e.set_text("hello world");
	e.handle_input("\x01");
	keys(&mut e, &["\x1d", "\x1d", "o"]);
	assert_eq!(e.get_text(), "ohello world");

	let mut e = editor();
	e.set_text("hello world");
	e.handle_input("\x01");
	keys(&mut e, &["\x1d", "\x1b"]);
	assert_eq!(e.get_cursor(), (0, 0));
	e.handle_input("o");
	assert_eq!(e.get_text(), "ohello world");

	let mut e = editor();
	e.set_text("hello world");
	keys(&mut e, &["\x1b\x1d", "\x1b\x1d", "o"]);
	assert_eq!(e.get_text(), "hello worldo");

	let mut e = editor();
	e.set_text("foo(bar) = baz;");
	e.handle_input("\x01");
	keys(&mut e, &["\x1d", "("]);
	assert_eq!(e.get_cursor(), (0, 3));
	keys(&mut e, &["\x1d", "="]);
	assert_eq!(e.get_cursor(), (0, 9));

	let mut e = editor();
	e.set_text("");
	keys(&mut e, &["\x1d", "x"]);
	assert_eq!(e.get_cursor(), (0, 0));

	let mut e = editor();
	e.set_text("hello world");
	e.handle_input("\x01");
	e.handle_input("x");
	keys(&mut e, &["\x1d", "o", "Y"]);
	assert_eq!(e.get_text(), "xhellYo world");
	e.handle_input("\x1b[45;5u");
	assert_eq!(e.get_text(), "xhello world");
}

fn position_cursor(e: &mut Editor, line: usize, col: usize) {
	for _ in 0..20 {
		e.handle_input("\x1b[A");
	}
	for _ in 0..line {
		e.handle_input("\x1b[B");
	}
	e.handle_input("\x01");
	for _ in 0..col {
		e.handle_input("\x1b[C");
	}
}

#[test]
fn sticky_column_preserved_through_shorter_lines() {
	let mut e = editor();
	e.set_text("2222222222x222\n\n1111111111_111111111111");
	assert_eq!(e.get_cursor(), (2, 23));
	e.handle_input("\x01");
	for _ in 0..10 {
		e.handle_input("\x1b[C");
	}
	assert_eq!(e.get_cursor(), (2, 10));
	e.handle_input("\x1b[A");
	assert_eq!(e.get_cursor(), (1, 0));
	e.handle_input("\x1b[A");
	assert_eq!(e.get_cursor(), (0, 10));

	let mut e = editor();
	e.set_text("1111111111_111\n\n2222222222x222222222222");
	keys(&mut e, &["\x1b[A", "\x1b[A", "\x01"]);
	for _ in 0..10 {
		e.handle_input("\x1b[C");
	}
	assert_eq!(e.get_cursor(), (0, 10));
	e.handle_input("\x1b[B");
	assert_eq!(e.get_cursor(), (1, 0));
	e.handle_input("\x1b[B");
	assert_eq!(e.get_cursor(), (2, 10));
}

#[test]
fn sticky_column_resets_on_horizontal_typing_backspace_and_boundaries() {
	let mut e = editor();
	e.set_text("1234567890\n\n1234567890");
	e.handle_input("\x01");
	for _ in 0..5 {
		e.handle_input("\x1b[C");
	}
	keys(&mut e, &["\x1b[A", "\x1b[A", "\x1b[D", "\x1b[B", "\x1b[B"]);
	assert_eq!(e.get_cursor(), (2, 4));

	let mut e = editor();
	e.set_text("1234567890\n\n1234567890");
	keys(&mut e, &["\x1b[A", "\x1b[A", "\x01"]);
	for _ in 0..5 {
		e.handle_input("\x1b[C");
	}
	keys(&mut e, &["\x1b[B", "\x1b[B", "\x1b[C", "\x1b[A", "\x1b[A"]);
	assert_eq!(e.get_cursor(), (0, 6));

	let mut e = editor();
	e.set_text("1234567890\n\n1234567890");
	e.handle_input("\x01");
	for _ in 0..8 {
		e.handle_input("\x1b[C");
	}
	keys(&mut e, &["\x1b[A", "\x1b[A", "X"]);
	assert_eq!(e.get_cursor(), (0, 9));
	keys(&mut e, &["\x1b[B", "\x1b[B"]);
	assert_eq!(e.get_cursor(), (2, 9));

	let mut e = editor();
	e.set_text("1234567890\n\n1234567890");
	e.handle_input("\x01");
	for _ in 0..8 {
		e.handle_input("\x1b[C");
	}
	keys(&mut e, &["\x1b[A", "\x1b[A", "\x7f"]);
	assert_eq!(e.get_cursor(), (0, 7));
	keys(&mut e, &["\x1b[B", "\x1b[B"]);
	assert_eq!(e.get_cursor(), (2, 7));

	let mut e = editor();
	e.set_text("1234567890\n\n1234567890");
	e.handle_input("\x01");
	for _ in 0..8 {
		e.handle_input("\x1b[C");
	}
	keys(&mut e, &["\x1b[A", "\x01", "\x1b[A"]);
	assert_eq!(e.get_cursor(), (0, 0));

	let mut e = editor();
	e.set_text("12345\n\n1234567890");
	e.handle_input("\x01");
	for _ in 0..3 {
		e.handle_input("\x1b[C");
	}
	keys(&mut e, &["\x1b[A", "\x1b[A", "\x05", "\x1b[B", "\x1b[B"]);
	assert_eq!(e.get_cursor(), (2, 5));
}

#[test]
fn sticky_column_resets_on_word_movement_undo_and_multiple_moves() {
	let mut e = editor();
	e.set_text("hello world\n\nhello world");
	keys(&mut e, &["\x1b[A", "\x1b[A", "\x1b[1;5D"]);
	assert_eq!(e.get_cursor(), (0, 6));
	keys(&mut e, &["\x1b[B", "\x1b[B"]);
	assert_eq!(e.get_cursor(), (2, 6));

	let mut e = editor();
	e.set_text("hello world\n\nhello world");
	keys(&mut e, &["\x1b[A", "\x1b[A", "\x01", "\x1b[B", "\x1b[B", "\x1b[1;5C"]);
	assert_eq!(e.get_cursor(), (2, 5));
	keys(&mut e, &["\x1b[A", "\x1b[A"]);
	assert_eq!(e.get_cursor(), (0, 5));

	let mut e = editor();
	e.set_text("1234567890\n\n1234567890");
	keys(&mut e, &["\x1b[A", "\x1b[A", "\x01"]);
	for _ in 0..8 {
		e.handle_input("\x1b[C");
	}
	keys(&mut e, &["\x1b[B", "\x1b[B", "X", "\x1b[A", "\x1b[A"]);
	assert_eq!(e.get_cursor(), (0, 9));
	e.handle_input("\x1b[45;5u");
	assert_eq!(e.get_text(), "1234567890\n\n1234567890");
	assert_eq!(e.get_cursor(), (2, 8));
	keys(&mut e, &["\x1b[A", "\x1b[A"]);
	assert_eq!(e.get_cursor(), (0, 8));

	let mut e = editor();
	e.set_text("1234567890\nab\ncd\nef\n1234567890");
	e.handle_input("\x01");
	for _ in 0..7 {
		e.handle_input("\x1b[C");
	}
	for expected in [(3, 2), (2, 2), (1, 2), (0, 7)] {
		e.handle_input("\x1b[A");
		assert_eq!(e.get_cursor(), expected);
	}
	for expected in [(1, 2), (2, 2), (3, 2), (4, 7)] {
		e.handle_input("\x1b[B");
		assert_eq!(e.get_cursor(), expected);
	}
}

#[test]
fn sticky_column_wrapped_lines_and_resize_cases() {
	let mut e = editor();
	e.set_text("short\n123456789012345678901234567890");
	e.render(15);
	assert_eq!(e.get_cursor(), (1, 30));
	e.handle_input("\x1b[A");
	assert_eq!(e.get_cursor().0, 1);
	e.handle_input("\x1b[A");
	assert_eq!(e.get_cursor().0, 1);
	e.handle_input("\x1b[A");
	assert_eq!(e.get_cursor().0, 0);

	let mut e = editor();
	e.set_text("1234567890\n\n1234567890");
	e.handle_input("\x01");
	for _ in 0..8 {
		e.handle_input("\x1b[C");
	}
	e.handle_input("\x1b[A");
	e.set_text("abcdefghij\n\nabcdefghij");
	assert_eq!(e.get_cursor(), (2, 10));
	keys(&mut e, &["\x1b[A", "\x1b[A"]);
	assert_eq!(e.get_cursor(), (0, 10));

	let mut e = editor();
	e.set_text("111111111x1111111111\n\n333333333_");
	keys(&mut e, &["\x1b[A", "\x1b[A", "\x05"]);
	assert_eq!(e.get_cursor(), (0, 20));
	keys(&mut e, &["\x1b[B", "\x1b[B", "\x1b[C"]);
	assert_eq!(e.get_cursor(), (2, 10));
	keys(&mut e, &["\x1b[A", "\x1b[A"]);
	assert_eq!(e.get_cursor(), (0, 10));

	let mut e = editor();
	e.set_text("12345678901234567890\n\n12345678901234567890");
	e.handle_input("\x01");
	for _ in 0..15 {
		e.handle_input("\x1b[C");
	}
	keys(&mut e, &["\x1b[A", "\x1b[A"]);
	assert_eq!(e.get_cursor(), (0, 15));
	e.render(12);
	keys(&mut e, &["\x1b[B", "\x1b[B"]);
	assert_eq!(e.get_cursor().1, 4);

	let mut e = editor();
	e.set_text("short\n12345678901234567890");
	e.handle_input("\x01");
	for _ in 0..15 {
		e.handle_input("\x1b[C");
	}
	e.handle_input("\x1b[A");
	assert_eq!(e.get_cursor(), (0, 5));
	e.render(10);
	e.handle_input("\x1b[B");
	assert_eq!(e.get_cursor(), (1, 8));
	e.handle_input("\x1b[A");
	assert_eq!(e.get_cursor(), (0, 5));
	e.render(80);
	e.handle_input("\x1b[B");
	assert_eq!(e.get_cursor(), (1, 15));

	let mut e = editor();
	e.set_text("abcdefghijklmnopqr\n123456789012345678");
	position_cursor(&mut e, 0, 18);
	e.render(10);
	e.handle_input("\x1b[B");
	assert_eq!(e.get_cursor(), (1, 8));
	e.render(80);
	e.handle_input("\x1b[A");
	assert_eq!(e.get_cursor(), (0, 8));
	e.handle_input("\x1b[B");
	assert_eq!(e.get_cursor(), (1, 8));

	let mut e = editor();
	e.set_text("abcdefghijklmnopqr\n123456789012345678\nab");
	position_cursor(&mut e, 0, 18);
	e.render(10);
	e.handle_input("\x1b[B");
	assert_eq!(e.get_cursor(), (1, 8));
	e.render(80);
	e.handle_input("\x1b[B");
	assert_eq!(e.get_cursor(), (2, 2));
	e.handle_input("\x1b[A");
	assert_eq!(e.get_cursor(), (1, 8));
}

fn big_paste(tag: &str) -> String {
	(0..12).map(|i| format!("{}{}", tag, i)).collect::<Vec<_>>().join("\n")
}

fn paste_with_marker(e: &mut Editor) -> String {
	let content = "line\n".repeat(20);
	let content = content.trim_end();
	e.handle_input(&format!("\x1b[200~{}\x1b[201~", content));
	e.get_text()
}

fn marker_text(text: &str) -> String {
	let start = text.find("[paste #").expect("marker");
	let rest = &text[start..];
	let end = rest.find(']').expect("close") + 1;
	rest[..end].to_string()
}

#[test]
fn paste_marker_is_atomic_for_arrows_delete_and_word_movement() {
	let mut e = editor();
	let text = paste_with_marker(&mut e);
	assert!(text.starts_with("[paste #1 +20 lines]"));

	let mut e = editor();
	e.handle_input("A");
	paste_with_marker(&mut e);
	e.handle_input("B");
	e.handle_input("\x01");
	assert_eq!(e.get_cursor(), (0, 0));
	e.handle_input("\x1b[C");
	assert_eq!(e.get_cursor(), (0, 1));
	e.handle_input("\x1b[C");
	let marker = marker_text(&e.get_text());
	assert_eq!(e.get_cursor(), (0, 1 + marker.chars().count()));
	e.handle_input("\x1b[C");
	assert_eq!(e.get_cursor(), (0, 1 + marker.chars().count() + 1));

	let mut e = editor();
	e.handle_input("A");
	paste_with_marker(&mut e);
	e.handle_input("B");
	let marker = marker_text(&e.get_text());
	e.handle_input("\x1b[D");
	assert_eq!(e.get_cursor(), (0, 1 + marker.chars().count()));
	e.handle_input("\x1b[D");
	assert_eq!(e.get_cursor(), (0, 1));
	e.handle_input("\x1b[D");
	assert_eq!(e.get_cursor(), (0, 0));

	let mut e = editor();
	e.handle_input("A");
	paste_with_marker(&mut e);
	e.handle_input("B");
	e.handle_input("\x01");
	e.handle_input("\x1b[C");
	e.handle_input("\x1b[C");
	e.handle_input("\x7f");
	assert_eq!(e.get_text(), "AB");
	assert_eq!(e.get_cursor(), (0, 1));

	let mut e = editor();
	e.handle_input("A");
	paste_with_marker(&mut e);
	e.handle_input("B");
	e.handle_input("\x01");
	e.handle_input("\x1b[C");
	e.handle_input("\x1b[3~");
	assert_eq!(e.get_text(), "AB");
	assert_eq!(e.get_cursor(), (0, 1));

	let mut e = editor();
	keys(&mut e, &["X", " "]);
	paste_with_marker(&mut e);
	keys(&mut e, &[" ", "Y"]);
	let marker = marker_text(&e.get_text());
	e.handle_input("\x01");
	e.handle_input("\x1b[1;5C");
	assert_eq!(e.get_cursor(), (0, 1));
	e.handle_input("\x1b[1;5C");
	assert_eq!(e.get_cursor(), (0, 2 + marker.chars().count()));
}

#[test]
fn paste_marker_undo_and_registry_restoration() {
	let mut e = editor();
	e.handle_input("A");
	paste_with_marker(&mut e);
	e.handle_input("B");
	let before = e.get_text();
	e.handle_input("\x01");
	keys(&mut e, &["\x1b[C", "\x1b[C"]);
	e.handle_input("\x7f");
	assert_eq!(e.get_text(), "AB");
	e.handle_input("\x1b[45;5u");
	assert_eq!(e.get_text(), before);

	let submitted = Rc::new(RefCell::new(None::<String>));
	let capture = submitted.clone();
	let mut e = editor();
	e.set_on_submit(Box::new(move |text| *capture.borrow_mut() = Some(text.to_string())));
	let paste = big_paste("alpha");
	e.handle_input(&format!("\x1b[200~{}\x1b[201~", paste));
	keys(&mut e, &["\x7f", "\x1b[45;5u", "\r"]);
	assert_eq!(*submitted.borrow(), Some(paste));

	let submitted = Rc::new(RefCell::new(None::<String>));
	let capture = submitted.clone();
	let mut e = editor();
	e.set_on_submit(Box::new(move |text| *capture.borrow_mut() = Some(text.to_string())));
	let paste_a = big_paste("alpha");
	let paste_b = big_paste("beta");
	e.handle_input(&format!("\x1b[200~{}\x1b[201~", paste_a));
	e.handle_input(&format!("\x1b[200~{}\x1b[201~", paste_b));
	keys(&mut e, &["\x01", "\x1b[C", "\x7f", "\x1b[45;5u", "\r"]);
	assert_eq!(*submitted.borrow(), Some(format!("{}{}", paste_a, paste_b)));

	let submitted = Rc::new(RefCell::new(None::<String>));
	let capture = submitted.clone();
	let mut e = editor();
	e.set_on_submit(Box::new(move |text| *capture.borrow_mut() = Some(text.to_string())));
	let paste_a = big_paste("alpha");
	let paste_b = big_paste("beta");
	let paste_c = big_paste("gamma");
	e.handle_input(&format!("\x1b[200~{}\x1b[201~", paste_a));
	e.handle_input("\x01");
	e.handle_input(&format!("\x1b[200~{}\x1b[201~", paste_b));
	e.handle_input("\x01");
	e.handle_input(&format!("\x1b[200~{}\x1b[201~", paste_c));
	keys(&mut e, &["\x05", "\x7f", "\r"]);
	assert_eq!(*submitted.borrow(), Some(format!("{}{}", paste_c, paste_b)));
}

#[test]
fn paste_marker_short_renumber_and_registry_undone() {
	let submitted = Rc::new(RefCell::new(None::<String>));
	let capture = submitted.clone();
	let mut e = editor();
	e.set_on_submit(Box::new(move |text| *capture.borrow_mut() = Some(text.to_string())));
	let paste_a = big_paste("alpha");
	let paste_b = big_paste("beta");
	e.handle_input(&format!("\x1b[200~{}\x1b[201~", paste_a));
	e.handle_input(&format!("\x1b[200~{}\x1b[201~", paste_b));
	e.handle_input("\x15");
	for ch in "[paste #1][paste #2]".chars() {
		e.handle_input(&ch.to_string());
	}
	e.handle_input("\x1b[D");
	e.handle_input("\x7f");
	assert_eq!(e.get_text(), "[paste #1]");
	e.handle_input("\r");
	assert_eq!(*submitted.borrow(), Some(paste_b));

	let submitted = Rc::new(RefCell::new(None::<String>));
	let capture = submitted.clone();
	let mut e = editor();
	e.set_on_submit(Box::new(move |text| *capture.borrow_mut() = Some(text.to_string())));
	let paste = big_paste("alpha");
	e.handle_input(&format!("\x1b[200~{}\x1b[201~", paste));
	e.set_text("replacement");
	e.handle_input("\x1b[45;5u");
	e.handle_input("\r");
	assert_eq!(*submitted.borrow(), Some(paste));
}

#[test]
fn paste_marker_multiple_in_line_and_manual_fake_marker() {
	let mut e = editor();
	paste_with_marker(&mut e);
	e.handle_input(" ");
	paste_with_marker(&mut e);
	let text = e.get_text();
	let first = text.find(']').unwrap() + 1;
	let second_start = first + 1;
	let second_end = second_start + text[second_start..].find(']').unwrap() + 1;
	let marker1 = text[..first].to_string();
	let marker2 = text[second_start..second_end].to_string();
	e.handle_input("\x01");
	e.handle_input("\x1b[C");
	assert_eq!(e.get_cursor(), (0, marker1.chars().count()));
	e.handle_input("\x1b[C");
	assert_eq!(e.get_cursor(), (0, marker1.chars().count() + 1));
	e.handle_input("\x1b[C");
	assert_eq!(
		e.get_cursor(),
		(0, marker1.chars().count() + 1 + marker2.chars().count())
	);

	let mut e = editor();
	let fake = "[paste #99 +5 lines]";
	for ch in fake.chars() {
		e.handle_input(&ch.to_string());
	}
	assert_eq!(e.get_text(), fake);
	e.handle_input("\x01");
	e.handle_input("\x1b[C");
	assert_eq!(e.get_cursor(), (0, 1));
}

#[test]
fn paste_marker_narrow_render_and_tricky_wrap() {
	let mut e = editor();
	let big = "line\n".repeat(47);
	e.handle_input(&format!("\x1b[200~{}\x1b[201~", big.trim_end()));
	let marker = marker_text(&e.get_text());
	assert!(visible_width(&marker) > 8);
	for line in e.render(8) {
		assert!(visible_width(&line) <= 8, "line={:?} w={}", line, visible_width(&line));
	}

	let mut e = editor();
	for _ in 0..35 {
		e.handle_input("b");
	}
	let big = "line\n".repeat(27);
	e.handle_input(&format!("\x1b[200~{}\x1b[201~", big.trim_end()));
	for _ in 0..4 {
		e.handle_input("b");
	}
	for _ in 0..5 {
		e.handle_input("\x1b[D");
	}
	for line in e.render(54) {
		assert!(visible_width(&line) <= 54, "line={:?} w={}", line, visible_width(&line));
	}

	let mut e = editor();
	e.handle_input(" ");
	for _ in 0..35 {
		e.handle_input("b");
	}
	let big = "line\n".repeat(27);
	e.handle_input(&format!("\x1b[200~{}\x1b[201~", big.trim_end()));
	for _ in 0..4 {
		e.handle_input("b");
	}
	for line in e.render(54) {
		assert!(visible_width(&line) <= 54);
	}
}

#[test]
fn paste_expands_literally_and_submits_literally() {
	let pasted_text = (1..=10)
		.map(|i| format!("line {}", i))
		.chain(std::iter::once("tokens $1 $2 $& $$ $` $' end".to_string()))
		.collect::<Vec<_>>()
		.join("\n");
	let mut e = editor();
	e.handle_input(&format!("\x1b[200~{}\x1b[201~", pasted_text));
	assert!(e.get_text().starts_with("[paste #"));
	assert_eq!(e.get_expanded_text(), pasted_text);

	let submitted = Rc::new(RefCell::new(None::<String>));
	let capture = submitted.clone();
	let mut e = editor();
	e.set_on_submit(Box::new(move |text| *capture.borrow_mut() = Some(text.to_string())));
	e.handle_input(&format!("\x1b[200~{}\x1b[201~", pasted_text));
	e.handle_input("\r");
	assert_eq!(*submitted.borrow(), Some(pasted_text));
}

#[test]
fn sticky_column_snaps_and_skips_paste_marker_visual_lines() {
	let mut e = editor();
	e.set_text("12345678901234567890\n\nhello ");
	let big = "x".repeat(2000);
	e.handle_input(&format!("\x1b[200~{}\x1b[201~", big));
	e.render(80);
	keys(&mut e, &["\x1b[A", "\x1b[A", "\x01"]);
	for _ in 0..10 {
		e.handle_input("\x1b[C");
	}
	assert_eq!(e.get_cursor(), (0, 10));
	e.handle_input("\x1b[B");
	assert_eq!(e.get_cursor(), (1, 0));
	e.handle_input("\x1b[B");
	assert_eq!(e.get_cursor(), (2, 6));

	let mut e = editor();
	for ch in "1234567890123456".chars() {
		e.handle_input(&ch.to_string());
	}
	e.handle_input("\n");
	e.handle_input("\n");
	e.handle_input(&format!("\x1b[200~{}\x1b[201~", "x".repeat(2000)));
	keys(&mut e, &["\n", "\n"]);
	for ch in "abcdefghijklmnop".chars() {
		e.handle_input(&ch.to_string());
	}
	e.render(30);
	for _ in 0..4 {
		e.handle_input("\x1b[A");
	}
	e.handle_input("\x01");
	for _ in 0..10 {
		e.handle_input("\x1b[C");
	}
	assert_eq!(e.get_cursor(), (0, 10));
	e.handle_input("\x1b[B");
	assert_eq!(e.get_cursor(), (1, 0));
	e.handle_input("\x1b[B");
	assert_eq!(e.get_cursor(), (2, 0));
	e.handle_input("\x1b[B");
	assert_eq!(e.get_cursor(), (3, 0));
	e.handle_input("\x1b[B");
	assert_eq!(e.get_cursor(), (4, 10));

	let mut e = editor();
	for ch in "abcdefgh".chars() {
		e.handle_input(&ch.to_string());
	}
	let big = "line\n".repeat(100);
	e.handle_input(&format!("\x1b[200~{}\x1b[201~", big.trim_end()));
	for ch in "ijklmnopqr".chars() {
		e.handle_input(&ch.to_string());
	}
	e.handle_input("\n");
	for ch in "123456789012345678".chars() {
		e.handle_input(&ch.to_string());
	}
	e.render(20);
	let text = e.get_text();
	let marker_match = marker_text(&text);
	let marker_len = marker_match.chars().count();
	let marker_start = 8;
	let marker_end = marker_start + marker_len;
	e.handle_input("\x1b[A");
	e.handle_input("\x01");
	for _ in 0..6 {
		e.handle_input("\x1b[C");
	}
	assert_eq!(e.get_cursor(), (0, 6));
	e.handle_input("\x1b[B");
	assert_eq!(e.get_cursor(), (0, marker_start));
	e.handle_input("\x1b[B");
	assert_eq!(e.get_cursor(), (0, marker_end));
	e.handle_input("\x1b[A");
	assert_eq!(e.get_cursor(), (0, marker_start));
	e.handle_input("\x1b[A");
	assert_eq!(e.get_cursor(), (0, 6));

	let mut e = editor();
	for ch in "abcdefgh".chars() {
		e.handle_input(&ch.to_string());
	}
	let big = "line\n".repeat(100);
	e.handle_input(&format!("\x1b[200~{}\x1b[201~", big.trim_end()));
	for ch in "ijklmnopqr".chars() {
		e.handle_input(&ch.to_string());
	}
	e.handle_input("\n");
	for ch in "123456789012345678".chars() {
		e.handle_input(&ch.to_string());
	}
	e.render(20);
	e.handle_input("\x1b[A");
	e.handle_input("\x01");
	for _ in 0..3 {
		e.handle_input("\x1b[C");
	}
	assert_eq!(e.get_cursor(), (0, 3));
	e.handle_input("\x1b[B");
	assert_eq!(e.get_cursor().1, 8);
	e.handle_input("\x1b[B");
	assert_eq!(e.get_cursor(), (1, 3));
	e.handle_input("\x1b[A");
	assert_eq!(e.get_cursor().1, 8);
	e.handle_input("\x1b[A");
	assert_eq!(e.get_cursor(), (0, 3));
}

#[test]
fn layout_cache_reuse_and_rewrap_cases() {
	let mut e = editor();
	let line = "The quick brown fox jumps over the lazy dog and keeps running across the field. ";
	e.set_text(
		&(0..5000)
			.map(|i| format!("{} {}{}", i, line, line))
			.collect::<Vec<_>>()
			.join("\n"),
	);
	e.render(80);
	for _ in 0..200 {
		e.handle_input("\x1b[A");
		e.render(80);
	}
	assert_eq!(e.get_cursor().0, 4933);

	let mut e = editor();
	e.set_text("short\nlast");
	e.render(20);
	keys(&mut e, &["\x1b[A", "\x05"]);
	e.handle_input(" and now long enough to wrap");
	e.render(20);
	keys(&mut e, &["\x01", "\x1b[B"]);
	assert_eq!(e.get_cursor().0, 0);
	keys(&mut e, &["\x1b[B", "\x1b[B"]);
	assert_eq!(e.get_cursor().0, 1);

	let mut e = editor();
	e.handle_input("A");
	e.handle_input(&format!("\x1b[200~{}\x1b[201~", "line\n".repeat(20).trim_end()));
	let marker = e.get_text().chars().skip(1).collect::<String>();
	assert_eq!(marker, "[paste #1 +20 lines]");
	let rows = |lines: &[String]| -> Vec<String> {
		lines[1..lines.len() - 1]
			.iter()
			.map(|line| strip_terminal_sequences(line).trim().to_string())
			.collect()
	};
	assert_eq!(&rows(&e.render(21))[..2], vec!["A", marker.as_str()]);
	e.set_text(&e.get_text());
	assert_eq!(&rows(&e.render(21))[..2], vec!["A[paste #1 +20", "lines]"]);

	struct PastEndProvider;
	impl rusty_tui::autocomplete::AutocompleteProvider for PastEndProvider {
		fn get_suggestions(
			&self,
			lines: &[String],
			cursor_line: usize,
			cursor_col: usize,
			_force: bool,
		) -> Option<rusty_tui::autocomplete::AutocompleteSuggestions> {
			let line = lines.get(cursor_line).cloned().unwrap_or_default();
			let before: String = line.chars().take(cursor_col).collect();
			if before == "ab" {
				Some(rusty_tui::autocomplete::AutocompleteSuggestions {
					items: vec![rusty_tui::autocomplete::AutocompleteItem::new("abc", "abc")],
					prefix: "ab".to_string(),
				})
			} else {
				None
			}
		}
		fn apply_completion(
			&self,
			lines: &[String],
			cursor_line: usize,
			_cursor_col: usize,
			_item: &rusty_tui::autocomplete::AutocompleteItem,
			_prefix: &str,
		) -> rusty_tui::autocomplete::AppliedCompletion {
			let mut lines = lines.to_vec();
			lines[cursor_line] = "abc".to_string();
			rusty_tui::autocomplete::AppliedCompletion {
				lines,
				cursor_line,
				cursor_col: 9,
			}
		}
	}
	let mut e = editor();
	e.set_text("ab\nsecond\nthird");
	e.set_autocomplete_provider(Box::new(PastEndProvider));
	keys(&mut e, &["\x1b[A", "\x1b[A", "\x05", "\t"]);
	assert_eq!(e.get_cursor(), (0, 9));
	let lines = e.render(40);
	assert!(lines[1].contains(FAKE_CURSOR_START), "{:?}", lines);
	assert!(!lines[3].contains(FAKE_CURSOR_START), "{:?}", lines);

	let mut e = editor();
	e.set_text("aaaa bbbb cccc dddd eeee\nlast");
	e.render(40);
	e.handle_input("\x1b[A");
	assert_eq!(e.get_cursor(), (0, 4));
	e.handle_input("\x1b[B");
	e.render(10);
	e.handle_input("\x1b[A");
	assert_eq!(e.get_cursor(), (0, 19));
}

#[test]
fn unicode_ctrl_a_and_word_deletion_variants() {
	let mut e = editor();
	keys(&mut e, &["a", "b", "\x01", "x"]);
	assert_eq!(e.get_text(), "xab");

	for (initial, expected) in [
		("foo bar baz", "foo bar "),
		("foo bar   ", "foo "),
		("foo bar...", "foo bar"),
		("foo.bar", "foo."),
		("foo:bar", "foo:"),
		("line one\nline two", "line one\nline "),
		("line one\n", "line one"),
		("foo 😀😀 bar", "foo 😀😀 "),
	] {
		let mut e = editor();
		e.set_text(initial);
		e.handle_input("\x17");
		assert_eq!(e.get_text(), expected, "initial={:?}", initial);
	}
	let mut e = editor();
	e.set_text("foo 😀😀 bar");
	keys(&mut e, &["\x17", "\x17"]);
	assert_eq!(e.get_text(), "foo ");
	let mut e = editor();
	e.set_text("foo bar");
	e.handle_input("\x1b\x7f");
	assert_eq!(e.get_text(), "foo ");
}

#[test]
fn ctrl_left_right_word_navigation_boundaries() {
	let mut e = editor();
	e.set_text("foo bar... baz");
	for (key, col) in [
		("\x1b[1;5D", 11),
		("\x1b[1;5D", 7),
		("\x1b[1;5D", 4),
		("\x1b[1;5C", 7),
		("\x1b[1;5C", 10),
		("\x1b[1;5C", 14),
	] {
		e.handle_input(key);
		assert_eq!(e.get_cursor(), (0, col));
	}

	let mut e = editor();
	e.set_text("   foo bar");
	e.handle_input("\x01");
	e.handle_input("\x1b[1;5C");
	assert_eq!(e.get_cursor(), (0, 6));

	let mut e = editor();
	e.set_text("foo.bar baz");
	keys(&mut e, &["\x1b[1;5D", "\x1b[1;5D", "\x1b[1;5D"]);
	assert_eq!(e.get_cursor(), (0, 3));
	keys(&mut e, &["\x01", "\x1b[1;5C"]);
	assert_eq!(e.get_cursor(), (0, 3));
	keys(&mut e, &["\x1b[1;5C"]);
	assert_eq!(e.get_cursor(), (0, 4));
	keys(&mut e, &["\x1b[1;5C"]);
	assert_eq!(e.get_cursor(), (0, 7));
}

#[test]
fn word_navigation_cjk_punctuation_and_mixed_text() {
	let mut e = editor();
	e.set_text("你好，世界");
	for col in [3, 2, 0, 2, 3, 5] {
		let key = if e.get_cursor().1 >= col {
			"\x1b[1;5D"
		} else {
			"\x1b[1;5C"
		};
		e.handle_input(key);
		assert_eq!(e.get_cursor(), (0, col));
	}
	let mut e = editor();
	e.set_text("hello你好，world世界");
	for col in [13, 8, 7, 5, 0, 5, 7, 8, 13, 15] {
		let key = if e.get_cursor().1 >= col {
			"\x1b[1;5D"
		} else {
			"\x1b[1;5C"
		};
		e.handle_input(key);
		assert_eq!(e.get_cursor(), (0, col));
	}
}

use rusty_tui::autocomplete::{AppliedCompletion, AutocompleteItem, AutocompleteProvider, AutocompleteSuggestions};

fn apply_replace(
	lines: &[String],
	cursor_line: usize,
	cursor_col: usize,
	item: &AutocompleteItem,
	prefix: &str,
) -> AppliedCompletion {
	let mut lines = lines.to_vec();
	let line = lines.get(cursor_line).cloned().unwrap_or_default();
	let chars: Vec<char> = line.chars().collect();
	let start = cursor_col.saturating_sub(prefix.chars().count());
	let before: String = chars[..start.min(chars.len())].iter().collect();
	let after: String = chars[cursor_col.min(chars.len())..].iter().collect();
	let new_line = format!("{}{}{}", before, item.value, after);
	if cursor_line < lines.len() {
		lines[cursor_line] = new_line;
	}
	AppliedCompletion {
		lines,
		cursor_line,
		cursor_col: start + item.value.chars().count(),
	}
}

type GetSuggestionsFn = Box<dyn Fn(&[String], usize, usize) -> Option<AutocompleteSuggestions>>;
type PendingDeliverMap = Rc<RefCell<std::collections::BTreeMap<u64, Box<dyn FnOnce(Option<AutocompleteSuggestions>)>>>>;

struct FnProvider {
	get: GetSuggestionsFn,
	triggers: Vec<String>,
	should_force: bool,
	requests: Rc<RefCell<Vec<String>>>,
}

impl FnProvider {
	fn new(get: impl Fn(&[String], usize, usize) -> Option<AutocompleteSuggestions> + 'static) -> Self {
		Self {
			get: Box::new(get),
			triggers: Vec::new(),
			should_force: true,
			requests: Rc::new(RefCell::new(Vec::new())),
		}
	}
}
impl AutocompleteProvider for FnProvider {
	fn trigger_characters(&self) -> Vec<String> {
		self.triggers.clone()
	}
	fn get_suggestions(
		&self,
		lines: &[String],
		cursor_line: usize,
		cursor_col: usize,
		_force: bool,
	) -> Option<AutocompleteSuggestions> {
		let line = lines.get(cursor_line).cloned().unwrap_or_default();
		let before: String = line.chars().take(cursor_col).collect();
		self.requests.borrow_mut().push(before);
		(self.get)(lines, cursor_line, cursor_col)
	}
	fn apply_completion(
		&self,
		lines: &[String],
		cursor_line: usize,
		cursor_col: usize,
		item: &AutocompleteItem,
		prefix: &str,
	) -> AppliedCompletion {
		apply_replace(lines, cursor_line, cursor_col, item, prefix)
	}
	fn should_trigger_file_completion(&self, _lines: &[String], _cursor_line: usize, _cursor_col: usize) -> bool {
		self.should_force
	}
}

#[test]
fn autocomplete_page_keys_move_selection_and_submit() {
	let submitted = Rc::new(RefCell::new(None::<String>));
	let capture = submitted.clone();
	let mut e = Editor::with_options(0, 5);
	e.set_on_submit(Box::new(move |text| *capture.borrow_mut() = Some(text.to_string())));
	e.set_autocomplete_provider(Box::new(FnProvider::new(|_lines, _line, _col| {
		Some(AutocompleteSuggestions {
			items: (0..12)
				.map(|i| AutocompleteItem::new(format!("/command-{}", i), format!("command-{}", i)))
				.collect(),
			prefix: "/".to_string(),
		})
	})));
	assert!(!e.captures_viewport_input());
	e.handle_input("/");
	assert!(e.captures_viewport_input());
	keys(&mut e, &["\x1b[6~", "\x1b[6~", "\x1b[5~", "\r"]);
	assert_eq!(*submitted.borrow(), Some("/command-5".to_string()));
}

#[test]
fn autocomplete_debounce_and_separator_boundaries() {
	for separator in [" ", "\u{3000}", "，", "。"] {
		for trigger in ["@", "#", "$"] {
			let mut e = editor();
			let requests = Rc::new(RefCell::new(Vec::<String>::new()));
			struct DebounceProvider {
				requests: Rc<RefCell<Vec<String>>>,
				trigger: String,
			}
			impl AutocompleteProvider for DebounceProvider {
				fn trigger_characters(&self) -> Vec<String> {
					vec!["$".to_string()]
				}
				fn get_suggestions(
					&self,
					lines: &[String],
					cursor_line: usize,
					cursor_col: usize,
					_force: bool,
				) -> Option<AutocompleteSuggestions> {
					let line = lines.get(cursor_line).cloned().unwrap_or_default();
					let text: String = line.chars().take(cursor_col).collect();
					self.requests.borrow_mut().push(text.clone());
					if text == format!("{}src", self.trigger) {
						Some(AutocompleteSuggestions {
							items: vec![AutocompleteItem::new(format!("{}src/", self.trigger), "src/")],
							prefix: text,
						})
					} else {
						None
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
					apply_replace(lines, cursor_line, cursor_col, item, prefix)
				}
			}
			e.set_autocomplete_provider(Box::new(DebounceProvider {
				requests: requests.clone(),
				trigger: trigger.to_string(),
			}));
			e.set_text(&format!("{}sr", trigger));
			e.handle_input("c");
			e.advance_autocomplete_time(10.0);
			assert!(requests.borrow().is_empty());
			e.advance_autocomplete_time(10.0);
			assert_eq!(requests.borrow().len(), 1);
			assert!(e.is_showing_autocomplete());
			let prefix = format!("{}src", trigger);
			e.handle_input(separator);
			assert_eq!(
				*requests.borrow(),
				vec![prefix.clone(), format!("{}{}", prefix, separator)]
			);
			assert!(!e.is_showing_autocomplete());
			e.handle_input("文");
			e.advance_autocomplete_time(20.0);
			assert_eq!(
				*requests.borrow(),
				vec![prefix.clone(), format!("{}{}", prefix, separator)]
			);
		}
	}
}

#[test]
fn autocomplete_does_not_trigger_after_cjk_letters_or_emails() {
	for text in [
		"user@example.com",
		"张三@example.com",
		"查看@src",
		"あ@src",
		"カ@src",
		"한@src",
		"𠮷@src",
		"々@src",
		"Ａ@src",
	] {
		let requests = Rc::new(RefCell::new(0usize));
		let capture = requests.clone();
		let mut e = editor();
		e.set_text(text);
		struct CountProvider(Rc<RefCell<usize>>);
		impl AutocompleteProvider for CountProvider {
			fn get_suggestions(
				&self,
				_lines: &[String],
				_cursor_line: usize,
				_cursor_col: usize,
				_force: bool,
			) -> Option<AutocompleteSuggestions> {
				*self.0.borrow_mut() += 1;
				None
			}
			fn apply_completion(
				&self,
				lines: &[String],
				cursor_line: usize,
				cursor_col: usize,
				item: &AutocompleteItem,
				prefix: &str,
			) -> AppliedCompletion {
				apply_replace(lines, cursor_line, cursor_col, item, prefix)
			}
		}
		e.set_autocomplete_provider(Box::new(CountProvider(capture)));
		e.handle_input("@");
		e.advance_autocomplete_time(20.0);
		assert_eq!(*requests.borrow(), 0, "text={:?}", text);
	}
}

#[test]
fn autocomplete_slash_tab_menu_submits_and_argument_menu_does_not() {
	let submitted = Rc::new(RefCell::new(Vec::<String>::new()));
	let capture = submitted.clone();
	let mut e = editor();
	e.set_on_submit(Box::new(move |text| capture.borrow_mut().push(text.to_string())));
	let provider = rusty_tui::autocomplete::CombinedAutocompleteProvider::new(
		vec![
			rusty_tui::autocomplete::CommandEntry::Slash(rusty_tui::autocomplete::SlashCommand::new("model")),
			rusty_tui::autocomplete::CommandEntry::Slash(rusty_tui::autocomplete::SlashCommand::new("session")),
		],
		"/tmp",
	);
	e.set_autocomplete_provider(Box::new(provider));
	e.set_text("/mo");
	e.handle_input("\t");
	assert!(e.is_showing_autocomplete());
	e.handle_input("\r");
	assert_eq!(*submitted.borrow(), vec!["/model".to_string()]);
}

#[test]
fn autocomplete_filters_trigger_characters_and_cancels_in_flight() {
	// Trigger character normalization.
	let provider = FnProvider {
		get: Box::new(|_l, _line, _c| None),
		triggers: vec![
			"$".to_string(),
			"-".to_string(),
			"/".to_string(),
			"ab".to_string(),
			" ".to_string(),
			"$".to_string(),
		],
		should_force: true,
		requests: Rc::new(RefCell::new(Vec::new())),
	};
	let requests = provider.requests.clone();
	let mut e = editor();
	e.set_autocomplete_provider(Box::new(provider));
	e.handle_input("$");
	e.advance_autocomplete_time(20.0);
	assert_eq!(requests.borrow().len(), 1);

	struct PendingProvider {
		pending: PendingDeliverMap,
		canceled: Rc<RefCell<Vec<u64>>>,
	}
	impl AutocompleteProvider for PendingProvider {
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
		) -> AppliedCompletion {
			apply_replace(lines, cursor_line, cursor_col, item, prefix)
		}
		fn request_suggestions(
			&self,
			_lines: &[String],
			_cursor_line: usize,
			_cursor_col: usize,
			_force: bool,
			request_id: u64,
			deliver: Box<dyn FnOnce(Option<AutocompleteSuggestions>)>,
		) {
			self.pending.borrow_mut().insert(request_id, deliver);
		}
		fn cancel_request(&self, request_id: u64) {
			self.canceled.borrow_mut().push(request_id);
		}
	}
	let pending = Rc::new(RefCell::new(std::collections::BTreeMap::new()));
	let canceled = Rc::new(RefCell::new(Vec::new()));
	let mut e = editor();
	e.set_autocomplete_provider(Box::new(PendingProvider {
		pending: pending.clone(),
		canceled: canceled.clone(),
	}));
	e.handle_input("/");
	e.handle_input("m");
	assert_eq!(*canceled.borrow(), vec![1]);
	assert_eq!(pending.borrow().len(), 2);
}

#[test]
fn top_border_renderer_hook_preserves_default_and_receives_scroll_state() {
	let mut e = editor();
	e.set_text("hello");
	let baseline = e.render(20);
	assert_eq!(baseline[0], "─".repeat(20));

	let stats = Rc::new(RefCell::new(Vec::<(usize, usize, String)>::new()));
	let stats_clone = stats.clone();
	e.set_top_border_renderer(Some(Rc::new(move |ctx: &TopBorderContext| {
		stats_clone
			.borrow_mut()
			.push((ctx.width, ctx.hidden_line_count, ctx.default_border.clone()));
		(ctx.border_color)("─ STATUS ─")
	})));
	let custom = e.render(20);
	assert_eq!(custom[0], "─ STATUS ─");
	assert_eq!(custom[1..], baseline[1..]);
	assert_eq!(stats.borrow()[0].0, 20);
	assert_eq!(stats.borrow()[0].1, 0);
	assert_eq!(stats.borrow()[0].2, "─".repeat(20));

	let style = Rc::new(|text: &str| format!("<{}>", text));
	e.set_border_color(style);
	let styled = e.render(20);
	assert_eq!(styled[0], "<─ STATUS ─>");

	let mut scrolled = editor();
	scrolled.set_text("1\n2\n3\n4\n5\n6\n7\n8\n9\n10\n11\n12");
	let scroll_stats = Rc::new(RefCell::new(Vec::<(usize, usize, String)>::new()));
	let scroll_clone = scroll_stats.clone();
	scrolled.set_top_border_renderer(Some(Rc::new(move |ctx: &TopBorderContext| {
		scroll_clone
			.borrow_mut()
			.push((ctx.width, ctx.hidden_line_count, ctx.default_border.clone()));
		ctx.default_border.clone()
	})));
	let _ = scrolled.render(40);
	let captured = scroll_stats.borrow();
	assert!(captured[0].1 > 0);
	assert!(captured[0].2.contains('↑'), "{:?}", captured[0].2);
	assert_eq!(visible_width(&captured[0].2), 40);

	scrolled.set_top_border_renderer(None);
	let restored = scrolled.render(40);
	let mut fresh = editor();
	fresh.set_text("1\n2\n3\n4\n5\n6\n7\n8\n9\n10\n11\n12");
	assert_eq!(restored, fresh.render(40));
}

use rusty_tui::autocomplete::{ArgumentCompletionsResult, CombinedAutocompleteProvider, CommandEntry, SlashCommand};

type ScriptGetFn = Box<dyn Fn(&[String], usize, usize, bool) -> Option<AutocompleteSuggestions>>;
type ScriptShouldForceFn = Box<dyn Fn(&[String], usize, usize) -> bool>;
type PendingDeliverRequest = (u64, Vec<String>, usize, usize, bool);

struct ScriptProvider {
	get: ScriptGetFn,
	apply_combined: Option<Rc<CombinedAutocompleteProvider>>,
	triggers: Vec<String>,
	should_force: Option<ScriptShouldForceFn>,
	requests: Rc<RefCell<Vec<(String, bool)>>>,
	checks: Rc<RefCell<Vec<String>>>,
}

impl ScriptProvider {
	fn new(get: impl Fn(&[String], usize, usize, bool) -> Option<AutocompleteSuggestions> + 'static) -> Self {
		Self {
			get: Box::new(get),
			apply_combined: None,
			triggers: Vec::new(),
			should_force: None,
			requests: Rc::new(RefCell::new(Vec::new())),
			checks: Rc::new(RefCell::new(Vec::new())),
		}
	}

	fn with_triggers(mut self, triggers: &[&str]) -> Self {
		self.triggers = triggers.iter().map(|value| value.to_string()).collect();
		self
	}

	fn with_combined(mut self, combined: Rc<CombinedAutocompleteProvider>) -> Self {
		self.apply_combined = Some(combined);
		self
	}

	fn with_should_force(mut self, predicate: impl Fn(&[String], usize, usize) -> bool + 'static) -> Self {
		self.should_force = Some(Box::new(predicate));
		self
	}
}

impl AutocompleteProvider for ScriptProvider {
	fn trigger_characters(&self) -> Vec<String> {
		self.triggers.clone()
	}
	fn get_suggestions(
		&self,
		lines: &[String],
		cursor_line: usize,
		cursor_col: usize,
		force: bool,
	) -> Option<AutocompleteSuggestions> {
		let line = lines.get(cursor_line).cloned().unwrap_or_default();
		let before: String = line.chars().take(cursor_col).collect();
		self.requests.borrow_mut().push((before, force));
		(self.get)(lines, cursor_line, cursor_col, force)
	}
	fn apply_completion(
		&self,
		lines: &[String],
		cursor_line: usize,
		cursor_col: usize,
		item: &AutocompleteItem,
		prefix: &str,
	) -> AppliedCompletion {
		if let Some(combined) = &self.apply_combined {
			return combined.apply_completion(lines, cursor_line, cursor_col, item, prefix);
		}
		apply_replace(lines, cursor_line, cursor_col, item, prefix)
	}
	fn should_trigger_file_completion(&self, lines: &[String], cursor_line: usize, cursor_col: usize) -> bool {
		if let Some(predicate) = &self.should_force {
			let line = lines.get(cursor_line).cloned().unwrap_or_default();
			let before: String = line.chars().take(cursor_col).collect();
			self.checks.borrow_mut().push(before);
			predicate(lines, cursor_line, cursor_col)
		} else {
			true
		}
	}
}

struct ScriptPendingProvider {
	requests: Rc<RefCell<Vec<PendingDeliverRequest>>>,
	pending: PendingDeliverMap,
	canceled: Rc<RefCell<Vec<u64>>>,
	triggers: Vec<String>,
}

impl ScriptPendingProvider {
	fn new() -> Self {
		Self {
			requests: Rc::new(RefCell::new(Vec::new())),
			pending: Rc::new(RefCell::new(std::collections::BTreeMap::new())),
			canceled: Rc::new(RefCell::new(Vec::new())),
			triggers: Vec::new(),
		}
	}
}

impl AutocompleteProvider for ScriptPendingProvider {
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
	) -> AppliedCompletion {
		apply_replace(lines, cursor_line, cursor_col, item, prefix)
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

fn suggestion_items(values: &[(&str, &str)]) -> Vec<AutocompleteItem> {
	values
		.iter()
		.map(|(value, label)| AutocompleteItem::new(*value, *label))
		.collect()
}

#[test]
fn autocomplete_symbol_debounce_after_cjk_punctuation_and_wrappers() {
	let mut before_cases: Vec<String> = vec!["查看，".to_string(), "\u{3000}".to_string()];
	for ch in "，．：；！？（）［］｛｝“”‘’…—。、「」『』《》【】".chars() {
		before_cases.push(ch.to_string());
	}
	for case in ["(", "see (", "`", "["] {
		before_cases.push(case.to_string());
	}
	for before in before_cases {
		for trigger in ["@", "#", "$", "-"] {
			let requests = Rc::new(RefCell::new(Vec::<String>::new()));
			let capture = requests.clone();
			let provider = ScriptProvider::new(move |lines, line, col, _force| {
				let text: String = lines.get(line).cloned().unwrap_or_default().chars().take(col).collect();
				capture.borrow_mut().push(text);
				None
			})
			.with_triggers(&["$", "-"]);
			let mut e = editor();
			e.set_autocomplete_provider(Box::new(provider));
			e.set_text(&before);
			e.handle_input(trigger);
			e.advance_autocomplete_time(19.0);
			e.flush_autocomplete();
			assert!(
				requests.borrow().is_empty(),
				"before={:?} trigger={:?}",
				before,
				trigger
			);
			e.advance_autocomplete_time(1.0);
			e.flush_autocomplete();
			assert_eq!(
				*requests.borrow(),
				vec![format!("{}{}", before, trigger)],
				"before={:?} trigger={:?}",
				before,
				trigger
			);
			e.handle_input("r");
			e.handle_input("e");
			e.advance_autocomplete_time(19.0);
			e.flush_autocomplete();
			assert_eq!(requests.borrow().len(), 1);
			e.advance_autocomplete_time(1.0);
			e.flush_autocomplete();
			assert_eq!(
				*requests.borrow(),
				vec![format!("{}{}", before, trigger), format!("{}{}re", before, trigger)],
				"before={:?} trigger={:?}",
				before,
				trigger
			);
		}
	}
}

#[test]
fn autocomplete_cjk_letters_emails_and_unprefixed_paths_do_not_auto_trigger() {
	for text in [
		"user@example.com",
		"张三@example.com",
		"查看@src",
		"あ@src",
		"カ@src",
		"한@src",
		"ㄅ@src",
		"𠮷@src",
		"か\u{3099}@src",
		"禰\u{e0100}@src",
		"々@src",
		"Ａ@src",
		"文档@备份",
		"prefix#123",
		"foo(@src",
		"问题#123",
		"查看，/path/",
		"查看，./文档/",
		"src/index.ts",
		"./文档/说明.md",
		"文档/说明.md",
		"查看src/index.ts",
	] {
		let requests = Rc::new(RefCell::new(0usize));
		let capture = requests.clone();
		let provider = ScriptProvider::new(move |lines, line, col, _force| {
			let _before: String = lines.get(line).cloned().unwrap_or_default().chars().take(col).collect();
			*capture.borrow_mut() += 1;
			None
		});
		let mut e = editor();
		e.set_autocomplete_provider(Box::new(provider));
		e.set_text("");
		for ch in text.chars() {
			e.handle_input(&ch.to_string());
		}
		e.advance_autocomplete_time(20.0);
		e.flush_autocomplete();
		assert_eq!(*requests.borrow(), 0, "text={:?}", text);
	}
}

#[test]
fn autocomplete_path_completion_after_cjk_punctuation_only_on_tab() {
	let requests: Rc<RefCell<Vec<(String, bool)>>> = Rc::new(RefCell::new(Vec::new()));
	let capture = requests.clone();
	let provider = ScriptProvider::new(move |lines, line, col, force| {
		let text: String = lines.get(line).cloned().unwrap_or_default().chars().take(col).collect();
		capture.borrow_mut().push((text, force));
		None
	});
	let mut e = editor();
	e.set_autocomplete_provider(Box::new(provider));
	let text = "查看，/path/";
	for ch in text.chars() {
		e.handle_input(&ch.to_string());
	}
	e.advance_autocomplete_time(20.0);
	e.flush_autocomplete();
	assert!(requests.borrow().is_empty());
	e.handle_input("\t");
	e.flush_autocomplete();
	assert_eq!(*requests.borrow(), vec![(text.to_string(), true)]);
}

fn chinese_path_base() -> std::path::PathBuf {
	let base = std::env::temp_dir().join(format!(
		"rusty-editor-autocomplete-{}-{}",
		std::process::id(),
		std::time::SystemTime::now()
			.duration_since(std::time::UNIX_EPOCH)
			.map(|d| d.as_nanos())
			.unwrap_or(0)
	));
	std::fs::create_dir_all(base.join("文档")).unwrap();
	std::fs::write(base.join("文档").join("说明.md"), "text").unwrap();
	base
}

#[test]
fn autocomplete_chinese_path_prefixes_with_tab() {
	let base = chinese_path_base();
	for separator in [" ", "\t", "\u{3000}", "\u{00a0}", "，", "。"] {
		let provider = CombinedAutocompleteProvider::new(Vec::new(), base.clone());
		let mut e = editor();
		e.set_autocomplete_provider(Box::new(provider));
		e.set_text(&format!("查看{}", separator));
		let before = e.get_text();
		e.handle_input("文");
		e.handle_input("\t");
		e.flush_autocomplete();
		assert_eq!(e.get_text(), format!("{}文档/", before), "separator={:?}", separator);
		e.handle_input("说");
		e.handle_input("\t");
		e.flush_autocomplete();
		assert_eq!(
			e.get_text(),
			format!("{}文档/说明.md", before),
			"separator={:?}",
			separator
		);
		assert_eq!(e.get_cursor().1, e.get_text().chars().count());
	}
	let _ = std::fs::remove_dir_all(&base);
}

#[test]
fn autocomplete_enter_on_tab_path_and_argument_menus_with_slash_prefix() {
	let submitted: Rc<RefCell<Vec<String>>> = Rc::new(RefCell::new(Vec::new()));
	let capture = submitted.clone();
	let provider = ScriptProvider::new(move |_lines, _line, _col, _force| {
		Some(AutocompleteSuggestions {
			items: suggestion_items(&[
				("/tmp/x/file-one.md", "file-one.md"),
				("/tmp/x/file-two.md", "file-two.md"),
			]),
			prefix: "/tmp/x/fi".to_string(),
		})
	});
	let mut e = editor();
	let capture_submit = capture.clone();
	e.set_on_submit(Box::new(move |text| capture_submit.borrow_mut().push(text.to_string())));
	e.set_autocomplete_provider(Box::new(provider));
	e.set_text("look at /tmp/x/fi");
	e.handle_input("\t");
	e.flush_autocomplete();
	assert!(e.is_showing_autocomplete());
	e.handle_input("\r");
	assert!(submitted.borrow().is_empty());
	assert_eq!(e.get_text(), "look at /tmp/x/file-one.md");

	let submitted: Rc<RefCell<Vec<String>>> = Rc::new(RefCell::new(Vec::new()));
	let capture = submitted.clone();
	let mut command = SlashCommand::new("open");
	command.get_argument_completions = Some(Box::new(|prefix| {
		ArgumentCompletionsResult::Ready(if prefix.starts_with('/') {
			Some(vec![AutocompleteItem::new("/tmp/alpha", "alpha")])
		} else {
			None
		})
	}));
	let provider = CombinedAutocompleteProvider::new(vec![CommandEntry::Slash(command)], "/tmp");
	let mut e = editor();
	let capture_submit = capture.clone();
	e.set_on_submit(Box::new(move |text| capture_submit.borrow_mut().push(text.to_string())));
	e.set_autocomplete_provider(Box::new(provider));
	for ch in "/open /tm".chars() {
		e.handle_input(&ch.to_string());
	}
	e.flush_autocomplete();
	assert!(e.is_showing_autocomplete());
	e.handle_input("\r");
	assert!(submitted.borrow().is_empty());
	assert_eq!(e.get_text(), "/open /tmp/alpha");
}

#[test]
fn autocomplete_retriggers_cjk_path_completion_after_accepting_and_deleting() {
	let combined = Rc::new(CombinedAutocompleteProvider::new(
		Vec::new(),
		std::env::current_dir().unwrap(),
	));
	for (directory, quoted) in [("文档", false), ("我的 文档", true), ("资料，归档", true)] {
		let initial = if quoted {
			format!("@\"{}", directory.chars().take(2).collect::<String>())
		} else {
			"@文".to_string()
		};
		let directory_value = if quoted {
			format!("@\"{}/\"", directory)
		} else {
			format!("@{}/", directory)
		};
		let file_value = if quoted {
			format!("@\"{}/说明.md\"", directory)
		} else {
			format!("@{}/说明.md", directory)
		};
		let file_prefix = if quoted {
			format!("@\"{}/说", directory)
		} else {
			format!("@{}/说", directory)
		};
		let initial_clone = initial.clone();
		let directory_clone = directory.to_string();
		let directory_value_clone = directory_value.clone();
		let file_prefix_clone = file_prefix.clone();
		let file_value_clone = file_value.clone();
		let provider = ScriptProvider::new(move |lines, line, col, _force| {
			let before: String = lines.get(line).cloned().unwrap_or_default().chars().take(col).collect();
			let at = before.find('@')?;
			let prefix = before[at..].to_string();
			if prefix == initial_clone {
				return Some(AutocompleteSuggestions {
					items: vec![AutocompleteItem::new(
						directory_value_clone.clone(),
						format!("{}/", directory_clone),
					)],
					prefix,
				});
			}
			if prefix == file_prefix_clone {
				return Some(AutocompleteSuggestions {
					items: vec![AutocompleteItem::new(file_value_clone.clone(), "说明.md")],
					prefix,
				});
			}
			None
		})
		.with_combined(combined.clone());
		let mut e = editor();
		e.set_autocomplete_provider(Box::new(provider));
		e.set_text(&format!("查看：{}", initial));
		e.handle_input("\t");
		e.flush_autocomplete();
		assert_eq!(
			e.get_text(),
			format!("查看：{}", directory_value),
			"dir={:?}",
			directory
		);
		assert!(!e.is_showing_autocomplete());

		e.handle_input("说");
		e.advance_autocomplete_time(20.0);
		e.flush_autocomplete();
		assert!(e.is_showing_autocomplete(), "dir={:?}", directory);

		for deletion in ["\x7f", "\x1b[3~"] {
			e.handle_input("错");
			e.advance_autocomplete_time(20.0);
			e.flush_autocomplete();
			assert!(!e.is_showing_autocomplete(), "dir={:?} del={:?}", directory, deletion);
			if deletion == "\x1b[3~" {
				e.handle_input("\x1b[D");
			}
			e.handle_input(deletion);
			e.advance_autocomplete_time(20.0);
			e.flush_autocomplete();
			assert!(e.is_showing_autocomplete(), "dir={:?} del={:?}", directory, deletion);
		}

		e.handle_input("\t");
		assert_eq!(e.get_text(), format!("查看：{} ", file_value), "dir={:?}", directory);
		assert_eq!(e.get_cursor().1, e.get_text().chars().count());
	}
}

#[test]
fn autocomplete_removes_item_trigger_and_continues_inside_directory() {
	let combined = Rc::new(CombinedAutocompleteProvider::new(
		Vec::new(),
		std::env::current_dir().unwrap(),
	));
	for (initial, directory, file) in [("@sr", "src/", "main.ts"), ("@ty", "@types/", "global.d.ts")] {
		let initial = initial.to_string();
		let directory = directory.to_string();
		let file = file.to_string();
		let requests: Rc<RefCell<Vec<String>>> = Rc::new(RefCell::new(Vec::new()));
		let capture = requests.clone();
		let initial_clone = initial.clone();
		let directory_clone = directory.clone();
		let file_clone = file.clone();
		let first_file_char = file.chars().next().unwrap().to_string();
		let provider = ScriptProvider::new(move |lines, line, col, _force| {
			let before: String = lines.get(line).cloned().unwrap_or_default().chars().take(col).collect();
			capture.borrow_mut().push(before.clone());
			let prefix = before.find('@').map(|at| before[at..].to_string());
			let prefix = prefix.unwrap_or_default();
			if prefix == initial_clone {
				return Some(AutocompleteSuggestions {
					items: vec![AutocompleteItem {
						value: format!("@{}", directory_clone),
						label: directory_clone.clone(),
						description: None,
						trigger: Some("@".to_string()),
					}],
					prefix,
				});
			}
			if prefix == format!("@{}{}", directory_clone, first_file_char) {
				return Some(AutocompleteSuggestions {
					items: vec![AutocompleteItem {
						value: format!("@{}{}", directory_clone, file_clone),
						label: file_clone.clone(),
						description: None,
						trigger: Some("@".to_string()),
					}],
					prefix,
				});
			}
			None
		})
		.with_combined(combined.clone());
		let mut e = editor();
		e.set_autocomplete_provider(Box::new(provider));
		e.set_text(&format!("see {}", initial));
		e.handle_input("\t");
		e.flush_autocomplete();
		assert_eq!(e.get_text(), format!("see {}", directory));

		e.handle_input(&file[..1]);
		e.advance_autocomplete_time(20.0);
		e.flush_autocomplete();
		assert_eq!(
			requests.borrow().last().cloned(),
			Some(format!("see @{}{}", directory, &file[..1])),
			"directory={:?}",
			directory
		);
		assert!(e.is_showing_autocomplete());
		e.handle_input("\r");
		assert_eq!(e.get_text(), format!("see {}{} ", directory, file));

		e.handle_input("\x7f");
		e.advance_autocomplete_time(20.0);
		e.flush_autocomplete();
		assert_eq!(
			requests.borrow().last().cloned(),
			Some(format!("see @{}{}", directory, file)),
			"directory={:?}",
			directory
		);
	}
}

#[test]
fn autocomplete_removes_trigger_put_back_when_provider_replaced_part_of_token() {
	let combined = Rc::new(CombinedAutocompleteProvider::new(
		Vec::new(),
		std::env::current_dir().unwrap(),
	));
	let provider = ScriptProvider::new(move |lines, line, col, _force| {
		let before: String = lines.get(line).cloned().unwrap_or_default().chars().take(col).collect();
		if before == "see @sr" {
			return Some(AutocompleteSuggestions {
				items: vec![AutocompleteItem {
					value: "@src/".to_string(),
					label: "src/".to_string(),
					description: None,
					trigger: Some("@".to_string()),
				}],
				prefix: "@sr".to_string(),
			});
		}
		if before.ends_with("=ma") {
			return Some(AutocompleteSuggestions {
				items: vec![AutocompleteItem::new("main.ts", "main.ts")],
				prefix: "ma".to_string(),
			});
		}
		None
	})
	.with_combined(combined);
	let mut e = editor();
	e.set_autocomplete_provider(Box::new(provider));
	e.set_text("see @sr");
	e.handle_input("\t");
	e.flush_autocomplete();
	assert_eq!(e.get_text(), "see src/");
	for ch in "=ma".chars() {
		e.handle_input(&ch.to_string());
	}
	e.advance_autocomplete_time(20.0);
	e.flush_autocomplete();
	assert!(e.is_showing_autocomplete());
	e.handle_input("\r");
	assert_eq!(e.get_text(), "see src/=main.ts");
}

#[test]
fn autocomplete_stale_list_applies_to_current_token_or_closes() {
	let combined = Rc::new(CombinedAutocompleteProvider::new(
		Vec::new(),
		std::env::current_dir().unwrap(),
	));
	let create = || {
		let provider = ScriptProvider::new(move |lines, line, col, _force| {
			let before: String = lines.get(line).cloned().unwrap_or_default().chars().take(col).collect();
			let prefix: String = before.chars().skip(4).collect();
			if prefix == "@sr" {
				return Some(AutocompleteSuggestions {
					items: vec![AutocompleteItem {
						value: "@src/".to_string(),
						label: "src/".to_string(),
						description: None,
						trigger: Some("@".to_string()),
					}],
					prefix,
				});
			}
			if prefix.starts_with("@src/m") {
				return Some(AutocompleteSuggestions {
					items: vec![AutocompleteItem {
						value: "@src/main.ts".to_string(),
						label: "main.ts".to_string(),
						description: None,
						trigger: Some("@".to_string()),
					}],
					prefix,
				});
			}
			None
		})
		.with_combined(combined.clone());
		let mut e = editor();
		e.set_autocomplete_provider(Box::new(provider));
		e
	};
	let open_list = |e: &mut Editor| {
		e.set_text("see @sr");
		e.handle_input("\t");
		e.flush_autocomplete();
		e.handle_input("m");
		e.advance_autocomplete_time(20.0);
		e.flush_autocomplete();
		assert!(e.is_showing_autocomplete());
	};

	let mut e = create();
	open_list(&mut e);
	e.handle_input("a");
	e.handle_input("\r");
	assert_eq!(e.get_text(), "see src/main.ts ");

	let mut e = create();
	let submitted: Rc<RefCell<Vec<String>>> = Rc::new(RefCell::new(Vec::new()));
	let capture = submitted.clone();
	e.set_on_submit(Box::new(move |text| capture.borrow_mut().push(text.to_string())));
	open_list(&mut e);
	e.handle_input("\x01");
	e.handle_input("\r");
	assert_eq!(e.get_text(), "see src/m");
	assert!(submitted.borrow().is_empty());
	assert!(!e.is_showing_autocomplete());
}

#[test]
fn autocomplete_removed_trigger_decisions_for_triggers_and_tab() {
	let combined = Rc::new(CombinedAutocompleteProvider::new(
		Vec::new(),
		std::env::current_dir().unwrap(),
	));
	let checked: Rc<RefCell<Vec<String>>> = Rc::new(RefCell::new(Vec::new()));
	let check_capture = checked.clone();
	let provider = ScriptProvider::new(move |lines, line, col, _force| {
		let text: String = lines.get(line).cloned().unwrap_or_default().chars().take(col).collect();
		if text == "@pack" {
			return Some(AutocompleteSuggestions {
				items: vec![AutocompleteItem {
					value: "@packages/".to_string(),
					label: "packages/".to_string(),
					description: None,
					trigger: Some("@".to_string()),
				}],
				prefix: text,
			});
		}
		if text == "@/tm" {
			return Some(AutocompleteSuggestions {
				items: vec![AutocompleteItem {
					value: "@/tmp/".to_string(),
					label: "tmp/".to_string(),
					description: None,
					trigger: Some("@".to_string()),
				}],
				prefix: text,
			});
		}
		None
	})
	.with_combined(combined)
	.with_should_force(move |lines, line, col| {
		let text: String = lines.get(line).cloned().unwrap_or_default().chars().take(col).collect();
		check_capture.borrow_mut().push(text.clone());
		text.starts_with('@')
	});
	let requests = provider.requests.clone();
	let mut e = editor();
	e.set_autocomplete_provider(Box::new(provider));
	e.set_text("@pack");
	e.handle_input("\t");
	e.flush_autocomplete();
	assert_eq!(e.get_text(), "packages/");
	e.handle_input("@");
	e.advance_autocomplete_time(20.0);
	e.flush_autocomplete();
	assert_eq!(
		requests.borrow().last().cloned(),
		Some(("@packages/@".to_string(), false))
	);

	e.set_text("@/tm");
	e.handle_input("\t");
	e.flush_autocomplete();
	assert_eq!(e.get_text(), "/tmp/");
	e.handle_input("\t");
	e.flush_autocomplete();
	assert_eq!(checked.borrow().last().cloned(), Some("@/tmp/".to_string()));
	assert_eq!(requests.borrow().last().cloned(), Some(("@/tmp/".to_string(), true)));
}

#[test]
fn autocomplete_forgets_removed_trigger_on_submit_text_history_undo() {
	let combined = Rc::new(CombinedAutocompleteProvider::new(
		Vec::new(),
		std::env::current_dir().unwrap(),
	));
	let create = || {
		let requests: Rc<RefCell<Vec<String>>> = Rc::new(RefCell::new(Vec::new()));
		let capture = requests.clone();
		let provider = ScriptProvider::new(move |lines, line, col, _force| {
			let before: String = lines.get(line).cloned().unwrap_or_default().chars().take(col).collect();
			capture.borrow_mut().push(before.clone());
			if before == "@sr" {
				return Some(AutocompleteSuggestions {
					items: vec![AutocompleteItem {
						value: "@src/".to_string(),
						label: "src/".to_string(),
						description: None,
						trigger: Some("@".to_string()),
					}],
					prefix: "@sr".to_string(),
				});
			}
			None
		})
		.with_combined(combined.clone());
		let mut e = editor();
		e.set_autocomplete_provider(Box::new(provider));
		(e, requests)
	};
	let accept = |e: &mut Editor| {
		e.set_text("@sr");
		e.handle_input("\t");
		e.flush_autocomplete();
		assert_eq!(e.get_text(), "src/");
	};
	let type_x = |e: &mut Editor| {
		e.handle_input("x");
		e.advance_autocomplete_time(20.0);
		e.flush_autocomplete();
	};

	// Submit, then a new prompt starting with the same path.
	let (mut e, requests) = create();
	accept(&mut e);
	e.handle_input("\r");
	for ch in "src/".chars() {
		e.handle_input(&ch.to_string());
	}
	type_x(&mut e);
	assert_eq!(*requests.borrow(), vec!["@sr".to_string()]);

	// Text replaced from outside.
	let (mut e, requests) = create();
	accept(&mut e);
	e.set_text("src/");
	type_x(&mut e);
	assert_eq!(*requests.borrow(), vec!["@sr".to_string()]);

	// History: the same prompt recalled.
	let (mut e, requests) = create();
	accept(&mut e);
	e.add_to_history("src/");
	e.handle_input("\x1b[A");
	type_x(&mut e);
	assert_eq!(*requests.borrow(), vec!["@sr".to_string()]);

	// Undo back to the accepted directory: completion inside it stops, the text stays plain.
	let (mut e, requests) = create();
	accept(&mut e);
	e.handle_input("a");
	e.advance_autocomplete_time(20.0);
	e.flush_autocomplete();
	assert_eq!(*requests.borrow(), vec!["@sr".to_string(), "@src/a".to_string()]);
	e.handle_input("\x1b[45;5u");
	assert_eq!(e.get_text(), "src/");
	type_x(&mut e);
	assert_eq!(*requests.borrow(), vec!["@sr".to_string(), "@src/a".to_string()]);
}

#[test]
fn autocomplete_forgets_removed_trigger_when_text_before_token_changes() {
	let combined = Rc::new(CombinedAutocompleteProvider::new(
		Vec::new(),
		std::env::current_dir().unwrap(),
	));
	let requests: Rc<RefCell<Vec<String>>> = Rc::new(RefCell::new(Vec::new()));
	let capture = requests.clone();
	let provider = ScriptProvider::new(move |lines, line, col, _force| {
		let before: String = lines.get(line).cloned().unwrap_or_default().chars().take(col).collect();
		capture.borrow_mut().push(before.clone());
		if before == "see @sr" {
			return Some(AutocompleteSuggestions {
				items: vec![AutocompleteItem {
					value: "@src/".to_string(),
					label: "src/".to_string(),
					description: None,
					trigger: Some("@".to_string()),
				}],
				prefix: "@sr".to_string(),
			});
		}
		None
	})
	.with_combined(combined);
	let mut e = editor();
	e.set_autocomplete_provider(Box::new(provider));
	e.set_text("see @sr");
	e.handle_input("\t");
	e.flush_autocomplete();
	assert_eq!(e.get_text(), "see src/");

	e.handle_input("\x01");
	e.handle_input("I");
	e.handle_input("\x05");
	e.handle_input("m");
	e.advance_autocomplete_time(20.0);
	e.flush_autocomplete();
	assert_eq!(*requests.borrow(), vec!["see @sr".to_string()]);
	assert_eq!(e.get_text(), "Isee src/m");
}

#[test]
fn autocomplete_force_single_and_multiple_suggestions() {
	let provider = ScriptProvider::new(|lines, _line, col, force| {
		if !force {
			return None;
		}
		let text: String = lines.first().cloned().unwrap_or_default().chars().take(col).collect();
		if text == "Work" {
			return Some(AutocompleteSuggestions {
				items: vec![AutocompleteItem::new("Workspace/", "Workspace/")],
				prefix: "Work".to_string(),
			});
		}
		if text == "src" {
			return Some(AutocompleteSuggestions {
				items: vec![
					AutocompleteItem::new("src/", "src/"),
					AutocompleteItem::new("src.txt", "src.txt"),
				],
				prefix: "src".to_string(),
			});
		}
		None
	});
	let mut e = editor();
	e.set_autocomplete_provider(Box::new(provider));
	for ch in ["W", "o", "r", "k"] {
		e.handle_input(ch);
	}
	assert_eq!(e.get_text(), "Work");
	e.handle_input("\t");
	e.flush_autocomplete();
	assert_eq!(e.get_text(), "Workspace/");
	assert!(!e.is_showing_autocomplete());
	e.handle_input("\x1b[45;5u");
	assert_eq!(e.get_text(), "Work");

	let provider = ScriptProvider::new(|lines, _line, col, force| {
		if !force {
			return None;
		}
		let text: String = lines.first().cloned().unwrap_or_default().chars().take(col).collect();
		if text == "src" {
			return Some(AutocompleteSuggestions {
				items: vec![
					AutocompleteItem::new("src/", "src/"),
					AutocompleteItem::new("src.txt", "src.txt"),
				],
				prefix: "src".to_string(),
			});
		}
		None
	});
	let mut e = editor();
	e.set_autocomplete_provider(Box::new(provider));
	for ch in ["s", "r", "c"] {
		e.handle_input(ch);
	}
	assert_eq!(e.get_text(), "src");
	e.handle_input("\t");
	e.flush_autocomplete();
	assert_eq!(e.get_text(), "src");
	assert!(e.is_showing_autocomplete());
	e.handle_input("\t");
	assert_eq!(e.get_text(), "src/");
	assert!(!e.is_showing_autocomplete());
}

#[test]
fn autocomplete_force_mode_keeps_suggestions_open_while_typing() {
	let all_files = [
		AutocompleteItem::new("readme.md", "readme.md"),
		AutocompleteItem::new("package.json", "package.json"),
		AutocompleteItem::new("src/", "src/"),
		AutocompleteItem::new("dist/", "dist/"),
	];
	let provider = ScriptProvider::new(move |lines, _line, col, force| {
		let text: String = lines.first().cloned().unwrap_or_default().chars().take(col).collect();
		let should_match = force || text.contains('/') || text.starts_with('.');
		if !should_match {
			return None;
		}
		let filtered: Vec<AutocompleteItem> = all_files
			.iter()
			.filter(|file| file.value.to_lowercase().starts_with(&text.to_lowercase()))
			.cloned()
			.collect();
		if filtered.is_empty() {
			None
		} else {
			Some(AutocompleteSuggestions {
				items: filtered,
				prefix: text,
			})
		}
	});
	let mut e = editor();
	e.set_autocomplete_provider(Box::new(provider));
	e.handle_input("\t");
	e.flush_autocomplete();
	assert!(e.is_showing_autocomplete());
	e.handle_input("r");
	e.flush_autocomplete();
	assert_eq!(e.get_text(), "r");
	assert!(e.is_showing_autocomplete());
	e.handle_input("e");
	e.flush_autocomplete();
	assert_eq!(e.get_text(), "re");
	assert!(e.is_showing_autocomplete());
	e.handle_input("\t");
	assert_eq!(e.get_text(), "readme.md");
	assert!(!e.is_showing_autocomplete());
}

#[test]
fn autocomplete_debounces_at_hash_and_custom_triggers_and_resets_provider() {
	for trigger in ["@", "#", "$"] {
		let calls = Rc::new(RefCell::new(0usize));
		let capture = calls.clone();
		let trigger_owned = trigger.to_string();
		let provider = ScriptProvider::new(move |lines, line, col, _force| {
			*capture.borrow_mut() += 1;
			let text: String = lines.get(line).cloned().unwrap_or_default().chars().take(col).collect();
			let value = if trigger_owned == "@" {
				"@main.ts"
			} else if trigger_owned == "#" {
				"#2983"
			} else {
				"$skill-name"
			};
			Some(AutocompleteSuggestions {
				items: vec![AutocompleteItem::new(value, value)],
				prefix: text,
			})
		})
		.with_triggers(if trigger == "$" { &["$"][..] } else { &[][..] });
		let mut e = editor();
		e.set_autocomplete_provider(Box::new(provider));
		e.handle_input(trigger);
		for ch in ["m", "a", "i"] {
			e.handle_input(ch);
		}
		assert_eq!(*calls.borrow(), 0, "trigger={:?}", trigger);
		assert!(!e.is_showing_autocomplete());
		e.advance_autocomplete_time(50.0);
		e.flush_autocomplete();
		assert_eq!(*calls.borrow(), 1, "trigger={:?}", trigger);
		assert!(e.is_showing_autocomplete(), "trigger={:?}", trigger);
	}

	let calls = Rc::new(RefCell::new(0usize));
	let capture = calls.clone();
	let provider = ScriptProvider::new(move |_lines, _line, _col, _force| {
		*capture.borrow_mut() += 1;
		Some(AutocompleteSuggestions {
			items: vec![AutocompleteItem::new("$skill-name", "skill-name")],
			prefix: "$".to_string(),
		})
	})
	.with_triggers(&["$"]);
	let mut e = editor();
	e.set_autocomplete_provider(Box::new(provider));
	let calls2 = Rc::new(RefCell::new(0usize));
	let capture2 = calls2.clone();
	let provider2 = ScriptProvider::new(move |_lines, _line, _col, _force| {
		*capture2.borrow_mut() += 1;
		Some(AutocompleteSuggestions {
			items: vec![AutocompleteItem::new("$skill-name", "skill-name")],
			prefix: "$".to_string(),
		})
	});
	e.set_autocomplete_provider(Box::new(provider2));
	e.handle_input("$");
	e.handle_input("s");
	e.advance_autocomplete_time(50.0);
	e.flush_autocomplete();
	assert_eq!(*calls2.borrow(), 0);
	assert!(!e.is_showing_autocomplete());
}

#[test]
fn autocomplete_aborts_in_flight_when_typing_continues() {
	let provider = ScriptPendingProvider::new();
	let canceled = provider.canceled.clone();
	let pending = provider.pending.clone();
	let mut e = editor();
	e.set_autocomplete_provider(Box::new(provider));
	for ch in ["@", "m", "a", "i"] {
		e.handle_input(ch);
	}
	e.advance_autocomplete_time(20.0);
	e.flush_autocomplete();
	// The request is in flight and not yet delivered.
	assert_eq!(pending.borrow().len(), 1);
	e.handle_input("n");
	assert_eq!(*canceled.borrow(), vec![1]);
}

#[test]
fn autocomplete_requeries_picker_when_cursor_moves_back_to_command() {
	let provider = ScriptProvider::new(|lines, line, col, _force| {
		let before: String = lines.get(line).cloned().unwrap_or_default().chars().take(col).collect();
		if !before.starts_with('/') {
			return None;
		}
		if let Some(space) = before.find(' ') {
			return Some(AutocompleteSuggestions {
				items: suggestion_items(&[("repo", "repo"), ("message", "message"), ("help", "help")]),
				prefix: before[space + 1..].to_string(),
			});
		}
		Some(AutocompleteSuggestions {
			items: vec![AutocompleteItem::new("cmd", "cmd")],
			prefix: before,
		})
	});
	let mut e = editor();
	e.set_autocomplete_provider(Box::new(provider));
	for ch in "/cmd ".chars() {
		e.handle_input(&ch.to_string());
		e.flush_autocomplete();
	}
	assert_eq!(e.get_text(), "/cmd ");
	assert!(e.is_showing_autocomplete());
	let at_arg: String = e
		.render(80)
		.iter()
		.map(|line| strip_terminal_sequences(line))
		.collect::<Vec<_>>()
		.join("\n");
	assert!(at_arg.contains("repo"), "argument menu should be visible at `/cmd `");
	e.handle_input("\x1b[D");
	e.flush_autocomplete();
	let after_move: String = e
		.render(80)
		.iter()
		.map(|line| strip_terminal_sequences(line))
		.collect::<Vec<_>>()
		.join("\n");
	assert!(
		!after_move.contains("repo"),
		"stale argument menu must not survive the cursor move"
	);
	assert!(
		!after_move.contains("message"),
		"stale argument menu must not survive the cursor move"
	);
}

#[test]
fn autocomplete_hides_when_backspacing_slash_command_to_empty() {
	let provider = ScriptProvider::new(|lines, line, col, _force| {
		let before: String = lines.get(line).cloned().unwrap_or_default().chars().take(col).collect();
		if !before.starts_with('/') {
			return None;
		}
		let query = &before[1..];
		let commands = [("model", "Change model"), ("help", "Show help")];
		let items: Vec<AutocompleteItem> = commands
			.iter()
			.filter(|(value, _)| value.starts_with(query))
			.map(|(value, label)| AutocompleteItem::new(format!("/{}", value), *label))
			.collect();
		if items.is_empty() {
			None
		} else {
			Some(AutocompleteSuggestions { items, prefix: before })
		}
	});
	let mut e = editor();
	e.set_autocomplete_provider(Box::new(provider));
	e.handle_input("/");
	e.flush_autocomplete();
	assert_eq!(e.get_text(), "/");
	assert!(e.is_showing_autocomplete());
	e.handle_input("\x7f");
	e.flush_autocomplete();
	assert_eq!(e.get_text(), "");
	assert!(!e.is_showing_autocomplete());
}

fn run_argument_case(command: &str, all: &[&str], filter: bool, input_text: &str) -> (String, bool) {
	let all: Vec<String> = all.iter().map(|value| value.to_string()).collect();
	let command = command.to_string();
	let provider = ScriptProvider::new(move |lines, line, col, _force| {
		let before: String = lines.get(line).cloned().unwrap_or_default().chars().take(col).collect();
		let prefix_cmd = format!("/{} ", command);
		let rest = before.strip_prefix(&prefix_cmd)?;
		if rest.is_empty() || rest.contains(' ') {
			return None;
		}
		let items: Vec<AutocompleteItem> = all
			.iter()
			.filter(|value| !filter || value.starts_with(rest))
			.map(|value| AutocompleteItem::new(value.clone(), value.clone()))
			.collect();
		if items.is_empty() {
			None
		} else {
			Some(AutocompleteSuggestions {
				items,
				prefix: rest.to_string(),
			})
		}
	});
	let mut e = editor();
	e.set_autocomplete_provider(Box::new(provider));
	for ch in input_text.chars() {
		e.handle_input(&ch.to_string());
	}
	e.flush_autocomplete();
	let showing = e.is_showing_autocomplete();
	e.handle_input("\r");
	(e.get_text(), showing)
}

#[test]
fn autocomplete_argument_enter_selection_cases() {
	assert_eq!(
		run_argument_case("argtest", &["one", "two", "three"], true, "/argtest two"),
		("/argtest two".to_string(), true)
	);
	assert_eq!(
		run_argument_case("argtest", &["two", "three", "twelve"], true, "/argtest t"),
		("/argtest two".to_string(), true)
	);
	assert_eq!(
		run_argument_case("argtest", &["one", "two", "three"], false, "/argtest tw"),
		("/argtest two".to_string(), true)
	);
	assert_eq!(
		run_argument_case("argtest", &["one", "two", "three"], false, "/argtest t"),
		("/argtest two".to_string(), true)
	);
	assert_eq!(
		run_argument_case(
			"model",
			&["gpt-4o", "gpt-4o-mini", "claude-sonnet"],
			true,
			"/model gpt-4o-mini"
		),
		("/model gpt-4o-mini".to_string(), true)
	);
}

#[test]
fn autocomplete_awaits_async_slash_argument_completions_and_ignores_invalid() {
	type CombinedCallback = Box<dyn FnOnce(Option<Vec<AutocompleteItem>>)>;
	let pending: Rc<RefCell<Option<CombinedCallback>>> = Rc::new(RefCell::new(None));
	let pending_clone = pending.clone();
	let mut command = SlashCommand::new("load-skills");
	command.description = Some("Load skills".to_string());
	command.get_argument_completions = Some(Box::new(move |prefix| {
		if prefix.starts_with('s') {
			let slot = pending_clone.clone();
			ArgumentCompletionsResult::Pending(Box::new(move |deliver| {
				*slot.borrow_mut() = Some(deliver);
			}))
		} else {
			ArgumentCompletionsResult::Ready(None)
		}
	}));
	let provider = CombinedAutocompleteProvider::new(vec![CommandEntry::Slash(command)], "/tmp");
	let mut e = editor();
	e.set_autocomplete_provider(Box::new(provider));
	e.set_text("/load-skills ");
	e.handle_input("s");
	assert!(!e.is_showing_autocomplete());
	let deliver = pending.borrow_mut().take().expect("pending argument completion");
	deliver(Some(vec![AutocompleteItem::new("skill-a", "skill-a")]));
	e.flush_autocomplete();
	assert!(e.is_showing_autocomplete());
	e.handle_input("\t");
	assert_eq!(e.get_text(), "/load-skills skill-a");
	assert!(!e.is_showing_autocomplete());

	let mut invalid = SlashCommand::new("load-skills");
	invalid.description = Some("Load skills".to_string());
	invalid.get_argument_completions = Some(Box::new(|_prefix| ArgumentCompletionsResult::Invalid));
	let provider = CombinedAutocompleteProvider::new(vec![CommandEntry::Slash(invalid)], "/tmp");
	let mut e = editor();
	e.set_autocomplete_provider(Box::new(provider));
	e.set_text("/load-skills ");
	e.handle_input("s");
	e.flush_autocomplete();
	assert!(!e.is_showing_autocomplete());
	assert_eq!(e.get_text(), "/load-skills s");
}

#[test]
fn autocomplete_does_not_show_argument_completions_without_completer() {
	let mut model = SlashCommand::new("model");
	model.description = Some("Switch model".to_string());
	model.get_argument_completions = Some(Box::new(|_prefix| {
		ArgumentCompletionsResult::Ready(Some(vec![AutocompleteItem::new("claude-opus", "claude-opus")]))
	}));
	let mut help = SlashCommand::new("help");
	help.description = Some("Show help".to_string());
	let provider =
		CombinedAutocompleteProvider::new(vec![CommandEntry::Slash(help), CommandEntry::Slash(model)], "/tmp");
	let mut e = editor();
	e.set_autocomplete_provider(Box::new(provider));
	for ch in "/he".chars() {
		e.handle_input(&ch.to_string());
	}
	e.flush_autocomplete();
	assert!(e.is_showing_autocomplete());
	e.handle_input("\t");
	assert_eq!(e.get_text(), "/help ");
	assert!(!e.is_showing_autocomplete());
}

#[test]
fn history_keybindings_browse_without_moving_cursor_first() {
	use rusty_tui::keybindings::{KeybindingsManager, get_keybindings, set_keybindings, tui_keybindings};

	let previous = get_keybindings();
	set_keybindings(KeybindingsManager::new(
		tui_keybindings()
			.into_iter()
			.map(|(key, definition)| (key.to_string(), definition))
			.collect(),
		vec![
			("tui.editor.historyPrevious".to_string(), vec!["ctrl+p".to_string()]),
			("tui.editor.historyNext".to_string(), vec!["ctrl+n".to_string()]),
		],
	));
	let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
		let mut editor = editor();
		editor.add_to_history("older prompt");
		editor.add_to_history("newer\nmultiline prompt");
		editor.set_text("draft");
		editor.handle_input("\x1b[D");
		editor.handle_input("\x1b[D");

		editor.handle_input("\x10");
		assert_eq!(editor.get_text(), "newer\nmultiline prompt");
		assert_eq!(editor.get_cursor(), (0, 0));
		editor.handle_input("\x10");
		assert_eq!(editor.get_text(), "older prompt");
		editor.handle_input("\x0e");
		assert_eq!(editor.get_text(), "newer\nmultiline prompt");
		assert_eq!(editor.get_cursor(), (1, 16));
		editor.handle_input("\x0e");
		assert_eq!(editor.get_text(), "draft");
		assert_eq!(editor.get_cursor(), (0, 3));
	}));
	set_keybindings(previous);
	result.expect("history keybinding assertions");
}
