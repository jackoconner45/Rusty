//! Port of `packages/coding-agent/src/modes/interactive/components/mermaid.ts`.
//!
//! Diagram layout and ANSI styling run through the reference `lovely-mermaid` package bundled into
//! QuickJS, and Markdown tokenization uses the ported Marked lexer.

use std::cell::RefCell;
use std::rc::Rc;
use std::sync::Arc;

use rquickjs::{Context, Function, Runtime};
use rusty_tui::marked::{Token, lex};
use rusty_tui::terminal_image::get_capabilities;
use serde::Deserialize;
use serde_json::json;

use crate::core::settings_schema::MermaidRenderingMode;
use crate::modes::interactive::components::markdown_transform::{MarkdownTransformContext, MarkdownTransformer};
use crate::modes::interactive::theme::theme::Theme;

pub struct MermaidTransformerOptions {
	pub get_mode: Rc<dyn Fn() -> MermaidRenderingMode>,
	pub theme: Option<Arc<Theme>>,
}

const MERMAID_JS: &str = include_str!("assets/mermaid.js");

struct MermaidRuntime {
	_runtime: Runtime,
	context: Context,
}

thread_local! {
	static MERMAID_RUNTIME: RefCell<Option<MermaidRuntime>> = const { RefCell::new(None) };
}

fn with_mermaid_runtime<R>(function: impl FnOnce(&mut MermaidRuntime) -> Result<R, String>) -> Result<R, String> {
	MERMAID_RUNTIME.with(|cell| {
		let mut slot = cell.borrow_mut();
		if slot.is_none() {
			let runtime = Runtime::new().map_err(|error| error.to_string())?;
			let context = Context::full(&runtime).map_err(|error| error.to_string())?;
			context
				.with(|ctx| {
					ctx.eval::<(), _>(MERMAID_JS.as_bytes())
						.map_err(|error| error.to_string())?;
					Ok(())
				})
				.map_err(|error: String| error)?;
			*slot = Some(MermaidRuntime {
				_runtime: runtime,
				context,
			});
		}
		function(slot.as_mut().expect("mermaid runtime initialized"))
	})
}

#[derive(Debug, Deserialize)]
struct RenderedArt {
	plain: Vec<String>,
	width: f64,
	warnings: Vec<String>,
}

#[derive(Debug)]
struct MermaidArt {
	raw_json: String,
	plain: Vec<String>,
	width: f64,
	warnings: Vec<String>,
}

fn render_art(source: &str) -> Result<Option<MermaidArt>, String> {
	with_mermaid_runtime(|runtime| {
		runtime.context.with(|ctx| {
			let function: Function = ctx
				.globals()
				.get("__rustyMermaidRender")
				.map_err(|error| error.to_string())?;
			let raw_json: String = function.call((source,)).map_err(|error| error.to_string())?;
			if raw_json == "null" {
				return Ok(None);
			}
			if let Ok(value) = serde_json::from_str::<serde_json::Value>(&raw_json)
				&& let Some(error) = value.get("__error").and_then(serde_json::Value::as_str)
			{
				return Err(error.to_string());
			}
			let parsed: RenderedArt = serde_json::from_str(&raw_json).map_err(|error| error.to_string())?;
			Ok(Some(MermaidArt {
				raw_json,
				plain: parsed.plain,
				width: parsed.width,
				warnings: parsed.warnings,
			}))
		})
	})
}

fn themed_lines(art: &MermaidArt, theme: &Theme) -> Result<Vec<String>, String> {
	let foreground = |color: &'static str| {
		let ansi = theme.get_fg_ansi(color);
		if ansi.len() >= 2 {
			ansi[2..ansi.len() - 1].to_string()
		} else {
			String::new()
		}
	};
	let accent = foreground("accent");
	let theme_json = json!({
		"border": foreground("borderMuted"),
		"text": foreground("text"),
		"edge": accent,
		"edgeLabel": foreground("text"),
		"title": format!("1;{accent}"),
	});
	with_mermaid_runtime(|runtime| {
		runtime.context.with(|ctx| {
			let function: Function = ctx
				.globals()
				.get("__rustyMermaidToAnsi")
				.map_err(|error| error.to_string())?;
			let result: String = function
				.call((
					art.raw_json.clone(),
					theme_json.to_string(),
					get_capabilities().hyperlinks,
				))
				.map_err(|error| error.to_string())?;
			if let Ok(value) = serde_json::from_str::<serde_json::Value>(&result)
				&& let Some(error) = value.get("__error").and_then(serde_json::Value::as_str)
			{
				return Err(error.to_string());
			}
			serde_json::from_str(&result).map_err(|error| error.to_string())
		})
	})
}

