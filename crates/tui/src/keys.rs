//! Port of `packages/tui/src/keys.ts`: legacy + Kitty keyboard protocol parsing and matching.

use std::sync::atomic::{AtomicBool, Ordering};

static KITTY_ACTIVE: AtomicBool = AtomicBool::new(false);

pub fn set_kitty_protocol_active(active: bool) {
	KITTY_ACTIVE.store(active, Ordering::Relaxed);
}

pub fn is_kitty_protocol_active() -> bool {
	KITTY_ACTIVE.load(Ordering::Relaxed)
}

const MOD_SHIFT: u32 = 1;
const MOD_ALT: u32 = 2;
const MOD_CTRL: u32 = 4;
const MOD_SUPER: u32 = 8;
const LOCK_MASK: u32 = 64 + 128;

const CP_ESCAPE: i64 = 27;
const CP_TAB: i64 = 9;
const CP_ENTER: i64 = 13;
const CP_SPACE: i64 = 32;
const CP_BACKSPACE: i64 = 127;
const CP_KP_ENTER: i64 = 57414;

const ARROW_UP: i64 = -1;
const ARROW_DOWN: i64 = -2;
const ARROW_RIGHT: i64 = -3;
const ARROW_LEFT: i64 = -4;

const FN_DELETE: i64 = -10;
const FN_INSERT: i64 = -11;
const FN_PAGE_UP: i64 = -12;
const FN_PAGE_DOWN: i64 = -13;
const FN_HOME: i64 = -14;
const FN_END: i64 = -15;
const FN_F1: i64 = -21;
const FN_F12: i64 = -32;

const KITTY_FUNCTIONAL_PUA_START: i64 = 57344;
const KITTY_FUNCTIONAL_PUA_END: i64 = 63743;

const SYMBOLS: &[&str] = &[
	"`", "-", "=", "[", "]", "\\", ";", "'", ",", ".", "/", "!", "@", "#", "$", "%", "^", "&", "*", "(", ")", "_", "+",
	"|", "~", "{", "}", ":", "<", ">", "?",
];
const SHIFTED_SYMBOLS: &str = "~!@#$%^&*()_+|{}:<>?";

