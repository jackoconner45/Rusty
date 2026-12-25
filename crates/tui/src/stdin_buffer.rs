//! Port of `packages/tui/src/stdin-buffer.ts`.
//!
//! Rust has no built-in event emitter, so [`StdinBuffer::process`] returns the events that would be
//! emitted. Timeouts are surfaced via [`StdinBuffer::pending_timeout_ms`]; the terminal layer owns
//! the actual timer and calls [`StdinBuffer::flush`] when it fires.

const ESC: char = '\x1b';
const DEFAULT_SEQUENCE_TIMEOUT_MS: u64 = 50;
const DEFAULT_ESCAPE_TIMEOUT_MS: u64 = 10;
const PASTE_START: &str = "\x1b[200~";
const PASTE_END: &str = "\x1b[201~";

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum StdinBufferEvent {
	Data(String),
	Paste(String),
}

#[derive(Debug, Clone, Copy)]
pub struct StdinBufferOptions {
	pub timeout_ms: u64,
	pub escape_timeout_ms: u64,
}

impl Default for StdinBufferOptions {
	fn default() -> Self {
		Self {
			timeout_ms: DEFAULT_SEQUENCE_TIMEOUT_MS,
			escape_timeout_ms: DEFAULT_ESCAPE_TIMEOUT_MS,
		}
	}
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum SequenceStatus {
	Complete,
	Incomplete,
	NotEscape,
}

fn as_string(chars: &[char]) -> String {
	chars.iter().collect()
}

fn starts_with(chars: &[char], prefix: &str) -> bool {
	let mut iter = chars.iter();
	for p in prefix.chars() {
		if iter.next() != Some(&p) {
			return false;
		}
	}
	true
}

fn ends_with(chars: &[char], suffix: &str) -> bool {
	let suffix: Vec<char> = suffix.chars().collect();
	if chars.len() < suffix.len() {
		return false;
	}
	chars[chars.len() - suffix.len()..] == suffix[..]
}

fn is_control_string(chars: &[char]) -> bool {
	chars.len() >= 2 && chars[0] == ESC && matches!(chars[1], ']' | 'P' | '_')
}

fn all_digits(s: &str) -> bool {
	!s.is_empty() && s.bytes().all(|b| b.is_ascii_digit())
}

fn terminal_reply_header(chars: &[char]) -> bool {
	let s = as_string(chars);
	let Some(rest) = s.strip_prefix('\x1b') else {
		return false;
	};
	if let Some(r) = rest.strip_prefix(']') {
		if r.starts_with("10;") || r.starts_with("11;") {
			return true;
		}
		if let Some(rr) = r.strip_prefix("4;") {
			let digits = rr.chars().take_while(|c| c.is_ascii_digit()).count();
			if (1..=3).contains(&digits) && rr[digits..].starts_with(';') {
				return true;
			}
		}
		return r.starts_with("7501;?");
	}
	if rest.starts_with("P>|") {
		return true;
	}
	if let Some(r) = rest.strip_prefix("_G") {
		let bytes = r.as_bytes();
		let mut i = 0usize;
		loop {
			if i >= bytes.len() || !bytes[i].is_ascii_lowercase() {
				return false;
			}
			i += 1;
			if i >= bytes.len() || bytes[i] != b'=' {
				return false;
			}
			i += 1;
			let start = i;
			while i < bytes.len() && bytes[i].is_ascii_digit() {
				i += 1;
			}
			if i == start || i >= bytes.len() {
				return false;
			}
			match bytes[i] {
				b';' => return true,
				b',' => i += 1,
				_ => return false,
			}
		}
	}
	false
}

fn is_complete_sequence(data: &[char]) -> SequenceStatus {
	if data.first() != Some(&ESC) {
		return SequenceStatus::NotEscape;
	}
	if data.len() == 1 {
		return SequenceStatus::Incomplete;
	}
	let after = &data[1..];
	match after[0] {
		'[' => {
			if starts_with(after, "[M") {
				return if data.len() >= 6 {
					SequenceStatus::Complete
				} else {
					SequenceStatus::Incomplete
				};
			}
			is_complete_csi(data)
		}
		']' => is_complete_osc(data),
		'P' => is_complete_dcs(data),
		'_' => is_complete_apc(data),
		'O' => {
			if after.len() >= 2 {
				SequenceStatus::Complete
			} else {
				SequenceStatus::Incomplete
			}
		}
		_ => SequenceStatus::Complete,
	}
}

fn is_complete_csi(data: &[char]) -> SequenceStatus {
	if !starts_with(data, "\x1b[") {
		return SequenceStatus::Complete;
	}
	if data.len() < 3 {
		return SequenceStatus::Incomplete;
	}
	let payload: Vec<char> = data[2..].to_vec();
	let last = *payload.last().unwrap();
	let code = last as u32;
	if (0x40..=0x7e).contains(&code) {
		if payload.first() == Some(&'<') {
			let body = &payload[1..payload.len() - 1];
			let s: String = body.iter().collect();
			let segs: Vec<&str> = s.split(';').collect();
			if segs.len() == 3 && segs.iter().all(|p| all_digits(p)) && (last == 'M' || last == 'm') {
				return SequenceStatus::Complete;
			}
			return SequenceStatus::Incomplete;
		}
		return SequenceStatus::Complete;
	}
	SequenceStatus::Incomplete
}

fn is_complete_osc(data: &[char]) -> SequenceStatus {
	if !starts_with(data, "\x1b]") {
		return SequenceStatus::Complete;
	}
	if ends_with(data, "\x1b\\") || data.last() == Some(&'\x07') {
		SequenceStatus::Complete
	} else {
		SequenceStatus::Incomplete
	}
}

fn is_complete_dcs(data: &[char]) -> SequenceStatus {
	if !starts_with(data, "\x1bP") {
		return SequenceStatus::Complete;
	}
	if ends_with(data, "\x1b\\") {
		SequenceStatus::Complete
	} else {
		SequenceStatus::Incomplete
	}
}

fn is_complete_apc(data: &[char]) -> SequenceStatus {
	if !starts_with(data, "\x1b_") {
		return SequenceStatus::Complete;
	}
	if ends_with(data, "\x1b\\") {
		SequenceStatus::Complete
	} else {
		SequenceStatus::Incomplete
	}
}

fn extract_complete_sequences(buffer: &[char]) -> (Vec<String>, Vec<char>) {
	let mut sequences: Vec<String> = Vec::new();
	let mut pos = 0usize;
	while pos < buffer.len() {
		let remaining = &buffer[pos..];
		if remaining[0] == ESC {
			let terminal_reply = is_control_string(remaining) && terminal_reply_header(remaining);
			let mut seq_end = 1usize;
			let mut handled = false;
			while seq_end <= remaining.len() {
				if terminal_reply && seq_end > 2 {
					let ch = remaining[seq_end - 1];
					if ch == '\u{18}' || ch == '\u{1a}' {
						pos += seq_end;
						handled = true;
						break;
					}
					if ch == ESC && seq_end < remaining.len() && remaining[seq_end] != '\\' {
						pos += seq_end - 1;
						handled = true;
						break;
					}
				}
				let candidate = &remaining[..seq_end];
				match is_complete_sequence(candidate) {
					SequenceStatus::Complete => {
						if as_string(candidate) == "\x1b\x1b" {
							let next = remaining.get(seq_end).copied();
							if matches!(next, Some('[' | ']' | 'O' | 'P' | '_')) {
								sequences.push(ESC.to_string());
								pos += 1;
								handled = true;
								break;
							}
						}
						sequences.push(as_string(candidate));
						pos += seq_end;
						handled = true;
						break;
					}
					SequenceStatus::Incomplete => seq_end += 1,
					SequenceStatus::NotEscape => {
						sequences.push(as_string(candidate));
						pos += seq_end;
						handled = true;
						break;
					}
				}
			}
			if handled {
				continue;
			}
			if seq_end > remaining.len() {
				return (sequences, remaining.to_vec());
			}
		} else {
			sequences.push(remaining[0].to_string());
			pos += 1;
		}
	}
	(sequences, Vec::new())
}

fn parse_unmodified_kitty_printable_codepoint(sequence: &str) -> Option<u32> {
	let inner = sequence.strip_prefix("\x1b[")?.strip_suffix('u')?;
	let mut parts = inner.split(':');
	let codepoint: u32 = parts.next()?.parse().ok()?;
	if !parts
		.next()
		.map(|p| p.chars().all(|c| c.is_ascii_digit()))
		.unwrap_or(true)
	{
		return None;
	}
	if let Some(third) = parts.next()
		&& (!all_digits(third) || parts.next().is_some())
	{
		return None;
	}
	if codepoint >= 32 { Some(codepoint) } else { None }
}

fn find_sub(haystack: &[char], needle: &[char]) -> Option<usize> {
	if needle.is_empty() || haystack.len() < needle.len() {
		return None;
	}
	(0..=haystack.len() - needle.len()).find(|&i| haystack[i..i + needle.len()] == *needle)
}

fn tail(chars: &[char], n: usize) -> Vec<char> {
	if chars.len() <= n {
		chars.to_vec()
	} else {
		chars[chars.len() - n..].to_vec()
	}
}

pub struct StdinBuffer {
	buffer: Vec<char>,
	timeout_ms: u64,
	escape_timeout_ms: u64,
	paste_mode: bool,
	paste_buffer: Vec<char>,
	paste_tail: Vec<char>,
	pending_kitty_printable_codepoint: Option<u32>,
	pending_timeout: Option<u64>,
}

impl Default for StdinBuffer {
	fn default() -> Self {
		Self::new(StdinBufferOptions::default())
	}
}

impl StdinBuffer {
	pub fn new(options: StdinBufferOptions) -> Self {
		Self {
			buffer: Vec::new(),
			timeout_ms: options.timeout_ms,
			escape_timeout_ms: options.escape_timeout_ms,
			paste_mode: false,
			paste_buffer: Vec::new(),
			paste_tail: Vec::new(),
			pending_kitty_printable_codepoint: None,
			pending_timeout: None,
		}
	}

