//! Port of `packages/coding-agent/src/utils/photon.ts`.
//!
//! The reference loads the `@silvia-odwyer/photon-node` WASM module with a
//! `readFileSync` patch for Bun compiled executables. This port uses the pure
//! Rust `image` crate instead, so loading cannot fail and needs no patch; the
//! [`Photon`] handle is kept so callers match the reference shape.

use std::io::Cursor;

use image::codecs::jpeg::JpegEncoder;
use image::imageops::FilterType;
use image::{DynamicImage, ImageFormat, RgbaImage};

#[derive(Debug, Clone, Copy, Default)]
pub struct Photon;

/// Load the photon backend. Always available in this port.
pub fn load_photon() -> Option<Photon> {
	Some(Photon)
}

/// Decode image bytes to RGBA pixels.
pub fn decode_rgba(bytes: &[u8]) -> Result<RgbaImage, String> {
	let image = image::load_from_memory(bytes).map_err(|error| error.to_string())?;
	Ok(image.to_rgba8())
}

/// Encode RGBA pixels as PNG bytes.
pub fn encode_png(image: &RgbaImage) -> Result<Vec<u8>, String> {
	let mut out = Vec::new();
	DynamicImage::ImageRgba8(image.clone())
		.write_to(&mut Cursor::new(&mut out), ImageFormat::Png)
		.map_err(|error| error.to_string())?;
	Ok(out)
}

/// Encode RGBA pixels as JPEG bytes at the given quality (1..=100).
pub fn encode_jpeg(image: &RgbaImage, quality: u8) -> Result<Vec<u8>, String> {
	let mut out = Vec::new();
	let mut encoder = JpegEncoder::new_with_quality(&mut out, quality);
	encoder
		.encode_image(&DynamicImage::ImageRgba8(image.clone()))
		.map_err(|error| error.to_string())?;
	Ok(out)
}

/// Resize RGBA pixels with Lanczos3, matching Photon's `SamplingFilter.Lanczos3`.
pub fn resize(image: &RgbaImage, width: u32, height: u32) -> RgbaImage {
	image::imageops::resize(image, width, height, FilterType::Lanczos3)
}

#[cfg(test)]
mod tests {
	use super::*;

	const TINY_PNG: &str = "iVBORw0KGgoAAAANSUhEUgAAAAIAAAACAQMAAABIeJ9nAAAAIGNIUk0AAHomAACAhAAA+gAAAIDoAAB1MAAA6mAAADqYAAAXcJy6UTwAAAAGUExURf8AAP///0EdNBEAAAABYktHRAH/Ai3eAAAAB3RJTUUH6gEOADM5Ddoh/wAAAAxJREFUCNdjYGBgAAAABAABJzQnCgAAACV0RVh0ZGF0ZTpjcmVhdGUAMjAyNi0wMS0xNFQwMDo1MTo1NyswMDowMOnKzHgAAAAldEVYdGRhdGU6bW9kaWZ5ADIwMjYtMDEtMTRUMDA6NTE6NTcrMDA6MDCYl3TEAAAAKHRFWHRkYXRlOnRpbWVzdGFtcAAyMDI2LTAxLTE0VDAwOjUxOjU3KzAwOjAwz4JVGwAAAABJRU5ErkJggg==";

	#[test]
	fn load_and_roundtrip_png() {
		assert!(load_photon().is_some());
		use base64::Engine as _;
		let bytes = base64::engine::general_purpose::STANDARD.decode(TINY_PNG).unwrap();
		let image = decode_rgba(&bytes).unwrap();
		assert_eq!((image.width(), image.height()), (2, 2));
		let png = encode_png(&image).unwrap();
		assert_eq!(&png[..4], &[0x89, 0x50, 0x4e, 0x47]);
		assert!(decode_rgba(b"not an image").is_err());
	}

	fn sha256_hex(bytes: &[u8]) -> String {
		use sha2::{Digest, Sha256};
		let mut hasher = Sha256::new();
		hasher.update(bytes);
		hasher.finalize().iter().map(|byte| format!("{byte:02x}")).collect()
	}

	#[test]
	fn matches_photon_encoder_and_resize_outputs() {
		use base64::Engine as _;
		const TINY_JPEG: &str = "/9j/4AAQSkZJRgABAQAAAQABAAD/2wBDAAMCAgMCAgMDAwMEAwMEBQgFBQQEBQoHBwYIDAoMDAsKCwsNDhIQDQ4RDgsLEBYQERMUFRUVDA8XGBYUGBIUFRT/2wBDAQMEBAUEBQkFBQkUDQsNFBQUFBQUFBQUFBQUFBQUFBQUFBQUFBQUFBQUFBQUFBQUFBQUFBQUFBQUFBQUFBQUFBT/wAARCAACAAIDAREAAhEBAxEB/8QAFAABAAAAAAAAAAAAAAAAAAAACf/EABQQAQAAAAAAAAAAAAAAAAAAAAD/xAAVAQEBAAAAAAAAAAAAAAAAAAAGCf/EABQRAQAAAAAAAAAAAAAAAAAAAAD/2gAMAwEAAhEDEQA/AD3VTB3/2Q==";
		let png = base64::engine::general_purpose::STANDARD.decode(TINY_PNG).unwrap();
		let image = decode_rgba(&png).unwrap();
		assert_eq!(
			sha256_hex(&encode_png(&image).unwrap()),
			"de11064a1fe6798bb786999d9c0ed73dc92aa15971772899eaebf7df62bb1fe0"
		);
		assert_eq!(
			sha256_hex(&encode_jpeg(&image, 80).unwrap()),
			"117e1c797120ae48e63d931c3e5f690ee84014a7287c14337b0f6aa5315b299c"
		);
		let jpeg_bytes = base64::engine::general_purpose::STANDARD.decode(TINY_JPEG).unwrap();
		let jpeg_image = decode_rgba(&jpeg_bytes).unwrap();
		assert_eq!(
			sha256_hex(&encode_png(&jpeg_image).unwrap()),
			"7a5735a3acf78f625c2d6ccbe02139f41c8341d0f7c8ca4a622ae839eb63d612"
		);
		assert_eq!(
			sha256_hex(&encode_jpeg(&jpeg_image, 80).unwrap()),
			"ad76696a0576365a47bfb05006ab1d38d63090b47710d61911ba4a9e4447bb3e"
		);
		let resized = resize(&jpeg_image, 1, 1);
		assert_eq!(
			sha256_hex(&encode_png(&resized).unwrap()),
			"d3389e50af3a5e643e555917ac67912c408230961390c46ddf7f3e943314b456"
		);
		assert_eq!(
			sha256_hex(&encode_jpeg(&resized, 80).unwrap()),
			"8c09885c3dba5613d0c3c75fe3f7404b77eb2e37890d1227a996d0372496be14"
		);
	}
}