fn is_symbol(key: &str) -> bool {
	SYMBOLS.contains(&key)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum KeyEventType {
	Press,
	Repeat,
	Release,
}

#[allow(dead_code)]
#[derive(Debug, Clone, Copy)]
struct ParsedKittySequence {
	codepoint: i64,
	shifted_key: Option<i64>,
	base_layout_key: Option<i64>,
	modifier: u32,
	event_type: KeyEventType,
}

#[derive(Debug, Clone, Copy)]
struct ParsedModifyOtherKeysSequence {
	codepoint: i64,
	modifier: u32,
}

fn normalize_kitty_functional_codepoint(codepoint: i64) -> i64 {
	match codepoint {
		57399 => 48,
		57400 => 49,
		57401 => 50,
		57402 => 51,
		57403 => 52,
		57404 => 53,
		57405 => 54,
		57406 => 55,
		57407 => 56,
		57408 => 57,
		57409 => 46,
		57410 => 47,
		57411 => 42,
		57412 => 45,
		57413 => 43,
		57415 => 61,
		57416 => 44,
		57417 => ARROW_LEFT,
		57418 => ARROW_RIGHT,
		57419 => ARROW_UP,
		57420 => ARROW_DOWN,
		57421 => FN_PAGE_UP,
		57422 => FN_PAGE_DOWN,
		57423 => FN_HOME,
		57424 => FN_END,
		57425 => FN_INSERT,
		57426 => FN_DELETE,
		other => other,
	}
}

fn normalize_shifted_letter_identity_codepoint(codepoint: i64, modifier: u32) -> i64 {
	let effective = modifier & !LOCK_MASK;
	if (effective & MOD_SHIFT) != 0 && (65..=90).contains(&codepoint) {
		codepoint + 32
	} else {
		codepoint
	}
}

fn get_logical_shifted_symbol_candidate(
	codepoint: Option<i64>,
	modifier: u32,
	allowed: impl Fn(&str) -> bool,
) -> Option<(i64, u32)> {
	let codepoint = codepoint?;
	if (modifier & MOD_SHIFT) == 0 {
		return None;
	}
	let normalized = normalize_kitty_functional_codepoint(codepoint);
	let ch = char::from_u32(normalized as u32)?;
	if !allowed(&ch.to_string()) {
		return None;
	}
	Some((normalized, modifier & !MOD_SHIFT))
}

fn parse_event_type(value: Option<&str>) -> KeyEventType {
	match value {
		Some(text) => match text.parse::<i64>().ok() {
			Some(2) => KeyEventType::Repeat,
			Some(3) => KeyEventType::Release,
			_ => KeyEventType::Press,
		},
		None => KeyEventType::Press,
	}
}

fn all_digits(s: &str) -> bool {
	!s.is_empty() && s.bytes().all(|b| b.is_ascii_digit())
}

fn parse_u32(s: &str) -> Option<u32> {
	if all_digits(s) { s.parse().ok() } else { None }
}

fn parse_i64(s: &str) -> Option<i64> {
	if all_digits(s) { s.parse().ok() } else { None }
}

/// Parse `ESC[<codepoint>[:<shifted>[:<base>]][;<mod>[:<event>]]u`.
fn parse_csi_u(data: &str) -> Option<ParsedKittySequence> {
	let inner = data.strip_prefix("\x1b[")?.strip_suffix('u')?;
	let (left, right) = match inner.split_once(';') {
		Some((l, r)) => (l, Some(r)),
		None => (inner, None),
	};
	let mut parts = left.splitn(3, ':');
	let codepoint = parse_i64(parts.next()?)?;
	let shifted_key = match parts.next() {
		Some("") => None,
		Some(text) => Some(parse_i64(text)?),
		None => None,
	};
	let base_layout_key = match parts.next() {
		Some(text) => Some(parse_i64(text)?),
		None => None,
	};
	if left.matches(':').count() > 2 {
		return None;
	}
	let (mod_value, event_type) = match right {
		Some(text) => {
			let (mod_part, event_part) = match text.split_once(':') {
				Some((m, e)) => (m, Some(e)),
				None => (text, None),
			};
			(parse_u32(mod_part)?, parse_event_type(event_part))
		}
		None => (1, KeyEventType::Press),
	};
	Some(ParsedKittySequence {
		codepoint,
		shifted_key,
		base_layout_key,
		modifier: mod_value - 1,
		event_type,
	})
}

fn parse_arrow(data: &str) -> Option<ParsedKittySequence> {
	let rest = data.strip_prefix("\x1b[1;")?;
	let last = rest.chars().last()?;
	let codepoint = match last {
		'A' => ARROW_UP,
		'B' => ARROW_DOWN,
		'C' => ARROW_RIGHT,
		'D' => ARROW_LEFT,
		_ => return None,
	};
	let middle = &rest[..rest.len() - 1];
	let (mod_part, event_part) = match middle.split_once(':') {
		Some((m, e)) => (m, Some(e)),
		None => (middle, None),
	};
	let mod_value = parse_u32(mod_part)?;
	Some(ParsedKittySequence {
		codepoint,
		shifted_key: None,
		base_layout_key: None,
		modifier: mod_value - 1,
		event_type: parse_event_type(event_part),
	})
}

fn func_codepoint(num: u32) -> Option<i64> {
	match num {
		2 => Some(FN_INSERT),
		3 => Some(FN_DELETE),
		5 => Some(FN_PAGE_UP),
		6 => Some(FN_PAGE_DOWN),
		7 => Some(FN_HOME),
		8 => Some(FN_END),
		11 => Some(FN_F1),
		12 => Some(FN_F1 - 1),
		13 => Some(FN_F1 - 2),
		14 => Some(FN_F1 - 3),
		15 => Some(FN_F1 - 4),
		17 => Some(FN_F1 - 5),
		18 => Some(FN_F1 - 6),
		19 => Some(FN_F1 - 7),
		20 => Some(FN_F1 - 8),
		21 => Some(FN_F1 - 9),
		23 => Some(FN_F1 - 10),
		24 => Some(FN_F1 - 11),
		_ => None,
	}
}

fn parse_func(data: &str) -> Option<ParsedKittySequence> {
	let inner = data.strip_prefix("\x1b[")?.strip_suffix('~')?;
	let (key_part, rest) = match inner.split_once(';') {
		Some((k, r)) => (k, Some(r)),
		None => (inner, None),
	};
	let key_num = parse_u32(key_part)?;
	let codepoint = func_codepoint(key_num)?;
	let (mod_value, event_part) = match rest {
		Some(text) => match text.split_once(':') {
			Some((m, e)) => (parse_u32(m)?, Some(e)),
			None => (parse_u32(text)?, None),
		},
		None => (1, None),
	};
	Some(ParsedKittySequence {
		codepoint,
		shifted_key: None,
		base_layout_key: None,
		modifier: mod_value - 1,
		event_type: parse_event_type(event_part),
	})
}

fn parse_home_end(data: &str) -> Option<ParsedKittySequence> {
	let rest = data.strip_prefix("\x1b[1;")?;
	let last = rest.chars().last()?;
	let codepoint = match last {
		'H' => FN_HOME,
		'F' => FN_END,
		_ => return None,
	};
	let middle = &rest[..rest.len() - 1];
	let (mod_part, event_part) = match middle.split_once(':') {
		Some((m, e)) => (m, Some(e)),
		None => (middle, None),
	};
	let mod_value = parse_u32(mod_part)?;
	Some(ParsedKittySequence {
		codepoint,
		shifted_key: None,
		base_layout_key: None,
		modifier: mod_value - 1,
		event_type: parse_event_type(event_part),
	})
}

fn parse_fkey(data: &str) -> Option<ParsedKittySequence> {
	let inner = data.strip_prefix("\x1b[")?;
	let last = inner.chars().last()?;
	let codepoint = match last {
		'P' => FN_F1,
		'Q' => FN_F1 - 1,
		'S' => FN_F1 - 3,
		_ => return None,
	};
	let middle = &inner[..inner.len() - 1];
	let (mod_value, event_part) = if middle.is_empty() {
		(1, None)
	} else {
		let rest = middle.strip_prefix("1;")?;
		match rest.split_once(':') {
			Some((m, e)) => (parse_u32(m)?, Some(e)),
			None => (parse_u32(rest)?, None),
		}
	};
	Some(ParsedKittySequence {
		codepoint,
		shifted_key: None,
		base_layout_key: None,
		modifier: mod_value - 1,
		event_type: parse_event_type(event_part),
	})
}

fn parse_kitty_sequence(data: &str) -> Option<ParsedKittySequence> {
	parse_csi_u(data)
		.or_else(|| parse_arrow(data))
		.or_else(|| parse_func(data))
		.or_else(|| parse_home_end(data))
		.or_else(|| parse_fkey(data))
}

fn parse_modify_other_keys(data: &str) -> Option<ParsedModifyOtherKeysSequence> {
	let inner = data.strip_prefix("\x1b[27;")?.strip_suffix('~')?;
	let mut parts = inner.split(';');
	let mod_value = parse_u32(parts.next()?)?;
	let codepoint = parse_i64(parts.next()?)?;
	if parts.next().is_some() {
		return None;
	}
	Some(ParsedModifyOtherKeysSequence {
		codepoint,
		modifier: mod_value - 1,
	})
}

fn matches_kitty_sequence(data: &str, expected_codepoint: i64, expected_modifier: u32) -> bool {
	let parsed = match parse_kitty_sequence(data) {
		Some(parsed) => parsed,
		None => return false,
	};
	let actual_mod = parsed.modifier & !LOCK_MASK;
	let expected_mod = expected_modifier & !LOCK_MASK;

	let normalized_codepoint = normalize_shifted_letter_identity_codepoint(
		normalize_kitty_functional_codepoint(parsed.codepoint),
		parsed.modifier,
	);
	let normalized_expected = normalize_shifted_letter_identity_codepoint(
		normalize_kitty_functional_codepoint(expected_codepoint),
		expected_modifier,
	);
	if actual_mod == expected_mod && normalized_codepoint == normalized_expected {
		return true;
	}

	if let Some((codepoint, modifier)) = get_logical_shifted_symbol_candidate(parsed.shifted_key, actual_mod, is_symbol)
		&& (modifier & !LOCK_MASK) == expected_mod
		&& codepoint == normalize_kitty_functional_codepoint(expected_codepoint)
	{
		return true;
	}

	if actual_mod != expected_mod {
		return false;
	}

	if let Some(base) = parsed.base_layout_key
		&& base == expected_codepoint
	{
		let cp = normalized_codepoint;
		let is_latin = (97..=122).contains(&cp);
		let is_known_symbol = char::from_u32(cp as u32)
			.map(|c| is_symbol(&c.to_string()))
			.unwrap_or(false);
		if !is_latin && !is_known_symbol {
			return true;
		}
	}
	false
}

fn matches_modify_other_keys(data: &str, expected_keycode: i64, expected_modifier: u32) -> bool {
	match parse_modify_other_keys(data) {
		Some(parsed) => parsed.codepoint == expected_keycode && parsed.modifier == expected_modifier,
		None => false,
	}
}

fn is_windows_terminal_session() -> bool {
	let has = |name: &str| std::env::var_os(name).map(|v| !v.is_empty()).unwrap_or(false);
	has("WT_SESSION") && !has("SSH_CONNECTION") && !has("SSH_CLIENT") && !has("SSH_TTY")
}

fn matches_raw_backspace(data: &str, expected_modifier: u32) -> bool {
	if data == "\x7f" {
		return expected_modifier == 0;
	}
	if data != "\x08" {
		return false;
	}
	if is_windows_terminal_session() {
		expected_modifier == MOD_CTRL
	} else {
		expected_modifier == 0
	}
}

fn raw_ctrl_char(key: &str) -> Option<char> {
	let ch = key.to_lowercase().chars().next()?;
	let code = ch as u32;
	if (97..=122).contains(&code) || ch == '[' || ch == '\\' || ch == ']' || ch == '_' {
		return char::from_u32(code & 0x1f);
	}
	if ch == '-' {
		return char::from_u32(31);
	}
	None
}

fn matches_printable_modify_other_keys(data: &str, expected_keycode: i64, expected_modifier: u32) -> bool {
	let parsed = match parse_modify_other_keys(data) {
		Some(parsed) => parsed,
		None => return false,
	};
	let physical = parsed.modifier == expected_modifier
		&& normalize_shifted_letter_identity_codepoint(parsed.codepoint, parsed.modifier)
			== normalize_shifted_letter_identity_codepoint(expected_keycode, expected_modifier);
	if physical {
		return true;
	}
	match get_logical_shifted_symbol_candidate(Some(parsed.codepoint), parsed.modifier, |s| {
		s.chars().all(|c| SHIFTED_SYMBOLS.contains(c))
	}) {
		Some((codepoint, modifier)) => modifier == expected_modifier && codepoint == expected_keycode,
		None => false,
	}
}

fn format_key_name_with_modifiers(key_name: &str, modifier: u32) -> Option<String> {
	let effective = modifier & !LOCK_MASK;
	let supported = MOD_SHIFT | MOD_CTRL | MOD_ALT | MOD_SUPER;
	if (effective & !supported) != 0 {
		return None;
	}
	let mut mods: Vec<&str> = Vec::new();
	if effective & MOD_SHIFT != 0 {
		mods.push("shift");
	}
	if effective & MOD_CTRL != 0 {
		mods.push("ctrl");
	}
	if effective & MOD_ALT != 0 {
		mods.push("alt");
	}
	if effective & MOD_SUPER != 0 {
		mods.push("super");
	}
	if mods.is_empty() {
		Some(key_name.to_string())
	} else {
		Some(format!("{}+{}", mods.join("+"), key_name))
	}
}

struct ParsedKeyId {
	key: String,
	ctrl: bool,
	shift: bool,
	alt: bool,
	sup: bool,
}

fn parse_key_id(key_id: &str) -> Option<ParsedKeyId> {
	let mut key = key_id.to_lowercase();
	let mut seen = [false; 4];
	loop {
		let names = ["shift", "alt", "ctrl", "super"];
		let mut found = None;
		for (index, name) in names.iter().enumerate() {
			if key.starts_with(&format!("{}+", name)) {
				found = Some((index, name.len()));
				break;
			}
		}
		let Some((index, len)) = found else { break };
		if seen[index] {
			return None;
		}
		seen[index] = true;
		key = key[len + 1..].to_string();
	}
	if key.is_empty() || (key.contains('+') && key != "+") {
		return None;
	}
	Some(ParsedKeyId {
		key,
		shift: seen[0],
		alt: seen[1],
		ctrl: seen[2],
		sup: seen[3],
	})
}

fn legacy_sequences(key: &str) -> Option<&'static [&'static str]> {
	Some(match key {
		"up" => &["\x1b[A", "\x1bOA"],
		"down" => &["\x1b[B", "\x1bOB"],
		"right" => &["\x1b[C", "\x1bOC"],
		"left" => &["\x1b[D", "\x1bOD"],
		"home" => &["\x1b[H", "\x1bOH", "\x1b[1~", "\x1b[7~"],
		"end" => &["\x1b[F", "\x1bOF", "\x1b[4~", "\x1b[8~"],
		"insert" => &["\x1b[2~"],
		"delete" => &["\x1b[3~"],
		"pageUp" => &["\x1b[5~", "\x1b[[5~"],
		"pageDown" => &["\x1b[6~", "\x1b[[6~"],
		"clear" => &["\x1b[E", "\x1bOE"],
		"f1" => &["\x1bOP", "\x1b[11~", "\x1b[[A"],
		"f2" => &["\x1bOQ", "\x1b[12~", "\x1b[[B"],
		"f3" => &["\x1bOR", "\x1b[13~", "\x1b[[C"],
		"f4" => &["\x1bOS", "\x1b[14~", "\x1b[[D"],
		"f5" => &["\x1b[15~", "\x1b[[E"],
		"f6" => &["\x1b[17~"],
		"f7" => &["\x1b[18~"],
		"f8" => &["\x1b[19~"],
		"f9" => &["\x1b[20~"],
		"f10" => &["\x1b[21~"],
		"f11" => &["\x1b[23~"],
		"f12" => &["\x1b[24~"],
		_ => return None,
	})
}

