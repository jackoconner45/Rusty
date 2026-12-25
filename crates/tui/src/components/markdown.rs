//! Port of `packages/tui/src/components/markdown.ts`.
//!
//! Lexing goes through `crate::marked` (marked v18 plus the same tokenizer overrides), and rendering
//! mirrors the reference component line for line, including ANSI styling and padding.

use std::collections::HashMap;

use crate::latex::{RenderLatexOptions, render_latex_with_options};
use crate::marked::{self, ListItem, TableCell, Token};
use crate::terminal_image::{get_capabilities, hyperlink};
use crate::tui::{Component, is_image_line};
use crate::utils::{apply_background_to_line, flatten_lines, visible_width, wrap_text_with_ansi};

pub type StyleFn = Box<dyn Fn(&str) -> String>;
pub type HighlightCodeFn = Box<dyn Fn(&str, Option<&str>) -> Vec<String>>;
pub type ResolveLinkFn = Box<dyn Fn(&str) -> Option<String>>;
pub type TransformFn = Box<dyn Fn(&str, usize) -> String>;
/// Transform used by [`MarkdownOptions::transform`]; shared so the option stays cloneable.
pub type SharedTransformFn = std::rc::Rc<dyn Fn(&str, usize) -> String>;

fn identity() -> StyleFn {
	Box::new(|text| text.to_string())
}

/// Default text styling for markdown content.
#[derive(Default)]
pub struct DefaultTextStyle {
	pub color: Option<StyleFn>,
	pub bg_color: Option<StyleFn>,
	pub bold: bool,
	pub italic: bool,
	pub strikethrough: bool,
	pub underline: bool,
}

/// Theme functions for markdown elements.
pub struct MarkdownTheme {
	pub heading: StyleFn,
	pub link: StyleFn,
	pub link_url: StyleFn,
	pub code: StyleFn,
	pub code_block: StyleFn,
	pub code_block_border: StyleFn,
	pub quote: StyleFn,
	pub quote_border: StyleFn,
	pub hr: StyleFn,
	pub list_bullet: StyleFn,
	pub bold: StyleFn,
	pub italic: StyleFn,
	pub strikethrough: StyleFn,
	pub underline: StyleFn,
	pub highlight_code: Option<HighlightCodeFn>,
	pub code_block_indent: String,
	pub resolve_link: Option<ResolveLinkFn>,
	pub show_link_urls: bool,
}

impl Default for MarkdownTheme {
	fn default() -> Self {
		Self {
			heading: identity(),
			link: identity(),
			link_url: identity(),
			code: identity(),
			code_block: identity(),
			code_block_border: identity(),
			quote: identity(),
			quote_border: identity(),
			hr: identity(),
			list_bullet: identity(),
			bold: identity(),
			italic: identity(),
			strikethrough: identity(),
			underline: identity(),
			highlight_code: None,
			code_block_indent: "  ".to_string(),
			resolve_link: None,
			show_link_urls: false,
		}
	}
}

#[derive(Clone, Default)]
pub struct MarkdownOptions {
	/// Preserve source list markers instead of normalizing them.
	pub preserve_ordered_list_markers: bool,
	/// Preserve source backslash escapes instead of normalizing escaped punctuation.
	pub preserve_backslash_escapes: bool,
	/// Transform source Markdown before parsing, with the exact width available for content.
	pub transform: Option<SharedTransformFn>,
	/// Render supported LaTeX math expressions as Unicode text (default: true).
	pub render_latex: Option<bool>,
	/// Override the terminal's OSC 8 support (parity harness); `None` asks the terminal.
	pub hyperlinks: Option<bool>,
}

#[derive(Clone, Copy)]
enum StyleKind {
	Default,
	Heading(usize),
	Plain,
}

struct InlineStyleContext {
	kind: StyleKind,
	style_prefix: String,
}

struct ListView<'a> {
	items: &'a [ListItem],
	ordered: bool,
	start: usize,
	loose: bool,
}

struct RenderedBlock {
	width: isize,
	next_token_type: Option<&'static str>,
	lines: Vec<String>,
	highlighted_code: HashMap<String, Vec<String>>,
}

pub struct Markdown {
	text: String,
	padding_x: usize,
	padding_y: usize,
	theme: MarkdownTheme,
	default_text_style: Option<DefaultTextStyle>,
	options: MarkdownOptions,
	default_style_prefix: Option<String>,
	cached_text: Option<String>,
	cached_width: Option<usize>,
	cached_lines: Option<Vec<String>>,
	cached_tokens: Option<(String, Vec<Token>)>,
	blocks: Option<HashMap<String, RenderedBlock>>,
	block_highlighted_code: Option<HashMap<String, Vec<String>>>,
}

fn strip_html_comments(html: &str) -> String {
	let mut out = String::new();
	let mut cursor = 0;
	while let Some(offset) = html[cursor..].find("<!--") {
		let start = cursor + offset;
		out.push_str(&html[cursor..start]);
		match html[start + 4..].find("-->") {
			Some(end) => cursor = start + 4 + end + 3,
			None => {
				cursor = html.len();
				break;
			}
		}
	}
	out.push_str(&html[cursor.min(html.len())..]);
	out
}

