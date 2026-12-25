//! Port of `packages/coding-agent/src/utils/syntax-highlight.ts`.
//!
//! Highlight.js 10.7.3 grammar tables are evaluated in an embedded QuickJS runtime from bundled
//! JS assets generated from the reference package, so highlighting and lazy language loading match
//! the reference exactly. `render_highlighted_html` is the shared span-to-theme renderer.

use std::cell::RefCell;
use std::collections::BTreeMap;
use std::sync::OnceLock;
use std::sync::atomic::{AtomicBool, Ordering};

use regex::Regex;
use rquickjs::{Context, Function, Runtime};

use crate::utils::html::decode_html_entity_at;

/// A formatter for an `hljs-*` scope, returning the styled text.
pub type HighlightFormatter = Box<dyn Fn(&str) -> String>;
/// Scope name -> formatter; `default` formats unscoped text.
pub type HighlightTheme = BTreeMap<String, HighlightFormatter>;

#[derive(Default)]
pub struct HighlightOptions {
	pub language: Option<String>,
	pub ignore_illegals: Option<bool>,
	pub language_subset: Option<Vec<String>>,
	pub theme: Option<HighlightTheme>,
}

static LANGUAGES_LOADED: AtomicBool = AtomicBool::new(false);

const EAGER_JS: &str = include_str!("assets/highlight_eager.js");
const ALL_JS: &str = include_str!("assets/highlight_all.js");

struct Highlighter {
	_runtime: Runtime,
	context: Context,
	all_loaded: bool,
}

thread_local! {
	static HIGHLIGHTER: RefCell<Option<Highlighter>> = const { RefCell::new(None) };
}

fn create_highlighter() -> Result<Highlighter, String> {
	let runtime = Runtime::new().map_err(|error| error.to_string())?;
	let context = Context::full(&runtime).map_err(|error| error.to_string())?;
	context
		.with(|ctx| {
			ctx.eval::<(), _>(EAGER_JS.as_bytes())
				.map_err(|error| error.to_string())?;
			Ok(())
		})
		.map_err(|error: String| error)?;
	Ok(Highlighter {
		_runtime: runtime,
		context,
		all_loaded: false,
	})
}

fn ensure_all_languages(highlighter: &mut Highlighter) -> Result<(), String> {
	if highlighter.all_loaded {
		return Ok(());
	}
	highlighter
		.context
		.with(|ctx| {
			ctx.eval::<(), _>(ALL_JS.as_bytes())
				.map_err(|error| error.to_string())?;
			Ok(())
		})
		.map_err(|error: String| error)?;
	highlighter.all_loaded = true;
	Ok(())
}

fn with_highlighter<R>(function: impl FnOnce(&mut Highlighter) -> Result<R, String>) -> Result<R, String> {
	HIGHLIGHTER.with(|cell| {
		let mut slot = cell.borrow_mut();
		if slot.is_none() {
			*slot = Some(create_highlighter()?);
		}
		let highlighter = slot.as_mut().expect("highlighter initialized");
		if LANGUAGES_LOADED.load(Ordering::SeqCst) && !highlighter.all_loaded {
			ensure_all_languages(highlighter)?;
		}
		function(highlighter)
	})
}

fn call_highlight(
	code: &str,
	language: Option<String>,
	ignore_illegals: Option<bool>,
	language_subset: Option<Vec<String>>,
) -> Result<String, String> {
	with_highlighter(|highlighter| {
		highlighter.context.with(|ctx| {
			let function: Function = ctx
				.globals()
				.get("__rustyHljsHighlight")
				.map_err(|error| error.to_string())?;
			let html: String = function
				.call((code, language, ignore_illegals, language_subset))
				.map_err(|error| error.to_string())?;
			Ok(html)
		})
	})
}

fn call_supports(name: &str) -> Result<bool, String> {
	with_highlighter(|highlighter| {
		highlighter.context.with(|ctx| {
			let function: Function = ctx
				.globals()
				.get("__rustyHljsSupports")
				.map_err(|error| error.to_string())?;
			let supported: bool = function.call((name,)).map_err(|error| error.to_string())?;
			Ok(supported)
		})
	})
}

