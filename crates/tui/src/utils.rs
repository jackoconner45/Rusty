//! Port of `packages/tui/src/utils.ts`: visible width, ANSI-aware wrapping/truncation, slicing, and
//! the ANSI style tracker.

use unicode_general_category::{GeneralCategory, get_general_category};
use unicode_segmentation::UnicodeSegmentation;
use unicode_width::UnicodeWidthChar;

const RESET: &str = "\x1b[0m";

/// Length in bytes of the ANSI/OSC/APC escape sequence starting at `pos`, or 0 if there is none.
/// Mirrors `ansiCodeLength` in `utils.ts`; indices are byte offsets anchored on ASCII bytes.
#[allow(clippy::needless_range_loop)]
pub(crate) fn ansi_code_length(s: &str, pos: usize) -> usize {
	let bytes = s.as_bytes();
	if pos >= bytes.len() || bytes[pos] != 0x1b {
		return 0;
	}
	let next = bytes.get(pos + 1).copied().unwrap_or(0);
	if next == b'[' {
		for j in pos + 2..bytes.len() {
			let c = bytes[j];
			if c == b'm' || c == b'G' || c == b'K' || c == b'H' || c == b'J' {
				return j + 1 - pos;
			}
		}
		return 0;
	}
	if next == b']' || next == b'_' {
		let mut j = pos + 2;
		while j < bytes.len() {
			let c = bytes[j];
			if c == 0x07 {
				return j + 1 - pos;
			}
			if c == 0x1b && bytes.get(j + 1) == Some(&b'\\') {
				return j + 2 - pos;
			}
			j += 1;
		}
		return 0;
	}
	0
}

/// Extract the escape sequence at byte position `pos`, or `None`.
pub fn extract_ansi_code(s: &str, pos: usize) -> Option<(String, usize)> {
	let len = ansi_code_length(s, pos);
	if len > 0 {
		Some((s[pos..pos + len].to_string(), len))
	} else {
		None
	}
}

/// Terminal width of one grapheme cluster, matching `graphemeWidth`/`clusterWidth` in `utils.ts`.
fn char_width(ch: char) -> usize {
	UnicodeWidthChar::width(ch).unwrap_or_default()
}

fn is_control_char(ch: char) -> bool {
	let cp = ch as u32;
	cp <= 0x1f || (0x7f..=0x9f).contains(&cp)
}

fn is_ignorable(ch: char) -> bool {
	let cp = ch as u32;
	is_control_char(ch)
		|| get_general_category(ch) == GeneralCategory::Format
		|| cp == 0x200d
		|| (0xfe00..=0xfe0f).contains(&cp)
		|| (0x200b..=0x200f).contains(&cp)
		|| (0x2060..=0x206f).contains(&cp)
		|| cp == 0x00ad
		|| (0x20d0..=0x20ff).contains(&cp)
}

fn is_mark_char(ch: char) -> bool {
	matches!(
		get_general_category(ch),
		GeneralCategory::NonspacingMark | GeneralCategory::EnclosingMark | GeneralCategory::SpacingMark
	)
}

/// Marks terminals allocate a cell for (Unicode spacing marks, minus a few legacy exceptions).
fn is_terminal_spacing(ch: char) -> bool {
	let cp = ch as u32;
	let spacing = get_general_category(ch) == GeneralCategory::SpacingMark && !matches!(cp, 0x1734 | 0x302e | 0x302f);
	spacing
		|| matches!(
			cp,
			0x065f | 0x0f7f | 0x102b | 0x102c | 0x1031 | 0x1033..=0x1035 | 0x1038 | 0x103a..=0x103e
		)
}

fn is_regional_indicator(ch: char) -> bool {
	(0x1f1e6..=0x1f1ff).contains(&(ch as u32))
}

/// Terminal width of one grapheme cluster, matching `graphemeWidth`/`clusterWidth` in `utils.ts`.
fn grapheme_width(segment: &str) -> usize {
	if segment == "\t" {
		return 3;
	}
	let chars: Vec<char> = segment.chars().collect();
	// A cluster made only of spacing marks occupies one cell per mark.
	if !chars.is_empty() && chars.iter().all(|&ch| is_terminal_spacing(ch)) {
		return chars.len();
	}
	// Zero-width clusters: every codepoint is a control, mark, or default-ignorable.
	if !chars.is_empty()
		&& chars
			.iter()
			.all(|&ch| is_ignorable(ch) || is_mark_char(ch) || char_width(ch) == 0)
	{
		return 0;
	}

	if chars.len() == 1 {
		let ch = chars[0];
		let cp = ch as u32;
		if (0x20..=0x7e).contains(&cp) {
			return 1;
		}
		if is_regional_indicator(ch) {
			return 2;
		}
		return char_width(ch);
	}

	// Emoji sequences (ZWJ or emoji presentation selector) render in two cells.
	if chars.iter().any(|&ch| ch == '\u{200d}' || ch == '\u{fe0f}') {
		return 2;
	}
	if chars.len() == 2 && chars.iter().all(|&ch| is_regional_indicator(ch)) {
		return 2;
	}

	let base_index = chars
		.iter()
		.position(|&ch| !is_ignorable(ch) && !is_mark_char(ch))
		.unwrap_or(0);
	let base = chars[base_index];
	let mut width = if is_regional_indicator(base) {
		2
	} else {
		char_width(base)
	};
	let mut follows_mark = false;
	for &ch in &chars[base_index + 1..] {
		if is_terminal_spacing(ch) {
			width += 1;
			follows_mark = false;
		} else if is_mark_char(ch) {
			follows_mark = true;
		} else if !is_ignorable(ch) {
			let cp = ch as u32;
			if follows_mark || (0xff00..=0xffef).contains(&cp) {
				width += char_width(ch);
			} else if cp == 0x0e33 || cp == 0x0eb3 {
				width += 1;
			}
			follows_mark = false;
		}
	}
	width
}

fn graphemes_of(text: &str) -> Vec<&str> {
	text.graphemes(true).collect()
}

fn is_printable_ascii(s: &str) -> bool {
	s.bytes().all(|b| (0x20..=0x7e).contains(&b))
}

fn simple_visible_width(s: &str) -> Option<usize> {
	let mut width = 0usize;
	let mut iter = s.char_indices();
	while let Some((i, ch)) = iter.next() {
		let cp = ch as u32;
		if (0x20..=0x7e).contains(&cp) || (0x2500..=0x259f).contains(&cp) {
			width += 1;
		} else if ch == '\t' {
			width += 3;
		} else if ch == '\x1b' {
			let length = ansi_code_length(s, i);
			if length == 0 {
				return None;
			}
			// Skip the remainder of the escape sequence in bytes.
			let target = i + length;
			while let Some((j, _)) = iter.clone().next() {
				if j >= target {
					break;
				}
				iter.next();
			}
		} else {
			return None;
		}
	}
	Some(width)
}