fn trim_partial_closing_fences(tokens: &mut [Token]) {
	let Some(last) = tokens.last_mut() else {
		return;
	};
	match last {
		Token::List { items, .. } => {
			if let Some(item) = items.last_mut() {
				trim_partial_closing_fences(&mut item.tokens);
			}
		}
		Token::Blockquote { tokens, .. } => trim_partial_closing_fences(tokens),
		Token::Code { raw, text, .. } => {
			let marker: String = raw.chars().take_while(|ch| *ch == '`' || *ch == '~').collect();
			let last_line = raw.split('\n').next_back().unwrap_or("");
			let marker_char = marker.chars().next();
			if marker.len() < 3
				|| last_line.is_empty()
				|| last_line.chars().count() >= marker.len()
				|| marker_char.is_none_or(|ch| !last_line.chars().all(|value| value == ch))
			{
				return;
			}
			let keep = text.len().saturating_sub(last_line.len());
			let mut value = text[..keep].to_string();
			if value.ends_with('\n') {
				value.pop();
			}
			*text = value;
		}
		_ => {}
	}
}

fn remove_html_comment_blocks(tokens: &mut Vec<Token>) {
	let mut index = tokens.len();
	while index > 0 {
		index -= 1;
		let remove = match &mut tokens[index] {
			Token::List { items, .. } => {
				for item in items.iter_mut() {
					remove_html_comment_blocks(&mut item.tokens);
				}
				false
			}
			Token::Blockquote { tokens, .. } => {
				remove_html_comment_blocks(tokens);
				false
			}
			Token::Html { raw, .. } => strip_html_comments(raw).trim().is_empty(),
			_ => false,
		};
		if remove {
			tokens.remove(index);
			let is_space = |list: &Vec<Token>, at: usize| matches!(list.get(at), Some(Token::Space { .. }));
			if is_space(tokens, index) && (index == 0 || is_space(tokens, index - 1)) {
				tokens.remove(index);
			} else if index == tokens.len() && index >= 1 && is_space(tokens, index - 1) {
				tokens.remove(index - 1);
				index -= 1;
			}
		}
	}
}

fn default_link_url(href: &str) -> Option<String> {
	let lower = href.to_ascii_lowercase();
	if lower.starts_with("http:")
		|| lower.starts_with("https:")
		|| lower.starts_with("mailto:")
		|| lower.starts_with("file:")
	{
		Some(href.to_string())
	} else {
		None
	}
}

impl Markdown {
	pub fn new(text: impl Into<String>, padding_x: usize, padding_y: usize, theme: MarkdownTheme) -> Self {
		Self::with_style(text, padding_x, padding_y, theme, None, None)
	}

	pub fn with_style(
		text: impl Into<String>,
		padding_x: usize,
		padding_y: usize,
		theme: MarkdownTheme,
		default_text_style: Option<DefaultTextStyle>,
		options: Option<MarkdownOptions>,
	) -> Self {
		Self {
			text: text.into(),
			padding_x,
			padding_y,
			theme,
			default_text_style,
			options: options.unwrap_or_default(),
			default_style_prefix: None,
			cached_text: None,
			cached_width: None,
			cached_lines: None,
			cached_tokens: None,
			blocks: None,
			block_highlighted_code: None,
		}
	}

	pub fn with_options(mut self, options: MarkdownOptions) -> Self {
		self.options = options;
		self
	}

	pub fn set_text(&mut self, text: impl Into<String>) {
		self.text = text.into();
		self.clear_render_cache();
	}

	pub fn text(&self) -> &str {
		&self.text
	}

	fn clear_render_cache(&mut self) {
		self.cached_text = None;
		self.cached_width = None;
		self.cached_lines = None;
	}

	fn apply_style(&self, kind: StyleKind, text: &str) -> String {
		match kind {
			StyleKind::Plain => text.to_string(),
			StyleKind::Heading(1) => (self.theme.heading)(&(self.theme.bold)(&(self.theme.underline)(text))),
			StyleKind::Heading(_) => (self.theme.heading)(&(self.theme.bold)(text)),
			StyleKind::Default => self.apply_default_style(text),
		}
	}

	fn apply_default_style(&self, text: &str) -> String {
		let Some(style) = &self.default_text_style else {
			return text.to_string();
		};
		let mut styled = text.to_string();
		if let Some(color) = &style.color {
			styled = color(&styled);
		}
		if style.bold {
			styled = (self.theme.bold)(&styled);
		}
		if style.italic {
			styled = (self.theme.italic)(&styled);
		}
		if style.strikethrough {
			styled = (self.theme.strikethrough)(&styled);
		}
		if style.underline {
			styled = (self.theme.underline)(&styled);
		}
		styled
	}

	fn default_style_prefix(&mut self) -> String {
		if self.default_text_style.is_none() {
			return String::new();
		}
		if let Some(prefix) = &self.default_style_prefix {
			return prefix.clone();
		}
		let sentinel = "\u{0}";
		let styled = self.apply_default_style(sentinel);
		let prefix = match styled.find(sentinel) {
			Some(index) => styled[..index].to_string(),
			None => String::new(),
		};
		self.default_style_prefix = Some(prefix.clone());
		prefix
	}

	fn apply_block_text_style(&self, text: &str, context: Option<&InlineStyleContext>) -> String {
		match context {
			Some(context) => self.apply_style(context.kind, text),
			None => self.apply_default_style(text),
		}
	}