fn legacy_shift_sequences(key: &str) -> Option<&'static [&'static str]> {
	Some(match key {
		"up" => &["\x1b[a"],
		"down" => &["\x1b[b"],
		"right" => &["\x1b[c"],
		"left" => &["\x1b[d"],
		"clear" => &["\x1b[e"],
		"insert" => &["\x1b[2$"],
		"delete" => &["\x1b[3$"],
		"pageUp" => &["\x1b[5$"],
		"pageDown" => &["\x1b[6$"],
		"home" => &["\x1b[7$"],
		"end" => &["\x1b[8$"],
		_ => return None,
	})
}

fn legacy_ctrl_sequences(key: &str) -> Option<&'static [&'static str]> {
	Some(match key {
		"up" => &["\x1bOa"],
		"down" => &["\x1bOb"],
		"right" => &["\x1bOc"],
		"left" => &["\x1bOd"],
		"clear" => &["\x1bOe"],
		"insert" => &["\x1b[2^"],
		"delete" => &["\x1b[3^"],
		"pageUp" => &["\x1b[5^"],
		"pageDown" => &["\x1b[6^"],
		"home" => &["\x1b[7^"],
		"end" => &["\x1b[8^"],
		_ => return None,
	})
}

fn matches_any(data: &str, sequences: &[&str]) -> bool {
	sequences.contains(&data)
}

fn matches_legacy_modifier(data: &str, key: &str, modifier: u32) -> bool {
	if modifier == MOD_SHIFT {
		return legacy_shift_sequences(key)
			.map(|seqs| matches_any(data, seqs))
			.unwrap_or(false);
	}
	if modifier == MOD_CTRL {
		return legacy_ctrl_sequences(key)
			.map(|seqs| matches_any(data, seqs))
			.unwrap_or(false);
	}
	false
}