	/// Feed input data, returning the events that should be emitted synchronously.
	pub fn process(&mut self, data: &str) -> Vec<StdinBufferEvent> {
		self.pending_timeout = None;
		let mut events: Vec<StdinBufferEvent> = Vec::new();
		let chars: Vec<char> = data.chars().collect();

		if chars.is_empty() && self.buffer.is_empty() {
			if let Some(event) = self.emit_data("") {
				events.push(event);
			}
			return events;
		}

		self.buffer.extend_from_slice(&chars);

		if self.paste_mode {
			let mut searched = self.paste_tail.clone();
			searched.extend_from_slice(&self.buffer);
			let end_chars: Vec<char> = PASTE_END.chars().collect();
			let found = find_sub(&searched, &end_chars);
			let end_index = found.map(|f| self.paste_buffer.len() as i64 - self.paste_tail.len() as i64 + f as i64);
			self.paste_buffer.extend_from_slice(&self.buffer);
			self.paste_tail = tail(&searched, end_chars.len() - 1);
			self.buffer.clear();

			if let Some(end_index) = end_index {
				let end_index = end_index.max(0) as usize;
				let pasted: String = self.paste_buffer[..end_index].iter().collect();
				let remaining: Vec<char> = self.paste_buffer[end_index + end_chars.len()..].to_vec();
				self.paste_mode = false;
				self.paste_buffer.clear();
				self.paste_tail.clear();
				self.pending_kitty_printable_codepoint = None;
				events.push(StdinBufferEvent::Paste(pasted));
				if !remaining.is_empty() {
					events.extend(self.process(&as_string(&remaining)));
				}
			}
			return events;
		}

		let start_chars: Vec<char> = PASTE_START.chars().collect();
		if let Some(start_index) = find_sub(&self.buffer, &start_chars) {
			if start_index > 0 {
				let before = self.buffer[..start_index].to_vec();
				let (sequences, _) = extract_complete_sequences(&before);
				for sequence in sequences {
					if let Some(event) = self.emit_data(&sequence) {
						events.push(event);
					}
				}
			}
			self.pending_kitty_printable_codepoint = None;
			self.buffer.drain(..start_index + start_chars.len());
			self.paste_mode = true;
			self.paste_buffer = self.buffer.clone();
			let end_chars: Vec<char> = PASTE_END.chars().collect();
			self.paste_tail = tail(&self.paste_buffer, end_chars.len() - 1);
			self.buffer.clear();

			if let Some(end_index) = find_sub(&self.paste_buffer, &end_chars) {
				let pasted: String = self.paste_buffer[..end_index].iter().collect();
				let remaining: Vec<char> = self.paste_buffer[end_index + end_chars.len()..].to_vec();
				self.paste_mode = false;
				self.paste_buffer.clear();
				self.paste_tail.clear();
				self.pending_kitty_printable_codepoint = None;
				events.push(StdinBufferEvent::Paste(pasted));
				if !remaining.is_empty() {
					events.extend(self.process(&as_string(&remaining)));
				}
			}
			return events;
		}

		let (sequences, remainder) = extract_complete_sequences(&self.buffer);
		self.buffer = remainder;
		for sequence in sequences {
			if let Some(event) = self.emit_data(&sequence) {
				events.push(event);
			}
		}

		if !self.buffer.is_empty() {
			if terminal_reply_header(&self.buffer) {
				return events;
			}
			self.pending_timeout = Some(if self.buffer.len() == 1 && self.buffer[0] == ESC {
				self.escape_timeout_ms
			} else {
				self.timeout_ms
			});
		}
		events
	}