	fn style_prefix(style_fn: &dyn Fn(&str) -> String) -> String {
		let sentinel = "\u{0}";
		let styled = style_fn(sentinel);
		match styled.find(sentinel) {
			Some(index) => styled[..index].to_string(),
			None => String::new(),
		}
	}

	fn kind_prefix(&self, kind: StyleKind) -> String {
		let sentinel = "\u{0}";
		let styled = self.apply_style(kind, sentinel);
		match styled.find(sentinel) {
			Some(index) => styled[..index].to_string(),
			None => String::new(),
		}
	}

	fn quote_line(&self, text: &str) -> String {
		(self.theme.quote)(&(self.theme.italic)(text))
	}

	fn hyperlinks_enabled(&self) -> bool {
		self.options.hyperlinks.unwrap_or_else(|| get_capabilities().hyperlinks)
	}

	fn render_token(
		&mut self,
		token: &Token,
		width: usize,
		next_token_type: Option<&str>,
		style_context: Option<&InlineStyleContext>,
	) -> Vec<String> {
		let mut lines: Vec<String> = Vec::new();
		match token {
			Token::Heading { depth, tokens, .. } => {
				let heading_level = *depth;
				let heading_prefix = format!("{} ", "#".repeat(heading_level));
				let kind = StyleKind::Heading(heading_level);
				let heading_context = InlineStyleContext {
					kind,
					style_prefix: self.kind_prefix(kind),
				};
				let heading_text = self.render_inline_tokens(tokens, Some(&heading_context));
				let styled_heading = if heading_level >= 3 {
					format!("{}{}", self.apply_style(kind, &heading_prefix), heading_text)
				} else {
					heading_text
				};
				lines.push(styled_heading);
				if next_token_type.is_some_and(|next| next != "space") {
					lines.push(String::new());
				}
			}
			Token::Paragraph { tokens, .. } => {
				let paragraph_text = self.render_inline_tokens(tokens, style_context);
				lines.push(paragraph_text);
				if next_token_type.is_some_and(|next| next != "list" && next != "space") {
					lines.push(String::new());
				}
			}
			Token::Text { .. } => {
				let rendered = self.render_inline_tokens(std::slice::from_ref(token), style_context);
				lines.push(rendered);
			}
			Token::LatexBlock { raw, text, pending } => {
				let mut rendered = if !pending && self.options.render_latex != Some(false) {
					render_latex_with_options(text, RenderLatexOptions { display: true })
				} else {
					None
				};
				if rendered
					.as_deref()
					.is_none_or(|value| value.split('\n').any(|line| visible_width(line) > width))
				{
					rendered = Some(raw.trim().to_string());
				}
				for line in rendered.unwrap_or_default().split('\n') {
					lines.push(self.apply_block_text_style(line, style_context));
				}
				if next_token_type.is_some_and(|next| next != "space") {
					lines.push(String::new());
				}
			}
			Token::Code { text, lang, .. } => {
				let indent = self.theme.code_block_indent.clone();
				lines.push((self.theme.code_block_border)(&format!(
					"```{}",
					lang.clone().unwrap_or_default()
				)));
				if let Some(highlighter) = self.theme.highlight_code.as_ref() {
					let key = format!("{}\u{0}{}", lang.clone().unwrap_or_default(), text);
					let mut highlighted = self
						.block_highlighted_code
						.as_ref()
						.and_then(|map| map.get(&key).cloned());
					if highlighted.is_none() {
						let value = highlighter(text, lang.as_deref());
						if let Some(map) = self.block_highlighted_code.as_mut() {
							map.insert(key, value.clone());
						}
						highlighted = Some(value);
					}
					for line in highlighted.unwrap_or_default() {
						lines.push(format!("{indent}{line}"));
					}
				} else {
					for code_line in text.split('\n') {
						lines.push(format!("{indent}{}", (self.theme.code_block)(code_line)));
					}
				}
				lines.push((self.theme.code_block_border)("```"));
				if next_token_type.is_some_and(|next| next != "space") {
					lines.push(String::new());
				}
			}
			Token::List {
				items,
				ordered,
				start,
				loose,
				..
			} => {
				let list_lines = self.render_list(
					ListView {
						items,
						ordered: *ordered,
						start: *start,
						loose: *loose,
					},
					0,
					width,
					style_context,
				);
				lines.extend(list_lines);
			}
			Token::Table { raw, header, rows, .. } => {
				let table_lines = self.render_table(raw, header, rows, width, next_token_type, style_context);
				lines.extend(table_lines);
			}
			Token::Blockquote { tokens, .. } => {
				let quote_style_prefix = {
					let quote_style = |text: &str| (self.theme.quote)(&(self.theme.italic)(text));
					Self::style_prefix(&quote_style)
				};
				if width < 3 {
					for (index, quote_token) in tokens.iter().enumerate() {
						let next = tokens.get(index + 1).map(|token| token.type_name());
						let child = self.render_token(quote_token, width, next, style_context);
						lines.extend(child);
					}
					return lines;
				}
				let quote_content_width = width - 2;
				let quote_inline_context = InlineStyleContext {
					kind: StyleKind::Plain,
					style_prefix: quote_style_prefix.clone(),
				};
				let mut rendered_quote_lines: Vec<String> = Vec::new();
				for (index, quote_token) in tokens.iter().enumerate() {
					let next = tokens.get(index + 1).map(|token| token.type_name());
					for line in self.render_token(quote_token, quote_content_width, next, Some(&quote_inline_context)) {
						rendered_quote_lines.push(line);
					}
				}
				while rendered_quote_lines.last().is_some_and(|line| line.is_empty()) {
					rendered_quote_lines.pop();
				}
				for quote_line in rendered_quote_lines {
					let styled_line = if quote_style_prefix.is_empty() {
						self.quote_line(&quote_line)
					} else {
						let with_style = quote_line.replace("\u{1b}[0m", &format!("\u{1b}[0m{quote_style_prefix}"));
						self.quote_line(&with_style)
					};
					for wrapped in wrap_text_with_ansi(&styled_line, quote_content_width) {
						lines.push(format!("{}{}", (self.theme.quote_border)("│ "), wrapped));
					}
				}
				if next_token_type.is_some_and(|next| next != "space") {
					lines.push(String::new());
				}
			}
			Token::Hr { .. } => {
				lines.push((self.theme.hr)(&"─".repeat(width.min(80))));
				if next_token_type.is_some_and(|next| next != "space") {
					lines.push(String::new());
				}
			}
			Token::Html { raw, .. } => {
				let cleaned = strip_html_comments(raw).trim().to_string();
				lines.push(self.apply_block_text_style(&cleaned, style_context));
			}
			Token::Space { .. } => lines.push(String::new()),
			other => {
				if let Some(text) = other.text() {
					lines.push(text.to_string());
				}
			}
		}
		lines
	}

