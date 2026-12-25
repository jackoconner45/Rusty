//! Port of `packages/coding-agent/src/modes/interactive/components/diff.ts`.

use std::sync::LazyLock;

use regex::Regex;
use similar::{ChangeTag, TextDiff};

use crate::modes::interactive::theme::theme::theme;

// JS treats `-` after `+` as a literal class member; Rust regex requires escaping it.
static LINE_RE: LazyLock<Regex> =
	LazyLock::new(|| Regex::new(r"^([+\-\s])(\s*\d*)\s(.*)$").expect("diff line pattern"));

fn parse_diff_line(line: &str) -> Option<(String, String, String)> {
	let captures = LINE_RE.captures(line)?;
	Some((
		captures.get(1)?.as_str().to_owned(),
		captures.get(2)?.as_str().to_owned(),
		captures.get(3)?.as_str().to_owned(),
	))
}

fn replace_tabs(text: &str) -> String {
	text.replace('\t', "   ")
}

fn leading_whitespace(text: &str) -> &str {
	let end = text
		.char_indices()
		.find(|(_, ch)| !ch.is_whitespace())
		.map(|(index, _)| index)
		.unwrap_or(text.len());
	&text[..end]
}

fn render_intra_line_diff(old_content: &str, new_content: &str) -> (String, String) {
	let old_chars: Vec<char> = old_content.chars().collect();
	let new_chars: Vec<char> = new_content.chars().collect();
	let mut common_indent_chars = 0usize;
	while common_indent_chars < old_chars.len()
		&& common_indent_chars < new_chars.len()
		&& old_chars[common_indent_chars] == new_chars[common_indent_chars]
		&& old_chars[common_indent_chars].is_whitespace()
	{
		common_indent_chars += 1;
	}
	let common_indent: String = old_chars[..common_indent_chars].iter().collect();
	let old_rest: String = old_chars[common_indent_chars..].iter().collect();
	let new_rest: String = new_chars[common_indent_chars..].iter().collect();
	let diff = TextDiff::from_words(old_rest.as_str(), new_rest.as_str());
	let mut removed_line = common_indent.clone();
	let mut added_line = common_indent;
	let mut is_first_removed = true;
	let mut is_first_added = true;
	for change in diff.iter_all_changes() {
		let value = change.value();
		match change.tag() {
			ChangeTag::Delete => {
				let mut value = value.to_owned();
				if is_first_removed {
					let ws = leading_whitespace(&value).len();
					removed_line.push_str(&value[..ws]);
					value = value[ws..].to_owned();
					is_first_removed = false;
				}
				if !value.is_empty() {
					removed_line.push_str(&theme().inverse(&value));
				}
			}
			ChangeTag::Insert => {
				let mut value = value.to_owned();
				if is_first_added {
					let ws = leading_whitespace(&value).len();
					added_line.push_str(&value[..ws]);
					value = value[ws..].to_owned();
					is_first_added = false;
				}
				if !value.is_empty() {
					added_line.push_str(&theme().inverse(&value));
				}
			}
			ChangeTag::Equal => {
				removed_line.push_str(value);
				added_line.push_str(value);
			}
		}
	}
	(removed_line, added_line)
}

#[derive(Debug, Clone, Default)]
pub struct RenderDiffOptions {
	pub file_path: Option<String>,
}

pub fn render_diff(diff_text: &str, _options: RenderDiffOptions) -> String {
	let lines: Vec<&str> = diff_text.split('\n').collect();
	let mut result: Vec<String> = Vec::new();
	let mut i = 0usize;
	while i < lines.len() {
		let line = lines[i];
		let Some((prefix, line_num, content)) = parse_diff_line(line) else {
			result.push(theme().fg("toolDiffContext", line));
			i += 1;
			continue;
		};
		if prefix == "-" {
			let mut removed: Vec<(String, String)> = Vec::new();
			while i < lines.len() {
				let Some((p, num, body)) = parse_diff_line(lines[i]) else {
					break;
				};
				if p != "-" {
					break;
				}
				removed.push((num, body));
				i += 1;
			}
			let mut added: Vec<(String, String)> = Vec::new();
			while i < lines.len() {
				let Some((p, num, body)) = parse_diff_line(lines[i]) else {
					break;
				};
				if p != "+" {
					break;
				}
				added.push((num, body));
				i += 1;
			}
			if removed.len() == 1 && added.len() == 1 {
				let (removed_num, removed_content) = &removed[0];
				let (added_num, added_content) = &added[0];
				let (removed_line, added_line) =
					render_intra_line_diff(&replace_tabs(removed_content), &replace_tabs(added_content));
				result.push(theme().fg("toolDiffRemoved", &format!("-{removed_num} {removed_line}")));
				result.push(theme().fg("toolDiffAdded", &format!("+{added_num} {added_line}")));
			} else {
				for (num, body) in removed {
					result.push(theme().fg("toolDiffRemoved", &format!("-{num} {}", replace_tabs(&body))));
				}
				for (num, body) in added {
					result.push(theme().fg("toolDiffAdded", &format!("+{num} {}", replace_tabs(&body))));
				}
			}
		} else if prefix == "+" {
			result.push(theme().fg("toolDiffAdded", &format!("+{line_num} {}", replace_tabs(&content))));
			i += 1;
		} else {
			result.push(theme().fg("toolDiffContext", &format!(" {line_num} {}", replace_tabs(&content))));
			i += 1;
		}
	}
	result.join("\n")
}
