//! Ported reference cases from `packages/tui/test/input.test.ts`.

use std::cell::RefCell;
use std::rc::Rc;

use rusty_tui::components::input::Input;
use rusty_tui::tui::Component;
use rusty_tui::utils::{strip_terminal_sequences, visible_width};

fn new_input() -> Input {
	Input::new("> ", "")
}

fn keys(input: &mut Input, keys: &[&str]) {
	for key in keys {
		input.handle_input(key);
	}
}

#[test]
fn submits_value_including_backslash_and_inserts_backslash() {
	let submitted = Rc::new(RefCell::new(None::<String>));
	let capture = submitted.clone();
	let mut input = new_input();
	input.set_on_submit(Box::new(move |value| *capture.borrow_mut() = Some(value.to_string())));
	keys(&mut input, &["h", "e", "l", "l", "o", "\\", "\r"]);
	assert_eq!(*submitted.borrow(), Some("hello\\".to_string()));

	let mut input = new_input();
	keys(&mut input, &["\\", "x"]);
	assert_eq!(input.get_value(), "\\x");
}

#[test]
fn set_value_cursor_and_undo_behavior() {
	let mut input = new_input();
	input.set_value("son");
	keys(&mut input, &["n", "e", "t"]);
	assert_eq!(input.get_value(), "sonnet");
	input.handle_input("\x7f");
	assert_eq!(input.get_value(), "sonne");

	let mut input = new_input();
	for ch in "foo bar".chars() {
		input.handle_input(&ch.to_string());
	}
	input.set_value("");
	input.handle_input("x");
	input.handle_input("\x1b[45;5u");
	assert_eq!(input.get_value(), "");
	input.handle_input("\x1b[45;5u");
	assert_eq!(input.get_value(), "foo bar");

	let mut input = new_input();
	input.set_value("hello world");
	input.handle_input("\x01");
	input.handle_input("\x1b[C");
	input.set_value("abc");
	input.handle_input("d");
	assert_eq!(input.get_value(), "abcd");
}

#[test]
fn set_value_ends_kill_and_yank_chains() {
	let mut input = new_input();
	input.set_value("one two");
	input.handle_input("\x17");
	input.set_value("first");
	input.handle_input("\x17");
	input.handle_input("\x19");
	assert_eq!(input.get_value(), "first");

	let mut input = new_input();
	input.set_value("one two");
	input.handle_input("\x17");
	input.handle_input("\x01");
	input.handle_input("\x0b");
	input.handle_input("\x19");
	input.set_value("abcdef");
	input.handle_input("\x1by");
	assert_eq!(input.get_value(), "abcdef");
}

#[test]
fn render_custom_prompt_placeholder_and_wide_text() {
	let mut input = Input::new("", "Find transcript");
	input.set_placeholder_style(Box::new(|text| format!("\x1b[2m{}\x1b[22m", text)));
	input.focused = true;
	let lines = input.render(20);
	assert!(lines[0].contains("\x1b[2m"));
	assert_eq!(strip_terminal_sequences(&lines[0]).trim_end(), "Find transcript");
	input.handle_input("n");
	let lines = input.render(20);
	assert_eq!(strip_terminal_sequences(&lines[0]).trim_end(), "n");

	let width = 93;
	let cases = [
		"가나다라마바사아자차카타파하 한글 텍스트가 터미널 너비를 초과하면 크래시가 발생합니다 이것은 재현용 테스트입니다",
		"これはテスト文章です。日本語のテキストが正しく表示されるかどうかを確認するためのサンプルテキストです。あいうえお",
		"这是一段测试文本，用于验证中文字符在终端中的显示宽度是否被正确计算，如果不正确就会导致用户界面崩溃的问题",
		"ＡＢＣＤＥＦＧＨＩＪＫＬＭＮＯＰＱＲＳＴＵＶＷＸＹＺ０１２３４５６７８９ａｂｃｄｅｆｇｈｉｊｋｌｍ",
	];
	for text in cases {
		for movement in 0..3 {
			let mut input = new_input();
			input.set_value(text);
			input.focused = true;
			match movement {
				0 => input.handle_input("\x01"),
				1 => {
					for _ in 0..10 {
						input.handle_input("\x1b[C");
					}
				}
				_ => input.handle_input("\x05"),
			}
			let lines = input.render(width);
			assert!(visible_width(&lines[0]) <= width);
		}
	}

	let mut input = new_input();
	input.set_value("가나다라마바사아자차카타파하");
	input.focused = true;
	input.handle_input("\x01");
	for _ in 0..5 {
		input.handle_input("\x1b[C");
	}
	let lines = input.render(20);
	assert!(visible_width(&lines[0]) <= 20);
}

