//! Port of `packages/ai/src/utils/sse.ts`.

/// One server-sent event: its `event` field, its `data` lines joined by "\n", and its raw lines.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ServerSentEvent {
	pub event: Option<String>,
	pub data: String,
	pub raw: Vec<String>,
}

/// Decodes server-sent events from a UTF-8 byte stream.
///
/// Lines end with LF, CRLF or CR, and a blank line ends an event. Only new text is scanned, and an
/// incomplete line is read once when it ends, so a large event arriving in many chunks costs time
/// linear in its size.
#[derive(Debug, Default)]
pub struct SseDecoder {
	pending_bytes: Vec<u8>,
	pending_line: String,
	skip_leading_lf: bool,
	event: Option<String>,
	data: Vec<String>,
	raw: Vec<String>,
}

impl SseDecoder {
	pub fn new() -> Self {
		Self::default()
	}

	/// Take the next bytes and return the events they complete.
	pub fn push(&mut self, bytes: &[u8]) -> Vec<ServerSentEvent> {
		self.pending_bytes.extend_from_slice(bytes);
		let text = self.take_decoded();
		self.decode_text(&text)
	}

	/// End the stream and return the remaining events, including a last one the stream ended
	/// without a blank line.
	pub fn end(&mut self) -> Vec<ServerSentEvent> {
		let text = if self.pending_bytes.is_empty() {
			String::new()
		} else {
			String::from_utf8_lossy(&self.pending_bytes).into_owned()
		};
		self.pending_bytes.clear();
		let mut events = self.decode_text(&text);
		if !self.pending_line.is_empty() {
			let line = std::mem::take(&mut self.pending_line);
			if let Some(event) = self.decode_line(&line) {
				events.push(event);
			}
		}
		self.pending_line.clear();
		self.skip_leading_lf = false;
		if let Some(last) = self.flush() {
			events.push(last);
		}
		events
	}

	fn take_decoded(&mut self) -> String {
		match std::str::from_utf8(&self.pending_bytes) {
			Ok(text) => {
				let text = text.to_string();
				self.pending_bytes.clear();
				text
			}
			Err(error) if error.error_len().is_none() => {
				let valid = error.valid_up_to();
				let text = String::from_utf8_lossy(&self.pending_bytes[..valid]).into_owned();
				self.pending_bytes.drain(..valid);
				text
			}
			Err(_) => {
				let text = String::from_utf8_lossy(&self.pending_bytes).into_owned();
				self.pending_bytes.clear();
				text
			}
		}
	}

	fn decode_text(&mut self, text: &str) -> Vec<ServerSentEvent> {
		let mut events = Vec::new();
		let chars: Vec<char> = text.chars().collect();
		let mut start = if self.skip_leading_lf && chars.first() == Some(&'\n') {
			1
		} else {
			0
		};
		if !chars.is_empty() {
			self.skip_leading_lf = false;
		}
		let mut index = start;
		while index < chars.len() {
			let char = chars[index];
			if char != '\r' && char != '\n' {
				index += 1;
				continue;
			}
			let segment: String = chars[start..index].iter().collect();
			let line = format!("{}{}", self.pending_line, segment);
			if let Some(event) = self.decode_line(&line) {
				events.push(event);
			}
			self.pending_line.clear();
			if char == '\r' {
				if index + 1 == chars.len() {
					self.skip_leading_lf = true;
				} else if chars[index + 1] == '\n' {
					index += 1;
				}
			}
			index += 1;
			start = index;
		}
		self.pending_line.extend(&chars[start..]);
		events
	}

	fn decode_line(&mut self, line: &str) -> Option<ServerSentEvent> {
		if line.is_empty() {
			return self.flush();
		}
		self.raw.push(line.to_string());
		if line.starts_with(':') {
			return None;
		}
		let (field, value) = match line.find(':') {
			Some(colon) => (&line[..colon], &line[colon + 1..]),
			None => (line, ""),
		};
		let value = value.strip_prefix(' ').unwrap_or(value);
		match field {
			"event" => {
				self.event = if value.is_empty() {
					None
				} else {
					Some(value.to_string())
				};
			}
			"data" => self.data.push(value.to_string()),
			_ => {}
		}
		None
	}

	fn flush(&mut self) -> Option<ServerSentEvent> {
		if self.event.is_none() && self.data.is_empty() {
			self.event = None;
			self.raw.clear();
			return None;
		}
		let event = ServerSentEvent {
			event: self.event.take(),
			data: std::mem::take(&mut self.data).join("\n"),
			raw: std::mem::take(&mut self.raw),
		};
		Some(event)
	}
}
