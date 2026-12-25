//! Ports of `packages/coding-agent/test/export-html-*.test.ts` that do not
//! require executing the viewer JavaScript in a VM. The template script
//! assertions run against the embedded asset the export writes.

use std::fs;
use std::sync::{Arc, Mutex};

use rusty_coding_agent::core::export_html::{
	ExportOptions, RenderedToolResult, SessionData, ansi_lines_to_html,
	constants::{HIGHLIGHT_JS, MARKED_CJK_FRIENDLY_JS, MARKED_JS, TEMPLATE_CSS, TEMPLATE_JS},
	export_from_file, generate_html,
	tool_renderer::{
		AgentToolResult, KeybindingHints, ToolHtmlRendererDeps, ToolRenderContext, ToolRenderResultOptions,
		ToolRenderers, create_tool_html_renderer,
	},
};
use rusty_tui::tui::Component;
use serde_json::{Value, json};

fn temp_session_path(name: &str) -> std::path::PathBuf {
	let unique = format!(
		"rusty-export-{name}-{}-{}.jsonl",
		std::process::id(),
		std::time::SystemTime::now()
			.duration_since(std::time::UNIX_EPOCH)
			.unwrap()
			.as_nanos()
	);
	std::env::temp_dir().join(unique)
}

fn write_session(path: &std::path::Path, cwd: &str) {
	let header = json!({
		"type": "session",
		"version": 3,
		"id": "export-test",
		"timestamp": "1970-01-01T00:00:00.000Z",
		"cwd": cwd,
	});
	let message = json!({
		"type": "message",
		"id": "u1",
		"parentId": null,
		"timestamp": "1970-01-01T00:00:01.000Z",
		"message": {"role": "user", "content": "hello export", "timestamp": 1000},
	});
	fs::write(path, format!("{header}\n{message}\n")).unwrap();
}

#[test]
fn embeds_template_scripts_and_vendor_libraries_unchanged() {
	let cwd = std::env::temp_dir();
	let cwd = cwd.to_string_lossy();
	let session_path = temp_session_path("scripts");
	write_session(&session_path, &cwd);
	let output_path = session_path.with_extension("html");

	let runtime = tokio::runtime::Runtime::new().unwrap();
	let written = runtime
		.block_on(export_from_file(
			session_path.to_str().unwrap(),
			Some(ExportOptions {
				output_path: Some(output_path.to_string_lossy().into_owned()),
				..ExportOptions::default()
			}),
		))
		.unwrap();
	let html = fs::read_to_string(&written).unwrap();

	assert!(html.contains("$${totalCost.toFixed(3)}"));
	assert!(html.starts_with("<!DOCTYPE html>"));
	assert!(html.contains(TEMPLATE_JS));
	assert!(html.contains(MARKED_JS));
	assert!(html.contains(MARKED_CJK_FRIENDLY_JS));
	assert!(html.contains(HIGHLIGHT_JS));
	assert!(html.contains(".ansi-line"));
	assert!(!html.contains("{{THEME_VARS}}"));

	let _ = fs::remove_file(&session_path);
	let _ = fs::remove_file(&written);
}

#[test]
fn embeds_session_data_base64() {
	let data = SessionData {
		header: Some(
			json!({"type": "session", "version": 3, "id": "x"})
				.as_object()
				.unwrap()
				.clone(),
		),
		entries: vec![
			json!({"type": "message", "id": "u1", "message": {"role": "user", "content": "hi"}})
				.as_object()
				.unwrap()
				.clone(),
		],
		leaf_id: Some("u1".to_string()),
		system_prompt: None,
		tools: None,
		rendered_tools: None,
	};
	let html = generate_html(&data, Some("dark"));
	let start =
		html.find("<script id=\"session-data\" type=\"application/json\">")
			.unwrap() + "<script id=\"session-data\" type=\"application/json\">".len();
	let end = html[start..].find("</script>").unwrap() + start;
	let encoded = &html[start..end];
	use base64::Engine;
	let decoded = base64::engine::general_purpose::STANDARD.decode(encoded).unwrap();
	let json: Value = serde_json::from_slice(&decoded).unwrap();
	assert_eq!(json["header"]["id"], "x");
	assert_eq!(json["entries"][0]["id"], "u1");
	assert_eq!(json["leafId"], "u1");
	assert!(html.contains("--exportPageBg:"));
	assert!(html.contains("--userMessageBg:"));
}

#[test]
fn viewer_script_sanitizes_markdown_links_and_images() {
	assert!(TEMPLATE_JS.contains("sanitizeMarkdownUrl(token.href)"));
	assert!(TEMPLATE_JS.contains("escapeHtml(href)"));
	assert!(TEMPLATE_JS.contains("escapeHtml(img.mimeType"));
	assert!(TEMPLATE_JS.contains("entry-${escapeHtml(entry.id)}"));
	assert!(TEMPLATE_JS.contains("data-entry-id=\"${escapeHtml(entryId)}\""));
	assert!(!TEMPLATE_JS.contains("data-entry-id=\"${entryId}\""));
	assert!(!TEMPLATE_JS.contains("[${msg.toolName || 'tool'}]"));
	assert!(TEMPLATE_JS.contains("${escapeHtml(msg.toolName || 'tool')}"));
	assert!(TEMPLATE_JS.contains("parseSkillBlock"));
	assert!(TEMPLATE_JS.contains("skillBlock.userMessage"));
	assert!(TEMPLATE_JS.contains("skill-invocation"));
}

