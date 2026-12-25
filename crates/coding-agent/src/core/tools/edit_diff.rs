//! Port of `packages/coding-agent/src/core/tools/edit-diff.ts`.
//!
//! The matching/application logic follows the reference closely. The display and
//! unified diff are produced with the `similar` crate; jsdiff's exact alignment of
//! repeated lines can differ, and `generate_edit_diff` diffs whole contents rather
//! than only the windows around changes (same output, more work on large files).
//! NFKC normalization in fuzzy matching is omitted (no normalization form in the
//! Rust std library), so compatibility-character differences do not fuzzy-match.

use serde_json::{Value, json};
use similar::{ChangeTag, TextDiff};
use unicode_normalization::UnicodeNormalization;

use crate::core::tools::tool::ToolError;
use crate::utils::text::split_bom;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Edit {
	pub old_text: String,
	pub new_text: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TextReplacement {
	pub match_index: usize,
	pub match_length: usize,
	pub new_text: String,
}

#[derive(Debug, Clone)]
pub struct AppliedEditsResult {
	pub base_content: String,
	pub new_content: String,
	pub replacements: Vec<TextReplacement>,
}

pub fn normalize_to_lf(text: &str) -> String {
	text.replace("\r\n", "\n").replace('\r', "\n")
}

/// Line ending of the line containing `offset`.
fn get_line_ending_at(content: &str, offset: usize) -> &'static str {
	let bytes = content.as_bytes();
	let line_feed = content[offset..]
		.find('\n')
		.map(|index| offset + index)
		.or_else(|| content[..offset.min(content.len())].rfind('\n'));
	match line_feed {
		None => {
			if content.contains('\r') {
				"\r"
			} else {
				"\n"
			}
		}
		Some(index) => {
			if index > 0 && bytes[index - 1] == b'\r' {
				"\r\n"
			} else {
				"\n"
			}
		}
	}
}

/// Apply replacements matched in `normalize_to_lf(original)` to `original`.
pub fn apply_replacements_to_original(original_content: &str, replacements: &[TextReplacement]) -> String {
	let bytes = original_content.as_bytes();
	let mut crlf_before = 0usize;
	let mut next_crlf = original_content.find("\r\n");
	let to_original = |offset: usize, crlf_before: &mut usize, next_crlf: &mut Option<usize>| {
		while let Some(index) = *next_crlf {
			if index.saturating_sub(*crlf_before) < offset {
				*crlf_before += 1;
				*next_crlf = original_content[index + 2..].find("\r\n").map(|next| index + 2 + next);
			} else {
				break;
			}
		}
		offset + *crlf_before
	};

	let mut parts: Vec<String> = Vec::new();
	let mut ends_with_cr = false;
	let mut push = |part: &str| {
		if part.is_empty() {
			return;
		}
		if ends_with_cr && part.starts_with('\n') {
			parts.push("\n".to_string());
		}
		parts.push(part.to_string());
		ends_with_cr = part.ends_with('\r');
	};

	let mut position = 0usize;
	for replacement in replacements {
		let start = to_original(replacement.match_index, &mut crlf_before, &mut next_crlf);
		push(&original_content[position.min(bytes.len())..start.min(bytes.len())]);
		let ending = get_line_ending_at(original_content, start.min(bytes.len()));
		let new_text = if ending == "\n" {
			replacement.new_text.clone()
		} else {
			replacement.new_text.replace('\n', ending)
		};
		push(&new_text);
		position = to_original(
			replacement.match_index + replacement.match_length,
			&mut crlf_before,
			&mut next_crlf,
		);
	}
	push(&original_content[position.min(bytes.len())..]);
	parts.concat()
}

