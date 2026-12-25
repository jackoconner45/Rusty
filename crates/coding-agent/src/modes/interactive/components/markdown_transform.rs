//! Port of `packages/coding-agent/src/modes/interactive/components/markdown-transform.ts`.
//!
//! Extension Markdown transformers are kept as an inert type surface here because the confirmed
//! Markdown transformers are supplied by built-in components and loaded `.js` extensions.

use std::rc::Rc;

#[derive(Debug, Clone)]
pub struct MarkdownTransformContext {
	pub message_type: &'static str,
	pub is_streaming: bool,
	pub available_width: usize,
	pub message_id: Option<String>,
	pub timestamp: Option<String>,
}

pub type MarkdownTransformer = Rc<dyn Fn(&str, &MarkdownTransformContext) -> Option<String> + 'static>;

fn apply_markdown_transformers(
	markdown: &str,
	context: &MarkdownTransformContext,
	transformers: &[MarkdownTransformer],
) -> String {
	let mut transformed = markdown.to_owned();
	for transformer in transformers {
		if let Some(next) = transformer(&transformed, context) {
			transformed = next;
		}
	}
	transformed
}

/// Applies Markdown transformers. `is_streaming` is read per transform, so a reused component sees a
/// stream end.
pub type MarkdownTransformFn = Rc<dyn Fn(&str, usize) -> String + 'static>;

pub fn create_markdown_transform(
	message_type: &'static str,
	is_streaming: Rc<dyn Fn() -> bool>,
	transformers: Vec<MarkdownTransformer>,
	message_id: Option<String>,
	timestamp: Option<String>,
) -> MarkdownTransformFn {
	Rc::new(move |markdown, available_width| {
		let context = MarkdownTransformContext {
			message_type,
			is_streaming: is_streaming(),
			available_width,
			message_id: message_id.clone(),
			timestamp: timestamp.clone(),
		};
		apply_markdown_transformers(markdown, &context, &transformers)
	})
}
