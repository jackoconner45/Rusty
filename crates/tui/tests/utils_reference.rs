use rusty_tui::utils::{
	extract_segments, get_grapheme_cell_range, normalize_terminal_output, slice_by_column, slice_with_width,
	truncate_to_width, visible_width, wrap_text_with_ansi,
};

#[test]
fn wrap_ansi_underline_and_boundary_styles() {
	let underline_on = "\x1b[4m";
	let underline_off = "\x1b[24m";
	let url = "https://example.com/very/long/path/that/will/wrap";
	let text = format!("read this thread {}{}{}", underline_on, url, underline_off);
	let wrapped = wrap_text_with_ansi(&text, 40);
	assert_eq!(wrapped[0], "read this thread");
	assert!(wrapped[1].starts_with(underline_on));
	assert!(wrapped[1].contains("https://"));

	let text = format!("{}underlined text here {}more", underline_on, underline_off);
	let wrapped = wrap_text_with_ansi(&text, 18);
	assert!(!wrapped[0].contains(&format!(" {}", underline_off)));

	let url = "https://example.com/very/long/path/that/will/definitely/wrap";
	let text = format!("prefix {}{}{} suffix", underline_on, url, underline_off);
	let wrapped = wrap_text_with_ansi(&text, 30);
	for line in &wrapped[1..wrapped.len() - 1] {
		if line.contains(underline_on) {
			assert!(line.ends_with(underline_off), "{:?}", line);
			assert!(!line.ends_with("\x1b[0m"));
		}
	}

	assert_eq!(
		wrap_text_with_ansi("aaaa \x1b[1mbold\x1b[22m next word", 9),
		vec!["aaaa \x1b[1mbold\x1b[22m", "next word"]
	);
	assert_eq!(
		wrap_text_with_ansi("aaaa \x1b[31mred\x1b[39m  next", 8),
		vec!["aaaa \x1b[31mred\x1b[39m", "next"]
	);
	for text in [
		format!("\x1b[41m{}\x1b[0m", " ".repeat(20)),
		format!("ab\x1b[41m{}\x1b[49mcd", " ".repeat(20)),
		format!("\x1b[33m{}x\x1b[39m", " ".repeat(20)),
	] {
		for line in wrap_text_with_ansi(&text, 10) {
			assert!(visible_width(&line) <= 10, "{:?}", line);
		}
	}
	assert_eq!(
		wrap_text_with_ansi("aaa\x1b[9m    abcdefghij\x1b[29m", 9),
		vec!["aaa\x1b[9m\x1b[29m", "\x1b[9mabcdefghi\x1b[29m", "\x1b[9mj\x1b[29m"]
	);
	assert_eq!(
		wrap_text_with_ansi("aaaa \x1b[9mstrike me\x1b[29m next", 12),
		vec!["aaaa \x1b[9mstrike\x1b[29m", "\x1b[9mme\x1b[29m next"]
	);
	assert_eq!(
		wrap_text_with_ansi("\x1b[41;9mstrike me\x1b[0m", 6),
		vec!["\x1b[41;9mstrike\x1b[29m", "\x1b[9;41mme\x1b[0m"]
	);
}

