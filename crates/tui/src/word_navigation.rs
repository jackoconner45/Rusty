//! Port of `packages/tui/src/word-navigation.ts`.
//!
//! The reference uses `Intl.Segmenter` word granularity. This port uses UAX-29 word bounds
//! (`split_word_bounds`) and treats a segment as word-like when it contains a letter or digit.

use unicode_segmentation::UnicodeSegmentation;

use crate::utils::is_punctuation_char;

fn is_whitespace_segment(segment: &str) -> bool {
	!segment.is_empty() && segment.chars().all(|c| c.is_whitespace())
}

fn is_word_like(segment: &str) -> bool {
	segment.chars().any(|c| c.is_alphanumeric())
}

fn is_cjk_word_char(ch: char) -> bool {
	let cp = ch as u32;
	matches!(
		cp,
		0x3040..=0x309f
			| 0x30a0..=0x30ff
			| 0x3100..=0x312f
			| 0x3130..=0x318f
			| 0x31f0..=0x31ff
			| 0x3400..=0x4dbf
			| 0x4e00..=0x9fff
			| 0xa960..=0xa97f
			| 0xac00..=0xd7af
			| 0xd7b0..=0xd7ff
			| 0xf900..=0xfaff
			| 0x1100..=0x11ff
			| 0x20000..=0x2fa1f
	) && ch.is_alphabetic()
}

fn is_han_char(ch: char) -> bool {
	let cp = ch as u32;
	matches!(cp, 0x3400..=0x4dbf | 0x4e00..=0x9fff | 0xf900..=0xfaff | 0x20000..=0x2fa1f) && ch.is_alphabetic()
}

fn segments(text: &str) -> Vec<(String, bool)> {
	let mut result: Vec<(String, bool)> = Vec::new();
	let mut han_pending: Vec<char> = Vec::new();
	let flush_han = |result: &mut Vec<(String, bool)>, pending: &mut Vec<char>| {
		if !pending.is_empty() {
			result.push((pending.drain(..).collect(), true));
		}
	};
	for segment in text.split_word_bounds().filter(|s| !s.is_empty()) {
		let is_word = is_word_like(segment);
		if is_word && segment.chars().all(is_han_char) {
			for ch in segment.chars() {
				han_pending.push(ch);
				if han_pending.len() == 2 {
					flush_han(&mut result, &mut han_pending);
				}
			}
			continue;
		}
		flush_han(&mut result, &mut han_pending);
		let cjk_word = is_word && segment.chars().all(is_cjk_word_char);
		if cjk_word
			&& let Some((last, last_word)) = result.last_mut()
			&& *last_word
			&& last.chars().all(is_cjk_word_char)
		{
			last.push_str(segment);
			continue;
		}
		result.push((segment.to_string(), is_word));
	}
	flush_han(&mut result, &mut han_pending);
	result
}

/// Cursor position after moving one word backward from `cursor` (in chars).
pub fn find_word_backward(text: &str, cursor: usize) -> usize {
	if cursor == 0 {
		return 0;
	}
	let before: String = text.chars().take(cursor).collect();
	let mut segs = segments(&before);
	let mut new_cursor = cursor;

	while let Some((segment, _)) = segs.last() {
		if is_whitespace_segment(segment) {
			new_cursor = new_cursor.saturating_sub(segment.chars().count());
			segs.pop();
		} else {
			break;
		}
	}
	if segs.is_empty() {
		return new_cursor;
	}

	let (last, is_word) = segs.last().cloned().unwrap();
	if is_word {
		let chars: Vec<char> = last.chars().collect();
		let last_punct = chars.iter().rposition(|c| is_punctuation_char(*c));
		match last_punct {
			None => new_cursor = new_cursor.saturating_sub(chars.len()),
			Some(index) => new_cursor = new_cursor.saturating_sub(chars.len() - (index + 1)),
		}
	} else {
		while let Some((segment, word)) = segs.last() {
			if *word || is_whitespace_segment(segment) {
				break;
			}
			new_cursor = new_cursor.saturating_sub(segment.chars().count());
			segs.pop();
		}
	}
	new_cursor
}