fn call_language_count() -> Result<usize, String> {
	with_highlighter(|highlighter| {
		highlighter.context.with(|ctx| {
			let function: Function = ctx
				.globals()
				.get("__rustyHljsCount")
				.map_err(|error| error.to_string())?;
			let count: usize = function.call(()).map_err(|error| error.to_string())?;
			Ok(count)
		})
	})
}

/// Number of registered highlight grammars; grows after all languages load.
pub fn get_highlight_language_count() -> usize {
	call_language_count().unwrap_or(0)
}

/// Register the deferred highlight.js language set.
pub async fn load_all_highlight_languages() {
	let _ = with_highlighter(|highlighter| {
		ensure_all_languages(highlighter)?;
		Ok(())
	});
	LANGUAGES_LOADED.store(true, Ordering::SeqCst);
}

/// Whether a highlight language or alias is registered.
pub fn supports_language(name: &str) -> bool {
	call_supports(name).unwrap_or(false)
}

fn class_attribute_regex() -> &'static Regex {
	static RE: OnceLock<Regex> = OnceLock::new();
	RE.get_or_init(|| Regex::new(r#"\sclass\s*=\s*(?:"([^"]*)"|'([^']*)')"#).expect("valid class regex"))
}

fn get_scope_from_span_tag(tag: &str) -> Option<&str> {
	let captures = class_attribute_regex().captures(tag)?;
	let class_value = captures.get(1).or_else(|| captures.get(2))?.as_str();
	if class_value.is_empty() {
		return None;
	}
	for class_name in class_value.split_whitespace() {
		if let Some(scope) = class_name.strip_prefix("hljs-") {
			return Some(scope);
		}
	}
	None
}

fn get_scope_formatter<'a>(scope: &str, theme: &'a HighlightTheme) -> Option<&'a HighlightFormatter> {
	if let Some(formatter) = theme.get(scope) {
		return Some(formatter);
	}
	if let Some((prefix, _)) = scope.split_once('.')
		&& let Some(formatter) = theme.get(prefix)
	{
		return Some(formatter);
	}
	if let Some((prefix, _)) = scope.split_once('-')
		&& let Some(formatter) = theme.get(prefix)
	{
		return Some(formatter);
	}
	None
}

fn get_active_formatter<'a>(scopes: &[Option<&str>], theme: &'a HighlightTheme) -> Option<&'a HighlightFormatter> {
	for scope in scopes.iter().rev() {
		let Some(scope) = scope else {
			continue;
		};
		if let Some(formatter) = get_scope_formatter(scope, theme) {
			return Some(formatter);
		}
	}
	theme.get("default")
}

fn is_span_open_tag_start(html: &str, index: usize) -> bool {
	if !html[index..].starts_with("<span") {
		return false;
	}
	matches!(
		html.as_bytes().get(index + 5),
		Some(b'>' | b' ' | b'\t' | b'\n' | b'\r')
	)
}

fn flush_text(output: &mut String, text_buffer: &mut String, scopes: &[Option<&str>], theme: &HighlightTheme) {
	if text_buffer.is_empty() {
		return;
	}
	if let Some(formatter) = get_active_formatter(scopes, theme) {
		let mut first = true;
		for line in text_buffer.split('\n') {
			if !first {
				output.push('\n');
			}
			first = false;
			if !line.is_empty() {
				output.push_str(&formatter(line));
			}
		}
	} else {
		output.push_str(text_buffer);
	}
	text_buffer.clear();
}

