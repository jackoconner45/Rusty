//! Port of `packages/coding-agent/src/utils/zip.ts`.

use std::io::Write;
use std::time::{SystemTime, UNIX_EPOCH};

use flate2::Compression;
use flate2::write::DeflateEncoder;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ZipEntry {
	pub name: String,
	pub data: Vec<u8>,
}

impl ZipEntry {
	pub fn new(name: impl Into<String>, data: impl Into<Vec<u8>>) -> Self {
		Self {
			name: name.into(),
			data: data.into(),
		}
	}
}

fn civil_from_days(days_since_epoch: i64) -> (i64, u32, u32) {
	let z = days_since_epoch + 719_468;
	let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
	let doe = z - era * 146_097;
	let yoe = (doe - doe / 1_460 + doe / 36_524 - doe / 146_096) / 365;
	let y = yoe + era * 400;
	let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
	let mp = (5 * doy + 2) / 153;
	let day = (doy - (153 * mp + 2) / 5 + 1) as u32;
	let month = if mp < 10 { mp + 3 } else { mp - 9 } as u32;
	let year = if month <= 2 { y + 1 } else { y };
	(year, month, day)
}

fn dos_date_time(now: SystemTime) -> (u16, u16) {
	let seconds_since_epoch = now
		.duration_since(UNIX_EPOCH)
		.map(|duration| duration.as_secs() as i64)
		.unwrap_or(0);
	let days = seconds_since_epoch.div_euclid(86_400);
	let seconds_of_day = seconds_since_epoch.rem_euclid(86_400);
	let (year, month, day) = civil_from_days(days);
	let hours = seconds_of_day / 3_600;
	let minutes = (seconds_of_day % 3_600) / 60;
	let seconds = seconds_of_day % 60;
	let time = ((hours << 11) | (minutes << 5) | (seconds >> 1)) as u16;
	let day = (((year.max(1980) - 1980) << 9) | ((month as i64) << 5) | day as i64) as u16;
	(time, day)
}

fn deflate_raw(data: &[u8]) -> Result<Vec<u8>, String> {
	let mut encoder = DeflateEncoder::new(Vec::new(), Compression::default());
	encoder.write_all(data).map_err(|error| error.to_string())?;
	encoder.finish().map_err(|error| error.to_string())
}

fn put_u16(buffer: &mut [u8], offset: usize, value: u16) {
	buffer[offset..offset + 2].copy_from_slice(&value.to_le_bytes());
}

fn put_u32(buffer: &mut [u8], offset: usize, value: u32) {
	buffer[offset..offset + 4].copy_from_slice(&value.to_le_bytes());
}

/// Create a classic ZIP archive containing `entries`.
pub fn create_zip_archive(entries: &[ZipEntry]) -> Result<Vec<u8>, String> {
	let (time, day) = dos_date_time(SystemTime::now());
	let mut files: Vec<u8> = Vec::new();
	let mut directory = Vec::new();
	let mut offset: u32 = 0;

	for entry in entries {
		let name = entry.name.as_bytes();
		let data = &entry.data;
		let compressed = deflate_raw(data)?;
		let crc = crc32fast::hash(data);

		let mut local = vec![0u8; 30];
		put_u32(&mut local, 0, 0x0403_4b50);
		put_u16(&mut local, 4, 20);
		put_u16(&mut local, 6, 0x0800);
		put_u16(&mut local, 8, 8);
		put_u16(&mut local, 10, time);
		put_u16(&mut local, 12, day);
		put_u32(&mut local, 14, crc);
		put_u32(
			&mut local,
			18,
			u32::try_from(compressed.len()).map_err(|_| "entry too large".to_string())?,
		);
		put_u32(
			&mut local,
			22,
			u32::try_from(data.len()).map_err(|_| "entry too large".to_string())?,
		);
		put_u16(
			&mut local,
			26,
			u16::try_from(name.len()).map_err(|_| "entry name too long".to_string())?,
		);

		let mut central = vec![0u8; 46];
		put_u32(&mut central, 0, 0x0201_4b50);
		put_u16(&mut central, 4, 20);
		put_u16(&mut central, 6, 20);
		put_u16(&mut central, 8, 0x0800);
		put_u16(&mut central, 10, 8);
		put_u16(&mut central, 12, time);
		put_u16(&mut central, 14, day);
		put_u32(&mut central, 16, crc);
		put_u32(
			&mut central,
			20,
			u32::try_from(compressed.len()).map_err(|_| "entry too large".to_string())?,
		);
		put_u32(
			&mut central,
			24,
			u32::try_from(data.len()).map_err(|_| "entry too large".to_string())?,
		);
		put_u16(
			&mut central,
			28,
			u16::try_from(name.len()).map_err(|_| "entry name too long".to_string())?,
		);
		put_u32(&mut central, 42, offset);

		let local_len = local.len() + name.len() + compressed.len();
		offset = offset
			.checked_add(u32::try_from(local_len).map_err(|_| "archive too large".to_string())?)
			.ok_or_else(|| "archive too large".to_string())?;
		files.extend_from_slice(&local);
		files.extend_from_slice(name);
		files.extend_from_slice(&compressed);
		directory.extend_from_slice(&central);
		directory.extend_from_slice(name);
	}

	let mut archive = files;
	let central_directory = directory;
	let central_size = u32::try_from(central_directory.len()).map_err(|_| "archive too large".to_string())?;
	archive.extend_from_slice(&central_directory);

	let count = u16::try_from(entries.len()).map_err(|_| "too many ZIP entries".to_string())?;
	let mut end = vec![0u8; 22];
	put_u32(&mut end, 0, 0x0605_4b50);
	put_u16(&mut end, 8, count);
	put_u16(&mut end, 10, count);
	put_u32(&mut end, 12, central_size);
	put_u32(&mut end, 16, offset);
	archive.extend_from_slice(&end);
	Ok(archive)
}