/// Normalize text for fuzzy matching (NFKC, trailing whitespace, smart quotes, dashes, spaces).
pub fn normalize_for_fuzzy_match(text: &str) -> String {
	let normalized: String = text.nfkc().collect();
	let trimmed: String = normalized
		.split('\n')
		.map(|line| line.trim_end())
		.collect::<Vec<_>>()
		.join("\n");
	trimmed
		.chars()
		.map(|c| match c {
			'\u{2018}' | '\u{2019}' | '\u{201A}' | '\u{201B}' => '\'',
			'\u{201C}' | '\u{201D}' | '\u{201E}' | '\u{201F}' => '"',
			'\u{2010}' | '\u{2011}' | '\u{2012}' | '\u{2013}' | '\u{2014}' | '\u{2015}' | '\u{2212}' => '-',
			'\u{00A0}' | '\u{2002}'..='\u{200A}' | '\u{202F}' | '\u{205F}' | '\u{3000}' => ' ',
			other => other,
		})
		.collect()
}

fn split_lines_with_endings(content: &str) -> Vec<&str> {
	let mut lines = Vec::new();
	let mut start = 0;
	for (index, byte) in content.bytes().enumerate() {
		if byte == b'\n' {
			lines.push(&content[start..=index]);
			start = index + 1;
		}
	}
	if start < content.len() {
		lines.push(&content[start..]);
	}
	lines
}

#[derive(Debug, Clone, Copy)]
struct LineSpan {
	start: usize,
	end: usize,
}

fn get_line_spans(content: &str) -> Vec<LineSpan> {
	let mut offset = 0;
	split_lines_with_endings(content)
		.into_iter()
		.map(|line| {
			let span = LineSpan {
				start: offset,
				end: offset + line.len(),
			};
			offset = span.end;
			span
		})
		.collect()
}

fn get_replacement_line_range(lines: &[LineSpan], replacement: &TextReplacement) -> Result<(usize, usize), ToolError> {
	let replacement_start = replacement.match_index;
	let replacement_end = replacement.match_index + replacement.match_length;
	let start_line = lines
		.iter()
		.position(|line| replacement_start >= line.start && replacement_start < line.end)
		.ok_or_else(|| ToolError::Message("Replacement range is outside the base content.".into()))?;
	let mut end_line = start_line;
	while end_line < lines.len() && lines[end_line].end < replacement_end {
		end_line += 1;
	}
	if end_line >= lines.len() {
		return Err(ToolError::Message(
			"Replacement range is outside the base content.".into(),
		));
	}
	Ok((start_line, end_line + 1))
}

fn apply_replacements(content: &str, replacements: &[TextReplacement], offset: usize) -> String {
	let mut result = content.to_string();
	for replacement in replacements.iter().rev() {
		let match_index = replacement.match_index.saturating_sub(offset);
		let start = match_index.min(result.len());
		let end = (match_index + replacement.match_length).min(result.len());
		result = format!("{}{}{}", &result[..start], replacement.new_text, &result[end..]);
	}
	result
}

fn widen_replacements_to_lines(
	original_content: &str,
	base_content: &str,
	replacements: &[TextReplacement],
) -> Result<Vec<TextReplacement>, ToolError> {
	let original_lines = get_line_spans(original_content);
	let base_lines = get_line_spans(base_content);
	if original_lines.len() != base_lines.len() {
		return Err(ToolError::Message(
			"Cannot preserve unchanged lines because the base content has a different line count.".into(),
		));
	}
	struct Group {
		start_line: usize,
		end_line: usize,
		replacements: Vec<TextReplacement>,
	}
	let mut groups: Vec<Group> = Vec::new();
	let mut sorted = replacements.to_vec();
	sorted.sort_by_key(|replacement| replacement.match_index);
	for replacement in sorted {
		let (start_line, end_line) = get_replacement_line_range(&base_lines, &replacement)?;
		if let Some(current) = groups.last_mut()
			&& start_line < current.end_line
		{
			current.end_line = current.end_line.max(end_line);
			current.replacements.push(replacement);
			continue;
		}
		groups.push(Group {
			start_line,
			end_line,
			replacements: vec![replacement],
		});
	}
	Ok(groups
		.into_iter()
		.map(|group| {
			let group_start_offset = base_lines[group.start_line].start;
			let group_end_offset = base_lines[group.end_line - 1].end;
			let original_start = original_lines[group.start_line].start;
			TextReplacement {
				match_index: original_start,
				match_length: original_lines[group.end_line - 1].end - original_start,
				new_text: apply_replacements(
					&base_content[group_start_offset..group_end_offset],
					&group.replacements,
					group_start_offset,
				),
			}
		})
		.collect())
}