fn legacy_sequence_key_id(data: &str) -> Option<&'static str> {
	Some(match data {
		"\x1bOA" => "up",
		"\x1bOB" => "down",
		"\x1bOC" => "right",
		"\x1bOD" => "left",
		"\x1bOH" => "home",
		"\x1bOF" => "end",
		"\x1b[E" | "\x1bOE" => "clear",
		"\x1bOe" => "ctrl+clear",
		"\x1b[e" => "shift+clear",
		"\x1b[2~" => "insert",
		"\x1b[2$" => "shift+insert",
		"\x1b[2^" => "ctrl+insert",
		"\x1b[3$" => "shift+delete",
		"\x1b[3^" => "ctrl+delete",
		"\x1b[[5~" => "pageUp",
		"\x1b[[6~" => "pageDown",
		"\x1b[a" => "shift+up",
		"\x1b[b" => "shift+down",
		"\x1b[c" => "shift+right",
		"\x1b[d" => "shift+left",
		"\x1bOa" => "ctrl+up",
		"\x1bOb" => "ctrl+down",
		"\x1bOc" => "ctrl+right",
		"\x1bOd" => "ctrl+left",
		"\x1b[5$" => "shift+pageUp",
		"\x1b[6$" => "shift+pageDown",
		"\x1b[7$" => "shift+home",
		"\x1b[8$" => "shift+end",
		"\x1b[5^" => "ctrl+pageUp",
		"\x1b[6^" => "ctrl+pageDown",
		"\x1b[7^" => "ctrl+home",
		"\x1b[8^" => "ctrl+end",
		"\x1bOP" => "f1",
		"\x1bOQ" => "f2",
		"\x1bOR" => "f3",
		"\x1bOS" => "f4",
		"\x1b[11~" => "f1",
		"\x1b[12~" => "f2",
		"\x1b[13~" => "f3",
		"\x1b[14~" => "f4",
		"\x1b[[A" => "f1",
		"\x1b[[B" => "f2",
		"\x1b[[C" => "f3",
		"\x1b[[D" => "f4",
		"\x1b[[E" => "f5",
		"\x1b[15~" => "f5",
		"\x1b[17~" => "f6",
		"\x1b[18~" => "f7",
		"\x1b[19~" => "f8",
		"\x1b[20~" => "f9",
		"\x1b[21~" => "f10",
		"\x1b[23~" => "f11",
		"\x1b[24~" => "f12",
		"\x1bb" => "alt+left",
		"\x1bf" => "alt+right",
		"\x1bp" => "alt+up",
		"\x1bn" => "alt+down",
		_ => return None,
	})
}

fn functional_codepoint(key: &str) -> Option<i64> {
	Some(match key {
		"f1" => FN_F1,
		"f2" => FN_F1 - 1,
		"f3" => FN_F1 - 2,
		"f4" => FN_F1 - 3,
		"f5" => FN_F1 - 4,
		"f6" => FN_F1 - 5,
		"f7" => FN_F1 - 6,
		"f8" => FN_F1 - 7,
		"f9" => FN_F1 - 8,
		"f10" => FN_F1 - 9,
		"f11" => FN_F1 - 10,
		"f12" => FN_F1 - 11,
		"insert" => FN_INSERT,
		"delete" => FN_DELETE,
		"home" => FN_HOME,
		"end" => FN_END,
		"pageup" => FN_PAGE_UP,
		"pagedown" => FN_PAGE_DOWN,
		"clear" => 0,
		"up" => ARROW_UP,
		"down" => ARROW_DOWN,
		"left" => ARROW_LEFT,
		"right" => ARROW_RIGHT,
		_ => return None,
	})
}

/// Match raw terminal input against a key identifier such as `"ctrl+c"` or `"escape"`.
pub fn matches_key(data: &str, key_id: &str) -> bool {
	let parsed = match parse_key_id(key_id) {
		Some(parsed) => parsed,
		None => return false,
	};
	let key = parsed.key.as_str();
	let mut modifier = 0u32;
	if parsed.shift {
		modifier |= MOD_SHIFT;
	}
	if parsed.alt {
		modifier |= MOD_ALT;
	}
	if parsed.ctrl {
		modifier |= MOD_CTRL;
	}
	if parsed.sup {
		modifier |= MOD_SUPER;
	}
	let kitty = is_kitty_protocol_active();

	match key {
		"escape" | "esc" => {
			modifier == 0
				&& (data == "\x1b"
					|| matches_kitty_sequence(data, CP_ESCAPE, 0)
					|| matches_modify_other_keys(data, CP_ESCAPE, 0))
		}
		"space" => {
			if !kitty {
				if modifier == MOD_CTRL && data == "\x00" {
					return true;
				}
				if modifier == MOD_ALT && data == "\x1b " {
					return true;
				}
			}
			if modifier == 0 {
				return data == " "
					|| matches_kitty_sequence(data, CP_SPACE, 0)
					|| matches_modify_other_keys(data, CP_SPACE, 0);
			}
			matches_kitty_sequence(data, CP_SPACE, modifier) || matches_modify_other_keys(data, CP_SPACE, modifier)
		}
		"tab" => {
			if modifier == MOD_SHIFT {
				return data == "\x1b[Z"
					|| matches_kitty_sequence(data, CP_TAB, MOD_SHIFT)
					|| matches_modify_other_keys(data, CP_TAB, MOD_SHIFT);
			}
			if modifier == 0 {
				return data == "\t" || matches_kitty_sequence(data, CP_TAB, 0);
			}
			matches_kitty_sequence(data, CP_TAB, modifier) || matches_modify_other_keys(data, CP_TAB, modifier)
		}
		"enter" | "return" => {
			if modifier == MOD_SHIFT {
				if matches_kitty_sequence(data, CP_ENTER, MOD_SHIFT)
					|| matches_kitty_sequence(data, CP_KP_ENTER, MOD_SHIFT)
					|| matches_modify_other_keys(data, CP_ENTER, MOD_SHIFT)
				{
					return true;
				}
				if kitty {
					return data == "\x1b\r" || data == "\n";
				}
				return false;
			}
			if modifier == MOD_ALT {
				if matches_kitty_sequence(data, CP_ENTER, MOD_ALT)
					|| matches_kitty_sequence(data, CP_KP_ENTER, MOD_ALT)
					|| matches_modify_other_keys(data, CP_ENTER, MOD_ALT)
				{
					return true;
				}
				if !kitty {
					return data == "\x1b\r";
				}
				return false;
			}
			if modifier == 0 {
				return data == "\r"
					|| (!kitty && data == "\n")
					|| data == "\x1bOM"
					|| matches_kitty_sequence(data, CP_ENTER, 0)
					|| matches_kitty_sequence(data, CP_KP_ENTER, 0);
			}
			matches_kitty_sequence(data, CP_ENTER, modifier)
				|| matches_kitty_sequence(data, CP_KP_ENTER, modifier)
				|| matches_modify_other_keys(data, CP_ENTER, modifier)
		}
		"backspace" => {
			if modifier == MOD_ALT {
				if data == "\x1b\x7f" || data == "\x1b\x08" {
					return true;
				}
				return matches_kitty_sequence(data, CP_BACKSPACE, MOD_ALT)
					|| matches_modify_other_keys(data, CP_BACKSPACE, MOD_ALT);
			}
			if modifier == MOD_CTRL {
				if matches_raw_backspace(data, MOD_CTRL) {
					return true;
				}
				return matches_kitty_sequence(data, CP_BACKSPACE, MOD_CTRL)
					|| matches_modify_other_keys(data, CP_BACKSPACE, MOD_CTRL);
			}
			if modifier == 0 {
				return matches_raw_backspace(data, 0)
					|| matches_kitty_sequence(data, CP_BACKSPACE, 0)
					|| matches_modify_other_keys(data, CP_BACKSPACE, 0);
			}
			matches_kitty_sequence(data, CP_BACKSPACE, modifier)
				|| matches_modify_other_keys(data, CP_BACKSPACE, modifier)
		}
		_ => {
			if let (Some(cp), true) = (functional_codepoint(key), key != "pageup" && key != "pagedown") {
				return match_functional(data, key, cp, modifier);
			}
			if key == "pageup" {
				return match_functional_named(data, "pageUp", FN_PAGE_UP, modifier);
			}
			if key == "pagedown" {
				return match_functional_named(data, "pageDown", FN_PAGE_DOWN, modifier);
			}
			match_single_char(data, key, modifier)
		}
	}
}