/// Convert highlight.js-style HTML spans into theme-formatted text.
pub fn render_highlighted_html(html: &str, theme: &HighlightTheme) -> String {
	let mut output = String::new();
	let mut text_buffer = String::new();
	let mut scopes: Vec<Option<&str>> = Vec::new();
	let mut index = 0;
	while index < html.len() {
		if is_span_open_tag_start(html, index)
			&& let Some(relative) = html[index + 5..].find('>')
		{
			let tag_end = index + 5 + relative;
			flush_text(&mut output, &mut text_buffer, &scopes, theme);
			let tag = &html[index..=tag_end];
			let scope = get_scope_from_span_tag(tag);
			scopes.push(scope);
			index = tag_end + 1;
			continue;
		}

		if html[index..].starts_with("</span>") {
			flush_text(&mut output, &mut text_buffer, &scopes, theme);
			scopes.pop();
			index += "</span>".len();
			continue;
		}

		if html.as_bytes()[index] == b'&'
			&& let Some(decoded) = decode_html_entity_at(html, index)
		{
			text_buffer.push_str(&decoded.text);
			index += decoded.length;
			continue;
		}

		let Some(ch) = html[index..].chars().next() else {
			break;
		};
		text_buffer.push(ch);
		index += ch.len_utf8();
	}
	flush_text(&mut output, &mut text_buffer, &scopes, theme);
	output
}

fn escape_html(text: &str) -> String {
	let mut out = String::with_capacity(text.len());
	for ch in text.chars() {
		match ch {
			'&' => out.push_str("&amp;"),
			'<' => out.push_str("&lt;"),
			'>' => out.push_str("&gt;"),
			'"' => out.push_str("&quot;"),
			'\'' => out.push_str("&#x27;"),
			other => out.push(other),
		}
	}
	out
}

fn highlight_rendered(code: &str, options: &HighlightOptions) -> String {
	let language = options.language.clone();
	let known = language.as_deref().map(supports_language).unwrap_or(true);
	let html = if known {
		call_highlight(code, language, options.ignore_illegals, options.language_subset.clone())
			.unwrap_or_else(|_| escape_html(code))
	} else {
		escape_html(code)
	};
	let empty_theme = HighlightTheme::new();
	let theme = options.theme.as_ref().unwrap_or(&empty_theme);
	render_highlighted_html(&html, theme)
}

/// Highlight code, returning theme-formatted text (HTML entities decoded).
pub fn highlight(code: &str, options: Option<&HighlightOptions>) -> String {
	match options {
		Some(options) => highlight_rendered(code, options),
		None => {
			let options = HighlightOptions::default();
			highlight_rendered(code, &options)
		}
	}
}

#[cfg(test)]
mod tests {
	use super::*;

	fn theme_with_keyword_and_number() -> HighlightTheme {
		let mut theme = HighlightTheme::new();
		theme.insert(String::from("keyword"), Box::new(|text| format!("[keyword:{text}]")));
		theme.insert(String::from("number"), Box::new(|text| format!("[number:{text}]")));
		theme
	}

	#[test]
	fn renders_highlighted_spans_with_theme() {
		let mut theme = HighlightTheme::new();
		theme.insert(String::from("keyword"), Box::new(|text| format!("[keyword:{text}]")));
		let rendered = render_highlighted_html("<span class=\"hljs-keyword\">const</span> value", &theme);
		assert_eq!(rendered, "[keyword:const] value");
	}

	#[test]
	fn decodes_html_entities_emitted_by_highlighter() {
		let rendered = render_highlighted_html(
			"&lt;tag attr=&quot;value&quot;&gt;&amp;#x41;&#65;&lt;/tag&gt;",
			&HighlightTheme::new(),
		);
		assert_eq!(rendered, "<tag attr=\"value\">&#x41;A</tag>");
	}

	#[test]
	fn inherits_parent_formatting_for_nested_scopes() {
		let interpolation = format!("${{{}}}", "x");
		let html = format!("<span class=\"hljs-string\">a<span class=\"hljs-subst\">{interpolation}</span>b</span>");
		let mut theme = HighlightTheme::new();
		theme.insert(String::from("string"), Box::new(|text| format!("[string:{text}]")));
		assert_eq!(
			render_highlighted_html(&html, &theme),
			format!("[string:a][string:{interpolation}][string:b]")
		);
	}