#[derive(Debug, Clone)]
pub struct FuzzyMatchResult {
	pub found: bool,
	pub index: usize,
	pub match_length: usize,
	pub used_fuzzy_match: bool,
	pub content_for_replacement: String,
}

pub fn fuzzy_find_text(content: &str, old_text: &str) -> FuzzyMatchResult {
	if let Some(index) = content.find(old_text) {
		return FuzzyMatchResult {
			found: true,
			index,
			match_length: old_text.len(),
			used_fuzzy_match: false,
			content_for_replacement: content.to_string(),
		};
	}
	let fuzzy_content = normalize_for_fuzzy_match(content);
	let fuzzy_old_text = normalize_for_fuzzy_match(old_text);
	if let Some(index) = fuzzy_content.find(&fuzzy_old_text) {
		return FuzzyMatchResult {
			found: true,
			index,
			match_length: fuzzy_old_text.len(),
			used_fuzzy_match: true,
			content_for_replacement: fuzzy_content,
		};
	}
	FuzzyMatchResult {
		found: false,
		index: 0,
		match_length: 0,
		used_fuzzy_match: false,
		content_for_replacement: content.to_string(),
	}
}

fn count_occurrences(content: &str, old_text: &str) -> usize {
	let fuzzy_content = normalize_for_fuzzy_match(content);
	let fuzzy_old_text = normalize_for_fuzzy_match(old_text);
	if fuzzy_old_text.is_empty() {
		return 0;
	}
	fuzzy_content.matches(&fuzzy_old_text).count()
}

fn not_found_error(path: &str, edit_index: usize, total: usize) -> ToolError {
	if total == 1 {
		ToolError::Message(format!(
			"Could not find the exact text in {path}. The old text must match exactly including all whitespace and newlines."
		))
	} else {
		ToolError::Message(format!(
			"Could not find edits[{edit_index}] in {path}. The oldText must match exactly including all whitespace and newlines."
		))
	}
}

fn duplicate_error(path: &str, edit_index: usize, total: usize, occurrences: usize) -> ToolError {
	if total == 1 {
		ToolError::Message(format!(
			"Found {occurrences} occurrences of the text in {path}. The text must be unique. Please provide more context to make it unique."
		))
	} else {
		ToolError::Message(format!(
			"Found {occurrences} occurrences of edits[{edit_index}] in {path}. Each oldText must be unique. Please provide more context to make it unique."
		))
	}
}

fn empty_old_text_error(path: &str, edit_index: usize, total: usize) -> ToolError {
	if total == 1 {
		ToolError::Message(format!("oldText must not be empty in {path}."))
	} else {
		ToolError::Message(format!("edits[{edit_index}].oldText must not be empty in {path}."))
	}
}

fn no_change_error(path: &str, total: usize) -> ToolError {
	if total == 1 {
		ToolError::Message(format!(
			"No changes made to {path}. The replacement produced identical content. This might indicate an issue with special characters or the text not existing as expected."
		))
	} else {
		ToolError::Message(format!(
			"No changes made to {path}. The replacements produced identical content."
		))
	}
}