	fn render_inline_tokens(&mut self, tokens: &[Token], style_context: Option<&InlineStyleContext>) -> String {
		let mut result = String::new();
		let resolved = match style_context {
			Some(context) => InlineStyleContext {
				kind: context.kind,
				style_prefix: context.style_prefix.clone(),
			},
			None => {
				let prefix = self.default_style_prefix();
				InlineStyleContext {
					kind: StyleKind::Default,
					style_prefix: prefix,
				}
			}
		};
		let style_prefix = resolved.style_prefix.clone();
		let kind = resolved.kind;
		let mut drop_leading_space = false;
		for (index, token) in tokens.iter().enumerate() {
			let mut text_override: Option<String> = None;
			if drop_leading_space
				&& let Token::Text {
					text, tokens: children, ..
				} = token && children.is_empty()
				&& (text.starts_with(' ') || text.starts_with('\t'))
			{
				text_override = Some(text.trim_start_matches([' ', '\t']).to_string());
			}
			drop_leading_space = false;
			match token {
				Token::Latex { raw, text, pending } => {
					let rendered = if !pending && self.options.render_latex != Some(false) {
						render_latex_with_options(text, RenderLatexOptions { display: false })
							.unwrap_or_else(|| raw.clone())
					} else {
						raw.clone()
					};
					push_styled(&mut result, self, kind, &rendered);
				}
				Token::Escape { raw, text } => {
					let value = if self.options.preserve_backslash_escapes {
						raw
					} else {
						text
					};
					push_styled(&mut result, self, kind, value);
				}
				Token::Text {
					text, tokens: children, ..
				} => {
					let value = text_override.as_deref().unwrap_or(text);
					if !children.is_empty() {
						result.push_str(&self.render_inline_tokens(children, Some(&resolved)));
					} else {
						push_styled(&mut result, self, kind, value);
					}
				}
				Token::Paragraph { tokens: children, .. } => {
					result.push_str(&self.render_inline_tokens(children, Some(&resolved)));
				}
				Token::Strong { tokens: children, .. } => {
					let content = self.render_inline_tokens(children, Some(&resolved));
					result.push_str(&(self.theme.bold)(&content));
					result.push_str(&style_prefix);
				}
				Token::Em { tokens: children, .. } => {
					let content = self.render_inline_tokens(children, Some(&resolved));
					result.push_str(&(self.theme.italic)(&content));
					result.push_str(&style_prefix);
				}
				Token::Codespan { text, .. } => {
					result.push_str(&(self.theme.code)(text));
					result.push_str(&style_prefix);
				}
				Token::Link {
					href,
					text,
					tokens: children,
					..
				} => {
					let link_text = self.render_inline_tokens(children, Some(&resolved));
					let url = match &self.theme.resolve_link {
						Some(resolve) => resolve(href),
						None => default_link_url(href),
					};
					let clickable = url.is_some() && self.hyperlinks_enabled();
					let show_target =
						(!clickable || self.theme.show_link_urls) && text != href && format!("mailto:{text}") != *href;
					let target = if show_target {
						(self.theme.link_url)(&format!(" ({href})"))
					} else {
						String::new()
					};
					let Some(url) = url else {
						result.push_str(&link_text);
						result.push_str(&target);
						result.push_str(&style_prefix);
						continue;
					};
					let styled_link = (self.theme.link)(&(self.theme.underline)(&link_text));
					if clickable {
						result.push_str(&hyperlink(&styled_link, &url));
					} else {
						result.push_str(&styled_link);
					}
					result.push_str(&target);
					result.push_str(&style_prefix);
				}
				Token::Br { .. } => result.push('\n'),
				Token::Del { tokens: children, .. } => {
					let content = self.render_inline_tokens(children, Some(&resolved));
					result.push_str(&(self.theme.strikethrough)(&content));
					result.push_str(&style_prefix);
				}
				Token::Html { raw, .. } => {
					if raw.starts_with("<!--") {
						drop_leading_space = index == 0
							|| tokens[index - 1].raw().ends_with(' ')
							|| tokens[index - 1].raw().ends_with('\t');
					} else {
						push_styled(&mut result, self, kind, raw);
					}
				}
				other => {
					if let Some(text) = other.text() {
						push_styled(&mut result, self, kind, text);
					}
				}
			}
		}
		while !style_prefix.is_empty() && result.ends_with(&style_prefix) {
			let length = result.len() - style_prefix.len();
			result.truncate(length);
		}
		result
	}