fn match_functional_named(data: &str, seq_name: &str, cp: i64, modifier: u32) -> bool {
	if modifier == 0 {
		if legacy_sequences(seq_name)
			.map(|s| matches_any(data, s))
			.unwrap_or(false)
		{
			return true;
		}
	} else if matches_legacy_modifier(data, seq_name, modifier) {
		return true;
	}
	matches_kitty_sequence(data, cp, modifier)
}

fn match_functional(data: &str, key: &str, cp: i64, modifier: u32) -> bool {
	match key {
		"up" => {
			if modifier == MOD_ALT {
				return data == "\x1bp" || matches_kitty_sequence(data, ARROW_UP, MOD_ALT);
			}
			if modifier == 0 {
				return legacy_sequences("up").map(|s| matches_any(data, s)).unwrap_or(false)
					|| matches_kitty_sequence(data, ARROW_UP, 0);
			}
			if matches_legacy_modifier(data, "up", modifier) {
				return true;
			}
			matches_kitty_sequence(data, ARROW_UP, modifier)
		}
		"down" => {
			if modifier == MOD_ALT {
				return data == "\x1bn" || matches_kitty_sequence(data, ARROW_DOWN, MOD_ALT);
			}
			if modifier == 0 {
				return legacy_sequences("down").map(|s| matches_any(data, s)).unwrap_or(false)
					|| matches_kitty_sequence(data, ARROW_DOWN, 0);
			}
			if matches_legacy_modifier(data, "down", modifier) {
				return true;
			}
			matches_kitty_sequence(data, ARROW_DOWN, modifier)
		}
		"left" => {
			if modifier == MOD_ALT {
				return data == "\x1b[1;3D"
					|| (!is_kitty_protocol_active() && data == "\x1bB")
					|| data == "\x1bb"
					|| matches_kitty_sequence(data, ARROW_LEFT, MOD_ALT);
			}
			if modifier == MOD_CTRL {
				return data == "\x1b[1;5D"
					|| matches_legacy_modifier(data, "left", MOD_CTRL)
					|| matches_kitty_sequence(data, ARROW_LEFT, MOD_CTRL);
			}
			if modifier == 0 {
				return legacy_sequences("left").map(|s| matches_any(data, s)).unwrap_or(false)
					|| matches_kitty_sequence(data, ARROW_LEFT, 0);
			}
			if matches_legacy_modifier(data, "left", modifier) {
				return true;
			}
			matches_kitty_sequence(data, ARROW_LEFT, modifier)
		}
		"right" => {
			if modifier == MOD_ALT {
				return data == "\x1b[1;3C"
					|| (!is_kitty_protocol_active() && data == "\x1bF")
					|| data == "\x1bf"
					|| matches_kitty_sequence(data, ARROW_RIGHT, MOD_ALT);
			}
			if modifier == MOD_CTRL {
				return data == "\x1b[1;5C"
					|| matches_legacy_modifier(data, "right", MOD_CTRL)
					|| matches_kitty_sequence(data, ARROW_RIGHT, MOD_CTRL);
			}
			if modifier == 0 {
				return legacy_sequences("right").map(|s| matches_any(data, s)).unwrap_or(false)
					|| matches_kitty_sequence(data, ARROW_RIGHT, 0);
			}
			if matches_legacy_modifier(data, "right", modifier) {
				return true;
			}
			matches_kitty_sequence(data, ARROW_RIGHT, modifier)
		}
		"clear" => {
			if modifier == 0 {
				return legacy_sequences("clear").map(|s| matches_any(data, s)).unwrap_or(false);
			}
			matches_legacy_modifier(data, "clear", modifier)
		}
		"f1" | "f2" | "f3" | "f4" | "f5" | "f6" | "f7" | "f8" | "f9" | "f10" | "f11" | "f12" => {
			if modifier == 0 && legacy_sequences(key).map(|s| matches_any(data, s)).unwrap_or(false) {
				return true;
			}
			matches_kitty_sequence(data, cp, modifier)
		}
		_ => match_functional_named(data, key, cp, modifier),
	}
}

