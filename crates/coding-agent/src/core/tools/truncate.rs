//! Port of `packages/coding-agent/src/core/tools/truncate.ts`.
//!
//! Truncation uses two independent limits (lines, bytes); whichever hits first
//! wins. Slicing helpers preserve UTF-16 surrogate-pair semantics because the
//! reference measures in UTF-16 code units.

/// Default line limit (`DEFAULT_MAX_LINES`).
pub const DEFAULT_MAX_LINES: usize = 2000;
/// Default byte limit (`DEFAULT_MAX_BYTES`).
pub const DEFAULT_MAX_BYTES: usize = 50 * 1024;
/// Max characters per grep match line (`GREP_MAX_LINE_LENGTH`).
pub const GREP_MAX_LINE_LENGTH: usize = 500;

/// Which limit caused truncation.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TruncatedBy {
	Lines,
	Bytes,
}

/// Result of [`truncate_head`] / [`truncate_tail`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TruncationResult {
	pub content: String,
	pub truncated: bool,
	pub truncated_by: Option<TruncatedBy>,
	pub total_lines: usize,
	pub total_bytes: usize,
	pub output_lines: usize,
	pub output_bytes: usize,
	pub last_line_partial: bool,
	pub first_line_exceeds_limit: bool,
	pub max_lines: usize,
	pub max_bytes: usize,
}

/// Options for truncation limits.
#[derive(Debug, Clone, Copy, Default)]
pub struct TruncationOptions {
	pub max_lines: Option<usize>,
	pub max_bytes: Option<usize>,
}

fn split_lines_for_counting(content: &str) -> Vec<&str> {
	if content.is_empty() {
		return Vec::new();
	}
	let mut lines: Vec<&str> = content.split('\n').collect();
	if content.ends_with('\n') {
		lines.pop();
	}
	lines
}

fn is_blank_line(line: &str) -> bool {
	line.trim().is_empty()
}

/// Format bytes as a human-readable size.
pub fn format_size(bytes: usize) -> String {
	if bytes < 1024 {
		format!("{bytes}B")
	} else if bytes < 1024 * 1024 {
		format!("{:.1}KB", bytes as f64 / 1024.0)
	} else {
		format!("{:.1}MB", bytes as f64 / (1024.0 * 1024.0))
	}
}

/// Truncate from the head, keeping the first lines/bytes.
pub fn truncate_head(content: &str, options: TruncationOptions) -> TruncationResult {
	let max_lines = options.max_lines.unwrap_or(DEFAULT_MAX_LINES);
	let max_bytes = options.max_bytes.unwrap_or(DEFAULT_MAX_BYTES);

	let total_bytes = content.len();
	let lines = split_lines_for_counting(content);
	let total_lines = lines.len();

	if total_lines <= max_lines && total_bytes <= max_bytes {
		return TruncationResult {
			content: content.to_string(),
			truncated: false,
			truncated_by: None,
			total_lines,
			total_bytes,
			output_lines: total_lines,
			output_bytes: total_bytes,
			last_line_partial: false,
			first_line_exceeds_limit: false,
			max_lines,
			max_bytes,
		};
	}

	let first_line_bytes = lines.first().map(|line| line.len()).unwrap_or(0);
	if first_line_bytes > max_bytes {
		return TruncationResult {
			content: String::new(),
			truncated: true,
			truncated_by: Some(TruncatedBy::Bytes),
			total_lines,
			total_bytes,
			output_lines: 0,
			output_bytes: 0,
			last_line_partial: false,
			first_line_exceeds_limit: true,
			max_lines,
			max_bytes,
		};
	}

	let mut output: Vec<&str> = Vec::new();
	let mut output_bytes_count = 0usize;
	let mut truncated_by = TruncatedBy::Lines;

	for (index, line) in lines.iter().enumerate().take(max_lines) {
		let line_bytes = line.len() + usize::from(index > 0);
		if output_bytes_count + line_bytes > max_bytes {
			truncated_by = TruncatedBy::Bytes;
			break;
		}
		output.push(line);
		output_bytes_count += line_bytes;
	}

	if output.len() >= max_lines && output_bytes_count <= max_bytes {
		truncated_by = TruncatedBy::Lines;
	}

	let output_content = output.join("\n");
	let final_output_bytes = output_content.len();
	TruncationResult {
		content: output_content,
		truncated: true,
		truncated_by: Some(truncated_by),
		total_lines,
		total_bytes,
		output_lines: output.len(),
		output_bytes: final_output_bytes,
		last_line_partial: false,
		first_line_exceeds_limit: false,
		max_lines,
		max_bytes,
	}
}