	fn ordered_list_marker(item: &ListItem) -> Option<String> {
		let raw = item.raw.as_str();
		let trimmed = raw.trim_start_matches(' ');
		if raw.len() - trimmed.len() > 3 {
			return None;
		}
		let digits: String = trimmed.chars().take_while(|ch| ch.is_ascii_digit()).collect();
		if digits.is_empty() || digits.len() > 9 {
			return None;
		}
		let mut chars = trimmed[digits.len()..].chars();
		let delimiter = chars.next()?;
		if delimiter != '.' && delimiter != ')' {
			return None;
		}
		if !chars.as_str().starts_with([' ', '\t']) {
			return None;
		}
		Some(format!("{digits}{delimiter} "))
	}

	fn unordered_list_marker(item: &ListItem) -> Option<String> {
		let raw = item.raw.as_str();
		let trimmed = raw.trim_start_matches(' ');
		if raw.len() - trimmed.len() > 3 {
			return None;
		}
		let marker = trimmed.chars().next()?;
		if marker != '-' && marker != '+' && marker != '*' {
			return None;
		}
		let rest = &trimmed[marker.len_utf8()..];
		if rest.starts_with([' ', '\t']) || rest.is_empty() || rest.starts_with('\n') {
			Some(format!("{marker} "))
		} else {
			None
		}
	}

	fn render_list(
		&mut self,
		list: ListView<'_>,
		depth: usize,
		width: usize,
		style_context: Option<&InlineStyleContext>,
	) -> Vec<String> {
		let ListView {
			items,
			ordered,
			start,
			loose,
		} = list;
		let mut lines: Vec<String> = Vec::new();
		let indent = "    ".repeat(depth);
		for (index, item) in items.iter().enumerate() {
			let is_last_item = index + 1 == items.len();
			let bullet = if ordered {
				if self.options.preserve_ordered_list_markers {
					Self::ordered_list_marker(item).unwrap_or_else(|| format!("{}. ", start + index))
				} else {
					format!("{}. ", start + index)
				}
			} else if self.options.preserve_ordered_list_markers {
				Self::unordered_list_marker(item).unwrap_or_else(|| "- ".to_string())
			} else {
				"- ".to_string()
			};
			let task_marker = if item.task {
				format!("[{}] ", if item.checked == Some(true) { "x" } else { " " })
			} else {
				String::new()
			};
			let marker = format!("{bullet}{task_marker}");
			let first_prefix = format!(
				"{indent}{}{}",
				(self.theme.list_bullet)(&marker),
				style_context.map(|context| context.style_prefix.as_str()).unwrap_or("")
			);
			let continuation_prefix = format!("{indent}{}", " ".repeat(visible_width(&marker)));
			let item_width = width.saturating_sub(visible_width(&first_prefix)).max(1);
			let mut rendered_any_line = false;
			for item_token in &item.tokens {
				if let Token::List {
					items: children,
					ordered: child_ordered,
					start: child_start,
					loose: child_loose,
					..
				} = item_token
				{
					lines.extend(self.render_list(
						ListView {
							items: children,
							ordered: *child_ordered,
							start: *child_start,
							loose: *child_loose,
						},
						depth + 1,
						width,
						style_context,
					));
					rendered_any_line = true;
					continue;
				}
				let item_lines = self.render_token(item_token, item_width, None, style_context);
				for line in item_lines {
					for wrapped_line in wrap_text_with_ansi(&line, item_width) {
						let line_prefix = if rendered_any_line {
							&continuation_prefix
						} else {
							&first_prefix
						};
						lines.push(format!("{line_prefix}{wrapped_line}"));
						rendered_any_line = true;
					}
				}
			}
			if !rendered_any_line {
				lines.push(first_prefix);
			}
			if loose && !is_last_item {
				lines.push(String::new());
			}
		}
		lines
	}

	fn longest_word_width(text: &str, max_width: Option<usize>) -> usize {
		let longest = text.split_whitespace().map(visible_width).max().unwrap_or(0);
		match max_width {
			Some(limit) => longest.min(limit),
			None => longest,
		}
	}

	fn wrap_cell_text(text: &str, max_width: usize, style_prefix: &str) -> Vec<String> {
		let lines = wrap_text_with_ansi(text, max_width.max(1));
		let count = lines.len();
		lines
			.into_iter()
			.enumerate()
			.map(|(index, line)| {
				let reset = if index + 1 < count {
					"\u{1b}[22;23;24;25;27;28;29;39m"
				} else {
					""
				};
				format!("{line}{reset}{style_prefix}")
			})
			.collect()
	}