#[test]
fn wrap_ansi_backgrounds_and_line_endings() {
	let bg = "\x1b[44m";
	let text = format!("{}hello world this is blue background text\x1b[0m", bg);
	let wrapped = wrap_text_with_ansi(&text, 15);
	for line in &wrapped {
		assert!(line.contains(bg), "{:?}", line);
	}
	for line in &wrapped[..wrapped.len() - 1] {
		assert!(!line.ends_with("\x1b[0m"));
	}
	let text = "\x1b[41mprefix \x1b[4mUNDERLINED_CONTENT_THAT_WRAPS\x1b[24m suffix\x1b[0m";
	let wrapped = wrap_text_with_ansi(text, 20);
	for line in &wrapped {
		assert!(
			line.contains("[41m") || line.contains(";41m") || line.contains("[41;"),
			"{:?}",
			line
		);
	}
	for line in &wrapped[..wrapped.len() - 1] {
		if (line.contains("[4m") || line.contains("[4;") || line.contains(";4m")) && !line.contains("\x1b[24m") {
			assert!(line.ends_with("\x1b[24m"), "{:?}", line);
			assert!(!line.ends_with("\x1b[0m"));
		}
	}

	assert_eq!(
		wrap_text_with_ansi("first\nsecond\r\nthird\rfourth", 80),
		vec!["first", "second", "third", "fourth"]
	);
	assert_eq!(
		wrap_text_with_ansi("\x1b[31mfirst\r\nsecond\rthird\x1b[0m", 80),
		vec!["\x1b[31mfirst", "\x1b[31msecond", "\x1b[31mthird\x1b[0m"]
	);
	let wrapped = wrap_text_with_ansi("hello world this is a test", 10);
	assert!(wrapped.len() > 1);
	for line in &wrapped {
		assert!(visible_width(line) <= 10);
	}
	let wrapped = wrap_text_with_ansi("This is an example 中文汉字测试段落内容中文汉字测试段落内容.", 40);
	assert_eq!(
		wrapped,
		vec!["This is an example 中文汉字测试段落内容", "中文汉字测试段落内容."]
	);
	let wrapped = wrap_text_with_ansi(
		"\x1b[31mThis is an example 中文汉字测试段落内容中文汉字测试段落内容.\x1b[0m",
		40,
	);
	assert_eq!(wrapped.len(), 2);
	assert_eq!(wrapped[0], "\x1b[31mThis is an example 中文汉字测试段落内容");
	assert_eq!(wrapped[1], "\x1b[31m中文汉字测试段落内容.\x1b[0m");
	assert_eq!(visible_width("\x1b]133;A\x07hello\x1b]133;B\x07"), 5);
	assert_eq!(visible_width("\x1b]133;A\x1b\\hello\x1b]133;B\x1b\\"), 5);
	assert_eq!(visible_width("🇨"), 2);
	assert_eq!(visible_width("🇨🇳"), 2);
	assert!(visible_width(&wrap_text_with_ansi("  ", 1)[0]) <= 1);
	let wrapped = wrap_text_with_ansi("\x1b[31mhello world this is red\x1b[0m", 10);
	for line in &wrapped[1..] {
		assert!(line.starts_with("\x1b[31m"), "{:?}", line);
	}
	for line in &wrapped[..wrapped.len() - 1] {
		assert!(!line.ends_with("\x1b[0m"));
	}
}

#[test]
fn wrap_ansi_osc8_hyperlinks() {
	let url = "https://example.com";
	let input = format!("\x1b]8;;{}\x1b\\0123456789\x1b]8;;\x1b\\", url);
	let lines = wrap_text_with_ansi(&input, 6);
	for line in &lines {
		let stripped = strip_links(line);
		if !stripped.trim().is_empty() {
			assert!(line.contains(&format!("\x1b]8;;{}\x1b\\", url)), "{:?}", line);
		}
	}
	for line in &lines[..lines.len() - 1] {
		if line.contains(&format!("\x1b]8;;{}\x1b\\", url)) {
			assert!(line.ends_with("\x1b]8;;\x1b\\"), "{:?}", line);
		}
	}
	let url = format!("https://example.com/oauth/{}", "a".repeat(32));
	let input = format!("\x1b]8;;{}\x07{}\x1b]8;;\x07", url, url);
	let lines = wrap_text_with_ansi(&input, 20);
	assert!(lines.len() > 1);
	for line in &lines {
		assert!(line.contains(&format!("\x1b]8;;{}\x07", url)), "{:?}", line);
		assert!(!line.contains(&format!("\x1b]8;;{}\x1b\\", url)), "{:?}", line);
	}
	for line in &lines[..lines.len() - 1] {
		assert!(line.ends_with("\x1b]8;;\x07"), "{:?}", line);
	}
	let input = format!("before \x1b]8;;{}\x1b\\link\x1b]8;;\x1b\\ after", url);
	let lines = wrap_text_with_ansi(&input, 80);
	assert_eq!(lines.len(), 1);
	assert_eq!(lines[0].matches(&format!("\x1b]8;;{}\x1b\\", url)).count(), 1);
	assert_eq!(lines[0].matches("\x1b]8;;\x1b\\").count(), 1);
}