fn match_single_char(data: &str, key: &str, modifier: u32) -> bool {
	if key.chars().count() != 1 {
		return false;
	}
	let ch = key.chars().next().unwrap();
	let is_letter = ch.is_ascii_lowercase();
	let is_digit = ch.is_ascii_digit();
	if !is_letter && !is_digit && !is_symbol(key) {
		return false;
	}
	let codepoint = ch as i64;
	let raw_ctrl = raw_ctrl_char(key);
	let kitty = is_kitty_protocol_active();

	if modifier == MOD_CTRL + MOD_ALT
		&& !kitty
		&& let Some(ctrl) = raw_ctrl
		&& data == format!("\x1b{}", ctrl)
	{
		return true;
	}

	if modifier == MOD_ALT && !kitty && (is_letter || is_digit || is_symbol(key)) && data == format!("\x1b{}", key) {
		return true;
	}

	if modifier == MOD_CTRL {
		if let Some(ctrl) = raw_ctrl
			&& data == ctrl.to_string()
		{
			return true;
		}
		return matches_kitty_sequence(data, codepoint, MOD_CTRL)
			|| matches_printable_modify_other_keys(data, codepoint, MOD_CTRL);
	}
	if modifier == MOD_SHIFT + MOD_CTRL {
		return matches_kitty_sequence(data, codepoint, MOD_SHIFT + MOD_CTRL)
			|| matches_printable_modify_other_keys(data, codepoint, MOD_SHIFT + MOD_CTRL);
	}
	if modifier == MOD_SHIFT {
		if is_letter && data == key.to_uppercase() {
			return true;
		}
		return matches_kitty_sequence(data, codepoint, MOD_SHIFT)
			|| matches_printable_modify_other_keys(data, codepoint, MOD_SHIFT);
	}
	if modifier != 0 {
		return matches_kitty_sequence(data, codepoint, modifier)
			|| matches_printable_modify_other_keys(data, codepoint, modifier);
	}
	data == key || matches_kitty_sequence(data, codepoint, 0) || matches_printable_modify_other_keys(data, codepoint, 0)
}

fn format_parsed_key(codepoint: i64, modifier: u32, base_layout_key: Option<i64>) -> Option<String> {
	let normalized = normalize_kitty_functional_codepoint(codepoint);
	let identity = normalize_shifted_letter_identity_codepoint(normalized, modifier);
	let is_latin = (97..=122).contains(&identity);
	let is_digit = (48..=57).contains(&identity);
	let is_known_symbol = char::from_u32(identity as u32)
		.map(|c| is_symbol(&c.to_string()))
		.unwrap_or(false);
	let effective = if is_latin || is_digit || is_known_symbol {
		identity
	} else {
		base_layout_key.unwrap_or(identity)
	};

	let key_name: String = if effective == CP_ESCAPE {
		"escape".to_string()
	} else if effective == CP_TAB {
		"tab".to_string()
	} else if effective == CP_ENTER || effective == CP_KP_ENTER {
		"enter".to_string()
	} else if effective == CP_SPACE {
		"space".to_string()
	} else if effective == CP_BACKSPACE {
		"backspace".to_string()
	} else if effective == FN_DELETE {
		"delete".to_string()
	} else if effective == FN_INSERT {
		"insert".to_string()
	} else if effective == FN_HOME {
		"home".to_string()
	} else if effective == FN_END {
		"end".to_string()
	} else if effective == FN_PAGE_UP {
		"pageUp".to_string()
	} else if effective == FN_PAGE_DOWN {
		"pageDown".to_string()
	} else if (FN_F12..=FN_F1).contains(&effective) {
		format!("f{}", FN_F1 - effective + 1)
	} else if effective == ARROW_UP {
		"up".to_string()
	} else if effective == ARROW_DOWN {
		"down".to_string()
	} else if effective == ARROW_LEFT {
		"left".to_string()
	} else if effective == ARROW_RIGHT {
		"right".to_string()
	} else if (48..=57).contains(&effective) || (97..=122).contains(&effective) {
		char::from_u32(effective as u32)?.to_string()
	} else {
		let ch = char::from_u32(effective as u32)?;
		if is_symbol(&ch.to_string()) {
			ch.to_string()
		} else {
			return None;
		}
	};
	format_key_name_with_modifiers(&key_name, modifier)
}

/// Parse terminal input into a normalized key identifier such as `"ctrl+c"`.
pub fn parse_key(data: &str) -> Option<String> {
	if let Some(kitty) = parse_kitty_sequence(data) {
		let logical = get_logical_shifted_symbol_candidate(kitty.shifted_key, kitty.modifier, is_symbol);
		let (codepoint, modifier) = logical.unwrap_or((kitty.codepoint, kitty.modifier));
		return format_parsed_key(codepoint, modifier, kitty.base_layout_key);
	}
	if let Some(other) = parse_modify_other_keys(data) {
		let logical = get_logical_shifted_symbol_candidate(Some(other.codepoint), other.modifier, |s| {
			s.chars().all(|c| SHIFTED_SYMBOLS.contains(c))
		});
		let (codepoint, modifier) = logical.unwrap_or((other.codepoint, other.modifier));
		return format_parsed_key(codepoint, modifier, None);
	}

	if is_kitty_protocol_active() && (data == "\x1b\r" || data == "\n") {
		return Some("shift+enter".to_string());
	}
	if let Some(id) = legacy_sequence_key_id(data) {
		return Some(id.to_string());
	}

	let single: Option<&str> = match data {
		"\x1b" => Some("escape"),
		"\x1c" => Some("ctrl+\\"),
		"\x1d" => Some("ctrl+]"),
		"\x1f" => Some("ctrl+-"),
		"\x1b\x1b" => Some("ctrl+alt+["),
		"\x1b\x1c" => Some("ctrl+alt+\\"),
		"\x1b\x1d" => Some("ctrl+alt+]"),
		"\x1b\x1f" => Some("ctrl+alt+-"),
		"\t" => Some("tab"),
		"\x00" => Some("ctrl+space"),
		" " => Some("space"),
		"\x7f" => Some("backspace"),
		"\x1b[Z" => Some("shift+tab"),
		"\x1b\x7f" | "\x1b\x08" => Some("alt+backspace"),
		_ => None,
	};
	if let Some(id) = single {
		return Some(id.to_string());
	}
	if data == "\r" || (!is_kitty_protocol_active() && data == "\n") || data == "\x1bOM" {
		return Some("enter".to_string());
	}
	if data == "\x08" {
		return Some(
			if is_windows_terminal_session() {
				"ctrl+backspace"
			} else {
				"backspace"
			}
			.to_string(),
		);
	}
	if !is_kitty_protocol_active() && data == "\x1b\r" {
		return Some("alt+enter".to_string());
	}
	if !is_kitty_protocol_active() && data == "\x1b " {
		return Some("alt+space".to_string());
	}
	if !is_kitty_protocol_active() && data == "\x1bB" {
		return Some("alt+left".to_string());
	}
	if !is_kitty_protocol_active() && data == "\x1bF" {
		return Some("alt+right".to_string());
	}
	if !is_kitty_protocol_active() && data.starts_with('\x1b') && data.chars().count() == 2 {
		let code = data.chars().nth(1).unwrap() as u32;
		if (1..=26).contains(&code) {
			return Some(format!("ctrl+alt+{}", char::from_u32(code + 96)?));
		}
		let key_ch = char::from_u32(code)?;
		if (97..=122).contains(&code) || (48..=57).contains(&code) || is_symbol(&key_ch.to_string()) {
			return Some(format!("alt+{}", key_ch));
		}
	}
	let explicit: Option<&str> = match data {
		"\x1b[A" => Some("up"),
		"\x1b[B" => Some("down"),
		"\x1b[C" => Some("right"),
		"\x1b[D" => Some("left"),
		"\x1b[H" | "\x1bOH" => Some("home"),
		"\x1b[F" | "\x1bOF" => Some("end"),
		"\x1b[3~" => Some("delete"),
		"\x1b[5~" => Some("pageUp"),
		"\x1b[6~" => Some("pageDown"),
		_ => None,
	};
	if let Some(id) = explicit {
		return Some(id.to_string());
	}
	if data.chars().count() == 1 {
		let code = data.chars().next().unwrap() as u32;
		if (1..=26).contains(&code) {
			return Some(format!("ctrl+{}", char::from_u32(code + 96)?));
		}
		if (32..=126).contains(&code) {
			return Some(data.to_string());
		}
	}
	None
}