	fn render_table(
		&mut self,
		raw: &str,
		header: &[TableCell],
		rows: &[Vec<TableCell>],
		available_width: usize,
		next_token_type: Option<&str>,
		style_context: Option<&InlineStyleContext>,
	) -> Vec<String> {
		let mut lines: Vec<String> = Vec::new();
		let num_cols = header.len();
		if num_cols == 0 {
			return lines;
		}
		let border_overhead = 3 * num_cols + 1;
		if available_width < border_overhead + num_cols {
			let mut fallback = if raw.is_empty() {
				Vec::new()
			} else {
				wrap_text_with_ansi(raw, available_width)
			};
			if next_token_type.is_some_and(|next| next != "space") {
				fallback.push(String::new());
			}
			return fallback;
		}
		let available_for_cells = available_width - border_overhead;
		let max_unbroken_word_width = 30;
		let mut natural_widths = vec![0usize; num_cols];
		let mut min_word_widths = vec![0usize; num_cols];
		for index in 0..num_cols {
			let header_text = self.render_inline_tokens(&header[index].tokens, style_context);
			natural_widths[index] = visible_width(&header_text);
			min_word_widths[index] = Self::longest_word_width(&header_text, Some(max_unbroken_word_width)).max(1);
		}
		for row in rows {
			for (index, cell) in row.iter().enumerate() {
				if index >= num_cols {
					continue;
				}
				let cell_text = self.render_inline_tokens(&cell.tokens, style_context);
				natural_widths[index] = natural_widths[index].max(visible_width(&cell_text));
				min_word_widths[index] = min_word_widths[index]
					.max(Self::longest_word_width(&cell_text, Some(max_unbroken_word_width)))
					.max(1);
			}
		}
		let mut min_column_widths = min_word_widths.clone();
		let mut min_cells_width: usize = min_column_widths.iter().sum();
		if min_cells_width > available_for_cells {
			min_column_widths = vec![1; num_cols];
			let remaining = available_for_cells.saturating_sub(num_cols);
			if remaining > 0 {
				let total_weight: usize = min_word_widths.iter().map(|width| width.saturating_sub(1)).sum();
				let growth: Vec<usize> = min_word_widths
					.iter()
					.map(|width| {
						let weight = width.saturating_sub(1);
						if total_weight > 0 {
							(weight as f64 / total_weight as f64 * remaining as f64).floor() as usize
						} else {
							0
						}
					})
					.collect();
				for index in 0..num_cols {
					min_column_widths[index] += growth[index];
				}
				let allocated: usize = growth.iter().sum();
				let mut leftover = remaining - allocated;
				let mut index = 0;
				while leftover > 0 && index < num_cols {
					min_column_widths[index] += 1;
					leftover -= 1;
					index += 1;
				}
			}
			min_cells_width = min_column_widths.iter().sum();
		}
		let total_natural_width: usize = natural_widths.iter().sum::<usize>() + border_overhead;
		let mut column_widths: Vec<usize> = vec![0; num_cols];
		if total_natural_width <= available_width {
			for index in 0..num_cols {
				column_widths[index] = natural_widths[index].max(min_column_widths[index]);
			}
		} else {
			let total_grow_potential: usize = natural_widths
				.iter()
				.enumerate()
				.map(|(index, width)| width.saturating_sub(min_column_widths[index]))
				.sum();
			let extra_width = available_for_cells.saturating_sub(min_cells_width);
			for index in 0..num_cols {
				let min_width = min_column_widths[index];
				let natural_width = natural_widths[index];
				let delta = natural_width.saturating_sub(min_width);
				let grow = if total_grow_potential > 0 {
					(delta as f64 / total_grow_potential as f64 * extra_width as f64).floor() as usize
				} else {
					0
				};
				column_widths[index] = min_width + grow;
			}
			let allocated: usize = column_widths.iter().sum();
			let mut remaining = available_for_cells.saturating_sub(allocated);
			while remaining > 0 {
				let mut grew = false;
				let mut index = 0;
				while index < num_cols && remaining > 0 {
					if column_widths[index] < natural_widths[index] {
						column_widths[index] += 1;
						remaining -= 1;
						grew = true;
					}
					index += 1;
				}
				if !grew {
					break;
				}
			}
		}
		let top_cells: Vec<String> = column_widths.iter().map(|width| "─".repeat(*width)).collect();
		lines.push(format!("┌─{}─┐", top_cells.join("─┬─")));
		let prefix = style_context.map(|context| context.style_prefix.as_str()).unwrap_or("");
		let header_cell_lines: Vec<Vec<String>> = header
			.iter()
			.enumerate()
			.map(|(index, cell)| {
				let text = self.render_inline_tokens(&cell.tokens, style_context);
				Self::wrap_cell_text(&text, column_widths[index], prefix)
			})
			.collect();
		let header_line_count = header_cell_lines.iter().map(Vec::len).max().unwrap_or(0);
		for line_index in 0..header_line_count {
			let parts: Vec<String> = header_cell_lines
				.iter()
				.enumerate()
				.map(|(column, cell_lines)| {
					let text = cell_lines.get(line_index).cloned().unwrap_or_default();
					let pad = column_widths[column].saturating_sub(visible_width(&text));
					(self.theme.bold)(&format!("{text}{}", " ".repeat(pad)))
				})
				.collect();
			lines.push(format!("│ {} │", parts.join(" │ ")));
		}
		let separator_cells: Vec<String> = column_widths.iter().map(|width| "─".repeat(*width)).collect();
		let separator_line = format!("├─{}─┤", separator_cells.join("─┼─"));
		lines.push(separator_line.clone());
		for (row_index, row) in rows.iter().enumerate() {
			let row_cell_lines: Vec<Vec<String>> = row
				.iter()
				.enumerate()
				.map(|(index, cell)| {
					let text = self.render_inline_tokens(&cell.tokens, style_context);
					Self::wrap_cell_text(&text, column_widths[index.min(num_cols - 1)], prefix)
				})
				.collect();
			let row_line_count = row_cell_lines.iter().map(Vec::len).max().unwrap_or(0);
			for line_index in 0..row_line_count {
				let parts: Vec<String> = row_cell_lines
					.iter()
					.enumerate()
					.map(|(column, cell_lines)| {
						let text = cell_lines.get(line_index).cloned().unwrap_or_default();
						let pad = column_widths[column].saturating_sub(visible_width(&text));
						format!("{text}{}", " ".repeat(pad))
					})
					.collect();
				lines.push(format!("│ {} │", parts.join(" │ ")));
			}
			if row_index + 1 < rows.len() {
				lines.push(separator_line.clone());
			}
		}
		let bottom_cells: Vec<String> = column_widths.iter().map(|width| "─".repeat(*width)).collect();
		lines.push(format!("└─{}─┘", bottom_cells.join("─┴─")));
		if next_token_type.is_some_and(|next| next != "space") {
			lines.push(String::new());
		}
		lines
	}