/// Truncate from the tail, keeping the last lines/bytes.
pub fn truncate_tail(content: &str, options: TruncationOptions) -> TruncationResult {
	let max_lines = options.max_lines.unwrap_or(DEFAULT_MAX_LINES);
	let max_bytes = options.max_bytes.unwrap_or(DEFAULT_MAX_BYTES);

	let total_bytes = content.len();
	let lines = split_lines_for_counting(content);
	let total_lines = lines.len();

	if total_lines <= max_lines && total_bytes <= max_bytes {
		return TruncationResult {
			content: content.to_string(),
			truncated: false,
			truncated_by: None,
			total_lines,
			total_bytes,
			output_lines: total_lines,
			output_bytes: total_bytes,
			last_line_partial: false,
			first_line_exceeds_limit: false,
			max_lines,
			max_bytes,
		};
	}

	let mut output: Vec<String> = Vec::new();
	let mut output_bytes_count = 0usize;
	let mut truncated_by = TruncatedBy::Lines;
	let mut last_line_partial = false;

	// Iterating backwards without allocating indices.
	for line in lines.iter().rev() {
		if output.len() >= max_lines {
			break;
		}
		let line_bytes = line.len() + usize::from(!output.is_empty());
		if output_bytes_count + line_bytes > max_bytes {
			truncated_by = TruncatedBy::Bytes;
			let remaining_bytes = max_bytes
				.saturating_sub(output_bytes_count)
				.saturating_sub(usize::from(!output.is_empty()));
			if output.is_empty()
				|| (!is_blank_line(line)
					&& output.iter().all(|existing| is_blank_line(existing))
					&& remaining_bytes > 0)
			{
				let truncated_line = truncate_string_to_bytes_from_end(line, remaining_bytes);
				output_bytes_count = output_bytes_count + line_bytes - line.len() + truncated_line.len();
				output.insert(0, truncated_line);
				last_line_partial = true;
			}
			break;
		}
		output.insert(0, line.to_string());
		output_bytes_count += line_bytes;
	}

	if output.len() >= max_lines && output_bytes_count <= max_bytes {
		truncated_by = TruncatedBy::Lines;
	}

	let output_content = output.join("\n");
	let final_output_bytes = output_content.len();
	TruncationResult {
		content: output_content,
		truncated: true,
		truncated_by: Some(truncated_by),
		total_lines,
		total_bytes,
		output_lines: output.len(),
		output_bytes: final_output_bytes,
		last_line_partial,
		first_line_exceeds_limit: false,
		max_lines,
		max_bytes,
	}
}

fn truncate_string_to_bytes_from_end(text: &str, max_bytes: usize) -> String {
	let bytes = text.as_bytes();
	if bytes.len() <= max_bytes {
		return text.to_string();
	}
	let mut start = bytes.len() - max_bytes;
	while start < bytes.len() && (bytes[start] & 0xc0) == 0x80 {
		start += 1;
	}
	String::from_utf8_lossy(&bytes[start..]).into_owned()
}

/// Truncate a single line to `max_chars` UTF-16 units, adding `... [truncated]`.
pub fn truncate_line(line: &str, max_chars: Option<usize>) -> (String, bool) {
	let max_chars = max_chars.unwrap_or(GREP_MAX_LINE_LENGTH);
	if line.encode_utf16().count() <= max_chars {
		return (line.to_string(), false);
	}
	(format!("{}... [truncated]", slice_head(line, max_chars)), true)
}