	#[test]
	fn keeps_parent_formatting_across_unscoped_spans() {
		let mut theme = HighlightTheme::new();
		theme.insert(String::from("string"), Box::new(|text| format!("[string:{text}]")));
		assert_eq!(
			render_highlighted_html(
				"<span class=\"hljs-string\">a<span class=\"language-xml\">b</span>c</span>",
				&theme
			),
			"[string:a][string:b][string:c]"
		);
	}

	#[test]
	fn supports_prefix_scopes_and_default_fallback() {
		let mut theme = HighlightTheme::new();
		theme.insert(String::from("string"), Box::new(|text| format!("[string:{text}]")));
		theme.insert(String::from("default"), Box::new(|text| format!("[default:{text}]")));
		let rendered = render_highlighted_html("plain <span class=\"hljs-string-interpolated\">value</span>", &theme);
		assert_eq!(rendered, "[default:plain ][string:value]");
	}

	fn startup_language_state() -> (bool, usize) {
		static STATE: OnceLock<(bool, usize)> = OnceLock::new();
		*STATE.get_or_init(|| (supports_language("ada"), get_highlight_language_count()))
	}

	#[tokio::test]
	async fn eager_and_lazy_languages() {
		let eager = [
			"python",
			"java",
			"go",
			"javascript",
			"json",
			"cpp",
			"typescript",
			"php",
			"ruby",
			"c",
			"csharp",
			"nix",
			"bash",
			"rust",
			"scala",
			"kotlin",
			"swift",
			"dart",
			"groovy",
			"perl",
			"lua",
		];
		let (ada_loaded_at_startup, languages_at_startup) = startup_language_state();
		for language in eager {
			assert!(supports_language(language), "eager language {language}");
		}
		assert!(supports_language("ts"));
		assert!(supports_language("js"));
		assert!(!ada_loaded_at_startup);
		assert_eq!(languages_at_startup, eager.len());
		load_all_highlight_languages().await;
		assert!(supports_language("ada"));
		assert!(supports_language("html"));
		assert_eq!(get_highlight_language_count(), 191);
	}

	#[test]
	fn highlights_code_with_highlight_js() {
		assert!(supports_language("typescript"));
		let theme = theme_with_keyword_and_number();
		let rendered = highlight(
			"const value = 1",
			Some(&HighlightOptions {
				language: Some(String::from("typescript")),
				ignore_illegals: Some(true),
				language_subset: None,
				theme: Some(theme),
			}),
		);
		assert!(rendered.contains("[keyword:const]"), "{rendered}");
		assert!(rendered.contains("[number:1]"), "{rendered}");
	}

	#[tokio::test]
	async fn highlights_rust_and_html_scopes() {
		let _ = startup_language_state();
		let theme = theme_with_keyword_and_number();
		let rust = highlight(
			"fn main() { let x = 42; }",
			Some(&HighlightOptions {
				language: Some(String::from("rust")),
				theme: Some(theme),
				..Default::default()
			}),
		);
		assert!(rust.contains("[keyword:fn]"), "{rust}");
		assert!(rust.contains("[keyword:let]"), "{rust}");
		assert!(rust.contains("[number:42]"), "{rust}");

		load_all_highlight_languages().await;
		let mut name_theme = HighlightTheme::new();
		name_theme.insert(String::from("name"), Box::new(|text| format!("[name:{text}]")));
		let html = highlight(
			"<div></div>",
			Some(&HighlightOptions {
				language: Some(String::from("html")),
				theme: Some(name_theme),
				..Default::default()
			}),
		);
		assert!(html.contains("[name:div]"), "{html}");
	}

	#[test]
	fn auto_detection_and_unknown_language_fall_back_safely() {
		let options = HighlightOptions::default();
		let plain = highlight("just some words", Some(&options));
		assert_eq!(plain, "just some words");
		let unknown = highlight(
			"code",
			Some(&HighlightOptions {
				language: Some(String::from("not-a-language")),
				..Default::default()
			}),
		);
		assert_eq!(unknown, "code");
		let json = highlight("{\"a\": 1}", None);
		assert!(json.contains("1"));
	}
}
