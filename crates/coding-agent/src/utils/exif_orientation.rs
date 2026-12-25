//! Port of `packages/coding-agent/src/utils/exif-orientation.ts`.

use image::RgbaImage;

use crate::utils::photon::Photon;

fn read_orientation_from_tiff(bytes: &[u8], tiff_start: usize) -> u8 {
	if tiff_start + 8 > bytes.len() {
		return 1;
	}

	let byte_order = ((bytes[tiff_start] as u16) << 8) | bytes[tiff_start + 1] as u16;
	let le = byte_order == 0x4949;

	let read16 = |pos: usize| -> u16 {
		if le {
			bytes[pos] as u16 | ((bytes[pos + 1] as u16) << 8)
		} else {
			((bytes[pos] as u16) << 8) | bytes[pos + 1] as u16
		}
	};
	let read32 = |pos: usize| -> u32 {
		if le {
			bytes[pos] as u32
				| ((bytes[pos + 1] as u32) << 8)
				| ((bytes[pos + 2] as u32) << 16)
				| ((bytes[pos + 3] as u32) << 24)
		} else {
			((bytes[pos] as u32) << 24)
				| ((bytes[pos + 1] as u32) << 16)
				| ((bytes[pos + 2] as u32) << 8)
				| bytes[pos + 3] as u32
		}
	};

	let ifd_offset = read32(tiff_start + 4) as usize;
	let Some(ifd_start) = tiff_start.checked_add(ifd_offset) else {
		return 1;
	};
	if ifd_start + 2 > bytes.len() {
		return 1;
	}

	let entry_count = read16(ifd_start) as usize;
	for i in 0..entry_count {
		let Some(entry_pos) = ifd_start.checked_add(2 + i * 12) else {
			return 1;
		};
		if entry_pos + 12 > bytes.len() {
			return 1;
		}
		if read16(entry_pos) == 0x0112 {
			let value = read16(entry_pos + 8);
			return if (1..=8).contains(&value) { value as u8 } else { 1 };
		}
	}

	1
}

fn has_exif_header(bytes: &[u8], offset: usize) -> bool {
	offset + 6 <= bytes.len()
		&& bytes[offset] == 0x45
		&& bytes[offset + 1] == 0x78
		&& bytes[offset + 2] == 0x69
		&& bytes[offset + 3] == 0x66
		&& bytes[offset + 4] == 0x00
		&& bytes[offset + 5] == 0x00
}

fn find_jpeg_tiff_offset(bytes: &[u8]) -> Option<usize> {
	let mut offset = 2usize;
	while offset + 1 < bytes.len() {
		if bytes[offset] != 0xff {
			return None;
		}
		let marker = bytes[offset + 1];
		if marker == 0xff {
			offset += 1;
			continue;
		}

		if marker == 0xe1 {
			if offset + 4 >= bytes.len() {
				return None;
			}
			let segment_start = offset + 4;
			if segment_start + 6 > bytes.len() {
				return None;
			}
			if has_exif_header(bytes, segment_start) {
				return Some(segment_start + 6);
			}
		}

		if offset + 4 > bytes.len() {
			return None;
		}
		let length = ((bytes[offset + 2] as usize) << 8) | bytes[offset + 3] as usize;
		offset += 2 + length;
	}

	None
}

fn find_webp_tiff_offset(bytes: &[u8]) -> Option<usize> {
	let mut offset = 12usize;
	while offset + 8 <= bytes.len() {
		let chunk_id = &bytes[offset..offset + 4];
		let chunk_size = bytes[offset + 4] as u32
			| ((bytes[offset + 5] as u32) << 8)
			| ((bytes[offset + 6] as u32) << 16)
			| ((bytes[offset + 7] as u32) << 24);
		let data_start = offset + 8;

		if chunk_id == b"EXIF" {
			if data_start + chunk_size as usize > bytes.len() {
				return None;
			}
			let tiff_start = if chunk_size >= 6 && has_exif_header(bytes, data_start) {
				data_start + 6
			} else {
				data_start
			};
			return Some(tiff_start);
		}

		offset = data_start + chunk_size as usize + (chunk_size % 2) as usize;
	}

	None
}

/// Read the EXIF orientation tag (1..=8) from JPEG or WebP bytes.
pub fn get_exif_orientation(bytes: &[u8]) -> u8 {
	let tiff_offset = if bytes.len() >= 2 && bytes[0] == 0xff && bytes[1] == 0xd8 {
		find_jpeg_tiff_offset(bytes)
	} else if bytes.len() >= 12 && &bytes[0..4] == b"RIFF" && &bytes[8..12] == b"WEBP" {
		find_webp_tiff_offset(bytes)
	} else {
		None
	};

	match tiff_offset {
		Some(tiff_start) => read_orientation_from_tiff(bytes, tiff_start),
		None => 1,
	}
}

