//! Port of `packages/coding-agent/src/core/tools/output-accumulator.ts`.
//!
//! Incrementally tracks streaming output with bounded memory and preserves the
//! full output in a temp file once it exceeds the display limits.

use crate::core::tools::truncate::{
	DEFAULT_MAX_BYTES, DEFAULT_MAX_LINES, TruncatedBy, TruncationOptions, TruncationResult, truncate_tail,
};
use crate::utils::output_files::{OutputFileResult, OutputFileStream};

#[derive(Debug, Clone, Default)]
pub struct OutputAccumulatorOptions {
	pub max_lines: Option<usize>,
	pub max_bytes: Option<usize>,
	pub temp_file_prefix: Option<String>,
}

#[derive(Debug, Clone)]
pub struct OutputSnapshot {
	pub content: String,
	pub truncation: TruncationResult,
	pub full_output_file: Option<OutputFileResult>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FullOutput {
	pub content: String,
	pub truncated: bool,
}

pub struct OutputAccumulator {
	max_lines: usize,
	max_bytes: usize,
	max_rolling_bytes: usize,
	temp_file_prefix: String,

	raw_chunks: Vec<Vec<u8>>,
	carry: Vec<u8>,
	tail_text: String,
	tail_starts_at_line_boundary: bool,
	total_raw_bytes: usize,
	total_decoded_bytes: usize,
	completed_lines: usize,
	total_lines: usize,
	current_line_bytes: usize,
	has_open_line: bool,
	finished: bool,

	temp_file: Option<OutputFileStream>,
}

impl OutputAccumulator {
	pub fn new(options: OutputAccumulatorOptions) -> Self {
		let max_lines = options.max_lines.unwrap_or(DEFAULT_MAX_LINES);
		let max_bytes = options.max_bytes.unwrap_or(DEFAULT_MAX_BYTES);
		Self {
			max_lines,
			max_bytes,
			max_rolling_bytes: (max_bytes * 2).max(1),
			temp_file_prefix: options.temp_file_prefix.unwrap_or_else(|| "pi-output".into()),
			raw_chunks: Vec::new(),
			carry: Vec::new(),
			tail_text: String::new(),
			tail_starts_at_line_boundary: true,
			total_raw_bytes: 0,
			total_decoded_bytes: 0,
			completed_lines: 0,
			total_lines: 0,
			current_line_bytes: 0,
			has_open_line: false,
			finished: false,
			temp_file: None,
		}
	}

	pub fn append(&mut self, data: &[u8]) {
		assert!(!self.finished, "Cannot append to a finished output accumulator");
		self.total_raw_bytes += data.len();
		self.decode_incrementally(data);
		if self.temp_file.is_some() || self.should_use_temp_file() {
			self.ensure_temp_file().write(data);
		} else if !data.is_empty() {
			self.raw_chunks.push(data.to_vec());
		}
	}

	pub fn finish(&mut self) {
		if self.finished {
			return;
		}
		self.finished = true;
		if !self.carry.is_empty() {
			let text = String::from_utf8_lossy(&self.carry).into_owned();
			self.carry.clear();
			self.append_decoded_text(&text);
		}
		if self.should_use_temp_file() {
			self.ensure_temp_file();
		}
	}

	pub fn snapshot(&mut self, persist_if_truncated: bool) -> OutputSnapshot {
		let tail = truncate_tail(
			&self.get_retained_text(),
			TruncationOptions {
				max_lines: Some(self.max_lines),
				max_bytes: Some(self.max_bytes),
			},
		);
		let truncated = self.total_lines > self.max_lines || self.total_decoded_bytes > self.max_bytes;
		let mut truncation = tail;
		truncation.truncated = truncated;
		truncation.truncated_by = if truncated {
			Some(
				truncation
					.truncated_by
					.unwrap_or(if self.total_decoded_bytes > self.max_bytes {
						TruncatedBy::Bytes
					} else {
						TruncatedBy::Lines
					}),
			)
		} else {
			None
		};
		truncation.total_lines = self.total_lines;
		truncation.total_bytes = self.total_decoded_bytes;
		truncation.max_lines = self.max_lines;
		truncation.max_bytes = self.max_bytes;
		if persist_if_truncated && truncated {
			self.ensure_temp_file();
		}
		OutputSnapshot {
			content: truncation.content.clone(),
			truncation,
			full_output_file: self.temp_file.as_ref().map(|file| file.result().clone()),
		}
	}