fn is_control_codepoint(codepoint: i64) -> bool {
	codepoint < 32 || codepoint == 0x7f || (0x80..=0x9f).contains(&codepoint)
}

/// Decode a Kitty CSI-u sequence into a printable character when applicable.
pub fn decode_kitty_printable(data: &str) -> Option<String> {
	let parsed = parse_csi_u(data)?;
	if (parsed.modifier & !(MOD_SHIFT | LOCK_MASK)) != 0 {
		return None;
	}
	if parsed.modifier & (MOD_ALT | MOD_CTRL) != 0 {
		return None;
	}
	let mut effective = parsed.codepoint;
	if parsed.modifier & MOD_SHIFT != 0
		&& let Some(shifted) = parsed.shifted_key
	{
		effective = shifted;
	}
	effective = normalize_kitty_functional_codepoint(effective);
	if is_control_codepoint(effective) {
		return None;
	}
	if (KITTY_FUNCTIONAL_PUA_START..=KITTY_FUNCTIONAL_PUA_END).contains(&effective) {
		return None;
	}
	char::from_u32(effective as u32).map(|c| c.to_string())
}

fn decode_modify_other_keys_printable(data: &str) -> Option<String> {
	let parsed = parse_modify_other_keys(data)?;
	let modifier = parsed.modifier & !LOCK_MASK;
	if (modifier & !MOD_SHIFT) != 0 {
		return None;
	}
	if is_control_codepoint(parsed.codepoint) {
		return None;
	}
	char::from_u32(parsed.codepoint as u32).map(|c| c.to_string())
}

pub fn decode_printable_key(data: &str) -> Option<String> {
	decode_kitty_printable(data).or_else(|| decode_modify_other_keys_printable(data))
}

fn has_event_marker(data: &str, marker: char) -> bool {
	data.contains(&format!(":{}{}", 3, marker))
}

pub fn is_key_release(data: &str) -> bool {
	if data.contains("\x1b[200~") {
		return false;
	}
	['u', '~', 'A', 'B', 'C', 'D', 'H', 'F', 'P', 'Q', 'S']
		.iter()
		.any(|&m| has_event_marker(data, m))
}

pub fn is_key_repeat(data: &str) -> bool {
	if data.contains("\x1b[200~") {
		return false;
	}
	['u', '~', 'A', 'B', 'C', 'D', 'H', 'F', 'P', 'Q', 'S']
		.iter()
		.any(|&m| data.contains(&format!(":2{}", m)))
}

#[cfg(test)]
mod tests {
	use super::*;
	use std::sync::Mutex;

	static TEST_GUARD: Mutex<()> = Mutex::new(());