/// Apply one or more exact-text replacements to LF-normalized content.
pub fn apply_edits_to_normalized_content(
	normalized_content: &str,
	edits: &[Edit],
	path: &str,
) -> Result<AppliedEditsResult, ToolError> {
	let normalized_edits: Vec<Edit> = edits
		.iter()
		.map(|edit| Edit {
			old_text: normalize_to_lf(&edit.old_text),
			new_text: normalize_to_lf(&edit.new_text),
		})
		.collect();

	for (index, edit) in normalized_edits.iter().enumerate() {
		if edit.old_text.is_empty() {
			return Err(empty_old_text_error(path, index, normalized_edits.len()));
		}
	}

	let initial_matches: Vec<FuzzyMatchResult> = normalized_edits
		.iter()
		.map(|edit| fuzzy_find_text(normalized_content, &edit.old_text))
		.collect();
	let used_fuzzy_match = initial_matches.iter().any(|matched| matched.used_fuzzy_match);
	let replacement_base_content = if used_fuzzy_match {
		normalize_for_fuzzy_match(normalized_content)
	} else {
		normalized_content.to_string()
	};

	let mut matched_edits: Vec<(usize, TextReplacement)> = Vec::new();
	for (index, edit) in normalized_edits.iter().enumerate() {
		let match_result = fuzzy_find_text(&replacement_base_content, &edit.old_text);
		if !match_result.found {
			return Err(not_found_error(path, index, normalized_edits.len()));
		}
		let occurrences = count_occurrences(&replacement_base_content, &edit.old_text);
		if occurrences > 1 {
			return Err(duplicate_error(path, index, normalized_edits.len(), occurrences));
		}
		matched_edits.push((
			index,
			TextReplacement {
				match_index: match_result.index,
				match_length: match_result.match_length,
				new_text: edit.new_text.clone(),
			},
		));
	}

	matched_edits.sort_by_key(|(_, replacement)| replacement.match_index);
	for pair in matched_edits.windows(2) {
		let (previous_index, previous) = &pair[0];
		let (current_index, current) = &pair[1];
		if previous.match_index + previous.match_length > current.match_index {
			return Err(ToolError::Message(format!(
				"edits[{previous_index}] and edits[{current_index}] overlap in {path}. Merge them into one edit or target disjoint regions."
			)));
		}
	}

	let base_content = normalized_content.to_string();
	let replacements: Vec<TextReplacement> = if used_fuzzy_match {
		widen_replacements_to_lines(
			normalized_content,
			&replacement_base_content,
			&matched_edits.iter().map(|(_, r)| r.clone()).collect::<Vec<_>>(),
		)?
	} else {
		matched_edits.into_iter().map(|(_, replacement)| replacement).collect()
	};
	let new_content = apply_replacements(&base_content, &replacements, 0);
	if base_content == new_content {
		return Err(no_change_error(path, normalized_edits.len()));
	}
	Ok(AppliedEditsResult {
		base_content,
		new_content,
		replacements,
	})
}

/// Generate a standard unified patch.
pub fn generate_unified_patch(path: &str, old_content: &str, new_content: &str, context_lines: usize) -> String {
	TextDiff::from_lines(old_content, new_content)
		.unified_diff()
		.context_radius(context_lines)
		.header(path, path)
		.to_string()
}

fn count_lines(text: &str) -> usize {
	text.matches('\n').count() + 1
}

/// Generate a display diff with line numbers and context.
pub fn generate_diff_string(old_content: &str, new_content: &str, context_lines: usize) -> (String, Option<usize>) {
	let width = count_lines(old_content).max(count_lines(new_content)).to_string().len();
	let diff = TextDiff::from_lines(old_content, new_content);
	let mut output: Vec<String> = Vec::new();
	let mut first_changed_line: Option<usize> = None;
	for (group_index, group) in diff.grouped_ops(context_lines).iter().enumerate() {
		if group_index > 0 {
			output.push(format!(" {} ...", " ".repeat(width)));
		}
		for op in group {
			for change in diff.iter_changes(op) {
				let raw = change.value().trim_end_matches('\n');
				match change.tag() {
					ChangeTag::Equal => {
						let number = change.old_index().map(|index| index + 1).unwrap_or(0);
						output.push(format!(" {:>width$} {}", number, raw, width = width));
					}
					ChangeTag::Delete => {
						let number = change.old_index().map(|index| index + 1).unwrap_or(0);
						output.push(format!("-{:>width$} {}", number, raw, width = width));
					}
					ChangeTag::Insert => {
						let number = change.new_index().map(|index| index + 1).unwrap_or(0);
						if first_changed_line.is_none() {
							first_changed_line = Some(number);
						}
						output.push(format!("+{:>width$} {}", number, raw, width = width));
					}
				}
			}
		}
	}
	(output.join("\n"), first_changed_line)
}