	fn emit_data(&mut self, sequence: &str) -> Option<StdinBufferEvent> {
		let mut chars = sequence.chars();
		let raw_codepoint = match (chars.next(), chars.next()) {
			(Some(ch), None) => Some(ch as u32),
			_ => None,
		};
		if let (Some(cp), Some(pending)) = (raw_codepoint, self.pending_kitty_printable_codepoint)
			&& cp == pending
		{
			self.pending_kitty_printable_codepoint = None;
			return None;
		}
		self.pending_kitty_printable_codepoint = parse_unmodified_kitty_printable_codepoint(sequence);
		Some(StdinBufferEvent::Data(sequence.to_string()))
	}

	/// Milliseconds after which the caller should call [`StdinBuffer::flush`], if buffering.
	pub fn pending_timeout_ms(&self) -> Option<u64> {
		self.pending_timeout
	}

	/// Flush any buffered (incomplete) input as one sequence.
	pub fn flush(&mut self) -> Vec<String> {
		self.pending_timeout = None;
		self.pending_kitty_printable_codepoint = None;
		if self.buffer.is_empty() {
			return Vec::new();
		}
		let sequences = vec![as_string(&self.buffer)];
		self.buffer.clear();
		sequences
	}

	pub fn get_buffer(&self) -> String {
		as_string(&self.buffer)
	}

