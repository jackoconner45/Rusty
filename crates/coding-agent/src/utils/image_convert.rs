//! Port of `packages/coding-agent/src/utils/image-convert.ts`.

use std::sync::atomic::{AtomicBool, Ordering};

use base64::Engine as _;
use base64::engine::general_purpose::{STANDARD, STANDARD_NO_PAD};
use rusty_tui::components::image::{ImageTranscoder, set_image_transcoder};
use rusty_tui::terminal_image::{ImageProtocol, get_capabilities};

use crate::utils::exif_orientation::apply_exif_orientation;
use crate::utils::photon::{Photon, decode_rgba, encode_png, load_photon};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PngConversion {
	pub data: String,
	pub mime_type: String,
}

fn decode_base64(data: &str) -> Vec<u8> {
	let trimmed = data.trim();
	STANDARD
		.decode(trimmed)
		.or_else(|_| STANDARD_NO_PAD.decode(trimmed))
		.unwrap_or_default()
}

fn encode_png_oriented(photon: &Photon, bytes: &[u8]) -> Option<Vec<u8>> {
	let raw_image = decode_rgba(bytes).ok()?;
	let image = apply_exif_orientation(photon, raw_image, bytes);
	encode_png(&image).ok()
}

/// Convert image bytes to PNG, applying EXIF orientation. Returns `None` on decode/encode failure.
pub async fn convert_image_bytes_to_png(bytes: &[u8]) -> Option<Vec<u8>> {
	let photon = load_photon()?;
	encode_png_oriented(&photon, bytes)
}

/// Convert image data to PNG format for terminal display.
pub async fn convert_to_png(base64_data: &str, mime_type: &str) -> Option<PngConversion> {
	if mime_type == "image/png" {
		return Some(PngConversion {
			data: base64_data.to_string(),
			mime_type: mime_type.to_string(),
		});
	}

	let bytes = decode_base64(base64_data);
	let png_bytes = convert_image_bytes_to_png(&bytes).await?;
	Some(PngConversion {
		data: STANDARD.encode(&png_bytes),
		mime_type: String::from("image/png"),
	})
}

fn png_transcoder(base64_data: &str, _mime_type: &str) -> Option<String> {
	let bytes = decode_base64(base64_data);
	let photon = load_photon()?;
	let png_bytes = encode_png_oriented(&photon, &bytes)?;
	Some(STANDARD.encode(&png_bytes))
}

/// Load photon and return a synchronous PNG transcoder for pi-tui's Kitty image rendering.
pub async fn load_png_transcoder() -> Option<ImageTranscoder> {
	load_photon()?;
	Some(png_transcoder)
}

static PNG_TRANSCODER_REGISTERED: AtomicBool = AtomicBool::new(false);

/// On Kitty-protocol terminals, register photon as pi-tui's image transcoder so non-PNG images render.
///
/// The reference loads photon asynchronously; this port's pure-Rust backend loads synchronously,
/// so `on_registered` runs inline after registration (and is not called if already registered or
/// if the transcoder cannot load).
pub fn ensure_png_transcoder(on_registered: impl FnOnce()) {
	if PNG_TRANSCODER_REGISTERED.load(Ordering::SeqCst) || get_capabilities().images != ImageProtocol::Kitty {
		return;
	}
	if load_photon().is_none() {
		return;
	}
	set_image_transcoder(Some(png_transcoder));
	PNG_TRANSCODER_REGISTERED.store(true, Ordering::SeqCst);
	on_registered();
}

#[cfg(test)]
mod tests {
	use super::*;