	fn render_block(
		&mut self,
		block: &mut RenderedBlock,
		token: &Token,
		next_token_type: Option<&'static str>,
		width: usize,
		content_width: usize,
	) {
		self.block_highlighted_code = Some(std::mem::take(&mut block.highlighted_code));
		let left_margin = " ".repeat(self.padding_x);
		let right_margin = " ".repeat(self.padding_x);
		let mut lines: Vec<String> = Vec::new();
		let token_lines = self.render_token(token, content_width, next_token_type, None);
		let bg_fn = self
			.default_text_style
			.as_ref()
			.and_then(|style| style.bg_color.as_ref());
		for line in token_lines {
			if is_image_line(&line) {
				lines.extend(line.split('\n').map(|part| part.to_string()));
				continue;
			}
			for wrapped_line in wrap_text_with_ansi(&line, content_width) {
				let with_margins = format!("{left_margin}{wrapped_line}{right_margin}");
				if let Some(bg) = bg_fn {
					lines.push(apply_background_to_line(&with_margins, width, |text| bg(text)));
				} else {
					let padding = width.saturating_sub(visible_width(&with_margins));
					lines.push(format!("{with_margins}{}", " ".repeat(padding)));
				}
			}
		}
		self.block_highlighted_code = None;
		flatten_lines(&lines);
		block.lines = lines;
		block.width = width as isize;
		block.next_token_type = next_token_type;
	}
}

fn push_styled(result: &mut String, markdown: &Markdown, kind: StyleKind, text: &str) {
	result.push_str(
		&text
			.split('\n')
			.map(|segment| markdown.apply_style(kind, segment))
			.collect::<Vec<_>>()
			.join("\n"),
	);
}

impl Component for Markdown {
	fn render(&mut self, width: usize) -> Vec<String> {
		if let Some(lines) = &self.cached_lines
			&& self.cached_width == Some(width)
			&& self.cached_text.as_deref() == Some(self.text.as_str())
		{
			return lines.clone();
		}
		let content_width = width.saturating_sub(self.padding_x * 2).max(1);
		let text = match &self.options.transform {
			Some(transform) => transform(&self.text, content_width),
			None => self.text.clone(),
		};
		if text.trim().is_empty() {
			self.blocks = None;
			self.cached_text = Some(self.text.clone());
			self.cached_width = Some(width);
			self.cached_lines = Some(Vec::new());
			return Vec::new();
		}
		let normalized = text.replace('\t', "   ");
		let tokens = match &self.cached_tokens {
			Some((source, tokens)) if source == &normalized => tokens.clone(),
			_ => {
				let mut lexed = marked::lex(&normalized).tokens;
				trim_partial_closing_fences(&mut lexed);
				remove_html_comment_blocks(&mut lexed);
				self.cached_tokens = Some((normalized.clone(), lexed.clone()));
				lexed
			}
		};
		let mut content_lines: Vec<String> = Vec::new();
		let mut blocks: HashMap<String, RenderedBlock> = HashMap::new();
		for (index, token) in tokens.iter().enumerate() {
			let next = tokens.get(index + 1).map(|token| token.type_name());
			let key = token.raw().to_string();
			let mut block = self
				.blocks
				.as_mut()
				.and_then(|previous| previous.remove(&key))
				.unwrap_or(RenderedBlock {
					width: -1,
					next_token_type: None,
					lines: Vec::new(),
					highlighted_code: HashMap::new(),
				});
			if block.width != width as isize || block.next_token_type != next {
				self.render_block(&mut block, token, next, width, content_width);
			}
			content_lines.extend(block.lines.clone());
			blocks.insert(key, block);
		}
		self.blocks = Some(blocks);
		let empty_line = " ".repeat(width);
		let bg_fn = self
			.default_text_style
			.as_ref()
			.and_then(|style| style.bg_color.as_ref());
		let mut empty_lines: Vec<String> = Vec::new();
		for _ in 0..self.padding_y {
			let line = match bg_fn {
				Some(bg) => apply_background_to_line(&empty_line, width, |text| bg(text)),
				None => empty_line.clone(),
			};
			empty_lines.push(line);
		}
		flatten_lines(&empty_lines);
		let mut result = empty_lines.clone();
		result.extend(content_lines);
		result.extend(empty_lines);
		self.cached_text = Some(self.text.clone());
		self.cached_width = Some(width);
		self.cached_lines = Some(result.clone());
		if result.is_empty() { vec![String::new()] } else { result }
	}