#[test]
fn css_preserves_plain_text_whitespace_without_template_whitespace() {
	let re = regex::Regex::new(
		r"(?s)\.output-preview > div:not\(\.expand-hint\),\s*\.output-full > div:not\(\.expand-hint\) \{.*?white-space:\s*pre-wrap;",
	)
	.unwrap();
	assert!(re.is_match(TEMPLATE_CSS));
	let ansi_re = regex::Regex::new(r"(?s)\.ansi-line\s*\{.*?white-space:\s*pre;").unwrap();
	assert!(ansi_re.is_match(TEMPLATE_CSS));
}

struct FakeComponent {
	lines: Vec<String>,
}

impl Component for FakeComponent {
	fn render(&mut self, _width: usize) -> Vec<String> {
		self.lines.clone()
	}
}

struct FakeRenderers {
	component: Mutex<FakeComponent>,
}

impl ToolRenderers for FakeRenderers {
	fn render_call(&self, _args: &Value, _ctx: &mut ToolRenderContext) -> Option<Box<dyn Component>> {
		Some(Box::new(FakeComponent { lines: Vec::new() }))
	}

	fn render_result(
		&self,
		_result: &AgentToolResult,
		_options: &ToolRenderResultOptions,
		_ctx: &mut ToolRenderContext,
	) -> Option<Box<dyn Component>> {
		let lines = self.component.lock().unwrap().lines.clone();
		Some(Box::new(FakeComponent { lines }))
	}
}

#[test]
fn trims_tui_spacing_lines_from_custom_tool_result_html() {
	let renderers: Arc<dyn ToolRenderers> = Arc::new(FakeRenderers {
		component: Mutex::new(FakeComponent {
			lines: vec![
				String::new(),
				"\u{1b}[31mone\u{1b}[0m".to_string(),
				"two".to_string(),
				"\u{1b}[0m\u{1b}]8;;\u{7}".to_string(),
			],
		}),
	});
	let renderer = create_tool_html_renderer(ToolHtmlRendererDeps {
		get_tool_renderers: Arc::new(move |_name: &str| Some(renderers.clone())),
		cwd: "/tmp".to_string(),
		width: 100,
		keybinding_hints: KeybindingHints::default(),
	});
	let result = renderer
		.render_result("id", "custom", &[], &Value::Null, false)
		.unwrap();
	assert_eq!(
		result.expanded.as_deref(),
		Some(
			"<div class=\"ansi-line\"><span style=\"color:#800000\">one</span></div><div class=\"ansi-line\">two</div>"
		)
	);
}

#[test]
fn ansi_lines_are_joined_without_source_whitespace() {
	assert_eq!(
		ansi_lines_to_html(&["one".to_string(), "two".to_string()]),
		"<div class=\"ansi-line\">one</div><div class=\"ansi-line\">two</div>"
	);
}

#[test]
fn exported_file_contains_header_entries_and_leaf() {
	let cwd = std::env::temp_dir();
	let cwd = cwd.to_string_lossy();
	let session_path = temp_session_path("file");
	write_session(&session_path, &cwd);
	let output_path = session_path.with_extension("out.html");

	let runtime = tokio::runtime::Runtime::new().unwrap();
	let written = runtime
		.block_on(export_from_file(
			session_path.to_str().unwrap(),
			Some(ExportOptions {
				output_path: Some(output_path.to_string_lossy().into_owned()),
				theme_name: None,
				..ExportOptions::default()
			}),
		))
		.unwrap();
	let html = fs::read_to_string(&written).unwrap();
	let start =
		html.find("<script id=\"session-data\" type=\"application/json\">")
			.unwrap() + "<script id=\"session-data\" type=\"application/json\">".len();
	let end = html[start..].find("</script>").unwrap() + start;
	use base64::Engine;
	let decoded = base64::engine::general_purpose::STANDARD
		.decode(&html[start..end])
		.unwrap();
	let json: Value = serde_json::from_slice(&decoded).unwrap();
	assert_eq!(json["header"]["id"], "export-test");
	assert_eq!(json["entries"].as_array().unwrap().len(), 1);
	assert_eq!(json["leafId"], "u1");

	let _ = fs::remove_file(&session_path);
	let _ = fs::remove_file(&written);
}

#[test]
fn decodes_rendered_tool_html_shape() {
	let rendered = RenderedToolResult {
		collapsed: Some("c".to_string()),
		expanded: Some("e".to_string()),
	};
	assert_eq!(rendered.expanded.as_deref(), Some("e"));
}