fn strip_links(line: &str) -> String {
	let mut out = String::new();
	let mut rest = line;
	while let Some(pos) = rest.find("\x1b]8;;") {
		out.push_str(&rest[..pos]);
		rest = &rest[pos + 4..];
		if let Some(end) = rest.find("\x1b\\") {
			rest = &rest[end + 2..];
		} else if let Some(end) = rest.find('\x07') {
			rest = &rest[end + 1..];
		} else {
			break;
		}
	}
	out.push_str(rest);
	let mut plain = String::new();
	let mut chars = out.chars().peekable();
	while let Some(c) = chars.next() {
		if c == '\x1b' && chars.peek() == Some(&'[') {
			chars.next();
			for n in chars.by_ref() {
				if n.is_ascii_alphabetic() {
					break;
				}
			}
		} else {
			plain.push(c);
		}
	}
	plain
}

#[test]
fn truncate_to_width_reference_cases() {
	let text = "🙂界".repeat(100_000);
	let truncated = truncate_to_width(&text, 40, "…", false);
	assert!(visible_width(&truncated) <= 40);
	assert!(truncated.ends_with("…\x1b[0m"));

	let text = format!("\x1b[31m{}\x1b[0m", "hello ".repeat(1000));
	let truncated = truncate_to_width(&text, 20, "…", false);
	assert!(visible_width(&truncated) <= 20);
	assert!(truncated.contains("\x1b[31m"));
	assert!(truncated.ends_with("\x1b[0m…\x1b[0m"));

	let open = "\x1b]8;;https://example.com\x07";
	let close = "\x1b]8;;\x07";
	let text = format!("{}some-longer-label-here{}", open, close);
	assert_eq!(
		truncate_to_width(&text, 15, "...", false),
		format!("{}some-longer-{}\x1b[0m...\x1b[0m", open, close)
	);

	let text = format!("abc\x1bnot-ansi {}", "🙂".repeat(1000));
	assert!(visible_width(&truncate_to_width(&text, 20, "…", false)) <= 20);

	assert_eq!(truncate_to_width("abcdef", 1, "🙂", false), "");
	assert_eq!(truncate_to_width("abcdef", 2, "🙂", false), "\x1b[0m🙂\x1b[0m");
	assert!(visible_width(&truncate_to_width("abcdef", 2, "🙂", false)) <= 2);
	assert_eq!(truncate_to_width("a", 2, "🙂", false), "a");
	assert_eq!(truncate_to_width("界", 2, "🙂", false), "界");
	assert_eq!(visible_width(&truncate_to_width("🙂界🙂界🙂界", 8, "…", true)), 8);
	let truncated = truncate_to_width(&format!("\x1b[31m{}", "hello".repeat(100)), 10, "", false);
	assert!(visible_width(&truncated) <= 10);
	assert!(truncated.ends_with("\x1b[0m"));
	assert_eq!(
		truncate_to_width("🙂\t界 \x1b_abc\x07", 7, "…", true),
		"🙂\t\x1b[0m…\x1b[0m "
	);
}