	const TINY_PNG: &str = "iVBORw0KGgoAAAANSUhEUgAAAAIAAAACAQMAAABIeJ9nAAAAIGNIUk0AAHomAACAhAAA+gAAAIDoAAB1MAAA6mAAADqYAAAXcJy6UTwAAAAGUExURf8AAP///0EdNBEAAAABYktHRAH/Ai3eAAAAB3RJTUUH6gEOADM5Ddoh/wAAAAxJREFUCNdjYGBgAAAABAABJzQnCgAAACV0RVh0ZGF0ZTpjcmVhdGUAMjAyNi0wMS0xNFQwMDo1MTo1NyswMDowMOnKzHgAAAAldEVYdGRhdGU6bW9kaWZ5ADIwMjYtMDEtMTRUMDA6NTE6NTcrMDA6MDCYl3TEAAAAKHRFWHRkYXRlOnRpbWVzdGFtcAAyMDI2LTAxLTE0VDAwOjUxOjU3KzAwOjAwz4JVGwAAAABJRU5ErkJggg==";
	const TINY_JPEG: &str = "/9j/4AAQSkZJRgABAQAAAQABAAD/2wBDAAMCAgMCAgMDAwMEAwMEBQgFBQQEBQoHBwYIDAoMDAsKCwsNDhIQDQ4RDgsLEBYQERMUFRUVDA8XGBYUGBIUFRT/2wBDAQMEBAUEBQkFBQkUDQsNFBQUFBQUFBQUFBQUFBQUFBQUFBQUFBQUFBQUFBQUFBQUFBQUFBQUFBQUFBQUFBQUFBT/wAARCAACAAIDAREAAhEBAxEB/8QAFAABAAAAAAAAAAAAAAAAAAAACf/EABQQAQAAAAAAAAAAAAAAAAAAAAD/xAAVAQEBAAAAAAAAAAAAAAAAAAAGCf/EABQRAQAAAAAAAAAAAAAAAAAAAAD/2gAMAwEAAhEDEQA/AD3VTB3/2Q==";
	const TINY_JPEG_2X1: &str = "/9j/4AAQSkZJRgABAgAAAQABAAD/wAARCAABAAIDAREAAhEBAxEB/9sAQwADAgIDAgIDAwMDBAMDBAUIBQUEBAUKBwcGCAwKDAwLCgsLDQ4SEA0OEQ4LCxAWEBETFBUVFQwPFxgWFBgSFBUU/9sAQwEDBAQFBAUJBQUJFA0LDRQUFBQUFBQUFBQUFBQUFBQUFBQUFBQUFBQUFBQUFBQUFBQUFBQUFBQUFBQUFBQUFBQU/8QAHwAAAQUBAQEBAQEAAAAAAAAAAAECAwQFBgcICQoL/8QAtRAAAgEDAwIEAwUFBAQAAAF9AQIDAAQRBRIhMUEGE1FhByJxFDKBkaEII0KxwRVS0fAkM2JyggkKFhcYGRolJicoKSo0NTY3ODk6Q0RFRkdISUpTVFVWV1hZWmNkZWZnaGlqc3R1dnd4eXqDhIWGh4iJipKTlJWWl5iZmqKjpKWmp6ipqrKztLW2t7i5usLDxMXGx8jJytLT1NXW19jZ2uHi4+Tl5ufo6erx8vP09fb3+Pn6/8QAHwEAAwEBAQEBAQEBAQAAAAAAAAECAwQFBgcICQoL/8QAtREAAgECBAQDBAcFBAQAAQJ3AAECAxEEBSExBhJBUQdhcRMiMoEIFEKRobHBCSMzUvAVYnLRChYkNOEl8RcYGRomJygpKjU2Nzg5OkNERUZHSElKU1RVVldYWVpjZGVmZ2hpanN0dXZ3eHl6goOEhYaHiImKkpOUlZaXmJmaoqOkpaanqKmqsrO0tba3uLm6wsPExcbHyMnK0tPU1dbX2Nna4uPk5ebn6Onq8vP09fb3+Pn6/9oADAMBAAIRAxEAPwD4H8Q/8h/Uv+vmX/0M1/o1wJ/ySWU/9g1D/wBNRMOM/wDkp8z/AOv9b/05I//Z";

	fn app1_segment(payload: &[u8]) -> Vec<u8> {
		let mut segment = Vec::with_capacity(payload.len() + 4);
		segment.extend_from_slice(&[0xff, 0xe1]);
		segment.extend_from_slice(&((payload.len() + 2) as u16).to_be_bytes());
		segment.extend_from_slice(payload);
		segment
	}

	fn jpeg_with_xmp_before_orientation() -> String {
		let jpeg = STANDARD.decode(TINY_JPEG_2X1).unwrap();
		let xmp = b"http://ns.adobe.com/xap/1.0/\0<x:xmpmeta xmlns:x=\"adobe:ns:meta/\"/>";
		let tiff = [
			0x49, 0x49, 0x2a, 0x00, 0x08, 0x00, 0x00, 0x00, 0x01, 0x00, 0x12, 0x01, 0x03, 0x00, 0x01, 0x00, 0x00, 0x00,
			0x06, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
		];
		let mut exif = b"Exif\0\0".to_vec();
		exif.extend_from_slice(&tiff);
		let mut out = Vec::new();
		out.extend_from_slice(&jpeg[..2]);
		out.extend_from_slice(&app1_segment(xmp));
		out.extend_from_slice(&app1_segment(&exif));
		out.extend_from_slice(&jpeg[2..]);
		let _ = out;
		STANDARD.encode(&out)
	}

	#[tokio::test]
	async fn png_input_is_returned_unchanged() {
		let result = convert_to_png(TINY_PNG, "image/png").await.unwrap();
		assert_eq!(result.data, TINY_PNG);
		assert_eq!(result.mime_type, "image/png");
	}

	#[tokio::test]
	async fn converts_jpeg_to_png() {
		let result = convert_to_png(TINY_JPEG, "image/jpeg").await.unwrap();
		assert_eq!(result.mime_type, "image/png");
		let bytes = STANDARD.decode(&result.data).unwrap();
		assert_eq!(&bytes[..4], &[0x89, 0x50, 0x4e, 0x47]);
	}

	#[tokio::test]
	async fn applies_exif_orientation_after_xmp_app1() {
		let result = convert_to_png(&jpeg_with_xmp_before_orientation(), "image/jpeg")
			.await
			.unwrap();
		let png = STANDARD.decode(&result.data).unwrap();
		assert_eq!(u32::from_be_bytes(png[16..20].try_into().unwrap()), 1);
		assert_eq!(u32::from_be_bytes(png[20..24].try_into().unwrap()), 2);
	}

	#[tokio::test]
	async fn png_transcoder_orients_and_rejects_invalid_input() {
		let transcoder = load_png_transcoder().await.unwrap();
		let png = transcoder(&jpeg_with_xmp_before_orientation(), "image/jpeg").unwrap();
		let bytes = STANDARD.decode(png).unwrap();
		assert_eq!(u32::from_be_bytes(bytes[16..20].try_into().unwrap()), 1);
		assert_eq!(u32::from_be_bytes(bytes[20..24].try_into().unwrap()), 2);
		let invalid = STANDARD.encode(b"not an image");
		assert_eq!(transcoder(&invalid, "image/jpeg"), None);
	}
}
