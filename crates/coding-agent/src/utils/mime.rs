//! Port of `packages/coding-agent/src/utils/mime.ts`.
//!
//! Sniffs supported image MIME types from leading bytes. Matches
//! `detectSupportedImageMimeType` byte for byte.

const IMAGE_TYPE_SNIFF_BYTES: usize = 4100;
const PNG_SIGNATURE: [u8; 8] = [0x89, 0x50, 0x4e, 0x47, 0x0d, 0x0a, 0x1a, 0x0a];

/// Detect a supported image MIME type from a byte buffer, or `None`.
pub fn detect_supported_image_mime_type(buffer: &[u8]) -> Option<&'static str> {
	if starts_with(buffer, &[0xff, 0xd8, 0xff]) {
		return if buffer.get(3) == Some(&0xf7) {
			None
		} else {
			Some("image/jpeg")
		};
	}
	if starts_with(buffer, &PNG_SIGNATURE) {
		return if is_png(buffer) && !is_animated_png(buffer) {
			Some("image/png")
		} else {
			None
		};
	}
	if starts_with_ascii(buffer, 0, "GIF87a") || starts_with_ascii(buffer, 0, "GIF89a") {
		return Some("image/gif");
	}
	if starts_with_ascii(buffer, 0, "RIFF") && starts_with_ascii(buffer, 8, "WEBP") {
		return Some("image/webp");
	}
	if starts_with_ascii(buffer, 0, "BM") && is_bmp(buffer) {
		return Some("image/bmp");
	}
	None
}

/// Detect a supported image MIME type from the first bytes of a file.
pub fn detect_supported_image_mime_type_from_file(file_path: &str) -> std::io::Result<Option<&'static str>> {
	use std::io::Read;
	let mut file = std::fs::File::open(file_path)?;
	let mut buffer = vec![0u8; IMAGE_TYPE_SNIFF_BYTES];
	let bytes_read = file.read(&mut buffer)?;
	Ok(detect_supported_image_mime_type(&buffer[..bytes_read]))
}

fn is_png(buffer: &[u8]) -> bool {
	buffer.len() >= 16 && read_uint32_be(buffer, PNG_SIGNATURE.len()) == 13 && starts_with_ascii(buffer, 12, "IHDR")
}

fn is_animated_png(buffer: &[u8]) -> bool {
	let mut offset = PNG_SIGNATURE.len();
	while offset + 8 <= buffer.len() {
		let chunk_length = read_uint32_be(buffer, offset) as usize;
		let chunk_type_offset = offset + 4;
		if starts_with_ascii(buffer, chunk_type_offset, "acTL") {
			return true;
		}
		if starts_with_ascii(buffer, chunk_type_offset, "IDAT") {
			return false;
		}
		let next_offset = offset + 8 + chunk_length + 4;
		if next_offset <= offset || next_offset > buffer.len() {
			return false;
		}
		offset = next_offset;
	}
	false
}

fn is_bmp(buffer: &[u8]) -> bool {
	if buffer.len() < 26 {
		return false;
	}
	let declared_file_size = read_uint32_le(buffer, 2);
	let pixel_data_offset = read_uint32_le(buffer, 10);
	let dib_header_size = read_uint32_le(buffer, 14);
	if declared_file_size != 0 && declared_file_size < 26 {
		return false;
	}
	if pixel_data_offset < 14 + dib_header_size {
		return false;
	}
	if declared_file_size != 0 && pixel_data_offset >= declared_file_size {
		return false;
	}
	let (color_planes, bits_per_pixel) = if dib_header_size == 12 {
		(read_uint16_le(buffer, 22), read_uint16_le(buffer, 24))
	} else if (40..=124).contains(&dib_header_size) {
		if buffer.len() < 30 {
			return false;
		}
		(read_uint16_le(buffer, 26), read_uint16_le(buffer, 28))
	} else {
		return false;
	};
	color_planes == 1 && [1, 4, 8, 16, 24, 32].contains(&bits_per_pixel)
}

fn read_uint16_le(buffer: &[u8], offset: usize) -> u32 {
	(buffer.get(offset).copied().unwrap_or(0) as u32) + ((buffer.get(offset + 1).copied().unwrap_or(0) as u32) << 8)
}

fn read_uint32_be(buffer: &[u8], offset: usize) -> u32 {
	(buffer.get(offset).copied().unwrap_or(0) as u32) * 0x100_0000
		+ ((buffer.get(offset + 1).copied().unwrap_or(0) as u32) << 16)
		+ ((buffer.get(offset + 2).copied().unwrap_or(0) as u32) << 8)
		+ buffer.get(offset + 3).copied().unwrap_or(0) as u32
}

fn read_uint32_le(buffer: &[u8], offset: usize) -> u32 {
	(buffer.get(offset).copied().unwrap_or(0) as u32)
		+ ((buffer.get(offset + 1).copied().unwrap_or(0) as u32) << 8)
		+ ((buffer.get(offset + 2).copied().unwrap_or(0) as u32) << 16)
		+ (buffer.get(offset + 3).copied().unwrap_or(0) as u32) * 0x100_0000
}

fn starts_with(buffer: &[u8], bytes: &[u8]) -> bool {
	buffer.len() >= bytes.len() && buffer[..bytes.len()] == *bytes
}

fn starts_with_ascii(buffer: &[u8], offset: usize, text: &str) -> bool {
	let text = text.as_bytes();
	buffer.len() >= offset + text.len() && &buffer[offset..offset + text.len()] == text
}

#[cfg(test)]
mod tests {
	use super::*;

	#[test]
	fn detects_jpeg() {
		assert_eq!(
			detect_supported_image_mime_type(&[0xff, 0xd8, 0xff, 0xe0]),
			Some("image/jpeg")
		);
		assert_eq!(detect_supported_image_mime_type(&[0xff, 0xd8, 0xff, 0xf7]), None);
	}

	#[test]
	fn detects_gif_and_webp() {
		assert_eq!(detect_supported_image_mime_type(b"GIF89a...."), Some("image/gif"));
		let mut webp = b"RIFF\0\0\0\0WEBP".to_vec();
		webp.extend_from_slice(b"rest");
		assert_eq!(detect_supported_image_mime_type(&webp), Some("image/webp"));
	}

	#[test]
	fn rejects_unknown() {
		assert_eq!(detect_supported_image_mime_type(b"not an image"), None);
	}
}