#[test]
fn kill_ring_basic_and_word_boundaries() {
	let mut input = new_input();
	input.set_value("foo bar baz");
	input.handle_input("\x05");
	input.handle_input("\x17");
	assert_eq!(input.get_value(), "foo bar ");
	input.handle_input("\x01");
	input.handle_input("\x19");
	assert_eq!(input.get_value(), "bazfoo bar ");

	for (initial, expected) in [("foo.bar", "foo."), ("foo:bar", "foo:")] {
		let mut input = new_input();
		input.set_value(initial);
		input.handle_input("\x05");
		input.handle_input("\x17");
		assert_eq!(input.get_value(), expected);
	}

	let mut input = new_input();
	input.set_value("你好世界。你好，世界");
	input.handle_input("\x05");
	for expected in [
		"你好世界。你好，",
		"你好世界。你好",
		"你好世界。",
		"你好世界",
		"你好",
		"",
	] {
		input.handle_input("\x17");
		assert_eq!(input.get_value(), expected);
	}

	let mut input = new_input();
	input.set_value("hello world");
	input.handle_input("\x01");
	for _ in 0..6 {
		input.handle_input("\x1b[C");
	}
	input.handle_input("\x15");
	assert_eq!(input.get_value(), "world");
	input.handle_input("\x19");
	assert_eq!(input.get_value(), "hello world");

	let mut input = new_input();
	input.set_value("hello world");
	input.handle_input("\x01");
	input.handle_input("\x0b");
	assert_eq!(input.get_value(), "");
	input.handle_input("\x19");
	assert_eq!(input.get_value(), "hello world");

	let mut input = new_input();
	input.set_value("test");
	input.handle_input("\x05");
	input.handle_input("\x19");
	assert_eq!(input.get_value(), "test");
}

#[test]
fn kill_ring_alt_y_cycles_and_chains_break() {
	let mut input = new_input();
	for word in ["first", "second", "third"] {
		input.set_value(word);
		input.handle_input("\x05");
		input.handle_input("\x17");
	}
	assert_eq!(input.get_value(), "");
	input.handle_input("\x19");
	assert_eq!(input.get_value(), "third");
	for expected in ["second", "first", "third"] {
		input.handle_input("\x1by");
		assert_eq!(input.get_value(), expected);
	}

	let mut input = new_input();
	input.set_value("test");
	input.handle_input("\x05");
	input.handle_input("\x17");
	input.set_value("other");
	input.handle_input("\x05");
	input.handle_input("x");
	assert_eq!(input.get_value(), "otherx");
	input.handle_input("\x1by");
	assert_eq!(input.get_value(), "otherx");

	let mut input = new_input();
	input.set_value("only");
	input.handle_input("\x05");
	input.handle_input("\x17");
	input.handle_input("\x19");
	assert_eq!(input.get_value(), "only");
	input.handle_input("\x1by");
	assert_eq!(input.get_value(), "only");
}

#[test]
fn kill_accumulation_and_breaks() {
	let mut input = new_input();
	input.set_value("one two three");
	input.handle_input("\x05");
	keys(&mut input, &["\x17", "\x17", "\x17"]);
	assert_eq!(input.get_value(), "");
	input.handle_input("\x19");
	assert_eq!(input.get_value(), "one two three");

	let mut input = new_input();
	input.set_value("foo bar baz");
	input.handle_input("\x05");
	input.handle_input("\x17");
	input.handle_input("x");
	input.handle_input("\x17");
	input.handle_input("\x19");
	assert_eq!(input.get_value(), "foo bar x");
	input.handle_input("\x1by");
	assert_eq!(input.get_value(), "foo bar baz");

	let mut input = new_input();
	input.set_value("first");
	input.handle_input("\x05");
	input.handle_input("\x17");
	input.set_value("second");
	input.handle_input("\x05");
	input.handle_input("\x17");
	input.set_value("");
	input.handle_input("\x19");
	assert_eq!(input.get_value(), "second");
	input.handle_input("x");
	input.handle_input("\x1by");
	assert_eq!(input.get_value(), "secondx");
}