	fn invalidate(&mut self) {
		self.clear_render_cache();
		self.blocks = None;
		self.default_style_prefix = None;
	}
}

#[cfg(test)]
mod tests {
	use super::*;

	fn chalk(styles: &[(&str, &str)]) -> StyleFn {
		let styles: Vec<(String, String)> = styles
			.iter()
			.map(|(open, close)| ((*open).to_string(), (*close).to_string()))
			.collect();
		Box::new(move |text: &str| {
			if text.is_empty() {
				return String::new();
			}
			let open: String = styles.iter().map(|(open, _)| open.as_str()).collect();
			let close: String = styles.iter().rev().map(|(_, close)| close.as_str()).collect();
			text.split('\n')
				.map(|segment| {
					let mut body = segment.to_string();
					for (open, close) in &styles {
						body = body.replace(close.as_str(), &format!("{close}{open}"));
					}
					format!("{open}{body}{close}")
				})
				.collect::<Vec<_>>()
				.join("\n")
		})
	}

	fn bold_cyan() -> StyleFn {
		chalk(&[("\x1b[1m", "\x1b[22m"), ("\x1b[36m", "\x1b[39m")])
	}

	fn bold() -> StyleFn {
		chalk(&[("\x1b[1m", "\x1b[22m")])
	}

	fn chalk_theme() -> MarkdownTheme {
		MarkdownTheme {
			heading: bold_cyan(),
			link: chalk(&[("\x1b[34m", "\x1b[39m")]),
			link_url: chalk(&[("\x1b[2m", "\x1b[22m")]),
			code: chalk(&[("\x1b[33m", "\x1b[39m")]),
			code_block: chalk(&[("\x1b[32m", "\x1b[39m")]),
			code_block_border: chalk(&[("\x1b[2m", "\x1b[22m")]),
			quote: chalk(&[("\x1b[3m", "\x1b[23m")]),
			quote_border: chalk(&[("\x1b[2m", "\x1b[22m")]),
			hr: chalk(&[("\x1b[2m", "\x1b[22m")]),
			list_bullet: chalk(&[("\x1b[36m", "\x1b[39m")]),
			bold: bold(),
			italic: chalk(&[("\x1b[3m", "\x1b[23m")]),
			strikethrough: chalk(&[("\x1b[9m", "\x1b[29m")]),
			underline: chalk(&[("\x1b[4m", "\x1b[24m")]),
			..MarkdownTheme::default()
		}
	}

	#[test]
	fn matches_reference_oracle() {
		let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/markdown_cases.json");
		let raw = std::fs::read_to_string(path).expect("markdown fixture");
		let cases: Vec<serde_json::Value> = serde_json::from_str(&raw).expect("oracle json");
		let mut failures: Vec<String> = Vec::new();
		for case in cases {
			let name = case["name"].as_str().unwrap_or("").to_string();
			let source = case["source"].as_str().unwrap_or("").to_string();
			let width = case["width"].as_u64().unwrap_or(40) as usize;
			let expected: Vec<String> = case["lines"]
				.as_array()
				.unwrap()
				.iter()
				.map(|line| line.as_str().unwrap_or("").to_string())
				.collect();
			let mut padding_x = 0;
			let mut padding_y = 0;
			let mut style = None;
			let mut options = MarkdownOptions::default();
			match name.as_str() {
				"padding" => {
					padding_x = 2;
					padding_y = 1;
				}
				"styled-default" => {
					style = Some(DefaultTextStyle {
						bold: true,
						color: Some(chalk(&[("\x1b[31m", "\x1b[39m")])),
						..Default::default()
					});
				}
				"preserve-markers" => options.preserve_ordered_list_markers = true,
				"preserve-escapes" => options.preserve_backslash_escapes = true,
				"no-latex" => options.render_latex = Some(false),
				"transform" => options.transform = Some(std::rc::Rc::new(|text: &str, _: usize| text.to_uppercase())),
				_ => {}
			}
			options.hyperlinks = Some(true);
			let mut markdown = Markdown::with_style(source, padding_x, padding_y, chalk_theme(), style, Some(options));
			let actual = markdown.render(width);
			if actual != expected {
				let mut diff = format!("--- {name} (width {width})\n");
				let max = actual.len().max(expected.len());
				for index in 0..max {
					let want = expected.get(index).map(String::as_str).unwrap_or("<missing>");
					let got = actual.get(index).map(String::as_str).unwrap_or("<missing>");
					if want != got {
						diff.push_str(&format!("  [{index}] expected {want:?}\n        actual   {got:?}\n"));
					}
				}
				failures.push(diff);
			}
		}
		if !failures.is_empty() {
			panic!("{} markdown mismatches\n{}", failures.len(), failures.join("\n"));
		}
	}
}