	pub fn clear(&mut self) {
		self.pending_timeout = None;
		self.buffer.clear();
		self.paste_mode = false;
		self.paste_buffer.clear();
		self.paste_tail.clear();
		self.pending_kitty_printable_codepoint = None;
	}
}

#[cfg(test)]
mod tests {
	use super::*;

	fn data(events: &[StdinBufferEvent]) -> Vec<String> {
		events
			.iter()
			.filter_map(|e| match e {
				StdinBufferEvent::Data(s) => Some(s.clone()),
				_ => None,
			})
			.collect()
	}

	#[test]
	fn passes_regular_characters() {
		let mut buffer = StdinBuffer::new(StdinBufferOptions {
			timeout_ms: 10,
			escape_timeout_ms: 10,
		});
		assert_eq!(data(&buffer.process("abc")), vec!["a", "b", "c"]);
		assert_eq!(
			data(&buffer.process("hello 世界")),
			vec!["h", "e", "l", "l", "o", " ", "世", "界"]
		);
	}

	#[test]
	fn buffers_partial_mouse_sequence() {
		let mut buffer = StdinBuffer::new(StdinBufferOptions {
			timeout_ms: 10,
			escape_timeout_ms: 10,
		});
		assert!(buffer.process("\x1b").is_empty());
		assert_eq!(buffer.get_buffer(), "\x1b");
		assert!(buffer.process("[<35").is_empty());
		assert_eq!(data(&buffer.process(";20;5m")), vec!["\x1b[<35;20;5m"]);
		assert_eq!(buffer.get_buffer(), "");
	}

	#[test]
	fn complete_sequences() {
		let mut buffer = StdinBuffer::new(StdinBufferOptions::default());
		assert_eq!(data(&buffer.process("\x1b[<35;20;5m")), vec!["\x1b[<35;20;5m"]);
		assert_eq!(data(&buffer.process("\x1b[A")), vec!["\x1b[A"]);
		assert_eq!(data(&buffer.process("\x1ba")), vec!["\x1ba"]);
	}

	#[test]
	fn bracketed_paste() {
		let mut buffer = StdinBuffer::new(StdinBufferOptions::default());
		let events = buffer.process("\x1b[200~pasted text\x1b[201~");
		assert_eq!(events, vec![StdinBufferEvent::Paste("pasted text".to_string())]);
	}

	#[test]
	fn flush_incomplete() {
		let mut buffer = StdinBuffer::new(StdinBufferOptions::default());
		buffer.process("\x1b[<35");
		assert!(buffer.pending_timeout_ms().is_some());
		assert_eq!(buffer.flush(), vec!["\x1b[<35".to_string()]);
		assert_eq!(buffer.get_buffer(), "");
	}

	#[test]
	fn suppresses_duplicate_kitty_printable() {
		let mut buffer = StdinBuffer::new(StdinBufferOptions::default());
		assert_eq!(data(&buffer.process("\x1b[97u")), vec!["\x1b[97u"]);
		assert!(buffer.process("a").is_empty());
	}

	#[test]
	fn buffers_terminal_reply_header_without_timeout() {
		let mut buffer = StdinBuffer::new(StdinBufferOptions::default());
		assert!(buffer.process("\x1b]10;").is_empty());
		assert_eq!(buffer.get_buffer(), "\x1b]10;");
		assert!(buffer.pending_timeout_ms().is_none());
		let reply = buffer.process("\x1b]10;rgb:ffff/ffff/ffff\x07");
		assert_eq!(data(&reply), vec!["\x1b]10;rgb:ffff/ffff/ffff\x07"]);
	}

	#[test]
	fn paste_split_across_chunks() {
		let mut buffer = StdinBuffer::new(StdinBufferOptions::default());
		assert!(buffer.process("\x1b[200~ab").is_empty());
		let events = buffer.process("cd\x1b[201~");
		assert_eq!(events, vec![StdinBufferEvent::Paste("abcd".to_string())]);
	}
}