	/// Flush and close the temp file. Never fails.
	pub fn close_temp_file(&mut self) {
		if let Some(file) = self.temp_file.as_mut() {
			file.close();
		}
	}

	/// The complete output, for callers that can take more than the display snapshot.
	pub fn read_full_output(&self, max_bytes: usize) -> FullOutput {
		let Some(file_result) = self.temp_file.as_ref().map(|file| file.result().clone()) else {
			let mut bytes = Vec::new();
			for chunk in &self.raw_chunks {
				bytes.extend_from_slice(chunk);
			}
			return FullOutput {
				content: String::from_utf8_lossy(&bytes).into_owned(),
				truncated: false,
			};
		};
		match file_result {
			OutputFileResult::Failed { .. } => self.read_retained_output(max_bytes),
			OutputFileResult::Saved { path } => {
				let bytes = std::fs::read(&path).unwrap_or_default();
				if bytes.len() <= max_bytes {
					return FullOutput {
						content: String::from_utf8_lossy(&bytes).into_owned(),
						truncated: false,
					};
				}
				let head_bytes = max_bytes / 2;
				let tail_bytes = max_bytes - head_bytes;
				let head = decode_complete_utf8_prefix(&bytes[..head_bytes]);
				let mut tail_start = bytes.len() - tail_bytes;
				while tail_start < bytes.len() && (bytes[tail_start] & 0xc0) == 0x80 {
					tail_start += 1;
				}
				let tail = String::from_utf8_lossy(&bytes[tail_start..]);
				let omitted = bytes.len() - head_bytes - (bytes.len() - tail_start);
				FullOutput {
					content: format!("{head}\n\n[... {omitted} bytes omitted ...]\n\n{tail}"),
					truncated: true,
				}
			}
		}
	}

	pub fn get_last_line_bytes(&self) -> usize {
		self.current_line_bytes
	}

	fn read_retained_output(&self, max_bytes: usize) -> FullOutput {
		let mut bytes = self.get_retained_text().into_bytes();
		if bytes.len() > max_bytes {
			let mut start = bytes.len() - max_bytes;
			while start < bytes.len() && (bytes[start] & 0xc0) == 0x80 {
				start += 1;
			}
			bytes = bytes[start..].to_vec();
		}
		let tail = String::from_utf8_lossy(&bytes).into_owned();
		let omitted = self.total_decoded_bytes.saturating_sub(bytes.len());
		if omitted == 0 {
			return FullOutput {
				content: tail,
				truncated: false,
			};
		}
		FullOutput {
			content: format!("[... {omitted} bytes omitted ...]\n\n{tail}"),
			truncated: true,
		}
	}

	fn get_snapshot_text(&self) -> String {
		if self.tail_starts_at_line_boundary {
			return self.tail_text.clone();
		}
		match self.tail_text.find('\n') {
			None => self.tail_text.clone(),
			Some(index) => self.tail_text[index + 1..].to_string(),
		}
	}

	fn get_retained_text(&self) -> String {
		let clipped = self.get_snapshot_text();
		if clipped.trim().is_empty() {
			self.tail_text.clone()
		} else {
			clipped
		}
	}

	fn decode_incrementally(&mut self, data: &[u8]) {
		let mut combined = std::mem::take(&mut self.carry);
		combined.extend_from_slice(data);
		let text = match std::str::from_utf8(&combined) {
			Ok(text) => text.to_string(),
			Err(error) => {
				let valid = error.valid_up_to();
				let text = String::from_utf8_lossy(&combined[..valid]).into_owned();
				self.carry = combined[valid..].to_vec();
				self.append_decoded_text(&text);
				return;
			}
		};
		self.append_decoded_text(&text);
	}