/// Write a ZIP archive to `file_path`.
pub async fn write_zip_archive(file_path: &str, entries: &[ZipEntry]) -> Result<(), String> {
	let archive = create_zip_archive(entries)?;
	tokio::fs::write(file_path, archive)
		.await
		.map_err(|error| error.to_string())
}

#[cfg(test)]
mod tests {
	use super::*;
	use flate2::read::DeflateDecoder;
	use std::io::Read;
	use std::time::{SystemTime, UNIX_EPOCH};

	fn temp_path(name: &str) -> String {
		let nanos = SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_nanos();
		std::env::temp_dir()
			.join(format!("rusty-zip-{name}-{}-{nanos}.zip", std::process::id()))
			.to_string_lossy()
			.into_owned()
	}

	#[test]
	fn creates_valid_zip_entries_with_crc_and_deflate_data() {
		let entries = vec![
			ZipEntry::new("a.txt", b"hello".to_vec()),
			ZipEntry::new("dir/b.bin", [1u8, 2, 3, 4]),
		];
		let archive = create_zip_archive(&entries).unwrap();
		assert_eq!(&archive[0..4], &0x0403_4b50u32.to_le_bytes());
		let name_len = u16::from_le_bytes([archive[26], archive[27]]) as usize;
		let compressed_len = u32::from_le_bytes([archive[18], archive[19], archive[20], archive[21]]) as usize;
		let crc = u32::from_le_bytes([archive[14], archive[15], archive[16], archive[17]]);
		let compressed = &archive[30 + name_len..30 + name_len + compressed_len];
		let mut decoder = DeflateDecoder::new(compressed);
		let mut decoded = Vec::new();
		decoder.read_to_end(&mut decoded).unwrap();
		assert_eq!(decoded, b"hello");
		assert_eq!(crc, crc32fast::hash(b"hello"));
		let end = &archive[archive.len() - 22..];
		assert_eq!(&end[0..4], &0x0605_4b50u32.to_le_bytes());
		assert_eq!(u16::from_le_bytes([end[8], end[9]]), 2);
		assert_eq!(u16::from_le_bytes([end[10], end[11]]), 2);
	}

	#[tokio::test]
	async fn writes_archive_file() {
		let path = temp_path("write");
		let entries = vec![ZipEntry::new("only.txt", "content".to_string())];
		write_zip_archive(&path, &entries).await.unwrap();
		let bytes = std::fs::read(&path).unwrap();
		assert_eq!(&bytes[0..4], &0x0403_4b50u32.to_le_bytes());
		let _ = std::fs::remove_file(&path);
	}

	#[test]
	fn computes_dos_date_time() {
		let (time, day) = dos_date_time(UNIX_EPOCH);
		assert_eq!(day, (1 << 5) | 1);
		assert_eq!(time, 0);
	}
}