/// Cursor position after moving one word forward from `cursor` (in chars).
pub fn find_word_forward(text: &str, cursor: usize) -> usize {
	let total = text.chars().count();
	if cursor >= total {
		return total;
	}
	let after: String = text.chars().skip(cursor).collect();
	let segs = segments(&after);
	let mut new_cursor = cursor;
	let mut index = 0usize;

	while index < segs.len() && is_whitespace_segment(&segs[index].0) {
		new_cursor += segs[index].0.chars().count();
		index += 1;
	}
	if index >= segs.len() {
		return new_cursor;
	}

	let (segment, is_word) = &segs[index];
	if *is_word {
		let chars: Vec<char> = segment.chars().collect();
		match chars.iter().position(|c| is_punctuation_char(*c)) {
			Some(position) => new_cursor += position,
			None => new_cursor += chars.len(),
		}
	} else {
		while index < segs.len() {
			let (segment, word) = &segs[index];
			if *word || is_whitespace_segment(segment) {
				break;
			}
			new_cursor += segment.chars().count();
			index += 1;
		}
	}
	new_cursor
}

#[cfg(test)]
mod tests {
	use super::*;

	#[test]
	fn backward_moves() {
		assert_eq!(find_word_backward("hello world", 11), 6);
		assert_eq!(find_word_backward("hello world", 6), 0);
		assert_eq!(find_word_backward("foo-bar", 7), 4);
		assert_eq!(find_word_backward("", 0), 0);
	}

	#[test]
	fn forward_moves() {
		assert_eq!(find_word_forward("hello world", 0), 5);
		assert_eq!(find_word_forward("hello world", 5), 11);
		assert_eq!(find_word_forward("a  b", 1), 4);
	}

	#[test]
	fn backward_structured() {
		assert_eq!(find_word_backward("foo.bar", 7), 4);
		assert_eq!(find_word_backward("foo.bar", 4), 3);
		assert_eq!(find_word_backward("foo.bar", 3), 0);
		assert_eq!(find_word_backward("foo:bar", 7), 4);
		assert_eq!(find_word_backward("path/to/file", 12), 8);
		assert_eq!(find_word_backward("path/to/file", 8), 7);
		assert_eq!(find_word_backward("  hello  ", 9), 2);
		assert_eq!(find_word_backward("  hello  ", 2), 0);
		assert_eq!(find_word_backward("foo...bar", 9), 6);
		assert_eq!(find_word_backward("foo...bar", 6), 3);
		assert_eq!(find_word_backward("hello", 0), 0);
	}

	#[test]
	fn forward_structured() {
		assert_eq!(find_word_forward("foo.bar", 0), 3);
		assert_eq!(find_word_forward("foo.bar", 3), 4);
		assert_eq!(find_word_forward("foo.bar", 4), 7);
		assert_eq!(find_word_forward("path/to/file", 0), 4);
		assert_eq!(find_word_forward("path/to/file", 4), 5);
		assert_eq!(find_word_forward("path/to/file", 5), 7);
		assert_eq!(find_word_forward("path/to/file", 8), 12);
		assert_eq!(find_word_forward("  hello  ", 0), 7);
		assert_eq!(find_word_forward("  hello  ", 7), 9);
		assert_eq!(find_word_forward("foo...bar", 0), 3);
		assert_eq!(find_word_forward("foo...bar", 3), 6);
		assert_eq!(find_word_forward("foo...bar", 6), 9);
	}

	#[test]
	fn cjk_forward_walks_to_end() {
		let text = "你好世界 test";
		let total = text.chars().count();
		let mut pos = 0;
		while pos < total {
			let next = find_word_forward(text, pos);
			if next == pos {
				break;
			}
			pos = next;
		}
		assert_eq!(pos, total);
	}
}