#[test]
fn kill_rotation_middle_yank_and_yank_pop() {
	let mut input = new_input();
	for word in ["first", "second", "third"] {
		input.set_value(word);
		input.handle_input("\x05");
		input.handle_input("\x17");
	}
	input.set_value("");
	input.handle_input("\x19");
	input.handle_input("\x1by");
	assert_eq!(input.get_value(), "second");
	input.handle_input("x");
	input.set_value("");
	input.handle_input("\x19");
	assert_eq!(input.get_value(), "second");

	let mut input = new_input();
	input.set_value("prefix|suffix");
	input.handle_input("\x01");
	for _ in 0..6 {
		input.handle_input("\x1b[C");
	}
	input.handle_input("\x0b");
	assert_eq!(input.get_value(), "prefix");
	input.handle_input("\x19");
	assert_eq!(input.get_value(), "prefix|suffix");

	let mut input = new_input();
	input.set_value("hello world test");
	input.handle_input("\x01");
	input.handle_input("\x1bd");
	assert_eq!(input.get_value(), " world test");
	input.handle_input("\x1bd");
	assert_eq!(input.get_value(), " test");
	input.handle_input("\x19");
	assert_eq!(input.get_value(), "hello world test");

	let mut input = new_input();
	input.set_value("foo.bar baz");
	input.handle_input("\x01");
	keys(&mut input, &["\x1bd", "\x1bd", "\x1bd"]);
	assert_eq!(input.get_value(), " baz");

	let mut input = new_input();
	input.set_value("你好世界。你好，世界");
	input.handle_input("\x01");
	for expected in ["世界。你好，世界", "。你好，世界", "你好，世界", "，世界", "世界", ""] {
		input.handle_input("\x1bd");
		assert_eq!(input.get_value(), expected);
	}

	let mut input = new_input();
	input.set_value("word");
	input.handle_input("\x05");
	input.handle_input("\x17");
	input.set_value("hello world");
	input.handle_input("\x01");
	for _ in 0..6 {
		input.handle_input("\x1b[C");
	}
	input.handle_input("\x19");
	assert_eq!(input.get_value(), "hello wordworld");

	let mut input = new_input();
	input.set_value("FIRST");
	input.handle_input("\x05");
	input.handle_input("\x17");
	input.set_value("SECOND");
	input.handle_input("\x05");
	input.handle_input("\x17");
	input.set_value("hello world");
	input.handle_input("\x01");
	for _ in 0..6 {
		input.handle_input("\x1b[C");
	}
	input.handle_input("\x19");
	assert_eq!(input.get_value(), "hello SECONDworld");
	input.handle_input("\x1by");
	assert_eq!(input.get_value(), "hello FIRSTworld");
}