#[test]
fn visible_width_reference_cases() {
	assert_eq!(visible_width("\t\x1b[31m界\x1b[0m"), 5);
	assert_eq!(visible_width("र्क"), 2);
	assert_eq!(visible_width("नेटवर्क"), 5);
	assert_eq!(visible_width("सर्वाधिकार सुरक्षित। ऑर्डर पर क्लिक करें"), 33);
	assert_eq!(visible_width("র্ক"), 2);
	assert_eq!(visible_width("ર્ક"), 2);
	assert_eq!(visible_width("ର୍କ"), 2);
	assert_eq!(visible_width("ర్క"), 2);
	assert_eq!(visible_width("ര്‍ക"), 2);
	assert_eq!(visible_width("e\u{301}"), 1);
	assert_eq!(visible_width("čřžůú"), 5);
	assert_eq!(visible_width("שָׁ"), 1);
	assert_eq!(visible_width("بّ"), 1);
	assert_eq!(visible_width("རྐ"), 1);
	assert_eq!(visible_width("ᜠ᜴"), 1);
	assert_eq!(visible_width("가〮"), 2);
	assert_eq!(visible_width("가〯"), 2);
	assert_eq!(visible_width("网络"), 4);
	assert_eq!(visible_width("ネットワーク"), 12);
	assert_eq!(visible_width("が"), 2);
	assert_eq!(visible_width("か\u{3099}"), 2);
	assert_eq!(visible_width("ကာ"), 2);
	assert_eq!(visible_width("ကေ"), 2);
	assert_eq!(visible_width("က်"), 2);
	assert_eq!(visible_width("ကျ"), 2);
	assert_eq!(visible_width("ကြ"), 2);
	assert_eq!(visible_width("ကဳ"), 2);
	assert_eq!(visible_width("ကဴ"), 2);
	assert_eq!(visible_width("ကဵ"), 2);
	assert_eq!(visible_width("ကး"), 2);
	assert_eq!(visible_width("ကို"), 1);
	assert_eq!(visible_width("က္"), 1);
	assert_eq!(visible_width("ำ"), 1);
	assert_eq!(visible_width("ຳ"), 1);
	assert_eq!(visible_width("กำ"), 2);
	assert_eq!(visible_width("ກຳ"), 2);
	assert_eq!(normalize_terminal_output("ำ"), "ํา");
	assert_eq!(normalize_terminal_output("ຳ"), "ໍາ");
	assert_eq!(visible_width(&normalize_terminal_output("ำabc")), visible_width("ำabc"));
	assert_eq!(visible_width(&normalize_terminal_output("ຳabc")), visible_width("ຳabc"));

	assert_eq!(visible_width("\x1b[38;5;4mhello\x1b[39m world"), 11);
	assert_eq!(visible_width("\x1b]8;;https://example.com\x07link\x1b]8;;\x07"), 4);
	assert_eq!(visible_width("\x1b]133;A\x1b\\prompt"), 6);
	assert_eq!(visible_width("\x1b_pi:c\x07cursor"), 6);
	assert_eq!(visible_width("\x1b[1ma\tb\x1b[22m"), 5);
	assert_eq!(visible_width("\x1b[31m日本\x1b[39m ok"), 7);
	assert_eq!(visible_width("\x1b[31m─→\x1b[39m"), 2);
	assert_eq!(visible_width("\x1b[31"), 3);
	assert_eq!(visible_width("a\x1b"), 1);

	let mut blocks = String::new();
	for code in 0x2500u32..=0x259f {
		if let Some(c) = char::from_u32(code) {
			blocks.push(c);
		}
	}
	assert_eq!(visible_width(&blocks), 160);
	assert_eq!(visible_width("╭─╮\t█░"), 8);
	assert_eq!(visible_width("\x1b]8;;https://example.com\x07│link│\x1b]8;;\x07"), 6);
	assert_eq!(visible_width("│\u{301}│"), 2);
	assert_eq!(visible_width("─\u{93e}"), 2);
	assert_eq!(visible_width("│日本│"), 6);
	assert_eq!(visible_width("│👩‍💻│"), 4);
	assert_eq!(visible_width("│❤️│"), 4);
	assert_eq!(visible_width("café e\u{301} →"), 8);
}

#[test]
fn tab_and_grapheme_slicing() {
	let text = "out 192M\t.pi/skill-tests/results-ha";
	let slice = slice_with_width(text, 0, 10, true);
	assert_eq!(slice.text, "out 192M");
	assert_eq!(slice.width, 8);
	assert_eq!(visible_width(&slice.text), slice.width);
	let line = format!("ab{}cdefghij", "\x1b_pi:c\x07");
	let slice = slice_with_width(&line, 4, 2, true);
	assert_eq!(slice.text, "ef");
	assert_eq!(slice.width, 2);
	let slice = slice_with_width(&line, 6, 4, true);
	assert_eq!(slice.text, "ghij");
	assert_eq!(slice.width, 4);
	let slice = slice_with_width("\x1b[31mabcdefghij\x1b[0m", 4, 2, true);
	assert_eq!(slice.text, "\x1b[31mef");
	assert_eq!(slice.width, 2);
	let text = "out 192M\t.pi/skill-tests/results-ha";
	let segments = extract_segments(text, 10, 13, 10, true);
	assert_eq!(segments.before, "out 192M");
	assert_eq!(segments.before_width, 8);
	assert_eq!(visible_width(&segments.before), segments.before_width);
	let segments = extract_segments(text, 11, 13, 10, true);
	assert_eq!(segments.before, "out 192M\t");
	assert_eq!(segments.before_width, 11);
	assert_eq!(visible_width(&segments.before), segments.before_width);
	for control in [
		"\x1b]8;;https://example.test/a\tb\x07",
		"\x1b]0;window\ttitle\x1b\\",
		"\x1b_payload\tdata\x1b\\",
	] {
		assert_eq!(
			normalize_terminal_output(&format!("{}label\ttext", control)),
			format!("{}label   text", control)
		);
	}
}

