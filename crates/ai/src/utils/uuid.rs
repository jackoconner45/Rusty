//! Port of `packages/ai/src/utils/uuid.ts`.

const MAX_UUID_V7_TIMESTAMP: i64 = 0x0000_ffff_ffff_ffff;

fn random_bytes() -> [u8; 10] {
	rand::random::<[u8; 10]>()
}

/// Generate a time-ordered UUIDv7.
pub fn uuidv7(timestamp_ms: Option<i64>) -> String {
	let timestamp = timestamp_ms.unwrap_or_else(|| {
		std::time::SystemTime::now()
			.duration_since(std::time::UNIX_EPOCH)
			.map(|value| value.as_millis() as i64)
			.unwrap_or(0)
	});
	assert!(
		(0..=MAX_UUID_V7_TIMESTAMP).contains(&timestamp),
		"UUIDv7 timestamp out of range"
	);
	let mut bytes = [0u8; 16];
	bytes[..6].copy_from_slice(&timestamp.to_be_bytes()[2..8]);
	let random = random_bytes();
	bytes[6..].copy_from_slice(&random);
	bytes[6] = 0x70 | (bytes[6] & 0x0f);
	bytes[8] = 0x80 | (bytes[8] & 0x3f);
	let hex: Vec<String> = bytes.iter().map(|byte| format!("{byte:02x}")).collect();
	format!(
		"{}-{}-{}-{}-{}",
		hex[0..4].concat(),
		hex[4..6].concat(),
		hex[6..8].concat(),
		hex[8..10].concat(),
		hex[10..].concat()
	)
}
