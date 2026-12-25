//! Port of `packages/coding-agent/src/modes/interactive/components/visual-truncate.ts`.

use rusty_tui::components::text::Text;
use rusty_tui::tui::Component;
use rusty_tui::utils::truncate_to_width;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum VisualKeep {
	Start,
	End,
}

pub struct VisualTruncateResult {
	pub visual_lines: Vec<String>,
	pub skipped_count: usize,
}

pub fn truncate_to_visual_lines(
	text: &str,
	max_visual_lines: usize,
	width: usize,
	padding_x: usize,
	keep: VisualKeep,
) -> VisualTruncateResult {
	if text.is_empty() {
		return VisualTruncateResult {
			visual_lines: Vec::new(),
			skipped_count: 0,
		};
	}
	let mut temp = Text::with_padding(text, padding_x, 0);
	let all = temp.render(width);
	if all.len() <= max_visual_lines {
		return VisualTruncateResult {
			visual_lines: all,
			skipped_count: 0,
		};
	}
	let skipped_count = all.len() - max_visual_lines;
	let visual_lines = match keep {
		VisualKeep::Start => all[..max_visual_lines].to_vec(),
		VisualKeep::End => all[all.len() - max_visual_lines..].to_vec(),
	};
	VisualTruncateResult {
		visual_lines,
		skipped_count,
	}
}

pub struct VisualLinePreviewOptions {
	pub text: String,
	pub max_visual_lines: usize,
	pub keep: VisualKeep,
	pub format_hint: Box<dyn Fn(usize) -> String>,
}

pub struct VisualLinePreview {
	options: VisualLinePreviewOptions,
	cached_width: Option<usize>,
	cached_lines: Option<Vec<String>>,
}

impl VisualLinePreview {
	pub fn new(options: VisualLinePreviewOptions) -> Self {
		Self {
			options,
			cached_width: None,
			cached_lines: None,
		}
	}
}

impl Component for VisualLinePreview {
	fn render(&mut self, width: usize) -> Vec<String> {
		if self.cached_lines.is_none() || self.cached_width != Some(width) {
			let preview = truncate_to_visual_lines(
				&self.options.text,
				self.options.max_visual_lines,
				width,
				0,
				self.options.keep,
			);
			let lines = preview.visual_lines;
			let cached = if preview.skipped_count > 0 {
				let hint = truncate_to_width(&(self.options.format_hint)(preview.skipped_count), width, "...", false);
				match self.options.keep {
					VisualKeep::Start => {
						let mut out = lines;
						out.push(hint);
						out
					}
					VisualKeep::End => {
						let mut out = vec![hint];
						out.extend(lines);
						out
					}
				}
			} else {
				lines
			};
			self.cached_lines = Some(cached);
			self.cached_width = Some(width);
		}
		self.cached_lines.clone().unwrap_or_default()
	}

	fn invalidate(&mut self) {
		self.cached_width = None;
		self.cached_lines = None;
	}
}
