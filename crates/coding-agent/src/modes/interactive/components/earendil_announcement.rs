//! Port of `packages/coding-agent/src/modes/interactive/components/earendil-announcement.ts`.

use std::sync::OnceLock;

use rusty_tui::components::image::{Image, ImageOptions, ImageTheme};
use rusty_tui::tui::Component;

use super::dynamic_border::DynamicBorder;
use crate::config::APP_NAME;
use crate::modes::interactive::theme::theme::theme;

const BLOG_URL: &str = "https://mariozechner.at/posts/2026-04-08-ive-sold-out/";
const IMAGE_FILENAME: &str = "clankolas.png";

fn load_image_base64() -> Option<String> {
	static CACHE: OnceLock<Option<String>> = OnceLock::new();
	CACHE
		.get_or_init(|| {
			let bytes: &'static [u8] = include_bytes!("../assets/clankolas.png");
			Some(base64::Engine::encode(
				&base64::engine::general_purpose::STANDARD,
				bytes,
			))
		})
		.clone()
}

pub struct EarendilAnnouncementComponent {
	borders_top: DynamicBorder,
	text_bold: rusty_tui::components::text::Text,
	text_muted: rusty_tui::components::text::Text,
	text_link: rusty_tui::components::text::Text,
	image: Option<Image>,
	borders_bottom: DynamicBorder,
}

impl Default for EarendilAnnouncementComponent {
	fn default() -> Self {
		Self::new()
	}
}

impl EarendilAnnouncementComponent {
	pub fn new() -> Self {
		let th = theme();
		let image = load_image_base64().map(|base64| {
			Image::new(
				base64,
				"image/png",
				ImageTheme {
					fallback_color: Box::new(|text| theme().fg("muted", text)),
				},
				ImageOptions {
					max_width_cells: Some(56),
					filename: Some(IMAGE_FILENAME.to_string()),
					..Default::default()
				},
				None,
			)
		});
		Self {
			borders_top: DynamicBorder::new(Some(Box::new(|text| theme().fg("accent", text)))),
			text_bold: rusty_tui::components::text::Text::with_padding(
				th.bold(&th.fg("accent", &format!("{APP_NAME} has joined Earendil"))),
				1,
				0,
			),
			text_muted: rusty_tui::components::text::Text::with_padding(th.fg("muted", "Read the blog post:"), 1, 0),
			text_link: rusty_tui::components::text::Text::with_padding(th.fg("mdLink", BLOG_URL), 1, 0),
			image,
			borders_bottom: DynamicBorder::new(Some(Box::new(|text| theme().fg("accent", text)))),
		}
	}
}

impl Component for EarendilAnnouncementComponent {
	fn render(&mut self, width: usize) -> Vec<String> {
		let mut lines = self.borders_top.render(width);
		lines.extend(self.text_bold.render(width));
		lines.push(String::new());
		lines.extend(self.text_muted.render(width));
		lines.extend(self.text_link.render(width));
		lines.push(String::new());
		if let Some(image) = &mut self.image {
			lines.extend(image.render(width));
			lines.push(String::new());
		}
		lines.extend(self.borders_bottom.render(width));
		lines
	}

	fn invalidate(&mut self) {
		self.borders_top.invalidate();
		self.text_bold.invalidate();
		self.text_muted.invalidate();
		self.text_link.invalidate();
		if let Some(image) = &mut self.image {
			image.invalidate();
		}
		self.borders_bottom.invalidate();
	}
}