/// Strip supported ANSI/OSC/APC escape sequences, preserving visible text.
fn strip_escape_sequences(s: &str) -> String {
	let bytes = s.as_bytes();
	let mut result = String::with_capacity(s.len());
	let mut i = 0usize;
	while i < bytes.len() {
		if bytes[i] == 0x1b {
			let length = ansi_code_length(s, i);
			if length > 0 {
				i += length;
				continue;
			}
		}
		let ch = s[i..].chars().next().unwrap();
		result.push(ch);
		i += ch.len_utf8();
	}
	result
}

/// Calculate the visible width of a string in terminal columns. Port of `visibleWidth`.
pub fn visible_width(s: &str) -> usize {
	if s.is_empty() {
		return 0;
	}
	if let Some(w) = simple_visible_width(s) {
		return w;
	}
	let clean = if s.contains('\t') {
		s.replace('\t', "   ")
	} else {
		s.to_string()
	};
	let clean = strip_escape_sequences(&clean);
	clean.graphemes(true).map(grapheme_width).sum()
}

/// Remove ANSI, OSC, and APC control sequences while preserving visible text.
pub fn strip_terminal_sequences(s: &str) -> String {
	if !s.contains('\x1b') {
		return s.to_string();
	}
	strip_escape_sequences(s)
}