fn rotate90(image: &RgbaImage, dst_index: impl Fn(u32, u32, u32, u32) -> u32) -> RgbaImage {
	let (w, h) = (image.width(), image.height());
	let src = image.as_raw();
	let mut dst = vec![0u8; src.len()];

	for y in 0..h {
		for x in 0..w {
			let src_idx = ((y * w + x) * 4) as usize;
			let dst_idx = (dst_index(x, y, w, h) * 4) as usize;
			dst[dst_idx..dst_idx + 4].copy_from_slice(&src[src_idx..src_idx + 4]);
		}
	}

	RgbaImage::from_raw(h, w, dst).expect("rotated buffer has matching dimensions")
}

/// Apply EXIF orientation to decoded RGBA pixels.
pub fn apply_exif_orientation(_photon: &Photon, mut image: RgbaImage, original_bytes: &[u8]) -> RgbaImage {
	let orientation = get_exif_orientation(original_bytes);
	if orientation == 1 {
		return image;
	}

	match orientation {
		2 => {
			image::imageops::flip_horizontal_in_place(&mut image);
			image
		}
		3 => {
			image::imageops::flip_horizontal_in_place(&mut image);
			image::imageops::flip_vertical_in_place(&mut image);
			image
		}
		4 => {
			image::imageops::flip_vertical_in_place(&mut image);
			image
		}
		5 => {
			let mut rotated = rotate90(&image, |x, y, _w, h| x * h + (h - 1 - y));
			image::imageops::flip_horizontal_in_place(&mut rotated);
			rotated
		}
		6 => rotate90(&image, |x, y, _w, h| x * h + (h - 1 - y)),
		7 => {
			let mut rotated = rotate90(&image, |x, y, w, h| (w - 1 - x) * h + y);
			image::imageops::flip_horizontal_in_place(&mut rotated);
			rotated
		}
		8 => rotate90(&image, |x, y, w, h| (w - 1 - x) * h + y),
		_ => image,
	}
}

#[cfg(test)]
mod tests {
	use super::*;

	#[test]
	fn reads_orientation_from_jpeg_tiff() {
		let mut bytes = vec![0xff, 0xd8];
		// APP1 segment with Exif header + little-endian TIFF: IFD0 with one
		// orientation entry (0x0112, value 6).
		let tiff = [
			0x49, 0x49, 0x2a, 0x00, 0x08, 0x00, 0x00, 0x00, 0x01, 0x00, 0x12, 0x01, 0x03, 0x00, 0x01, 0x00, 0x00, 0x00,
			0x06, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
		];
		let mut payload = b"Exif\0\0".to_vec();
		payload.extend_from_slice(&tiff);
		bytes.extend_from_slice(&[0xff, 0xe1]);
		bytes.extend_from_slice(&((payload.len() + 2) as u16).to_be_bytes());
		bytes.extend_from_slice(&payload);

		assert_eq!(get_exif_orientation(&bytes), 6);
		assert_eq!(get_exif_orientation(b"not an image"), 1);
	}

	#[test]
	fn skips_xmp_app1_before_exif() {
		let xmp = b"http://ns.adobe.com/xap/1.0/\0<x:xmpmeta xmlns:x=\"adobe:ns:meta/\"/>";
		let tiff = [
			0x49, 0x49, 0x2a, 0x00, 0x08, 0x00, 0x00, 0x00, 0x01, 0x00, 0x12, 0x01, 0x03, 0x00, 0x01, 0x00, 0x00, 0x00,
			0x06, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
		];
		let mut bytes = vec![0xff, 0xd8];
		for payload in [xmp.to_vec(), [b"Exif\0\0".as_slice(), &tiff].concat()] {
			bytes.extend_from_slice(&[0xff, 0xe1]);
			bytes.extend_from_slice(&((payload.len() + 2) as u16).to_be_bytes());
			bytes.extend_from_slice(&payload);
		}

		assert_eq!(get_exif_orientation(&bytes), 6);
	}

	#[test]
	fn rotates_oriented_image() {
		let mut image = RgbaImage::new(2, 1);
		image.put_pixel(0, 0, image::Rgba([1, 2, 3, 255]));
		image.put_pixel(1, 0, image::Rgba([4, 5, 6, 255]));
		let mut bytes = vec![0xff, 0xd8];
		let tiff = [
			0x49, 0x49, 0x2a, 0x00, 0x08, 0x00, 0x00, 0x00, 0x01, 0x00, 0x12, 0x01, 0x03, 0x00, 0x01, 0x00, 0x00, 0x00,
			0x06, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
		];
		let mut payload = b"Exif\0\0".to_vec();
		payload.extend_from_slice(&tiff);
		bytes.extend_from_slice(&[0xff, 0xe1]);
		bytes.extend_from_slice(&((payload.len() + 2) as u16).to_be_bytes());
		bytes.extend_from_slice(&payload);

		let rotated = apply_exif_orientation(&Photon, image, &bytes);
		assert_eq!((rotated.width(), rotated.height()), (1, 2));
	}
}
