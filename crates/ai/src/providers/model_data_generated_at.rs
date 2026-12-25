//! Port of `packages/ai/src/providers/model-data-generated-at.ts`.

use std::sync::OnceLock;

const MANIFEST: &str = include_str!("../../data/models/.manifest.json");

/// Generation timestamp shared by all built-in provider catalogs, in Unix milliseconds.
pub fn get_builtin_model_data_generated_at() -> Option<i64> {
	static GENERATED_AT: OnceLock<Option<i64>> = OnceLock::new();
	*GENERATED_AT.get_or_init(|| {
		let value: serde_json::Value = serde_json::from_str(MANIFEST).ok()?;
		let raw = value.get("generatedAt")?.as_str()?;
		parse_rfc3339_ms(raw)
	})
}

fn parse_rfc3339_ms(value: &str) -> Option<i64> {
	// The manifest writes `YYYY-MM-DDTHH:MM:SS.sssZ`; parse the fixed prefix directly.
	let bytes = value.as_bytes();
	if bytes.len() < 20 || bytes[4] != b'-' || bytes[7] != b'-' || (bytes[10] != b'T' && bytes[10] != b't') {
		return None;
	}
	let year: i32 = value.get(0..4)?.parse().ok()?;
	let month: u32 = value.get(5..7)?.parse().ok()?;
	let day: u32 = value.get(8..10)?.parse().ok()?;
	let hour: u32 = value.get(11..13)?.parse().ok()?;
	let minute: u32 = value.get(14..16)?.parse().ok()?;
	let second: u32 = value.get(17..19)?.parse().ok()?;
	let rest = value.get(19..)?;
	let millis: i64 = if let Some(fraction) = rest.strip_prefix('.') {
		let digits: String = fraction.chars().take_while(char::is_ascii_digit).collect();
		let padded = format!("{digits:0<3}");
		padded.get(0..3)?.parse().ok()?
	} else {
		0
	};
	let year = if month <= 2 { year - 1 } else { year };
	let era = if year >= 0 { year } else { year - 399 } / 400;
	let yoe = (year - era * 400) as u32;
	let doy = (153 * (if month > 2 { month - 3 } else { month + 9 }) + 2) / 5 + day - 1;
	let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
	let days = era as i64 * 146097 + doe as i64 - 719468;
	Some(days * 86_400_000 + hour as i64 * 3_600_000 + minute as i64 * 60_000 + second as i64 * 1_000 + millis)
}
