//! Port of `packages/coding-agent/src/modes/interactive/components/compacted-history-notice.ts`.

use rusty_tui::components::Box as TuiBox;
use rusty_tui::components::spacer::Spacer;
use rusty_tui::tui::Component;

use super::themed_text::ThemedText;
use crate::modes::interactive::theme::theme::theme;

fn format_integer_with_commas(value: f64) -> String {
	let negative = value < 0.0;
	let digits = value.round().abs() as u64;
	let text = digits.to_string();
	let mut out = String::new();
	for (index, ch) in text.chars().enumerate() {
		if index > 0 && (text.len() - index).is_multiple_of(3) {
			out.push(',');
		}
		out.push(ch);
	}
	if negative { format!("-{out}") } else { out }
}

pub struct CompactedHistoryNoticeComponent {
	inner: TuiBox,
}

impl CompactedHistoryNoticeComponent {
	pub fn new(tokens_before: f64, output_pad: usize) -> Self {
		let mut inner = TuiBox::with_bg(output_pad, 1, Box::new(|text| theme().bg("customMessageBg", text)));
		inner.add_child(Box::new(ThemedText::new(
			Box::new(|| theme().fg("customMessageLabel", "\x1b[1m[earlier messages compacted]\x1b[22m")),
			0,
			0,
		)));
		inner.add_child(Box::new(Spacer::new(1.0)));
		let tokens = format_integer_with_commas(tokens_before);
		inner.add_child(Box::new(ThemedText::new(
			Box::new(move || {
				format!(
					"{}{}",
					theme().fg(
						"customMessageText",
						&format!(
							"Messages before this point ({tokens} tokens) were compacted into the summary below. "
						)
					),
					theme().fg("dim", "/tree shows the full history.")
				)
			}),
			0,
			0,
		)));
		Self { inner }
	}

	pub fn set_output_pad(&mut self, output_pad: usize) {
		self.inner.set_padding_x(output_pad);
	}
}

impl Component for CompactedHistoryNoticeComponent {
	fn render(&mut self, width: usize) -> Vec<String> {
		self.inner.render(width)
	}

	fn invalidate(&mut self) {
		self.inner.invalidate();
	}

	fn handle_mouse(&mut self, event: &rusty_tui::tui::TuiMouseEvent) -> Option<rusty_tui::tui::TuiMouseEventResult> {
		self.inner.handle_mouse(event)
	}

	fn handle_input(&mut self, data: &str) {
		self.inner.handle_input(data);
	}
}
