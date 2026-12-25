//! Port of `packages/tui/src/components/image.ts`.

use std::sync::Mutex;

use crate::terminal_image::{
	ImageDimensions, ImageProtocol, ImageRenderOptions, allocate_image_id, get_capabilities, get_cell_dimensions,
	get_image_dimensions, get_png_dimensions, image_fallback, render_image,
};
use crate::tui::Component;
use crate::utils::truncate_to_width;

pub type ImageTranscoder = fn(&str, &str) -> Option<String>;

static TRANSCODER: Mutex<Option<ImageTranscoder>> = Mutex::new(None);
static PNG_CACHE: Mutex<Vec<(String, Option<String>)>> = Mutex::new(Vec::new());

pub fn set_image_transcoder(transcoder: Option<ImageTranscoder>) {
	*TRANSCODER.lock().unwrap_or_else(|e| e.into_inner()) = transcoder;
	PNG_CACHE.lock().unwrap_or_else(|e| e.into_inner()).clear();
}

fn to_png(base64_data: &str, mime_type: &str) -> Option<String> {
	let transcoder = *TRANSCODER.lock().unwrap_or_else(|e| e.into_inner());
	let transcoder = transcoder?;
	let mut cache = PNG_CACHE.lock().unwrap_or_else(|e| e.into_inner());
	let cached = cache.iter().find(|(k, _)| k == base64_data).map(|(_, v)| v.clone());
	let png = match cached {
		Some(png) => png,
		None => transcoder(base64_data, mime_type),
	};
	cache.retain(|(k, _)| k != base64_data);
	cache.push((base64_data.to_string(), png.clone()));
	if cache.len() > 32 {
		cache.remove(0);
	}
	png
}

pub struct ImageTheme {
	pub fallback_color: Box<dyn Fn(&str) -> String>,
}

#[derive(Clone, Default)]
pub struct ImageOptions {
	pub max_width_cells: Option<u32>,
	pub max_height_cells: Option<u32>,
	pub filename: Option<String>,
	pub image_id: Option<u32>,
}

pub struct Image {
	base64_data: String,
	mime_type: String,
	dimensions: ImageDimensions,
	theme: ImageTheme,
	options: ImageOptions,
	image_id: Option<u32>,
	png_data: Option<String>,
	cached_lines: Option<Vec<String>>,
	cached_width: Option<usize>,
}

impl Image {
	pub fn new(
		base64_data: impl Into<String>,
		mime_type: impl Into<String>,
		theme: ImageTheme,
		options: ImageOptions,
		dimensions: Option<ImageDimensions>,
	) -> Self {
		let base64_data = base64_data.into();
		let mime_type = mime_type.into();
		let dimensions = dimensions
			.or_else(|| get_image_dimensions(&base64_data, &mime_type))
			.unwrap_or(ImageDimensions {
				width_px: 800,
				height_px: 600,
			});
		let image_id = options.image_id;
		Self {
			base64_data,
			mime_type,
			dimensions,
			theme,
			options,
			image_id,
			png_data: None,
			cached_lines: None,
			cached_width: None,
		}
	}

	pub fn get_image_id(&self) -> Option<u32> {
		self.image_id
	}
}

impl Component for Image {
	fn invalidate(&mut self) {
		self.cached_lines = None;
		self.cached_width = None;
	}

	fn render(&mut self, width: usize) -> Vec<String> {
		if let (Some(lines), Some(cached_width)) = (&self.cached_lines, self.cached_width)
			&& cached_width == width
		{
			return lines.clone();
		}

		let max_width = 1.max(
			width
				.saturating_sub(2)
				.min(self.options.max_width_cells.unwrap_or(60) as usize),
		) as u32;
		let cell = get_cell_dimensions();
		let default_max_height = 1.max((max_width as f64 * cell.width_px as f64 / cell.height_px as f64).ceil() as u32);
		let max_height = self.options.max_height_cells.unwrap_or(default_max_height);

		let caps = get_capabilities();
		let mut data = Some(self.base64_data.clone());
		let mut dimensions = self.dimensions;
		if caps.images == ImageProtocol::Kitty && self.mime_type != "image/png" {
			if self.png_data.is_none() {
				self.png_data = to_png(&self.base64_data, &self.mime_type);
			}
			data = self.png_data.clone();
			if let Some(png) = &data {
				dimensions = get_png_dimensions(png).unwrap_or(dimensions);
			}
		}

		let lines: Vec<String> = if caps.images != ImageProtocol::None
			&& let Some(data) = data
		{
			if caps.images == ImageProtocol::Kitty && self.image_id.is_none() {
				self.image_id = Some(allocate_image_id());
			}
			let result = render_image(
				&data,
				dimensions,
				&ImageRenderOptions {
					max_width_cells: Some(max_width),
					max_height_cells: Some(max_height),
					image_id: self.image_id,
					move_cursor: Some(false),
					..Default::default()
				},
			);
			match result {
				Some(result) => {
					if let Some(image_id) = result.image_id {
						self.image_id = Some(image_id);
					}
					if caps.images == ImageProtocol::Kitty {
						let mut lines = vec![result.sequence];
						for _ in 0..result.rows.saturating_sub(1) {
							lines.push(String::new());
						}
						lines
					} else {
						let mut lines: Vec<String> = Vec::new();
						for _ in 0..result.rows.saturating_sub(1) {
							lines.push(String::new());
						}
						let row_offset = result.rows.saturating_sub(1);
						let move_up = if row_offset > 0 {
							format!("\x1b[{}A", row_offset)
						} else {
							String::new()
						};
						lines.push(format!("{}{}", move_up, result.sequence));
						lines
					}
				}
				None => {
					let fallback =
						image_fallback(&self.mime_type, Some(self.dimensions), self.options.filename.as_deref());
					vec![truncate_to_width(
						&(self.theme.fallback_color)(&fallback),
						width,
						"...",
						false,
					)]
				}
			}
		} else {
			let fallback = image_fallback(&self.mime_type, Some(self.dimensions), self.options.filename.as_deref());
			vec![truncate_to_width(
				&(self.theme.fallback_color)(&fallback),
				width,
				"...",
				false,
			)]
		};

		self.cached_lines = Some(lines.clone());
		self.cached_width = Some(width);
		lines
	}
}

#[cfg(test)]
mod tests {
	use super::*;

	#[test]
	fn falls_back_to_text() {
		set_image_transcoder(None);
		// Force no image support so the fallback path is deterministic.
		crate::terminal_image::set_capabilities(crate::terminal_image::TerminalCapabilities {
			images: ImageProtocol::None,
			true_color: true,
			hyperlinks: false,
		});
		let mut image = Image::new(
			"AAAA",
			"image/png",
			ImageTheme {
				fallback_color: Box::new(|s| s.to_string()),
			},
			ImageOptions::default(),
			Some(ImageDimensions {
				width_px: 10,
				height_px: 10,
			}),
		);
		let lines = image.render(20);
		assert_eq!(lines.len(), 1);
		assert!(lines[0].contains("[Image:"));
		crate::terminal_image::reset_capabilities_cache();
	}
}