fn code_span(line: &str) -> String {
	let content = if line.is_empty() { "\u{00a0}" } else { line };
	let chars: Vec<char> = content.chars().collect();
	let mut longest_run = 0usize;
	let mut current_run = 0usize;
	for ch in &chars {
		if *ch == '`' {
			current_run += 1;
			longest_run = longest_run.max(current_run);
		} else {
			current_run = 0;
		}
	}
	let fence = "`".repeat(longest_run + 1);
	let padding = if content.starts_with('`') || content.ends_with('`') {
		" "
	} else {
		""
	};
	format!("{fence}{padding}{content}{padding}{fence}")
}

fn is_mermaid_code_token(token: &Token) -> bool {
	matches!(
		token,
		Token::Code { lang: Some(lang), .. }
			if lang
				.split_whitespace()
				.next()
				.is_some_and(|word| word.eq_ignore_ascii_case("mermaid"))
	)
}

fn width_text(width: f64) -> String {
	if width.fract() == 0.0 {
		format!("{}", width as i64)
	} else {
		format!("{width}")
	}
}

/// Create a transformer that renders Mermaid code blocks as Unicode terminal diagrams.
pub fn create_mermaid_markdown_transformer(options: MermaidTransformerOptions) -> MarkdownTransformer {
	Rc::new(move |markdown: &str, context: &MarkdownTransformContext| {
		let mode = (options.get_mode)();
		if mode == MermaidRenderingMode::Off
			|| !matches!(context.message_type, "user" | "assistant" | "summary")
			|| (context.is_streaming && mode != MermaidRenderingMode::Streaming)
			|| !markdown.to_ascii_lowercase().contains("mermaid")
		{
			return None;
		}
		let lexed = lex(markdown);
		let mut output = String::new();
		let mut changed = false;
		let with_warning = |raw: &str, warning: String| {
			let styled = options
				.theme
				.as_ref()
				.map(|theme| theme.fg("warning", &warning))
				.unwrap_or(warning);
			format!("{raw}\n{}  \n", code_span(&styled))
		};
		for token in &lexed.tokens {
			let raw = token.raw();
			if !is_mermaid_code_token(token) {
				output.push_str(raw);
				continue;
			}
			let Token::Code { text, .. } = token else {
				output.push_str(raw);
				continue;
			};
			changed = true;
			let art = match render_art(text) {
				Ok(Some(art)) => art,
				Ok(None) => {
					output.push_str(raw);
					continue;
				}
				Err(_) => {
					output.push_str(raw);
					continue;
				}
			};
			if !context.is_streaming && !art.warnings.is_empty() {
				let suffix = if art.warnings.len() > 1 {
					format!(" (+{} more)", art.warnings.len() - 1)
				} else {
					String::new()
				};
				let warning = format!("Mermaid diagram not rendered: {}{suffix}", art.warnings[0]);
				output.push_str(&with_warning(raw, warning));
				continue;
			}
			if art.width > context.available_width as f64 {
				if context.is_streaming {
					output.push_str(raw);
					continue;
				}
				let warning = format!(
					"Mermaid diagram not rendered: needs {} columns, {} available",
					width_text(art.width),
					context.available_width
				);
				output.push_str(&with_warning(raw, warning));
				continue;
			}
			let lines = match &options.theme {
				Some(theme) => themed_lines(&art, theme).unwrap_or_else(|_| art.plain.clone()),
				None => art.plain.clone(),
			};
			output.push_str(
				&lines
					.iter()
					.map(|line| code_span(line))
					.collect::<Vec<_>>()
					.join("  \n"),
			);
			output.push('\n');
		}
		if changed && output != markdown {
			Some(output)
		} else {
			None
		}
	})
}

#[cfg(test)]
mod tests {
	use super::*;
	use rusty_tui::terminal_image::{ImageProtocol, TerminalCapabilities, reset_capabilities_cache, set_capabilities};
	use std::cell::Cell;

	fn transformer(mode: Rc<Cell<MermaidRenderingMode>>, theme: Option<Arc<Theme>>) -> MarkdownTransformer {
		let get_mode = {
			let mode = Rc::clone(&mode);
			Rc::new(move || mode.get()) as Rc<dyn Fn() -> MermaidRenderingMode>
		};
		create_mermaid_markdown_transformer(MermaidTransformerOptions { get_mode, theme })
	}

	fn context(is_streaming: bool, available_width: usize) -> MarkdownTransformContext {
		MarkdownTransformContext {
			message_type: "assistant",
			is_streaming,
			available_width,
			message_id: None,
			timestamp: None,
		}
	}