#[test]
fn grapheme_slicing_reference_cases() {
	let line = "│ a → 中文 ✓ │";
	let slice = slice_with_width(line, 0, 6, true);
	assert_eq!(slice.text, "│ a → ");
	assert_eq!(slice.width, 6);
	let slice = slice_with_width(line, 6, 4, true);
	assert_eq!(slice.text, "中文");
	assert_eq!(slice.width, 4);
	let slice = slice_with_width(line, 7, 3, true);
	assert_eq!(slice.text, "文");
	assert_eq!(slice.width, 2);
	let range = get_grapheme_cell_range(line, 7).unwrap();
	assert_eq!((range.start, range.end), (6, 8));
	let family = "x👨\u{200d}❤y";
	assert_eq!(slice_with_width(family, 1, 2, true).text, "👨\u{200d}❤");
	let accented = "→e\u{301}→";
	let slice = slice_with_width(accented, 1, 1, true);
	assert_eq!((slice.text.as_str(), slice.width), ("e\u{301}", 1));
	let range = get_grapheme_cell_range(accented, 2).unwrap();
	assert_eq!((range.start, range.end), (2, 3));
	let slice = slice_with_width("привет αβγ", 2, 6, true);
	assert_eq!((slice.text.as_str(), slice.width), ("ивет α", 6));
	let titlo = "→ж\u{483}→";
	let slice = slice_with_width(titlo, 1, 1, true);
	assert_eq!((slice.text.as_str(), slice.width), ("ж\u{483}", 1));
	let range = get_grapheme_cell_range(titlo, 2).unwrap();
	assert_eq!((range.start, range.end), (2, 3));
	assert_eq!(wrap_text_with_ansi("привет мир", 6), vec!["привет", "мир"]);
	assert_eq!(wrap_text_with_ansi("ае\u{301}бвгд", 3), vec!["ае\u{301}б", "вгд"]);
	assert_eq!(
		truncate_to_width("Ελληνικά κείμενο", 8, "…", false),
		"Ελληνικ\x1b[0m…\x1b[0m"
	);
	assert_eq!(
		truncate_to_width("ж\u{483}ж\u{483}ж\u{483}", 2, "", false),
		"ж\u{483}ж\u{483}\x1b[0m"
	);
	let segments = extract_segments("абв\u{301}гдежз", 2, 5, 3, true);
	assert_eq!(segments.before, "аб");
	assert_eq!(segments.before_width, 2);
	assert_eq!(segments.after, "ежз");
	assert_eq!(segments.after_width, 3);
	assert_eq!(extract_segments("абв\u{301}гд", 3, 4, 2, true).before, "абв\u{301}");
}

#[test]
fn slice_by_column_ansi_order_and_regional_width_regressions() {
	assert_eq!(
		slice_by_column("\x1b[32mfoo\x1b[39m bar", 3, 4, true),
		"\x1b[32m\x1b[39m bar"
	);
	let line = "Another \x1b[35malpha\x1b[39m line with \x1b[35mbeta\x1b[39m later.";
	assert_eq!(
		slice_by_column(line, 13, 100, true),
		"\x1b[35m\x1b[39m line with \x1b[35mbeta\x1b[39m later."
	);
	assert_eq!(visible_width("🇨"), 2);
	assert_eq!(visible_width("      - 🇨"), 10);
	let wrapped = wrap_text_with_ansi("      - 🇨", 9);
	assert_eq!(wrapped.len(), 2);
	assert_eq!(visible_width(&wrapped[0]), 7);
	assert_eq!(visible_width(&wrapped[1]), 2);
	for cp in 0x1f1e6..=0x1f1ffu32 {
		let c = char::from_u32(cp).unwrap();
		assert_eq!(visible_width(&c.to_string()), 2);
	}
	for flag in ["🇯🇵", "🇺🇸", "🇬🇧", "🇨🇳", "🇩🇪", "🇫🇷"] {
		assert_eq!(visible_width(flag), 2);
	}
	for sample in ["👍", "👍🏻", "✅", "⚡", "⚡️", "👨", "👨‍💻", "🏳️‍🌈"] {
		assert_eq!(visible_width(sample), 2, "{:?}", sample);
	}
}