	fn append_decoded_text(&mut self, text: &str) {
		if text.is_empty() {
			return;
		}
		let bytes = text.len();
		self.total_decoded_bytes += bytes;
		self.tail_text.push_str(text);
		if self.tail_text.len() > self.max_rolling_bytes * 2 {
			self.trim_tail();
		}
		let lines = text.matches('\n').count();
		if lines == 0 {
			self.current_line_bytes += bytes;
			self.has_open_line = true;
		} else {
			self.completed_lines += lines;
			let tail = text.rsplit('\n').next().unwrap_or("");
			self.current_line_bytes = tail.len();
			self.has_open_line = !tail.is_empty();
		}
		self.total_lines = self.completed_lines + usize::from(self.has_open_line);
	}

	fn trim_tail(&mut self) {
		let bytes = self.tail_text.as_bytes();
		if bytes.len() <= self.max_rolling_bytes {
			return;
		}
		let mut start = bytes.len() - self.max_rolling_bytes;
		while start < bytes.len() && (bytes[start] & 0xc0) == 0x80 {
			start += 1;
		}
		if start != 0 {
			self.tail_starts_at_line_boundary = bytes[start - 1] == b'\n';
		}
		self.tail_text = String::from_utf8_lossy(&bytes[start..]).into_owned();
	}

	fn should_use_temp_file(&self) -> bool {
		self.total_raw_bytes > self.max_bytes
			|| self.total_decoded_bytes > self.max_bytes
			|| self.total_lines > self.max_lines
	}

	fn ensure_temp_file(&mut self) -> &mut OutputFileStream {
		if self.temp_file.is_none() {
			let mut file = OutputFileStream::create(&self.temp_file_prefix, ".log");
			for chunk in &self.raw_chunks {
				file.write(chunk);
			}
			self.raw_chunks.clear();
			self.temp_file = Some(file);
		}
		self.temp_file.as_mut().expect("temp file exists")
	}
}

fn decode_complete_utf8_prefix(bytes: &[u8]) -> String {
	match std::str::from_utf8(bytes) {
		Ok(text) => text.to_string(),
		Err(error) => String::from_utf8_lossy(&bytes[..error.valid_up_to()]).into_owned(),
	}
}

#[cfg(test)]
mod tests {
	use super::*;

	fn text_of(snapshot: &OutputSnapshot) -> &str {
		&snapshot.content
	}

	#[test]
	fn accumulates_and_snapshots() {
		let mut accumulator = OutputAccumulator::new(OutputAccumulatorOptions::default());
		accumulator.append(b"hello\nworld");
		accumulator.finish();
		let snapshot = accumulator.snapshot(false);
		assert_eq!(text_of(&snapshot), "hello\nworld");
		assert!(!snapshot.truncation.truncated);
	}

	#[test]
	fn truncates_tail_and_reports_totals() {
		let mut accumulator = OutputAccumulator::new(OutputAccumulatorOptions {
			max_lines: Some(2),
			max_bytes: None,
			temp_file_prefix: None,
		});
		accumulator.append(b"a\nb\nc\nd\n");
		accumulator.finish();
		let snapshot = accumulator.snapshot(false);
		assert!(snapshot.truncation.truncated);
		assert_eq!(snapshot.truncation.total_lines, 4);
		assert!(text_of(&snapshot).contains('d'));
	}

	#[test]
	fn holds_partial_utf8_across_chunks() {
		let mut accumulator = OutputAccumulator::new(OutputAccumulatorOptions::default());
		let bytes = "hé".as_bytes();
		accumulator.append(&bytes[..1]);
		accumulator.append(&bytes[1..]);
		accumulator.finish();
		assert_eq!(text_of(&accumulator.snapshot(false)), "hé");
	}
}