/// Replace each run of C0 and C1 control characters (ESC, BEL, newlines, ...) with one space.
pub fn replace_control_characters(s: &str) -> String {
	let mut result = String::with_capacity(s.len());
	let mut in_run = false;
	for ch in s.chars() {
		let cp = ch as u32;
		let is_control = cp <= 0x1f || (0x7f..=0x9f).contains(&cp);
		if is_control {
			if !in_run {
				result.push(' ');
				in_run = true;
			}
		} else {
			result.push(ch);
			in_run = false;
		}
	}
	result
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct GraphemeCellRange {
	pub start: usize,
	pub end: usize,
}

/// Return the terminal-cell range occupied by the grapheme at a visible column.
pub fn get_grapheme_cell_range(line: &str, column: usize) -> Option<GraphemeCellRange> {
	let bytes = line.as_bytes();
	let mut current_col = 0usize;
	let mut i = 0usize;
	while i < bytes.len() {
		if let Some((_code, len)) = extract_ansi_code(line, i) {
			i += len;
			continue;
		}
		let mut text_end = i;
		while text_end < bytes.len() && extract_ansi_code(line, text_end).is_none() {
			text_end += 1;
		}
		let text = &line[i..text_end];
		if is_printable_ascii(text) {
			let len = text.len();
			if column >= current_col && column < current_col + len {
				return Some(GraphemeCellRange {
					start: column,
					end: column + 1,
				});
			}
			current_col += len;
			i = text_end;
			continue;
		}
		for segment in graphemes_of(text) {
			let width = grapheme_width(segment);
			if width > 0 && column >= current_col && column < current_col + width {
				return Some(GraphemeCellRange {
					start: current_col,
					end: current_col + width,
				});
			}
			current_col += width;
		}
		i = text_end;
	}
	None
}

/// Return the OSC 8 hyperlink covering a visible terminal column.
pub fn get_osc8_link_at_column(line: &str, column: usize) -> Option<String> {
	let bytes = line.as_bytes();
	let mut active_url: Option<String> = None;
	let mut current_col = 0usize;
	let mut i = 0usize;
	while i < bytes.len() {
		if let Some((code, len)) = extract_ansi_code(line, i) {
			if code.starts_with("\x1b]8;") {
				let terminator_len = if code.ends_with('\x07') { 1 } else { 2 };
				let body = &code[4..code.len() - terminator_len];
				if let Some(sep) = body.find(';') {
					let url = &body[sep + 1..];
					active_url = if url.is_empty() { None } else { Some(url.to_string()) };
				}
			}
			i += len;
			continue;
		}
		let mut text_end = i;
		while text_end < bytes.len() && extract_ansi_code(line, text_end).is_none() {
			text_end += 1;
		}
		for segment in graphemes_of(&line[i..text_end]) {
			let width = if segment == "\t" { 3 } else { grapheme_width(segment) };
			if column >= current_col && column < current_col + width {
				return active_url.clone();
			}
			current_col += width;
		}
		i = text_end;
	}
	None
}

/// Normalize Thai/Lao AM vowels and expand visible tabs without touching escape sequences.
pub fn normalize_terminal_output(s: &str) -> String {
	let mut normalized = String::with_capacity(s.len());
	for ch in s.chars() {
		match ch {
			'\u{0e33}' => normalized.push_str("\u{0e4d}\u{0e32}"),
			'\u{0eb3}' => normalized.push_str("\u{0ecd}\u{0eb2}"),
			_ => normalized.push(ch),
		}
	}
	if !normalized.contains('\t') {
		return normalized;
	}
	let mut result = String::with_capacity(normalized.len());
	let mut i = 0usize;
	let bytes = normalized.as_bytes();
	while i < bytes.len() {
		if let Some((code, len)) = extract_ansi_code(&normalized, i) {
			result.push_str(&code);
			i += len;
			continue;
		}
		let ch = normalized[i..].chars().next().unwrap();
		if ch == '\t' {
			result.push_str("   ");
		} else {
			result.push(ch);
		}
		i += ch.len_utf8();
	}
	result
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Osc8Terminator {
	Bel,
	St,
}

impl Osc8Terminator {
	fn as_str(self) -> &'static str {
		match self {
			Osc8Terminator::Bel => "\x07",
			Osc8Terminator::St => "\x1b\\",
		}
	}
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct ActiveHyperlink {
	params: String,
	url: String,
	terminator: Osc8Terminator,
}

fn parse_osc8_hyperlink(ansi_code: &str) -> Option<Option<ActiveHyperlink>> {
	if !ansi_code.starts_with("\x1b]8;") {
		return None;
	}
	let terminator = if ansi_code.ends_with('\x07') {
		Osc8Terminator::Bel
	} else {
		Osc8Terminator::St
	};
	let cut = if terminator == Osc8Terminator::Bel { 1 } else { 2 };
	let body = &ansi_code[4..ansi_code.len() - cut];
	let sep = body.find(';')?;
	let params = body[..sep].to_string();
	let url = body[sep + 1..].to_string();
	if url.is_empty() {
		return Some(None);
	}
	Some(Some(ActiveHyperlink {
		params,
		url,
		terminator,
	}))
}

fn format_osc8_hyperlink(hyperlink: &ActiveHyperlink) -> String {
	format!(
		"\x1b]8;{};{}{}",
		hyperlink.params,
		hyperlink.url,
		hyperlink.terminator.as_str()
	)
}

fn format_osc8_close(terminator: Osc8Terminator) -> String {
	format!("\x1b]8;;{}", terminator.as_str())
}

fn get_active_osc8_close(prefix: &str) -> String {
	if !prefix.contains("\x1b]8;") {
		return String::new();
	}
	let mut active: Option<ActiveHyperlink> = None;
	let mut i = 0usize;
	let bytes = prefix.as_bytes();
	while i < bytes.len() {
		if let Some((code, len)) = extract_ansi_code(prefix, i) {
			if let Some(parsed) = parse_osc8_hyperlink(&code) {
				active = parsed;
			}
			i += len;
		} else {
			i += prefix[i..].chars().next().unwrap().len_utf8();
		}
	}
	active.map(|h| format_osc8_close(h.terminator)).unwrap_or_default()
}

/// Track active ANSI SGR codes to preserve styling across line breaks. Port of `AnsiCodeTracker`.
#[derive(Debug, Default, Clone)]
pub(crate) struct AnsiCodeTracker {
	bold: bool,
	dim: bool,
	italic: bool,
	underline: bool,
	blink: bool,
	inverse: bool,
	hidden: bool,
	strikethrough: bool,
	fg_color: Option<String>,
	bg_color: Option<String>,
	active_hyperlink: Option<ActiveHyperlink>,
}

impl AnsiCodeTracker {
	pub fn new() -> Self {
		Self::default()
	}

	pub fn process(&mut self, ansi_code: &str) {
		if let Some(parsed) = parse_osc8_hyperlink(ansi_code) {
			self.active_hyperlink = parsed;
			return;
		}
		if !ansi_code.ends_with('m') {
			return;
		}
		let body = &ansi_code[2..ansi_code.len() - 1];
		if !body.chars().all(|c| c.is_ascii_digit() || c == ';') {
			return;
		}
		let params: Vec<&str> = body.split(';').collect();
		if body.is_empty() || body == "0" {
			self.reset();
			return;
		}
		let mut i = 0usize;
		while i < params.len() {
			let code = params[i].parse::<i32>().ok();
			if let Some(code) = code {
				if code == 38 || code == 48 {
					if params.get(i + 1) == Some(&"5") && params.get(i + 2).is_some() {
						let color_code = format!("{};{};{}", params[i], params[i + 1], params[i + 2]);
						if code == 38 {
							self.fg_color = Some(color_code);
						} else {
							self.bg_color = Some(color_code);
						}
						i += 3;
						continue;
					} else if params.get(i + 1) == Some(&"2") && params.get(i + 4).is_some() {
						let color_code = format!(
							"{};{};{};{};{}",
							params[i],
							params[i + 1],
							params[i + 2],
							params[i + 3],
							params[i + 4]
						);
						if code == 38 {
							self.fg_color = Some(color_code);
						} else {
							self.bg_color = Some(color_code);
						}
						i += 5;
						continue;
					}
				}
				match code {
					0 => self.reset(),
					1 => self.bold = true,
					2 => self.dim = true,
					3 => self.italic = true,
					4 => self.underline = true,
					5 => self.blink = true,
					7 => self.inverse = true,
					8 => self.hidden = true,
					9 => self.strikethrough = true,
					21 => self.bold = false,
					22 => {
						self.bold = false;
						self.dim = false;
					}
					23 => self.italic = false,
					24 => self.underline = false,
					25 => self.blink = false,
					27 => self.inverse = false,
					28 => self.hidden = false,
					29 => self.strikethrough = false,
					39 => self.fg_color = None,
					49 => self.bg_color = None,
					_ => {
						if (30..=37).contains(&code) || (90..=97).contains(&code) {
							self.fg_color = Some(code.to_string());
						} else if (40..=47).contains(&code) || (100..=107).contains(&code) {
							self.bg_color = Some(code.to_string());
						}
					}
				}
			}
			i += 1;
		}
	}

	fn reset(&mut self) {
		self.bold = false;
		self.dim = false;
		self.italic = false;
		self.underline = false;
		self.blink = false;
		self.inverse = false;
		self.hidden = false;
		self.strikethrough = false;
		self.fg_color = None;
		self.bg_color = None;
	}

	pub fn clear(&mut self) {
		self.reset();
		self.active_hyperlink = None;
	}

	pub fn get_active_codes(&self) -> String {
		let mut codes: Vec<&str> = Vec::new();
		if self.bold {
			codes.push("1");
		}
		if self.dim {
			codes.push("2");
		}
		if self.italic {
			codes.push("3");
		}
		if self.underline {
			codes.push("4");
		}
		if self.blink {
			codes.push("5");
		}
		if self.inverse {
			codes.push("7");
		}
		if self.hidden {
			codes.push("8");
		}
		if self.strikethrough {
			codes.push("9");
		}
		if let Some(fg) = &self.fg_color {
			codes.push(fg);
		}
		if let Some(bg) = &self.bg_color {
			codes.push(bg);
		}
		let mut result = if codes.is_empty() {
			String::new()
		} else {
			format!("\x1b[{}m", codes.join(";"))
		};
		if let Some(hyperlink) = &self.active_hyperlink {
			result.push_str(&format_osc8_hyperlink(hyperlink));
		}
		result
	}

	pub fn get_active_background_code(&self) -> String {
		match &self.bg_color {
			Some(bg) => format!("\x1b[{}m", bg),
			None => String::new(),
		}
	}

	pub fn get_line_end_reset(&self) -> String {
		let mut result = String::new();
		if self.underline {
			result.push_str("\x1b[24m");
		}
		if self.strikethrough {
			result.push_str("\x1b[29m");
		}
		if let Some(hyperlink) = &self.active_hyperlink {
			result.push_str(&format_osc8_close(hyperlink.terminator));
		}
		result
	}
}

fn update_tracker_from_text(text: &str, tracker: &mut AnsiCodeTracker) {
	let bytes = text.as_bytes();
	let mut i = 0usize;
	while i < bytes.len() {
		if let Some((code, len)) = extract_ansi_code(text, i) {
			tracker.process(&code);
			i += len;
		} else {
			i += text[i..].chars().next().unwrap().len_utf8();
		}
	}
}

/// Return only the background color active at the end of an ANSI-styled string.
pub fn get_active_background_ansi(text: &str) -> String {
	let mut tracker = AnsiCodeTracker::new();
	update_tracker_from_text(text, &mut tracker);
	tracker.get_active_background_code()
}

/// Whether a token's visible text is only whitespace (skipping escape sequences).
fn is_whitespace_token(token: &str) -> bool {
	let bytes = token.as_bytes();
	let mut i = 0usize;
	while i < bytes.len() {
		let code = bytes[i];
		if code == 0x1b {
			let length = ansi_code_length(token, i);
			if length == 0 {
				return false;
			}
			i += length;
		} else if code == 0x20 || (0x09..=0x0d).contains(&code) {
			i += 1;
		} else if code < 0x80 {
			return false;
		} else {
			let ch = token[i..].chars().next().unwrap();
			if !ch.is_whitespace() {
				return false;
			}
			i += ch.len_utf8();
		}
	}
	true
}

fn extract_ansi_codes(s: &str) -> String {
	let bytes = s.as_bytes();
	let mut result = String::new();
	let mut i = 0usize;
	while i < bytes.len() {
		if let Some((code, len)) = extract_ansi_code(s, i) {
			result.push_str(&code);
			i += len;
		} else {
			i += s[i..].chars().next().unwrap().len_utf8();
		}
	}
	result
}

fn split_into_tokens_with_ansi(text: &str) -> Vec<String> {
	let mut tokens: Vec<String> = Vec::new();
	let mut current = String::new();
	let mut pending_ansi = String::new();
	let mut current_kind: Option<bool> = None; // Some(true) = space, Some(false) = word
	let mut i = 0usize;
	let bytes = text.as_bytes();

	while i < bytes.len() {
		if let Some((code, len)) = extract_ansi_code(text, i) {
			pending_ansi.push_str(&code);
			i += len;
			continue;
		}

		let mut end = i;
		while end < bytes.len() && extract_ansi_code(text, end).is_none() {
			end += 1;
		}
		let chunk = &text[i..end];
		let ascii = is_printable_ascii(chunk);
		for segment in graphemes_of(chunk) {
			let segment_is_space = segment == " ";
			if !ascii && !segment_is_space && cjk_break_matches(segment) {
				if !current.is_empty() {
					tokens.push(std::mem::take(&mut current));
					current_kind = None;
				}
				let token = format!("{}{}", pending_ansi, segment);
				pending_ansi.clear();
				tokens.push(token);
				continue;
			}
			let segment_kind = segment_is_space;
			if !current.is_empty() && current_kind != Some(segment_kind) {
				tokens.push(std::mem::take(&mut current));
			}
			if !pending_ansi.is_empty() {
				current.push_str(&pending_ansi);
				pending_ansi.clear();
			}
			current_kind = Some(segment_kind);
			current.push_str(segment);
		}
		i = end;
	}

	if !pending_ansi.is_empty() {
		if !current.is_empty() {
			current.push_str(&pending_ansi);
		} else if let Some(last) = tokens.last_mut() {
			last.push_str(&pending_ansi);
		} else {
			current = pending_ansi;
		}
	}
	if !current.is_empty() {
		tokens.push(current);
	}
	tokens
}

/// Flatten cached lines. In Rust strings are flat already; this is a no-op kept for API parity.
pub fn flatten_lines(_lines: &[String]) {}

/// Wrap text with ANSI codes preserved (word wrapping only, no padding).
pub fn wrap_text_with_ansi(text: &str, width: usize) -> Vec<String> {
	if text.is_empty() {
		return vec![String::new()];
	}
	let normalized = {
		let mut out = String::with_capacity(text.len());
		let chars: Vec<char> = text.chars().collect();
		let mut idx = 0;
		while idx < chars.len() {
			let c = chars[idx];
			if c == '\r' {
				out.push('\n');
				if chars.get(idx + 1) == Some(&'\n') {
					idx += 1;
				}
			} else {
				out.push(c);
			}
			idx += 1;
		}
		out
	};
	let input_lines: Vec<&str> = normalized.split('\n').collect();
	let mut result: Vec<String> = Vec::new();
	let mut tracker = AnsiCodeTracker::new();
	let mut first = true;
	for input_line in input_lines {
		let prefix = if first {
			String::new()
		} else {
			tracker.get_active_codes()
		};
		first = false;
		let wrapped = wrap_single_line(&format!("{}{}", prefix, input_line), width);
		result.extend(wrapped);
		update_tracker_from_text(input_line, &mut tracker);
	}
	if result.is_empty() { vec![String::new()] } else { result }
}

fn wrap_single_line(line: &str, width: usize) -> Vec<String> {
	if line.is_empty() {
		return vec![String::new()];
	}
	if visible_width(line) <= width {
		return vec![line.to_string()];
	}
	let mut wrapped: Vec<String> = Vec::new();
	let mut tracker = AnsiCodeTracker::new();
	let tokens = split_into_tokens_with_ansi(line);
	let mut current_line = String::new();
	let mut current_visible_length = 0usize;

	for token in &tokens {
		let token_visible_length = visible_width(token);
		let is_whitespace = is_whitespace_token(token);

		if token_visible_length > width && !is_whitespace {
			if !current_line.is_empty() {
				let mut trimmed = current_line.trim_end().to_string();
				let line_end_reset = tracker.get_line_end_reset();
				if !line_end_reset.is_empty() {
					trimmed.push_str(&line_end_reset);
				}
				wrapped.push(trimmed);
				current_line.clear();
				current_visible_length = 0;
			}
			let broken = break_long_word(token, width, &mut tracker);
			let last_index = broken.len() - 1;
			for (i, part) in broken.into_iter().enumerate() {
				if i < last_index {
					wrapped.push(part);
				} else {
					current_visible_length = visible_width(&part);
					current_line = part;
				}
			}
			continue;
		}

		let total_needed = current_visible_length + token_visible_length;
		if total_needed > width && current_visible_length > 0 {
			let mut line_to_wrap = current_line.trim_end().to_string();
			if is_whitespace {
				line_to_wrap.push_str(&extract_ansi_codes(token));
				update_tracker_from_text(token, &mut tracker);
			}
			let line_end_reset = tracker.get_line_end_reset();
			if !line_end_reset.is_empty() {
				line_to_wrap.push_str(&line_end_reset);
			}
			wrapped.push(line_to_wrap);
			if is_whitespace {
				current_line = tracker.get_active_codes();
				current_visible_length = 0;
				continue;
			}
			current_line = format!("{}{}", tracker.get_active_codes(), token);
			current_visible_length = token_visible_length;
		} else if is_whitespace && total_needed > width && token.contains('\x1b') {
			current_line.push_str(&extract_ansi_codes(token));
		} else {
			current_line.push_str(token);
			current_visible_length += token_visible_length;
		}

		update_tracker_from_text(token, &mut tracker);
	}

	if !current_line.is_empty() {
		wrapped.push(current_line);
	}
	if wrapped.is_empty() {
		vec![String::new()]
	} else {
		wrapped.into_iter().map(|line| line.trim_end().to_string()).collect()
	}
}

/// Whether a character is whitespace.
pub fn is_whitespace_char(ch: char) -> bool {
	ch.is_whitespace()
}

const PUNCTUATION_CHARS: &str = "(){}[]<>.,;:'\"!?+-=*/\\|&%^$#@~`";

/// Whether a character is punctuation (matches `PUNCTUATION_REGEX`).
pub fn is_punctuation_char(ch: char) -> bool {
	PUNCTUATION_CHARS.contains(ch)
}

fn break_long_word(word: &str, width: usize, tracker: &mut AnsiCodeTracker) -> Vec<String> {
	let mut lines: Vec<String> = Vec::new();
	let mut current_line = tracker.get_active_codes();
	let mut current_width = 0usize;
	let bytes = word.as_bytes();
	let mut i = 0usize;
	enum Seg {
		Ansi(String),
		Grapheme(String),
	}
	let mut segments: Vec<Seg> = Vec::new();
	while i < bytes.len() {
		if let Some((code, len)) = extract_ansi_code(word, i) {
			segments.push(Seg::Ansi(code));
			i += len;
		} else {
			let mut end = i;
			while end < bytes.len() && extract_ansi_code(word, end).is_none() {
				end += 1;
			}
			for segment in graphemes_of(&word[i..end]) {
				segments.push(Seg::Grapheme(segment.to_string()));
			}
			i = end;
		}
	}

	for seg in segments {
		match seg {
			Seg::Ansi(code) => {
				current_line.push_str(&code);
				tracker.process(&code);
			}
			Seg::Grapheme(grapheme) => {
				if grapheme.is_empty() {
					continue;
				}
				let grapheme_width = visible_width(&grapheme);
				if current_width + grapheme_width > width {
					let line_end_reset = tracker.get_line_end_reset();
					if !line_end_reset.is_empty() {
						current_line.push_str(&line_end_reset);
					}
					lines.push(std::mem::replace(&mut current_line, tracker.get_active_codes()));
					current_width = 0;
				}
				current_line.push_str(&grapheme);
				current_width += grapheme_width;
			}
		}
	}
	if !current_line.is_empty() {
		lines.push(current_line);
	}
	if lines.is_empty() { vec![String::new()] } else { lines }
}

/// Apply a background color function to a line, padding it to full width first.
pub fn apply_background_to_line(line: &str, width: usize, bg_fn: impl Fn(&str) -> String) -> String {
	let visible_len = visible_width(line);
	let padding_needed = width.saturating_sub(visible_len);
	let with_padding = format!("{}{}", line, " ".repeat(padding_needed));
	bg_fn(&with_padding)
}

fn truncate_fragment_to_width(text: &str, max_width: usize) -> (String, usize) {
	if max_width == 0 || text.is_empty() {
		return (String::new(), 0);
	}
	if is_printable_ascii(text) {
		let clipped: String = text.chars().take(max_width).collect();
		let width = clipped.len();
		return (clipped, width);
	}
	let has_ansi = text.contains('\x1b');
	let has_tabs = text.contains('\t');
	if !has_ansi && !has_tabs {
		let mut result = String::new();
		let mut width = 0usize;
		for segment in graphemes_of(text) {
			let w = grapheme_width(segment);
			if width + w > max_width {
				break;
			}
			result.push_str(segment);
			width += w;
		}
		return (result, width);
	}
	let bytes = text.as_bytes();
	let mut result = String::new();
	let mut width = 0usize;
	let mut i = 0usize;
	let mut pending_ansi = String::new();
	while i < bytes.len() {
		if let Some((code, len)) = extract_ansi_code(text, i) {
			pending_ansi.push_str(&code);
			i += len;
			continue;
		}
		let ch = text[i..].chars().next().unwrap();
		if ch == '\t' {
			if width + 3 > max_width {
				break;
			}
			if !pending_ansi.is_empty() {
				result.push_str(&pending_ansi);
				pending_ansi.clear();
			}
			result.push('\t');
			width += 3;
			i += 1;
			continue;
		}
		let mut end = i;
		while end < bytes.len() {
			if text[end..].chars().next().map(|c| c == '\t').unwrap_or(false) {
				break;
			}
			if extract_ansi_code(text, end).is_some() {
				break;
			}
			end += text[end..].chars().next().unwrap().len_utf8();
		}
		for segment in graphemes_of(&text[i..end]) {
			let w = grapheme_width(segment);
			if width + w > max_width {
				return (result, width);
			}
			if !pending_ansi.is_empty() {
				result.push_str(&pending_ansi);
				pending_ansi.clear();
			}
			result.push_str(segment);
			width += w;
		}
		i = end;
	}
	(result, width)
}

fn finalize_truncated_result(
	prefix: &str,
	prefix_width: usize,
	ellipsis: &str,
	ellipsis_width: usize,
	max_width: usize,
	pad: bool,
) -> String {
	let hyperlink_close = get_active_osc8_close(prefix);
	let visible_width = prefix_width + ellipsis_width;
	let mut result = if !ellipsis.is_empty() {
		format!("{}{}{}{}{}", prefix, hyperlink_close, RESET, ellipsis, RESET)
	} else {
		format!("{}{}{}", prefix, hyperlink_close, RESET)
	};
	if pad {
		let pad_width = max_width.saturating_sub(visible_width);
		result.push_str(&" ".repeat(pad_width));
	}
	result
}

/// Truncate text to fit within `max_width`, adding ellipsis when needed. Port of `truncateToWidth`.
#[allow(clippy::needless_late_init)]
pub fn truncate_to_width(text: &str, max_width: usize, ellipsis: &str, pad: bool) -> String {
	if max_width == 0 {
		return String::new();
	}
	if text.is_empty() {
		return if pad { " ".repeat(max_width) } else { String::new() };
	}
	let ellipsis_width = visible_width(ellipsis);
	if ellipsis_width >= max_width {
		let text_width = visible_width(text);
		if text_width <= max_width {
			return if pad {
				format!("{}{}", text, " ".repeat(max_width - text_width))
			} else {
				text.to_string()
			};
		}
		let (clipped_ellipsis, clipped_width) = truncate_fragment_to_width(ellipsis, max_width);
		if clipped_width == 0 {
			return if pad { " ".repeat(max_width) } else { String::new() };
		}
		return finalize_truncated_result("", 0, &clipped_ellipsis, clipped_width, max_width, pad);
	}
	if is_printable_ascii(text) {
		if text.len() <= max_width {
			return if pad {
				format!("{}{}", text, " ".repeat(max_width - text.len()))
			} else {
				text.to_string()
			};
		}
		let target_width = max_width - ellipsis_width;
		let prefix: String = text.chars().take(target_width).collect();
		return finalize_truncated_result(&prefix, target_width, ellipsis, ellipsis_width, max_width, pad);
	}

	let target_width = max_width - ellipsis_width;
	let mut result = String::new();
	let mut pending_ansi = String::new();
	let mut visible_so_far = 0usize;
	let mut kept_width = 0usize;
	let mut keep_contiguous_prefix = true;
	let mut overflowed = false;
	let has_ansi = text.contains('\x1b');
	let has_tabs = text.contains('\t');
	let exhausted_input;

	if !has_ansi && !has_tabs {
		for segment in graphemes_of(text) {
			let width = grapheme_width(segment);
			if keep_contiguous_prefix && kept_width + width <= target_width {
				result.push_str(segment);
				kept_width += width;
			} else {
				keep_contiguous_prefix = false;
			}
			visible_so_far += width;
			if visible_so_far > max_width {
				overflowed = true;
				break;
			}
		}
		exhausted_input = !overflowed;
	} else {
		let bytes = text.as_bytes();
		let mut i = 0usize;
		while i < bytes.len() {
			if let Some((code, len)) = extract_ansi_code(text, i) {
				pending_ansi.push_str(&code);
				i += len;
				continue;
			}
			let ch = text[i..].chars().next().unwrap();
			if ch == '\t' {
				if keep_contiguous_prefix && kept_width + 3 <= target_width {
					if !pending_ansi.is_empty() {
						result.push_str(&pending_ansi);
						pending_ansi.clear();
					}
					result.push('\t');
					kept_width += 3;
				} else {
					keep_contiguous_prefix = false;
					pending_ansi.clear();
				}
				visible_so_far += 3;
				if visible_so_far > max_width {
					overflowed = true;
					break;
				}
				i += 1;
				continue;
			}
			let mut end = i;
			while end < bytes.len() {
				if text[end..].chars().next().map(|c| c == '\t').unwrap_or(false) {
					break;
				}
				if extract_ansi_code(text, end).is_some() {
					break;
				}
				end += text[end..].chars().next().unwrap().len_utf8();
			}
			for segment in graphemes_of(&text[i..end]) {
				let width = grapheme_width(segment);
				if keep_contiguous_prefix && kept_width + width <= target_width {
					if !pending_ansi.is_empty() {
						result.push_str(&pending_ansi);
						pending_ansi.clear();
					}
					result.push_str(segment);
					kept_width += width;
				} else {
					keep_contiguous_prefix = false;
					pending_ansi.clear();
				}
				visible_so_far += width;
				if visible_so_far > max_width {
					overflowed = true;
					break;
				}
			}
			if overflowed {
				break;
			}
			i = end;
		}
		exhausted_input = i >= bytes.len();
	}

	if !overflowed && exhausted_input {
		if pad {
			let pad_width = max_width.saturating_sub(visible_so_far);
			return format!("{}{}", text, " ".repeat(pad_width));
		}
		return text.to_string();
	}
	finalize_truncated_result(&result, kept_width, ellipsis, ellipsis_width, max_width, pad)
}

/// Extract a range of visible columns from a line.
pub fn slice_by_column(line: &str, start_col: usize, length: usize, strict: bool) -> String {
	slice_with_width(line, start_col, length, strict).text
}

#[derive(Debug, Clone)]
pub struct SliceResult {
	pub text: String,
	pub width: usize,
}

/// Like `slice_by_column` but also returns the visible width of the result.
pub fn slice_with_width(line: &str, start_col: usize, length: usize, strict: bool) -> SliceResult {
	if length == 0 {
		return SliceResult {
			text: String::new(),
			width: 0,
		};
	}
	let end_col = start_col + length;
	let bytes = line.as_bytes();
	let mut result = String::new();
	let mut result_width = 0usize;
	let mut current_col = 0usize;
	let mut i = 0usize;
	let mut pending_ansi = String::new();

	while i < bytes.len() {
		if let Some((code, len)) = extract_ansi_code(line, i) {
			if current_col >= start_col && current_col < end_col {
				result.push_str(&pending_ansi);
				result.push_str(&code);
				pending_ansi.clear();
			} else if current_col < start_col && !code.starts_with("\x1b_") {
				pending_ansi.push_str(&code);
			}
			i += len;
			continue;
		}
		let mut text_end = i;
		while text_end < bytes.len() && extract_ansi_code(line, text_end).is_none() {
			text_end += 1;
		}
		let text = &line[i..text_end];
		if is_printable_ascii(text) {
			let from = start_col.saturating_sub(current_col);
			let to = std::cmp::min(text.len(), end_col.saturating_sub(current_col));
			if to > from {
				result.push_str(&pending_ansi);
				result.push_str(&text[from..to]);
				pending_ansi.clear();
				result_width += to - from;
			}
			current_col += text.len();
			i = text_end;
			if current_col >= end_col {
				break;
			}
			continue;
		}
		for segment in graphemes_of(text) {
			let w = grapheme_width(segment);
			let in_range = current_col >= start_col && current_col < end_col;
			let fits = !strict || current_col + w <= end_col;
			if in_range && fits {
				if !pending_ansi.is_empty() {
					result.push_str(&pending_ansi);
					pending_ansi.clear();
				}
				result.push_str(segment);
				result_width += w;
			}
			current_col += w;
			if current_col >= end_col {
				break;
			}
		}
		i = text_end;
		if current_col >= end_col {
			break;
		}
	}
	SliceResult {
		text: result,
		width: result_width,
	}
}

#[derive(Debug, Clone)]
pub struct Segments {
	pub before: String,
	pub before_width: usize,
	pub after: String,
	pub after_width: usize,
}

/// Extract "before" and "after" segments from a line for overlay compositing.
pub fn extract_segments(
	line: &str,
	before_end: usize,
	after_start: usize,
	after_len: usize,
	strict_after: bool,
) -> Segments {
	let mut before = String::new();
	let mut before_width = 0usize;
	let mut after = String::new();
	let mut after_width = 0usize;
	let mut current_col = 0usize;
	let mut i = 0usize;
	let mut pending_ansi_before = String::new();
	let mut after_started = false;
	let after_end = after_start + after_len;
	let mut style_tracker = AnsiCodeTracker::new();
	style_tracker.clear();
	let bytes = line.as_bytes();

	while i < bytes.len() {
		if let Some((code, len)) = extract_ansi_code(line, i) {
			style_tracker.process(&code);
			if current_col < before_end {
				pending_ansi_before.push_str(&code);
			} else if current_col >= after_start
				&& current_col < after_end
				&& (after_started || code.starts_with("\x1b_"))
			{
				after.push_str(&code);
			}
			i += len;
			continue;
		}
		let mut text_end = i;
		while text_end < bytes.len() && extract_ansi_code(line, text_end).is_none() {
			text_end += 1;
		}
		for segment in graphemes_of(&line[i..text_end]) {
			let w = grapheme_width(segment);
			if current_col < before_end && current_col + w <= before_end {
				if !pending_ansi_before.is_empty() {
					before.push_str(&pending_ansi_before);
					pending_ansi_before.clear();
				}
				before.push_str(segment);
				before_width += w;
			} else if current_col >= after_start && current_col < after_end {
				let fits = !strict_after || current_col + w <= after_end;
				if fits {
					if !after_started {
						after.push_str(&style_tracker.get_active_codes());
						after_started = true;
					}
					after.push_str(segment);
					after_width += w;
				}
			}
			current_col += w;
			if if after_len == 0 {
				current_col >= before_end
			} else {
				current_col >= after_end
			} {
				break;
			}
		}
		i = text_end;
		if if after_len == 0 {
			current_col >= before_end
		} else {
			current_col >= after_end
		} {
			break;
		}
	}

	Segments {
		before,
		before_width,
		after,
		after_width,
	}
}

// --- CJK classification (ports cjkBreakRegex and cjkPunctuationRegex) ---

fn is_cjk_break_char(ch: char) -> bool {
	let cp = ch as u32;
	matches!(
		cp,
		0x2e80..=0x2eff      // CJK radicals / Kangxi
		| 0x3000..=0x303f    // CJK symbols and punctuation (incl. ideographic full stop)
		| 0x3040..=0x309f    // Hiragana
		| 0x30a0..=0x30ff    // Katakana
		| 0x3100..=0x312f    // Bopomofo
		| 0x3130..=0x318f    // Hangul compatibility jamo
		| 0x31f0..=0x31ff    // Katakana phonetic extensions
		| 0x3400..=0x4dbf    // CJK Ext A
		| 0x4e00..=0x9fff    // CJK Unified
		| 0xa960..=0xa97f    // Hangul jamo extended-A
		| 0xac00..=0xd7af    // Hangul syllables
		| 0xd7b0..=0xd7ff    // Hangul jamo extended-B
		| 0xf900..=0xfaff    // CJK compatibility ideographs
		| 0x1100..=0x11ff    // Hangul jamo
		| 0x20000..=0x2fa1f  // CJK Ext B-I, compatibility supplement
	)
}

fn cjk_break_matches(s: &str) -> bool {
	s.chars().any(is_cjk_break_char)
}

/// Port of `cjkPunctuationRegex`: CJK punctuation or the explicit fullwidth set.
fn is_cjk_punctuation_char(ch: char) -> bool {
	const EXPLICIT: &str = "，．：；！？（）［］｛｝“”‘’…—";
	if EXPLICIT.contains(ch) {
		return true;
	}
	is_cjk_break_char(ch) && is_punctuation_like(ch)
}

fn is_punctuation_like(ch: char) -> bool {
	matches!(ch as u32,
		0x3001..=0x3003 | 0x3008..=0x3011 | 0x3014..=0x301f | 0xfe10..=0xfe19
		| 0xfe30..=0xfe52 | 0xfe54..=0xfe61 | 0xfe63 | 0xfe68 | 0xfe6a | 0xfe6b
		| 0xff01..=0xff03 | 0xff05..=0xff0a | 0xff0c..=0xff0f | 0xff1a..=0xff1b
		| 0xff1f..=0xff20 | 0xff3b..=0xff3d | 0xff5b | 0xff5d)
}

/// Whether a character is CJK punctuation (used by autocomplete tokenization).
pub fn is_cjk_punctuation(ch: char) -> bool {
	is_cjk_punctuation_char(ch)
}

#[cfg(test)]
mod tests {
	use super::*;

	#[test]
	fn visible_width_styled_ascii() {
		assert_eq!(visible_width("\x1b[38;5;4mhello\x1b[39m world"), 11);
		assert_eq!(visible_width("\x1b]8;;https://example.com\x07link\x1b]8;;\x07"), 4);
		assert_eq!(visible_width("\x1b]133;A\x1b\\prompt"), 6);
		assert_eq!(visible_width("\x1b_pi:c\x07cursor"), 6);
	}

	#[test]
	fn visible_width_tabs() {
		assert_eq!(visible_width("\x1b[1ma\tb\x1b[22m"), 5);
	}

	#[test]
	fn visible_width_non_ascii() {
		assert_eq!(visible_width("\x1b[31m日本\x1b[39m ok"), 7);
		assert_eq!(visible_width("\x1b[31m─→\x1b[39m"), 2);
	}

	#[test]
	fn visible_width_unterminated_escape() {
		assert_eq!(visible_width("\x1b[31"), 3);
		assert_eq!(visible_width("a\x1b"), 1);
	}

	#[test]
	fn visible_width_box_drawing() {
		let mut blocks = String::new();
		for code in 0x2500u32..=0x259f {
			blocks.push(char::from_u32(code).unwrap());
		}
		assert_eq!(visible_width(&blocks), 160);
		assert_eq!(visible_width("╭─╮\t█░"), 8);
		assert_eq!(visible_width("\x1b]8;;https://example.com\x07│link│\x1b]8;;\x07"), 6);
	}

	#[test]
	fn visible_width_complex_graphemes() {
		assert_eq!(visible_width("│\u{0301}│"), 2);
		assert_eq!(visible_width("─\u{093e}"), 2);
		assert_eq!(visible_width("│日本│"), 6);
		assert_eq!(visible_width("│👩‍💻│"), 4);
		assert_eq!(visible_width("│❤️│"), 4);
		assert_eq!(visible_width("café e\u{0301} →"), 8);
	}

	#[test]
	fn wrap_preserves_ansi() {
		let wrapped = wrap_text_with_ansi("hello world", 5);
		assert_eq!(wrapped, vec!["hello".to_string(), "world".to_string()]);
	}

	#[test]
	fn truncate_basic() {
		assert_eq!(
			truncate_to_width("Hello World", 8, "...", false),
			"Hello\x1b[0m...\x1b[0m"
		);
		assert_eq!(truncate_to_width("Hello World", 8, "", false), "Hello Wo\x1b[0m");
	}

	#[test]
	fn slice_basic() {
		assert_eq!(slice_by_column("hello world", 6, 5, false), "world");
	}

	#[test]
	fn osc8_link_at_column() {
		let line = "\x1b]8;;https://example.com\x07link\x1b]8;;\x07 tail";
		assert_eq!(
			get_osc8_link_at_column(line, 0),
			Some("https://example.com".to_string())
		);
		assert_eq!(
			get_osc8_link_at_column(line, 3),
			Some("https://example.com".to_string())
		);
		assert_eq!(get_osc8_link_at_column(line, 5), None);
	}

	#[test]
	fn background_ansi() {
		assert_eq!(get_active_background_ansi("\x1b[41mhi"), "\x1b[41m");
		assert_eq!(get_active_background_ansi("plain"), "");
	}

	#[test]
	fn wraps_styled_words_at_boundary() {
		assert_eq!(
			wrap_text_with_ansi("aaaa \x1b[1mbold\x1b[22m next word", 9),
			vec!["aaaa \x1b[1mbold\x1b[22m", "next word"]
		);
		assert_eq!(
			wrap_text_with_ansi("aaaa \x1b[31mred\x1b[39m  next", 8),
			vec!["aaaa \x1b[31mred\x1b[39m", "next"]
		);
	}

	#[test]
	fn wraps_strikethrough_resets() {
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
	fn wrap_never_exceeds_width_for_wide_whitespace() {
		let texts = [
			format!("\x1b[41m{}\x1b[0m", " ".repeat(20)),
			format!("ab\x1b[41m{}\x1b[49mcd", " ".repeat(20)),
			format!("\x1b[33m{}x\x1b[39m", " ".repeat(20)),
		];
		for text in texts {
			for line in wrap_text_with_ansi(&text, 10) {
				assert!(visible_width(&line) <= 10, "{:?}", line);
			}
		}
	}

	#[test]
	fn truncate_wide_ellipsis() {
		assert_eq!(truncate_to_width("abcdef", 1, "🙂", false), "");
		assert_eq!(truncate_to_width("abcdef", 2, "🙂", false), "\x1b[0m🙂\x1b[0m");
		assert_eq!(truncate_to_width("a", 2, "🙂", false), "a");
		assert_eq!(truncate_to_width("界", 2, "🙂", false), "界");
		assert_eq!(visible_width(&truncate_to_width("🙂界🙂界🙂界", 8, "…", true)), 8);
	}

	#[test]
	fn truncate_keeps_contiguous_prefix() {
		assert_eq!(
			truncate_to_width("🙂\t界 \x1b_abc\x07", 7, "…", true),
			"🙂\t\x1b[0m…\x1b[0m "
		);
	}

	#[test]
	fn truncate_closes_osc8_link() {
		let open = "\x1b]8;;https://example.com\x07";
		let close = "\x1b]8;;\x07";
		let text = format!("{}some-longer-label-here{}", open, close);
		assert_eq!(
			truncate_to_width(&text, 15, "...", false),
			format!("{}some-longer-{}", open, close) + "\x1b[0m...\x1b[0m"
		);
	}

	#[test]
	fn truncate_trailing_reset_without_ellipsis() {
		let text = format!("\x1b[31m{}", "hello".repeat(100));
		let truncated = truncate_to_width(&text, 10, "", false);
		assert!(visible_width(&truncated) <= 10);
		assert!(truncated.ends_with("\x1b[0m"));
	}

	#[test]
	fn visible_width_indic_clusters() {
		assert_eq!(visible_width("र्क"), 2);
		assert_eq!(visible_width("नेटवर्क"), 5);
		assert_eq!(visible_width("सर्वाधिकार सुरक्षित। ऑर्डर पर क्लिक करें"), 33);
		assert_eq!(visible_width("র্ক"), 2);
		assert_eq!(visible_width("ર્ક"), 2);
		assert_eq!(visible_width("ର୍କ"), 2);
		assert_eq!(visible_width("ర్క"), 2);
	}

	#[test]
	fn slices_graphemes_by_cell() {
		let line = "│ a → 中文 ✓ │";
		let s = slice_with_width(line, 0, 6, true);
		assert_eq!((s.text.as_str(), s.width), ("│ a → ", 6));
		let s = slice_with_width(line, 6, 4, true);
		assert_eq!((s.text.as_str(), s.width), ("中文", 4));
		let s = slice_with_width(line, 7, 3, true);
		assert_eq!((s.text.as_str(), s.width), ("文", 2));
		assert_eq!(
			get_grapheme_cell_range(line, 7),
			Some(GraphemeCellRange { start: 6, end: 8 })
		);
	}

	#[test]
	fn slices_keep_joined_clusters() {
		let family = "x👨\u{200d}❤y";
		assert_eq!(slice_with_width(family, 1, 2, true).text, "👨\u{200d}❤");
		let accented = "→e\u{0301}→";
		let s = slice_with_width(accented, 1, 1, true);
		assert_eq!((s.text.as_str(), s.width), ("e\u{0301}", 1));
		assert_eq!(
			get_grapheme_cell_range(accented, 2),
			Some(GraphemeCellRange { start: 2, end: 3 })
		);
	}

	#[test]
	fn slices_greek_cyrillic_clusters() {
		let s = slice_with_width("привет αβγ", 2, 6, true);
		assert_eq!((s.text.as_str(), s.width), ("ивет α", 6));
		let titlo = "→ж\u{0483}→";
		let s = slice_with_width(titlo, 1, 1, true);
		assert_eq!((s.text.as_str(), s.width), ("ж\u{0483}", 1));
		assert_eq!(
			get_grapheme_cell_range(titlo, 2),
			Some(GraphemeCellRange { start: 2, end: 3 })
		);
	}

	#[test]
	fn wrap_truncate_composite_clusters() {
		assert_eq!(wrap_text_with_ansi("привет мир", 6), vec!["привет", "мир"]);
		assert_eq!(wrap_text_with_ansi("ае\u{0301}бвгд", 3), vec!["ае\u{0301}б", "вгд"]);
		assert_eq!(
			truncate_to_width("Ελληνικά κείμενο", 8, "…", false),
			"Ελληνικ\x1b[0m…\x1b[0m"
		);
		assert_eq!(
			truncate_to_width("ж\u{0483}ж\u{0483}ж\u{0483}", 2, "", false),
			"ж\u{0483}ж\u{0483}\x1b[0m"
		);
		let segments = extract_segments("абв\u{0301}гдежз", 2, 5, 3, true);
		assert_eq!(
			(
				segments.before.as_str(),
				segments.before_width,
				segments.after.as_str(),
				segments.after_width
			),
			("аб", 2, "ежз", 3)
		);
		assert_eq!(extract_segments("абв\u{0301}гд", 3, 4, 2, true).before, "абв\u{0301}");
	}
}