/// At most the first `max_units` UTF-16 units of `text`, without splitting a pair.
pub fn slice_head(text: &str, max_units: usize) -> String {
	let units: Vec<u16> = text.encode_utf16().collect();
	let end = max_units.min(units.len());
	let end = if end > 0
		&& is_high_surrogate(units[end - 1])
		&& units.get(end).map(|unit| is_low_surrogate(*unit)).unwrap_or(false)
	{
		end - 1
	} else {
		end
	};
	String::from_utf16_lossy(&units[..end])
}

/// At most the last `max_units` UTF-16 units of `text`, without splitting a pair.
pub fn slice_tail(text: &str, max_units: usize) -> String {
	if max_units == 0 {
		return String::new();
	}
	let units: Vec<u16> = text.encode_utf16().collect();
	let start = units.len().saturating_sub(max_units);
	let start =
		if start > 0 && start < units.len() && is_low_surrogate(units[start]) && is_high_surrogate(units[start - 1]) {
			start + 1
		} else {
			start
		};
	String::from_utf16_lossy(&units[start..])
}

fn is_high_surrogate(code: u16) -> bool {
	(0xd800..=0xdbff).contains(&code)
}

fn is_low_surrogate(code: u16) -> bool {
	(0xdc00..=0xdfff).contains(&code)
}

#[cfg(test)]
mod tests {
	use super::*;

	#[test]
	fn head_no_truncation() {
		let result = truncate_head("a\nb\n", TruncationOptions::default());
		assert!(!result.truncated);
		assert_eq!(result.total_lines, 2);
	}

	#[test]
	fn head_limits_lines() {
		let result = truncate_head(
			"a\nb\nc",
			TruncationOptions {
				max_lines: Some(2),
				max_bytes: None,
			},
		);
		assert!(result.truncated);
		assert_eq!(result.truncated_by, Some(TruncatedBy::Lines));
		assert_eq!(result.content, "a\nb");
	}

	#[test]
	fn tail_keeps_end() {
		let result = truncate_tail(
			"a\nb\nc",
			TruncationOptions {
				max_lines: Some(2),
				max_bytes: None,
			},
		);
		assert_eq!(result.content, "b\nc");
	}

	#[test]
	fn format_sizes() {
		assert_eq!(format_size(500), "500B");
		assert_eq!(format_size(2048), "2.0KB");
		assert_eq!(format_size(2 * 1024 * 1024), "2.0MB");
	}

	const EMOJI: &str = "\u{1F600}";

	fn has_lone_surrogate(text: &str) -> bool {
		let units: Vec<u16> = text.encode_utf16().collect();
		for (index, unit) in units.iter().enumerate() {
			if is_high_surrogate(*unit)
				&& units
					.get(index + 1)
					.map(|next| !is_low_surrogate(*next))
					.unwrap_or(true)
			{
				return true;
			}
			if is_low_surrogate(*unit) && (index == 0 || !is_high_surrogate(units[index - 1])) {
				return true;
			}
		}
		false
	}

	#[test]
	fn truncate_line_does_not_cut_emoji() {
		let line = format!("{}{}tail", "a".repeat(499), EMOJI);
		let (text, was_truncated) = truncate_line(&line, Some(500));
		assert!(was_truncated);
		assert_eq!(text, format!("{}... [truncated]", "a".repeat(499)));
		assert!(!has_lone_surrogate(&text));
	}

	#[test]
	fn slice_head_tail_preserve_pairs() {
		let text = format!("{EMOJI}x{EMOJI}");
		let length = text.encode_utf16().count();
		for units in 0..=length + 1 {
			let head = slice_head(&text, units);
			let tail = slice_tail(&text, units);
			assert!(!has_lone_surrogate(&head));
			assert!(!has_lone_surrogate(&tail));
			assert!(text.starts_with(&head));
			assert!(text.ends_with(&tail));
		}
		assert_eq!(slice_head("abcdef", 3), "abc");
		assert_eq!(slice_tail("abcdef", 3), "def");
		assert_eq!(slice_head("abc", 0), "");
		assert_eq!(slice_tail("abc", 0), "");
	}
}