#[derive(Debug, Clone)]
pub struct EditDiff {
	pub diff: String,
	pub patch: String,
	pub first_changed_line: Option<usize>,
}

/// Display diff and unified patch of an edit, as returned in `details`.
pub fn generate_edit_diff(path: &str, base_content: &str, new_content: &str, _context_lines: usize) -> EditDiff {
	let (diff, first_changed_line) = generate_diff_string(base_content, new_content, 4);
	let patch = generate_unified_patch(path, base_content, new_content, 4);
	EditDiff {
		diff,
		patch,
		first_changed_line,
	}
}

pub fn edit_diff_json(diff: &EditDiff) -> Value {
	let mut map = serde_json::Map::new();
	map.insert("diff".into(), json!(diff.diff));
	map.insert("patch".into(), json!(diff.patch));
	if let Some(line) = diff.first_changed_line {
		map.insert("firstChangedLine".into(), json!(line));
	}
	Value::Object(map)
}

/// An access failure as `edit` reports it.
pub fn access_error_text(error: &ToolError) -> String {
	match error {
		ToolError::Message(message) => message.clone(),
		ToolError::Aborted => "Operation aborted".into(),
	}
}

/// Read and apply edits without writing, for preview callers.
pub fn compute_edits_diff(path: &str, edits: &[Edit], cwd: &str) -> Result<EditDiff, ToolError> {
	let candidates = crate::core::tools::path_utils::read_candidates(path, cwd);
	let lookup =
		crate::core::tools::path_utils::find_existing(&candidates, crate::core::tools::path_utils::local_entry, None)?;
	let candidate = match lookup {
		crate::core::tools::path_utils::PathLookup::Unchecked { candidate }
		| crate::core::tools::path_utils::PathLookup::Found { candidate, .. } => candidate,
		crate::core::tools::path_utils::PathLookup::Missing { candidate, .. } => {
			return Err(ToolError::Message(format!(
				"Could not edit file: {}.",
				candidate.spelling
			)));
		}
		crate::core::tools::path_utils::PathLookup::Failed { candidate, error } => {
			return Err(ToolError::Message(format!(
				"Could not edit file: {}. {}.",
				candidate.spelling, error
			)));
		}
	};
	let raw_content =
		std::fs::read_to_string(&candidate.absolute_path).map_err(|error| ToolError::Message(error.to_string()))?;
	let (_, content) = split_bom(&raw_content);
	let normalized_content = normalize_to_lf(content);
	let applied = apply_edits_to_normalized_content(&normalized_content, edits, &candidate.spelling)?;
	Ok(generate_edit_diff(
		&candidate.spelling,
		&applied.base_content,
		&applied.new_content,
		4,
	))
}

#[cfg(test)]
mod tests {
	use super::*;

	#[test]
	fn fuzzy_normalization_applies_nfkc() {
		assert_eq!(normalize_for_fuzzy_match("\u{ff21}"), "A");
		let edits = vec![Edit {
			old_text: "A".into(),
			new_text: "B".into(),
		}];
		let result = apply_edits_to_normalized_content("\u{ff21}", &edits, "p").unwrap();
		assert_eq!(result.new_content, "B");
	}
}