#[test]
fn undo_cases() {
	let mut input = new_input();
	input.handle_input("\x1b[45;5u");
	assert_eq!(input.get_value(), "");

	let mut input = new_input();
	for ch in ["h", "e", "l", "l", "o", " ", "w", "o", "r", "l", "d"] {
		input.handle_input(ch);
	}
	for expected in ["hello", ""] {
		input.handle_input("\x1b[45;5u");
		assert_eq!(input.get_value(), expected);
	}

	let mut input = new_input();
	for ch in ["h", "e", "l", "l", "o", " ", " "] {
		input.handle_input(ch);
	}
	for expected in ["hello ", "hello", ""] {
		input.handle_input("\x1b[45;5u");
		assert_eq!(input.get_value(), expected);
	}

	let mut input = new_input();
	for ch in ["h", "e", "l", "l", "o"] {
		input.handle_input(ch);
	}
	input.handle_input("\x7f");
	assert_eq!(input.get_value(), "hell");
	input.handle_input("\x1b[45;5u");
	assert_eq!(input.get_value(), "hello");

	let mut input = new_input();
	for ch in ["h", "e", "l", "l", "o"] {
		input.handle_input(ch);
	}
	keys(&mut input, &["\x01", "\x1b[C", "\x1b[3~"]);
	assert_eq!(input.get_value(), "hllo");
	input.handle_input("\x1b[45;5u");
	assert_eq!(input.get_value(), "hello");

	let mut input = new_input();
	for ch in ["h", "e", "l", "l", "o", " ", "w", "o", "r", "l", "d"] {
		input.handle_input(ch);
	}
	input.handle_input("\x17");
	assert_eq!(input.get_value(), "hello ");
	input.handle_input("\x1b[45;5u");
	assert_eq!(input.get_value(), "hello world");

	let mut input = new_input();
	for ch in ["h", "e", "l", "l", "o", " ", "w", "o", "r", "l", "d"] {
		input.handle_input(ch);
	}
	input.handle_input("\x01");
	for _ in 0..6 {
		input.handle_input("\x1b[C");
	}
	input.handle_input("\x0b");
	assert_eq!(input.get_value(), "hello ");
	input.handle_input("\x1b[45;5u");
	assert_eq!(input.get_value(), "hello world");

	let mut input = new_input();
	for ch in ["h", "e", "l", "l", "o", " ", "w", "o", "r", "l", "d"] {
		input.handle_input(ch);
	}
	input.handle_input("\x01");
	for _ in 0..6 {
		input.handle_input("\x1b[C");
	}
	input.handle_input("\x15");
	assert_eq!(input.get_value(), "world");
	input.handle_input("\x1b[45;5u");
	assert_eq!(input.get_value(), "hello world");

	let mut input = new_input();
	for ch in ["h", "e", "l", "l", "o", " "] {
		input.handle_input(ch);
	}
	keys(&mut input, &["\x17", "\x19"]);
	assert_eq!(input.get_value(), "hello ");
	input.handle_input("\x1b[45;5u");
	assert_eq!(input.get_value(), "");

	let mut input = new_input();
	input.set_value("hello world");
	input.handle_input("\x01");
	for _ in 0..5 {
		input.handle_input("\x1b[C");
	}
	input.handle_input("\x1b[200~beep boop\x1b[201~");
	assert_eq!(input.get_value(), "hellobeep boop world");
	input.handle_input("\x1b[45;5u");
	assert_eq!(input.get_value(), "hello world");

	let mut input = new_input();
	input.set_value("hello world");
	input.handle_input("\x01");
	input.handle_input("\x1bd");
	assert_eq!(input.get_value(), " world");
	input.handle_input("\x1b[45;5u");
	assert_eq!(input.get_value(), "hello world");

	let mut input = new_input();
	for ch in ["a", "b", "c", "\x01", "\x05", "d", "e"] {
		input.handle_input(ch);
	}
	assert_eq!(input.get_value(), "abcde");
	input.handle_input("\x1b[45;5u");
	assert_eq!(input.get_value(), "abc");
	input.handle_input("\x1b[45;5u");
	assert_eq!(input.get_value(), "");
}

#[test]
fn shifted_modify_other_keys_and_delete_keys() {
	let mut input = new_input();
	keys(
		&mut input,
		&[
			"\x1b[27;2;69~",
			"\x1b[27;2;34~",
			"\x1b[27;2;58~",
			"\x1b[97:65;2u",
			"\x1b[98u",
			"\x1b[27;5;69~",
		],
	);
	assert_eq!(input.get_value(), "E\":Ab");

	let mut input = new_input();
	input.set_value("abcdef");
	input.handle_input("\x1b[27;2;127~");
	input.handle_input("\x1b[127;2u");
	assert_eq!(input.get_value(), "abcd");
	keys(&mut input, &["\x1b[H", "\x1b[3;2~"]);
	assert_eq!(input.get_value(), "bcd");
}