	fn test_lock() -> std::sync::MutexGuard<'static, ()> {
		TEST_GUARD.lock().unwrap_or_else(|e| e.into_inner())
	}

	fn with_kitty<T>(active: bool, f: impl FnOnce() -> T) -> T {
		let previous = is_kitty_protocol_active();
		set_kitty_protocol_active(active);
		let result = f();
		set_kitty_protocol_active(previous);
		result
	}

	#[test]
	fn legacy_specials() {
		let _guard = test_lock();
		assert!(matches_key("\x1b", "escape"));
		assert!(matches_key("\r", "enter"));
		assert!(matches_key("\t", "tab"));
		assert!(matches_key("\x7f", "backspace"));
		assert!(matches_key(" ", "space"));
		assert!(matches_key("\x1b[A", "up"));
		assert!(matches_key("\x1b[B", "down"));
		assert!(matches_key("\x1b[3~", "delete"));
		assert!(matches_key("\x1b[Z", "shift+tab"));
	}

	#[test]
	fn legacy_ctrl_and_alt() {
		let _guard = test_lock();
		assert!(matches_key("\x03", "ctrl+c"));
		assert!(matches_key("\x1a", "ctrl+z"));
		assert!(matches_key("\x1b\r", "alt+enter"));
		assert!(matches_key("\x01", "ctrl+a"));
	}

	#[test]
	fn parse_basic() {
		let _guard = test_lock();
		assert_eq!(parse_key("\x1b"), Some("escape".to_string()));
		assert_eq!(parse_key("\r"), Some("enter".to_string()));
		assert_eq!(parse_key("\x03"), Some("ctrl+c".to_string()));
		assert_eq!(parse_key("a"), Some("a".to_string()));
		assert_eq!(parse_key("\x1b[A"), Some("up".to_string()));
	}

	#[test]
	fn kitty_csi_u() {
		let _guard = test_lock();
		with_kitty(true, || {
			assert!(matches_key("\x1b[99;5u", "ctrl+c"));
			assert_eq!(parse_key("\x1b[99;5u"), Some("ctrl+c".to_string()));
			assert!(matches_key("\x1b[27u", "escape"));
		});
	}

	#[test]
	fn decode_printable() {
		let _guard = test_lock();
		assert_eq!(decode_kitty_printable("\x1b[97u"), Some("a".to_string()));
		assert_eq!(decode_kitty_printable("\x1b[97;2u"), Some("a".to_string()));
		assert_eq!(decode_kitty_printable("\x1b[97;5u"), None);
		assert_eq!(decode_printable_key("b"), None);
	}

	#[test]
	fn release_and_repeat_detection() {
		let _guard = test_lock();
		assert!(is_key_release("\x1b[97;1:3u"));
		assert!(is_key_repeat("\x1b[97;1:2u"));
		assert!(!is_key_release("a"));
	}

	#[test]
	fn kitty_base_layout_and_super() {
		let _guard = test_lock();
		with_kitty(true, || {
			assert!(matches_key("\x1b[1089::99;5u", "ctrl+c"));
			assert!(matches_key("\x1b[1074::100;5u", "ctrl+d"));
			assert!(!matches_key("\x1b[1089::99;5u", "ctrl+d"));
			assert!(!matches_key("\x1b[1089::99;5u", "ctrl+shift+c"));
			assert!(matches_key("\x1b[1079::112;6u", "ctrl+shift+p"));
			assert!(matches_key("\x1b[107;9u", "super+k"));
			assert!(matches_key("\x1b[13;9u", "super+enter"));
			assert!(matches_key("\x1b[107;13u", "ctrl+super+k"));
			assert!(matches_key("\x1b[107;14u", "ctrl+shift+super+k"));
			assert!(!matches_key("\x1b[107;13u", "super+k"));
			assert_eq!(parse_key("\x1b[107;9u"), Some("super+k".to_string()));
			assert_eq!(parse_key("\x1b[13;9u"), Some("super+enter".to_string()));
			assert_eq!(parse_key("\x1b[107;13u"), Some("ctrl+super+k".to_string()));
			assert_eq!(parse_key("\x1b[107;14u"), Some("shift+ctrl+super+k".to_string()));
			assert!(matches_key("\x1b[107::118;5u", "ctrl+k"));
			assert!(!matches_key("\x1b[107::118;5u", "ctrl+v"));
			assert!(matches_key("\x1b[47::91;5u", "ctrl+/"));
			assert!(!matches_key("\x1b[47::91;5u", "ctrl+["));
		});
	}

	#[test]
	fn kitty_digits_keypad_and_symbols() {
		let _guard = test_lock();
		with_kitty(true, || {
			assert!(matches_key("\x1b[49u", "1"));
			assert!(matches_key("\x1b[49;5u", "ctrl+1"));
			assert!(!matches_key("\x1b[49;5u", "ctrl+2"));
			assert_eq!(parse_key("\x1b[49u"), Some("1".to_string()));
			assert_eq!(parse_key("\x1b[49;5u"), Some("ctrl+1".to_string()));

			assert!(matches_key("\x1b[57400u", "1"));
			assert!(matches_key("\x1b[57410u", "/"));
			assert!(matches_key("\x1b[57417u", "left"));
			assert!(matches_key("\x1b[57426u", "delete"));
			assert_eq!(parse_key("\x1b[57399u"), Some("0".to_string()));
			assert_eq!(parse_key("\x1b[57409u"), Some(".".to_string()));
			assert_eq!(parse_key("\x1b[57413u"), Some("+".to_string()));
			assert_eq!(parse_key("\x1b[57416u"), Some(",".to_string()));
			assert_eq!(parse_key("\x1b[57421u"), Some("pageUp".to_string()));
			assert_eq!(parse_key("\x1b[57423u"), Some("home".to_string()));

			assert!(matches_key("\x1b[61:43;2u", "+"));
			assert!(matches_key("\x1b[61:43;2u", "shift+="));
			assert_eq!(parse_key("\x1b[61:43;2u"), Some("+".to_string()));
			assert!(matches_key("\x1b[61:43;6u", "ctrl++"));
			assert_eq!(parse_key("\x1b[61:43;6u"), Some("ctrl++".to_string()));
			assert!(matches_key("\x1b[99:67:99;2u", "shift+c"));
		});
	}

	#[test]
	fn modify_other_keys_variants() {
		let _guard = test_lock();
		with_kitty(false, || {
			assert!(matches_key("\x1b[27;5;99~", "ctrl+c"));
			assert_eq!(parse_key("\x1b[27;5;99~"), Some("ctrl+c".to_string()));
			assert!(matches_key("\x1b[27;5;13~", "ctrl+enter"));
			assert!(matches_key("\x1b[27;2;13~", "shift+enter"));
			assert!(matches_key("\x1b[27;3;13~", "alt+enter"));
			assert_eq!(parse_key("\x1b[27;2;13~"), Some("shift+enter".to_string()));
			assert!(matches_key("\x1b[27;2;9~", "shift+tab"));
			assert!(matches_key("\x1b[27;5;9~", "ctrl+tab"));
			assert!(matches_key("\x1b[27;3;9~", "alt+tab"));
			assert!(matches_key("\x1b[27;1;127~", "backspace"));
			assert!(matches_key("\x1b[27;5;127~", "ctrl+backspace"));
			assert!(matches_key("\x1b[27;3;127~", "alt+backspace"));
			assert!(matches_key("\x1b[27;1;27~", "escape"));
			assert!(matches_key("\x1b[27;1;32~", "space"));
			assert!(matches_key("\x1b[27;5;32~", "ctrl+space"));
			assert!(matches_key("\x1b[27;5;47~", "ctrl+/"));
			assert!(matches_key("\x1b[27;6;43~", "ctrl++"));
			assert!(matches_key("\x1b[27;5;49~", "ctrl+1"));
			assert!(matches_key("\x1b[27;2;49~", "shift+1"));
			assert!(matches_key("\x1b[27;2;69~", "shift+e"));
			assert!(matches_key("\x1b[27;6;69~", "ctrl+shift+e"));
			assert_eq!(parse_key("\x1b[27;6;69~"), Some("shift+ctrl+e".to_string()));
			assert!(matches_key("\x1b[104;7u", "ctrl+alt+h"));
			assert_eq!(parse_key("\x1b[104;7u"), Some("ctrl+alt+h".to_string()));
			assert!(matches_key("\x1b[27;7;104~", "ctrl+alt+h"));
		});
	}

	#[test]
	fn legacy_ctrl_symbols_and_kitty_linefeed() {
		let _guard = test_lock();
		with_kitty(false, || {
			assert!(matches_key("\x03", "ctrl+c"));
			assert!(matches_key("\x1b", "escape"));
			assert!(matches_key("\n", "enter"));
			assert_eq!(parse_key("\n"), Some("enter".to_string()));
			assert!(matches_key("\x00", "ctrl+space"));
			assert_eq!(parse_key("\x00"), Some("ctrl+space".to_string()));
			assert!(matches_key("\x1c", "ctrl+\\"));
			assert_eq!(parse_key("\x1c"), Some("ctrl+\\".to_string()));
			assert!(matches_key("\x1d", "ctrl+]"));
			assert!(matches_key("\x1f", "ctrl+_"));
			assert!(matches_key("\x1f", "ctrl+-"));
			assert_eq!(parse_key("\x1f"), Some("ctrl+-".to_string()));
			assert!(matches_key("\x1b\x1b", "ctrl+alt+["));
			assert_eq!(parse_key("\x1b\x1b"), Some("ctrl+alt+[".to_string()));
			assert!(matches_key("\x1b\x1c", "ctrl+alt+\\"));
			assert!(matches_key("\x1b\x1d", "ctrl+alt+]"));
			assert!(matches_key("\x1b\x1f", "ctrl+alt+-"));
			assert_eq!(parse_key("\x1b\x1f"), Some("ctrl+alt+-".to_string()));
		});
		with_kitty(true, || {
			assert!(matches_key("\n", "shift+enter"));
			assert!(!matches_key("\n", "enter"));
			assert_eq!(parse_key("\n"), Some("shift+enter".to_string()));
		});
	}
}
