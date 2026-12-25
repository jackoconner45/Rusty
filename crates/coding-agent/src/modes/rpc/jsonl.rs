//! Port of `packages/coding-agent/src/modes/rpc/jsonl.ts`.
//!
//! Framing is LF-only. Payload strings may contain other Unicode separators such
//! as U+2028 and U+2029; clients must split records on `\n` only.

/// Serialize a single strict JSONL record.
pub fn serialize_json_line(value: &serde_json::Value) -> String {
	format!("{}\n", serde_json::to_string(value).expect("JSON value serializes"))
}

/// An LF-only JSONL reader. Feed text chunks with [`JsonlLineReader::push`] and
/// read complete records as they arrive; [`JsonlLineReader::finish`] returns the
/// trailing partial line, if any.
#[derive(Debug, Default)]
pub struct JsonlLineReader {
	buffer: String,
}

impl JsonlLineReader {
	pub fn new() -> Self {
		Self::default()
	}

	pub fn push(&mut self, text: &str) -> Vec<String> {
		let mut lines = Vec::new();
		let mut start = 0;
		while let Some(index) = text[start..].find('\n').map(|index| index + start) {
			let mut line = String::with_capacity(self.buffer.len() + index - start);
			line.push_str(&self.buffer);
			line.push_str(&text[start..index]);
			self.buffer.clear();
			start = index + 1;
			lines.push(strip_cr(line));
		}
		self.buffer.push_str(&text[start..]);
		lines
	}

	pub fn finish(&mut self) -> Option<String> {
		if self.buffer.is_empty() {
			return None;
		}
		Some(strip_cr(std::mem::take(&mut self.buffer)))
	}
}

fn strip_cr(line: String) -> String {
	if line.ends_with('\r') {
		line[..line.len() - 1].to_string()
	} else {
		line
	}
}

#[cfg(test)]
mod tests {
	use super::*;

	#[test]
	fn splits_lf_only_and_keeps_unicode_separators() {
		let mut reader = JsonlLineReader::new();
		let lines = reader.push("{\"a\":\"x\u{2028}y\"}\n{\"b\":1}\r\n");
		assert_eq!(lines, vec!["{\"a\":\"x\u{2028}y\"}", "{\"b\":1}"]);
		assert_eq!(reader.finish(), None);
	}

	#[test]
	fn reassembles_split_lines() {
		let mut reader = JsonlLineReader::new();
		assert!(reader.push("{\"hel").is_empty());
		assert_eq!(reader.push("lo\":1}\n").len(), 1);
		assert_eq!(reader.push("tail").len(), 0);
		assert_eq!(reader.finish().as_deref(), Some("tail"));
	}

	#[test]
	fn serializes_with_lf() {
		let line = serialize_json_line(&serde_json::json!({"type": "abort"}));
		assert_eq!(line, "{\"type\":\"abort\"}\n");
	}
}