	#[test]
	fn renders_mermaid_diagrams_and_respects_modes() {
		let mode = Rc::new(Cell::new(MermaidRenderingMode::Streaming));
		let transform = transformer(Rc::clone(&mode), None);
		let markdown = "Before\n\n```mermaid\nflowchart LR\n  A[Start] --> B[Done]\n```\nAfter";
		let rendered = transform(markdown, &context(false, 100)).expect("mermaid transformed");
		assert!(rendered.contains("Before"));
		assert!(rendered.contains("┌───────┐"));
		assert!(rendered.contains("│ Start ├───▶│ Done │"));
		assert!(rendered.contains("└───────┘    └──────┘`\nAfter"));
		assert!(!rendered.contains("```mermaid"));

		let unsupported = "```mermaid\ngantt\n  title Plan\n```";
		assert_eq!(transform(unsupported, &context(false, 100)), None);
		let oversized = "```mermaid\nflowchart LR\n  A[Start] --> B[Done]\n```";
		assert_eq!(transform(oversized, &context(true, 10)), None);
		let narrow = transform(oversized, &context(false, 10)).expect("warning");
		assert!(narrow.contains("```mermaid"));
		assert!(narrow.contains("`Mermaid diagram not rendered: needs 21 columns, 10 available`"));

		// Case-insensitive fence language.
		let upper = "```MERMAID\nflowchart LR\n  A[Start] --> B[Done]\n```";
		assert!(
			transform(upper, &context(false, 100))
				.unwrap()
				.contains("│ Start ├───▶│ Done │")
		);

		mode.set(MermaidRenderingMode::Off);
		assert_eq!(transform(markdown, &context(false, 100)), None);
		let final_mode = Rc::new(Cell::new(MermaidRenderingMode::Final));
		let final_transform = transformer(Rc::clone(&final_mode), None);
		assert_eq!(final_transform(markdown, &context(true, 100)), None);
		assert!(final_transform(markdown, &context(false, 100)).is_some());

		let wrong_type = MarkdownTransformContext {
			message_type: "thinking",
			is_streaming: false,
			available_width: 100,
			message_id: None,
			timestamp: None,
		};
		mode.set(MermaidRenderingMode::Streaming);
		assert_eq!(transform(markdown, &wrong_type), None);
	}

	#[test]
	fn warns_on_partial_diagrams_and_sizes_errors() {
		let mode = Rc::new(Cell::new(MermaidRenderingMode::Streaming));
		let transform = transformer(Rc::clone(&mode), None);
		let markdown = "```mermaid\nflowchart LR\n  A --> B\n  broken !\n```";
		let final_rendered = transform(markdown, &context(false, 100)).expect("warning");
		assert!(final_rendered.contains(markdown));
		assert!(final_rendered.contains("`Mermaid diagram not rendered: dropped, expected a link: \"!\"`"));
		assert!(!final_rendered.contains("more)"));
		let streaming = transform(markdown, &context(true, 100)).expect("partial render");
		assert!(!streaming.contains("Mermaid diagram not rendered"));
		assert!(streaming.contains("│ broken │"));

		let narrow = "```mermaid\nflowchart LR\n  A[Start] --> B[Done]\n```";
		let oversized_invalid = "```mermaid\nflowchart LR\n  A[Start] --> B[Done]\n  C-->\n```";
		let warning = transform(oversized_invalid, &context(false, 10)).unwrap();
		assert!(warning.contains("Mermaid diagram not rendered: dropped, link has no target"));
		assert!(!warning.contains("columns"));
		assert_eq!(transform(narrow, &context(true, 10)), None);
	}

	#[test]
	fn themed_lines_and_links_follow_capabilities() {
		let mode = Rc::new(Cell::new(MermaidRenderingMode::Streaming));
		let theme = Arc::new(
			crate::modes::interactive::theme::theme::load_theme_from_path(
				concat!(env!("CARGO_MANIFEST_DIR"), "/src/modes/interactive/theme/dark.json"),
				None,
			)
			.unwrap(),
		);
		let theme_for_transform = Arc::clone(&theme);
		let transform = transformer(Rc::clone(&mode), Some(theme_for_transform));
		set_capabilities(TerminalCapabilities {
			images: ImageProtocol::None,
			true_color: true,
			hyperlinks: true,
		});
		let markdown = "```mermaid\nflowchart TD\n  A[Docs] --> B[Done]\n  click A \"https://example.com/docs\"\n```";
		let linked = transform(markdown, &context(false, 100)).expect("themed");
		assert!(linked.contains("\x1b]8;;https://example.com/docs\x1b\\"));
		set_capabilities(TerminalCapabilities {
			images: ImageProtocol::None,
			true_color: true,
			hyperlinks: false,
		});
		let unlinked = transform(markdown, &context(false, 100)).expect("themed");
		assert!(!unlinked.contains("\x1b]8;;"));
		assert!(!unlinked.contains("https://example.com/docs"));
		reset_capabilities_cache();
	}
}
